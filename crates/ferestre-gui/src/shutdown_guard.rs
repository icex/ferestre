//! `ferestre-gui --shutdown-guard`: warns before a shutdown, a restart or a
//! sign-out for as long as any game is suspended. See
//! `ferestre_core::shutdown_guard` for who starts it.
//!
//! How, depends on who ends the session. All of it was tried out:
//!
//! - **Plasma** asks the clients of its X session manager first, before it closes
//!   anything: see [`xsmp`]. The shutdown waits for our window.
//! - **GNOME** shows its own window, which lists us with a line of text. If the
//!   player cancels there, ours comes up with the games to resume.
//! - **Neither**, as on Sway: nothing asks. The lock below holds a shutdown up,
//!   and a notification says so beforehand.
//!
//! Beside that logind has two locks of ours on a shutdown, and none on sleep. The
//! one that blocks is for whoever goes past the desktop: a command in a terminal,
//! which shows our text, or an update that restarts the computer by itself. Older
//! systemd (before 257) lets the player's own programs past it. **It must be gone
//! before the desktop shuts down**: Plasma ends the whole session first and only
//! then asks logind, which would leave the computer on with the games lost, and
//! GNOME gives up without a word. The other lock delays a shutdown, for some
//! seconds, in which the games are ended one after the other.
//!
//! The window offers to write the games to the disk first, if that can be done: see
//! `ferestre_core::suspend::at_end`. A thread does that, and the shutdown waits for it: Plasma
//! has a limit only for clients that do not ask the player anything. Without all of the games
//! safe it never goes on by itself then: the player is asked once more.
//!
//! GTK is started only for the window.

use super::*;
use crate::xsmp::{Client, Said};
use ferestre_core::paths::Paths;
use ferestre_core::suspend::at_end::{Fate, Step};
use ferestre_core::suspend::cover::Cover;
use ferestre_core::suspend::{Game, Games, Resumed, State};
use ferestre_core::{notify, running, settings, shutdown_guard as core};
use std::collections::HashMap;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(crate) use core::ARGUMENT;

/// How long the window waits for an answer. As long as KWin does for windows
/// that do not close.
const ANSWER: Duration = Duration::from_secs(120);
/// A save that has come no further for so long is said to take long.
const IS_SLOW: Duration = Duration::from_secs(60);
/// For tests: seconds instead of these two.
const ANSWER_ENV: &str = "FERESTRE_SHUTDOWN_ANSWER_S";
const IS_SLOW_ENV: &str = "FERESTRE_SHUTDOWN_SLOW_S";
/// How long the drives may take to say whether there is room, until the window is shown
/// without them.
const DRIVES_ANSWER: Duration = Duration::from_secs(5);
/// The seconds between two looks whether a game can be saved after all.
const LOOKS_AGAIN: u32 = 4;
/// How long another guard may take to see that there is no game left for it.
const TAKES_OVER: Duration = Duration::from_secs(3);
/// The seconds between two tries to reach what did not answer.
const TRY_AGAIN: u32 = 10;
const CALL: i32 = 5000;
/// After so long without a sign of life the lock that blocks is let go: less than
/// the ten seconds that Plasma waits for a client. See [`Block::watch`].
const HANGS: Duration = Duration::from_secs(8);

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const GNOME: &str = "org.gnome.SessionManager";
const GNOME_PATH: &str = "/org/gnome/SessionManager";
const GNOME_CLIENT: &str = "org.gnome.SessionManager.ClientPrivate";
const PLASMA: &str = "org.kde.ksmserver";
/// There only while Plasma ends the session.
const PLASMA_ENDS: &str = "org.kde.Shutdown";

/// Who asks us before the session ends.
enum Manager {
    NotReached,
    /// Nobody does on this desktop.
    Nobody,
    Xsmp(Rc<Client>),
    /// Our object at GNOME's.
    Gnome(String),
}

/// The lock that blocks, and what it says.
#[derive(Clone)]
struct Block {
    lock: Arc<Mutex<Option<(OwnedFd, String)>>>,
    seen: Arc<Mutex<Instant>>,
    /// The session manager waits for the player's answer, however long.
    is_asked: Arc<AtomicBool>,
}

impl Block {
    /// Held by a guard that hangs, on a disk that does not answer say, it would
    /// block every shutdown for good. So a thread that does nothing else lets it
    /// go then. The guard takes it again if it comes back. If it hangs with its
    /// question on the screen, only its end lets Plasma go on.
    fn watch() -> Block {
        let block = Block {
            lock: Arc::default(),
            seen: Arc::new(Mutex::new(Instant::now())),
            is_asked: Arc::default(),
        };
        let watched = block.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let hangs = hold(&watched.seen).elapsed();
            if hangs > HANGS && watched.set(None) {
                eprintln!("-- the guard hangs, and stops no shutdown meanwhile");
            }
            if hangs > ANSWER && watched.is_asked.load(Relaxed) {
                eprintln!("!! the guard hangs, and ends for the shutdown to go on");
                // Safety: at once, and without what the other thread may hold.
                unsafe { libc::_exit(1) };
            }
        });
        block
    }

    fn is_alive(&self) {
        *hold(&self.seen) = Instant::now();
    }

    /// Returns whether there was one before.
    fn set(&self, lock: Option<(OwnedFd, String)>) -> bool {
        std::mem::replace(&mut *hold(&self.lock), lock).is_some()
    }

    /// Whether there is one that says this, if there is one.
    fn says(&self, why: &str) -> Option<bool> {
        hold(&self.lock).as_ref().map(|(_, said)| said == why)
    }
}

fn hold<T>(what: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the window is to say of the games that would be lost.
struct Outlook {
    games: Vec<Game>,
    fates: Vec<Fate>,
    asked: core::Asked,
}

impl Outlook {
    /// Asks the drives.
    fn of(games: &Games, held: Vec<Game>, goes_on: bool) -> Outlook {
        let fates = games.fates(&held);
        let can_be_saved = |it: &&Fate| matches!(it, Fate::CanBeSaved(_));
        let paths = Paths::from_env().ok();
        let is_on = |paths: &Paths| settings::suspend_over_restart(paths.config_dir());
        let asked = core::Asked {
            games: held.len(),
            can_be_saved: fates.iter().filter(can_be_saved).count(),
            kept: games.on_the_disk(),
            goes_on,
            is_on: paths.as_ref().is_some_and(|it| is_on(it).unwrap_or(false)),
            to_ssd: paths.is_some_and(|it| games.are_kept_on_ssd(&it)),
            ..core::Asked::default()
        };
        Outlook {
            games: held,
            fates,
            asked,
        }
    }

    fn can_be_saved(&self) -> Vec<bool> {
        let can_be = |it: &Fate| matches!(it, Fate::CanBeSaved(_));
        self.fates.iter().map(can_be).collect()
    }

    /// Those to save, and how big each will be.
    fn to_save(&self) -> Vec<(Game, u64)> {
        let all = self.games.iter().zip(&self.fates);
        all.filter_map(|(game, fate)| match fate {
            Fate::CanBeSaved(needs) => Some((game.clone(), *needs)),
            Fate::IsLost(_) => None,
        })
        .collect()
    }
}

/// What stands on the window.
struct Asking {
    window: adw::Window,
    /// The games on it, and whether each can be saved.
    ids: Vec<String>,
    can_be_saved: Vec<bool>,
    goes_on: bool,
    /// When the shutdown goes on by itself, and where that is said.
    until: Option<(Instant, gtk::Label)>,
    /// What is saved if nobody answers until then.
    to_save: Vec<(Game, u64)>,
}

/// What the thread that saves games tells.
#[derive(Default)]
struct Told {
    /// Which of them it is at.
    at: AtomicUsize,
    is_over: AtomicBool,
    /// How much of that one was read back.
    read: AtomicU64,
    /// It is to begin with no other one.
    is_to_stop: AtomicBool,
    /// Why some could not be saved, by launch.
    failed: Mutex<HashMap<String, String>>,
}

/// Games that are being saved, and the window that says so.
struct Saving {
    games: Vec<(Game, u64)>,
    /// Those that the player was told are lost, by launch.
    lost: Vec<String>,
    goes_on: bool,
    told: Arc<Told>,
    thread: JoinHandle<()>,
    window: adw::Window,
    heading: gtk::Label,
    bar: gtk::ProgressBar,
    text: gtk::Label,
    /// Shown once it takes long.
    slow: gtk::Box,
    /// How far it was, and since when.
    last: (usize, Step, Instant),
}

struct Guard {
    games: Games,
    session: gio::DBusConnection,
    system: Option<gio::DBusConnection>,
    main: glib::MainLoop,
    held: RefCell<Vec<Game>>,
    manager: RefCell<Manager>,
    /// The session is ending, unless somebody cancels it.
    is_ending: Cell<bool>,
    block: Block,
    delay: RefCell<Option<OwnedFd>>,
    asking: RefCell<Option<Asking>>,
    /// The drives are asked about these games, for a window. The number tells an answer that
    /// comes too late.
    looking: RefCell<Option<(u32, Vec<String>)>>,
    looks: Cell<u32>,
    saving: RefCell<Option<Saving>>,
    /// Why games could not be saved just now, by launch.
    failed: RefCell<HashMap<String, String>>,
    answer_within: Duration,
    is_slow_after: Duration,
    /// The session manager waits until we have saved.
    is_saving: Cell<bool>,
    is_said: Cell<bool>,
    ticks: Cell<u32>,
    /// When logind may be asked for a lock again.
    locks_from: Cell<u32>,
    /// Those that bring a game back.
    resuming: RefCell<Vec<JoinHandle<()>>>,
}

pub(crate) fn run() -> glib::ExitCode {
    // The name of its process: `running::window_is_open` goes by it, and this is
    // not the window that downloads. Safety: a string that ends with a zero.
    unsafe { libc::prctl(libc::PR_SET_NAME, c"ferestre-guard".as_ptr()) };
    match guard() {
        Ok(true) => glib::ExitCode::SUCCESS,
        // One that was suspended as this one was about to end found a guard, and needs one.
        // A new program, as nothing of this one's is to be there twice.
        Ok(false) => {
            let program = std::env::current_exe().unwrap_or_else(|_| "/proc/self/exe".into());
            let error = std::process::Command::new(program).arg(ARGUMENT).exec();
            eprintln!("!! no warning before a shutdown: {error}");
            glib::ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("!! no warning before a shutdown: {error:#}");
            glib::ExitCode::FAILURE
        }
    }
}

/// Returns whether no game needs a guard any more.
fn guard() -> anyhow::Result<bool> {
    let paths = Paths::from_env()?;
    std::fs::create_dir_all(paths.state_dir())?;
    let file = core::lock_file(paths.state_dir());
    let by = Instant::now() + TAKES_OVER;
    let only = loop {
        if let Some(lock) = running::try_lock(&file)? {
            break lock;
        }
        if Instant::now() > by {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // As which the desktop knows the window, and what it is a part of.
    glib::set_prgname(Some(APP_ID));
    let seconds = |name: &str, usual: Duration| {
        let told = paths.var(name).and_then(|it| it.parse().ok());
        told.map_or(usual, Duration::from_secs)
    };
    let guard = Rc::new(Guard {
        games: Games::of(&paths),
        session: gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?,
        system: gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
            .inspect_err(|error| eprintln!("-- no logind: {error}"))
            .ok(),
        main: glib::MainLoop::new(None, false),
        held: RefCell::default(),
        manager: RefCell::new(Manager::NotReached),
        is_ending: Cell::new(false),
        block: Block::watch(),
        delay: RefCell::default(),
        asking: RefCell::default(),
        looking: RefCell::default(),
        looks: Cell::new(0),
        saving: RefCell::default(),
        failed: RefCell::default(),
        answer_within: seconds(ANSWER_ENV, ANSWER),
        is_slow_after: seconds(IS_SLOW_ENV, IS_SLOW),
        is_saving: Cell::new(false),
        is_said: Cell::new(false),
        ticks: Cell::new(0),
        locks_from: Cell::new(0),
        resuming: RefCell::default(),
    });
    guard.listen();
    if guard.tick().is_continue() {
        let ticking = guard.clone();
        glib::timeout_add_seconds_local(1, move || ticking.tick());
        guard.main.run();
    }
    // With the last game on its way there is nothing more to hold up, but what
    // is still to be done for it has to be.
    guard.block.set(None);
    guard.delay.take();
    for resuming in guard.resuming.take() {
        let _ = resuming.join();
    }
    // See `core::is_there`.
    drop(only);
    Ok(guard.games.put_aside().is_empty())
}

impl Guard {
    /// Once a second.
    fn tick(self: &Rc<Self>) -> glib::ControlFlow {
        self.block.is_alive();
        let mut held = self.games.put_aside();
        if self.block.is_asked.load(Relaxed) || self.saving.borrow().is_some() {
            match self.at_risk() {
                Some(all) => held = all,
                // To save in it, so the shutdown is off.
                None => self.answer(Answer::Stay),
            }
        }
        if self.saving.borrow().is_some() {
            // What is written counts only once it was checked, so none is safe yet.
            self.follow_saves();
            if self.saving.borrow().is_some() {
                self.update_locks();
                self.ticks.set(self.ticks.get().wrapping_add(1));
                return glib::ControlFlow::Continue;
            }
            held = self.games.put_aside();
        }
        if held.is_empty() {
            // Nothing is lost any more.
            self.answer(Answer::GoOn);
            self.held.take();
            let mut resuming = self.resuming.borrow_mut();
            resuming.retain(|one| !one.is_finished());
            if resuming.is_empty() {
                self.main.quit();
                return glib::ControlFlow::Break;
            }
            // What we resume is not through with that, or lives only as long as us.
            self.block.set(None);
            self.delay.take();
            return glib::ControlFlow::Continue;
        }
        self.held.replace(held);
        if self.ticks.get().is_multiple_of(TRY_AGAIN) {
            self.reach_manager();
        }
        self.update_window();
        self.update_locks();
        self.ticks.set(self.ticks.get().wrapping_add(1));
        glib::ControlFlow::Continue
    }

    /// The games that would be lost now, while the player is asked or games are saved. `None` if
    /// one of those that there were goes on, brought back from the taskbar, say.
    fn at_risk(&self) -> Option<Vec<Game>> {
        // First, or one that goes on in between would be in neither.
        let mut held = self.games.put_aside();
        let was_held = self.held.borrow().clone();
        let awake = was_held.iter().filter_map(|game| {
            let runs = || {
                let now = self.games.get(&game.record.id)?;
                (now.state == State::Running && !now.is_moving()).then_some(now)
            };
            let now = runs()?;
            if now.record.suspended_at.is_none() {
                return Some(now);
            }
            // What it was woken for is written a moment later.
            std::thread::sleep(Duration::from_millis(100));
            runs()
        });
        // One that was told to end may be saving: it stays on the list until it is gone.
        let (ending, back): (Vec<_>, Vec<_>) = awake.partition(|game| game.record.closing);
        if !back.is_empty() {
            return None;
        }
        held.retain(|game| ending.iter().all(|it| it.record.id != game.record.id));
        held.extend(ending);
        held.sort_by(|a, b| a.record.id.cmp(&b.record.id));
        Some(held)
    }

    fn call(
        &self,
        name: &str,
        path: &str,
        interface: &str,
        method: &str,
        arguments: glib::Variant,
    ) -> Result<glib::Variant, glib::Error> {
        let flags = gio::DBusCallFlags::NONE;
        let none = gio::Cancellable::NONE;
        self.session.call_sync(
            Some(name),
            path,
            interface,
            method,
            Some(&arguments),
            None,
            flags,
            CALL,
            none,
        )
    }

    fn is_there(&self, name: &str) -> bool {
        let bus = "org.freedesktop.DBus";
        self.call(bus, "/", bus, "NameHasOwner", (name,).to_variant())
            .is_ok_and(|answer| answer.get() == Some((true,)))
    }

    // Who ends the session.

    fn reach_manager(self: &Rc<Self>) {
        if !matches!(*self.manager.borrow(), Manager::NotReached) {
            return;
        }
        let reached = if self.is_there(GNOME) {
            self.register()
                .map(Manager::Gnome)
                .map_err(|error| error.to_string())
        } else if std::env::var_os("SESSION_MANAGER").is_some() {
            // One that has just asked us to go is about to end, unless somebody
            // cancels that at the last moment.
            if self.is_there(PLASMA_ENDS) {
                return;
            }
            Client::connect("Ferestre").map(|client| {
                let client = Rc::new(client);
                self.follow(&client);
                Manager::Xsmp(client)
            })
        } else if self.is_there(PLASMA) {
            Err("SESSION_MANAGER is not set".into())
        } else {
            Ok(Manager::Nobody)
        };
        match reached {
            Ok(manager) => {
                self.manager.replace(manager);
                self.is_ending.set(false);
            }
            Err(error) => eprintln!("-- the session manager does not answer: {error}"),
        }
    }

    /// Where nothing asks the player, the lock is all there is, and a menu may
    /// not say why the computer stays on.
    fn say_beforehand(&self) {
        let is_alone = matches!(*self.manager.borrow(), Manager::Nobody);
        if !is_alone || self.is_said.replace(true) {
            return;
        }
        let text = core::beforehand(&self.held.borrow());
        // It may take some seconds.
        gio::spawn_blocking(move || notify::desktop("Games are suspended", &text));
    }

    /// Be a client of GNOME's session manager.
    fn register(&self) -> Result<String, glib::Error> {
        let arguments = (APP_ID, "").to_variant();
        let answer = self.call(GNOME, GNOME_PATH, GNOME, "RegisterClient", arguments)?;
        let path = answer.child_value(0);
        Ok(path.str().unwrap_or_default().to_string())
    }

    /// Listen to GNOME's session manager and to logind.
    fn listen(self: &Rc<Self>) {
        let flags = gio::DBusSignalFlags::NONE;
        let to = self.clone();
        // For the life of this process.
        self.session.signal_subscribe(
            Some(GNOME),
            Some(GNOME_CLIENT),
            None,
            None,
            None,
            flags,
            move |_, _, path, _, signal, _| to.gnome_says(path, signal),
        );
        let Some(system) = &self.system else { return };
        let to = self.clone();
        system.signal_subscribe(
            Some(LOGIND),
            Some(LOGIND_MANAGER),
            Some("PrepareForShutdown"),
            Some(LOGIND_PATH),
            None,
            flags,
            move |_, _, _, _, _, arguments| {
                // Or it has come to nothing.
                let begins = arguments.get() == Some((true,));
                to.is_ending.set(begins);
                if begins {
                    to.end_games();
                }
            },
        );
    }

    fn gnome_says(self: &Rc<Self>, path: &str, signal: &str) {
        let Manager::Gnome(client) = &*self.manager.borrow() else {
            return;
        };
        // It tells each client over the same bus.
        if path != client {
            return;
        }
        let respond = |is_ok: bool, why: &str| {
            let method = "EndSessionResponse";
            let done = self.call(
                GNOME,
                client,
                GNOME_CLIENT,
                method,
                (is_ok, why).to_variant(),
            );
            if let Err(error) = done {
                eprintln!("-- {method}: {error}");
            }
        };
        match signal {
            "QueryEndSession" => {
                if self.begin_to_end() {
                    respond(false, &core::reason(&self.held.borrow()));
                } else {
                    respond(true, "");
                }
            }
            "CancelEndSession" => {
                self.is_ending.set(false);
                self.update_locks();
                if !self.held.borrow().is_empty() {
                    self.show(false);
                }
            }
            "EndSession" => respond(true, ""),
            _ => {}
        }
    }

    fn follow(self: &Rc<Self>, client: &Rc<Client>) {
        let (to, client) = (self.clone(), client.clone());
        let readable = glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR;
        glib::source::unix_fd_add_local(client.fd(), readable, move |_, _| {
            for said in client.read() {
                if !to.plasma_says(&client, said) {
                    return glib::ControlFlow::Break;
                }
            }
            glib::ControlFlow::Continue
        });
    }

    /// Returns whether there is more to come.
    fn plasma_says(self: &Rc<Self>, client: &Client, said: Said) -> bool {
        match said {
            Said::Save {
                shutdown: true,
                may_ask,
            } => {
                let is_lost = self.begin_to_end();
                self.is_saving.set(true);
                if !is_lost || !may_ask || !client.ask() {
                    self.saved(client);
                }
            }
            Said::Save { .. } => client.saved(),
            Said::Ask => {
                self.block.is_asked.store(true, Relaxed);
                self.show(true);
            }
            Said::Cancelled => {
                self.drop_question();
                self.block.is_asked.store(false, Relaxed);
                self.saved(client);
                self.is_ending.set(false);
                self.update_locks();
            }
            Said::Gone => {
                self.drop_question();
                self.block.is_asked.store(false, Relaxed);
                self.is_saving.set(false);
                self.manager.replace(Manager::NotReached);
                self.update_locks();
                return false;
            }
        }
        true
    }

    fn saved(&self, client: &Client) {
        if self.is_saving.replace(false) {
            client.saved();
        }
    }

    // The locks.

    /// Returns whether anything would be lost.
    fn begin_to_end(&self) -> bool {
        self.is_ending.set(true);
        self.update_locks();
        // As it is now, not a second ago.
        self.held.replace(self.games.put_aside());
        !self.held.borrow().is_empty()
    }

    fn update_locks(&self) {
        // Not where the desktop would shut down without telling us first.
        let is_told = !matches!(*self.manager.borrow(), Manager::NotReached);
        let supplies = Path::new("/sys/class/power_supply");
        // The desktop waits for the games that are being saved and for the player's answer, and
        // nobody goes past it then.
        let is_at_it = self.saving.borrow().is_some() || self.block.is_asked.load(Relaxed);
        let blocks = is_told
            && (is_at_it || !self.is_ending.get())
            && !core::is_battery_nearly_empty(supplies);
        let why = core::lock_reason(&self.held.borrow());
        match (blocks, self.block.says(&why)) {
            (false, _) => drop(self.block.set(None)),
            (true, Some(true)) => {}
            // The new one first.
            (true, _) => {
                if let Some(lock) = self.lock(&why, "block") {
                    self.block.set(Some((lock, why)));
                    self.say_beforehand();
                }
            }
        }
        if !self.is_ending.get() && self.delay.borrow().is_none() {
            let lock = self.lock("Suspended games are ended first", "delay");
            self.delay.replace(lock);
        }
    }

    /// A lock of logind's on a shutdown, for as long as it is kept.
    fn lock(&self, why: &str, mode: &str) -> Option<OwnedFd> {
        if self.ticks.get() < self.locks_from.get() {
            return None;
        }
        let arguments = ("shutdown", "Ferestre", why, mode).to_variant();
        let answer = self.system.as_ref()?.call_with_unix_fd_list_sync(
            Some(LOGIND),
            LOGIND_PATH,
            LOGIND_MANAGER,
            "Inhibit",
            Some(&arguments),
            None,
            gio::DBusCallFlags::NONE,
            CALL,
            gio::UnixFDList::NONE,
            gio::Cancellable::NONE,
        );
        match answer {
            // Safety: it was sent to us, and nothing else has it.
            Ok((_, files)) => files?
                .steal_fds()
                .first()
                .map(|fd| unsafe { OwnedFd::from_raw_fd(*fd) }),
            Err(error) => {
                eprintln!("-- no {mode} lock from logind: {error}");
                self.locks_from.set(self.ticks.get() + TRY_AGAIN);
                None
            }
        }
    }

    /// The computer shuts down now, but waits for our second lock, for five
    /// seconds usually. A game that is ended frees what it has on the disk, and
    /// Ferestre does not take it for a crash later. What is kept over a restart stays.
    fn end_games(self: &Rc<Self>) {
        let (to, games) = (self.clone(), self.games.clone());
        glib::spawn_future_local(async move {
            let _ = gio::spawn_blocking(move || {
                for game in games.suspended() {
                    if let Err(error) = games.put_down(&game.record.id) {
                        eprintln!("-- {error:#}");
                    }
                }
            })
            .await;
            to.delay.take();
        });
    }

    // The window.

    /// Take away what is asked or being done, as if it had never been. A save that has begun
    /// goes on to its end, as the game stands still only then.
    fn drop_question(&self) {
        if let Some(asking) = self.asking.take() {
            asking.window.destroy();
        }
        self.looking.take();
        self.failed.take();
        if let Some(saving) = self.saving.take() {
            saving.told.is_to_stop.store(true, Relaxed);
            saving.window.destroy();
            self.resuming.borrow_mut().push(saving.thread);
        }
    }

    /// Show the games. `goes_on` if the shutdown waits for the answer.
    fn show(self: &Rc<Self>, goes_on: bool) {
        // The picture of a game that is suspended or resumed just now would be over it.
        Cover::leave();
        if let Err(error) = adw::init() {
            // It is not stopped for a window that nobody can see.
            eprintln!("!! the window cannot be shown: {error}");
            return self.answer(Answer::GoOn);
        }
        let held = self.held.borrow().clone();
        let number = self.looks.get().wrapping_add(1);
        self.looks.set(number);
        self.looking.replace(Some((number, ids(&held))));
        let (to, games) = (self.clone(), self.games.clone());
        glib::spawn_future_local(async move {
            let asked = held.clone();
            let looked = gio::spawn_blocking(move || Outlook::of(&games, asked, goes_on));
            let outlook = glib::future_with_timeout(DRIVES_ANSWER, looked).await;
            let outlook = outlook.ok().and_then(Result::ok);
            let outlook = outlook.unwrap_or_else(|| {
                let silent = "The disk for suspended games does not answer.";
                Outlook {
                    fates: vec![Fate::IsLost(silent.into()); held.len()],
                    asked: core::Asked {
                        games: held.len(),
                        goes_on,
                        is_on: true,
                        ..core::Asked::default()
                    },
                    games: held,
                }
            });
            // It was answered, or cancelled, meanwhile.
            let is_wanted = |looking: &Option<(u32, Vec<String>)>| {
                looking.as_ref().is_some_and(|(now, _)| *now == number)
            };
            if is_wanted(&to.looking.borrow()) {
                to.ask(outlook);
                to.looking.take();
            }
        });
    }

    fn ask(self: &Rc<Self>, mut outlook: Outlook) {
        let before = self.asking.take();
        let failed = self.failed.borrow();
        outlook.asked.failed = ids(&outlook.games)
            .iter()
            .filter(|id| failed.contains_key(*id))
            .count();
        let asked = outlook.asked;
        let (heading, text) = asked.question();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            // Or the scrolled window cuts its corners off.
            .margin_start(2)
            .margin_end(2)
            .margin_top(2)
            .margin_bottom(4)
            .build();
        for (game, fate) in outlook.games.iter().zip(&outlook.fates) {
            let resume = gtk::Button::builder()
                .label("Resume")
                .valign(gtk::Align::Center)
                .build();
            let label = format!("Resume {}", game.record.name);
            // The text on it would go before that.
            resume.reset_relation(gtk::AccessibleRelation::LabelledBy);
            resume.update_property(&[gtk::accessible::Property::Label(&label)]);
            let (to, id) = (self.clone(), game.record.id.clone());
            resume.connect_clicked(move |_| to.answer(Answer::Resume(id.clone())));
            let why = match (failed.get(&game.record.id), fate) {
                (Some(why), _) => Some(format!("Not saved: {why}")),
                // With the setting off the text says it for all of them.
                (None, Fate::IsLost(why)) if asked.is_on || asked.can_be_saved > 0 => {
                    Some(core::why_not(why))
                }
                _ => None,
            };
            let mut under = suspend_ui::since(game);
            if let Some(why) = why {
                under = format!("{under}\n{why}");
            }
            let row = adw::ActionRow::builder()
                .title(&game.record.name)
                .use_markup(false)
                .subtitle(under)
                .subtitle_lines(6)
                .build();
            row.add_suffix(&resume);
            list.append(&row);
        }
        drop(failed);
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(280)
            .build();
        let to_save = outlook.to_save();
        let lost = outlook.games.iter().zip(&outlook.fates);
        let lost = lost.filter(|(_, fate)| matches!(fate, Fate::IsLost(_)));
        let lost: Vec<String> = lost.map(|(game, _)| game.record.id.clone()).collect();
        let cancel = self.button(if asked.goes_on { "Cancel" } else { "Close" }, Answer::Stay);
        let save = asked.save().map(|label| {
            let button = self.button(&label, Answer::Save(to_save.clone(), lost, asked.goes_on));
            button.add_css_class("suggested-action");
            button
        });
        let go_on = asked.goes_on.then(|| {
            let button = self.button(asked.close(), Answer::GoOn);
            button.add_css_class("destructive-action");
            button
        });
        let has_three = save.is_some() && go_on.is_some();
        let buttons = gtk::Box::builder()
            .spacing(12)
            .homogeneous(true)
            .orientation(match has_three {
                true => gtk::Orientation::Vertical,
                false => gtk::Orientation::Horizontal,
            })
            .build();
        // Side by side, what does nothing comes first. Below each other it comes last.
        let all = match has_three {
            true => [save.as_ref(), go_on.as_ref(), Some(&cancel)],
            false => [Some(&cancel), save.as_ref(), go_on.as_ref()],
        };
        for button in all.into_iter().flatten() {
            buttons.append(button);
        }
        // Not after a save has failed: that is for the player to decide.
        let was_counting = before
            .as_ref()
            .is_none_or(|it| !it.goes_on || it.until.is_some());
        let counts = asked.goes_on && asked.failed == 0 && was_counting;
        let countdown = gtk::Label::builder()
            .css_classes(["dim-label", "numeric"])
            .visible(counts)
            .build();
        // It does not begin anew.
        let until = before.as_ref().and_then(|it| Some(it.until.as_ref()?.0));
        let until = until.unwrap_or_else(|| Instant::now() + self.answer_within);
        let window = self.window(
            &heading,
            &[
                label(&heading, "title-2").upcast_ref(),
                label(&text, "body").upcast_ref(),
                scrolled.upcast_ref(),
                countdown.upcast_ref(),
                buttons.upcast_ref(),
            ],
            &cancel,
        );
        self.asking.replace(Some(Asking {
            window,
            ids: ids(&outlook.games),
            can_be_saved: outlook.can_be_saved(),
            goes_on: asked.goes_on,
            until: counts.then_some((until, countdown)),
            to_save,
        }));
        if let Some(before) = before {
            before.window.destroy();
        }
        self.update_window();
    }

    fn button(self: &Rc<Self>, label: &str, answer: Answer) -> gtk::Button {
        let to = self.clone();
        let button = gtk::Button::builder().label(label).hexpand(true).build();
        button.connect_clicked(move |_| to.pressed(answer.clone()));
        button
    }

    /// `first` has the focus: what a press of Enter does must not end anything.
    fn window(
        self: &Rc<Self>,
        title: &str,
        parts: &[&gtk::Widget],
        first: &gtk::Button,
    ) -> adw::Window {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_start(24)
            .margin_end(24)
            .margin_bottom(24)
            .build();
        for part in parts {
            content.append(*part);
        }
        let view = adw::ToolbarView::builder().content(&content).build();
        view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        let window = adw::Window::builder()
            .title(format!("{title} - Ferestre"))
            .icon_name(APP_ID)
            .default_width(520)
            .resizable(false)
            .content(&view)
            .build();
        gtk::prelude::GtkWindowExt::set_focus(&window, Some(first));
        let keys = gtk::EventControllerKey::new();
        let to = self.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                to.answer(Answer::Stay);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
        let to = self.clone();
        window.connect_close_request(move |_| {
            to.answer(Answer::Stay);
            glib::Propagation::Stop
        });
        window.present();
        window
    }

    fn update_window(self: &Rc<Self>) {
        let now = ids(&self.held.borrow());
        let mut is_over = None;
        let mut has_changed = None;
        if let Some(asking) = &*self.asking.borrow() {
            if let Some((until, label)) = &asking.until {
                let left = until.saturating_duration_since(Instant::now());
                let seconds = left.as_millis().div_ceil(1000) as u64;
                label.set_label(&core::countdown(seconds, !asking.to_save.is_empty()));
                is_over = left.is_zero().then(|| asking.to_save.clone());
            }
            if asking.ids != now {
                has_changed = Some(asking.goes_on);
            }
        }
        // The drives are asked about them already. One that does not answer holds nothing up.
        let is_looking = (self.looking.borrow().as_ref()).is_some_and(|(_, asked)| *asked == now);
        if let Some(goes_on) = has_changed {
            if !is_looking {
                self.show(goes_on);
            }
        } else if let Some(to_save) = is_over {
            self.answer(match to_save.is_empty() {
                true => Answer::GoOn,
                false => {
                    let mut lost = now;
                    lost.retain(|id| to_save.iter().all(|(game, _)| game.record.id != *id));
                    Answer::Save(to_save, lost, true)
                }
            });
        } else if !is_looking && self.ticks.get().is_multiple_of(LOOKS_AGAIN) {
            self.look_again();
        }
    }

    /// The player may have made room meanwhile, or connected the drive.
    fn look_again(self: &Rc<Self>) {
        let goes_on = match &*self.asking.borrow() {
            Some(asking) if asking.can_be_saved.contains(&false) => asking.goes_on,
            _ => return,
        };
        let held = self.held.borrow().clone();
        let number = self.looks.get().wrapping_add(1);
        self.looks.set(number);
        self.looking.replace(Some((number, ids(&held))));
        let (to, games) = (self.clone(), self.games.clone());
        glib::spawn_future_local(async move {
            let looked = gio::spawn_blocking(move || Outlook::of(&games, held, goes_on)).await;
            // It was answered meanwhile, or another window is on its way.
            if (to.looking.borrow().as_ref()).is_none_or(|(now, _)| *now != number) {
                return;
            }
            let has_changed = |it: &Outlook| {
                let asking = to.asking.borrow();
                (asking.as_ref()).is_some_and(|asking| asking.can_be_saved != it.can_be_saved())
            };
            if let Some(outlook) = looked.ok().filter(has_changed) {
                to.ask(outlook);
            }
            to.looking.take();
        });
    }

    // The saves.

    /// Write these to the disk, one after the other.
    fn save(self: &Rc<Self>, games: Vec<(Game, u64)>, lost: Vec<String>, goes_on: bool) {
        // Before the window with the question goes, or the desktop may take another one.
        let before = self.asking.take();
        self.looking.take();
        self.failed.take();
        let told = Arc::new(Told::default());
        let (tells, all) = (told.clone(), self.games.clone());
        let ids = ids(&games.iter().map(|it| it.0.clone()).collect::<Vec<_>>());
        // One that the player has cancelled may still be at it.
        let earlier = self.resuming.take();
        let (earlier, others): (Vec<_>, Vec<_>) = earlier
            .into_iter()
            .partition(|it| it.thread().name() == Some(SAVES));
        self.resuming.replace(others);
        let work = move || {
            for one in earlier {
                let _ = one.join();
            }
            for (at, id) in ids.iter().enumerate() {
                tells.read.store(0, Relaxed);
                tells.at.store(at, Relaxed);
                let goes_on = || !tells.is_to_stop.load(Relaxed);
                if !goes_on() {
                    break;
                }
                let read = |bytes| tells.read.store(bytes, Relaxed);
                let Err(error) = all.save_to_disk(id, at + 1 == ids.len(), goes_on, read) else {
                    continue;
                };
                eprintln!("-- not saved before the shutdown: {error:#}");
                let game = all.get(id);
                let why = format!("{}.", format!("{error:#}").trim_end_matches('.'));
                if game.is_some_and(|it| it.state == State::Running && !it.is_moving()) {
                    notify::desktop("The game could not be saved, and runs again", &why);
                }
                hold(&tells.failed).insert(id.clone(), why);
            }
            tells.is_over.store(true, Relaxed);
        };
        let thread = std::thread::Builder::new().name(SAVES.into()).spawn(work);
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                eprintln!("!! {error}");
                return self.answer(Answer::Stay);
            }
        };
        let (heading, text) = (label("", "title-2"), label("", "body"));
        text.add_css_class("numeric");
        let bar = gtk::ProgressBar::new();
        let waits = label(
            match goes_on {
                true => "The shutdown, restart or sign-out waits until this is done.",
                false => "Do not shut down until this is done.",
            },
            "dim-label",
        );
        let slow = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .visible(false)
            .build();
        let takes_long = "This takes a while. You can go on waiting.";
        slow.append(&label(takes_long, "body"));
        if goes_on {
            let close = self.button("Close games and continue", Answer::GoOn);
            close.add_css_class("destructive-action");
            slow.append(&close);
        }
        let cancel = self.button(if goes_on { "Cancel" } else { "Close" }, Answer::Stay);
        let window = self.window(
            "Saving suspended games",
            &[
                heading.upcast_ref(),
                bar.upcast_ref(),
                text.upcast_ref(),
                waits.upcast_ref(),
                slow.upcast_ref(),
                cancel.upcast_ref(),
            ],
            &cancel,
        );
        self.saving.replace(Some(Saving {
            games,
            lost,
            goes_on,
            told,
            thread,
            window,
            heading,
            bar,
            text,
            slow,
            last: (0, Step::Waits, Instant::now()),
        }));
        if let Some(before) = before {
            before.window.destroy();
        }
        self.update_locks();
        self.show_saves();
        // More often than the games are looked at.
        let to = self.clone();
        glib::timeout_add_local(Duration::from_millis(250), move || {
            to.show_saves();
            match to.saving.borrow().is_some() {
                true => glib::ControlFlow::Continue,
                false => glib::ControlFlow::Break,
            }
        });
    }

    fn show_saves(&self) {
        let mut saving = self.saving.borrow_mut();
        let Some(saving) = &mut *saving else { return };
        let at = saving.told.at.load(Relaxed);
        let (game, needs) = &saving.games[at];
        let step = match self.games.step(&game.record.id) {
            Step::Checks(_) => Step::Checks(saving.told.read.load(Relaxed)),
            step => step,
        };
        if (at, step) != (saving.last.0, saving.last.1) {
            saving.last = (at, step, Instant::now());
        }
        let is_slow = saving.last.2.elapsed() >= self.is_slow_after;
        if saving.slow.get_visible() != is_slow {
            saving.slow.set_visible(is_slow);
        }
        let name = &game.record.name;
        saving.heading.set_label(&match saving.games.len() {
            1 => format!("Saving {name}"),
            many => format!("Saving {name} ({} of {many})", at + 1),
        });
        saving.text.set_label(&core::progress(step, *needs));
        match step {
            Step::Writes(done) | Step::Checks(done) if *needs > done && done > 0 => {
                saving.bar.set_fraction(done as f64 / *needs as f64);
            }
            _ => saving.bar.pulse(),
        }
    }

    /// Whether the saves are through, and what comes of that.
    fn follow_saves(self: &Rc<Self>) {
        let is_over = |it: &Saving| it.told.is_over.load(Relaxed) || it.thread.is_finished();
        if !self.saving.borrow().as_ref().is_some_and(is_over) {
            return;
        }
        let Some(saving) = self.saving.take() else {
            return;
        };
        // All of them are through, or the thread has died: then none is taken for saved.
        let has_died = !saving.told.is_over.load(Relaxed);
        let _ = saving.thread.join();
        let mut failed = std::mem::take(&mut *hold(&saving.told.failed));
        if has_died {
            for (game, _) in &saving.games {
                let why = "Something went wrong in Ferestre.".to_string();
                failed.entry(game.record.id.clone()).or_insert(why);
            }
        }
        // Also one that is saving as it closes.
        let Some(held) = self.at_risk() else {
            self.answer(Answer::Stay);
            return saving.window.destroy();
        };
        self.held.replace(held);
        let held = ids(&self.held.borrow());
        // Also one that was suspended meanwhile.
        let is_agreed = held.iter().all(|id| saving.lost.contains(id)) && failed.is_empty();
        if is_agreed && saving.goes_on {
            self.answer(Answer::GoOn);
        } else if is_agreed {
            self.say_saved();
        } else if held.is_empty() || failed.keys().any(|id| self.runs(id)) {
            // As when the player brings one back.
            self.answer(Answer::Stay);
        } else {
            self.failed.replace(failed);
            self.show(saving.goes_on);
        }
        saving.window.destroy();
    }

    fn runs(&self, id: &str) -> bool {
        let game = self.games.get(id);
        game.is_some_and(|it| it.state == State::Running && !it.is_moving())
    }

    /// Where the desktop has cancelled the shutdown before we could ask.
    fn say_saved(self: &Rc<Self>) {
        gio::spawn_blocking(|| {
            notify::desktop(
                "The suspended games are saved",
                "You can shut down, restart or sign out now.",
            )
        });
    }

    /// A button was pressed. What ends games counts only for those that the window names: another
    /// one may have been suspended since, and the drives are still being asked about it.
    fn pressed(self: &Rc<Self>, answer: Answer) {
        if matches!(answer, Answer::GoOn) {
            let named = match (&*self.saving.borrow(), &*self.asking.borrow()) {
                (Some(saving), _) => {
                    let saved = saving.games.iter().map(|(game, _)| game.record.id.clone());
                    saved.chain(saving.lost.iter().cloned()).collect()
                }
                (_, Some(asking)) => asking.ids.clone(),
                _ => Vec::new(),
            };
            let Some(held) = self.at_risk() else {
                return self.answer(Answer::Stay);
            };
            if !ids(&held).iter().all(|id| named.contains(id)) {
                self.held.replace(held);
                // A save that is under way goes on behind the next question.
                let window = self.saving.take().map(|saving| {
                    saving.told.is_to_stop.store(true, Relaxed);
                    // Then nothing goes on by itself.
                    self.failed.replace(hold(&saving.told.failed).clone());
                    self.resuming.borrow_mut().push(saving.thread);
                    saving.window
                });
                self.show(true);
                if let Some(window) = window {
                    window.destroy();
                }
                return;
            }
        }
        self.answer(answer);
    }

    /// The player's answer, or that there is nothing to ask any more.
    fn answer(self: &Rc<Self>, answer: Answer) {
        if let Answer::Save(games, lost, goes_on) = answer {
            return self.save(games, lost, goes_on);
        }
        self.drop_question();
        if matches!(answer, Answer::GoOn) && self.is_ending.get() {
            // Before the desktop asks logind.
            self.block.set(None);
        }
        if self.block.is_asked.swap(false, Relaxed) {
            if let Manager::Xsmp(client) = &*self.manager.borrow() {
                client.answered(!matches!(answer, Answer::GoOn));
                self.saved(client);
            }
        }
        if let Answer::Resume(id) = answer {
            let games = self.games.clone();
            // Not one of GLib's threads: it may stay for as long as the game.
            let resuming = std::thread::spawn(move || {
                match resume(&games, &id) {
                    // The new launch says it.
                    Ok(Some(Resumed::Again(again))) => again.stay_with_it(),
                    Ok(_) => {}
                    Err(error) => {
                        notify::desktop("The game cannot go on yet", &format!("{error:#}."));
                    }
                }
            });
            self.resuming.borrow_mut().push(resuming);
        }
    }
}

/// Bring the game of this launch back, also if it is only just being suspended.
fn resume(games: &Games, id: &str) -> anyhow::Result<Option<Resumed>> {
    let is_moving = games.get(id).is_some_and(|game| game.is_moving());
    if is_moving && !games.finish_suspend(id)? {
        return Ok(None);
    }
    let Some(game) = games.get(id) else {
        return Ok(None);
    };
    let done = games.resume_or_start(&game.record, &Paths::from_env()?);
    done.map(Some)
}

#[derive(Clone)]
enum Answer {
    /// Cancel the shutdown.
    Stay,
    /// The same, and bring this launch's game back.
    Resume(String),
    GoOn,
    /// Write these to the disk first, with about so many bytes each. These launches are lost
    /// all the same. Whether the shutdown goes on then.
    Save(Vec<(Game, u64)>, Vec<String>, bool),
}

/// The thread that saves games.
const SAVES: &str = "saves";

fn ids(games: &[Game]) -> Vec<String> {
    games.iter().map(|game| game.record.id.clone()).collect()
}

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([class])
        .wrap(true)
        .justify(gtk::Justification::Center)
        .build()
}
