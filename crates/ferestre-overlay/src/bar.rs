//! The panel: opening it over the game, and closing it so that the game sees
//! nothing of what closed it.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ferestre_core::bar::hold::{self, Hold};
use ferestre_core::bar::overlay::Overlay;
use ferestre_core::bar::trigger::{ChatEnd, Shortcut};
use ferestre_core::bar::{has_wayland_window, Launch, StopResult, PAD_CAPABILITY};
use ferestre_core::frames::Reader;
use ferestre_core::suspend::cover::{keep_ready, Ready};
use futures_channel::mpsc::UnboundedReceiver;
use futures_util::StreamExt;
use glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use serde_json::json;

use crate::backend::compositor_is_kwin;
use crate::chat::{CallState, Chat, FromChat, Handed, Known, Output, ToChat};
use crate::game::{GameWindow, Lookup, Part, Program, Rect, WindowId};
use crate::kwin::Kwin;
use crate::layer::LayerShell;
use crate::layout::{Kind, Store};
use crate::lock::{self, Locked};
use crate::pads::{self, Pads};
use crate::passive::{part_of, Passive, Screen};
use crate::pause::PauseFile;
use crate::state::{Achievement, Request, Sources, Update};
use crate::sway::Sway;
use crate::ui::{PadSupport, Ui};
use crate::widgets::{microphone_sign, unlock_notice, Act, Call, ChatPhase, Counted};
use crate::windows::{Of, Windows};
use crate::x11::{Focus, Grabber};
use crate::{emit, service, theme, Options};

/// How often the panel looks whether the desktop gave it the input before it
/// gives up: for five seconds. Counted in looks, as the first picture can take
/// longer than that on a busy machine, and nothing is heard meanwhile.
const INPUT_LOOK: Duration = Duration::from_millis(20);
const INPUT_LOOKS: u32 = 250;
/// How long to keep asking for the game to be in front again.
const RETURN_DEADLINE: Duration = Duration::from_millis(1500);
/// How long a browser may take to show Xbox's page before the game is asked for.
const PAGE_COMES: Duration = Duration::from_secs(5);
/// A key release can get lost. Past this, close anyway.
const RELEASE_DEADLINE: Duration = Duration::from_secs(3);
/// How long the controller stays paused without a sign of life from the main
/// loop. Setting up the graphics driver can block it for seconds.
const OPENING_LIFE: Duration = Duration::from_secs(10);
const OPEN_LIFE: Duration = Duration::from_secs(2);
/// On X11, how long the keyboard and mouse are kept from everything else with
/// nobody using them. A screen locker on a timer needs them after that.
const IDLE_LIMIT: Duration = Duration::from_secs(30);
/// For so many ticks the pointer may be somebody else's. A game that confines
/// it lets go a moment after the bar has the keyboard.
const POINTER_REFUSALS: u32 = 5;
/// The page fades out for this long before the game gets its input back.
const FADE: Duration = Duration::from_millis(110);
const TICK: Duration = Duration::from_millis(100);
/// Only a game that goes away within this many ticks of losing the focus does
/// so because of that. Counted in ticks, as drawing the bar can take a while.
const MINIMIZES_WITHIN: u32 = 20;
/// For so many ticks in a row, as the window can be gone before the desktop
/// says that another one is on screen.
const GONE_FOR: u32 = 4;
/// So many ticks a game whose Wayland window went away has to show another.
const NEXT_WITHIN: u32 = 20;
/// The panel can be without the focus for a moment, so it takes so many looks
/// in a row to say that the player is somewhere else. With a chat it takes
/// more: on the way into it and back the keyboard can move well before the bar
/// hears of it, on a machine that is busy with a game.
const UNFOCUSED_FOR: u32 = 2;
const UNFOCUSED_WITH_CHAT: u32 = 10;
/// How often the pads are read, and how far the chat's pointer goes in that
/// time with the stick pushed all the way.
const PAD_TICK: Duration = Duration::from_millis(8);
const POINTER_STEP: f64 = 9.0;
/// How often the pinned widgets look at the game and its frames.
const PIN_TICK: Duration = Duration::from_millis(500);
/// How often to look whether the player is back after a lock.
const UNLOCK_TICK: Duration = Duration::from_secs(1);
/// During a call, how often to look for a screen locker that says nothing, and
/// for a game that has come.
const CALL_TICK: Duration = Duration::from_millis(500);
/// How long the game gets the pointer for once the chat's window is gone.
const CATCH_UP: Duration = Duration::from_millis(200);
/// How long after that the bar takes the focus back from it.
const CATCHES_UP_WITHIN: Duration = Duration::from_secs(2);
/// After a new start, how long the games may take to find this process.
const GAMES_COME: Duration = Duration::from_secs(5);
/// The sign of a microphone that is on, in GTK's pixels, and how far it is
/// from the edge.
const SIGN: i32 = 30;
const SIGN_TOP: i32 = 8;
const NOTICE: Duration = Duration::from_secs(6);
/// A launch says with this that its game minimizes itself without the focus.
const KEEP_FOCUS_CAPABILITY: &str = "bar.keep-focus";

pub enum Shell {
    Layer(LayerShell),
    X11(Box<Grabber>),
}

/// Which games there are to open over.
pub enum Games {
    /// The one of `--bar-dir`.
    One(PathBuf),
    /// Those registered with the login's overlay.
    Registered(Arc<Overlay>),
}

/// What the bar gets from the rest of this program.
pub struct Links {
    pub games: Games,
    pub sources: Rc<dyn Sources>,
    pub pads: pads::Source,
    pub hold: Hold,
    /// Tells of the Wayland windows, where that is possible.
    pub kwin: Option<Rc<Kwin>>,
    /// The folder with Ferestre's settings, which say what else closes the bar.
    /// Not in a test.
    pub settings: Option<PathBuf>,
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Grabs {
    keyboard: bool,
    pointer: bool,
}

/// What the bar needs of the launch it opened over.
struct Opened {
    launch: Launch,
    dir: PathBuf,
    pause: Option<PauseFile>,
    frames: Option<Reader>,
    /// What the game was when the bar last opened over it.
    program: Program,
}

impl Opened {
    /// Whether the game's Wine keeps the controllers from it while it is paused.
    fn holds_pads(&self) -> bool {
        self.pause.is_some()
            && self.program == Program::Wine
            && self.launch.provides(PAD_CAPABILITY)
    }
}

/// The chat's program, and what it was last told.
#[derive(Default)]
struct ChatSide {
    chat: Option<Chat>,
    /// How its window gets on screen. After a new start of this program that
    /// can be another way than the bar's.
    display: &'static str,
    /// Whose sign-ins and messages it shows.
    player: Option<String>,
    ready: bool,
    /// It was told that no game is there for its call to show over.
    game_gone: bool,
    /// The launch of the game that its call last showed over, of any Player.
    over: Option<String>,
    /// It was told that the screen is being locked, and not yet of the end.
    locked: bool,
    /// Counts the programs started: events of an earlier one do not count.
    number: u32,
    place: Option<[i32; 4]>,
    /// Its window has the keyboard.
    focused: bool,
    /// Its window lost the keyboard, and it is not known yet to whom.
    blurred: bool,
    /// The pointer is over its window, on X11.
    pointer: bool,
}

pub struct Bar {
    shell: Shell,
    window: gtk::Window,
    pub ui: Rc<Ui>,
    links: Links,
    /// The display method was not chosen on the command line.
    free_choice: bool,
    /// The window of the game that the player goes to from here.
    next: Cell<Option<WindowId>>,
    /// Set by `--input`: for every game.
    always_keep_focus: bool,
    keep_focus: Cell<bool>,
    lookup: Windows,
    sway: Option<Sway>,
    /// The window of Xbox's page that was there when the bar opened, on Sway.
    old_page: Cell<Option<u64>>,
    context: RefCell<Option<Opened>>,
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
    /// The page is fading out, and the bar closes after that.
    fading: Cell<bool>,
    /// Opened again while it was fading out.
    reopen: Cell<bool>,
    /// Which X11 grabs the panel has.
    grabbed: Cell<Grabs>,
    /// It let go of them, as nobody uses the keyboard or mouse.
    resting: Cell<bool>,
    /// For how many ticks another program has had the pointer.
    refused: Cell<u32>,
    /// When the controller was last used: the X server does not count it.
    pad_used: Cell<Instant>,
    /// The keys that close the bar, where only the bar hears them.
    shortcut: RefCell<Option<Shortcut>>,
    /// The desktop when the panel opened, and whether the game was on it. GNOME
    /// names none until the first change.
    desktop: Cell<(Option<u32>, bool)>,
    locked: RefCell<Locked>,
    /// The player said that the game does not need the focus after all.
    forgot: Cell<bool>,
    /// For how many ticks the panel has been without the focus.
    unfocused: Cell<u32>,
    ticks: Cell<u32>,
    /// For how many ticks the game's window has been off the screen.
    hidden: Cell<u32>,
    /// So many ticks it has had no window at all.
    without: Cell<u32>,
    pads: RefCell<Option<Pads>>,
    /// For the picture of a game that is suspended here.
    cover: RefCell<Option<Ready>>,
    chat: RefCell<ChatSide>,
    /// The window's parts, where it is cut to them.
    cut: RefCell<Option<Vec<Part>>>,
    /// When the chat's window went away with the keyboard in it: see
    /// [`Bar::let_game_catch_up`]. Or the game showed another window.
    chat_gone: Cell<Option<Instant>>,
    /// After that a layer-shell window let go of the keyboard for a moment.
    asks_anew: Cell<bool>,
    pins: RefCell<Vec<Passive>>,
    /// The game they are over, or that the bar was last open over.
    pin_game: RefCell<Option<GameWindow>>,
    /// Counts the times they were shown, so that an earlier time's timer ends.
    pin_round: Cell<u32>,
    /// That timer runs, for the pins or for the sign.
    pins_watched: Cell<bool>,
    /// Says that a site can hear the player while the bar is closed.
    sign: RefCell<Option<Passive>>,
    /// Looks for a screen locker and the next game, while there is a call.
    call_watched: Cell<bool>,
    /// There was one at the last look.
    locker: Cell<bool>,
    /// The chat was handed over at this time, by this program before its new
    /// start.
    taken_over: Cell<Option<Instant>>,
    /// The launches that still run of Players who signed out.
    signed_out: RefCell<BTreeSet<String>>,
    notice: RefCell<Option<Passive>>,
    /// Counts them, so that an earlier one's time does not end a later one.
    notice_round: Cell<u32>,
    /// With the launch each is from, unless that is the one in front.
    notices: RefCell<VecDeque<(Option<String>, Achievement)>>,
    /// Starts this program again with this display method, or with its own
    /// choice.
    pub restart: OnceCell<Restart>,
}

type Restart = Box<dyn Fn(Option<&'static str>)>;

impl Bar {
    pub fn new(options: &Options, shell: Shell, links: Links) -> Result<Rc<Self>> {
        let x11 = Lookup::connect().context("no X11 display to find the game on")?;
        let lookup = Windows::new(x11, links.kwin.clone());
        theme::install(&gdk::Display::default().context("no display")?);
        let own: Rc<OnceCell<Weak<Bar>>> = Rc::default();
        let to = own.clone();
        let ui = Ui::new(
            Store::open(options.layout.clone()),
            Rc::new(move |act| {
                if let Some(bar) = to.get().and_then(Weak::upgrade) {
                    bar.act(act);
                }
            }),
        );
        let window = gtk::Window::builder()
            .title("Ferestre bar")
            .decorated(false)
            .css_classes(["bar"])
            .child(&ui.root)
            .build();
        ui.follow_focus(&window);
        if let Shell::Layer(layer) = &shell {
            layer.prepare(&window, compositor_is_kwin());
        }

        let sway = match &shell {
            Shell::Layer(_) => Sway::connect(),
            Shell::X11(_) => None,
        };
        let bar = Rc::new(Bar {
            shell,
            sway,
            old_page: Cell::new(None),
            next: Cell::new(None),
            window,
            ui,
            links,
            free_choice: options.forced.is_none(),
            always_keep_focus: options.keep_focus,
            keep_focus: Cell::new(options.keep_focus),
            lookup,
            context: RefCell::new(None),
            phase: Cell::new(Phase::Closed),
            game: RefCell::new(None),
            origin: Cell::new((0, 0, 1)),
            focus: Cell::new(None),
            pointer: Cell::new(None),
            held: RefCell::default(),
            closing: Cell::new(None),
            fading: Cell::new(false),
            reopen: Cell::new(false),
            grabbed: Cell::default(),
            resting: Cell::new(false),
            refused: Cell::new(0),
            pad_used: Cell::new(Instant::now()),
            shortcut: RefCell::new(None),
            desktop: Cell::default(),
            locked: RefCell::default(),
            forgot: Cell::new(false),
            unfocused: Cell::new(0),
            ticks: Cell::new(0),
            hidden: Cell::new(0),
            without: Cell::new(0),
            pads: RefCell::new(None),
            cover: RefCell::new(None),
            chat: RefCell::default(),
            cut: RefCell::new(None),
            chat_gone: Cell::new(None),
            asks_anew: Cell::new(false),
            pins: RefCell::default(),
            pin_game: RefCell::new(None),
            pin_round: Cell::new(0),
            pins_watched: Cell::new(false),
            sign: RefCell::new(None),
            call_watched: Cell::new(false),
            locker: Cell::new(false),
            taken_over: Cell::new(None),
            signed_out: RefCell::default(),
            notice: RefCell::new(None),
            notice_round: Cell::new(0),
            notices: RefCell::default(),
            restart: OnceCell::new(),
        });
        let _ = own.set(Rc::downgrade(&bar));
        if let Games::One(dir) = &bar.links.games {
            let id = "0000000000000000".to_string();
            let own = std::process::id();
            let launch = Launch {
                id,
                pid: own,
                start_time: ferestre_core::bar::start_time(Path::new("/proc"), own).unwrap_or(0),
                name: options.title.clone(),
                product_id: "TEST".into(),
                title_id: None,
                player: None,
                capabilities: options.capabilities.clone(),
                can_stop: false,
                can_suspend: false,
                suspend_refusal: None,
                away: 0,
                native: false,
            };
            bar.enter(dir, launch);
        }
        bar.connect();
        // Sets up the graphics driver, which can take seconds, before anybody
        // waits for it. The window is not shown.
        let window = bar.window.clone();
        glib::idle_add_local_once(move || WidgetExt::realize(&window));
        Ok(bar)
    }

    /// Makes this the launch the bar is about.
    fn enter(&self, dir: &Path, launch: Launch) {
        if let Some(context) = &mut *self.context.borrow_mut() {
            if context.launch.id == launch.id {
                context.launch = launch;
                return;
            }
        }
        if self.chat.borrow().chat.is_none() {
            // What was wrong for the last game may not be for this one.
            self.set_chat_phase(ChatPhase::Off);
        }
        let pause = PauseFile::open(dir);
        if let Err(error) = &pause {
            // The bar still works with a keyboard and mouse.
            emit(json!({"event": "no-controller", "reason": format!("{error:#}")}));
        }
        self.context.replace(Some(Opened {
            launch: launch.clone(),
            dir: dir.into(),
            pause: pause.ok(),
            frames: None,
            program: Program::Wine,
        }));
        // With what is known of it already, so that nothing else shows first.
        let known = self.links.sources.launch(&launch);
        self.ui.update(Update {
            launch: Some(launch),
            ..known
        });
    }

    fn connect(self: &Rc<Self>) {
        let events = gtk::EventControllerLegacy::new();
        events.set_propagation_phase(gtk::PropagationPhase::Capture);
        let bar = Rc::downgrade(self);
        events.connect_event(move |_, event| match bar.upgrade() {
            Some(bar) => bar.event(event),
            None => glib::Propagation::Proceed,
        });
        self.window.add_controller(events);
        let bar = Rc::downgrade(self);
        let own_session = matches!(self.shell, Shell::X11(_)) && !self.lookup.x11.nested;
        lock::watch(own_session, move |signal| {
            let Some(bar) = bar.upgrade() else { return };
            if bar.locked.borrow_mut().hear(signal, Instant::now()) {
                bar.make_room_for_lock();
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
        let bar = Rc::downgrade(self);
        let _ = self.ui.changed.set(Box::new(move || {
            // Once the page has been laid out.
            let bar = bar.clone();
            glib::timeout_add_local_once(Duration::from_millis(25), move || {
                if let Some(bar) = bar.upgrade() {
                    bar.follow_page();
                }
            });
        }));
    }

    fn make_room_for_lock(self: &Rc<Self>) {
        let game = self.game.borrow().clone();
        let game = game.or_else(|| self.pin_game.borrow().clone());
        self.tell_lock();
        self.finish_close("locked");
        // Nothing of the game over a lock screen.
        self.drop_pins();
        self.notices.borrow_mut().clear();
        self.notice.take();
        if let Some(game) = game {
            self.show_pins_after_lock(game);
        }
    }

    /// Whether the screen is locked, or about to be. An X11 locker that nobody
    /// announced is seen by its window. A Wayland compositor keeps everything
    /// under its lock screen by itself.
    fn is_locked(&self, game: &GameWindow) -> bool {
        let said = self.locked.borrow().is_locked(Instant::now());
        said || (!self.lookup.x11.nested && self.lookup.is_locked_over(game))
    }

    /// Nobody may hear the player behind a lock screen, and the chat may not
    /// know of this one. Said each time it is noticed: the chat counts it once.
    fn tell_lock(&self) {
        self.chat.borrow_mut().locked = true;
        self.tell_chat(ToChat::Lock { on: true });
    }

    /// During a call the bar may be closed, and the game gone. The next game has
    /// to show the call too.
    ///
    /// A locker that a key or a timer starts tells nobody on an X11 session, and
    /// only its window shows that it is there. On Wayland the chat looks by
    /// itself.
    fn watch_call(self: &Rc<Self>) {
        if self.call_watched.replace(true) {
            return;
        }
        let bar = Rc::downgrade(self);
        glib::timeout_add_local(CALL_TICK, move || {
            let Some(bar) = bar.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if bar.ui.call.borrow().state == CallState::None {
                bar.call_watched.set(false);
                bar.locker.set(false);
                return glib::ControlFlow::Break;
            }
            if !bar.lookup.x11.nested {
                bar.look_for_locker();
            }
            bar.look_for_game();
            glib::ControlFlow::Continue
        });
    }

    /// Whether the player is in a game that does not show the call yet.
    fn look_for_game(self: &Rc<Self>) {
        if self.phase.get() != Phase::Closed || self.pins_watched.get() {
            return;
        }
        let Ok((game, _, launch)) = self.find_game() else {
            return;
        };
        if !self.is_locked(&game) {
            self.call_is_over(&launch);
            self.show_pins(game);
        }
    }

    /// The call shows over this game now, in the bar or with its sign.
    fn call_is_over(&self, launch: &Launch) {
        let gone = {
            let mut side = self.chat.borrow_mut();
            side.over = Some(launch.id.clone());
            std::mem::take(&mut side.game_gone)
        };
        if gone {
            self.tell_chat(ToChat::GameBack);
        }
    }

    /// Whether the widgets are about the game that is in front. They are not
    /// when only a call shows over it and the bar was not opened there yet.
    fn is_about_shown(&self) -> bool {
        let side = self.chat.borrow();
        let context = self.context.borrow();
        let over = side.over.as_ref();
        over.is_none_or(|over| context.as_ref().is_some_and(|c| c.launch.id == *over))
    }

    fn look_for_locker(self: &Rc<Self>) {
        if self.grabbed.get().keyboard {
            // Every locker needs that.
            return;
        }
        let open = self.game.borrow().clone();
        let game = open.or_else(|| self.pin_game.borrow().clone());
        let there = match game.filter(|game| self.lookup.exists(game.id)) {
            Some(game) => self.lookup.is_locked_over(&game),
            None => self.lookup.x11.is_locked_without(),
        };
        if self.locker.replace(there) == there {
            return;
        }
        emit(json!({"event": "locker", "there": there}));
        if there {
            self.make_room_for_lock();
        } else {
            // The call stays muted: only the player ends that.
            self.chat.borrow_mut().locked = false;
            self.tell_chat(ToChat::Lock { on: false });
        }
    }

    /// What the player did in the bar.
    fn act(self: &Rc<Self>, act: Act) {
        if let Act::Request(
            request @ (Request::Watch(..) | Request::Picture { .. } | Request::People(_)),
        ) = act
        {
            // Not something the player did.
            return self.links.sources.request(request);
        }
        if self.closing.get().is_some() {
            return;
        }
        if !matches!(act, Act::Menu | Act::Later(_) | Act::Turned) {
            self.ui.close_menu();
        }
        match act {
            Act::Close(reason) => self.request_close(reason),
            Act::Request(request) => self.links.sources.request(request),
            Act::Toggle(tab) => {
                emit(json!({"event": "pressed", "button": tab.title()}));
                self.leave_chat();
                self.ui.toggle(tab);
                self.start_chat_if_shown();
            }
            Act::Hide(kind) => {
                self.leave_chat();
                self.ui.hide(kind);
            }
            Act::Open(kind) => {
                self.ui.show(kind);
                self.start_chat_if_shown();
            }
            Act::Pin(kind) => self.ui.pin(kind),
            Act::ResetPlaces => self.ui.reset_places(),
            Act::Menu => self.ui.menu(),
            Act::AskStop => self.ui.ask_stop(),
            Act::GoTo(product, suspend) => self.go_to(&product, suspend),
            Act::Mute(on) => self.tell_chat(ToChat::Mute { on }),
            Act::HangUp => self.tell_chat(ToChat::HangUp),
            Act::RestartChat => {
                self.end_chat();
                self.start_chat_if_shown();
            }
            Act::SwitchChat => {
                self.tell_chat(ToChat::HangUp);
                self.end_chat();
                self.start_chat_if_shown();
                self.follow_page();
            }
            Act::ForgetFocus => {
                if let Some((product, _)) = self.game_ids() {
                    self.ui.forget_minimize(&product);
                    self.forgot.set(true);
                }
            }
            Act::FocusChat => {
                self.ui.set_in_chat(true);
                self.tell_chat(ToChat::Focus { on: true });
            }
            Act::LeaveChat => self.leave_chat(),
            Act::Type(text) => {
                if !self.ui.type_text(&text) {
                    self.tell_chat(ToChat::Text { text });
                }
            }
            Act::Turned => self.ui.turned(),
            Act::OpenedPage => self.request_close("page"),
            Act::Chat(line) => {
                // Only a chat that has the keyboard is steered. What is typed
                // on the bar's own keys goes there while the bar has it.
                let steers = matches!(line, ToChat::Nav { .. } | ToChat::Click);
                if self.chat.borrow().focused || !steers {
                    self.tell_chat(line);
                }
            }
            Act::Later(later) => {
                later.run(&self.ui);
                self.start_chat_if_shown();
            }
        }
    }

    /// News from the workers.
    pub fn update(self: &Rc<Self>, mut update: Update) {
        if let Some(achievement) = update.unlocked.take() {
            let launch = update.unlocked_in.take();
            self.notices.borrow_mut().push_back((launch, achievement));
            self.show_notice();
        }
        if let (Games::One(dir), Some(launch)) = (&self.links.games, &update.launch) {
            // A test says which launch this is.
            self.enter(dir, launch.clone());
            self.follow_player();
            self.start_chat_if_shown();
        }
        self.ui.update(update);
    }

    pub fn toggle(self: &Rc<Self>) {
        if self.phase.get() == Phase::Closed || self.fading.get() {
            self.open();
        } else {
            self.request_close("command");
        }
    }

    pub fn open(self: &Rc<Self>) {
        if self.phase.get() != Phase::Closed {
            // On its way out: the desktop has to put the game in front first.
            self.reopen.set(self.fading.get());
            return;
        }
        if let Err(error) = self.try_open() {
            emit(json!({"event": "refused", "reason": format!("{error:#}")}));
        }
    }

    /// The game in front, if it is one of ours.
    fn find_game(&self) -> Result<(GameWindow, PathBuf, Launch)> {
        match &self.links.games {
            Games::One(dir) => {
                let game = self.lookup.active_game(Of {
                    folder: dir,
                    may_be_native: false,
                })?;
                let launch = self.context.borrow().as_ref().map(|c| c.launch.clone());
                Ok((game, dir.clone(), launch.context("no launch")?))
            }
            Games::Registered(overlay) => {
                let pid = self.lookup.active_process()?;
                let launch = overlay
                    .launch_of(pid)
                    .context("the active window is not a game Ferestre started")?;
                let dir = overlay.folder(&launch.id).context("the game has ended")?;
                let game = self.lookup.active_game(Of {
                    folder: &dir,
                    may_be_native: launch.native,
                })?;
                Ok((game, dir, launch))
            }
        }
    }

    /// The game's output as GTK sees it, and the whole of it in GTK's pixels.
    fn screen(&self, game: &GameWindow) -> Result<(Screen, Rect)> {
        let (x, y, width, height) = match &self.shell {
            Shell::Layer(_) => {
                let monitor = monitor_named(&game.output.name)
                    .with_context(|| format!("no output is called {}", game.output.name))?;
                let area = monitor.geometry();
                let screen = Screen {
                    monitor: Some(monitor),
                    corner: (area.x(), area.y()),
                    scale: 1,
                };
                let whole = Rect {
                    x: 0,
                    y: 0,
                    width: area.width(),
                    height: area.height(),
                };
                return Ok((screen, whole));
            }
            Shell::X11(_) => {
                WidgetExt::realize(&self.window);
                let output = game.output.rect;
                (output.x, output.y, output.width, output.height)
            }
        };
        let scale = self.window.scale_factor();
        // Rounded up, so that no strip of the output is left out.
        let whole = Rect {
            x: 0,
            y: 0,
            width: (width + scale - 1) / scale,
            height: (height + scale - 1) / scale,
        };
        let screen = Screen {
            monitor: None,
            corner: (x, y),
            scale,
        };
        Ok((screen, whole))
    }

    fn try_open(self: &Rc<Self>) -> Result<()> {
        let (game, dir, launch) = self.find_game()?;
        if self.is_locked(&game) {
            self.tell_lock();
            bail!("the screen is locked");
        }
        let keep_focus = self.always_keep_focus || self.wants_keep_focus(&launch);
        if keep_focus && self.can_restart_for_focus() {
            self.restart_for_focus();
            bail!("starting again for a game that needs the focus");
        }
        self.keep_focus
            .set(keep_focus && matches!(self.shell, Shell::X11(_)));
        self.enter(&dir, launch.clone());
        if let Some(context) = &mut *self.context.borrow_mut() {
            context.program = game.program;
        }
        self.follow_player();
        self.call_is_over(&launch);
        self.drop_pins();
        self.notice.take();
        let (screen, whole) = self.screen(&game)?;
        match &self.shell {
            Shell::Layer(layer) => {
                if let Some(monitor) = &screen.monitor {
                    layer.set_monitor(&self.window, monitor);
                }
                layer.hold_keyboard(&self.window, true);
            }
            Shell::X11(grabber) => {
                // GTK gives a window that was realized before it was shown
                // only the room its widgets need.
                self.ui.root.set_size_request(whole.width, whole.height);
                self.window.set_default_size(whole.width, whole.height);
                if !grabber.prepare(&self.window, screen.corner.0, screen.corner.1) {
                    bail!("this is not an X11 window");
                }
                let see_through = WidgetExt::display(&self.window).is_composited();
                if see_through {
                    self.window.remove_css_class("square");
                } else {
                    self.window.add_css_class("square");
                }
                // Without a compositor nothing is translucent, and a window
                // over the whole output would hide the game. It is then cut to
                // its parts, and the pointer grab still catches clicks around
                // them. Until it knows its parts it has none.
                let parts = (!see_through).then(Vec::new);
                if let Some(id) = grabber.id(&self.window) {
                    self.lookup.x11.cut(id, parts.as_deref())?;
                }
                self.cut.replace(parts);
            }
        }
        self.origin
            .set((screen.corner.0, screen.corner.1, screen.scale));
        let settings = self.links.settings.as_deref();
        let (pair, shortcut) = settings.map(service::closers).unwrap_or_default();
        self.shortcut.replace(shortcut);
        let held = self
            .context
            .borrow()
            .as_ref()
            .is_some_and(Opened::holds_pads);
        self.pads.replace(self.links.pads.open(pair, !held));
        let support = self.pad_support();
        let family = self.pads.borrow().as_ref().and_then(Pads::family);
        self.ui.open(part_of(&game, whole), support, family);
        self.held.borrow_mut().clear();
        self.closing.set(None);
        self.unfocused.set(0);
        self.fading.set(false);
        self.reopen.set(false);
        self.ticks.set(0);
        self.hidden.set(0);
        self.without.set(0);
        self.resting.set(false);
        self.refused.set(0);
        self.cover.replace(launch.can_suspend.then(keep_ready));
        self.pad_used.set(Instant::now());
        // With desktops of their own, outputs can differ from the start.
        let desktop = self.lookup.current_desktop(game.id);
        let there = desktop.is_none_or(|now| !self.lookup.is_on_another(game.id, now));
        self.desktop.set((desktop, there));
        self.game.replace(Some(game));
        self.phase.set(Phase::Opening);
        self.pause(OPENING_LIFE);
        self.count_frames();
        self.window.present();
        self.ui.focus_first();
        self.fade(true);

        let bar = Rc::downgrade(self);
        let mut left = INPUT_LOOKS;
        glib::timeout_add_local(INPUT_LOOK, move || {
            let Some(bar) = bar
                .upgrade()
                .filter(|bar| bar.phase.get() == Phase::Opening)
            else {
                return glib::ControlFlow::Break;
            };
            bar.pause(OPENING_LIFE);
            if bar.other_is_active() {
                bar.finish_close("switched");
            } else if bar.is_locked_now(false) {
                bar.make_room_for_lock();
            } else if bar.has_input()
                && (bar.pads.borrow().is_none() || bar.links.hold.is_at_rest())
            {
                bar.opened();
            } else if left == 0 {
                bar.finish_close("no-input");
            } else {
                left -= 1;
                return glib::ControlFlow::Continue;
            }
            glib::ControlFlow::Break
        });
        Ok(())
    }

    fn pad_support(&self) -> PadSupport {
        match &*self.pads.borrow() {
            Some(pads) if pads.are_refused() => {
                let context = self.context.borrow();
                let wine = context
                    .as_ref()
                    .is_none_or(|it| it.program == Program::Wine);
                PadSupport::Refused { wine }
            }
            Some(_) => PadSupport::Yes,
            None => PadSupport::NoLibrary,
        }
    }

    fn fade(&self, shown: bool) {
        // Without a compositor the window is only its parts, and stays solid.
        if shown {
            self.window.add_css_class("dim");
            self.ui.fade_in();
        } else {
            self.window.remove_css_class("dim");
            self.ui.fade_out();
        }
    }

    /// Games in exclusive fullscreen minimize themselves without the focus.
    /// The launch says so, or it was seen to happen. Over a Wayland window only
    /// layer-shell works, which takes the focus.
    pub fn wants_keep_focus(&self, launch: &Launch) -> bool {
        let wants = launch.provides(KEEP_FOCUS_CAPABILITY)
            || self.ui.needs_keep_focus(&launch.product_id, &launch.id);
        wants && !self.has_wayland_window(launch)
    }

    fn has_wayland_window(&self, launch: &Launch) -> bool {
        match &self.links.games {
            Games::One(dir) => has_wayland_window(dir),
            Games::Registered(overlay) => overlay
                .folder(&launch.id)
                .is_some_and(|dir| has_wayland_window(&dir)),
        }
    }

    /// Back to layer-shell for a game that turned out to have a Wayland window,
    /// unless another one needs the X11 method.
    pub fn restart_for_wayland(&self) {
        let Games::Registered(overlay) = &self.links.games else {
            return;
        };
        let launches = overlay.launches();
        if launches
            .iter()
            .any(|launch| self.has_wayland_window(launch))
        {
            self.restart_if_unneeded();
        }
    }

    /// Whether a launch wants the X11 method, or the player is busy.
    pub fn has_use_for_x11(&self) -> bool {
        let Games::Registered(overlay) = &self.links.games else {
            return true;
        };
        let launches = overlay.launches();
        self.phase.get() != Phase::Closed
            || launches.iter().any(|launch| self.wants_keep_focus(launch))
    }

    /// The product and the launch the bar is about.
    fn game_ids(&self) -> Option<(String, String)> {
        let context = self.context.borrow();
        let launch = &context.as_ref()?.launch;
        Some((launch.product_id.clone(), launch.id.clone()))
    }

    /// Whether the other display method would do better: layer-shell always
    /// takes the focus. On Sway neither works.
    fn can_restart_for_focus(&self) -> bool {
        matches!(self.shell, Shell::Layer(_))
            && self.sway.is_none()
            && self.free_choice
            && self.restart.get().is_some()
    }

    /// A call goes on over this: see [`Self::hand_over_chat`].
    pub fn restart_for_focus(self: &Rc<Self>) {
        if self.can_restart_for_focus() && self.phase.get() == Phase::Closed {
            self.start_again(Some("x11"));
        }
    }

    fn start_again(&self, backend: Option<&'static str>) {
        if let Some(restart) = self.restart.get() {
            restart(backend);
        }
    }

    /// Back to the usual display method once no game needs the other one.
    pub fn restart_when_idle(&self) {
        let games = &self.links.games;
        let none = matches!(games, Games::Registered(overlay) if overlay.launches().is_empty());
        if service::is_for_focus() && none && !self.awaits_games() {
            self.start_again(None);
        }
    }

    /// The same as soon as the player said that a game does not need it after
    /// all.
    fn restart_if_unneeded(&self) {
        if service::is_for_focus() && !self.has_use_for_x11() {
            self.start_again(None);
        }
    }

    /// Reads the frame counter once.
    fn count_frames(&self) {
        let mut context = self.context.borrow_mut();
        let reading = context.as_mut().and_then(|context| {
            if context.frames.is_none() {
                context.frames = Reader::open(&context.dir).ok();
            }
            context.frames.as_ref()?.read().ok()
        });
        // The counter is loaded by a variable, which has not reached this one.
        let apart = Program::Native { sandboxed: true };
        let is_apart = context.as_ref().is_some_and(|it| it.program == apart);
        drop(context);
        self.ui.count(match Counted::from(reading) {
            Counted::Waiting if is_apart => Counted::Apart,
            counted => counted,
        });
    }

    fn has_input(&self) -> bool {
        let drawn = self.window.is_mapped() && self.ui.home_width() > 0;
        if drawn {
            self.cut_to_parts();
        }
        drawn
            && match &self.shell {
                Shell::Layer(_) => self.window.is_active(),
                Shell::X11(grabber) => {
                    grabber.raise(&self.window);
                    self.take_input(grabber)
                }
            }
    }

    fn opened(self: &Rc<Self>) {
        self.phase.set(Phase::Open);
        self.old_page.set(self.sway.as_ref().and_then(Sway::page));
        if let Shell::X11(grabber) = &self.shell {
            self.pointer.set(grabber.pointer(&self.window));
        }
        self.ui.keep_focus();
        self.report_opened();
        // The bar has the keyboard, which it would not get behind a locker.
        // Nothing else says for sure that the screen is free.
        if std::mem::take(&mut self.chat.borrow_mut().locked) {
            self.tell_chat(ToChat::Lock { on: false });
        }
        self.start_chat_if_shown();
        self.follow_page();
        if self.pads.borrow().is_some() {
            let bar = Rc::downgrade(self);
            glib::timeout_add_local(PAD_TICK, move || {
                match bar.upgrade().filter(|bar| bar.phase.get() == Phase::Open) {
                    Some(bar) => {
                        bar.read_pads();
                        glib::ControlFlow::Continue
                    }
                    None => glib::ControlFlow::Break,
                }
            });
        }
        let bar = Rc::downgrade(self);
        glib::timeout_add_local(TICK, move || {
            match bar.upgrade().filter(|bar| bar.phase.get() == Phase::Open) {
                Some(bar) => {
                    bar.tick();
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            }
        });
    }

    /// Says where everything is, in the coordinates the session's pointer uses.
    fn report_opened(&self) {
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
        let (home, buttons) = self.ui.home();
        let buttons: serde_json::Map<_, _> = buttons
            .iter()
            .map(|(name, button)| (name.to_string(), json!(place(button))))
            .collect();
        let widgets: serde_json::Map<_, _> = self
            .ui
            .visible()
            .into_iter()
            .map(|kind| (kind.title().into(), json!(place(&self.ui.frame(kind)))))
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
            "panel": place(&home),
            "buttons": buttons,
            "widgets": widgets,
            "suspend": self.ui.suspend_button().map(|button| place(&button)),
        }));
    }

    fn read_pads(self: &Rc<Self>) {
        let pointer = self.ui.is_in_chat();
        let events = self.pads.borrow_mut().as_mut().map(|p| p.poll(pointer));
        let Some(events) = events else { return };
        self.ui.set_pads(self.pad_support());
        if events.used {
            self.pad_used.set(Instant::now());
        }
        if events.used && self.resting.get() && self.is_locked_now(true) {
            return self.make_room_for_lock();
        }
        // The player may be in another program by now.
        let unfocused = self.unfocused.get() > 0 || self.chat.borrow().blurred;
        if unfocused || self.refused.get() > 0 || self.closing.get().is_some() {
            return;
        }
        for (family, press) in events.presses {
            self.ui.press(family, press);
            if self.closing.get().is_some() {
                return;
            }
        }
        let steers = self.ui.is_in_chat() && self.chat.borrow().focused;
        if steers && events.stick != (0.0, 0.0) {
            let (x, y) = events.stick;
            self.tell_chat(ToChat::Pointer {
                dx: x * POINTER_STEP,
                dy: y * POINTER_STEP,
            });
        }
    }

    // The chat.

    fn tell_chat(&self, line: ToChat) {
        if let Some(chat) = &self.chat.borrow().chat {
            chat.send(line);
        }
    }

    fn output(&self) -> Option<Output> {
        let (x, y, scale) = self.origin.get();
        let name = self.game.borrow().as_ref()?.output.name.clone();
        let (x, y) = (x / scale, y / scale);
        Some(Output { name, x, y })
    }

    fn set_chat_phase(&self, phase: ChatPhase) {
        self.ui.chat_phase.replace(phase);
        self.ui.render_call();
    }

    /// How this bar gets on screen, in the chat's words.
    fn display(&self) -> &'static str {
        match &self.shell {
            Shell::Layer(_) => "layer",
            Shell::X11(_) => "x11",
        }
    }

    /// Why the chat's window cannot be over this game, if so.
    fn keeps_chat_out(&self) -> Option<&'static str> {
        let side = self.chat.borrow();
        if self.keep_focus.get() {
            Some("This game minimizes itself as soon as another window has the keyboard.")
        } else if side.chat.is_some() && side.display != self.display() {
            Some("The call started in another game. Discord can open here once it is over.")
        } else {
            None
        }
    }

    /// What the widget shows of a chat that runs.
    fn running_phase(&self) -> ChatPhase {
        let player = {
            let context = self.context.borrow();
            context.as_ref().and_then(|c| c.launch.player.clone())
        };
        let (same, ready) = {
            let side = self.chat.borrow();
            (side.player == player, side.ready)
        };
        match self.keeps_chat_out() {
            _ if !same => ChatPhase::OtherPlayer,
            Some(why) => ChatPhase::KeptOut(why),
            None if ready => ChatPhase::Ready,
            None => ChatPhase::Starting,
        }
    }

    /// Whether this game's Player has signed out while it runs. A chat for them
    /// would keep sign-ins again.
    fn is_signed_out(&self) -> bool {
        let context = self.context.borrow();
        let signed_out = self.signed_out.borrow();
        context
            .as_ref()
            .is_some_and(|context| signed_out.contains(&context.launch.id))
    }

    /// It is a browser, so it is started only when somebody wants to see it.
    fn start_chat_if_shown(self: &Rc<Self>) {
        if self.phase.get() == Phase::Closed
            || *self.ui.chat_phase.borrow() != ChatPhase::Off
            || !self.ui.visible().contains(&Kind::Discord)
        {
            return;
        }
        if self.is_signed_out() {
            return self.set_chat_phase(ChatPhase::SignedOut);
        }
        if self.sway.as_ref().is_some_and(Sway::puts_new_ones_under) {
            let reason = "It needs Sway 1.10 or newer. This one would show it under the bar.";
            return self.chat_is_unavailable(reason.into());
        }
        if let Some(why) = self.keeps_chat_out() {
            return self.set_chat_phase(ChatPhase::KeptOut(why));
        }
        let display = self.display();
        let output = self.output();
        let player = self
            .context
            .borrow()
            .as_ref()
            .and_then(|context| context.launch.player.clone());
        match Chat::start(player.clone(), display, output) {
            Ok((chat, events)) => {
                self.listen_to_chat(events, chat, player, display);
                self.set_chat_phase(ChatPhase::Starting);
            }
            Err(error) => {
                self.chat_is_unavailable(if error.kind() == std::io::ErrorKind::NotFound {
                    "Ferestre's program for Discord is not installed.".to_string()
                } else {
                    format!("It did not start: {error}.")
                });
            }
        }
    }

    fn listen_to_chat(
        self: &Rc<Self>,
        mut events: UnboundedReceiver<FromChat>,
        chat: Chat,
        player: Option<String>,
        display: &'static str,
    ) {
        let mut side = self.chat.borrow_mut();
        let number = side.number + 1;
        *side = ChatSide {
            chat: Some(chat),
            display,
            player,
            number,
            ..ChatSide::default()
        };
        drop(side);
        let bar = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Some(event) = events.next().await {
                let Some(bar) = bar.upgrade() else { return };
                if bar.chat.borrow().number != number {
                    return;
                }
                bar.chat_says(event);
            }
        });
    }

    /// Before a new start of this program with another display method: a call
    /// must not end because of that. The program after it keeps this process's
    /// number and files, and so can go on with the chat.
    pub fn hand_over_chat(&self) -> Option<Handed> {
        if self.ui.call.borrow().state == CallState::None {
            return None;
        }
        let call = self.ui.call.take();
        let side = self.chat.take();
        side.chat?.hand_over(Known {
            display: side.display.into(),
            player: side.player,
            ready: side.ready,
            game_gone: side.game_gone,
            locked: side.locked,
            site: call.site,
            muted: call.muted,
        })
    }

    /// The other side of [`Self::hand_over_chat`].
    pub fn take_over_chat(self: &Rc<Self>, handed: Handed) {
        let Some((chat, events)) = Chat::take_over(&handed) else {
            return emit(json!({"event": "chat-error", "code": "not-taken-over"}));
        };
        emit(json!({"event": "chat-taken-over"}));
        let known = handed.known;
        let display = if known.display == "layer" {
            "layer"
        } else {
            "x11"
        };
        self.taken_over.set(Some(Instant::now()));
        self.listen_to_chat(events, chat, known.player, display);
        {
            let mut side = self.chat.borrow_mut();
            side.ready = known.ready;
            side.game_gone = known.game_gone;
            side.locked = known.locked;
        }
        self.ui.call.replace(Call {
            state: CallState::Active,
            site: known.site,
            muted: known.muted,
        });
        self.set_chat_phase(self.running_phase());
        self.watch_call();
        // What it said meanwhile may be lost.
        self.tell_chat(ToChat::Repeat);
        // Its game may have ended meanwhile, and nothing would say so.
        let bar = Rc::downgrade(self);
        glib::timeout_add_local_once(GAMES_COME + TICK, move || {
            if let Some(bar) = bar.upgrade() {
                bar.launches_changed();
                bar.restart_when_idle();
            }
        });
    }

    /// Just after a new start the games have yet to find this process.
    fn awaits_games(&self) -> bool {
        self.taken_over
            .get()
            .is_some_and(|at| at.elapsed() < GAMES_COME)
    }

    fn chat_is_unavailable(&self, reason: String) {
        emit(json!({"event": "chat-unavailable", "reason": reason}));
        self.set_chat_phase(ChatPhase::Unavailable(reason));
    }

    fn chat_says(self: &Rc<Self>, event: FromChat) {
        let for_another = *self.ui.chat_phase.borrow() == ChatPhase::OtherPlayer;
        match event {
            FromChat::Ready => {
                self.chat.borrow_mut().ready = true;
                self.set_chat_phase(self.running_phase());
            }
            FromChat::Unavailable { .. } if for_another => self.start_chat_afresh(),
            FromChat::Unavailable { reason } => {
                self.leave_chat();
                self.ui.drop_keyboard();
                self.chat_is_unavailable(reason);
            }
            // Its window is hidden.
            FromChat::Focused | FromChat::CloseRequest | FromChat::WantKeyboard { .. }
                if for_another || self.keeps_chat_out().is_some() => {}
            FromChat::Focused if self.phase.get() == Phase::Open => {
                {
                    let mut chat = self.chat.borrow_mut();
                    (chat.focused, chat.blurred) = (true, false);
                }
                match &self.shell {
                    Shell::Layer(layer) => layer.hold_keyboard(&self.window, false),
                    Shell::X11(grabber) => {
                        // Its keys go to the window with the focus from now on.
                        self.drop_grabs(grabber);
                    }
                }
                self.ui.set_in_chat(true);
            }
            FromChat::Focused => {}
            FromChat::Blurred => {
                // The next looks at the focus say whether the player is back
                // in the bar or somewhere else.
                let mut chat = self.chat.borrow_mut();
                if std::mem::take(&mut chat.focused) {
                    chat.blurred = true;
                }
            }
            FromChat::CloseRequest => self.leave_chat(),
            FromChat::Call { site, state, muted } => {
                self.ui.call.replace(Call {
                    state,
                    site: site.unwrap_or_default(),
                    muted,
                });
                self.ui.render_call();
                let of_before = self.chat.borrow().display != self.display();
                if state == CallState::None && (for_another || of_before) {
                    self.start_chat_afresh();
                } else {
                    self.end_chat_without_game();
                }
                self.follow_call();
            }
            FromChat::WantKeyboard { on } => self.ui.want_keyboard(on),
            FromChat::Error { code } => {
                emit(json!({"event": "chat-error", "code": code}));
            }
            FromChat::Ended if for_another => self.start_chat_afresh(),
            FromChat::Ended => {
                let phase = self.ui.chat_phase.borrow().clone();
                self.let_game_catch_up();
                self.end_chat();
                // One that said why it cannot work has said more than this.
                self.set_chat_phase(match phase {
                    ChatPhase::Unavailable(_) | ChatPhase::Off => phase,
                    _ => ChatPhase::Crashed,
                });
            }
        }
        self.follow_page();
    }

    /// The input comes back from the chat's window.
    fn leave_chat(&self) {
        let was = {
            let mut chat = self.chat.borrow_mut();
            chat.pointer = false;
            let blurred = std::mem::take(&mut chat.blurred);
            std::mem::take(&mut chat.focused) || blurred
        };
        if was {
            self.tell_chat(ToChat::Focus { on: false });
        }
        if was && self.phase.get() == Phase::Open {
            match &self.shell {
                Shell::Layer(layer) => layer.hold_keyboard(&self.window, true),
                Shell::X11(grabber) => {
                    self.take_input(grabber);
                }
            }
            // The desktop may need a moment.
            self.unfocused.set(0);
        }
        self.ui.set_in_chat(false);
    }

    /// The chat's window went away with the keyboard in it, and the desktop then
    /// offers that to the game. On X11 Wine first waits for the pointer, which
    /// the bar has, and the game stands still until it gets it.
    fn let_game_catch_up(&self) {
        let had = {
            let chat = self.chat.borrow();
            chat.focused || chat.blurred
        };
        if !had || self.phase.get() != Phase::Open {
            return;
        }
        self.chat_gone.set(Some(Instant::now()));
        if let Shell::X11(grabber) = &self.shell {
            grabber.free_pointer(&self.window);
            self.grabbed.set(Grabs {
                pointer: false,
                ..self.grabbed.get()
            });
        }
    }

    /// Wine then takes the focus, and the desktop has the game in front. The
    /// player did not go there.
    fn take_back_from_game(&self) {
        let Some(since) = self.chat_gone.get() else {
            return;
        };
        if let (Shell::Layer(layer), true) = (&self.shell, self.asks_anew.take()) {
            self.unfocused.set(0);
            return layer.hold_keyboard(&self.window, !self.chat.borrow().focused);
        }
        if since.elapsed() > CATCHES_UP_WITHIN {
            return self.chat_gone.set(None);
        }
        let game = self.game.borrow().as_ref().map(|game| game.id);
        let in_front = game.and_then(|game| self.lookup.active_client(game));
        if in_front.is_some() && in_front != game {
            return;
        }
        let lost = self.lost_focus();
        match &self.shell {
            Shell::Layer(layer) if lost && in_front.is_some() => {
                // KWin gives the keyboard to a window that begins to want it.
                layer.hold_keyboard(&self.window, false);
                self.asks_anew.set(true);
                self.unfocused.set(0);
            }
            Shell::Layer(_) => {}
            Shell::X11(grabber) if lost => {
                self.take_input(grabber);
                self.unfocused.set(0);
            }
            Shell::X11(grabber) if self.lookup.x11.nested && self.ticks.get().is_multiple_of(2) => {
                // GNOME can miss one of these changes, and then gives the keys
                // to a window of its own. In an X11 session the keys follow the
                // focus, and a window manager would give that to the game again.
                let active = self.lookup.x11.active().ok().flatten();
                if active != game.and_then(WindowId::x11) && active != grabber.id(&self.window) {
                    grabber.renew_focus(&self.window);
                }
            }
            Shell::X11(_) => {}
        }
    }

    /// Ends the program. What it still says does not count any more.
    fn end_chat(&self) {
        self.leave_chat();
        self.ui.drop_keyboard();
        let side = self.chat.take();
        self.chat.borrow_mut().number = side.number + 1;
        if let Some(chat) = side.chat {
            chat.quit(false);
        }
        self.ui.call.take();
        self.set_chat_phase(ChatPhase::Off);
    }

    fn start_chat_afresh(self: &Rc<Self>) {
        self.end_chat();
        self.start_chat_if_shown();
    }

    /// The window wants it ended, with a call in it. It does not start again by
    /// itself in the same game, and after a sign-out in none of that Player's.
    pub fn end_chat_for(self: &Rc<Self>, why: &ChatEnd) {
        let is_meant = |of: &Option<String>| match why {
            ChatEnd::TurnedOff => true,
            ChatEnd::SignedOut { player } => of == player,
        };
        let ends = {
            let side = self.chat.borrow();
            side.chat.is_some() && is_meant(&side.player)
        };
        if ends {
            self.end_chat();
        }
        if let (ChatEnd::SignedOut { .. }, Games::Registered(overlay)) = (why, &self.links.games) {
            let all = overlay.launches().into_iter();
            let theirs = all.filter(|launch| is_meant(&launch.player));
            let mut signed_out = self.signed_out.borrow_mut();
            signed_out.extend(theirs.map(|launch| launch.id));
        }
        let plays = {
            let context = self.context.borrow();
            context.as_ref().is_some_and(|c| is_meant(&c.launch.player))
        };
        if plays && self.chat.borrow().chat.is_none() {
            self.set_chat_phase(match why {
                ChatEnd::TurnedOff => ChatPhase::TurnedOff,
                ChatEnd::SignedOut { .. } => ChatPhase::SignedOut,
            });
        }
        // It may have been in the way of this game's own.
        self.start_chat_if_shown();
        self.follow_page();
    }

    /// The chat is for one Player. With a game of another one it starts afresh,
    /// and during a call it asks first, and is out of sight until then.
    fn follow_player(self: &Rc<Self>) {
        let before = self.ui.chat_phase.borrow().clone();
        if self.chat.borrow().chat.is_none() {
            if matches!(before, ChatPhase::KeptOut(_)) {
                // The game may do without the focus by now.
                self.set_chat_phase(ChatPhase::Off);
            }
            return;
        }
        if matches!(before, ChatPhase::Unavailable(_)) {
            return;
        }
        let now = self.running_phase();
        let idle = self.ui.call.borrow().state == CallState::None;
        if now == ChatPhase::OtherPlayer && idle {
            self.start_chat_afresh();
        } else if now != before {
            if matches!(now, ChatPhase::OtherPlayer | ChatPhase::KeptOut(_)) {
                self.leave_chat();
                self.ui.drop_keyboard();
            }
            self.set_chat_phase(now);
        }
        self.follow_page();
    }

    /// The chat stays for a call, and goes with its Player's last game
    /// otherwise.
    fn end_chat_without_game(self: &Rc<Self>) {
        let has_game = match &self.links.games {
            Games::One(_) => self.context.borrow().is_some(),
            Games::Registered(overlay) => {
                let side = self.chat.borrow();
                let launches = overlay.launches();
                launches.iter().any(|launch| launch.player == side.player)
            }
        };
        if self.chat.borrow().chat.is_none() || (!has_game && self.awaits_games()) {
            return;
        }
        if !has_game && self.ui.call.borrow().state == CallState::None {
            return self.start_chat_afresh();
        }
        let shows = {
            let over = &self.chat.borrow().over;
            over.as_ref().is_some_and(|over| self.is_running(over))
        };
        let told = self.chat.borrow().game_gone;
        if !has_game && !shows && !told {
            // It goes on in a small window of its own, until the player is in a
            // game again.
            self.chat.borrow_mut().game_gone = true;
            self.tell_chat(ToChat::GameGone);
        }
    }

    fn is_running(&self, launch: &str) -> bool {
        match &self.links.games {
            Games::One(_) => true,
            Games::Registered(overlay) => overlay.launches().iter().any(|l| l.id == launch),
        }
    }

    /// The launch the bar was last about has ended.
    pub fn launches_changed(self: &Rc<Self>) {
        let Games::Registered(overlay) = &self.links.games else {
            return;
        };
        let launches = overlay.launches();
        self.signed_out
            .borrow_mut()
            .retain(|id| launches.iter().any(|launch| launch.id == *id));
        let id = self.context.borrow().as_ref().map(|c| c.launch.id.clone());
        if id.is_some_and(|id| launches.iter().all(|launch| launch.id != id)) {
            self.finish_close("game-gone");
            self.drop_pins();
            self.pin_game.take();
            self.notices.borrow_mut().clear();
            self.notice.take();
            self.context.take();
        }
        if self.ui.call.borrow().state != CallState::None {
            // The player may be in another one already.
            self.look_for_game();
        }
        self.end_chat_without_game();
        if launches.iter().any(|launch| self.wants_keep_focus(launch)) {
            self.restart_for_focus();
        }
    }

    /// Whether no game is left, and no call either.
    pub fn is_without_games(&self) -> bool {
        matches!(&self.links.games, Games::Registered(overlay) if overlay.launches().is_empty())
            && self.ui.call.borrow().state == CallState::None
    }

    /// What depends on where the page's parts are.
    fn follow_page(&self) {
        if self.phase.get() == Phase::Closed {
            return;
        }
        self.cut_to_parts();
        let place = self
            .ui
            .chat_place()
            .filter(|_| self.phase.get() == Phase::Open && !self.fading.get())
            .map(|place| {
                let whole = |value: f32| value.round() as i32;
                [
                    whole(place.x()),
                    whole(place.y()),
                    whole(place.width()),
                    whole(place.height()),
                ]
            });
        let before = std::mem::replace(&mut self.chat.borrow_mut().place, place);
        if before == place {
            return;
        }
        match place {
            Some([x, y, width, height]) => {
                let output = self.output();
                self.tell_chat(ToChat::Place {
                    x,
                    y,
                    width,
                    height,
                    output,
                });
                if before.is_none() {
                    self.tell_chat(ToChat::Show);
                }
            }
            None => {
                self.tell_chat(ToChat::Hide);
                self.leave_chat();
            }
        }
    }

    /// Without a compositor: the window is only where its parts are.
    fn cut_to_parts(&self) {
        let (Shell::X11(grabber), Some(before)) = (&self.shell, &mut *self.cut.borrow_mut()) else {
            return;
        };
        let scale = self.origin.get().2 as f32;
        let parts: Vec<_> = self
            .ui
            .rects()
            .iter()
            .map(|part| {
                (
                    (part.x() * scale) as i16,
                    (part.y() * scale) as i16,
                    (part.width() * scale).ceil() as u16,
                    (part.height() * scale).ceil() as u16,
                )
            })
            .collect();
        if *before != parts {
            if let Some(id) = grabber.id(&self.window) {
                let _ = self.lookup.x11.cut(id, Some(&parts));
            }
            *before = parts;
        }
    }

    // What stays while the bar is closed.

    fn drop_pins(&self) {
        self.pin_round.set(self.pin_round.get().wrapping_add(1));
        self.pins_watched.set(false);
        self.sign.take();
        self.pins.borrow_mut().clear();
        self.ui.give_back_pins();
    }

    /// A call began, ended, or was muted.
    fn follow_call(self: &Rc<Self>) {
        if self.ui.call.borrow().state == CallState::None {
            return;
        }
        self.watch_call();
        let game = self.pin_game.borrow().clone();
        if self.phase.get() == Phase::Closed && !self.pins_watched.get() {
            if let Some(game) = game.filter(|game| !self.lookup.is_over(game)) {
                self.show_pins(game);
            }
        }
    }

    /// Desktops keep notifications from fullscreen games, so this is all that
    /// shows a player with the bar closed that somebody can hear them. It stays
    /// also over what they go to from the game.
    fn mind_sign(&self, screen: &Screen, area: Rect, game: WindowId) {
        let heard = {
            let call = self.ui.call.borrow();
            call.state == CallState::Active && !call.muted
        };
        if heard == self.sign.borrow().is_some() {
            return;
        }
        emit(json!({"event": "microphone-sign", "shown": heard}));
        self.sign.replace(heard.then(|| {
            let at = Rect {
                x: area.x + (area.width - SIGN) / 2,
                y: area.y + SIGN_TOP,
                width: SIGN,
                height: SIGN,
            };
            self.put_up(screen, microphone_sign().upcast_ref(), at, game)
        }));
    }

    /// Leaves the pinned widgets on screen, and during a call the sign of the
    /// microphone, and watches the game for them. Without any of that nothing
    /// is left running.
    fn show_pins(self: &Rc<Self>, game: GameWindow) {
        if self.is_locked(&game) {
            self.tell_lock();
            return self.show_pins_after_lock(game);
        }
        let Ok((screen, whole)) = self.screen(&game) else {
            return;
        };
        let area = part_of(&game, whole);
        self.drop_pins();
        let pins = if self.is_about_shown() {
            self.ui.take_pins()
        } else {
            Vec::new()
        };
        let pins: Vec<_> = pins
            .into_iter()
            .map(|(_, widget, at)| self.put_up(&screen, &widget, at, game.id))
            .collect();
        let calling = |bar: &Bar| bar.ui.call.borrow().state != CallState::None;
        if pins.is_empty() && !calling(self) {
            return;
        }
        self.pins.replace(pins);
        self.pins_watched.set(true);
        self.mind_sign(&screen, area, game.id);
        let bar = Rc::downgrade(self);
        let (id, round) = (game.id, self.pin_round.get());
        self.pin_game.replace(Some(game.clone()));
        glib::timeout_add_local(PIN_TICK, move || {
            let Some(bar) = bar
                .upgrade()
                .filter(|bar| bar.phase.get() == Phase::Closed && bar.pin_round.get() == round)
            else {
                return glib::ControlFlow::Break;
            };
            if bar.lookup.is_over(&game) || (bar.pins.borrow().is_empty() && !calling(&bar)) {
                bar.drop_pins();
                return glib::ControlFlow::Break;
            }
            if bar.is_locked(&game) {
                bar.tell_lock();
                bar.show_pins_after_lock(game.clone());
                return glib::ControlFlow::Break;
            }
            if let Some(next) = bar.lookup.next_of(&game) {
                bar.show_pins(next);
                return glib::ControlFlow::Break;
            }
            bar.mind_sign(&screen, area, id);
            let in_front = bar.lookup.active_client(id);
            // Only over the game, and not over what the player went to.
            let shown = in_front == Some(id) && bar.lookup.is_shown(id);
            for pin in &*bar.pins.borrow() {
                pin.set_shown(shown);
                if shown {
                    bar.keep_over(pin, id);
                }
            }
            // But the microphone is on wherever the player is.
            if let Some(sign) = &*bar.sign.borrow() {
                bar.keep_over(sign, in_front.unwrap_or(id));
            }
            if shown && !bar.pins.borrow().is_empty() {
                bar.count_frames();
            }
            glib::ControlFlow::Continue
        });
    }

    /// Brings the pinned widgets back once nothing is locked and the player is
    /// in the game again.
    fn show_pins_after_lock(self: &Rc<Self>, mut game: GameWindow) {
        self.drop_pins();
        if self.ui.pinned().is_empty() {
            return;
        }
        let round = self.pin_round.get();
        self.pin_game.replace(Some(game.clone()));
        let bar = Rc::downgrade(self);
        glib::timeout_add_local(UNLOCK_TICK, move || {
            let Some(bar) = bar
                .upgrade()
                .filter(|bar| bar.phase.get() == Phase::Closed && bar.pin_round.get() == round)
            else {
                return glib::ControlFlow::Break;
            };
            if bar.lookup.is_over(&game) {
                return glib::ControlFlow::Break;
            }
            if let Some(next) = bar.lookup.next_of(&game) {
                game = next;
            }
            let back =
                bar.lookup.active_client(game.id) == Some(game.id) && bar.lookup.is_shown(game.id);
            if !back || bar.is_locked(&game) {
                return glib::ControlFlow::Continue;
            }
            bar.show_pins(game.clone());
            glib::ControlFlow::Break
        });
    }

    /// The next notice, if none is on screen. It is not kept for later when its
    /// game is not in front: the list has it.
    fn show_notice(self: &Rc<Self>) {
        if self.notice.borrow().is_some() || self.notices.borrow().is_empty() {
            return;
        }
        let open = self.phase.get() != Phase::Closed;
        let in_front = if open {
            let launch = self.game_ids().map(|(_, launch)| launch);
            self.game.borrow().clone().zip(launch)
        } else {
            self.find_game()
                .ok()
                .map(|(game, _, launch)| (game, launch.id))
        };
        let in_front = in_front.filter(|(game, _)| {
            let locked = !open && self.is_locked(game);
            if locked {
                self.tell_lock();
            }
            !locked
        });
        let Some((game, launch)) = in_front else {
            self.notices.borrow_mut().clear();
            return;
        };
        let ours = |of: &Option<String>| of.as_ref().is_none_or(|of| *of == launch);
        self.notices.borrow_mut().retain(|(of, _)| ours(of));
        let Some((_, achievement)) = self.notices.borrow_mut().pop_front() else {
            return;
        };
        let Ok((screen, whole)) = self.screen(&game) else {
            return;
        };
        let area = part_of(&game, whole);
        let notice = unlock_notice(&achievement, &self.ui.pictures);
        // Measured with the look it will have.
        let probe = gtk::Window::builder()
            .css_classes(["passive"])
            .child(&notice)
            .build();
        let (_, width, ..) = notice.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, ..) = notice.measure(gtk::Orientation::Vertical, width);
        probe.set_child(gtk::Widget::NONE);
        probe.destroy();
        let width = width.min(area.width - 32);
        let at = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + area.height - height - if open { 90 } else { 56 },
            width,
            height,
        };
        // The open bar's page would dim it.
        let own = match &self.shell {
            Shell::X11(grabber) if open => grabber.id(&self.window).map(WindowId::X11),
            _ => None,
        };
        let shown = self.put_up(&screen, notice.upcast_ref(), at, own.unwrap_or(game.id));
        self.notice.replace(Some(shown));
        let round = self.notice_round.get().wrapping_add(1);
        self.notice_round.set(round);
        emit(json!({"event": "notice", "id": achievement.id}));
        let bar = Rc::downgrade(self);
        glib::timeout_add_local_once(NOTICE, move || {
            if let Some(bar) = bar.upgrade().filter(|b| b.notice_round.get() == round) {
                bar.notice.take();
                bar.show_notice();
            }
        });
    }

    /// Shows a widget or a notice. On X11 it takes its place just over this
    /// window first, so that it is under a screen locker that has just come.
    fn put_up(&self, screen: &Screen, child: &gtk::Widget, at: Rect, over: WindowId) -> Passive {
        let passive = Passive::new(&self.shell, screen, child, at);
        if let Shell::X11(grabber) = &self.shell {
            if let Some((id, over)) = grabber.id(passive.window()).zip(over.x11()) {
                WidgetExt::display(passive.window()).sync();
                let _ = self.lookup.x11.put_over(id, over);
            }
        }
        passive.set_shown(true);
        passive
    }

    fn keep_over(&self, passive: &Passive, client: WindowId) {
        if let Shell::X11(grabber) = &self.shell {
            if let Some((id, client)) = grabber.id(passive.window()).zip(client.x11()) {
                let _ = self.lookup.x11.keep_over(id, client);
            }
        }
    }

    fn pause(&self, at_most: Duration) {
        let context = self.context.borrow();
        let Some(context) = context.as_ref() else {
            return;
        };
        if let Some(pause) = &context.pause {
            pause.pause(at_most);
        }
        if !context.holds_pads() {
            self.links.hold.keep(hold::Game {
                folder: context.dir.clone(),
                hidraw_is_held: false,
                is_native: context.program != Program::Wine,
            });
        }
    }

    fn resume(&self) {
        let context = self.context.borrow();
        if let Some(pause) = context.as_ref().and_then(|c| c.pause.as_ref()) {
            pause.resume();
        }
    }

    /// Whether the player went to another program's window, or to a workspace
    /// without the game. The panel itself is in neither list.
    fn other_is_active(&self) -> bool {
        let game = self.game.borrow().as_ref().map(|game| game.id);
        if let (Some(sway), Some(WindowId::X11(game))) = (&self.sway, game) {
            if sway.shows(game) == Some(false) {
                return true;
            }
        }
        if game.is_some_and(|game| self.is_elsewhere(game)) {
            return true;
        }
        let active = game.and_then(|game| self.lookup.active_client(game));
        active.is_some() && active != game
    }

    /// Whether the desktop changed to one without the game. The panel is on
    /// every desktop, and KWin says so nowhere else.
    fn is_elsewhere(&self, game: WindowId) -> bool {
        let (before, was_there) = self.desktop.get();
        let now = self.lookup.current_desktop(game);
        was_there && now != before && now.is_some_and(|now| self.lookup.is_on_another(game, now))
    }

    /// Whether the open panel has lost the focus. This is how switching to a
    /// native Wayland window shows, which X11 does not know.
    /// The chat's window having it is not that.
    fn lost_focus(&self) -> bool {
        if self.chat.borrow().focused {
            return false;
        }
        match &self.shell {
            Shell::Layer(_) => !self.window.is_active(),
            Shell::X11(_) if self.keep_focus.get() => {
                // The game should have it.
                let game = self.game.borrow().as_ref().map(|game| game.id);
                let in_front = game.and_then(|game| self.lookup.active_client(game));
                self.chat.borrow().blurred && in_front != game
            }
            Shell::X11(grabber) => self.focus.get().is_some() && !grabber.has_focus(&self.window),
        }
    }

    /// Whether the keyboard may only be on its way between the panel and the
    /// chat. A chat that lost it to somebody else says so.
    fn may_hand_over(&self) -> bool {
        let chat = self.chat.borrow();
        chat.chat.is_some() && !chat.blurred
    }

    /// Takes the keyboard, the focus and the pointer, in the order in which
    /// Wine lets go of them: see [`crate::x11`]. False while something of that
    /// is missing. The next call goes on from there.
    fn take_input(&self, grabber: &Grabber) -> bool {
        if !self.take_grabs(grabber, true, false) {
            return false;
        }
        if !self.keep_focus.get() && !grabber.has_focus(&self.window) {
            let Some(before) = grabber.take_focus(&self.window) else {
                return false;
            };
            // Coming back from the chat, that is the chat's window.
            if self.focus.get().is_none() {
                self.focus.set(Some(before));
            }
        }
        self.take_grabs(grabber, true, true)
    }

    /// Takes the grabs that are missing. False if another program has one, such
    /// as a screen locker. The pointer comes second: Wine lets go of a confined
    /// one only then.
    fn take_grabs(&self, grabber: &Grabber, keyboard: bool, pointer: bool) -> bool {
        let mut held = self.grabbed.get();
        held.keyboard = held.keyboard || (keyboard && grabber.grab_keyboard(&self.window));
        let has_keyboard = held.keyboard || !keyboard;
        let lent = self.chat_gone.get();
        let pointer = pointer && lent.is_none_or(|since| since.elapsed() > CATCH_UP);
        held.pointer =
            held.pointer || (pointer && has_keyboard && grabber.grab_pointer(&self.window));
        self.grabbed.set(held);
        grabber.watchdog.mind(held != Grabs::default());
        has_keyboard && (held.pointer || !pointer)
    }

    fn drop_grabs(&self, grabber: &Grabber) {
        grabber.ungrab(&self.window);
        grabber.watchdog.mind(false);
        self.grabbed.take();
    }

    /// Sees to it that the panel has the X11 grabs while somebody is there, and
    /// that nobody else misses them while nobody is.
    fn mind_grabs(self: &Rc<Self>, grabber: &Grabber) {
        // A Wayland compositor locks the screen whatever XWayland's programs do.
        let idle =
            !self.lookup.x11.nested && self.lookup.x11.idle().is_some_and(|idle| idle > IDLE_LIMIT);
        if idle {
            return self.rest(grabber);
        }
        self.stop_resting();
        let keyboard = !self.chat.borrow().focused;
        let over_chat = grabber
            .pointer(&self.window)
            .is_some_and(|at| self.is_over_chat(at));
        if over_chat {
            // Clicks there are the chat's. Everything else on this output is
            // under this window or that one.
            self.let_pointer_out(grabber);
        } else {
            self.chat.borrow_mut().pointer = false;
        }
        if self.take_grabs(grabber, keyboard, !over_chat) {
            self.refused.set(0);
        } else if keyboard && !self.grabbed.get().keyboard {
            let game = self.game.borrow().clone();
            return if game.is_some_and(|game| self.is_locked(&game)) {
                self.make_room_for_lock()
            } else {
                self.finish_close("locked")
            };
        } else if keyboard {
            self.refused.set(self.refused.get() + 1);
            if self.refused.get() > POINTER_REFUSALS {
                self.finish_close("locked");
            }
            return;
        }
        // With the keyboard in the chat, a menu of its page can have the
        // pointer. The chat's window is over this one.
        if self.chat.borrow().place.is_none() {
            // Not over a screen locker, which would have the grabs.
            let notice = self.notice.borrow();
            let notice = notice.as_ref().and_then(|n| grabber.id(n.window()));
            match notice.zip(grabber.id(&self.window)) {
                Some((notice, own)) => {
                    let _ = self.lookup.x11.raise_both(notice, own);
                }
                None => grabber.raise(&self.window),
            }
        }
    }

    /// Nobody has used the keyboard or mouse for a while. A screen locker on a
    /// timer needs them now, also while the player has a controller: that needs
    /// no grab, and the X server does not count it.
    fn rest(self: &Rc<Self>, grabber: &Grabber) {
        // Coming back from the chat with a controller takes them once more.
        if self.grabbed.get() != Grabs::default() {
            self.drop_grabs(grabber);
        }
        if !self.resting.replace(true) {
            self.chat.borrow_mut().pointer = false;
            self.refused.set(0);
            let game = self.game.borrow().as_ref().and_then(|game| game.id.x11());
            if let (true, Some(game)) = (self.keep_focus.get(), game) {
                // It has the focus, and would get the key that wakes the bar.
                let _ = self.lookup.x11.hold_keys(game);
            }
        }
        if self.is_locked_now(self.ticks.get().is_multiple_of(5)) {
            self.make_room_for_lock();
        } else if self.keep_focus.get() && self.pad_used.get().elapsed() > IDLE_LIMIT {
            self.finish_close("idle");
        }
    }

    fn stop_resting(&self) {
        if self.resting.take() && self.keep_focus.get() {
            let game = self.game.borrow().as_ref().and_then(|game| game.id.x11());
            if let Some(game) = game {
                let _ = self.lookup.x11.release_keys(game);
            }
        }
    }

    /// Whether the screen is locked, while the panel is up and has not got the
    /// grabs itself. `closely` also finds a locker that has no window and says
    /// nothing, by its grab. That takes the keyboard for an instant, so it is
    /// not for all the time.
    fn is_locked_now(&self, closely: bool) -> bool {
        if self.grabbed.get() != Grabs::default() {
            return self.locked.borrow().is_locked(Instant::now());
        }
        let game = self.game.borrow().clone();
        game.is_some_and(|game| self.is_locked(&game))
            || (closely
                && !self.lookup.x11.nested
                && self.lookup.x11.keyboard_is_taken().unwrap_or(false))
    }

    /// A place in X11 pixels, against the chat's window.
    fn is_over_chat(&self, (x, y): (f64, f64)) -> bool {
        let (left, top, scale) = self.origin.get();
        let Some([cx, cy, width, height]) = self.chat.borrow().place else {
            return false;
        };
        let (x, y) = (
            (x - f64::from(left)) / f64::from(scale) - f64::from(cx),
            (y - f64::from(top)) / f64::from(scale) - f64::from(cy),
        );
        (0.0..f64::from(width)).contains(&x) && (0.0..f64::from(height)).contains(&y)
    }

    fn let_pointer_out(&self, grabber: &Grabber) {
        if !std::mem::replace(&mut self.chat.borrow_mut().pointer, true) {
            grabber.free_pointer(&self.window);
            self.grabbed.set(Grabs {
                pointer: false,
                ..self.grabbed.get()
            });
        }
    }

    fn tick(self: &Rc<Self>) {
        self.pause(OPEN_LIFE);
        let ticks = self.ticks.get() + 1;
        self.ticks.set(ticks);
        if ticks.is_multiple_of(5) && self.ui.is_watched(Kind::Performance) {
            self.count_frames();
        }
        if ticks.is_multiple_of(10) {
            self.ui.show_clock();
        }
        self.follow_page();
        let game = self.game.borrow().clone();
        let next = game.as_ref().and_then(|game| self.lookup.next_of(game));
        if next.is_some() {
            self.game.replace(next.clone());
            // The desktop puts it in front.
            self.chat_gone.set(Some(Instant::now()));
        }
        let Some(game) = next.or(game) else {
            return self.finish_close("game-gone");
        };
        if !self.lookup.exists(game.id) {
            let without = self.without.get() + 1;
            self.without.set(without);
            if without < NEXT_WITHIN && !self.lookup.is_over(&game) {
                return;
            }
            return self.finish_close("game-gone");
        }
        self.without.set(0);
        if self.minds_minimizing() {
            let id = game.id;
            if !self.lookup.is_shown(id) {
                let hidden = self.hidden.get() + 1;
                self.hidden.set(hidden);
                let by_itself = ticks - hidden < MINIMIZES_WITHIN && !self.keep_focus.get();
                return if !by_itself || self.is_elsewhere(id) {
                    // The player put it away, or left it.
                    self.finish_close("switched")
                } else if hidden >= GONE_FOR {
                    self.learn_keep_focus()
                };
            }
            self.hidden.set(0);
        }
        self.take_back_from_game();
        let unfocused = if self.lost_focus() {
            self.unfocused.get() + 1
        } else {
            0
        };
        self.unfocused.set(unfocused);
        if unfocused == 0 && self.chat.borrow().blurred {
            // The player is back in the bar.
            self.leave_chat();
        }
        let patience = if self.may_hand_over() {
            UNFOCUSED_WITH_CHAT
        } else {
            UNFOCUSED_FOR
        };
        if self.other_is_active() || unfocused >= patience {
            return self.finish_close("switched");
        }
        if let Some((reason, since)) = self.closing.get() {
            if since.elapsed() > RELEASE_DEADLINE {
                return self.finish_close(reason);
            }
        }
        if let Shell::X11(grabber) = &self.shell {
            self.mind_grabs(grabber);
        }
    }

    /// Sway knows no minimized windows.
    fn minds_minimizing(&self) -> bool {
        matches!(self.links.games, Games::Registered(_)) && self.sway.is_none()
    }

    /// The game went away when the bar took the focus. The next time the bar
    /// leaves the focus alone.
    fn learn_keep_focus(self: &Rc<Self>) {
        let game = self.game.borrow().as_ref().map(|game| game.id);
        if let Some(WindowId::Kwin(_)) = game {
            // There is no other way to be over this one.
            return self.finish_close("minimized");
        }
        if let Some((product, launch)) = self.game_ids() {
            self.ui.saw_minimize(&product, &launch);
        }
        self.finish_close("minimized");
        // Once the game is back, and before the player tries again.
        let bar = self.clone();
        glib::timeout_add_local_once(RETURN_DEADLINE + TICK, move || bar.restart_for_focus());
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
            if self.takes_a_click_back(event) {
                return glib::Propagation::Stop;
            }
            if let (Shell::X11(grabber), Some((x, y))) = (&self.shell, event.position()) {
                let (left, top, scale) = self.origin.get();
                let on_screen = (
                    f64::from(left) + x * f64::from(scale),
                    f64::from(top) + y * f64::from(scale),
                );
                if self.phase.get() == Phase::Open && self.is_over_chat(on_screen) {
                    self.let_pointer_out(grabber);
                }
            }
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
        let mut own = false;
        if down && self.closing.get().is_none() {
            if let Some(key) = event.downcast_ref::<gdk::KeyEvent>() {
                if self.is_shortcut(key) {
                    self.request_close_after("shortcut");
                } else {
                    own = self.ui.key(key.keyval(), key.modifier_state());
                    if !own && key.keyval() == gdk::Key::Escape {
                        self.request_close_after("escape");
                    }
                }
            } else {
                // The player is back from the chat's window.
                self.leave_chat();
                if !self.is_inside(event) {
                    self.request_close_after("outside");
                }
            }
        }
        if down {
            self.held.borrow_mut().insert(held);
        } else {
            self.held.borrow_mut().remove(&held);
        }
        if self.closing.get().is_none() {
            return if own {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            };
        }
        self.close_if_released();
        glib::Propagation::Stop
    }

    /// After each change of the page GTK asks the X server for the pointer and
    /// makes up a motion, without a time, from the answer. A button can be up
    /// there while its release is still on the way to us. GTK would then drop
    /// the press, and the click with it.
    fn takes_a_click_back(&self, event: &gdk::Event) -> bool {
        event.event_type() == gdk::EventType::MotionNotify
            && event.time() == gdk::CURRENT_TIME
            && self
                .held
                .borrow()
                .contains(&Held::Button(gdk::BUTTON_PRIMARY))
            && !event
                .modifier_state()
                .contains(gdk::ModifierType::BUTTON1_MASK)
    }

    /// The key that opens the bar, with exactly its modifiers.
    fn is_shortcut(&self, key: &gdk::KeyEvent) -> bool {
        let shortcut = self.shortcut.borrow();
        let Some(wanted) = &*shortcut else {
            return false;
        };
        let state = key.modifier_state();
        let modifiers = [
            (wanted.ctrl, gdk::ModifierType::CONTROL_MASK),
            (wanted.alt, gdk::ModifierType::ALT_MASK),
            (wanted.shift, gdk::ModifierType::SHIFT_MASK),
            (wanted.logo, gdk::ModifierType::SUPER_MASK),
        ];
        // Unshifted, in each of the keyboard's layouts, as it was grabbed.
        let symbols = WidgetExt::display(&self.window).map_keycode(key.keycode());
        modifiers
            .into_iter()
            .all(|(wanted, mask)| state.contains(mask) == wanted)
            && symbols.is_some_and(|symbols| {
                symbols
                    .iter()
                    .any(|(at, symbol)| at.level() == 0 && symbol.into_glib() == wanted.keysym)
            })
    }

    fn is_inside(&self, event: &gdk::Event) -> bool {
        let Some((x, y)) = event.position() else {
            return false;
        };
        let (left, top) = self.window.surface_transform();
        let point = graphene::Point::new((x - left) as f32, (y - top) as f32);
        self.ui
            .rects()
            .iter()
            .any(|part| part.contains_point(&point))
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
        if self.held.borrow().is_empty() && !self.fading.replace(true) {
            // The input stays here until the page is gone.
            self.fade(false);
            self.follow_page();
            let bar = self.clone();
            glib::timeout_add_local_once(FADE, move || {
                // It may have closed for another reason since.
                if bar.fading.get() {
                    bar.finish_close(reason);
                }
            });
        }
    }

    fn finish_close(self: &Rc<Self>, reason: &'static str) {
        let phase = self.phase.get();
        if phase == Phase::Closed {
            return;
        }
        let reopen = self.reopen.take();
        self.fading.set(false);
        // The player is somewhere else already, or going there, or a screen
        // locker is about to take over. The focus is not the panel's to give.
        let leave = matches!(reason, "switched" | "locked" | "other-game")
            || self.other_is_active()
            || (phase == Phase::Open && self.lost_focus() && !self.may_hand_over());
        self.phase.set(Phase::Closed);
        self.stop_resting();
        if let Shell::X11(grabber) = &self.shell {
            let (place, focus) = (self.pointer.take(), self.focus.take());
            if let Some(place) = place.filter(|_| !leave) {
                grabber.move_pointer(&self.window, place);
            }
            self.drop_grabs(grabber);
            if let Some(focus) = focus.filter(|_| !leave) {
                grabber.return_focus(&self.window, focus);
            }
        }
        self.window.set_visible(false);
        self.resume();
        self.pads.take();
        if matches!(reason, "locked" | "game-gone" | "quit") {
            self.links.hold.let_go_now();
        } else {
            self.links.hold.let_go();
        }
        if self.chat.borrow_mut().place.take().is_some() {
            self.tell_chat(ToChat::Hide);
        }
        {
            let mut chat = self.chat.borrow_mut();
            (chat.focused, chat.blurred, chat.pointer) = (false, false, false);
        }
        self.fade(false);
        self.ui.closed();
        WidgetExt::display(&self.window).flush();
        emit(json!({"event": "closed", "reason": reason}));
        self.cover.take();
        let game = self.game.take();
        // During a call it is also where to look for a screen locker.
        self.pin_game.replace(game.clone());
        match (reason, game.clone()) {
            ("quit", _) | (_, None) => {}
            ("game-gone", Some(game)) if self.lookup.is_over(&game) => {}
            // Without the input something may be over everything, such as a
            // screen locker.
            ("locked" | "no-input", Some(game)) => self.show_pins_after_lock(game),
            (_, Some(game)) if !reopen => self.show_pins(game),
            _ => {}
        }
        if self.forgot.take() {
            // Once the game has the input again.
            let bar = self.clone();
            glib::timeout_add_local_once(RETURN_DEADLINE + TICK, move || {
                bar.restart_if_unneeded();
            });
        }
        let next = self.next.take();
        if let Some(next) = next.filter(|_| reason == "other-game") {
            self.bring_up(next);
        }
        let Some(game) = game.filter(|_| !leave) else {
            return;
        };
        if reopen {
            let bar = self.clone();
            glib::timeout_add_local_once(Duration::from_millis(60), move || bar.open());
        }
        if matches!(self.shell, Shell::X11(_)) && !self.keep_focus.get() {
            // The game's connection to X11 is another one than GTK's.
            WidgetExt::display(&self.window).sync();
            self.offer_focus(game.id);
        }
        // The launch minimises the game now. To ask for it again would bring it
        // back in the middle of that, and it would not be suspended.
        if reason == "suspend" {
            return;
        }
        // Xbox's page is about to come up and has the focus then.
        let wait = if reason == "page" {
            PAGE_COMES
        } else {
            Duration::ZERO
        };
        self.watch_return(game.id, wait);
    }

    fn offer_focus(&self, game: WindowId) {
        if let Some(game) = game.x11() {
            let _ = self.lookup.x11.offer_focus(game);
        }
    }

    /// To another game that runs. This one goes on if it cannot be suspended.
    fn go_to(self: &Rc<Self>, product: &str, suspend: bool) {
        let window = match &self.links.games {
            Games::One(_) => None,
            Games::Registered(overlay) => {
                let mut all = overlay.launches().into_iter();
                let launch = all.find(|launch| launch.product_id.eq_ignore_ascii_case(product));
                launch.and_then(|launch| {
                    self.lookup.window_of(Of {
                        folder: &overlay.folder(&launch.id)?,
                        may_be_native: launch.native,
                    })
                })
            }
        };
        match window {
            Some(window) => {
                self.next.set(Some(window));
                if suspend {
                    self.links.sources.request(Request::Suspend);
                }
                self.request_close("other-game");
            }
            None => self.ui.games.has_no_window(product),
        }
    }

    /// Asks a launch's game to close its window, if it is a Linux program: Wine
    /// cannot be asked to do it then.
    pub fn close_native(&self, launch: &Launch) -> Option<StopResult> {
        let Games::Registered(overlay) = &self.links.games else {
            return None;
        };
        self.lookup.close_native(Of {
            folder: &overlay.folder(&launch.id)?,
            may_be_native: launch.native,
        })
    }

    /// Puts that game in front, as a taskbar would.
    fn bring_up(self: &Rc<Self>, game: WindowId) {
        let bar = self.clone();
        let started = Instant::now();
        glib::timeout_add_local(TICK, move || {
            if bar.phase.get() != Phase::Closed {
                return glib::ControlFlow::Break;
            }
            let shown = bar.lookup.is_shown(game);
            let there = shown && bar.lookup.active_client(game) == Some(game);
            if matches!(bar.shell, Shell::X11(_)) && shown {
                bar.offer_focus(game);
            }
            if there || !bar.lookup.exists(game) || started.elapsed() > RETURN_DEADLINE {
                emit(json!({"event": "focus", "game_active": there, "asked_for_focus": true}));
                return glib::ControlFlow::Break;
            }
            match (&bar.sway, game) {
                (Some(sway), WindowId::X11(game)) => sway.go_to_x11(game),
                _ => bar.lookup.activate(game),
            }
            glib::ControlFlow::Continue
        });
    }

    /// Sees to it that the game is in front again, unless the player picks
    /// something else.
    fn watch_return(self: &Rc<Self>, game: WindowId, wait: Duration) {
        let bar = self.clone();
        let started = Instant::now() + wait;
        let mut asked = false;
        glib::timeout_add_local(Duration::from_millis(150), move || {
            if bar.phase.get() != Phase::Closed {
                return glib::ControlFlow::Break;
            }
            let active = bar.lookup.active_client(game);
            let back = active == Some(game) && bar.lookup.is_shown(game);
            let other = active.is_some_and(|id| id != game);
            if !other && Instant::now() < started {
                if let Some(sway) = &bar.sway {
                    let page = sway.page().filter(|page| Some(*page) > bar.old_page.get());
                    if let Some(page) = page {
                        sway.go_to(page);
                        emit(
                            json!({"event": "focus", "game_active": false, "asked_for_focus": false}),
                        );
                        return glib::ControlFlow::Break;
                    }
                }
                return glib::ControlFlow::Continue;
            }
            let over =
                back || other || !bar.lookup.exists(game) || started.elapsed() > RETURN_DEADLINE;
            if !over {
                // The desktop normally goes back to the game by itself. A game
                // that minimized itself has to be asked for, and once more
                // when it is back on screen.
                asked = true;
                bar.lookup.activate(game);
                if matches!(bar.shell, Shell::X11(_)) && bar.lookup.is_shown(game) {
                    bar.offer_focus(game);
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
        self.drop_pins();
        self.notice.take();
        if let Some(chat) = self.chat.take().chat {
            chat.quit(true);
        }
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
