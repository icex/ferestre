//! Running a child process with a time limit.
//!
//! The window and the in-game bar ask the Xbox client things in the background:
//! who is signed in, what the account owns, whether an update is waiting. The
//! client builds its HTTP client with no timeout and may wait on a keyring
//! prompt, so a stalled request -- a half-open connection after a suspend, a
//! captive portal, an unlock prompt nobody answers -- used to keep a task
//! waiting until the window was restarted, and every task that shares the
//! window's busy flag with it refused to start. Each of those children now gets
//! a deadline, after which it is killed and the call reports that it timed out.

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// How long a background question to the client may take. Generous, because a
/// slow answer is still an answer, and short enough that a stuck one ends.
pub const CLIENT_QUESTION: Duration = Duration::from_secs(60);
/// A whole-library listing pages through collections and can take longer.
pub const CLIENT_LISTING: Duration = Duration::from_secs(120);

/// How long to wait for a pipe to reach end of file once the child has exited.
/// Something it started can keep the pipe open for good; what was read by then
/// is what the caller gets.
const DRAIN: Duration = Duration::from_secs(2);
/// The most that is kept of either output. The longest answers, listings of a
/// whole library, are a few MB.
const MOST_OUTPUT: usize = 64 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(50);

fn timed_out(limit: Duration) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("no answer within {} seconds", limit.as_secs()),
    )
}

/// Spawn in a process group of its own, so a timeout ends whatever the child
/// started as well as the child.
fn spawn(command: &mut Command) -> std::io::Result<Child> {
    command.stdin(Stdio::null()).process_group(0).spawn()
}

/// Kill `child`, which was not waited for yet, and its whole group.
fn end(child: &mut Child) {
    // Safety: a signal to the process group that `spawn` created.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
}

/// Wait for `child` until `deadline`, killing its whole group when it passes.
fn wait_until(
    child: &mut Child,
    deadline: Instant,
    limit: Duration,
) -> std::io::Result<ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            end(child);
            return Err(timed_out(limit));
        }
        std::thread::sleep(POLL);
    }
}

/// One end of the child's output, and what it has delivered so far.
struct Pipe {
    /// Closed at its end, and with this value: nothing is left reading it when
    /// a program that the child started keeps the other end.
    open: Option<File>,
    bytes: Vec<u8>,
}

impl Pipe {
    fn new(end: Option<impl Into<OwnedFd>>) -> Self {
        Pipe {
            open: end.map(|end| File::from(end.into())),
            bytes: Vec::new(),
        }
    }

    /// Take what is there. Only after `poll` named this pipe, so it does not
    /// wait.
    fn read(&mut self) {
        let Some(pipe) = &mut self.open else { return };
        let mut chunk = [0u8; 64 * 1024];
        match pipe.read(&mut chunk) {
            Ok(n) if n > 0 => self.bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            _ => self.open = None,
        }
    }
}

/// Read from the pipes that have something, for at most `wait`.
fn read_ready(pipes: &mut [Pipe; 2], wait: Duration) {
    // `poll` leaves out a negative descriptor.
    let mut ends = pipes.each_ref().map(|pipe| libc::pollfd {
        fd: pipe.open.as_ref().map_or(-1, |pipe| pipe.as_raw_fd()),
        events: libc::POLLIN,
        revents: 0,
    });
    // Safety: `ends` is an array of that many entries.
    let ready = unsafe { libc::poll(ends.as_mut_ptr(), 2, wait.as_millis() as libc::c_int) };
    if ready > 0 {
        for (pipe, end) in pipes.iter_mut().zip(ends) {
            if end.revents != 0 {
                pipe.read();
            }
        }
    }
}

/// Like [`Command::output`], with a deadline. Standard input is closed. A child
/// that writes more than [`MOST_OUTPUT`] is ended, and that is an error.
pub fn output(command: &mut Command, limit: Duration) -> std::io::Result<Output> {
    output_up_to(command, limit, MOST_OUTPUT)
}

fn output_up_to(command: &mut Command, limit: Duration, most: usize) -> std::io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(command)?;
    let mut pipes = [
        Pipe::new(child.stdout.take()),
        Pipe::new(child.stderr.take()),
    ];
    let mut until = Instant::now() + limit;
    let mut status = None;
    loop {
        if status.is_none() {
            status = child.try_wait()?;
            if status.is_some() {
                until = Instant::now() + DRAIN;
            }
        }
        let left = until.saturating_duration_since(Instant::now());
        if let Some(status) = status {
            if left.is_zero() || pipes.iter().all(|pipe| pipe.open.is_none()) {
                let [stdout, stderr] = pipes.map(|pipe| pipe.bytes);
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
        } else if left.is_zero() {
            end(&mut child);
            return Err(timed_out(limit));
        }
        read_ready(&mut pipes, POLL.min(left));
        if pipes.iter().any(|pipe| pipe.bytes.len() > most) {
            if status.is_none() {
                end(&mut child);
            }
            return Err(std::io::Error::other(format!(
                "an answer of more than {most} bytes"
            )));
        }
    }
}

/// Like [`Command::status`], with a deadline. Standard input is closed; the
/// caller decides where output goes.
pub fn status(command: &mut Command, limit: Duration) -> std::io::Result<ExitStatus> {
    let mut child = spawn(command)?;
    wait_until(&mut child, Instant::now() + limit, limit)
}

/// Start `command` the way [`status`] does, for a caller that has something
/// to do between starting it and waiting for it.
pub fn start(command: &mut Command) -> std::io::Result<Child> {
    spawn(command)
}

/// Wait for a child from [`start`], with a deadline.
pub fn wait(child: &mut Child, limit: Duration) -> std::io::Result<ExitStatus> {
    wait_until(child, Instant::now() + limit, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn an_answer_in_time_is_returned_whole() {
        let output = output(
            &mut sh("echo out; echo err >&2; exit 3"),
            Duration::from_secs(10),
        )
        .expect("runs");
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn a_child_that_never_answers_is_killed_at_the_deadline() {
        let started = Instant::now();
        let error = output(&mut sh("sleep 30"), Duration::from_millis(300)).expect_err("times out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );

        let error = status(&mut sh("sleep 30"), Duration::from_millis(300)).expect_err("times out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_grandchild_holding_the_pipe_does_not_hold_the_caller() {
        let started = Instant::now();
        let output =
            output(&mut sh("sleep 30 & echo done"), Duration::from_secs(10)).expect("runs");
        assert_eq!(output.stdout, b"done\n");
        assert!(output.status.success());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    /// The pipes among these descriptors of a process.
    fn pipes(ends: impl Iterator<Item = std::path::PathBuf>) -> Vec<std::path::PathBuf> {
        ends.filter_map(|end| std::fs::read_link(end).ok())
            .filter(|end| end.to_string_lossy().starts_with("pipe:"))
            .collect()
    }

    #[test]
    fn nothing_is_left_of_a_pipe_that_a_program_keeps_open() {
        // In a session of its own, as a program that goes to the background.
        let answer = output(
            &mut sh("setsid sleep 30 & echo $!"),
            Duration::from_secs(10),
        )
        .expect("runs");
        let kept = String::from_utf8(answer.stdout).unwrap();
        let kept = kept.trim();
        // Only its output: it can have inherited a pipe of another test.
        let theirs = pipes(
            [1, 2]
                .map(|n| format!("/proc/{kept}/fd/{n}").into())
                .into_iter(),
        );
        let own = std::fs::read_dir("/proc/self/fd").unwrap();
        let ours = pipes(own.filter_map(|end| Some(end.ok()?.path())));
        // Safety: the sleep this test started.
        unsafe { libc::kill(kept.parse().unwrap(), libc::SIGKILL) };
        assert!(!theirs.is_empty(), "the stand-in keeps no pipe");
        for pipe in theirs {
            assert!(!ours.contains(&pipe), "{pipe:?} is still read");
        }
    }

    #[test]
    fn a_long_answer_is_whole_and_an_endless_one_is_an_error() {
        let most = 1024 * 1024;
        let long = format!("head -c {most} /dev/zero; head -c {most} /dev/zero >&2");
        let answer = output_up_to(&mut sh(&long), Duration::from_secs(30), most).expect("runs");
        assert_eq!((answer.stdout.len(), answer.stderr.len()), (most, most));

        let started = Instant::now();
        let error = output_up_to(&mut sh("cat /dev/zero"), Duration::from_secs(30), most)
            .expect_err("too long");
        assert_eq!(error.kind(), ErrorKind::Other);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_timeout_ends_what_the_child_started_too() {
        let marker = std::env::temp_dir().join(format!("ferestre-deadline-{}", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let script = format!("(sleep 1; touch {}) & sleep 30", marker.display());
        let _ = status(&mut sh(&script), Duration::from_millis(200));
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild outlived the timeout");
    }
}
