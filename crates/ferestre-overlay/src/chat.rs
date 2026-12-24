//! The chat: a program of its own, with a window of its own that it puts where
//! the bar's Chat widget leaves room.
//!
//! The two talk in JSON objects, one per line, version 1. This end starts it,
//! says where its window goes, and never learns what is on it. If it crashes,
//! the widget says so and can start it again; the bar goes on.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures_channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;
/// Names another program, for a test or a package.
const PROGRAM_VAR: &str = "FERESTRE_CHAT";
const MAX_LINE: u64 = 64 * 1024;
/// How long it may take to end a call and close by itself.
const QUIT_WITHIN: Duration = Duration::from_secs(3);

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

pub struct Chat {
    child: Child,
    lines: Option<mpsc::Sender<ToChat>>,
}

fn program() -> PathBuf {
    if let Some(path) = std::env::var_os(PROGRAM_VAR) {
        return path.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("ferestre-chat")))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| "ferestre-chat".into())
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
        // Writing can block, if the chat hangs.
        let (lines, queue) = mpsc::channel::<ToChat>();
        std::thread::spawn(move || write_lines(input, &queue));
        let (events, receiver) = unbounded();
        std::thread::spawn(move || {
            read_lines(output_lines, &events);
            let _ = events.unbounded_send(FromChat::Ended);
        });
        let chat = Chat {
            child,
            lines: Some(lines),
        };
        chat.send(ToChat::Hello {
            version: VERSION,
            player,
            display,
            output,
        });
        Ok((chat, receiver))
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
        self.lines = None;
        let mut end = move || {
            let deadline = Instant::now() + QUIT_WITHIN;
            while matches!(self.child.try_wait(), Ok(None)) {
                if Instant::now() > deadline {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        if now {
            end();
        } else {
            std::thread::spawn(end);
        }
    }
}

fn write_lines(mut input: impl Write, queue: &mpsc::Receiver<ToChat>) {
    for line in queue {
        let Ok(mut line) = serde_json::to_vec(&line) else {
            continue;
        };
        line.push(b'\n');
        if input.write_all(&line).and_then(|()| input.flush()).is_err() {
            return;
        }
    }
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
}
