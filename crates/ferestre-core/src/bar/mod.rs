//! The in-game bar's side of a launch.
//!
//! The bar is drawn by one overlay process per login. Each `ferestre run`
//! tells it about its game over a Unix socket only this user can reach, and
//! shares two small files with the game's own side. This module is what both
//! ends agree on; [`launch`] is the end `ferestre run` holds, [`overlay`] the
//! one the overlay process does.
//!
//! ```text
//! $XDG_RUNTIME_DIR/ferestre/bar/      0700
//!     overlay.sock                    where the overlay listens
//!     overlay.lock                    held by the one overlay
//!     launches.lock                   held for a moment while a launch
//!                                     folder is made or cleared away
//!     button.lock, button.bar,
//!     trigger.sock                    see [`trigger`]
//!     signing-out                     see [`sign_out`]
//!     <launch-id>/                    0700, FERESTRE_BAR_DIR in the game;
//!                                     its launch holds a lock on it
//!         input                       see [`input_page`]
//!         frames                      see [`frames_page`]
//!         view.sock                   where the launch listens for its
//!                                     real-path image view, if it has one
//!         wayland                     made by `scripts/game-session.py` when
//!                                     the game's window is not an X11 one.
//!                                     Empty for one of Wine's; else whose
//!                                     it is, as "<pid> <start time>", or
//!                                     "hidden" when nobody can tell
//! ```
//!
//! Messages are JSON objects, one per line. The launch speaks first, with
//! [`FromLaunch::Register`] and the protocol version; the entry lasts as long
//! as the connection. The overlay may then ask for the game to be closed. It
//! never signals anything: the launch does the asking, as the window's Stop
//! does, and never goes on to end a game that stays open. No token, account
//! name or path is ever sent.

pub mod audio;
pub mod chat;
pub mod desktop;
pub mod hold;
pub mod launch;
pub mod layer_shell;
pub mod native;
pub mod next;
pub mod overlay;
pub mod pads;
pub mod sign_out;
pub mod social;
pub mod start;
pub mod trigger;
pub mod xbox_page;

pub use audio::is_windows_program;

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Names a launch's private folder to its game. Set only when the bar is on.
pub const DIR_ENV: &str = "FERESTRE_BAR_DIR";
/// The version of the messages, and of the two files.
pub const VERSION: u32 = 1;
/// A runtime that keeps pad input from the game while the bar is open.
pub const PAD_CAPABILITY: &str = "input.bar-suppress";

pub const INPUT_FILE: &str = "input";
pub const INPUT_SIZE: usize = 64;
pub const FRAMES_FILE: &str = "frames";
pub const FRAMES_SIZE: usize = 4096;

/// The desktop entry's name, by which the desktop knows Ferestre.
pub const APP_ID: &str = "io.github.icex.ferestre";

const VIEW_SOCKET: &str = "view.sock";
const WAYLAND_FILE: &str = "wayland";
const OVERLAY_SOCKET: &str = "overlay.sock";
const OVERLAY_LOCK: &str = "overlay.lock";
const LAUNCHES_LOCK: &str = "launches.lock";

/// The longest message either end reads.
const MAX_LINE: usize = 64 * 1024;
/// How long one message may take to be written.
const WRITE_LIMIT: Duration = Duration::from_secs(2);
const MAX_TEXT: usize = 200;
const MAX_CAPABILITIES: usize = 256;

/// Whether a launch gets the bar: it is not turned off, and the launch does not
/// keep Steam's own overlay, which would open over it.
pub fn eligible(enabled: bool, options: &crate::launch::Options) -> bool {
    enabled && !options.steam_integration
}

/// Whether the game of the launch with this folder has a Wayland window, as
/// `scripts/game-session.py` says once it has chosen the display path.
pub fn has_wayland_window(folder: &Path) -> bool {
    folder.join(WAYLAND_FILE).exists()
}

/// Whether the launch with this folder says which process its window is of.
pub fn names_its_window(folder: &Path) -> bool {
    std::fs::metadata(folder.join(WAYLAND_FILE)).is_ok_and(|file| file.len() > 0)
}

/// Whether process `pid`, which was given this launch's folder, shows the game
/// in its Wayland window. What a game starts outside Wine, such as a browser,
/// inherits the folder too. So it is a Windows program, or the Gamescope that
/// `scripts/game-session.py` started.
pub fn shows_game(proc_root: &Path, folder: &Path, pid: u32) -> bool {
    let Ok(said) = std::fs::read_to_string(folder.join(WAYLAND_FILE)) else {
        return false;
    };
    if said.is_empty() {
        return audio::is_windows_program(proc_root, pid);
    }
    start_time(proc_root, pid).is_some_and(|started| said == format!("{pid} {started}"))
}

/// Whether process `pid`, which has a window, is the bar or its chat.
pub fn is_bar(proc_root: &Path, pid: u32) -> bool {
    // The kernel cuts the name off after 15 bytes.
    std::fs::read_to_string(proc_root.join(format!("{pid}/comm")))
        .is_ok_and(|name| name.starts_with("ferestre-overla") || name.starts_with("ferestre-chat"))
}

/// The bar's folder in a login's `XDG_RUNTIME_DIR`.
pub fn root(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("ferestre/bar")
}

/// A new `input` file: not paused, and no heartbeat yet.
///
/// Little endian: "FBIN", u32 version, u32 paused, u32 reserved, u64
/// heartbeat in CLOCK_MONOTONIC nanoseconds, rest zero.
pub fn input_page() -> [u8; INPUT_SIZE] {
    page(b"FBIN")
}

/// How old the heartbeat may get. The runtime gives the game its controller
/// back after that, whatever the overlay last said.
const HEARTBEAT_LIFE: Duration = Duration::from_secs(1);

/// Whether the bar is open over a game of this login, and so has the
/// controllers. For our own window, which reads them too.
pub fn is_open(runtime_dir: &Path) -> bool {
    let Ok(launches) = std::fs::read_dir(root(runtime_dir)) else {
        return false;
    };
    launches
        .flatten()
        .any(|launch| is_paused(&launch.path().join(INPUT_FILE)))
}

fn is_paused(input: &Path) -> bool {
    let mut page = [0; INPUT_SIZE];
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(input);
    if file
        .and_then(|mut file| file.read_exact(&mut page))
        .is_err()
    {
        return false;
    }
    let number = |at: usize| u32::from_le_bytes(page[at..at + 4].try_into().unwrap());
    let beat = u64::from_le_bytes(page[16..24].try_into().unwrap());
    let age = monotonic_ns().checked_sub(beat);
    page[..4] == *b"FBIN"
        && number(4) == VERSION
        && number(8) == 1
        && age.is_some_and(|age| u128::from(age) <= HEARTBEAT_LIFE.as_nanos())
}

fn monotonic_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // Safety: it only fills in `now`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// A new `frames` file: no frame counted yet.
///
/// Little endian: "FBFR", u32 version, u64 frames, u32 pid, u32 next index,
/// then from byte 64 a ring of 256 u64 CLOCK_MONOTONIC nanoseconds.
pub fn frames_page() -> [u8; FRAMES_SIZE] {
    page(b"FBFR")
}

fn page<const N: usize>(magic: &[u8; 4]) -> [u8; N] {
    let mut page = [0; N];
    page[..4].copy_from_slice(magic);
    page[4..8].copy_from_slice(&VERSION.to_le_bytes());
    page
}

/// What the overlay is told about one launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// Names the launch's folder: 16 lower-case hex digits.
    pub id: String,
    /// The `ferestre run` process, which is there for as long as the game.
    pub pid: u32,
    /// When it started, in clock ticks since boot: with the pid, one process
    /// and never a later one that was given the same pid.
    pub start_time: u64,
    /// The game's name, to show.
    pub name: String,
    pub product_id: String,
    /// The Xbox title ID in decimal, when the package names one.
    #[serde(default)]
    pub title_id: Option<String>,
    /// The client's profile ID of the Player. `None` for a game without one.
    #[serde(default)]
    pub player: Option<String>,
    /// What the runtime provides, such as [`PAD_CAPABILITY`].
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Whether the launch can ask its game to close.
    #[serde(default)]
    pub can_stop: bool,
    /// Whether the launch can suspend its game, or else why not. Neither
    /// where games are not started so that they can be suspended.
    #[serde(default)]
    pub can_suspend: bool,
    #[serde(default)]
    pub suspend_refusal: Option<String>,
    /// Seconds the game was suspended so far, which are not played time.
    #[serde(default)]
    pub away: u64,
    /// Whether the game may be a Linux program, which the recipe's wrapper runs
    /// in place of Wine: see [`native`]. Only then may one be the game.
    #[serde(default)]
    pub native: bool,
}

impl Launch {
    pub fn provides(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }

    /// The launch as it may be sent: text without control characters and cut
    /// to length, and no field [`Launch::check`] would refuse it for.
    fn cleaned(mut self) -> Launch {
        self.name = plain(&self.name);
        self.product_id = plain(&self.product_id);
        if self.name.trim().is_empty() {
            self.name = self.product_id.clone();
        }
        self.title_id = self.title_id.filter(|id| valid_title_id(id));
        self.player = self
            .player
            .filter(|id| crate::accounts::valid_profile_id(id));
        self.suspend_refusal = self.suspend_refusal.map(|why| plain(&why));
        self.capabilities.retain(|c| valid_capability(c));
        self.capabilities.truncate(MAX_CAPABILITIES);
        self
    }

    /// Whether every field is what a launch would send.
    fn check(&self) -> Result<(), &'static str> {
        if !valid_id(&self.id) {
            return Err("launch ID");
        }
        if self.name.is_empty() || plain(&self.name) != self.name {
            return Err("name");
        }
        if self.product_id.is_empty() || plain(&self.product_id) != self.product_id {
            return Err("product ID");
        }
        if self
            .title_id
            .as_deref()
            .is_some_and(|id| !valid_title_id(id))
        {
            return Err("title ID");
        }
        if self
            .player
            .as_deref()
            .is_some_and(|id| !crate::accounts::valid_profile_id(id))
        {
            return Err("Player");
        }
        if self
            .suspend_refusal
            .as_deref()
            .is_some_and(|why| plain(why) != why)
        {
            return Err("refusal");
        }
        if self.capabilities.len() > MAX_CAPABILITIES
            || !self.capabilities.iter().all(|c| valid_capability(c))
        {
            return Err("capabilities");
        }
        Ok(())
    }
}

fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

fn valid_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_title_id(id: &str) -> bool {
    id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u32>().is_ok_and(|id| id != 0)
}

fn valid_capability(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

/// What came of asking a game to close.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopResult {
    /// Its windows were asked. It may save, ask the person, or stay open;
    /// nothing ends it.
    Asked,
    /// Nothing was asked: it is still starting, or did not take the request.
    Nothing,
    /// This launch has no way to ask.
    Unavailable,
}

/// A line from a launch.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum FromLaunch {
    Register { version: u32, launch: Launch },
    StopResult { request: u64, result: StopResult },
}

/// A line from the overlay.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum FromOverlay {
    Registered {
        version: u32,
        /// It finds a game's Wayland window as well. Not said by an overlay
        /// from before there was that.
        #[serde(default)]
        wayland_windows: bool,
    },
    /// The entry was not taken, and the connection ends.
    Refused { version: u32, reason: String },
    /// Ask launch `id`'s game to close.
    Stop { request: u64, id: String },
    /// Suspend launch `id`'s game, once the bar has closed. The entry ends
    /// when it is; the launch tells the player if it could not be.
    Suspend { id: String },
}

/// The version of a first message, read before the rest of it, which another
/// version may have changed.
fn version_of(line: &[u8]) -> Option<u32> {
    #[derive(Deserialize)]
    struct Versioned {
        version: u32,
    }
    Some(serde_json::from_slice::<Versioned>(line).ok()?.version)
}

fn send(stream: &UnixStream, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    let mut stream = stream;
    stream.write_all(&line)
}

/// Whole lines from a connection, none longer than [`MAX_LINE`].
struct Lines<'a> {
    stream: &'a UnixStream,
    pending: Vec<u8>,
}

impl<'a> Lines<'a> {
    fn new(stream: &'a UnixStream) -> Self {
        Lines {
            stream,
            pending: Vec::new(),
        }
    }

    /// The next line without its newline. `None` once the connection ends,
    /// a line is too long, or `by` passes.
    fn next(&mut self, by: Option<Instant>) -> Option<Vec<u8>> {
        let mut searched = 0;
        loop {
            if let Some(at) = self.pending[searched..].iter().position(|b| *b == b'\n') {
                let rest = self.pending.split_off(searched + at + 1);
                let mut line = std::mem::replace(&mut self.pending, rest);
                line.pop();
                return Some(line);
            }
            searched = self.pending.len();
            if searched >= MAX_LINE {
                return None;
            }
            let limit = match by {
                Some(by) => Some(
                    by.checked_duration_since(Instant::now())
                        .filter(|left| !left.is_zero())?,
                ),
                None => None,
            };
            self.stream.set_read_timeout(limit).ok()?;
            let mut chunk = [0u8; 4096];
            match self.stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => self.pending.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
}

/// Who is at the other end of a connection, as the kernel recorded it when
/// the connection was made.
fn peer(stream: &UnixStream) -> std::io::Result<libc::ucred> {
    let mut peer = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // Safety: getsockopt fills in at most `size` bytes of `peer`.
    let done = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut peer as *mut libc::ucred).cast(),
            &mut size,
        )
    };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(peer)
}

/// Whether a process of this user is at the other end.
fn is_own(stream: &UnixStream) -> bool {
    peer(stream).is_ok_and(|peer| peer.uid == crate::running::own_uid())
}

/// When process `pid` started, in clock ticks since boot.
pub fn start_time(proc_root: &Path, pid: u32) -> Option<u64> {
    let stat = std::fs::read(proc_root.join(pid.to_string()).join("stat")).ok()?;
    // The second field is the program's name in brackets and may hold
    // anything, brackets and spaces included. The start is the 22nd.
    let after = stat.iter().rposition(|b| *b == b')')?;
    std::str::from_utf8(&stat[after + 1..])
        .ok()?
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// One process, held by a descriptor that never comes to mean another.
struct Process {
    pid: u32,
    start_time: u64,
    pidfd: OwnedFd,
}

impl Process {
    /// The process `pid` that started at `start_time`, if that is what the
    /// pid still names.
    fn open(pid: u32, start_time: u64) -> Option<Process> {
        // Safety: pidfd_open takes a pid and flags and returns a new,
        // close-on-exec descriptor.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
        if fd < 0 {
            return None;
        }
        // Safety: just returned to us, and owned by nothing else.
        let pidfd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        let process = Process {
            pid,
            start_time,
            pidfd,
        };
        // Checked with the descriptor open: a pid is not given out again
        // until its process is gone, which the descriptor would say.
        process.running().then_some(process)
    }

    fn running(&self) -> bool {
        let mut exit = libc::pollfd {
            fd: self.pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let same = start_time(Path::new("/proc"), self.pid) == Some(self.start_time);
        // Safety: poll reads and writes one entry we own.
        same && unsafe { libc::poll(&mut exit, 1, 0) } == 0
    }
}

/// The launch that process `pid` belongs to, from the folder its environment
/// names. For telling which game a window is.
pub fn launch_of(proc_root: &Path, root: &Path, pid: u32) -> Option<String> {
    let environ = std::fs::read(proc_root.join(pid.to_string()).join("environ")).ok()?;
    let dir = environ.split(|b| *b == 0).find_map(|pair| {
        pair.strip_prefix(DIR_ENV.as_bytes())?
            .strip_prefix(b"=".as_slice())
    })?;
    let dir = Path::new(std::ffi::OsStr::from_bytes(dir));
    let id = dir.file_name()?.to_str()?;
    (dir.parent() == Some(root) && valid_id(id)).then(|| id.to_string())
}

/// Make the bar's folder, or check that the one there is private to this
/// user: anyone who could put a file in it could speak for a game.
fn private_root(runtime_dir: &Path) -> std::io::Result<PathBuf> {
    let root = root(runtime_dir);
    if let Some(parent) = root.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match make_private(&root) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        made => made?,
    }
    if !is_private(&root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} is not a private folder of this user", root.display()),
        ));
    }
    Ok(root)
}

fn make_private(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

fn is_private(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(dir)
        .is_ok_and(|m| m.is_dir() && m.uid() == crate::running::own_uid() && m.mode() & 0o077 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn sample(id: &str) -> Launch {
        Launch {
            id: id.into(),
            pid: std::process::id(),
            start_time: start_time(Path::new("/proc"), std::process::id()).unwrap(),
            name: "Fixture".into(),
            product_id: "9ZZBARTEST01".into(),
            title_id: Some("1805377176".into()),
            player: Some("0123456789abcdef0123456789abcdef".into()),
            capabilities: vec![PAD_CAPABILITY.into()],
            can_stop: true,
            can_suspend: true,
            suspend_refusal: None,
            away: 0,
            native: false,
        }
    }

    #[test]
    fn the_files_have_the_agreed_layout() {
        let input = input_page();
        assert_eq!(input.len(), 64);
        assert_eq!(&input[..8], b"FBIN\x01\0\0\0");
        assert!(input[8..].iter().all(|b| *b == 0));
        let frames = frames_page();
        assert_eq!(frames.len(), 4096);
        assert_eq!(&frames[..8], b"FBFR\x01\0\0\0");
        assert!(frames[8..].iter().all(|b| *b == 0));
    }

    #[test]
    fn the_bar_is_open_while_an_overlay_keeps_a_controller_paused() {
        let run = tempfile::tempdir().unwrap();
        assert!(!is_open(run.path()));
        for launch in ["00000000000000a1", "00000000000000a2"] {
            std::fs::create_dir_all(root(run.path()).join(launch)).unwrap();
        }
        let input = root(run.path()).join("00000000000000a2").join(INPUT_FILE);
        let says = |change: &dyn Fn(&mut [u8; INPUT_SIZE])| {
            let mut page = input_page();
            page[8] = 1;
            page[16..24].copy_from_slice(&monotonic_ns().to_le_bytes());
            change(&mut page);
            std::fs::write(&input, page).unwrap();
            is_open(run.path())
        };
        assert!(says(&|_| ()));
        assert!(!says(&|page| page[8] = 0), "closed");
        assert!(!says(&|page| page[4] = 9), "of another version");
        assert!(!says(&|page| page[0] = 0), "another file");
        let old = monotonic_ns() - 1_500_000_000;
        assert!(
            !says(&|page| page[16..24].copy_from_slice(&old.to_le_bytes())),
            "an overlay that is gone"
        );
        assert!(says(&|_| ()));
        std::fs::rename(&input, run.path().join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(run.path().join("elsewhere"), &input).unwrap();
        assert!(!is_open(run.path()), "not the launch's own file");
    }

    #[test]
    fn a_launch_that_keeps_steams_overlay_gets_no_bar() {
        let own = crate::launch::Options::default();
        let steam = crate::launch::Options {
            steam_integration: true,
            ..Default::default()
        };
        assert!(eligible(true, &own));
        assert!(!eligible(true, &steam));
        assert!(!eligible(false, &own));
    }

    #[test]
    fn the_start_time_is_read_past_any_program_name() {
        let proc = tempfile::tempdir().unwrap();
        std::fs::create_dir(proc.path().join("7")).unwrap();
        let mut stat = b"7 (a ) S 9 (\xff) S".to_vec();
        for field in 4..=30 {
            stat.extend_from_slice(format!(" {field}").as_bytes());
        }
        std::fs::write(proc.path().join("7/stat"), stat).unwrap();
        assert_eq!(start_time(proc.path(), 7), Some(22));
        assert_eq!(start_time(proc.path(), 8), None);
    }

    #[test]
    fn a_pid_that_came_to_mean_another_process_is_not_the_launch() {
        let own = std::process::id();
        let started = start_time(Path::new("/proc"), own).unwrap();
        assert!(Process::open(own, started).is_some());
        assert!(Process::open(own, started + 1).is_none());

        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let started = start_time(Path::new("/proc"), child.id()).unwrap();
        let process = Process::open(child.id(), started).unwrap();
        assert!(process.running());
        child.kill().unwrap();
        // Dead but not reaped: its pid and start time can still be read.
        let deadline = Instant::now() + Duration::from_secs(5);
        while process.running() {
            assert!(
                Instant::now() < deadline,
                "a dead process counts as running"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(start_time(Path::new("/proc"), child.id()), Some(started));
        child.wait().unwrap();
        assert!(!process.running());
    }

    #[test]
    fn a_window_is_matched_to_its_launch_by_the_folder_it_was_given() {
        let proc = tempfile::tempdir().unwrap();
        let root = Path::new("/run/user/1/ferestre/bar");
        let of = |environ: &[u8]| {
            std::fs::create_dir_all(proc.path().join("9")).unwrap();
            std::fs::write(proc.path().join("9/environ"), environ).unwrap();
            launch_of(proc.path(), root, 9)
        };
        assert_eq!(
            of(b"A=1\0FERESTRE_BAR_DIR=/run/user/1/ferestre/bar/0123456789abcdef\0").as_deref(),
            Some("0123456789abcdef")
        );
        for other in [
            &b"A=1\0"[..],
            b"XFERESTRE_BAR_DIR=/run/user/1/ferestre/bar/0123456789abcdef\0",
            b"FERESTRE_BAR_DIR=/tmp/0123456789abcdef\0",
            b"FERESTRE_BAR_DIR=/run/user/1/ferestre/bar/..\0",
        ] {
            assert_eq!(of(other), None);
        }
    }

    #[test]
    fn what_a_launch_sends_is_cleaned_and_what_arrives_is_checked() {
        let good = sample("0123456789abcdef");
        assert_eq!(good.check(), Ok(()));
        let messy = Launch {
            name: format!("A\n\u{1b}[31m{}", "x".repeat(500)),
            title_id: Some("0".into()),
            player: Some("somebody@example.invalid".into()),
            capabilities: vec!["ok.one".into(), "not ok".into()],
            ..good.clone()
        };
        assert!(messy.check().is_err());
        let clean = messy.cleaned();
        assert_eq!(clean.check(), Ok(()));
        assert!(clean.name.starts_with("A[31mx") && clean.name.len() == MAX_TEXT);
        assert_eq!(clean.title_id, None);
        assert_eq!(clean.player, None);
        assert_eq!(clean.capabilities, ["ok.one"]);
        for id in ["", "..", "0123456789ABCDEF", "0123456789abcdef0"] {
            assert!(sample(id).check().is_err(), "{id:?}");
        }
    }

    #[test]
    fn the_folder_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let run = tempfile::tempdir().unwrap();
        let root = private_root(run.path()).unwrap();
        let mode = std::fs::metadata(&root).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(private_root(run.path()).is_ok(), "made once, then kept");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_root(run.path()).is_err());
        std::fs::remove_dir(&root).unwrap();
        let elsewhere = run.path().join("elsewhere");
        make_private(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &root).unwrap();
        assert!(private_root(run.path()).is_err(), "a link was followed");
    }
}
