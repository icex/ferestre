//! Asking a title to close, the way closing its window would.
//!
//! Wine's own `taskkill`, without `/F`, posts WM_CLOSE to a title's windows.
//! The window's Stop does this first (`ferestre-gui`'s `stop`), and a launch
//! does it for the in-game bar (`bar`). Nothing here ends a title: what to do
//! about one that stays open is the caller's decision.
//!
//! A Store title's main program is loaded from memory, and Wine has no name
//! for it: `taskkill /IM` does not find it, and only its helpers would hear.
//! Wine's own programs all have a name, so what has none is the title, and is
//! asked by its Windows process ID ([`Asking`]).

use crate::running::{in_the_way, own_uid, processes_in, WineProcess, CHANNEL_FD};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long a game that was asked to close gets to save and go, before it is ended.
pub const CLOSES_WITHIN: Duration = Duration::from_secs(15);
/// How long `taskkill` itself may take.
pub const ASK_LIMIT: Duration = Duration::from_secs(10);
/// How long the image view may take to answer a close request: its own
/// `taskkill` has [`ASK_LIMIT`], and finding what to ask takes a moment more.
const VIEW_ANSWER: Duration = Duration::from_secs(15);

/// `there` is a process of the title.
fn as_the_title(wine: &Path, env: &[(OsString, OsString)], there: Option<u32>) -> Command {
    let mut command = crate::rooms::command(wine, there);
    command
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Their image names, each once.
fn names(found: &[WineProcess]) -> Vec<&str> {
    let mut names: Vec<&str> = Vec::new();
    for process in found {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&process.image)) {
            names.push(&process.image);
        }
    }
    names
}

/// A title being asked to close: `taskkill` by name, and if that does not find
/// every name, `tasklist` and a `taskkill` for what has none. What still runs
/// of it is ended when this is dropped.
pub struct Asking {
    /// A `wine` to run something beside the title with, while it runs. Once it
    /// is gone that would start Wine again.
    wine: Box<dyn Fn() -> Option<Command> + Send>,
    child: Child,
    step: Step,
    by_number: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    ByName,
    Listing,
    ById,
}

impl Asking {
    /// Run `taskkill` for `images` with what `wine` makes. `None` if it does
    /// not start. `wine` gives nothing once the title is gone.
    ///
    /// `by_number` allows the step after the names. It asks everything in the
    /// prefix that has none, so not where another title may be in there.
    pub fn begin(
        images: &[&str],
        by_number: bool,
        wine: impl Fn() -> Option<Command> + Send + 'static,
    ) -> Option<Asking> {
        let words = images.iter().flat_map(|image| ["/IM", *image]);
        let words: Vec<_> = std::iter::once("taskkill").chain(words).collect();
        let child = begin(wine()?.args(words)).ok()?;
        Some(Asking {
            wine: Box::new(wine),
            child,
            step: Step::ByName,
            by_number,
        })
    }

    /// Go on with it. Returns whether it is done.
    pub fn is_done(&mut self) -> bool {
        let next = match (self.child.try_wait(), self.step) {
            (Ok(None), _) => return false,
            // It exits non-zero too when an image has no window to close, which
            // is common and says nothing about the ones that did.
            (Ok(Some(status)), Step::ByName) if self.by_number && !status.success() => {
                let Some(mut list) = (self.wine)() else {
                    return true;
                };
                list.args(["tasklist", "/FO", "CSV", "/NH"]);
                (begin(list.stdout(Stdio::piped())), Step::Listing)
            }
            (Ok(Some(_)), Step::Listing) => {
                // It has all been written, and fits in a pipe. Another program
                // may hold that open, so its end is not waited for.
                let mut text = vec![0; 1 << 16];
                let out = self.child.stdout.as_mut().and_then(|out| {
                    // Safety: a descriptor that is open here.
                    unsafe { libc::fcntl(out.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
                    out.read(&mut text).ok()
                });
                let read = out.unwrap_or(0);
                let ids = nameless(&String::from_utf8_lossy(&text[..read]));
                if ids.is_empty() {
                    return true;
                }
                let words = ids.iter().flat_map(|id| ["/PID", id]);
                let Some(mut kill) = (self.wine)() else {
                    return true;
                };
                (begin(kill.arg("taskkill").args(words)), Step::ById)
            }
            _ => return true,
        };
        let (Ok(child), step) = next else {
            return true;
        };
        (self.child, self.step) = (child, step);
        false
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // Safety: a signal to the process group `begin` created, whose
            // leader has not been reaped.
            unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn begin(command: &mut Command) -> std::io::Result<Child> {
    command.stdin(Stdio::null()).process_group(0).spawn()
}

/// The Windows process IDs of what has no name in `tasklist /FO CSV /NH`.
fn nameless(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|line| line.strip_prefix("\"\",\"")?.split('"').next())
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

/// The window's end of a launch's stop channel: a socket pair, the other end
/// of which the launch inherits, named by [`CHANNEL_FD`].
///
/// Only the real-path image view reads it. Once it has started its title it
/// says `ready`; a close request is `close <wine>`, and it answers `asked`
/// when it ran `taskkill` for the title, inside its namespaces, or `none`
/// when there was nothing to ask. Every other launch leaves it unread, and
/// the window then asks nothing through it.
pub struct Channel {
    ours: UnixStream,
    ready: AtomicBool,
}

impl Channel {
    /// Make a channel for the launch `command` starts. The launch's end goes
    /// with the command, and closes when the command is dropped.
    pub fn attach(command: &mut Command) -> std::io::Result<Channel> {
        // Both ends close on exec; the launch's is opened up in the child
        // alone, so nothing else this window starts holds it.
        let (channel, theirs) = Channel::pair()?;
        command.env(CHANNEL_FD, theirs.as_raw_fd().to_string());
        // Safety: fcntl is async-signal-safe, and changes only the child's
        // copy of a descriptor the closure owns.
        unsafe {
            command.pre_exec(move || {
                let fd = theirs.as_raw_fd();
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(channel)
    }

    /// A channel, and the other end of it.
    pub fn pair() -> std::io::Result<(Channel, UnixStream)> {
        let (ours, theirs) = UnixStream::pair()?;
        Ok((Channel::over(ours), theirs))
    }

    /// A channel over a connection an image view made (see `bar`).
    pub fn over(ours: UnixStream) -> Channel {
        Channel {
            ours,
            ready: AtomicBool::new(false),
        }
    }

    /// Whether an image view at the other end has said it is listening. Does
    /// not wait for it.
    pub fn view_listening(&self) -> bool {
        if self.ready.load(Ordering::Relaxed) {
            return true;
        }
        let mut pending = Vec::new();
        if self.ours.set_nonblocking(true).is_ok() {
            let mut chunk = [0u8; 64];
            while let Ok(n @ 1..) = (&self.ours).read(&mut chunk) {
                pending.extend_from_slice(&chunk[..n]);
            }
            let _ = self.ours.set_nonblocking(false);
        }
        let ready = pending.split(|b| *b == b'\n').any(|line| line == b"ready");
        if ready {
            self.ready.store(true, Ordering::Relaxed);
        }
        ready
    }

    /// Ask the image view to close its title with `wine`, and wait up to
    /// `limit` for its answer. `None` when no view is listening, or it did
    /// not answer; otherwise whether it asked anything.
    pub fn ask(&self, wine: &Path, limit: Duration) -> Option<bool> {
        let wine = wine.as_os_str().as_bytes();
        if wine.contains(&b'\n') || !self.view_listening() {
            return None;
        }
        let mut request = b"close ".to_vec();
        request.extend_from_slice(wine);
        request.push(b'\n');
        (&self.ours).write_all(&request).ok()?;
        let answer = self.line(Instant::now() + limit)?;
        Some(answer == b"asked")
    }

    /// The next line from the view, without its newline, if it comes by
    /// `deadline`.
    fn line(&self, deadline: Instant) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        let mut byte = [0u8];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            self.ours.set_read_timeout(Some(left)).ok()?;
            match (&self.ours).read(&mut byte) {
                Ok(0) => return None,
                Ok(_) if byte[0] == b'\n' => return Some(line),
                Ok(_) => line.push(byte[0]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }
}

/// The `wine` beside a runtime's `wineserver`.
pub fn wine_beside(server: &Path) -> Option<PathBuf> {
    ["wine", "wine64"]
        .iter()
        .map(|name| server.with_file_name(name))
        .find(|path| path.is_file())
}

/// Ask the title running in `prefix` to close: a `taskkill` from here for its
/// processes in the caller's own namespaces, and a request through the
/// launch's `channel` to the image view, if one is listening, for those in
/// its namespaces. Blocking; returns whether anything was asked.
///
/// A suspended title goes on first: it could not hear.
pub fn ask_to_close(server: &Path, prefix: &Path, channel: Option<&Channel>) -> bool {
    crate::suspend::wake(prefix);
    if crate::suspend::close_native(prefix) {
        return true;
    }
    let Some(wine) = wine_beside(server) else {
        return false;
    };
    let found = processes_in(Path::new("/proc"), own_uid(), prefix);
    ask(&wine, &found, true, channel)
}

/// Ask every one of `found`, and whatever the view behind `channel` runs, to
/// close, with `wine`. `alone` says that no other title is in the prefix.
/// Blocking; returns whether anything was asked.
pub fn ask(wine: &Path, found: &[WineProcess], alone: bool, channel: Option<&Channel>) -> bool {
    let mut asked = false;
    if let Some(first) = found.first() {
        let (wine, env) = (wine.to_path_buf(), first.env.clone());
        let images = names(found);
        let title = |process: &&WineProcess| !in_the_way(std::slice::from_ref(*process)).is_empty();
        let title: Vec<u32> = found.iter().filter(title).map(|p| p.pid).collect();
        let first = std::cell::Cell::new(true);
        let wine = move || {
            let there = |pid: &u32| crate::suspend::is_process_there(*pid);
            let one = title.iter().copied().find(there);
            (first.replace(false) || one.is_some()).then(|| as_the_title(&wine, &env, one))
        };
        asked |= finishes(&images, alone, wine, ASK_LIMIT);
    }
    if let Some(channel) = channel {
        asked |= channel.ask(wine, VIEW_ANSWER) == Some(true);
    }
    asked
}

/// Ask `images` to close and wait for it, for `limit` at most. False when
/// `taskkill` did not start, or was not done with the names by then.
fn finishes(
    images: &[&str],
    by_number: bool,
    wine: impl Fn() -> Option<Command> + Send + 'static,
    limit: Duration,
) -> bool {
    let Some(mut asking) = Asking::begin(images, by_number, wine) else {
        return false;
    };
    let deadline = Instant::now() + limit;
    while !asking.is_done() {
        if Instant::now() >= deadline {
            return asking.step != Step::ByName;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `taskkill` runs with the environment of the first process, its
    /// prefix included, and names every image once.
    #[test]
    fn a_title_is_asked_in_its_own_environment_and_each_name_once() {
        let process = |image: &str| WineProcess {
            pid: 1,
            image: image.into(),
            env: vec![
                ("WINEPREFIX".into(), "/games/x/pfx/".into()),
                ("WINEFSYNC".into(), "1".into()),
            ],
        };
        let found = ["Game.exe", "game.EXE", "Helper.exe"].map(process);
        assert_eq!(names(&found), ["Game.exe", "Helper.exe"]);
        let command = as_the_title(Path::new("/opt/proton/files/bin/wine"), &found[0].env, None);
        let env: Vec<_> = command.get_envs().collect();
        assert_eq!(env.len(), 2, "{env:?}");
        assert!(env.contains(&("WINEPREFIX".as_ref(), Some("/games/x/pfx/".as_ref()))));
        assert!(env.contains(&("WINEFSYNC".as_ref(), Some("1".as_ref()))));
    }

    /// A `wine` that writes down what it runs, for each `finishes`.
    fn fake(dir: &Path, body: &str) -> impl Fn() -> Option<Command> + Send + 'static {
        let script = format!("echo \"$*\" >> {}/calls; {body}", dir.display());
        move || {
            let mut command = Command::new("sh");
            command.args(["-c", &script, "wine"]);
            Some(command)
        }
    }

    #[test]
    fn a_title_that_wine_has_no_name_for_is_asked_by_its_number() {
        let tmp = tempfile::tempdir().unwrap();
        let calls = || std::fs::read_to_string(tmp.path().join("calls")).unwrap();
        let list = r#"case "$1$2" in taskkill/IM) exit 128;; tasklist*)
            printf '"steam.exe","32","Console","1","9 K"\r\n"","244","Console","1","873,612 K"\r\n'
            printf '"","260","Console","1","1 K"\r\n';; esac"#;
        let limit = Duration::from_secs(10);
        assert!(finishes(
            &["Game.exe", "Helper.exe"],
            true,
            fake(tmp.path(), list),
            limit
        ));
        assert_eq!(
            calls(),
            "taskkill /IM Game.exe /IM Helper.exe\ntasklist /FO CSV /NH\n\
             taskkill /PID 244 /PID 260\n"
        );
        // Nothing more is asked of one that was found, or where all have names.
        std::fs::remove_file(tmp.path().join("calls")).unwrap();
        assert!(finishes(
            &["Game.exe"],
            true,
            fake(tmp.path(), "exit 0"),
            limit
        ));
        assert!(finishes(
            &["Game.exe"],
            true,
            fake(tmp.path(), "exit 1"),
            limit
        ));
        assert_eq!(
            calls(),
            "taskkill /IM Game.exe\ntaskkill /IM Game.exe\ntasklist /FO CSV /NH\n"
        );
        // Nor beside another title, which has no name either.
        std::fs::remove_file(tmp.path().join("calls")).unwrap();
        let wine = fake(tmp.path(), list);
        assert!(finishes(&["Game.exe"], false, wine, limit));
        assert_eq!(calls(), "taskkill /IM Game.exe\n");
    }

    /// `wine` starts a new session in the prefix of a title that is gone.
    #[test]
    fn nothing_more_is_run_once_the_title_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> {}/calls\nexit 128\n",
            tmp.path().display()
        );
        let wine = tmp.path().join("wine");
        std::fs::write(&wine, script).unwrap();
        std::fs::set_permissions(&wine, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let process = |pid, image: &str| WineProcess {
            pid,
            image: image.into(),
            env: vec![("PATH".into(), std::env::var_os("PATH").unwrap())],
        };
        let calls = || std::fs::read_to_string(tmp.path().join("calls")).unwrap();
        // Not waited for: one that nobody has taken note of yet is gone as well.
        let mut game = Command::new("true").spawn().unwrap();
        while crate::suspend::is_process_there(game.id()) {
            std::thread::sleep(Duration::from_millis(5));
        }
        // Proton's helper takes a moment longer, and is not the title.
        let helper = process(std::process::id(), "xalia.exe");
        assert!(ask(
            &wine,
            &[process(game.id(), "Game.exe"), helper],
            true,
            None
        ));
        assert_eq!(calls(), "taskkill /IM Game.exe /IM xalia.exe\n");
        game.wait().unwrap();
        std::fs::remove_file(tmp.path().join("calls")).unwrap();
        assert!(ask(
            &wine,
            &[process(std::process::id(), "Game.exe")],
            true,
            None
        ));
        assert_eq!(calls(), "taskkill /IM Game.exe\ntasklist /FO CSV /NH\n");
    }

    #[test]
    fn a_tasklist_that_hangs_does_not_take_back_what_was_asked() {
        let tmp = tempfile::tempdir().unwrap();
        let wine = fake(tmp.path(), "case $1 in taskkill) exit 128;; esac; sleep 30");
        let started = Instant::now();
        assert!(finishes(
            &["Game.exe"],
            true,
            wine,
            Duration::from_millis(800)
        ));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_taskkill_that_hangs_is_ended_and_counts_as_nothing_asked() {
        let tmp = tempfile::tempdir().unwrap();
        let limit = Duration::from_secs(10);
        assert!(finishes(
            &["Game.exe"],
            true,
            fake(tmp.path(), "exit 3"),
            limit
        ));
        let started = Instant::now();
        let stuck = fake(tmp.path(), "sleep 30");
        assert!(!finishes(
            &["Game.exe"],
            true,
            stuck,
            Duration::from_millis(200)
        ));
        assert!(started.elapsed() < Duration::from_secs(10));
        let missing = || Some(Command::new("/nonexistent/wine"));
        assert!(!finishes(&["Game.exe"], true, missing, limit));
    }
}
