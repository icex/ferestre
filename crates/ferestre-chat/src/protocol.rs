//! What the bar and the chat say to each other: one JSON object per line, on
//! the chat's standard input and output. Version 1.
//!
//! Unknown fields are ignored, and an unknown command is answered with an
//! `error`, so either side can be newer.

use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Command {
    /// The first command. `player` is the client's profile ID, or null for a
    /// game without a Player.
    Hello {
        version: u32,
        player: Option<String>,
        display: Display,
        #[serde(default)]
        output: Option<Output>,
    },
    /// Logical pixels from the output's corner. The output can change with it.
    Place {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        #[serde(default)]
        output: Option<Output>,
    },
    Show,
    Hide,
    /// Take the keyboard, or with `"on": false` leave it to the bar.
    Focus {
        #[serde(default = "yes")]
        on: bool,
    },
    Nav {
        key: Key,
    },
    Pointer {
        dx: f64,
        dy: f64,
    },
    Click,
    /// `\n` is the Enter key and `\u{8}` Backspace.
    Text {
        text: String,
    },
    Mute {
        on: bool,
    },
    Hangup,
    /// The screen is being locked, or with `"on": false` is free again.
    Lock {
        #[serde(default = "yes")]
        on: bool,
    },
    GameGone,
    /// There is one again, and its window is in front.
    GameBack,
    /// Say once more whether there is a call: the bar has started again.
    Repeat,
    Quit,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Display {
    Layer,
    X11,
}

/// An output by its connector's name, or by its place. GTK 3 does not know
/// the names on Wayland, so the place is the better one.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Output {
    Name(String),
    Place {
        #[serde(default)]
        name: Option<String>,
        x: i32,
        y: i32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
pub enum Event {
    /// `voice` is false where this system's WebKit cannot make calls, with
    /// the reason.
    Ready {
        version: u32,
        voice: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        voice_reason: Option<String>,
    },
    Unavailable {
        reason: String,
    },
    Focused,
    /// Something other than the bar took the keyboard. The chat does not take
    /// it back.
    Blurred,
    CloseRequest,
    Call {
        /// Null once no site has the microphone.
        site: Option<&'static str>,
        state: CallState,
        muted: bool,
    },
    WantKeyboard {
        on: bool,
    },
    Error {
        code: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

/// Version 1 also has `ringing`. Nothing sends it: WebKit does not tell, and
/// the page has no way to say so.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CallState {
    None,
    Ringing,
    Active,
}

pub fn parse(line: &str) -> Result<Command, String> {
    serde_json::from_str(line).map_err(|error| error.to_string())
}

/// Where events go once `take_over` has run.
static OUTPUT: OnceLock<File> = OnceLock::new();

/// Moves the bar's two pipes to descriptors no child process inherits. What
/// WebKit or a library then prints goes to standard error, and not into the
/// middle of an event. Returns the bar's end to read from. Call it once,
/// before anything has read standard input.
pub fn take_over() -> std::io::Result<File> {
    let checked = |result: i32| match result {
        -1 => Err(std::io::Error::last_os_error()),
        fd => Ok(fd),
    };
    let nothing = File::open("/dev/null")?;
    unsafe {
        let input = File::from_raw_fd(checked(libc::fcntl(0, libc::F_DUPFD_CLOEXEC, 3))?);
        let output = File::from_raw_fd(checked(libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3))?);
        checked(libc::dup2(nothing.as_raw_fd(), 0))?;
        checked(libc::dup2(2, 1))?;
        let _ = OUTPUT.set(output);
        Ok(input)
    }
}

pub fn send(event: &Event) {
    use std::io::Write;
    let mut line = serde_json::to_string(event).expect("an event is plain data");
    line.push('\n');
    // One write, so lines never mix.
    let _ = match OUTPUT.get() {
        Some(mut output) => output.write_all(line.as_bytes()),
        None => {
            let mut out = std::io::stdout().lock();
            out.write_all(line.as_bytes()).and_then(|()| out.flush())
        }
    };
}

/// A reason as a sentence: the bar shows it as it is.
pub fn sentence(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let mut letters = text.chars();
    let first = letters.next().map(|c| c.to_uppercase().to_string());
    let stop = if text.ends_with(['.', '?', '!']) {
        ""
    } else {
        "."
    };
    format!("{}{}{stop}", first.unwrap_or_default(), letters.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_command_of_version_1() {
        let hello = parse(
            r#"{"cmd":"hello","version":1,"player":"0123","display":"layer","output":"DP-1","new":1}"#,
        );
        assert_eq!(
            hello,
            Ok(Command::Hello {
                version: 1,
                player: Some("0123".into()),
                display: Display::Layer,
                output: Some(Output::Name("DP-1".into())),
            })
        );
        assert_eq!(
            parse(r#"{"cmd":"place","x":1,"y":2,"width":3,"height":4,"output":{"x":0,"y":5}}"#),
            Ok(Command::Place {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
                output: Some(Output::Place {
                    name: None,
                    x: 0,
                    y: 5
                }),
            })
        );
        for (line, command) in [
            (r#"{"cmd":"show"}"#, Command::Show),
            (r#"{"cmd":"hide"}"#, Command::Hide),
            (r#"{"cmd":"focus"}"#, Command::Focus { on: true }),
            (
                r#"{"cmd":"focus","on":false}"#,
                Command::Focus { on: false },
            ),
            (r#"{"cmd":"nav","key":"lb"}"#, Command::Nav { key: Key::Lb }),
            (
                r#"{"cmd":"pointer","dx":1.5,"dy":-2}"#,
                Command::Pointer { dx: 1.5, dy: -2.0 },
            ),
            (r#"{"cmd":"click"}"#, Command::Click),
            (
                r#"{"cmd":"text","text":"é\n"}"#,
                Command::Text {
                    text: "é\n".into()
                },
            ),
            (r#"{"cmd":"mute","on":true}"#, Command::Mute { on: true }),
            (r#"{"cmd":"hangup"}"#, Command::Hangup),
            (r#"{"cmd":"lock"}"#, Command::Lock { on: true }),
            (r#"{"cmd":"lock","on":false}"#, Command::Lock { on: false }),
            (r#"{"cmd":"game-gone"}"#, Command::GameGone),
            (r#"{"cmd":"game-back"}"#, Command::GameBack),
            (r#"{"cmd":"quit"}"#, Command::Quit),
        ] {
            assert_eq!(parse(line), Ok(command), "{line}");
        }
        assert!(parse(r#"{"cmd":"eval","text":"x"}"#).is_err());
        assert!(parse(r#"{"cmd":"mute"}"#).is_err());
        assert!(parse("mute").is_err());
    }

    #[test]
    fn writes_events_as_the_bar_expects_them() {
        let line = |event| serde_json::to_string(&event).unwrap();
        assert_eq!(
            line(Event::Call {
                site: Some("discord"),
                state: CallState::Active,
                muted: true
            }),
            r#"{"event":"call","site":"discord","state":"active","muted":true}"#
        );
        assert_eq!(line(Event::Blurred), r#"{"event":"blurred"}"#);
        assert_eq!(line(Event::CloseRequest), r#"{"event":"close-request"}"#);
        assert_eq!(
            line(Event::WantKeyboard { on: true }),
            r#"{"event":"want-keyboard","on":true}"#
        );
        assert_eq!(
            line(Event::Ready {
                version: 1,
                voice: true,
                voice_reason: None
            }),
            r#"{"event":"ready","version":1,"voice":true}"#
        );
    }

    #[test]
    fn a_reason_is_a_sentence() {
        let error = anyhow::anyhow!("no such file").context("the library is missing");
        assert_eq!(sentence(&error), "The library is missing: no such file.");
        assert_eq!(sentence(&anyhow::anyhow!("It ended.")), "It ended.");
    }
}
