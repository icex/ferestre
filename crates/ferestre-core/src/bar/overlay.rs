//! The end of the bar the overlay process holds: which launches there are.
//!
//! There is one overlay per login: [`Overlay::start`] gives up, without an
//! error, when another has the place. A launch is accepted only from a
//! process of this user that is the one it says it is, and its entry ends
//! with its connection or its process, whichever goes first. Before anything
//! is asked of a launch its process is checked again.

use super::launch::shut_down;
use super::*;
use std::collections::BTreeMap;
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, OnceLock};

/// How long a new connection may take to say which launch it is.
const REGISTER_WITHIN: Duration = Duration::from_secs(2);
/// Connections served at once, far more than anyone's games.
const MAX_CONNECTIONS: usize = 64;

/// How long a stop request is worth waiting for: the launch's `taskkill` and
/// its image view's answer each have a limit of their own inside this.
pub const STOP_ANSWER: Duration = Duration::from_secs(30);

/// Why a launch could not be asked to close its game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopError {
    /// There is no such launch any more.
    Ended,
    /// An earlier request has not been answered yet.
    Busy,
    /// No answer came in time. The request may still be carried out.
    NoAnswer,
}

/// The login's one overlay, listening for launches until it is dropped.
pub struct Overlay {
    shared: Arc<Shared>,
    listener: UnixListener,
    socket: PathBuf,
    /// Released after the socket is gone, so the next overlay finds neither.
    only: std::fs::File,
}

struct Shared {
    root: PathBuf,
    entries: Mutex<BTreeMap<String, Arc<Entry>>>,
    connections: AtomicUsize,
    ended: AtomicBool,
    wayland_windows: bool,
    changed: Box<dyn Fn() + Send + Sync>,
    close_native: OnceLock<CloseNative>,
}

type CloseNative = Box<dyn Fn(&Launch) -> Option<StopResult> + Send + Sync>;

struct Entry {
    launch: Launch,
    process: Process,
    stream: UnixStream,
    stop: Mutex<Requests>,
}

#[derive(Default)]
struct Requests {
    last: u64,
    waiting: Option<(u64, mpsc::Sender<StopResult>)>,
}

impl Overlay {
    /// Listen for launches in this login's `XDG_RUNTIME_DIR`. `None` when
    /// another overlay already does. `wayland_windows`: it can also be shown
    /// over a game with one of those; without that such a launch leaves.
    ///
    /// `changed` is called, from a thread of this module's, after a launch
    /// is added or ends; [`Overlay::launches`] says what there is now.
    pub fn start(
        runtime_dir: &Path,
        wayland_windows: bool,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Option<Overlay>> {
        let root = private_root(runtime_dir)?;
        let Some(only) = crate::running::try_lock(&root.join(OVERLAY_LOCK))? else {
            return Ok(None);
        };
        // With the lock held, a socket still there is a crashed overlay's.
        let socket = root.join(OVERLAY_SOCKET);
        match std::fs::remove_file(&socket) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        let shared = Arc::new(Shared {
            root,
            entries: Mutex::default(),
            connections: AtomicUsize::new(0),
            ended: AtomicBool::new(false),
            wayland_windows,
            changed: Box::new(changed),
            close_native: OnceLock::new(),
        });
        let accepting = listener.try_clone()?;
        let overlay = Overlay {
            shared: Arc::clone(&shared),
            listener,
            socket,
            only,
        };
        std::thread::Builder::new()
            .name("bar-accept".into())
            .spawn(move || accept(&shared, &accepting))?;
        Ok(Some(overlay))
    }

    /// The launches there are now. One whose process has gone is dropped,
    /// even if something still holds its connection open.
    pub fn launches(&self) -> Vec<Launch> {
        let entries: Vec<_> = self.shared.lock().values().cloned().collect();
        entries
            .into_iter()
            .filter(|entry| entry.running())
            .map(|entry| entry.launch.clone())
            .collect()
    }

    /// The private folder of a launch there is now.
    pub fn folder(&self, id: &str) -> Option<PathBuf> {
        self.entry(id)?;
        Some(self.shared.root.join(id))
    }

    /// The launch process `pid` belongs to, if it is one there is now: for
    /// telling which game a window is.
    pub fn launch_of(&self, pid: u32) -> Option<Launch> {
        let proc_root = Path::new("/proc");
        if let Some(id) = launch_of(proc_root, &self.shared.root, pid) {
            return Some(self.entry(&id)?.launch.clone());
        }
        // One that has lost the folder, as in a sandbox.
        let folder = native::folder_of(proc_root, pid)?;
        let id = folder.file_name()?.to_str()?;
        let launch = self.entry(id)?.launch.clone();
        (launch.native && folder == self.shared.root.join(id)).then_some(launch)
    }

    /// Have `close` ask a launch's game to close its window, where the game is
    /// a Linux program that Wine cannot be asked for: `None` where it is not
    /// one. It is called on the thread that asks.
    pub fn close_native_with(
        &self,
        close: impl Fn(&Launch) -> Option<StopResult> + Send + Sync + 'static,
    ) {
        let _ = self.shared.close_native.set(Box::new(close));
    }

    /// Ask launch `id` to ask its game to close, as closing its window would,
    /// and wait up to `limit` ([`STOP_ANSWER`]) for what came of it. Blocking.
    /// The game is never ended for staying open.
    pub fn request_stop(&self, id: &str, limit: Duration) -> Result<StopResult, StopError> {
        let entry = self.entry(id).ok_or(StopError::Ended)?;
        if !entry.launch.can_stop {
            return Ok(StopResult::Unavailable);
        }
        if let Some(close) = self.shared.close_native.get() {
            if let Some(result) = entry.launch.native.then(|| close(&entry.launch)).flatten() {
                return Ok(result);
            }
        }
        let (sender, answer) = mpsc::channel();
        let request = {
            let mut requests = entry.requests();
            if requests.waiting.is_some() {
                return Err(StopError::Busy);
            }
            requests.last += 1;
            let request = requests.last;
            requests.waiting = Some((request, sender));
            request
        };
        let message = FromOverlay::Stop {
            request,
            id: id.to_string(),
        };
        if send(&entry.stream, &message).is_err() {
            entry.hang_up();
            return Err(StopError::Ended);
        }
        // The sender goes when the connection ends, which ends the wait.
        // After a timeout the request stays open, so another is not sent on
        // top of one the launch is still working on.
        answer.recv_timeout(limit).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => StopError::NoAnswer,
            mpsc::RecvTimeoutError::Disconnected => StopError::Ended,
        })
    }

    /// Have launch `id` suspend its game once the bar has closed. Its entry
    /// ends when it has.
    pub fn request_suspend(&self, id: &str) {
        let Some(entry) = self.entry(id).filter(|entry| entry.launch.can_suspend) else {
            return;
        };
        let message = FromOverlay::Suspend { id: id.to_string() };
        if send(&entry.stream, &message).is_err() {
            entry.hang_up();
        }
    }

    /// Where the folder of launch `id` is, or was.
    pub(super) fn folder_of(&self, id: &str) -> PathBuf {
        self.shared.root.join(id)
    }

    fn entry(&self, id: &str) -> Option<Arc<Entry>> {
        let entry = self.shared.lock().get(id).cloned()?;
        entry.running().then_some(entry)
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.socket);
        shut_down(&self.listener);
        for entry in self.shared.lock().values() {
            entry.hang_up();
        }
        // Unlocked, not only closed: a child being started right now has a
        // copy of the descriptor until it execs, which would keep the lock.
        // Safety: a plain flock on a descriptor owned here.
        unsafe { libc::flock(self.only.as_raw_fd(), libc::LOCK_UN) };
    }
}

impl Entry {
    /// Whether the launch is still the process that registered. Hangs up on
    /// one that is not, which ends the entry.
    fn running(&self) -> bool {
        let running = self.process.running();
        if !running {
            self.hang_up();
        }
        running
    }

    fn hang_up(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }

    fn requests(&self) -> MutexGuard<'_, Requests> {
        self.stop.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Arc<Entry>>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Serve one connection until it ends.
    fn serve(&self, stream: UnixStream) {
        if stream.set_write_timeout(Some(WRITE_LIMIT)).is_err() {
            return;
        }
        let mut lines = Lines::new(&stream);
        let Some(line) = lines.next(Some(Instant::now() + REGISTER_WITHIN)) else {
            return;
        };
        let entry = match self.registration(&stream, &line) {
            Ok(entry) => Arc::new(entry),
            Err(reason) => {
                let _ = send(
                    &stream,
                    &FromOverlay::Refused {
                        version: VERSION,
                        reason: reason.into(),
                    },
                );
                return;
            }
        };
        let id = entry.launch.id.clone();
        {
            let mut entries = self.lock();
            // Checked under the lock `Overlay::drop` hangs up the rest with.
            if self.ended.load(Ordering::SeqCst) {
                return;
            }
            // The same launch again: its last connection is ending. Another
            // process that says it has the same ID is turned down.
            if let Some(before) = entries.get(&id) {
                if before.launch.pid != entry.launch.pid
                    || before.launch.start_time != entry.launch.start_time
                {
                    let _ = send(
                        &stream,
                        &FromOverlay::Refused {
                            version: VERSION,
                            reason: "launch ID in use".into(),
                        },
                    );
                    return;
                }
                before.hang_up();
            }
            entries.insert(id.clone(), Arc::clone(&entry));
        }
        let registered = FromOverlay::Registered {
            version: VERSION,
            wayland_windows: self.wayland_windows,
        };
        if send(&stream, &registered).is_ok() {
            (self.changed)();
            while let Some(line) = lines.next(None) {
                if let Ok(FromLaunch::StopResult { request, result }) =
                    serde_json::from_slice(&line)
                {
                    let mut requests = entry.requests();
                    if let Some((_, sender)) =
                        requests.waiting.take_if(|(waiting, _)| *waiting == request)
                    {
                        let _ = sender.send(result);
                    }
                }
            }
        }
        // Under a lock of its own: a request made from here on finds the
        // connection closed.
        entry.hang_up();
        entry.requests().waiting = None;
        let mut entries = self.lock();
        if entries.get(&id).is_some_and(|now| Arc::ptr_eq(now, &entry)) {
            entries.remove(&id);
        }
        drop(entries);
        (self.changed)();
    }

    /// The launch a first message describes, if it is what it says.
    fn registration(&self, stream: &UnixStream, line: &[u8]) -> Result<Entry, &'static str> {
        if version_of(line) != Some(VERSION) {
            return Err("version");
        }
        let Ok(FromLaunch::Register { launch, .. }) = serde_json::from_slice(line) else {
            return Err("message");
        };
        launch.check()?;
        // The kernel's word for which process this is, not the message's.
        let peer = peer(stream).map_err(|_| "process")?;
        if u32::try_from(peer.pid) != Ok(launch.pid) {
            return Err("process");
        }
        let process = Process::open(launch.pid, launch.start_time).ok_or("process")?;
        if !is_private(&self.root.join(&launch.id)) {
            return Err("folder");
        }
        Ok(Entry {
            launch,
            process,
            stream: stream.try_clone().map_err(|_| "connection")?,
            stop: Mutex::default(),
        })
    }
}

fn accept(shared: &Arc<Shared>, listener: &UnixListener) {
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(_) if shared.ended.load(Ordering::SeqCst) => return,
            Err(_) => {
                // Out of descriptors, most likely. Not a reason to spin.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if !is_own(&stream) || shared.connections.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            continue;
        }
        shared.connections.fetch_add(1, Ordering::SeqCst);
        let serving = Arc::clone(shared);
        let spawned = std::thread::Builder::new()
            .name("bar-launch".into())
            .spawn(move || {
                serving.serve(stream);
                serving.connections.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            shared.connections.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::launch::{Folder, Game, Prefix, Session};
    use super::super::tests::sample;
    use super::*;
    use std::process::{Child, Command};

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn start(run: &Path) -> Overlay {
        Overlay::start(run, false, || {})
            .unwrap()
            .expect("no other overlay")
    }

    fn register(run: &Path) -> Session {
        let folder = Folder::create(run).unwrap();
        let game = Game {
            name: "Fixture".into(),
            product_id: "LOCAL-FIXTURE".into(),
            ..Game::default()
        };
        let prefix = Prefix {
            wineserver: run.join("bin/wineserver"),
            path: run.join("proton/pfx"),
        };
        folder.register(game, prefix).unwrap()
    }

    /// What the overlay answers a hand-written first line with.
    fn answer(run: &Path, line: &[u8]) -> (UnixStream, Option<Vec<u8>>) {
        let stream = UnixStream::connect(root(run).join(OVERLAY_SOCKET)).unwrap();
        (&stream).write_all(line).unwrap();
        let answer = Lines::new(&stream).next(Some(Instant::now() + Duration::from_secs(5)));
        (stream, answer)
    }

    fn message(launch: Launch) -> Vec<u8> {
        let mut line = serde_json::to_vec(&FromLaunch::Register {
            version: VERSION,
            launch,
        })
        .unwrap();
        line.push(b'\n');
        line
    }

    #[test]
    fn a_launch_is_listed_while_it_lasts_and_there_is_one_overlay() {
        let run = tempfile::tempdir().unwrap();
        let changes = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&changes);
        let overlay = Overlay::start(run.path(), false, move || {
            count.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap()
        .unwrap();
        assert!(
            Overlay::start(run.path(), false, || {}).unwrap().is_none(),
            "a second overlay took the first one's place"
        );
        let first = register(run.path());
        let second = register(run.path());
        wait_for("the launches were never listed", || {
            overlay.launches().len() == 2
        });
        let listed = &overlay.launches()[0];
        assert_eq!(listed.name, "Fixture");
        assert_eq!(listed.pid, std::process::id());
        assert!(!listed.can_stop, "there is no wine to ask with");
        assert!(overlay.folder(&listed.id).unwrap().join("input").exists());
        drop(first);
        wait_for("an ended launch stayed", || overlay.launches().len() == 1);
        drop(second);
        wait_for("an ended launch stayed", || overlay.launches().is_empty());
        wait_for("changes were not reported", || {
            changes.load(Ordering::SeqCst) == 4
        });
    }

    #[test]
    fn a_launch_finds_an_overlay_that_starts_late_or_starts_again() {
        let run = tempfile::tempdir().unwrap();
        let _session = register(run.path());
        std::thread::sleep(Duration::from_millis(400));
        for _ in 0..2 {
            let overlay = start(run.path());
            wait_for("the launch never came back", || {
                overlay.launches().len() == 1
            });
        }
        // What a crashed one leaves: a socket nobody listens on.
        let socket = root(run.path()).join(OVERLAY_SOCKET);
        drop(UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        let overlay = start(run.path());
        wait_for("the launch never came back", || {
            overlay.launches().len() == 1
        });
    }

    #[test]
    fn only_a_launch_that_is_what_it_says_is_taken() {
        let run = tempfile::tempdir().unwrap();
        let overlay = start(run.path());
        let id = "0123456789abcdef";
        make_private(&root(run.path()).join(id)).unwrap();
        let good = sample(id);
        let refused = |line: &[u8]| {
            let (_stream, answer) = answer(run.path(), line);
            match serde_json::from_slice(&answer.expect("no answer")).unwrap() {
                FromOverlay::Refused { reason, .. } => reason,
                other => panic!("taken: {other:?}"),
            }
        };
        // Another process of this user's, alive and really started then.
        let mut other = Command::new("sleep").arg("60").spawn().unwrap();
        let other_started = start_time(Path::new("/proc"), other.id()).unwrap();
        let reason = refused(&message(Launch {
            pid: other.id(),
            start_time: other_started,
            ..good.clone()
        }));
        other.kill().unwrap();
        other.wait().unwrap();
        assert_eq!(reason, "process");
        assert_eq!(
            refused(&message(Launch {
                start_time: good.start_time + 1,
                ..good.clone()
            })),
            "process",
            "a reused pid"
        );
        assert_eq!(refused(&message(sample("fedcba9876543210"))), "folder");
        assert_eq!(refused(&message(sample("../../../../etc"))), "launch ID");
        assert_eq!(
            refused(b"{\"type\":\"register\",\"version\":2,\"launch\":7}\n"),
            "version"
        );
        assert_eq!(refused(b"hello\n"), "version");
        assert!(overlay.launches().is_empty());

        let (_stream, answer) = answer(run.path(), &message(good.clone()));
        assert!(String::from_utf8(answer.unwrap())
            .unwrap()
            .contains("registered"));
        assert_eq!(overlay.launches(), [good]);
    }

    #[test]
    fn a_connection_that_says_nothing_or_too_much_is_dropped() {
        let run = tempfile::tempdir().unwrap();
        let _overlay = start(run.path());
        let started = Instant::now();
        let (_stream, silent) = answer(run.path(), b"");
        assert_eq!(silent, None);
        assert!(started.elapsed() < REGISTER_WITHIN + Duration::from_secs(2));
        let stream = UnixStream::connect(root(run.path()).join(OVERLAY_SOCKET)).unwrap();
        // The other end may hang up before all of it is written.
        let _ = (&stream).write_all(&vec![b'x'; 2 * MAX_LINE]);
        let mut left = Vec::new();
        let _ = (&stream).read_to_end(&mut left);
        assert!(left.is_empty(), "an endless line was answered");
    }

    /// A process that registers, passes its connection to a child and dies:
    /// the connection is still open, and the entry ends all the same.
    #[test]
    fn a_launch_whose_process_died_is_expired_with_its_connection_open() {
        let run = tempfile::tempdir().unwrap();
        let overlay = start(run.path());
        let id = "0123456789abcdef";
        make_private(&root(run.path()).join(id)).unwrap();
        let script = r#"
import json, os, socket, subprocess, sys, time
stat = open('/proc/self/stat').read().rsplit(')', 1)[1].split()
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
s.sendall(json.dumps({'type': 'register', 'version': 1, 'launch': {
    'id': sys.argv[2], 'pid': os.getpid(), 'start_time': int(stat[19]),
    'name': 'Orphan', 'product_id': 'X', 'can_stop': True}}).encode() + b'\n')
s.recv(100)
child = subprocess.Popen(['sleep', '60'], pass_fds=(s.fileno(),),
                         stdout=subprocess.DEVNULL)
print(child.pid, flush=True)
sys.stdin.read()
"#;
        let mut launch: Child = Command::new("python3")
            .args(["-c", script])
            .arg(root(run.path()).join(OVERLAY_SOCKET))
            .arg(id)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut holder = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(launch.stdout.take().unwrap()),
            &mut holder,
        )
        .unwrap();
        let holder: i32 = holder.trim().parse().unwrap();
        let listed = overlay.launches();
        launch.kill().unwrap();
        launch.wait().unwrap();
        let after = overlay.launches();
        let stop = overlay.request_stop(id, Duration::from_secs(1));
        // Safety: the `sleep` the script above started, still running.
        unsafe { libc::kill(holder, libc::SIGKILL) };
        assert_eq!(listed.len(), 1);
        assert_eq!(after, []);
        assert_eq!(stop, Err(StopError::Ended));
    }

    #[test]
    fn a_stop_is_answered_once_and_ends_with_the_launch() {
        let run = tempfile::tempdir().unwrap();
        let overlay = Arc::new(start(run.path()));
        let id = "0123456789abcdef";
        make_private(&root(run.path()).join(id)).unwrap();
        let limit = Duration::from_secs(10);
        assert_eq!(overlay.request_stop(id, limit), Err(StopError::Ended));

        let (stream, _) = answer(run.path(), &message(sample(id)));
        let asking = |limit| {
            let overlay = Arc::clone(&overlay);
            std::thread::spawn(move || overlay.request_stop(id, limit))
        };
        let asked = asking(limit);
        let mut lines = Lines::new(&stream);
        let line = lines.next(Some(Instant::now() + limit)).unwrap();
        let FromOverlay::Stop { request, id: named } = serde_json::from_slice(&line).unwrap()
        else {
            panic!("not a stop request");
        };
        assert_eq!(named, id);
        assert_eq!(overlay.request_stop(id, limit), Err(StopError::Busy));
        // An answer to some other request is not this one's.
        for (request, result) in [
            (request + 7, StopResult::Nothing),
            (request, StopResult::Asked),
        ] {
            send(&stream, &FromLaunch::StopResult { request, result }).unwrap();
        }
        assert_eq!(asked.join().unwrap(), Ok(StopResult::Asked));

        assert_eq!(
            overlay.request_stop(id, Duration::from_millis(100)),
            Err(StopError::NoAnswer)
        );
        assert_eq!(overlay.request_stop(id, limit), Err(StopError::Busy));
        drop(lines);
        drop(stream);
        wait_for("the launch stayed", || overlay.launches().is_empty());
        assert_eq!(overlay.request_stop(id, limit), Err(StopError::Ended));

        // Its connection goes while a request waits.
        let (stream, _) = answer(run.path(), &message(sample(id)));
        let asked = asking(limit);
        Lines::new(&stream)
            .next(Some(Instant::now() + limit))
            .unwrap();
        drop(stream);
        assert_eq!(asked.join().unwrap(), Err(StopError::Ended));
    }
}
