//! The room that a game runs in.
//!
//! A program can only come back as it was if its process numbers are free, its
//! clock does not go back, and `/tmp` and shared memory hold what they held. So
//! a game gets its own of each: namespaces, which any user can make. It stays the
//! same user, sees the same files and the same network.
//!
//! ```text
//! systemd's scope
//!   ferestre-room start     stays until the game has ended, and has its exit code
//!   the room's first        process 1: collects what is left behind, passes on
//!     the tree's root       what the game prints. The root and all below is saved
//!       the game's command
//! ```

use crate::sys::{self, done};
use crate::window;
use anyhow::{bail, ensure, Context, Result};
use std::ffi::{CString, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};

/// What is ours in the room's own `/tmp`: this program, which is the root of the
/// tree, and where the game's words go.
pub const OWN: &str = "/tmp/.ferestre-room";
/// What notes what the game asks of the graphics card.
pub const NOTES: &str = "ferestre-card-notes.so";
const SPACES: i32 = libc::CLONE_NEWPID | libc::CLONE_NEWNS | libc::CLONE_NEWIPC | CLONE_NEWTIME;
const CLONE_NEWTIME: i32 = 0x80;
/// What comes over from the login's `/tmp`.
const X11: &str = "/tmp/.X11-unix";
/// What is said when the system lets nobody make a room.
pub(crate) const NO_ROOM: [&str; 2] = [
    "this system does not let a program make one",
    "this system gives it no processes",
];
const STOPS: [i32; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// How far the clocks in the room are ahead of the computer's, in nanoseconds.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ahead {
    pub monotonic: i64,
    pub boot: i64,
}

impl Ahead {
    /// As `/proc/self/timens_offsets` takes it.
    fn text(self) -> String {
        let line = |name: &str, by: i64| {
            let second = 1_000_000_000;
            format!(
                "{name} {} {}\n",
                by.div_euclid(second),
                by.rem_euclid(second)
            )
        };
        line("monotonic", self.monotonic) + &line("boottime", self.boot)
    }
}

pub fn own(name: &str) -> PathBuf {
    Path::new(OWN).join(name)
}

/// A room, seen from outside.
pub struct Room {
    /// Its process 1, by its number outside.
    pub first: i32,
    tell: File,
    hear: File,
}

impl Room {
    /// Make a room. `shown` is called in it, with all rights there, before
    /// anything runs. Files below `/tmp` that `paths` name are there too. Only
    /// for a program with one thread.
    pub fn make(
        ahead: Ahead,
        paths: &[PathBuf],
        shown: impl FnOnce() -> Result<()>,
    ) -> Result<Room> {
        let (hear, say) = sys::pipe()?;
        let (listen, tell) = sys::pipe()?;
        // Safety: no pointers. What is left behind comes to this process.
        done(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) })?;
        let Some(maker) = sys::fork()? else {
            drop((hear, tell));
            let failed = make(ahead, paths, shown, &say, listen).unwrap_err();
            let _ = writeln!(&say, "{failed:#}");
            exit(1);
        };
        drop((say, listen));
        // Safety: the status is not wanted.
        unsafe { libc::waitpid(maker, std::ptr::null_mut(), 0) };
        let mut room = Room {
            first: 0,
            tell,
            hear,
        };
        let pid = room.line()?;
        room.first = pid
            .parse()
            .map_err(|_| anyhow::anyhow!("The game's private room could not be made: {pid}"))?;
        let ready = room.line()?;
        ensure!(
            ready == "ready",
            "The game's private room could not be made: {ready}"
        );
        Ok(room)
    }

    fn line(&mut self) -> Result<String> {
        let mut line = Vec::new();
        let mut byte = [0];
        while self.hear.read(&mut byte)? == 1 && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        Ok(String::from_utf8_lossy(&line).into_owned())
    }

    /// When its first process started, as `/proc` has it: its number can be another one's
    /// after a while.
    pub fn started(&self) -> Result<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.first))?;
        // After the name, the twentieth.
        let word = stat
            .rsplit(") ")
            .next()
            .and_then(|it| it.split(' ').nth(19));
        word.and_then(|it| it.parse().ok()).context("no start time")
    }

    /// The room's files, seen from outside.
    pub fn path(&self, inside: impl AsRef<Path>) -> PathBuf {
        seen(self.first, inside)
    }

    /// Start the game's command there.
    pub fn start(&self, command: &[OsString]) -> Result<()> {
        let mut words = vec![b's'];
        for word in command {
            words.extend_from_slice(word.as_bytes());
            words.push(0);
        }
        self.say(&words)
    }

    /// A tree has been put there, whose root has this number in the room. It stands still.
    pub fn is_back(&self, root: i32) -> Result<()> {
        self.say(format!("b{root}").as_bytes())
    }

    /// That tree runs. Until this is said the room ends with this program: what stands
    /// still in it would wait for ever, and hold the save.
    pub fn goes_on(&self) -> Result<()> {
        self.say(b"g")
    }

    fn say(&self, what: &[u8]) -> Result<()> {
        let mut to = &self.tell;
        to.write_all(&(what.len() as u32).to_le_bytes())?;
        to.write_all(what)?;
        Ok(())
    }

    /// Wait for the game's command, and return its exit code. A signal to this
    /// process goes to the game.
    pub fn wait(mut self) -> Result<i32> {
        TELL.store(self.tell.as_raw_fd(), Ordering::Relaxed);
        for signal in STOPS {
            // Safety: `pass_on` makes only calls that a handler may make.
            unsafe { libc::signal(signal, pass_on as *const () as usize) };
        }
        let line = self.line()?;
        line.parse()
            .ok()
            .context("The game's private room has ended")
    }

    /// End everything in it.
    pub fn end(self) {
        // Safety: a child of this process that nobody has waited for.
        unsafe {
            libc::kill(self.first, libc::SIGKILL);
            libc::waitpid(self.first, std::ptr::null_mut(), 0);
        }
    }
}

/// `inside` of the room of process `first`, seen from outside.
pub fn seen(first: i32, inside: impl AsRef<Path>) -> PathBuf {
    let inside = inside.as_ref();
    let inside = inside.strip_prefix("/").unwrap_or(inside);
    Path::new("/proc")
        .join(first.to_string())
        .join("root")
        .join(inside)
}

static TELL: AtomicI32 = AtomicI32::new(-1);

extern "C" fn pass_on(signal: i32) {
    let said = [2, 0, 0, 0, b'k', signal as u8];
    // Safety: write may be called in a handler.
    unsafe { libc::write(TELL.load(Ordering::Relaxed), said.as_ptr().cast(), 6) };
}

fn exit(code: i32) -> ! {
    // Safety: nothing of the parent's is to be run in this copy of it.
    unsafe { libc::_exit(code) }
}

/// In a new process: make the room, and become its first. Returns only an error.
fn make(
    ahead: Ahead,
    paths: &[PathBuf],
    shown: impl FnOnce() -> Result<()>,
    say: &File,
    listen: File,
) -> Result<std::convert::Infallible> {
    // Safety: no pointers in any of these.
    let (user, group) = unsafe { (libc::getuid(), libc::getgid()) };
    done(unsafe { libc::unshare(libc::CLONE_NEWUSER) }).context(NO_ROOM[0])?;
    std::fs::write("/proc/self/setgroups", "deny")?;
    std::fs::write("/proc/self/uid_map", format!("{user} {user} 1"))?;
    std::fs::write("/proc/self/gid_map", format!("{group} {group} 1"))?;
    done(unsafe { libc::unshare(SPACES) }).context(NO_ROOM[1])?;
    std::fs::write("/proc/self/timens_offsets", ahead.text()).context("setting its clock")?;
    if let Some(first) = sys::fork()? {
        writeln!(&*say, "{first}")?;
        exit(0);
    }
    // Whoever suspends the game looks into the room, which the kernel allows for
    // a program that has not changed its rights.
    done(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 1) })?;
    done(unsafe { libc::setsid() })?;
    furnish(paths)?;
    shown()?;
    let words = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(own("out"))?;
    writeln!(&*say, "ready")?;
    serve(say, listen, words)
}

/// Mesa's software renderer makes the pictures with this that it shares with the desktop,
/// and those cannot be written down. Where it cannot open it, it uses shared memory.
const BUFFERS: &str = "/dev/udmabuf";

fn furnish(paths: &[PathBuf]) -> Result<()> {
    sys::mount("", "/", "", libc::MS_REC | libc::MS_PRIVATE, "")?;
    let mut over = vec![PathBuf::from(X11)];
    over.extend(paths.iter().filter_map(|path| below_tmp(path)));
    over.sort();
    over.dedup();
    let over: Vec<(PathBuf, OwnedFd)> = over
        .into_iter()
        .filter_map(|path| Some((path.clone(), sys::name_of(&path).ok()?)))
        .collect();
    let flags = libc::MS_NOSUID | libc::MS_NODEV;
    sys::mount("proc", "/proc", "proc", flags | libc::MS_NOEXEC, "")?;
    sys::mount("shm", "/dev/shm", "tmpfs", flags, "mode=1777")?;
    sys::mount("tmp", "/tmp", "tmpfs", flags, "mode=1777")?;
    if Path::new(BUFFERS).exists() {
        sys::bind(BUFFERS, BUFFERS)?;
        // What `/dev` has already must stay.
        let flags = flags | libc::MS_NOEXEC | libc::MS_BIND | libc::MS_REMOUNT;
        sys::mount("", BUFFERS, "", flags, "")?;
    }
    for (path, file) in over {
        let from = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        if from.is_dir() {
            std::fs::create_dir(&path)?;
        } else {
            File::create(&path)?;
        }
        sys::bind(from, path)?;
    }
    other_numbers();
    std::fs::create_dir(OWN)?;
    std::fs::set_permissions(OWN, PermissionsExt::from_mode(0o700))?;
    std::fs::create_dir(own(window::DIR))?;
    sys::fifo(&own("out"), 0o600)?;
    // The root of the tree must not need the file that this program came from: it
    // may be in an AppImage, which is not there after a restart.
    std::fs::copy("/proc/self/exe", own("program")).context("copying this program")?;
    crate::card::bring_notes()
}

/// Shared memory of the old kind has numbers, which begin at 0 in a room. A game
/// tells the X server such a number, and the server, outside, must find nothing
/// there: it would take the memory of another program for the game's. So the room
/// uses up a good many first.
fn other_numbers() {
    // The kernel gives out 64 in turn, and then the same with a higher part.
    let rounds = 300;
    for _ in 0..64 * rounds {
        // Safety: a new piece that nobody has seen is made and removed.
        unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, 1, 0o600);
            if id < 0 || libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut()) < 0 {
                return;
            }
        }
    }
}

/// The first folder below `/tmp` on the way to `path`, if it is there.
fn below_tmp(path: &Path) -> Option<PathBuf> {
    let mut parts = path.strip_prefix("/tmp").ok()?.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return None;
    };
    // Wine's server listens there. The room has its own.
    let is_wine = first.as_bytes().starts_with(b".wine-");
    (!is_wine).then(|| Path::new("/tmp").join(first))
}

/// The files below `/tmp` that a command and its surroundings name.
pub fn named(command: &[OsString]) -> Vec<PathBuf> {
    let mut named: Vec<PathBuf> = command.iter().map(PathBuf::from).collect();
    named.extend(std::env::current_dir().ok());
    for (_, value) in std::env::vars_os() {
        named.extend(std::env::split_paths(&value));
    }
    named.retain(|path| path.starts_with("/tmp"));
    named
}

/// Process 1: until nothing is left in the room.
fn serve(say: &File, listen: File, words: File) -> Result<std::convert::Infallible> {
    let set = sys::signals(&[libc::SIGCHLD, libc::SIGUSR1]);
    // Safety: the set is written; the descriptor is new and ours.
    let signals = unsafe {
        libc::sigprocmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        File::from_raw_fd(done(libc::signalfd(-1, &set, libc::SFD_CLOEXEC))? as i32)
    };
    let (mut say, mut listen) = (Some(say), Some(listen));
    let mut root = None;
    let mut runs = false;
    let mut out = std::io::stdout();
    let mut piece = vec![0; 64 << 10];
    loop {
        let entry = |fd: i32| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut poll = [
            entry(words.as_raw_fd()),
            entry(signals.as_raw_fd()),
            entry(listen.as_ref().map_or(-1, |it| it.as_raw_fd())),
        ];
        // Safety: three entries, which are ours.
        unsafe { libc::poll(poll.as_mut_ptr(), 3, -1) };
        if poll[0].revents != 0 {
            pass_words(&words, &mut out, &mut piece);
        }
        if poll[2].revents != 0 {
            match listen.as_mut().and_then(hear) {
                // Whoever made the room was ended before anything ran in it.
                None if !runs => exit(1),
                None => listen = None,
                Some(said) => match said.split_first() {
                    Some((b's', command)) => (root, runs) = (Some(start(command)?), true),
                    Some((b'g', _)) => runs = true,
                    Some((b'b', pid)) => root = std::str::from_utf8(pid)?.parse().ok(),
                    Some((b'k', signal)) => {
                        let signal = i32::from(*signal.first().unwrap_or(&0));
                        // Safety: a signal to the game's process group.
                        root.map(|root: i32| unsafe { libc::kill(-root, signal) });
                    }
                    _ => {}
                },
            }
        }
        if poll[1].revents != 0 {
            // One of them is 128 bytes. What they say is looked up.
            let _ = (&signals).read(&mut piece[..128]);
            if let Ok(code) = std::fs::read_to_string(own("ended")) {
                if let Some(mut to) = say.take() {
                    pass_words(&words, &mut out, &mut piece);
                    let _ = to.write_all(code.as_bytes());
                }
            }
            let mut status = 0;
            // Safety: only the status is written.
            let left = loop {
                match unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) } {
                    0 => break true,
                    -1 => break false,
                    _ => {}
                }
            };
            if !left && root.is_some() {
                pass_words(&words, &mut out, &mut piece);
                exit(0);
            }
        }
    }
}

fn pass_words(mut from: &File, to: &mut impl Write, piece: &mut [u8]) {
    while let Ok(size @ 1..) = from.read(piece) {
        let _ = to.write_all(&piece[..size]).and_then(|()| to.flush());
    }
}

fn hear(from: &mut File) -> Option<Vec<u8>> {
    let mut size = [0; 4];
    from.read_exact(&mut size).ok()?;
    let mut said = vec![0; u32::from_le_bytes(size) as usize];
    from.read_exact(&mut said).ok()?;
    Some(said)
}

/// Start the root of the game's tree, and the game under it.
fn start(command: &[u8]) -> Result<i32> {
    if let Some(root) = sys::fork()? {
        return Ok(root);
    }
    let failed = || -> Result<()> {
        let program = CString::new(own("program").as_os_str().as_bytes())?;
        let mut words = vec![program.clone(), CString::new("tree")?];
        for word in command.split(|byte| *byte == 0) {
            words.push(CString::new(word)?);
        }
        words.pop();
        let mut pointers: Vec<_> = words.iter().map(|word| word.as_ptr()).collect();
        pointers.push(std::ptr::null());
        // Safety: a list of strings that ends with a null. This user is not root,
        // so the rights in the room end with it.
        unsafe {
            done(libc::setsid())?;
            libc::sigprocmask(
                libc::SIG_UNBLOCK,
                &sys::signals(&[libc::SIGCHLD, libc::SIGUSR1]),
                std::ptr::null_mut(),
            );
            libc::execv(program.as_ptr(), pointers.as_ptr());
        }
        Err(std::io::Error::last_os_error().into())
    }();
    eprintln!("-- the game was not started: {:#}", failed.unwrap_err());
    exit(127)
}

/// The root of the game's tree, in the room: run `command`, collect what it leaves
/// behind, and end when nothing is left. This process is saved and comes back with
/// the game, so it keeps nothing open but where the game's words go.
pub fn tree(command: &[OsString]) -> Result<()> {
    let (program, words) = command.split_first().context("no command")?;
    let out = File::options().write(true).open(own("out"))?;
    let nothing = File::open("/dev/null")?;
    // Safety: plain calls on descriptors. Nothing of this process uses the others.
    unsafe {
        done(libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1))?;
        done(libc::dup2(nothing.as_raw_fd(), 0))?;
        done(libc::dup2(out.as_raw_fd(), 1))?;
        done(libc::dup2(out.as_raw_fd(), 2))?;
        std::mem::forget((out, nothing));
        done(libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32))?;
        for signal in STOPS {
            libc::signal(signal, libc::SIG_IGN);
        }
    }
    let mut game = Command::new(program);
    game.args(words)
        .envs(window::begin()?)
        .envs(crate::card::with_notes())
        .envs(crate::card::without_lavapipe());
    // Safety: signal may be called there. They are for the game.
    unsafe {
        game.pre_exec(|| {
            for signal in STOPS {
                libc::signal(signal, libc::SIG_DFL);
            }
            Ok(())
        })
    };
    let game = match game.spawn() {
        Ok(game) => game.id() as i32,
        Err(error) => {
            eprintln!("-- {}: {error}", program.display());
            ended(127);
            return Ok(());
        }
    };
    loop {
        let mut status = 0;
        // Safety: only the status is written.
        match unsafe { libc::waitpid(-1, &mut status, 0) } {
            pid if pid == game => ended(sys::exit_code(status)),
            -1 if std::io::Error::last_os_error().raw_os_error() == Some(libc::ECHILD) => {
                return Ok(())
            }
            _ => {}
        }
    }
}

fn ended(code: i32) {
    let _ = std::fs::write(own("ended.new"), format!("{code}\n"))
        .and_then(|()| std::fs::rename(own("ended.new"), own("ended")));
    // Safety: a signal to the room's first process, which looks for that file.
    unsafe { libc::kill(1, libc::SIGUSR1) };
}

/// Run `command` in the room of process `first`, and return its exit code. With
/// `rights` it may do there what root may.
pub fn enter(first: i32, rights: bool, command: &[OsString]) -> Result<i32> {
    let (program, words) = command.split_first().context("no command")?;
    let here = std::env::current_dir().ok();
    // Safety: no pointers. The first is a new descriptor of ours.
    unsafe {
        let room = done(libc::syscall(libc::SYS_pidfd_open, first, 0))
            .context("The game's private room is not there")?;
        done(libc::setns(room as i32, libc::CLONE_NEWUSER | SPACES))
            .context("entering the game's private room")?;
    }
    let mut command = Command::new(program);
    command.args(words);
    if let Some(here) = here.filter(|here| here.is_dir()) {
        command.current_dir(here);
    }
    if rights {
        // Safety: the calls are allowed between fork and exec.
        unsafe { command.pre_exec(keep_rights) };
    }
    let status = command
        .status()
        .with_context(|| format!("starting {}", program.display()))?;
    use std::os::unix::process::ExitStatusExt;
    Ok(sys::exit_code(status.into_raw()))
}

/// Have the next program keep all rights that this one has.
fn keep_rights() -> std::io::Result<()> {
    #[repr(C)]
    struct Head {
        version: u32,
        pid: i32,
    }
    let head = Head {
        version: 0x2008_0522,
        pid: 0,
    };
    // Effective, permitted and inheritable, for 64 of them.
    let mut sets = [[0u32; 3]; 2];
    // Safety: the layout is the kernel's for this version.
    unsafe {
        done(libc::syscall(libc::SYS_capget, &head, sets.as_mut_ptr()))?;
        for set in &mut sets {
            set[2] = set[1];
        }
        done(libc::syscall(libc::SYS_capset, &head, sets.as_ptr()))?;
        for right in 0..64u32 {
            if sets[right as usize / 32][1] & (1 << (right % 32)) != 0 {
                let raise = libc::PR_CAP_AMBIENT_RAISE;
                done(libc::prctl(
                    libc::PR_CAP_AMBIENT,
                    raise,
                    right as libc::c_ulong,
                    0,
                    0,
                ))?;
            }
        }
    }
    Ok(())
}

/// In a room: let everything go on that stands still.
pub fn go_on() {
    // Safety: no pointers. All there but the first process and this one.
    unsafe { libc::kill(-1, libc::SIGCONT) };
}

/// Whether this system lets a program make such a room, with all in it that a
/// game needs. Makes one.
pub fn check() -> Result<()> {
    let room = Room::make(Ahead::default(), &[], || Ok(()))?;
    room.start(&["true".into()])?;
    match room.wait()? {
        0 => Ok(()),
        code => bail!("a program in it ended with {code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_can_be_behind_the_computers() {
        let ahead = Ahead {
            monotonic: -1,
            boot: 2_500_000_000,
        };
        assert_eq!(
            ahead.text(),
            "monotonic -1 999999999\nboottime 2 500000000\n"
        );
    }

    #[test]
    fn only_what_the_command_names_below_tmp_comes_along() {
        let below = |path: &str| below_tmp(Path::new(path));
        assert_eq!(
            below("/tmp/.mount_Fer/usr/bin/x"),
            Some("/tmp/.mount_Fer".into())
        );
        assert_eq!(below("/tmp"), None);
        assert_eq!(below("/tmp/.wine-1000/server-1"), None);
        assert_eq!(below("/home/tmp/x"), None);
    }
}
