//! The end of the bar `ferestre run` holds.
//!
//! [`Folder::create`] makes the launch's private folder, before the game is
//! started, since the game is told where it is. [`Folder::register`] then
//! tells the overlay about the launch from threads of its own: the launch
//! never waits for the overlay, and an overlay that is missing, stuck or
//! crashed costs it nothing. One that starts, or starts again, while the game
//! runs is told then.
//!
//! No descriptor made here reaches the game: all of them close on exec. The
//! real-path image view, whose title can only be asked to close from inside
//! its namespaces, connects to a socket in the folder instead of inheriting
//! one.

use super::*;
use crate::closing::{self, Channel};
use crate::running::{own_uid, processes_in, title_images, WineProcess};
use std::fs::File;
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// The first wait before looking for the overlay again, doubled each time up
/// to [`LONGEST_RETRY`].
const FIRST_RETRY: Duration = Duration::from_millis(250);
const LONGEST_RETRY: Duration = Duration::from_secs(1);
/// The wait after an overlay turned the launch down: another version, which
/// an update may replace.
const REFUSED_RETRY: Duration = Duration::from_secs(30);
/// How long making the folder may wait for other launches making theirs.
const LOCK_WAIT: Duration = Duration::from_millis(500);
/// How long the bar may take to close, before the game is suspended.
const BAR_CLOSES: Duration = Duration::from_secs(2);

/// What the launch scripts run in the prefix before the game. While there is
/// nothing else, the game is still starting. The image view keeps the same
/// list, with Proton's own helper (`scripts/real-path-image-view.py`).
const BEFORE_GAME: &[&str] = &["reg.exe"];

/// The game a launch starts, for the overlay to show.
#[derive(Debug, Clone, Default)]
pub struct Game {
    pub name: String,
    pub product_id: String,
    pub title_id: Option<String>,
    pub player: Option<String>,
    pub capabilities: Vec<String>,
    /// See [`Launch::can_suspend`].
    pub can_suspend: bool,
    pub suspend_refusal: Option<String>,
    /// See [`Launch::native`].
    pub native: bool,
}

/// Where a launch's game runs, for asking it to close.
#[derive(Debug, Clone)]
pub struct Prefix {
    /// The runtime's `wineserver`; its `wine` is beside it.
    pub wineserver: PathBuf,
    /// The `WINEPREFIX`: the `pfx` folder of a Proton prefix.
    pub path: PathBuf,
}

/// A launch's private folder, removed when this is dropped.
pub struct Folder {
    id: String,
    path: PathBuf,
    root: PathBuf,
    view: UnixListener,
    /// Locked for as long as the launch lives, so what a killed one left can
    /// be told from a running one's.
    _held: File,
}

impl Folder {
    /// Make one in this login's `XDG_RUNTIME_DIR`, with its two files, and
    /// clear away what killed launches left.
    pub fn create(runtime_dir: &Path) -> std::io::Result<Folder> {
        Folder::create_as(runtime_dir, new_id()?)
    }

    /// Make the one again that a game knows from before a restart.
    pub fn again(runtime_dir: &Path, was: &Path) -> std::io::Result<Folder> {
        let id = was.file_name().and_then(|name| name.to_str());
        let id = id.filter(|id| valid_id(id));
        let is_there = private_root(runtime_dir)?;
        if was.parent() != Some(&is_there) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Folder::create_as(
            runtime_dir,
            id.ok_or(std::io::ErrorKind::InvalidInput)?.into(),
        )
    }

    fn create_as(runtime_dir: &Path, id: String) -> std::io::Result<Folder> {
        let root = private_root(runtime_dir)?;
        // Held while folders are made and cleared: a new one is not locked
        // yet, and would look like a leftover.
        let _making = lock_within(&root.join(LAUNCHES_LOCK), LOCK_WAIT)?;
        clear_leftovers(&root);
        let path = root.join(&id);
        make_private(&path)?;
        let filled = (|| {
            let held = hold(&path)?.ok_or(std::io::ErrorKind::WouldBlock)?;
            write_new(&path.join(INPUT_FILE), &input_page())?;
            write_new(&path.join(FRAMES_FILE), &frames_page())?;
            Ok((held, UnixListener::bind(path.join(VIEW_SOCKET))?))
        })();
        match filled {
            Ok((held, view)) => Ok(Folder {
                id,
                path,
                root,
                view,
                _held: held,
            }),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&path);
                Err(error)
            }
        }
    }

    /// The folder, for [`DIR_ENV`].
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Tell the overlay about the launch, now or whenever there is one, until
    /// the returned [`Session`] is dropped.
    pub fn register(self, game: Game, prefix: Prefix) -> std::io::Result<Session> {
        let pid = std::process::id();
        let launch = Launch {
            id: self.id.clone(),
            pid,
            start_time: start_time(Path::new("/proc"), pid).ok_or(std::io::ErrorKind::NotFound)?,
            name: game.name,
            product_id: game.product_id,
            title_id: game.title_id,
            player: game.player,
            capabilities: game.capabilities,
            can_stop: game.native || closing::wine_beside(&prefix.wineserver).is_some(),
            can_suspend: game.can_suspend,
            suspend_refusal: game.suspend_refusal,
            away: 0,
            native: game.native,
        }
        .cleaned();
        let shared = Arc::new(Shared {
            launch,
            prefix,
            folder: self.path.clone(),
            overlay: self.root.join(OVERLAY_SOCKET),
            state: Mutex::default(),
            ending: Condvar::new(),
            view: Mutex::default(),
            suspend: Mutex::default(),
        });
        let views = self.view.try_clone()?;
        let session = Session {
            shared: Arc::clone(&shared),
            folder: self,
            keeper: None,
        };
        let for_views = Arc::clone(&shared);
        spawn("bar-view", move || for_views.accept_views(&views))?;
        spawn("bar-overlay", move || shared.keep_registered())?;
        Ok(session)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A launch the overlay is told about. Dropping it ends the entry and removes
/// the folder. It waits for nothing but an overlay that is this launch's child
/// (see [`super::start`]), and for that one only a moment.
pub struct Session {
    shared: Arc<Shared>,
    folder: Folder,
    keeper: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    /// What the bar's Suspend does. Called on a thread of its own.
    pub fn on_suspend(&self, suspend: impl Fn() + Send + Sync + 'static) {
        *self
            .shared
            .suspend
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(suspend));
    }

    /// How many pictures the game has drawn, if that is counted.
    pub fn frames(&self) -> Option<u64> {
        crate::frames::Reader::open(self.folder.path())
            .and_then(|reader| reader.total())
            .ok()
    }

    /// The game was suspended: the overlay has no entry for it until
    /// [`Session::resumed`].
    pub fn suspended(&self) {
        let mut state = self.shared.lock();
        state.suspended = true;
        if let Some(stream) = state.stream.take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    /// The game goes on, after `away` seconds in all.
    pub fn resumed(&self, away: u64) {
        let mut state = self.shared.lock();
        state.suspended = false;
        state.away = away;
        drop(state);
        self.shared.ending.notify_all();
    }

    /// A view of the session for a thread that must not keep it alive.
    pub(super) fn watch(&self) -> Watch {
        Watch(Arc::clone(&self.shared))
    }

    /// A thread to wait for when the session has ended.
    pub(super) fn wait_for(&mut self, thread: std::thread::JoinHandle<()>) {
        self.keeper = Some(thread);
    }
}

/// Why there is no bar over a game with a Wayland window.
const NOT_HERE: &str = "This game has a Wayland window. The bar can be shown over one only on \
                        KDE Plasma 6.8 or newer, with gtk4-layer-shell.";
const HIDDEN: &str = "The system started Gamescope with special rights, which hide that its \
                      window is this game's.";

pub(super) struct Watch(Arc<Shared>);

impl Watch {
    /// The launch's ID.
    pub(super) fn id(&self) -> &str {
        &self.0.launch.id
    }

    /// Whether an overlay has the launch now.
    pub(super) fn registered(&self) -> bool {
        self.0.lock().registered
    }

    /// Whether the game is suspended, and needs no overlay.
    pub(super) fn is_suspended(&self) -> bool {
        self.0.lock().suspended
    }

    /// Wait this long. Returns early, with `true`, when the launch ends.
    pub(super) fn ends_within(&self, limit: Duration) -> bool {
        let state = self.0.lock();
        let (state, _) = self
            .0
            .ending
            .wait_timeout_while(state, limit, |state| !state.ended)
            .unwrap_or_else(|e| e.into_inner());
        state.ended
    }

    /// Why the bar cannot be shown over the game's window, if so. For one that
    /// is not an X11 one it is the overlay's to say, once there is one.
    pub(super) fn out_of_reach(&self) -> Option<&'static str> {
        if !has_wayland_window(&self.0.folder) {
            return None;
        }
        if std::fs::read(self.0.folder.join(WAYLAND_FILE)).is_ok_and(|said| said == b"hidden") {
            return Some(HIDDEN);
        }
        let state = self.0.lock();
        (state.registered && !state.wayland_windows).then_some(NOT_HERE)
    }

    /// Wait until the game turns out to have a Wayland window. `false` if the
    /// launch ends without one.
    pub(super) fn comes_to_a_wayland_window(&self) -> bool {
        while !has_wayland_window(&self.0.folder) {
            if self.ends_within(super::start::LOOK_EVERY) {
                return false;
            }
        }
        true
    }

    /// Take the launch back from the overlay, for good. The Xbox button is the
    /// Library's again.
    pub(super) fn withdraw(&self) {
        self.0.end();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.end();
        shut_down(&self.folder.view);
        // Before the wait: this is how the overlay knows that the game is over
        // (see `Overlay::make_room`).
        let _ = std::fs::remove_dir_all(&self.folder.path);
        if let Some(thread) = self.keeper.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
struct State {
    ended: bool,
    /// An overlay has taken the launch, and is still connected.
    registered: bool,
    /// That one can be shown over a Wayland window.
    wayland_windows: bool,
    suspended: bool,
    away: u64,
    /// The connection to the overlay, to end it from another thread.
    stream: Option<UnixStream>,
}

struct Shared {
    launch: Launch,
    prefix: Prefix,
    folder: PathBuf,
    overlay: PathBuf,
    state: Mutex<State>,
    ending: Condvar,
    /// The launch's image view, once it has connected.
    view: Mutex<Option<Arc<Channel>>>,
    suspend: Mutex<Option<Suspend>>,
}

type Suspend = Arc<dyn Fn() + Send + Sync>;

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// End the entry, and have the threads that keep it end too.
    fn end(&self) {
        let mut state = self.lock();
        state.ended = true;
        if let Some(stream) = state.stream.take() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        drop(state);
        self.ending.notify_all();
    }

    fn keep_registered(&self) {
        let mut wait = FIRST_RETRY;
        loop {
            wait = match self.connection() {
                // It was there and went away: a new one may follow shortly.
                Ended::Registered => FIRST_RETRY,
                Ended::Refused => REFUSED_RETRY,
                Ended::NoOverlay => wait,
            };
            let state = self.lock();
            let (state, _) = self
                .ending
                .wait_timeout_while(state, wait, |state| !state.ended)
                .unwrap_or_else(|e| e.into_inner());
            let state = self
                .ending
                .wait_while(state, |state| state.suspended && !state.ended)
                .unwrap_or_else(|e| e.into_inner());
            if state.ended {
                return;
            }
            wait = (wait * 2).min(LONGEST_RETRY);
        }
    }

    /// One connection to the overlay, from start to end.
    fn connection(&self) -> Ended {
        let Ok(stream) = UnixStream::connect(&self.overlay) else {
            return Ended::NoOverlay;
        };
        if !is_own(&stream) || stream.set_write_timeout(Some(WRITE_LIMIT)).is_err() {
            return Ended::NoOverlay;
        }
        {
            let mut state = self.lock();
            let Ok(to_end) = stream.try_clone() else {
                return Ended::NoOverlay;
            };
            if state.ended || state.suspended {
                return Ended::NoOverlay;
            }
            state.stream = Some(to_end);
        }
        let ended = self.speak(&stream);
        // The copy too, or the connection would stay open.
        let _ = stream.shutdown(std::net::Shutdown::Both);
        let mut state = self.lock();
        state.stream = None;
        state.registered = false;
        ended
    }

    fn speak(&self, stream: &UnixStream) -> Ended {
        let register = FromLaunch::Register {
            version: VERSION,
            launch: Launch {
                away: self.lock().away,
                ..self.launch.clone()
            },
        };
        if send(stream, &register).is_err() {
            return Ended::NoOverlay;
        }
        let mut lines = Lines::new(stream);
        let mut ended = Ended::NoOverlay;
        while let Some(line) = lines.next(None) {
            // A message this version does not know is not for it.
            match serde_json::from_slice(&line) {
                Ok(FromOverlay::Registered {
                    wayland_windows, ..
                }) => {
                    ended = Ended::Registered;
                    let mut state = self.lock();
                    state.registered = true;
                    state.wayland_windows = wayland_windows;
                }
                Ok(FromOverlay::Refused { .. }) => return Ended::Refused,
                Ok(FromOverlay::Stop { request, id }) if id == self.launch.id => {
                    let result = self.ask_to_close();
                    if send(stream, &FromLaunch::StopResult { request, result }).is_err() {
                        break;
                    }
                }
                Ok(FromOverlay::Suspend { id }) if id == self.launch.id => self.suspend(),
                Ok(FromOverlay::Stop { .. } | FromOverlay::Suspend { .. }) | Err(_) => {}
            }
        }
        ended
    }

    /// Suspend the game as soon as the bar has let go of the controllers.
    fn suspend(&self) {
        let suspend = self.suspend.lock().unwrap_or_else(|e| e.into_inner());
        let Some(suspend) = suspend.clone() else {
            return;
        };
        let input = self.folder.join(INPUT_FILE);
        let _ = spawn("bar-suspend", move || {
            let deadline = Instant::now() + BAR_CLOSES;
            while is_paused(&input) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            suspend();
        });
    }

    /// Ask the game to close, once, and leave it at that.
    fn ask_to_close(&self) -> StopResult {
        let Some(wine) = closing::wine_beside(&self.prefix.wineserver) else {
            return StopResult::Unavailable;
        };
        let view = self
            .view
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .filter(|view| view.view_listening());
        let there = processes_in(Path::new("/proc"), own_uid(), &self.prefix.path);
        let alone = is_alone(&there, &self.folder);
        let Some(found) = to_ask(there, &self.folder) else {
            return StopResult::Unavailable;
        };
        if closing::ask(&wine, &found, alone, view.as_deref()) {
            StopResult::Asked
        } else {
            StopResult::Nothing
        }
    }

    fn accept_views(&self, listener: &UnixListener) {
        loop {
            match listener.accept() {
                Ok((stream, _)) if is_own(&stream) => {
                    *self.view.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Arc::new(Channel::over(stream)));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
            if self.lock().ended {
                return;
            }
        }
    }
}

enum Ended {
    NoOverlay,
    Registered,
    Refused,
}

/// Whether a process with this image name may be the game, rather than
/// something that runs before or beside every game.
fn may_be_the_game(process: &WineProcess) -> bool {
    !title_images(std::slice::from_ref(process)).is_empty()
        && !BEFORE_GAME
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&process.image))
}

/// Whether the launch with this `folder` started a process.
fn is_from(process: &WineProcess, folder: &Path) -> bool {
    let mut env = process.env.iter();
    env.any(|(key, value)| key == DIR_ENV && Path::new(value) == folder)
}

/// Whether no other launch's title is among `there`, whose main program may have
/// no name to tell it by.
fn is_alone(there: &[WineProcess], folder: &Path) -> bool {
    let mut others = there.iter().filter(|process| !is_from(process, folder));
    !others.any(may_be_the_game)
}

/// The processes among `there` to ask for this launch's game to close: empty
/// while the game is still starting. `taskkill` goes by name, for the whole
/// prefix, so a name something else in the prefix runs under too cannot be
/// asked. `None` when that is so of a name that may be the game's: asking
/// only the rest would close a helper and leave the game.
fn to_ask(there: Vec<WineProcess>, folder: &Path) -> Option<Vec<WineProcess>> {
    let (own, others): (Vec<_>, Vec<_>) = there
        .into_iter()
        .partition(|process| is_from(process, folder));
    let (shared, own): (Vec<_>, Vec<_>) = own.into_iter().partition(|process| {
        others
            .iter()
            .any(|other| other.image.eq_ignore_ascii_case(&process.image))
    });
    if shared.iter().any(may_be_the_game) {
        return None;
    }
    if !own.iter().any(may_be_the_game) {
        return Some(Vec::new());
    }
    Some(own)
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(body)
        .map(drop)
}

/// Wake a thread waiting in `accept` on this socket, for good.
pub(super) fn shut_down(listener: &UnixListener) {
    // Safety: shutdown on a descriptor we own.
    unsafe { libc::shutdown(listener.as_raw_fd(), libc::SHUT_RDWR) };
}

pub(super) fn new_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 8];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn write_new(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?
        .write_all(contents)
}

fn lock_within(path: &Path, limit: Duration) -> std::io::Result<File> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(lock) = crate::running::try_lock(path)? {
            return Ok(lock);
        }
        if Instant::now() >= deadline {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Lock a launch's folder. `None` when a running launch has it.
pub(super) fn hold(folder: &Path) -> std::io::Result<Option<File>> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(folder)?;
    // Safety: a plain flock on a descriptor owned here.
    if unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(dir));
    }
    match std::io::Error::last_os_error() {
        e if e.raw_os_error() == Some(libc::EWOULDBLOCK) => Ok(None),
        e => Err(e),
    }
}

/// Remove the folders of launches that ended without doing so.
fn clear_leftovers(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(valid_id) {
            let path = entry.path();
            if let Ok(Some(_ended)) = hold(&path) {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> Game {
        Game {
            name: "Fixture".into(),
            product_id: "LOCAL-FIXTURE".into(),
            ..Game::default()
        }
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_folder_is_private_filled_and_gone_afterwards() {
        use std::os::unix::fs::PermissionsExt;
        let run = tempfile::tempdir().unwrap();
        let folder = Folder::create(run.path()).unwrap();
        let path = folder.path().to_path_buf();
        assert_eq!(path.parent(), Some(root(run.path()).as_path()));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o700);
        assert_eq!(mode(&path.join(INPUT_FILE)), 0o600);
        assert_eq!(mode(&path.join(FRAMES_FILE)), 0o600);
        assert_eq!(std::fs::read(path.join(INPUT_FILE)).unwrap(), input_page());
        assert_eq!(
            std::fs::read(path.join(FRAMES_FILE)).unwrap(),
            frames_page()
        );
        drop(folder);
        assert!(!path.exists());
    }

    #[test]
    fn only_what_a_killed_launch_left_is_cleared_away() {
        let run = tempfile::tempdir().unwrap();
        let running = Folder::create(run.path()).unwrap();
        let root = root(run.path());
        let leftover = root.join("00000000000000aa");
        std::fs::create_dir(&leftover).unwrap();
        std::fs::write(leftover.join(INPUT_FILE), input_page()).unwrap();
        let unrelated = root.join("notes");
        std::fs::create_dir(&unrelated).unwrap();
        let second = Folder::create(run.path()).unwrap();
        assert!(!leftover.exists());
        assert!(unrelated.exists());
        assert!(running.path().join(INPUT_FILE).exists());
        assert_ne!(running.path(), second.path());
    }

    #[test]
    fn a_launch_that_cannot_get_a_folder_is_told_soon() {
        let run = tempfile::tempdir().unwrap();
        let root = private_root(run.path()).unwrap();
        let _other = crate::running::try_lock(&root.join(LAUNCHES_LOCK))
            .unwrap()
            .unwrap();
        let started = Instant::now();
        assert!(Folder::create(run.path()).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_folder_goes_before_the_wait_for_the_overlay() {
        let run = tempfile::tempdir().unwrap();
        let folder = Folder::create(run.path()).unwrap();
        let path = folder.path().to_path_buf();
        let prefix = Prefix {
            wineserver: run.path().join("wineserver"),
            path: run.path().join("pfx"),
        };
        let mut session = folder.register(game(), prefix).unwrap();
        let there = path.clone();
        session.wait_for(std::thread::spawn(move || {
            wait_for("it waits for its own overlay first", || !there.exists());
        }));
        let started = Instant::now();
        drop(session);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!path.exists());
    }

    /// An overlay that accepts nothing, reads nothing and answers nothing:
    /// neither registering nor ending the launch waits for it.
    #[test]
    fn a_missing_or_stuck_overlay_costs_the_launch_nothing() {
        for stuck in [false, true] {
            let run = tempfile::tempdir().unwrap();
            let folder = Folder::create(run.path()).unwrap();
            let path = folder.path().to_path_buf();
            let _listener =
                stuck.then(|| UnixListener::bind(root(run.path()).join(OVERLAY_SOCKET)).unwrap());
            let prefix = Prefix {
                wineserver: run.path().join("none/wineserver"),
                path: run.path().join("pfx"),
            };
            let started = Instant::now();
            let session = folder.register(game(), prefix).unwrap();
            assert!(started.elapsed() < Duration::from_secs(1));
            std::thread::sleep(Duration::from_millis(300));
            let started = Instant::now();
            drop(session);
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(!path.exists());
        }
    }

    /// The bar asks, the launch suspends once the bar has let go of the
    /// controllers, and the entry is gone until the game goes on.
    #[test]
    fn a_suspended_game_has_no_entry_until_it_goes_on() {
        let run = tempfile::tempdir().unwrap();
        let folder = Folder::create(run.path()).unwrap();
        let input = folder.path().join(INPUT_FILE);
        let listener = UnixListener::bind(root(run.path()).join(OVERLAY_SOCKET)).unwrap();
        let prefix = Prefix {
            wineserver: run.path().join("none/wineserver"),
            path: run.path().join("pfx"),
        };
        let mut game = game();
        game.can_suspend = true;
        let session = Arc::new(folder.register(game, prefix).unwrap());
        let (told, asked) = std::sync::mpsc::channel();
        session.on_suspend(move || told.send(is_paused(&input)).unwrap());
        let register = |stream: &UnixStream| {
            let line = Lines::new(stream).next(Some(Instant::now() + Duration::from_secs(5)));
            let Ok(FromLaunch::Register { launch, .. }) = serde_json::from_slice(&line.unwrap())
            else {
                panic!("it did not register");
            };
            launch
        };
        let (stream, _) = listener.accept().unwrap();
        let launch = register(&stream);
        assert!(launch.can_suspend && launch.away == 0);
        let ask = |id: &str| send(&stream, &FromOverlay::Suspend { id: id.into() }).unwrap();
        ask("another");
        ask(&launch.id);
        assert_eq!(asked.recv_timeout(Duration::from_secs(5)), Ok(false));
        assert!(asked.recv_timeout(Duration::from_millis(100)).is_err());

        session.suspended();
        assert!(Lines::new(&stream)
            .next(Some(Instant::now() + Duration::from_secs(5)))
            .is_none());
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(listener.accept().is_err(), "it registered while suspended");
        session.resumed(90);
        wait_for("it registers again", || match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                assert_eq!(register(&stream).away, 90);
                true
            }
            Err(_) => false,
        });
    }

    #[test]
    fn only_this_launchs_processes_are_asked_and_never_by_a_shared_name() {
        let folder = Path::new("/run/user/1/ferestre/bar/0123456789abcdef");
        let process = |pid, image: &str, dir: Option<&str>| WineProcess {
            pid,
            image: image.into(),
            env: dir
                .map(|d| (DIR_ENV.into(), d.into()))
                .into_iter()
                .collect(),
        };
        let own = folder.to_str();
        let elsewhere = Some("/run/user/1/ferestre/bar/ffffffffffffffff");
        let pids = |there| {
            to_ask(there, folder).map(|found| found.iter().map(|p| p.pid).collect::<Vec<_>>())
        };
        assert_eq!(
            pids(vec![
                process(1, "Game.exe", own),
                process(2, "Other.exe", None),
                process(3, "Store.exe", elsewhere),
                process(4, "xalia.exe", own),
            ]),
            Some(vec![1, 4])
        );
        assert!(!is_alone(
            &[
                process(1, "Game.exe", own),
                process(2, "Other.exe", elsewhere)
            ],
            folder
        ));
        assert!(is_alone(
            &[process(1, "Game.exe", own), process(2, "xalia.exe", None)],
            folder
        ));
        // The game's name is shared: its helper is not asked in its place.
        assert_eq!(
            pids(vec![
                process(1, "Game.exe", own),
                process(2, "game.EXE", None),
                process(3, "Helper.exe", own),
            ]),
            None
        );
        // Proton's helper is beside every game in the prefix.
        assert_eq!(
            pids(vec![
                process(1, "Game.exe", own),
                process(2, "xalia.exe", own),
                process(3, "xalia.exe", elsewhere),
            ]),
            Some(vec![1])
        );
        // Still starting: nothing here is the game.
        assert_eq!(
            pids(vec![
                process(1, "Reg.exe", own),
                process(2, "xalia.exe", own),
                process(3, "Other.exe", None),
            ]),
            Some(vec![])
        );
    }

    #[test]
    fn the_image_view_knows_the_same_names_are_not_the_game() {
        let script = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/real-path-image-view.py"),
        )
        .unwrap();
        let names: Vec<String> = crate::running::WINE_HELPERS
            .iter()
            .chain(BEFORE_GAME)
            .map(|name| format!("\"{name}\""))
            .collect();
        let line = format!("\nNOT_THE_GAME = ({})\n", names.join(", "));
        assert!(script.contains(&line), "the script does not have {line}");
    }

    /// The image view's connection is used for the close request, with the
    /// `wine` beside the launch's own server.
    #[test]
    fn an_image_view_that_connected_is_asked() {
        let run = tempfile::tempdir().unwrap();
        let bin = run.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("wine"), "").unwrap();
        let folder = Folder::create(run.path()).unwrap();
        let socket = folder.path().join(VIEW_SOCKET);
        let prefix = Prefix {
            wineserver: bin.join("wineserver"),
            path: run.path().join("pfx"),
        };
        let session = folder.register(game(), prefix).unwrap();
        assert!(session.shared.launch.can_stop);
        assert_eq!(session.shared.ask_to_close(), StopResult::Nothing);
        let view = UnixStream::connect(&socket).unwrap();
        (&view).write_all(b"ready\n").unwrap();
        wait_for("the view was never taken", || {
            session.shared.view.lock().unwrap().is_some()
        });
        let answers = std::thread::spawn(move || {
            let request = Lines::new(&view).next(None).unwrap();
            (&view).write_all(b"asked\n").unwrap();
            request
        });
        assert_eq!(session.shared.ask_to_close(), StopResult::Asked);
        assert_eq!(
            answers.join().unwrap(),
            format!("close {}", bin.join("wine").display()).into_bytes()
        );
    }
}
