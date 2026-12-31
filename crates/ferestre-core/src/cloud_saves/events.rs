//! What a launch says about the saves, to the window and to people.
//!
//! The window reads the launch's stderr. A line for it is made anew from the
//! few fields below, so that no name of a save, account or folder and nothing
//! that the client says can get into a log.

use serde_json::{json, Value};

use super::state::is_hash;

/// It starts with "::" so that no failure of the launch is read from it.
pub const RELAY_PREFIX: &str = ":: saves ";

/// `run` exits with this after it asked something. Not to be relied on: a game
/// can end with any status, so what counts is the line with the question.
pub const EXIT_ASKED: u8 = 6;

/// A side in a question. None if it has no save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Side {
    /// Seconds since 1970, if the time can be right.
    pub time: Option<u64>,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Which of two saves?
    Choose,
    /// Whose are the saves that were here before?
    Owner,
    /// Another device has the game open.
    Elsewhere,
    /// Nothing is here, and the cloud could not be read.
    NoLocal,
    /// The save here is damaged, and the cloud has one.
    Damaged,
}

impl Question {
    const ALL: [Self; 5] = [
        Self::Choose,
        Self::Owner,
        Self::Elsewhere,
        Self::NoLocal,
        Self::Damaged,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Choose => "choose",
            Self::Owner => "owner",
            Self::Elsewhere => "elsewhere",
            Self::NoLocal => "no-local",
            Self::Damaged => "damaged",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub question: Question,
    /// Of both sides as they were: an answer counts for them only.
    pub token: String,
    pub here: Option<Side>,
    pub there: Option<Side>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `is_after`: the game has ended. It is not always the second time that this
    /// is said: a game that came back after a restart has none before.
    Checking {
        is_after: bool,
    },
    Downloading {
        done: u64,
        total: u64,
    },
    Uploading {
        done: u64,
        total: u64,
    },
    /// Both sides have the same, and it was read back.
    Synced {
        at: u64,
    },
    /// The game is played with what is here, and why.
    Local {
        why: &'static str,
    },
    /// Something of this PC is not in the cloud yet, and why.
    Waiting {
        why: &'static str,
    },
    Ask(Asked),
}

/// Every reason that is ever said, and the text for it.
const REASONS: &[(&str, &str)] = &[
    ("network", "Playing offline. Your save is uploaded later."),
    ("timeout", "Playing offline. Your save is uploaded later."),
    (
        "forbidden",
        "Xbox does not let Ferestre sync this game's saves.",
    ),
    (
        "unauthorized",
        "Xbox did not accept the sign-in, so the save on this PC was not compared with Xbox.",
    ),
    ("signed-out", "Sign in the Player account to sync saves."),
    (
        "sign-in-expired",
        "Sign in the Player account again to sync saves.",
    ),
    (
        "quota",
        "Xbox cloud is full for this game. Your save is on this PC.",
    ),
    (
        "damaged",
        "The save on this PC could not be read. Nothing was uploaded.",
    ),
    (
        "other-owner",
        "The saves on this PC belong to another Xbox account.",
    ),
    ("other-kind", "This game's saves stay on this PC."),
    ("playfab", "The game syncs its own saves."),
    ("not-supported", "This game's saves stay on this PC."),
    (
        "no-room",
        "There is not enough room on the disk to sync saves.",
    ),
    (
        "newer",
        "A newer Ferestre has synced these saves. Update to go on.",
    ),
    (
        "in-use",
        "Something still runs in this game's Wine prefix. Your save is synced later.",
    ),
    ("question", "Choose a save the next time you play."),
    (
        "elsewhere",
        "The game is open on another device. Your save is synced later.",
    ),
    ("waiting", "Your save is not in the Xbox cloud yet."),
    (
        "partly",
        "Only a part of your save may be in the Xbox cloud. Upload the rest before you play on \
         another device.",
    ),
    ("skipped", "Playing without syncing."),
    (
        "next-start",
        "The Xbox cloud has another save. It is downloaded the next time you play.",
    ),
    (
        "not-compared",
        "The save on this PC has not changed. It could not be compared with Xbox.",
    ),
    (
        "download-only",
        "Your save is not uploaded: only downloads are turned on.",
    ),
    ("stopped", "Stopped. Your save is uploaded later."),
    ("no-client", "Update the Xodus client to sync saves."),
    (
        "local",
        "The saves could not be synced: a file could not be read or written.",
    ),
];

/// Any other reason: the client has more codes than a player has use for.
const OTHER: (&str, &str) = (
    "other",
    "Playing with the save on this PC. It could not be compared with Xbox.",
);

fn reason(code: &str) -> (&'static str, &'static str) {
    let known = REASONS.iter().find(|(known, _)| *known == code);
    known.copied().unwrap_or(OTHER)
}

/// The code as this launcher knows it.
pub fn why(code: &str) -> &'static str {
    reason(code).0
}

/// What to tell the player.
pub fn text(code: &str) -> &'static str {
    reason(code).1
}

/// The same after the end of a game, or at any time later.
pub fn waiting_text(code: &str) -> &'static str {
    match why(code) {
        "network" | "timeout" => "Your save is not in the Xbox cloud yet: there was no connection.",
        "unauthorized" => {
            "Your save is not in the Xbox cloud yet: Xbox did not accept the sign-in."
        }
        "elsewhere" => {
            "Your save is not in the Xbox cloud yet: the game is open on another device."
        }
        "stopped" | "other" => "Your save is not in the Xbox cloud yet.",
        code => text(code),
    }
}

/// The same for a sync that starts no game.
pub fn sync_text(code: &str) -> &'static str {
    match why(code) {
        "network" | "timeout" => "The saves were not compared with Xbox: there was no connection.",
        "other" | "stopped" => "The saves could not be compared with Xbox.",
        code => text(code),
    }
}

fn side_json(side: Option<Side>) -> Value {
    side.map_or(
        Value::Null,
        |side| json!({"time": side.time, "size": side.size}),
    )
}

pub fn event_json(event: &Event) -> Value {
    match event {
        Event::Checking { is_after } => json!({"event": "checking", "after": is_after}),
        Event::Downloading { done, total } => {
            json!({"event": "downloading", "done": done, "total": total})
        }
        Event::Uploading { done, total } => {
            json!({"event": "uploading", "done": done, "total": total})
        }
        Event::Synced { at } => json!({"event": "synced", "at": at}),
        Event::Local { why } => json!({"event": "local", "why": why}),
        Event::Waiting { why } => json!({"event": "waiting", "why": why}),
        Event::Ask(asked) => json!({
            "event": "ask",
            "question": asked.question.as_str(),
            "token": asked.token,
            "local": side_json(asked.here),
            "cloud": side_json(asked.there),
        }),
    }
}

pub fn relay_line(event: &Event) -> String {
    format!("{RELAY_PREFIX}{}", event_json(event))
}

/// Read a line of a launch. Anything unknown is ignored.
pub fn parse_relay(line: &str) -> Option<Event> {
    let value: Value = serde_json::from_str(line.strip_prefix(RELAY_PREFIX)?).ok()?;
    let why = || value["why"].as_str().map(why);
    let amount = || Some((value["done"].as_u64()?, value["total"].as_u64()?));
    let side = |name: &str| {
        Some(Side {
            time: value[name]["time"].as_u64(),
            size: value[name]["size"].as_u64()?,
        })
    };
    Some(match value["event"].as_str()? {
        "checking" => Event::Checking {
            is_after: value["after"] == true,
        },
        "downloading" => amount().map(|(done, total)| Event::Downloading { done, total })?,
        "uploading" => amount().map(|(done, total)| Event::Uploading { done, total })?,
        "synced" => Event::Synced {
            at: value["at"].as_u64()?,
        },
        "local" => Event::Local { why: why()? },
        "waiting" => Event::Waiting { why: why()? },
        "ask" => Event::Ask(Asked {
            question: Question::ALL
                .into_iter()
                .find(|it| value["question"] == it.as_str())?,
            token: value["token"].as_str().filter(|it| is_hash(it))?.into(),
            here: side("local"),
            there: side("cloud"),
        }),
        _ => return None,
    })
}

/// A size as in "12 MB": of saves, so rarely more.
pub fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", (bytes + 500_000) / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_comes_back_as_the_same_event() {
        let side = Some(Side {
            time: Some(1767190000),
            size: 12,
        });
        let ask = |question, here, there| {
            Event::Ask(Asked {
                question,
                token: "a".repeat(64),
                here,
                there,
            })
        };
        let mut events = vec![
            Event::Checking { is_after: false },
            Event::Checking { is_after: true },
            Event::Downloading { done: 1, total: 2 },
            Event::Uploading { done: 0, total: 0 },
            Event::Synced { at: 5 },
            Event::Local { why: "network" },
            Event::Waiting { why: "question" },
        ];
        events.extend(Question::ALL.map(|question| ask(question, side, None)));
        events.push(ask(
            Question::Choose,
            None,
            Some(Side {
                time: None,
                size: 3,
            }),
        ));
        for event in events {
            let line = relay_line(&event);
            assert!(line.starts_with("::") && !line.contains('\n'), "{line}");
            assert_eq!(parse_relay(&line), Some(event));
        }
    }

    #[test]
    fn nothing_that_is_not_known_gets_through() {
        for line in [
            r#"{"event":"checking"}"#,
            r#":: presence {"event":"checking"}"#,
            r#":: saves {"event":"else"}"#,
            r#":: saves {"event":"ask","question":"choose","token":"short"}"#,
            r#":: saves {"event":"ask","question":"what","token":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#,
            ":: saves checking",
        ] {
            assert_eq!(parse_relay(line), None, "{line}");
        }
        assert_eq!(why("0009000000000001 <b>"), "other");
        assert_eq!(text("bad-response"), OTHER.1);
    }

    #[test]
    fn sizes_are_short() {
        for (bytes, text) in [
            (0, "0 KB"),
            (1, "1 KB"),
            (999_999, "1000 KB"),
            (12_345_678, "12 MB"),
            (1_500_000_000, "1.5 GB"),
        ] {
            assert_eq!(size_text(bytes), text);
        }
    }
}
