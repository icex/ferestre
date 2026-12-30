//! Ferestre's chat window, for the in-game bar.
//!
//! The bar starts `ferestre-chat` with no arguments and talks to it in JSON
//! lines (see `protocol`). This program checks that the libraries are there,
//! starts `ferestre-chat-view` beside it, which has the window, and stays to
//! clean up if that crashes.
//!
//! `ferestre-chat --forget-player ID` deletes what the chat keeps for a
//! Player, and with `none` in place of the ID what it keeps for games without
//! one. It exits with 0 when nothing is left, and with 3 if that Player's
//! chat is open.

use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use ferestre_chat::protocol::{send, CallState, Event};
use ferestre_chat::sandbox;
use ferestre_chat::storage::{self, Forgotten};

/// What the window links to. Looking for them in a process of its own keeps
/// this one small.
const LIBRARIES: [(&std::ffi::CStr, &str); 2] = [
    (c"libgtk-3.so.0", "GTK 3"),
    (c"libwebkit2gtk-4.1.so.0", "WebKitGTK 4.1"),
];

/// How long the window may take to end after it was asked to.
const END_WITHIN: Duration = Duration::from_millis(1500);

fn missing() -> Vec<&'static str> {
    LIBRARIES
        .iter()
        .filter(|(file, _)| unsafe { libc::dlopen(file.as_ptr(), libc::RTLD_LAZY) }.is_null())
        .map(|(_, name)| *name)
        .collect()
}

fn check_libraries() -> Result<()> {
    let found = Command::new(std::env::current_exe()?)
        .arg("--check-libraries")
        .stdin(Stdio::null())
        .output()?;
    let missing = String::from_utf8_lossy(&found.stdout).trim().to_owned();
    if !missing.is_empty() {
        bail!("{missing} is not installed, and Discord needs it");
    }
    if !found.status.success() {
        bail!("the libraries Discord needs do not load");
    }
    Ok(())
}

fn pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) })
}

/// The signals that this program waits for.
fn awaited() -> libc::sigset_t {
    unsafe {
        let mut signals = std::mem::zeroed();
        libc::sigemptyset(&mut signals);
        libc::sigaddset(&mut signals, libc::SIGTERM);
        libc::sigaddset(&mut signals, libc::SIGCHLD);
        signals
    }
}

/// Takes note of the ended processes that became this one's: the sandbox of a
/// page leaves some whenever the page's process ends. They would stay in the
/// process table until the chat ends.
fn reap_others(view: u32) {
    loop {
        // Safety: `about` is only read after the call filled it in, and stays
        // zero if nothing has ended.
        let mut about: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let look = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let failed = unsafe { libc::waitid(libc::P_ALL, 0, &mut about, look) } != 0;
        let process = unsafe { about.si_pid() };
        // The window's own end is for the caller.
        if failed || process == 0 || process as u32 == view {
            return;
        }
        // Safety: this one has ended, so the call does not wait.
        unsafe { libc::waitpid(process, std::ptr::null_mut(), libc::WNOHANG) };
    }
}

/// Waits for the window's end. Whoever ends this program ends the window too,
/// also one that hangs and can't be asked.
fn wait_for(view: &mut Child, signals: &libc::sigset_t) -> std::io::Result<ExitStatus> {
    let mut deadline: Option<Instant> = None;
    loop {
        reap_others(view.id());
        if let Some(status) = view.try_wait()? {
            return Ok(status);
        }
        let left = deadline.map(|at| at.saturating_duration_since(Instant::now()));
        if left.is_some_and(|left| left.is_zero()) {
            view.kill()?;
            return view.wait();
        }
        let left = left.unwrap_or(Duration::from_secs(3600));
        let limit = libc::timespec {
            tv_sec: left.as_secs() as libc::time_t,
            tv_nsec: left.subsec_nanos().into(),
        };
        // The end of a child is looked for above.
        if unsafe { libc::sigtimedwait(signals, std::ptr::null_mut(), &limit) } == libc::SIGTERM {
            unsafe { libc::kill(view.id() as libc::pid_t, libc::SIGTERM) };
            deadline.get_or_insert(Instant::now() + END_WITHIN);
        }
    }
}

/// Runs the window to its end. Returns this program's exit code.
fn run() -> Result<i32> {
    check_libraries()?;
    // The page's processes become this one's when the window crashes.
    unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) };
    let view = std::env::current_exe()?.with_file_name("ferestre-chat-view");
    let (notices, theirs) = pipe()?;
    let fd = theirs.as_raw_fd();
    let mut command = Command::new(&view);
    command.env(ferestre_chat::NOTICE_FD_VAR, fd.to_string());
    let signals = awaited();
    unsafe {
        libc::sigprocmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut());
        command.pre_exec(move || {
            libc::sigprocmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut());
            // Its end of the pipe, and no window without this program.
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1
                || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("{} does not start", view.display()))?;
    drop(theirs);
    let status = wait_for(&mut child, &signals)?;
    if let Some(directory) = ferestre_chat::gate::directory(child.id()) {
        let _ = std::fs::remove_dir_all(directory);
    }
    if status.success() {
        return Ok(0);
    }
    if status.code() == Some(ferestre_chat::EXPLAINED) {
        return Ok(1);
    }
    // A crash, a panic, or it hung, or the display went away. The call has to
    // end, and its notification to go.
    ferestre_chat::capture::kill_children();
    let said = last_words(notices);
    if said.lines().last() == Some(sandbox::TRYING) {
        bail!(sandbox::missing());
    }
    if let Some(id) = notice_in(&said) {
        let _ = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.Notifications",
            ])
            .args(["--object-path", "/org/freedesktop/Notifications"])
            .args([
                "--method",
                "org.freedesktop.Notifications.CloseNotification",
            ])
            .arg(id.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    send(&Event::Call {
        site: None,
        state: CallState::None,
        muted: false,
    });
    send(&Event::Error {
        code: "crashed",
        detail: Some(status.to_string()),
    });
    Ok(1)
}

/// What the window wrote before it ended.
fn last_words(pipe: OwnedFd) -> String {
    // WebKit's processes may still have the other end for a moment.
    unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    let mut said = Vec::new();
    let _ = std::fs::File::from(pipe).read_to_end(&mut said);
    String::from_utf8_lossy(&said).into_owned()
}

/// The number of the notification that is up: the last line written, where 0
/// means that there is none.
fn notice_in(said: &str) -> Option<u32> {
    let id = said.lines().last()?.parse().ok()?;
    (id != 0).then_some(id)
}

fn forget(player: &str) -> i32 {
    let player = (player != "none").then_some(player);
    match storage::root().and_then(|root| storage::forget(&root, player)) {
        Ok(Forgotten::Deleted | Forgotten::NothingThere) => 0,
        Ok(Forgotten::InUse) => {
            eprintln!("Discord is still open for this Player");
            3
        }
        Err(error) => {
            eprintln!("{error:#}");
            1
        }
    }
}

fn main() {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();
    let code = match arguments[..] {
        [] => run().unwrap_or_else(|error| {
            send(&Event::Unavailable {
                reason: ferestre_chat::protocol::sentence(&error),
            });
            1
        }),
        ["--check-libraries"] => {
            println!("{}", missing().join(" and "));
            0
        }
        ["--forget-player", player] => forget(player),
        _ => {
            eprintln!("usage: ferestre-chat [--forget-player ID|none]");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn processes_left_behind_do_not_stay_as_zombies() {
        // Safety: this test program has no other children.
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) };
        let mut view = Command::new("sh")
            .args([
                "-c",
                "for _ in 1 2 3; do (sleep 0.1 & echo $!); done; exec sleep 5",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut left = [0; 256];
        let mut said = view.stdout.take().unwrap();
        let mut text = String::new();
        while text.lines().count() < 3 || !text.ends_with('\n') {
            let length = said.read(&mut left).unwrap();
            text.push_str(std::str::from_utf8(&left[..length]).unwrap());
        }
        std::thread::sleep(Duration::from_millis(600));
        let there = || {
            text.lines()
                .filter(|id| std::path::Path::new(&format!("/proc/{id}")).exists())
                .count()
        };
        assert_eq!(there(), 3, "the stand-in left no zombies");
        reap_others(view.id());
        assert_eq!(there(), 0);
        // The window itself, also once it has ended, is left to its owner.
        view.kill().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        reap_others(view.id());
        assert!(view.try_wait().unwrap().is_some());
    }

    #[test]
    fn the_last_notice_counts() {
        assert_eq!(notice_in("4\n7\n"), Some(7));
        assert_eq!(notice_in("4\n0\n"), None);
        assert_eq!(notice_in(""), None);
    }
}
