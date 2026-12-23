//! The panel: opening it over the game, and closing it so that the game sees
//! nothing of what closed it.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gtk::prelude::*;
use gtk::{gdk, glib};
use serde_json::json;

use crate::game::{GameWindow, Lookup, Rect};
use crate::layer::LayerShell;
use crate::lock;
use crate::pause::PauseFile;
use crate::sway::Sway;
use crate::x11::{Focus, Grabber};
use crate::{emit, Options};

const WIDTH: i32 = 360;
const MARGIN: i32 = 16;
/// How long the desktop gets to hand over the input before the panel gives up.
/// The first time includes setting up the graphics driver.
const INPUT_DEADLINE: Duration = Duration::from_secs(5);
/// How long to keep asking for the game to be in front again.
const RETURN_DEADLINE: Duration = Duration::from_millis(1500);
/// A key release can get lost. Past this, close anyway.
const RELEASE_DEADLINE: Duration = Duration::from_secs(3);
/// How long the controller stays paused without a sign of life from the main
/// loop. Setting up the graphics driver can block it for seconds.
const OPENING_LIFE: Duration = Duration::from_secs(10);
const OPEN_LIFE: Duration = Duration::from_secs(2);
/// On X11, how long the keyboard and mouse are kept from everything else with
/// nobody using them. A screen locker on a timer needs them after that.
const IDLE_LIMIT: Duration = Duration::from_secs(30);

const CSS: &str = "
window.bar { background: rgba(0, 0, 0, 0.35); }
.bar-panel { background: #1d2027; color: #f2f3f5; border-radius: 14px; padding: 20px; }
.bar-panel.square { border-radius: 0; }
.bar-panel .bar-title { font-size: 1.4em; font-weight: bold; }
.bar-panel button { background: #323743; color: #f2f3f5; border: none; box-shadow: none; padding: 10px; }
.bar-panel button:hover { background: #414858; }
.bar-panel button:focus { outline: 3px solid #7cc4ff; outline-offset: 1px; }
";

pub enum Shell {
    Layer(LayerShell),
    X11(Box<Grabber>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Closed,
    /// On screen, waiting for the desktop to hand over the input.
    Opening,
    Open,
}

/// A key or button that is down, with this panel having seen it go down.
#[derive(PartialEq, Eq, Hash)]
enum Held {
    Key(u32),
    Button(u32),
    Touch,
}

pub struct Bar {
    shell: Shell,
    window: gtk::Window,
    panel: gtk::Box,
    buttons: Vec<gtk::Button>,
    bar_dir: PathBuf,
    keep_focus: bool,
    lookup: Lookup,
    sway: Option<Sway>,
    pause: Option<PauseFile>,
    phase: Cell<Phase>,
    game: RefCell<Option<GameWindow>>,
    /// The window's place, in the coordinates the session's pointer uses, and
    /// how many of those make one of GTK's pixels.
    origin: Cell<(i32, i32, i32)>,
    /// What had the input focus on X11, once the panel has taken it.
    focus: Cell<Option<Focus>>,
    /// Where the pointer was in the game, on X11.
    pointer: Cell<Option<(f64, f64)>>,
    held: RefCell<HashSet<Held>>,
    closing: Cell<Option<(&'static str, Instant)>>,
    /// Whether the panel has the X11 grabs.
    grabbed: Cell<bool>,
    /// The panel did not have the focus at the last look.
    unfocused: Cell<bool>,
}

impl Bar {
    pub fn new(options: &Options, shell: Shell) -> Result<Rc<Self>> {
        let lookup = Lookup::connect().context("no X11 display to find the game on")?;
        let pause = PauseFile::open(&options.bar_dir);
        if let Err(error) = &pause {
            // The bar still works with a keyboard and mouse.
            emit(json!({"event": "no-controller", "reason": format!("{error:#}")}));
        }
        let css = gtk::CssProvider::new();
        css.load_from_data(CSS);
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().context("no display")?,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let panel = gtk::Box::new(gtk::Orientation::Vertical, 12);
        panel.add_css_class("bar-panel");
        panel.set_halign(gtk::Align::End);
        let title = gtk::Label::builder()
            .label(&options.title)
            .css_classes(["bar-title"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .build();
        panel.append(&title);
        let buttons: Vec<_> = ["Resume", "Session", "Audio", "Performance"]
            .map(gtk::Button::with_label)
            .to_vec();
        for button in &buttons {
            panel.append(button);
        }
        let window = gtk::Window::builder()
            .title("Ferestre bar")
            .decorated(false)
            .css_classes(["bar"])
            .child(&panel)
            .build();
        if let Shell::Layer(layer) = &shell {
            layer.prepare(&window);
        }

        let sway = match &shell {
            Shell::Layer(_) => Sway::connect(),
            Shell::X11(_) => None,
        };
        let bar = Rc::new(Bar {
            shell,
            sway,
            window,
            panel,
            buttons,
            bar_dir: options.bar_dir.clone(),
            keep_focus: options.keep_focus,
            lookup,
            pause: pause.ok(),
            phase: Cell::new(Phase::Closed),
            game: RefCell::new(None),
            origin: Cell::new((0, 0, 1)),
            focus: Cell::new(None),
            pointer: Cell::new(None),
            held: RefCell::default(),
            closing: Cell::new(None),
            grabbed: Cell::new(false),
            unfocused: Cell::new(false),
        });
        bar.connect();
        Ok(bar)
    }

    fn connect(self: &Rc<Self>) {
        for button in &self.buttons {
            let bar = Rc::downgrade(self);
            button.connect_clicked(move |button| {
                let Some(bar) = bar.upgrade() else { return };
                let label = button.label().unwrap_or_default();
                if label == "Resume" {
                    bar.request_close("resume");
                } else {
                    emit(json!({"event": "pressed", "button": label.as_str()}));
                }
            });
        }
        let events = gtk::EventControllerLegacy::new();
        events.set_propagation_phase(gtk::PropagationPhase::Capture);
        let bar = Rc::downgrade(self);
        events.connect_event(move |_, event| match bar.upgrade() {
            Some(bar) => bar.event(event),
            None => glib::Propagation::Proceed,
        });
        self.window.add_controller(events);
        let bar = Rc::downgrade(self);
        let own_session = matches!(self.shell, Shell::X11(_)) && !self.lookup.nested;
        lock::watch(own_session, move || {
            if let Some(bar) = bar.upgrade() {
                bar.finish_close("locked");
            }
        });
        // The output went away, or the desktop closed the surface.
        let bar = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            if let Some(bar) = bar.upgrade() {
                bar.finish_close("desktop");
            }
            glib::Propagation::Stop
        });
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.phase.get() == Phase::Closed {
            self.open();
        } else {
            self.request_close("command");
        }
    }

    pub fn open(self: &Rc<Self>) {
        if self.phase.get() != Phase::Closed {
            return;
        }
        if let Err(error) = self.try_open() {
            emit(json!({"event": "refused", "reason": format!("{error:#}")}));
        }
    }

    fn try_open(self: &Rc<Self>) -> Result<()> {
        let game = self.lookup.active_game(&self.bar_dir)?;
        match &self.shell {
            Shell::Layer(layer) => {
                let monitor = monitor_named(&game.output.name)
                    .with_context(|| format!("no output is called {}", game.output.name))?;
                let area = monitor.geometry();
                let whole = Rect {
                    x: 0,
                    y: 0,
                    width: area.width(),
                    height: area.height(),
                };
                self.lay_out(whole, game.output.rect.convert(game.visible, whole), MARGIN);
                layer.set_monitor(&self.window, &monitor);
                self.origin.set((area.x(), area.y(), 1));
            }
            Shell::X11(grabber) => {
                WidgetExt::realize(&self.window);
                let scale = self.window.scale_factor();
                // Without a compositor nothing is translucent, and a window
                // over the whole output would hide the game. It is then only
                // as large as the panel, and the pointer grab still catches
                // clicks around it.
                let (covered, margin) = if WidgetExt::display(&self.window).is_composited() {
                    self.panel.remove_css_class("square");
                    (game.output.rect, MARGIN)
                } else {
                    self.panel.add_css_class("square");
                    let part = game.visible;
                    let width = WIDTH.min(part.width / scale - 2 * MARGIN) * scale;
                    let panel = Rect {
                        x: part.x + part.width - width - MARGIN * scale,
                        y: part.y + MARGIN * scale,
                        width,
                        height: part.height - 2 * MARGIN * scale,
                    };
                    (panel, 0)
                };
                // Rounded up, so that no strip of the output is left out.
                let whole = Rect {
                    x: 0,
                    y: 0,
                    width: (covered.width + scale - 1) / scale,
                    height: (covered.height + scale - 1) / scale,
                };
                let visible = game.visible.intersect(covered).unwrap_or(covered);
                self.lay_out(whole, covered.convert(visible, whole), margin);
                self.window.set_default_size(whole.width, whole.height);
                if !grabber.prepare(&self.window, covered.x, covered.y) {
                    anyhow::bail!("this is not an X11 window");
                }
                self.origin.set((covered.x, covered.y, scale));
            }
        }
        self.held.borrow_mut().clear();
        self.closing.set(None);
        self.unfocused.set(false);
        self.game.replace(Some(game));
        self.phase.set(Phase::Opening);
        self.pause(OPENING_LIFE);
        self.buttons[0].grab_focus();
        self.window.present();

        let bar = Rc::downgrade(self);
        let deadline = Instant::now() + INPUT_DEADLINE;
        glib::timeout_add_local(Duration::from_millis(20), move || {
            let Some(bar) = bar
                .upgrade()
                .filter(|bar| bar.phase.get() == Phase::Opening)
            else {
                return glib::ControlFlow::Break;
            };
            bar.pause(OPENING_LIFE);
            if bar.other_is_active() {
                bar.finish_close("switched");
            } else if bar.has_input() {
                bar.opened();
            } else if Instant::now() > deadline {
                bar.finish_close("no-input");
            } else {
                return glib::ControlFlow::Continue;
            }
            glib::ControlFlow::Break
        });
        Ok(())
    }

    /// Puts the panel along the right side of `part`, the game's piece of the
    /// window.
    fn lay_out(&self, whole: Rect, part: Rect, margin: i32) {
        let panel = &self.panel;
        panel.set_size_request(WIDTH.min(part.width - 2 * margin), part.height - 2 * margin);
        panel.set_margin_top(part.y + margin);
        panel.set_margin_end(whole.width - part.x - part.width + margin);
        panel.set_margin_bottom(whole.height - part.y - part.height + margin);
    }

    fn has_input(&self) -> bool {
        let drawn = self.window.is_mapped() && self.buttons[0].width() > 0;
        drawn
            && match &self.shell {
                Shell::Layer(_) => self.window.is_active(),
                Shell::X11(grabber) => {
                    grabber.raise(&self.window);
                    if !self.keep_focus && self.focus.get().is_none() {
                        self.focus.set(grabber.take_focus(&self.window));
                    }
                    let focused = self.keep_focus || self.focus.get().is_some();
                    self.grabbed.set(focused && grabber.grab(&self.window));
                    self.grabbed.get()
                }
            }
    }

    fn opened(self: &Rc<Self>) {
        self.phase.set(Phase::Open);
        if let Shell::X11(grabber) = &self.shell {
            self.pointer.set(grabber.pointer(&self.window));
        }
        let (x, y, scale) = self.origin.get();
        let place = |widget: &gtk::Widget| {
            let bounds = widget.compute_bounds(&self.window)?;
            let along = |origin: i32, value: f32| origin + (value * scale as f32) as i32;
            Some([
                along(x, bounds.x()),
                along(y, bounds.y()),
                (bounds.width() * scale as f32) as i32,
                (bounds.height() * scale as f32) as i32,
            ])
        };
        let buttons: serde_json::Map<_, _> = self
            .buttons
            .iter()
            .map(|button| {
                let label = button.label().unwrap_or_default().to_string();
                (label, json!(place(button.upcast_ref())))
            })
            .collect();
        let output = self
            .game
            .borrow()
            .as_ref()
            .map(|game| game.output.name.clone());
        emit(json!({
            "event": "opened",
            "output": output,
            "scale": self.window.scale_factor(),
            "panel": place(self.panel.upcast_ref()),
            "buttons": buttons,
        }));
        let bar = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            match bar.upgrade().filter(|bar| bar.phase.get() == Phase::Open) {
                Some(bar) => {
                    bar.tick();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
    }

    fn pause(&self, at_most: Duration) {
        if let Some(pause) = &self.pause {
            pause.pause(at_most);
        }
    }

    /// Whether the player went to another program's window, or to a workspace
    /// without the game. The panel itself is in neither list.
    fn other_is_active(&self) -> bool {
        let game = self.game.borrow().as_ref().map(|game| game.id);
        if let (Some(sway), Some(game)) = (&self.sway, game) {
            if sway.shows(game) == Some(false) {
                return true;
            }
        }
        let active = self.lookup.active_client();
        active.is_some() && active != game
    }

    /// Whether the open panel has lost the focus. This is how switching to a
    /// native Wayland window shows, which X11 does not know.
    fn lost_focus(&self) -> bool {
        match &self.shell {
            Shell::Layer(_) => !self.window.is_active(),
            Shell::X11(grabber) => self.focus.get().is_some() && !grabber.has_focus(&self.window),
        }
    }

    /// Lets go of the X11 grabs while nobody is there, and takes them again
    /// with the first movement. Returns why the panel has to close, if it does.
    fn mind_grabs(&self, grabber: &Grabber) -> Option<&'static str> {
        // A Wayland compositor locks the screen whatever XWayland's programs do.
        let idle = !self.lookup.nested && self.lookup.idle().is_some_and(|idle| idle > IDLE_LIMIT);
        if idle && self.keep_focus {
            // The game has the focus, and would get the next key.
            return Some("idle");
        }
        if idle {
            if self.grabbed.replace(false) {
                grabber.ungrab(&self.window);
            }
        } else if !self.grabbed.get() {
            self.grabbed.set(grabber.grab(&self.window));
            if !self.grabbed.get() {
                return Some("locked");
            }
        }
        if self.grabbed.get() {
            // Not over a screen locker.
            grabber.raise(&self.window);
        }
        None
    }

    fn tick(self: &Rc<Self>) {
        self.pause(OPEN_LIFE);
        let game = self.game.borrow().as_ref().map(|game| game.id);
        if !game.is_some_and(|id| self.lookup.exists(id)) {
            return self.finish_close("game-gone");
        }
        // The focus alone can be away for a moment, so that takes two looks.
        let unfocused = self.lost_focus();
        if self.other_is_active() || (self.unfocused.replace(unfocused) && unfocused) {
            return self.finish_close("switched");
        }
        if let Some((reason, since)) = self.closing.get() {
            if since.elapsed() > RELEASE_DEADLINE {
                return self.finish_close(reason);
            }
        }
        if let Shell::X11(grabber) = &self.shell {
            if let Some(reason) = self.mind_grabs(grabber) {
                self.finish_close(reason);
            }
        }
    }

    /// Watches everything that reaches the window, before its buttons do.
    fn event(self: &Rc<Self>, event: &gdk::Event) -> glib::Propagation {
        let down = matches!(
            event.event_type(),
            gdk::EventType::KeyPress | gdk::EventType::ButtonPress | gdk::EventType::TouchBegin
        );
        let held = if let Some(key) = event.downcast_ref::<gdk::KeyEvent>() {
            Held::Key(key.keycode())
        } else if let Some(button) = event.downcast_ref::<gdk::ButtonEvent>() {
            Held::Button(button.button())
        } else if event.is::<gdk::TouchEvent>() {
            Held::Touch
        } else {
            // Focus changes among them: GTK has to see those to know that the
            // window is active.
            return glib::Propagation::Proceed;
        };
        if self.phase.get() != Phase::Open {
            return glib::Propagation::Stop;
        }
        if event.event_type() == gdk::EventType::TouchUpdate {
            return glib::Propagation::Proceed;
        }
        if down {
            let key = event.downcast_ref::<gdk::KeyEvent>();
            match key.map(|key| key.keyval()) {
                Some(gdk::Key::Escape) => self.request_close_after("escape"),
                None if !self.is_inside(event) => self.request_close_after("outside"),
                _ => {}
            }
        }
        if down {
            self.held.borrow_mut().insert(held);
        } else {
            self.held.borrow_mut().remove(&held);
        }
        if self.closing.get().is_none() {
            return glib::Propagation::Proceed;
        }
        self.close_if_released();
        glib::Propagation::Stop
    }

    fn is_inside(&self, event: &gdk::Event) -> bool {
        let Some((x, y)) = event.position() else {
            return false;
        };
        let (left, top) = self.window.surface_transform();
        self.panel.compute_bounds(&self.window).is_some_and(|area| {
            area.contains_point(&gtk::graphene::Point::new(
                (x - left) as f32,
                (y - top) as f32,
            ))
        })
    }

    fn request_close_after(&self, reason: &'static str) {
        if self.closing.get().is_none() {
            self.closing.set(Some((reason, Instant::now())));
        }
    }

    /// Closes once every key and button that went down in the panel is up
    /// again. The game would otherwise get the release, or on XWayland even
    /// the press, of whatever closed it.
    pub fn request_close(self: &Rc<Self>, reason: &'static str) {
        match self.phase.get() {
            Phase::Closed => {}
            Phase::Opening => self.finish_close(reason),
            Phase::Open => {
                self.request_close_after(reason);
                self.close_if_released();
            }
        }
    }

    fn close_if_released(self: &Rc<Self>) {
        let Some((reason, _)) = self.closing.get() else {
            return;
        };
        if self.held.borrow().is_empty() {
            // Not from inside the event that is being handled.
            let bar = self.clone();
            glib::idle_add_local_once(move || bar.finish_close(reason));
        }
    }

    fn finish_close(self: &Rc<Self>, reason: &'static str) {
        let phase = self.phase.get();
        if phase == Phase::Closed {
            return;
        }
        // The player is somewhere else already, or a screen locker is about to
        // take over. Either way the focus is not the panel's to give.
        let leave = matches!(reason, "switched" | "locked")
            || self.other_is_active()
            || (phase == Phase::Open && self.lost_focus());
        self.phase.set(Phase::Closed);
        if let Shell::X11(grabber) = &self.shell {
            let (place, focus) = (self.pointer.take(), self.focus.take());
            if let Some(place) = place.filter(|_| !leave) {
                grabber.move_pointer(&self.window, place);
            }
            grabber.ungrab(&self.window);
            self.grabbed.set(false);
            if let Some(focus) = focus.filter(|_| !leave) {
                grabber.return_focus(&self.window, focus);
            }
        }
        self.window.set_visible(false);
        if let Some(pause) = &self.pause {
            pause.resume();
        }
        WidgetExt::display(&self.window).flush();
        emit(json!({"event": "closed", "reason": reason}));
        let Some(game) = self.game.take().filter(|_| !leave) else {
            return;
        };
        if matches!(self.shell, Shell::X11(_)) && !self.keep_focus {
            // The game's connection to X11 is another one than GTK's.
            WidgetExt::display(&self.window).sync();
            let _ = self.lookup.offer_focus(game.id);
        }
        self.watch_return(game.id);
    }

    /// Sees to it that the game is in front again, unless the player picks
    /// something else.
    fn watch_return(self: &Rc<Self>, game: u32) {
        let bar = self.clone();
        let started = Instant::now();
        let mut asked = false;
        glib::timeout_add_local(Duration::from_millis(150), move || {
            if bar.phase.get() != Phase::Closed {
                return glib::ControlFlow::Break;
            }
            let active = bar.lookup.active_client();
            let back = active == Some(game) && bar.lookup.is_shown(game);
            let over = back
                || active.is_some_and(|id| id != game)
                || !bar.lookup.exists(game)
                || started.elapsed() > RETURN_DEADLINE;
            if !over {
                // The desktop normally goes back to the game by itself. A game
                // that minimized itself has to be asked for, and once more
                // when it is back on screen.
                asked = true;
                let _ = bar.lookup.activate(game);
                if matches!(bar.shell, Shell::X11(_)) && bar.lookup.is_shown(game) {
                    let _ = bar.lookup.offer_focus(game);
                }
                return glib::ControlFlow::Continue;
            }
            emit(json!({"event": "focus", "game_active": back, "asked_for_focus": asked}));
            glib::ControlFlow::Break
        });
    }

    /// Lets go of everything at once, for the end of the process.
    pub fn shut_down(self: &Rc<Self>) {
        self.finish_close("quit");
        WidgetExt::display(&self.window).flush();
    }
}

/// The output X11 knows by this name. Both names come from the compositor.
fn monitor_named(name: &str) -> Option<gdk::Monitor> {
    let monitors = gdk::Display::default()?.monitors();
    let monitors: Vec<_> = monitors
        .iter::<gdk::Monitor>()
        .filter_map(Result::ok)
        .collect();
    match monitors.as_slice() {
        [only] => Some(only.clone()),
        many => many
            .iter()
            .find(|monitor| monitor.connector().as_deref() == Some(name))
            .cloned(),
    }
}
