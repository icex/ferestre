//! What the widgets show, and what they ask for: plain data, so that the
//! widgets know nothing about sound servers, accounts or services.
//!
//! [`Sources`] is the other side. The audio and social workers stand behind it
//! in the login's bar; in a test it is the test (`state {...}` on standard
//! input, `request` events on standard output).

use std::path::PathBuf;
use std::sync::Arc;

use ferestre_core::bar::social::people::{Command, Item, Notice, View};
use ferestre_core::bar::{Launch, StopResult};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioStatus {
    Ready,
    /// The game plays nothing yet.
    NoMatch,
    /// Something plays that may or may not be the game.
    Ambiguous,
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioState {
    pub status: AudioStatus,
    /// 0 to 1.5, 1 being the game's own level.
    #[serde(default)]
    pub volume: f64,
    #[serde(default)]
    pub muted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SocialStatus {
    #[default]
    Loading,
    Ready,
    Offline,
    SignInNeeded,
    Refused,
    /// Something else is wrong. The message says what.
    Failed,
    /// The Xodus client is from before this list, which is left out then.
    TooOld,
    Throttled {
        retry_after_s: u64,
    },
}

/// The names are those of the client's `friends --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Friend {
    pub gamertag: String,
    /// The address of their picture.
    pub picture: Option<String>,
    pub favorite: bool,
    /// Left out when the service says nothing, which is not `Offline`.
    pub state: Option<String>,
    pub playing: Vec<Playing>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playing {
    pub name: Option<String>,
    pub device: Option<String>,
    pub rich_presence: Option<String>,
}

/// The names are those of the client's `achievements list --json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Achievement {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// The address of its icon.
    pub icon: Option<String>,
    pub gamerscore: u64,
    pub secret: bool,
    pub unlocked: bool,
    pub unlocked_at: Option<String>,
    pub progress: Option<Progress>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub percent: u64,
    pub current: String,
    pub target: String,
}

/// A list with where it came from. It can have items in every status: the ones
/// from the last time that it worked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Listing<T> {
    pub status: SocialStatus,
    /// What the worker knows about why, in place of the widget's own words.
    pub message: Option<String>,
    pub items: Vec<T>,
    /// When the items were read, in seconds since 1970.
    pub as_of: Option<u64>,
    /// The items are older than they should be.
    pub stale: bool,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            status: SocialStatus::Loading,
            message: None,
            items: Vec::new(),
            as_of: None,
            stale: false,
        }
    }
}

pub type FriendsState = Listing<Friend>;
pub type AchievementsState = Listing<Achievement>;

/// What a request to close the game came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stop {
    Asked,
    Nothing,
    Unavailable,
    Busy,
    NoAnswer,
    Ended,
}

impl From<StopResult> for Stop {
    fn from(result: StopResult) -> Self {
        match result {
            StopResult::Asked => Stop::Asked,
            StopResult::Nothing => Stop::Nothing,
            StopResult::Unavailable => Stop::Unavailable,
        }
    }
}

/// What came of [`Request::Picture`].
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Picture {
    pub url: String,
    /// The file. Without one there is no picture.
    #[serde(default)]
    pub path: Option<PathBuf>,
}

/// One change to what is shown. Only what is there changes.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
pub struct Update {
    pub launch: Option<Launch>,
    /// The Player's name, for the launch's profile ID.
    pub player_name: Option<String>,
    pub audio: Option<AudioState>,
    pub friends: Option<FriendsState>,
    /// The friends and all about them, from a client that has more than a list.
    #[serde(deserialize_with = "view")]
    pub people: Option<Arc<View>>,
    /// Their Player is not this one any more, or signed out.
    #[serde(skip)]
    pub people_gone: bool,
    /// What came of something the player asked for in Friends.
    #[serde(skip)]
    pub said: Option<Notice>,
    pub achievements: Option<AchievementsState>,
    pub unlocked: Option<Achievement>,
    /// The launch it was unlocked in. Without one it is that of the game in
    /// front.
    #[serde(skip)]
    pub unlocked_in: Option<String>,
    pub picture: Option<Picture>,
    pub stop: Option<Stop>,
    /// The launch that was asked to stop. Without one it is that of the game in
    /// front.
    #[serde(skip)]
    pub stop_of: Option<String>,
    /// Percent, and whether it is charging. For tests; otherwise it is read
    /// from the system.
    pub battery: Option<(u8, bool)>,
    /// How long ago the game started, for a test.
    pub played_s: Option<u64>,
}

fn view<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Arc<View>>, D::Error> {
    Ok(Option::<View>::deserialize(from)?.map(Arc::new))
}

/// For a test's eyes. Whom it is about does not print.
fn in_words<T: std::fmt::Debug, S: serde::Serializer>(what: &T, to: S) -> Result<S::Ok, S::Error> {
    to.collect_str(&format_args!("{what:?}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum List {
    Audio,
    Friends,
    Achievements,
}

/// What a widget asks of the workers.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Request {
    SetVolume(f64),
    SetMuted(bool),
    /// Whether somebody is looking at it. Nothing else has to be read for the
    /// bar while this is false; unlock notices are up to the worker.
    Watch(List, bool),
    /// The player asked to try again.
    Refresh(List),
    /// A friend's picture or an achievement's icon, to be drawn this many
    /// pixels wide.
    Picture {
        url: String,
        px: u32,
    },
    /// What Friends shows, and so has to know.
    #[serde(serialize_with = "in_words")]
    People(Command),
    /// Something to do with somebody.
    #[serde(serialize_with = "in_words")]
    Press(Item),
    Stop,
}

/// The audio and social workers, and the launch.
pub trait Sources {
    /// The game the bar opened over. What is known about it already.
    fn launch(&self, launch: &Launch) -> Update;
    fn request(&self, request: Request);
}

/// Everything shown, kept so that a widget can be drawn at any time.
#[derive(Default)]
pub struct State {
    pub launch: Option<Launch>,
    pub player_name: Option<String>,
    pub audio: Option<AudioState>,
    pub friends: FriendsState,
    pub people: Option<Arc<View>>,
    pub achievements: AchievementsState,
    pub stop: Option<Stop>,
    pub battery: Option<(u8, bool)>,
    pub played_s: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_client_writes() {
        let update: Update = serde_json::from_str(
            r#"{"friends":{"status":"ready","items":[
                {"gamertag":"Ana","favorite":true,"follows_you":true,"picture":"https://x",
                 "state":"Online","playing":[{"title_id":"1","name":"Hades"}]},
                {"gamertag":"Dan","favorite":false}]},
               "achievements":{"status":{"throttled":{"retry_after_s":40}},"items":[
                {"id":"3","gamerscore":30,"secret":true,"unlocked":false}]},
               "audio":{"status":{"unavailable":"no PipeWire"}}}"#,
        )
        .unwrap();
        let friends = update.friends.unwrap();
        assert_eq!(friends.items[0].playing[0].name.as_deref(), Some("Hades"));
        assert_eq!(friends.items[0].picture.as_deref(), Some("https://x"));
        assert_eq!(friends.items[1].state, None);
        let achievements = update.achievements.unwrap();
        assert_eq!(
            achievements.status,
            SocialStatus::Throttled { retry_after_s: 40 }
        );
        assert_eq!(achievements.items[0].name, None);
        assert_eq!(
            update.audio.unwrap().status,
            AudioStatus::Unavailable("no PipeWire".into())
        );
        assert!(serde_json::from_str::<Update>(r#"{"freinds":{}}"#).is_err());
    }
}
