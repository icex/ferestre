//! Asking a title to close, the way closing its window would.
//!
//! Wine's own `taskkill`, without `/F`, posts WM_CLOSE to a title's windows.
//! The window's Stop does this first (`ferestre-gui`'s `stop`), and a launch
//! does it for the in-game bar (`bar`). Nothing here ends a title: what to do
//! about one that stays open is the caller's decision.

use crate::running::{own_uid, processes_in, WineProcess, CHANNEL_FD};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long `taskkill` itself may take.
pub const ASK_LIMIT: Duration = Duration::from_secs(10);
/// How long the image view may take to answer a close request: its own
/// `taskkill` has [`ASK_LIMIT`], and finding what to ask takes a moment more.
const VIEW_ANSWER: Duration = Duration::from_secs(15);

/// The `taskkill` that asks every one of `found` to close, run as the first of
/// them would be. `None` when there is nothing to ask.
pub fn close_command(wine: &Path, found: &[WineProcess]) -> Option<Command> {
    let first = found.first()?;
    let mut command = Command::new(wine);
    command.arg("taskkill");
    let mut named: Vec<String> = Vec::new();
    for process in found {
        if !named.iter().any(|n| n.eq_ignore_ascii_case(&process.image)) {
            named.push(process.image.clone());
        }
    }
    for image in &named {
        command.arg("/IM").arg(image);
    }
    command
        .env_clear()
        .envs(first.env.iter().map(|(k, v)| (k, v)))
        .current_dir("/")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(command)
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
    let Some(wine) = wine_beside(server) else {
        return false;
    };
    let found = processes_in(Path::new("/proc"), own_uid(), prefix);
    ask(&wine, &found, channel)
}

/// Ask every one of `found`, and whatever the view behind `channel` runs, to
/// close, with `wine`. Blocking; returns whether anything was asked.
pub fn ask(wine: &Path, found: &[WineProcess], channel: Option<&Channel>) -> bool {
    let mut asked = false;
    if let Some(mut command) = close_command(wine, found) {
        // taskkill exits non-zero when one of the images has no window to
        // close, which is common and says nothing about the ones that did.
        asked |= finishes(&mut command, ASK_LIMIT);
    }
    if let Some(channel) = channel {
        asked |= channel.ask(wine, VIEW_ANSWER) == Some(true);
    }
    asked
}

/// Run `command` in a process group of its own and wait for it. False when it
/// did not start, or was still running after `limit` and was killed.
fn finishes(command: &mut Command, limit: Duration) -> bool {
    let Ok(mut child) = command.stdin(Stdio::null()).process_group(0).spawn() else {
        return false;
    };
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => break,
        }
    }
    // Safety: a signal to the process group this call created, whose leader
    // has not been reaped.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taskkill_that_hangs_is_ended_and_counts_as_nothing_asked() {
        let mut quick = Command::new("sh");
        quick.args(["-c", "exit 3"]);
        assert!(finishes(&mut quick, Duration::from_secs(10)));
        let started = Instant::now();
        let mut stuck = Command::new("sleep");
        stuck.arg("30");
        assert!(!finishes(&mut stuck, Duration::from_millis(200)));
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(!finishes(
            &mut Command::new("/nonexistent/wine"),
            Duration::from_secs(1)
        ));
    }
}
