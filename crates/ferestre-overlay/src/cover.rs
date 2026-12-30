//! `ferestre-overlay --cover`: a game's last picture, on the screen while the game is
//! put aside or comes back. What it is told, and by whom, is in
//! `ferestre_core::suspend::cover`; what follows from that in [`sequence`].
//!
//! It has the keyboard and the mouse meanwhile, so that nothing the player types for
//! the game reaches another program. A game that starts or goes on gets the keyboard
//! with its window, under the picture, and keeps it: a game that loses that again may
//! pause or minimise itself. So the picture does not stay long then, and a click
//! or a controller's B still takes it away.
//!
//! The process ends once nothing is shown and nobody is connected. If it hangs or
//! crashes, the desktop is there again.

mod look;
mod screen;
mod sequence;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::Thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ferestre_core::bar::{next, pads};
use ferestre_core::paths::Paths;
use ferestre_core::running;
use ferestre_core::suspend::cover::{artwork, socket, Ask, Said, Whose};
use ferestre_core::suspend::{Games, State};
use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gdk, glib};
use look::Kept;
use screen::{How, Scene, Screen};
use sequence::{Act, Doing, Sequence, Ticket};

use crate::watchdog::Watchdog;
use crate::{backend, layer};

const LOOKS: Duration = Duration::from_millis(100);
/// A new game's first window can be a launcher's, which goes again.
const LAUNCHES_IN: Duration = Duration::from_millis(400);
/// How long the window of a game that goes on, or of a new one, may be black before
/// the picture makes way for that.
const STAYS_BLACK: Duration = Duration::from_secs(1);
const STARTS_BLACK: Duration = Duration::from_secs(10);

enum Event {
    Asked(u64, Ask),
    /// The connection is over.
    HungUp(u64),
    /// What there is to show for a ticket, if anything.
    Found(Ticket, How, Option<Found>),
    /// Whoever asked for a picture gets none.
    OnlyKept(u64),
    Drawn(Ticket),
    /// Escape, B or a click.
    Dismissed,
    /// What comes next is in front.
    Turned(String),
}

/// A game's picture or artwork, read by a thread.
struct Found {
    kept: Option<Kept>,
    art: Option<gdk::Texture>,
}

/// What is being done, and how to take the picture away.
fn words(doing: Doing) -> [&'static str; 2] {
    let hide = "Press Esc or B to hide this.";
    match doing {
        Doing::Saving => [
            "Suspending… You can continue from here later.",
            "Press Esc or B to hide this. The game is still being suspended.",
        ],
        Doing::Next => ["Suspended", hide],
        Doing::Loading | Doing::Drawing => ["Coming back…", hide],
        // Escape is the game's own once its window is there.
        Doing::Starting => [
            "Starting…",
            "Click, or press B on a controller, to hide this.",
        ],
        Doing::Again => [
            "It could not go on. Starting it again…",
            "Click, or press B on a controller, to hide this.",
        ],
    }
}

/// Somebody who is connected.
struct Asker {
    to: UnixStream,
    /// The launches that they suspend, with the file for its picture, and resume.
    leaves: Option<(String, Option<PathBuf>)>,
    comes: Option<String>,
    is_over: Arc<AtomicBool>,
}

struct Cover {
    paths: Paths,
    games: Games,
    layer: layer::LayerShell,
    send: UnboundedSender<Event>,
    askers: RefCell<HashMap<u64, Asker>>,
    sequence: RefCell<Sequence>,
    /// Whose picture each ticket is.
    whose: RefCell<HashMap<Ticket, (Whose, Doing, u64)>>,
    screen: RefCell<Option<Rc<Screen>>>,
    /// The window that is in front since the picture went, and who asked for that
    /// before it was known.
    front: RefCell<Option<String>>,
    waits: Cell<Option<u64>>,
    /// The picture that is there, for the threads that wait for something with it, or 0.
    shown: Arc<AtomicU64>,
    /// The game that runs behind that picture is the one on it.
    is_own: Cell<bool>,
    /// While a picture is there, B is looked for, by one thread: SDL bears no second.
    reads_pads: Arc<AtomicBool>,
    reader: RefCell<Option<Thread>>,
    watchdog: Watchdog,
    /// Whoever writes a picture down or has SDL loaded has one of these too.
    writes: Arc<()>,
    quit: glib::MainLoop,
}

impl Cover {
    fn hear(self: &Rc<Self>, event: Event) {
        let now = Instant::now();
        match event {
            Event::Asked(by, ask) => self.asked(by, ask, now),
            Event::HungUp(by) => {
                if let Some(asker) = self.askers.borrow_mut().remove(&by) {
                    asker.is_over.store(true, Ordering::SeqCst);
                    if let Some((id, Some(file))) = asker.leaves {
                        let (games, writes) = (self.games.clone(), self.writes.clone());
                        std::thread::spawn(move || {
                            games.tidy_picture(&id, &file);
                            drop(writes);
                        });
                    }
                }
                let act = self.sequence.borrow_mut().hung_up(by);
                self.act(act);
            }
            Event::Found(ticket, how, found) => self.found(ticket, how, found, now),
            Event::OnlyKept(by) => self.say(by, &Said::Shown(false)),
            Event::Drawn(ticket) => {
                let act = self.sequence.borrow_mut().drawn(ticket);
                self.act(act);
            }
            Event::Dismissed => {
                let doing = self.sequence.borrow_mut().dismiss(now);
                match doing {
                    None => {}
                    // The game may be put aside still. What is next is in front then.
                    Some(Doing::Saving | Doing::Next) => self.turn_then_leave(),
                    // The game that comes is, or will be.
                    Some(_) => self.act(Act::Leave),
                }
            }
            Event::Turned(id) => {
                if let Some(by) = self.waits.take() {
                    self.say(by, &Said::Front(id.clone()));
                }
                self.front.replace(Some(id));
                self.act(Act::Leave);
            }
        }
        self.end_if_over();
    }

    fn asked(self: &Rc<Self>, by: u64, ask: Ask, now: Instant) {
        match ask {
            Ask::Leaves(whose, file) => {
                self.front.take();
                if let Some(asker) = self.askers.borrow_mut().get_mut(&by) {
                    asker.leaves = whose.id.clone().map(|id| (id, file));
                }
                if !self.begin(whose.clone(), Doing::Saving, by, now) {
                    self.keep_only(whose, by);
                }
            }
            Ask::InTime => {
                if self.sequence.borrow_mut().is_saving(by) {
                    if let Some(screen) = &*self.screen.borrow() {
                        self.layer.hold_keyboard(&screen.window, true);
                    }
                }
            }
            Ask::Comes(whose) => {
                if let Some(asker) = self.askers.borrow_mut().get_mut(&by) {
                    asker.comes = whose.id.clone();
                }
                self.begin(whose, Doing::Loading, by, now);
            }
            Ask::Starts(whose) => drop(self.begin(whose, Doing::Starting, by, now)),
            Ask::Saved => {
                let act = self
                    .sequence
                    .borrow_mut()
                    .saved(by, next::is_changing(&self.paths), now);
                match act {
                    Act::Leave => {
                        self.waits.set(Some(by));
                        self.turn_then_leave();
                    }
                    act => {
                        self.act(act);
                        let front = self.front.borrow().clone();
                        self.say(by, &Said::Front(front.unwrap_or_default()));
                    }
                }
            }
            Ask::Runs => {
                let ticket = self.sequence.borrow_mut().runs(by, now);
                if let Some(ticket) = ticket {
                    let askers = self.askers.borrow();
                    let id = askers.get(&by).and_then(|asker| asker.comes.clone());
                    let of = self.whose.borrow().get(&ticket).map(|it| it.0.id.clone());
                    // Or it was quicker than its picture, and an earlier game's is there.
                    self.is_own.set(of == Some(id.clone()));
                    if self.is_own.get() {
                        // It is where the game was by the time the game has drawn.
                        if let Some(screen) = &*self.screen.borrow() {
                            screen.come_forward();
                        }
                    }
                    self.wait_for(ticket, id);
                }
            }
            Ask::Again => {
                let ticket = self.sequence.borrow_mut().again(by, now);
                let Some((ticket, is_shown)) = ticket else {
                    return;
                };
                let whose = self.whose.borrow_mut().get_mut(&ticket).map(|it| {
                    it.1 = Doing::Again;
                    it.0.clone()
                });
                // Or it is seen to once its picture is there.
                if let Some(whose) = whose.filter(|_| is_shown) {
                    self.act(Act::Say(Doing::Again));
                    self.wait_for_start(ticket, whose);
                }
            }
            Ask::Leave => {
                let act = self.sequence.borrow_mut().leave();
                self.act(act);
            }
        }
    }

    /// The game goes behind another one's picture. It has its own when it comes back.
    fn keep_only(&self, whose: Whose, by: u64) {
        let (games, send, writes) = (self.games.clone(), self.send.clone(), self.writes.clone());
        let (is_over, file) = (self.is_over(by), self.file_of(by));
        std::thread::spawn(move || {
            let id = whose.id.unwrap_or_default();
            let kept = Kept::take(&games.processes(&id));
            let _ = send.unbounded_send(Event::OnlyKept(by));
            if let Ok(kept) = kept {
                keep(&games, &id, file.as_deref(), &kept, &is_over);
            }
            drop(writes);
        });
    }

    /// Whether this connection has ended, from then on.
    fn is_over(&self, by: u64) -> Arc<AtomicBool> {
        let askers = self.askers.borrow();
        askers.get(&by).map_or_else(
            || Arc::new(AtomicBool::new(true)),
            |asker| asker.is_over.clone(),
        )
    }

    /// Where the picture of the game that `by` suspends is to be kept.
    fn file_of(&self, by: u64) -> Option<PathBuf> {
        self.askers.borrow().get(&by)?.leaves.as_ref()?.1.clone()
    }

    /// Returns whether there is something to wait for.
    fn begin(self: &Rc<Self>, whose: Whose, doing: Doing, by: u64, now: Instant) -> bool {
        let ticket = self
            .sequence
            .borrow_mut()
            .begin(&whose.product_id, doing, by, now);
        let Some(ticket) = ticket else { return false };
        self.whose
            .borrow_mut()
            .insert(ticket, (whose.clone(), doing, by));
        let (games, paths, send) = (self.games.clone(), self.paths.clone(), self.send.clone());
        let (writes, is_over) = (self.writes.clone(), self.is_over(by));
        let file = self.file_of(by);
        // Something has to follow what is there.
        let goes_on = self.sequence.borrow().is_shown();
        std::thread::spawn(move || {
            let id = whose.id.as_deref().unwrap_or_default();
            let (how, kept) = match doing {
                Doing::Saving => (How::AtOnce, Kept::take(&games.processes(id)).ok()),
                _ => {
                    let file = games.picture(id);
                    (How::Fading, file.and_then(|it| Kept::read(&it).ok()))
                }
            };
            let is_there = match (&kept, doing) {
                (Some(kept), Doing::Saving) => kept.place.front,
                (kept, _) => kept.is_some() || goes_on,
            };
            let has_picture = kept.as_ref().is_some_and(|kept| kept.picture.is_some());
            let art = (is_there && !has_picture)
                .then(|| artwork(&paths, &whose.product_id))
                .flatten()
                .and_then(|file| gdk::Texture::from_filename(file).ok());
            let keeps = (doing == Doing::Saving)
                .then(|| {
                    kept.as_ref()
                        .map(|it| (it.place.clone(), it.picture.clone()))
                })
                .flatten();
            let found = is_there.then_some(Found { kept, art });
            let _ = send.unbounded_send(Event::Found(ticket, how, found));
            if let Some((place, picture)) = keeps {
                keep(
                    &games,
                    id,
                    file.as_deref(),
                    &Kept { place, picture },
                    &is_over,
                );
            }
            drop(writes);
        });
        true
    }

    fn found(self: &Rc<Self>, ticket: Ticket, how: How, found: Option<Found>, now: Instant) {
        let Some((whose, doing, by)) = self.whose.borrow().get(&ticket).cloned() else {
            return;
        };
        let is_up = self
            .sequence
            .borrow_mut()
            .come(ticket, found.is_some(), now);
        let shown = match found.filter(|_| is_up) {
            Some(found) => self.show(ticket, &whose, doing, by, how, found),
            None => false,
        };
        if !shown {
            self.whose.borrow_mut().remove(&ticket);
            if doing == Doing::Saving {
                self.say(by, &Said::Shown(false));
            }
        }
    }

    fn show(
        self: &Rc<Self>,
        ticket: Ticket,
        whose: &Whose,
        doing: Doing,
        by: u64,
        how: How,
        found: Found,
    ) -> bool {
        let place = found.kept.as_ref().map(|kept| &kept.place);
        let output = place.map(|place| place.output.as_str());
        let Some(screen) = self.screen_for(output, doing != Doing::Saving) else {
            let act = self.sequence.borrow_mut().leave();
            self.act(act);
            return false;
        };
        let picture = found.kept.as_ref().and_then(|kept| kept.picture.as_ref());
        let texture = picture.and_then(look::Picture::texture);
        let rect = place.filter(|_| texture.is_some()).map(|place| {
            // The screen may have another size by now.
            let size = screen.size();
            let across = size.width() / place.size.0 as f32;
            let down = size.height() / place.size.1 as f32;
            let (left, top, width, height) = place.rect;
            gtk::graphene::Rect::new(
                left as f32 * across,
                top as f32 * down,
                width as f32 * across,
                height as f32 * down,
            )
        });
        let (left, top, width, height) = picture.map_or((0.0, 0.0, 1.0, 1.0), look::Picture::inner);
        let scene = Scene {
            name: whose.name.clone(),
            picture: texture.or(found.art),
            rect,
            part: gtk::graphene::Rect::new(left, top, width, height),
        };
        let cover = Rc::downgrade(self);
        screen.show(scene, words(doing), how, move || {
            if let Some(cover) = cover.upgrade().filter(|_| doing == Doing::Saving) {
                cover.say(by, &Said::Shown(true));
            }
        });
        // Only the last one is spoken of from here on.
        self.whose.borrow_mut().retain(|other, _| *other >= ticket);
        self.shown.store(ticket, Ordering::Relaxed);
        if matches!(doing, Doing::Starting | Doing::Again) {
            self.wait_for_start(ticket, whose.clone());
        }
        self.read_pads();
        true
    }

    /// The window on this output, which stays where it is if the next game's is
    /// not there. A new one has the keyboard at once if it `holds` that.
    fn screen_for(self: &Rc<Self>, output: Option<&str>, holds: bool) -> Option<Rc<Screen>> {
        let there = self.screen.borrow().clone();
        let named = |monitor: &gdk::Monitor| monitor.connector().as_deref() == output;
        if let Some(screen) = &there {
            if output.is_none() || named(&screen.monitor) {
                return there;
            }
        }
        let monitors = gdk::Display::default()?.monitors();
        let all = || monitors.iter::<gdk::Monitor>().flatten();
        let monitor = all().find(named).or_else(|| all().next())?;
        let screen = Rc::new(Screen::new(&monitor, |window| {
            self.layer.prepare_cover(window, &monitor, holds);
        }));
        let keys = gtk::EventControllerKey::new();
        let send = self.send.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                let _ = send.unbounded_send(Event::Dismissed);
            }
            glib::Propagation::Stop
        });
        screen.window.add_controller(keys);
        let click = gtk::GestureClick::builder().button(0).build();
        let send = self.send.clone();
        click.connect_pressed(move |_, _, _, _| {
            let _ = send.unbounded_send(Event::Dismissed);
        });
        screen.window.add_controller(click);
        if let Some(earlier) = self.screen.replace(Some(screen.clone())) {
            self.layer.let_through(&earlier.window);
            let window = earlier.window.clone();
            earlier.leave(false, move || window.destroy());
        }
        Some(screen)
    }

    fn act(self: &Rc<Self>, act: Act) {
        match act {
            Act::Nothing => {}
            Act::Say(doing) => {
                if let Some(screen) = &*self.screen.borrow() {
                    screen.say(words(doing));
                }
            }
            Act::GiveWay => self.go(self.is_own.take()),
            Act::Leave => self.go(false),
        }
    }

    /// Take the window away. It takes no more input from here on.
    fn go(self: &Rc<Self>, forward: bool) {
        self.reads_pads.store(false, Ordering::Relaxed);
        self.shown.store(0, Ordering::Relaxed);
        let Some(screen) = self.screen.take() else {
            return;
        };
        self.layer.let_through(&screen.window);
        let coming = self.sequence.borrow().is_coming();
        self.whose
            .borrow_mut()
            .retain(|ticket, _| Some(*ticket) == coming);
        let cover = Rc::downgrade(self);
        let window = screen.window.clone();
        // It keeps itself until then.
        let keeps = screen.clone();
        screen.leave(forward, move || {
            drop(keeps);
            window.destroy();
            if let Some(cover) = cover.upgrade() {
                cover.end_if_over();
            }
        });
    }

    /// What is behind the picture is put in order first.
    fn turn_then_leave(self: &Rc<Self>) {
        let send = self.send.clone();
        std::thread::spawn(move || {
            let id = look::turn().unwrap_or_default();
            let _ = send.unbounded_send(Event::Turned(id));
        });
    }

    /// Tell when the game of this launch has drawn.
    fn wait_for(self: &Rc<Self>, ticket: Ticket, id: Option<String>) {
        let (games, send) = (self.games.clone(), self.send.clone());
        let shown = self.shown.clone();
        std::thread::spawn(move || {
            if let Some(id) = id {
                look::wait_until_drawn(&games, &id, STAYS_BLACK, || {
                    shown.load(Ordering::Relaxed) == ticket
                });
            }
            let _ = send.unbounded_send(Event::Drawn(ticket));
        });
    }

    /// The same for one that has only just been started.
    fn wait_for_start(self: &Rc<Self>, ticket: Ticket, whose: Whose) {
        let (games, send) = (self.games.clone(), self.send.clone());
        let shown = self.shown.clone();
        std::thread::spawn(move || {
            let is_wanted = || shown.load(Ordering::Relaxed) == ticket;
            let mut was_there = false;
            while is_wanted() {
                std::thread::sleep(LAUNCHES_IN);
                // Stop can land after exec and before the new launch has
                // written its record. The previous record may still be there.
                let next = games.find(&whose.product_id);
                let Some(game) = next.filter(|g| Some(&g.record.id) != whose.id.as_ref()) else {
                    if was_there || whose.launcher_ended() {
                        break;
                    }
                    continue;
                };
                was_there = true;
                if game.state == State::Running && !games.processes(&game.record.id).is_empty() {
                    look::wait_until_drawn(&games, &game.record.id, STARTS_BLACK, || {
                        is_wanted() && games.find(&whose.product_id).is_some()
                    });
                    break;
                }
            }
            let _ = send.unbounded_send(Event::Drawn(ticket));
        });
    }

    fn say(&self, by: u64, said: &Said) {
        if let Some(asker) = self.askers.borrow().get(&by) {
            let _ = writeln!(&asker.to, "{}", serde_json::json!(said));
        }
    }

    /// B on any controller, once it works.
    fn read_pads(&self) {
        if self.reads_pads.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Some(reader) = &*self.reader.borrow() {
            return reader.unpark();
        }
        let (reads, send) = (self.reads_pads.clone(), self.send.clone());
        let writes = Arc::downgrade(&self.writes);
        let reader = std::thread::spawn(move || loop {
            while !reads.load(Ordering::Relaxed) {
                std::thread::park();
            }
            // The process does not end meanwhile.
            let Some(_writes) = writes.upgrade() else {
                return;
            };
            read_pads(&reads, &send);
        });
        self.reader.replace(Some(reader.thread().clone()));
    }

    fn look(self: &Rc<Self>) {
        let goes_on = next::is_changing(&self.paths);
        let act = self.sequence.borrow_mut().look(goes_on, Instant::now());
        self.act(act);
        self.watchdog.mind(self.screen.borrow().is_some());
        self.end_if_over();
    }

    fn end_if_over(&self) {
        let is_over = self.sequence.borrow().is_over()
            && self.screen.borrow().is_none()
            && self.askers.borrow().is_empty()
            && Arc::strong_count(&self.writes) == 1
            && gtk::Window::list_toplevels().is_empty();
        if is_over {
            self.quit.quit();
        }
    }
}

/// Say when B is pressed, for as long as a picture is there.
fn read_pads(reads: &AtomicBool, send: &UnboundedSender<Event>) {
    let is_there = || reads.load(Ordering::Relaxed);
    let by = Instant::now() + sequence::HOLDS;
    let mut all = None;
    let mut held = true;
    while is_there() {
        std::thread::sleep(Duration::from_millis(30));
        if all.is_none() && Instant::now() >= by && is_there() {
            all = Some(pads::Pads::load());
        }
        let Some(Some(all)) = &mut all else { continue };
        let is_down = all
            .sample()
            .iter()
            .any(|pad| pad.input.buttons & pads::B != 0);
        if is_down && !held {
            let _ = send.unbounded_send(Event::Dismissed);
        }
        held = is_down;
    }
}

/// Keep a game's picture for when it comes back.
fn keep(games: &Games, id: &str, file: Option<&Path>, kept: &Kept, is_over: &AtomicBool) {
    let Some(file) = file else { return };
    if let Err(error) = kept.write(file) {
        eprintln!("ferestre-overlay: the game's picture is not kept: {error:#}");
    }
    // Whoever resumes or ends the game removes it, but that may be over by now.
    if is_over.load(Ordering::SeqCst) {
        games.tidy_picture(id, file);
    }
}

/// Pass on what is asked over a connection until that ends.
fn serve(stream: UnixStream, by: u64, send: UnboundedSender<Event>) {
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str(&line) {
                Ok(ask) => drop(send.unbounded_send(Event::Asked(by, ask))),
                Err(error) => eprintln!("ferestre-overlay: the cover was asked: {error}"),
            }
        }
        let _ = send.unbounded_send(Event::HungUp(by));
    });
}

pub fn run() -> Result<()> {
    let paths = Paths::from_env()?;
    if !layer::take_restarted() {
        if !backend::compositor_has_layer_shell()? || !backend::compositor_is_kwin() {
            bail!("only KWin shows a game's picture while it is suspended");
        }
        if !layer::library_loads() {
            bail!("the GTK4 layer-shell library is missing");
        }
        return Err(layer::restart_with_library()).context("restarting with layer-shell");
    }
    let dir = paths
        .var("XDG_RUNTIME_DIR")
        .context("no runtime directory")?;
    let socket = socket(&PathBuf::from(dir));
    let folder = socket.parent().context("no folder")?;
    std::fs::create_dir_all(folder)?;
    let _lock =
        running::try_lock(&folder.join("cover.lock"))?.context("another one has just started")?;
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    gdk::set_allowed_backends("wayland");
    gtk::init()?;
    let layer = layer::LayerShell::load().context("the layer-shell library is gone")?;
    if !layer.is_supported() {
        bail!("the compositor refused layer-shell");
    }
    let css = gtk::CssProvider::new();
    css.load_from_data("window.cover { background: none; }");
    let display = gdk::Display::default().context("no display")?;
    // Over the player's own style too, which Plasma writes as well.
    gtk::style_context_add_provider_for_display(
        &display,
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
    );
    let (send, mut events) = unbounded();
    let quit = glib::MainLoop::new(None, false);
    let cover = Rc::new(Cover {
        games: Games::of(&paths),
        paths,
        layer,
        send: send.clone(),
        askers: RefCell::default(),
        sequence: RefCell::default(),
        whose: RefCell::default(),
        screen: RefCell::default(),
        front: RefCell::default(),
        waits: Cell::default(),
        shown: Arc::default(),
        is_own: Cell::default(),
        reads_pads: Arc::default(),
        reader: RefCell::default(),
        watchdog: Watchdog::start(),
        writes: Arc::default(),
        quit: quit.clone(),
    });
    let (connected, mut connections) = unbounded();
    // Safety: standard input is ours, and nothing else here reads it.
    let first = UnixStream::from(unsafe { OwnedFd::from_raw_fd(0) });
    let _ = connected.unbounded_send(first);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if connected.unbounded_send(stream).is_err() {
                return;
            }
        }
    });
    let of = cover.clone();
    glib::spawn_future_local(async move {
        let mut by = 0;
        while let Some(stream) = connections.next().await {
            by += 1;
            let _ = stream.set_write_timeout(Some(Duration::from_millis(100)));
            let Ok(to) = stream.try_clone() else { continue };
            let asker = Asker {
                to,
                leaves: None,
                comes: None,
                is_over: Arc::default(),
            };
            of.askers.borrow_mut().insert(by, asker);
            serve(stream, by, send.clone());
        }
    });
    let of = cover.clone();
    glib::spawn_future_local(async move {
        while let Some(event) = events.next().await {
            of.hear(event);
        }
    });
    glib::timeout_add_local(LOOKS, move || {
        cover.look();
        glib::ControlFlow::Continue
    });
    quit.run();
    let _ = std::fs::remove_file(&socket);
    Ok(())
}
