//! The client's process for the open chat, `social chat-session`. It keeps its
//! sign-in and its connections, which the commands for one call have to make each
//! time. None of that comes here: this only passes lines.
//!
//! It ends when its stdin closes, after the messages that it has. Dropping the
//! [`Session`] does that, and so does the end of Ferestre, whatever it is.

use super::super::{end_child, wait_until, MAX_OUTPUT};
use super::outbox::new_key;
use super::PersonId;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What `account-profiles --json` lists for it.
pub(super) const CAPABILITY: &str = "chat-session-v1";
/// The commands that it does as well, with the same input and answer.
pub(super) const COMMANDS: [&str; 3] = [READ, "mark-read", "send-message"];
/// The one of them that changes nothing.
pub(super) const READ: &str = "conversation";

/// What became of one request.
pub(super) enum Heard {
    Answer(Vec<u8>),
    /// It was not begun.
    NotBegun,
    /// The process went without a word about it.
    Lost,
    /// It took too long.
    Late,
}

#[derive(Default)]
struct Requests {
    /// Whether it changes something, and who waits.
    open: BTreeMap<u64, (bool, mpsc::Sender<Heard>)>,
    /// The process is gone.
    is_over: bool,
    has_answered: bool,
}

struct Process {
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    requests: Mutex<Requests>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct Session {
    pub(super) person: PersonId,
    process: Arc<Process>,
    /// How long it may take to end.
    limit: Duration,
}

/// A request on its way.
pub(super) struct Asked {
    /// No other request has it, of any process.
    pub(super) number: u64,
    process: Arc<Process>,
    answer: mpsc::Receiver<Heard>,
}

impl Session {
    /// `command` is the whole one. It gets ready for this person right away.
    pub(super) fn start(
        mut command: Command,
        person: PersonId,
        limit: Duration,
    ) -> std::io::Result<Session> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let process = Arc::new(Process {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            requests: Mutex::default(),
        });
        let _ = process.write(&json!({"xuid": person.0}));
        if let Some(stdout) = stdout {
            let process = Arc::clone(&process);
            std::thread::spawn(move || process.listen(stdout));
        }
        Ok(Session {
            person,
            process,
            limit,
        })
    }

    pub(super) fn is_over(&self) -> bool {
        lock(&self.process.requests).is_over
    }

    pub(super) fn has_answered(&self) -> bool {
        lock(&self.process.requests).has_answered
    }

    /// Something that is not to be cut off.
    pub(super) fn is_writing(&self) -> bool {
        let requests = lock(&self.process.requests);
        requests.open.values().any(|(writes, _)| *writes)
    }

    /// `None`: it did not get this.
    pub(super) fn ask(&self, command: &str, input: &Value) -> Option<Asked> {
        let (sender, answer) = mpsc::channel();
        let number = new_key();
        {
            let mut requests = lock(&self.process.requests);
            if requests.is_over {
                return None;
            }
            requests.open.insert(number, (command != READ, sender));
        }
        let mut line = input.clone();
        line["request"] = number.into();
        line["do"] = command.into();
        if self.process.write(&line).is_err() {
            lock(&self.process.requests).open.remove(&number);
            return None;
        }
        Some(Asked {
            number,
            process: Arc::clone(&self.process),
            answer,
        })
    }

    /// The Player signs out: only what Xbox may have already is finished.
    pub(super) fn cancel(&self) {
        // Whoever holds it sees it off already.
        let Ok(mut child) = self.process.child.try_lock() else {
            return;
        };
        if matches!(child.try_wait(), Ok(None)) {
            // Safety: it was not waited for yet, so the number is still its own.
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        lock(&self.process.stdin).take();
        // What it is writing may still arrive. Then it goes by itself.
        let (process, end) = (Arc::clone(&self.process), Instant::now() + self.limit);
        std::thread::spawn(move || {
            while !lock(&process.requests).is_over {
                if Instant::now() >= end {
                    return process.kill();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }
}

impl Asked {
    pub(super) fn wait(self, limit: Duration) -> Heard {
        match self.answer.recv_timeout(limit) {
            Ok(heard) => heard,
            Err(mpsc::RecvTimeoutError::Disconnected) => Heard::Lost,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // The client has a shorter limit of its own, so it hangs.
                self.process.kill();
                Heard::Late
            }
        }
    }
}

impl Process {
    /// One line, in one piece. Short enough for the pipe.
    fn write(&self, line: &Value) -> std::io::Result<()> {
        let mut stdin = lock(&self.stdin);
        let stdin = stdin.as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?;
        stdin.write_all(format!("{line}\n").as_bytes())
    }

    fn kill(&self) {
        let _ = lock(&self.child).kill();
    }

    fn listen(&self, stdout: ChildStdout) {
        let mut stdout = BufReader::new(stdout);
        let mut has_refused = false;
        loop {
            let mut line = Vec::new();
            let read = (&mut stdout).take(MAX_OUTPUT).read_until(b'\n', &mut line);
            if read.is_err() || !line.ends_with(b"\n") {
                break;
            }
            let answer: Value = serde_json::from_slice(&line).unwrap_or_default();
            let Some(number) = answer["request"].as_u64() else {
                has_refused |= answer["status"] == "error";
                continue;
            };
            let mut requests = lock(&self.requests);
            requests.has_answered = true;
            if let Some((_, waits)) = requests.open.remove(&number) {
                let _ = waits.send(Heard::Answer(line));
            }
        }
        {
            let mut requests = lock(&self.requests);
            requests.is_over = true;
            for (_, waits) in std::mem::take(&mut requests.open).into_values() {
                let heard = if has_refused {
                    Heard::NotBegun
                } else {
                    Heard::Lost
                };
                let _ = waits.send(heard);
            }
        }
        lock(&self.stdin).take();
        let mut child = lock(&self.child);
        if wait_until(&mut child, Instant::now() + Duration::from_secs(5)).is_none() {
            end_child(&mut child);
        }
    }
}
