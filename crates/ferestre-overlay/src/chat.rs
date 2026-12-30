//! The chat: a program of its own, with a window of its own that it puts where
//! the bar's Chat widget leaves room.
//!
//! The two talk in JSON objects, one per line, version 1. This end starts it,
//! says where its window goes, and never learns what is on it. If it crashes,
//! the widget says so and can start it again; the bar goes on.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ferestre_core::bar::chat::program;
use futures_channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
const MAX_LINE: u64 = 64 * 1024;
/// How long it may take to end a call and close by itself.
const QUIT_WITHIN: Duration = Duration::from_secs(3);
/// And then to end a window that hangs, with everything that it started.
const KILL_WITHIN: Duration = Duration::from_secs(3);
/// What was said to it last has to be written before a new start of this
/// program.
const WRITTEN_WITHIN: Duration = Duration::from_secs(1);
/// A chat that goes on over a new start of this program, see [`Handed`].
const HANDED_VAR: &str = "FERESTRE_OVERLAY_CHAT";

/// The output the game is on. Its place tells it too: not every toolkit knows
/// the names.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Output {
    pub name: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum ToChat {
    Hello {
        version: u32,
        player: Option<String>,
        display: &'static str,
        output: Option<Output>,
    },
    /// Logical pixels on that output.
    Place {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        output: Option<Output>,
    },
    Show,
    Hide,
    /// The keyboard goes to the chat's window, or back to the bar.
    Focus {
        on: bool,
    },
    Nav {
        key: &'static str,
    },
    Pointer {
        dx: f64,
        dy: f64,
    },
    Click,
    Text {
        text: String,
    },
    Mute {
        on: bool,
    },
    #[serde(rename = "hangup")]
    HangUp,
    /// The screen is being locked, or is free again. The chat keeps a call
    /// muted in between.
    Lock {
        on: bool,
    },
    GameGone,
    /// The call shows over a game again.
    GameBack,
    /// Says once more whether there is a call.
    Repeat,
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallState {
    #[default]
    None,
    Ringing,
    Active,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum FromChat {
    Ready,
    Unavailable {
        #[serde(default)]
        reason: String,
    },
    Focused,
    /// Another program took the keyboard from its window.
    Blurred,
    CloseRequest,
    Call {
        #[serde(default)]
        site: Option<String>,
        state: CallState,
        #[serde(default)]
        muted: bool,
    },
    WantKeyboard {
        on: bool,
    },
    Error {
        #[serde(default)]
        code: String,
    },
    /// Not a line: the program ended.
    #[serde(skip)]
    Ended,
}

/// What the bar knows of a chat in a call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Known {
    pub display: String,
    pub player: Option<String>,
    pub ready: bool,
    pub game_gone: bool,
    pub locked: bool,
    pub site: String,
    pub muted: bool,
}

/// What this program tells itself about such a chat when it starts again: its
/// process, which stays this one's child, and both pipes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Handed {
    pid: i32,
    to: RawFd,
    from: RawFd,
    pub known: Known,
}

impl Handed {
    pub fn give(chat: Option<&Self>, to: &mut Command) {
        match chat.and_then(|chat| serde_json::to_string(chat).ok()) {
            Some(chat) => to.env(HANDED_VAR, chat),
            None => to.env_remove(HANDED_VAR),
        };
    }

    /// What the program before this one left, if it did. To be called before
    /// there are other threads or processes.
    pub fn take() -> Option<Self> {
        let text = std::env::var(HANDED_VAR).ok()?;
        std::env::remove_var(HANDED_VAR);
        let handed: Self = serde_json::from_str(&text).ok()?;
        // Nobody else is to get them.
        let kept = |fd| set_inherited(fd, false).is_ok();
        (kept(handed.to) && kept(handed.from)).then_some(handed)
    }
}

fn set_inherited(fd: RawFd, on: bool) -> std::io::Result<()> {
    let flags = if on { 0 } else { libc::FD_CLOEXEC };
    // Safety: it changes a flag, and fails on what is no file.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// By its number, which stays its own until it was waited for.
#[derive(Clone, Copy)]
struct Process(libc::pid_t);

impl Process {
    /// Also of one that is no child of this process.
    fn has_ended(self) -> bool {
        // Safety: it waits for a child, and writes nothing.
        self.0 <= 0 || unsafe { libc::waitpid(self.0, std::ptr::null_mut(), libc::WNOHANG) } != 0
    }

    /// Not to be asked again after a yes.
    fn ends_within(self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if self.has_ended() {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn signal(self, signal: libc::c_int) {
        // Safety: it is a child that was not waited for.
        unsafe { libc::kill(self.0, signal) };
    }
}

pub struct Chat {
    process: Process,
    lines: Option<mpsc::Sender<ToChat>>,
    /// Gives the pipe back at its end.
    writer: Option<JoinHandle<File>>,
    /// Its output once more, to hand it over.
    output: OwnedFd,
}

impl Chat {
    /// Starts it for this Player.
    pub fn start(
        player: Option<String>,
        display: &'static str,
        output: Option<Output>,
    ) -> std::io::Result<(Self, UnboundedReceiver<FromChat>)> {
        let mut command = Command::new(program());
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        // It must not outlive the bar, however that ends: it may have the
        // microphone. Safety: prctl is one system call, allowed after a fork.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let (Some(input), Some(output_lines)) = (child.stdin.take(), child.stdout.take()) else {
            unreachable!("both were asked for");
        };
        let process = Process(child.id() as libc::pid_t);
        let (input, output_lines) = (OwnedFd::from(input), OwnedFd::from(output_lines));
        let (chat, receiver) = Self::connect(process, input.into(), output_lines)?;
        chat.send(ToChat::Hello {
            version: VERSION,
            player,
            display,
            output,
        });
        Ok((chat, receiver))
    }

    fn connect(
        process: Process,
        input: File,
        output: OwnedFd,
    ) -> std::io::Result<(Self, UnboundedReceiver<FromChat>)> {
        let to_read = File::from(output.try_clone()?);
        // Writing can block, if the chat hangs.
        let (lines, queue) = mpsc::channel::<ToChat>();
        let writer = std::thread::spawn(move || write_lines(input, &queue));
        let (events, receiver) = unbounded();
        std::thread::spawn(move || {
            read_lines(to_read, &events);
            let _ = events.unbounded_send(FromChat::Ended);
        });
        let chat = Chat {
            process,
            lines: Some(lines),
            writer: Some(writer),
            output,
        };
        Ok((chat, receiver))
    }

    /// Leaves it running for the program that takes this one's place. Nothing
    /// if it hangs, and then it is ended.
    pub fn hand_over(mut self, known: Known) -> Option<Handed> {
        self.lines = None;
        let deadline = Instant::now() + WRITTEN_WITHIN;
        let writer = self.writer.take()?;
        while !writer.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let input = writer.is_finished().then(|| writer.join().ok()).flatten();
        let input = input.filter(|input| {
            let left = |fd| set_inherited(fd, true).is_ok();
            left(input.as_raw_fd()) && left(self.output.as_raw_fd())
        });
        let Some(input) = input else {
            self.quit(true);
            return None;
        };
        Some(Handed {
            pid: self.process.0,
            to: input.into_raw_fd(),
            from: self.output.into_raw_fd(),
            known,
        })
    }

    /// The chat of the program that was here before, if it still runs.
    pub fn take_over(handed: &Handed) -> Option<(Self, UnboundedReceiver<FromChat>)> {
        // Safety: that program left these two to this one, and
        // [`Handed::take`] saw that they are open.
        let file = |fd| unsafe { OwnedFd::from_raw_fd(fd) };
        let (input, output) = (file(handed.to), file(handed.from));
        let process = Process(handed.pid);
        if process.has_ended() {
            return None;
        }
        Self::connect(process, input.into(), output).ok()
    }

    pub fn send(&self, line: ToChat) {
        if let Some(lines) = &self.lines {
            let _ = lines.send(line);
        }
    }

    /// Ends it, and waits for that only if `now`.
    pub fn quit(mut self, now: bool) {
        self.send(ToChat::Quit);
        // Its standard input closes once that is written.
        (self.lines, self.writer) = (None, None);
        let process = self.process;
        let end = move || {
            let steps = [(QUIT_WITHIN, libc::SIGTERM), (KILL_WITHIN, libc::SIGKILL)];
            for (limit, signal) in steps {
                if process.ends_within(limit) {
                    return;
                }
                process.signal(signal);
            }
            process.ends_within(KILL_WITHIN);
        };
        if now {
            end();
        } else {
            std::thread::spawn(end);
        }
    }
}

fn write_lines<W: Write>(mut input: W, queue: &mpsc::Receiver<ToChat>) -> W {
    for line in queue {
        let Ok(mut line) = serde_json::to_vec(&line) else {
            continue;
        };
        line.push(b'\n');
        if input.write_all(&line).and_then(|()| input.flush()).is_err() {
            break;
        }
    }
    input
}

/// Lines this version does not know are left out: a newer chat may say more.
fn read_lines(output: impl Read, events: &UnboundedSender<FromChat>) {
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut output).take(MAX_LINE).read_until(b'\n', &mut line) {
            Ok(1..) if line.ends_with(b"\n") => {
                if let Ok(event) = serde_json::from_slice(&line) {
                    if events.unbounded_send(event).is_err() {
                        return;
                    }
                }
            }
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_the_agreed_lines() {
        let line = |line: ToChat| serde_json::to_string(&line).unwrap();
        assert_eq!(
            line(ToChat::Hello {
                version: 1,
                player: None,
                display: "x11",
                output: Some(Output {
                    name: "DP-1".into(),
                    x: 0,
                    y: 5
                })
            }),
            r#"{"cmd":"hello","version":1,"player":null,"display":"x11","output":{"name":"DP-1","x":0,"y":5}}"#
        );
        assert_eq!(line(ToChat::HangUp), r#"{"cmd":"hangup"}"#);
        assert_eq!(
            line(ToChat::Lock { on: false }),
            r#"{"cmd":"lock","on":false}"#
        );
        assert_eq!(line(ToChat::GameGone), r#"{"cmd":"game-gone"}"#);
        assert_eq!(line(ToChat::GameBack), r#"{"cmd":"game-back"}"#);
        assert_eq!(line(ToChat::Repeat), r#"{"cmd":"repeat"}"#);
        assert_eq!(
            line(ToChat::Nav { key: "up" }),
            r#"{"cmd":"nav","key":"up"}"#
        );
    }

    #[test]
    fn reads_events_and_passes_over_what_it_does_not_know() {
        let (send, mut events) = unbounded();
        let text = concat!(
            "{\"event\":\"ready\"}\n",
            "{\"event\":\"weather\",\"sunny\":true}\n",
            "not json\n",
            "{\"event\":\"call\",\"site\":\"discord\",\"state\":\"active\",\"muted\":true}\n",
            "{\"event\":\"want-keyboard\",\"on\":true}\n",
            "{\"event\":\"blurred\"}\n",
            "{\"event\":\"focused\"}",
        );
        read_lines(text.as_bytes(), &send);
        drop(send);
        let mut next = || events.try_recv().ok();
        assert_eq!(next(), Some(FromChat::Ready));
        assert_eq!(
            next(),
            Some(FromChat::Call {
                site: Some("discord".into()),
                state: CallState::Active,
                muted: true
            })
        );
        assert_eq!(next(), Some(FromChat::WantKeyboard { on: true }));
        assert_eq!(next(), Some(FromChat::Blurred));
        assert_eq!(next(), None, "half a line is not a line");
    }

    /// Stands in for the chat: says each line it gets back as an event.
    // `Process` waits for it, by its number.
    #[allow(clippy::zombie_processes)]
    fn echo() -> (Chat, UnboundedReceiver<FromChat>) {
        let mut child = Command::new("sh")
            .args([
                "-c",
                "while read -r line; do echo '{\"event\":\"ready\"}'; done",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (input, output) = (OwnedFd::from(input), OwnedFd::from(output));
        let process = Process(child.id() as libc::pid_t);
        Chat::connect(process, input.into(), output).unwrap()
    }

    fn next(events: &mut UnboundedReceiver<FromChat>) -> Option<FromChat> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(event) = events.try_recv() {
                return Some(event);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn a_chat_goes_on_after_it_was_handed_over() {
        let (chat, mut events) = echo();
        chat.send(ToChat::Show);
        assert_eq!(next(&mut events), Some(FromChat::Ready));
        let known = Known {
            site: "discord".into(),
            ..Known::default()
        };
        let handed = chat.hand_over(known).unwrap();
        let text = serde_json::to_string(&handed).unwrap();
        assert_eq!(serde_json::from_str::<Handed>(&text).unwrap(), handed);
        assert_eq!(handed.known.site, "discord");
        for fd in [handed.to, handed.from] {
            // Safety: it reads a flag.
            assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, 0, "left open");
            set_inherited(fd, false).unwrap();
        }
        let (chat, mut events) = Chat::take_over(&handed).unwrap();
        // The first one's reader is still there to take a line, as it is not
        // after the program was replaced.
        let deadline = Instant::now() + Duration::from_secs(10);
        let heard = std::iter::repeat_with(|| {
            chat.send(ToChat::Repeat);
            std::thread::sleep(Duration::from_millis(20));
            events.try_recv().ok()
        })
        .take_while(|_| Instant::now() < deadline)
        .find_map(|event| event);
        assert_eq!(heard, Some(FromChat::Ready));
        let process = chat.process;
        chat.quit(true);
        assert!(process.has_ended());
        while let Some(event) = next(&mut events) {
            if event == FromChat::Ended {
                return;
            }
        }
        panic!("its end was not told");
    }
}
