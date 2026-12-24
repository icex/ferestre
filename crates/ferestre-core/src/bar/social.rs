//! Friends and achievements for the bar, read by the Xodus client.
//!
//! Like `presence`, this never holds a token: it runs the client's `friends`
//! and `achievements` commands for the Player a game was started with, and
//! reads the JSON they write. One [`Social`] belongs to one launch and has one
//! worker. States go out through a callback, commands come in through
//! [`Social::send`].
//!
//! The lists are read once when the game starts, with their pictures
//! ([`pictures`]), so that they are there when somebody looks, and after that
//! only while their widget is shown. The last ones are kept on the disk
//! ([`saved`]) and shown until then. Neither is read sooner than Xbox allows: a
//! `refresh_after` or `retry_after` is kept even when the widget is closed and
//! opened again, or another game of the same Player starts. `achievements
//! watch` is different. It runs from the start of the game to its end, because
//! its first read is what tells a new unlock from an old one. The list and the
//! start of a watch keep to a wait the watch was given. A watch that already
//! runs has a pace of its own, and is not told of a wait the list was given.
//!
//! "Try again" ([`SocialCommand::RefreshFriends`]) cuts short only the waits
//! this module chose by itself after a failure.
//!
//! A client with [`people::CAPABILITY`] can do more with friends. [`people`]
//! has that, for the bar and the main window. The list here is then read only
//! while it is shown.
//!
//! Nothing here writes to a log. What the client says on stderr is dropped,
//! and a field of its JSON that is not listed below is not kept.

pub mod people;
mod pictures;
mod saved;

pub use pictures::{FACE_PX, ICON_PX};

use crate::accounts::{valid_profile_id, Profiles};
use pictures::{Fetch, Miss, Pictures};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What `account-profiles --json` lists for each part of this.
pub const FRIENDS_CAPABILITY: &str = "friends-v1";
pub const ACHIEVEMENTS_CAPABILITY: &str = "achievements-v1";

/// Why there is no fresh answer. Down to `NotAccepting` they are the client's
/// codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Failure {
    SignedOut,
    SignInExpired,
    /// No Xbox sign-in could be made. It does not say the account is bad: the
    /// keyring may be locked, or the network gone.
    SignInFailed,
    /// Xbox refused a sign-in made a moment earlier. Signing in again does
    /// not help.
    Unauthorized,
    Forbidden,
    Network,
    Timeout,
    Throttled,
    Unavailable,
    Refused,
    BadResponse,
    // These seven only `social` commands give.
    InvalidInput,
    NotFound,
    FriendsFull,
    PeopleFull,
    NeedsParent,
    OtherListFull,
    NotAccepting,
    /// The client is older than this feature.
    ClientTooOld,
    /// The client could not be started.
    ClientMissing,
    /// The game was started without a Player.
    NoPlayer,
    /// The game has no Xbox title ID, so it has no achievements here.
    NoTitle,
    /// A code from a newer client.
    #[serde(other)]
    Unknown,
}

impl Failure {
    /// A code only the client can give.
    fn parse(code: &str) -> Failure {
        match serde_json::from_value(Value::String(code.into())) {
            Ok(
                Failure::ClientTooOld
                | Failure::ClientMissing
                | Failure::NoPlayer
                | Failure::NoTitle,
            )
            | Err(_) => Failure::Unknown,
            Ok(failure) => failure,
        }
    }

    fn status(self, retry_after: Option<u64>) -> Status {
        match self {
            Failure::SignedOut | Failure::SignInExpired | Failure::NoPlayer => Status::SignInNeeded,
            Failure::Throttled => Status::Throttled {
                retry_after_s: retry_after.unwrap_or(THROTTLE_FALLBACK),
            },
            Failure::ClientTooOld => Status::TooOld,
            Failure::Unauthorized
            | Failure::Forbidden
            | Failure::Refused
            | Failure::BadResponse
            | Failure::InvalidInput
            | Failure::NotFound
            | Failure::FriendsFull
            | Failure::PeopleFull
            | Failure::NeedsParent
            | Failure::OtherListFull
            | Failure::NotAccepting
            | Failure::ClientMissing
            | Failure::NoTitle => Status::Refused,
            Failure::SignInFailed
            | Failure::Network
            | Failure::Timeout
            | Failure::Unavailable
            | Failure::Unknown => Status::Offline,
        }
    }

    /// Whether asking again later, with nobody doing anything, can work.
    fn passes(self) -> bool {
        matches!(
            self.status(None),
            Status::Offline | Status::Throttled { .. }
        )
    }

    /// One sentence for the widget.
    pub fn message(self) -> &'static str {
        match self {
            Failure::SignedOut => "This Player is signed out. Sign in from the Library.",
            Failure::SignInExpired => "The sign-in has expired. Sign in again from the Library.",
            Failure::SignInFailed => {
                "Could not sign in to Xbox. Check that your keyring is unlocked."
            }
            Failure::Unauthorized => "Xbox did not accept the sign-in",
            Failure::Forbidden => "This account may not see this",
            Failure::Network => "Cannot reach Xbox",
            Failure::Timeout => "Xbox took too long to answer",
            Failure::Throttled => "Xbox asked to wait",
            Failure::Unavailable => "Xbox is unavailable",
            Failure::Refused => "Xbox did not accept the request",
            Failure::BadResponse => "Xbox sent an answer that could not be read",
            Failure::InvalidInput => "The Xodus client did not understand the request",
            Failure::NotFound => "Xbox does not know this person",
            Failure::FriendsFull => "Your friends list is full",
            Failure::PeopleFull => "Your list of people is full",
            Failure::NeedsParent => "A parent has to agree to this first",
            Failure::OtherListFull => "Their friends list is full",
            Failure::NotAccepting => "This person's settings don't allow friend requests",
            Failure::ClientTooOld => "Update the Xodus client to see this",
            Failure::ClientMissing => "The Xodus client could not be started",
            Failure::NoPlayer => "This game was started without an Xbox Player",
            Failure::NoTitle => "This game has no Xbox achievements",
            Failure::Unknown => "Something went wrong",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// The first answer is on its way.
    #[default]
    Loading,
    Ready,
    /// Xbox could not be asked. It is tried again while the widget is shown.
    Offline,
    /// Asked again when the widget is next shown.
    SignInNeeded,
    /// As [`Status::SignInNeeded`], but signing in is not the answer.
    Refused,
    /// The client has no such command, which is said as soon as it is known.
    /// The widget can be left out.
    TooOld,
    /// Xbox asked to wait, for this long from when the state was sent.
    Throttled {
        retry_after_s: u64,
    },
}

/// `items` are the last ones read. They stay through a failure, which `status`
/// and `failure` then describe, until the Player turns out to be signed out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FriendsState {
    pub status: Status,
    pub failure: Option<Failure>,
    pub items: Vec<Friend>,
    /// The client read only the first part of a very long list.
    pub truncated: bool,
    /// When `items` were read, in seconds since 1970.
    pub as_of: Option<u64>,
    /// `items` are older than they should be.
    pub stale: bool,
}

impl FriendsState {
    pub fn online(&self) -> usize {
        self.items.iter().filter(|f| f.is_online()).count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Online {
    Online,
    Away,
    Offline,
    #[serde(other)]
    Unknown,
}

/// A field Xbox did not give is `None`. No `state` is not the same as offline:
/// the person's privacy settings may hide it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Friend {
    #[serde(deserialize_with = "text")]
    pub gamertag: Option<String>,
    #[serde(deserialize_with = "address")]
    pub picture: Option<String>,
    pub favorite: Option<bool>,
    pub follows_you: Option<bool>,
    pub state: Option<Online>,
    pub playing: Vec<Playing>,
}

impl Friend {
    pub fn is_online(&self) -> bool {
        matches!(self.state, Some(Online::Online | Online::Away))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playing {
    #[serde(deserialize_with = "text")]
    pub title_id: Option<String>,
    #[serde(deserialize_with = "text")]
    pub name: Option<String>,
    #[serde(deserialize_with = "text")]
    pub device: Option<String>,
    #[serde(deserialize_with = "text")]
    pub rich_presence: Option<String>,
}

/// See [`FriendsState`] for what the shared fields mean.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AchievementsState {
    pub status: Status,
    pub failure: Option<Failure>,
    pub items: Vec<Achievement>,
    pub unlocked: u32,
    pub gamerscore: Gamerscore,
    pub truncated: bool,
    pub as_of: Option<u64>,
    pub stale: bool,
    /// New unlocks are being reported.
    pub watching: bool,
}

impl AchievementsState {
    /// Put a new unlock into the list. Returns whether the list lacked it.
    fn unlock(&mut self, new: &Achievement) -> bool {
        // IDs of two services can be the same.
        let mut same = self.items.iter_mut().filter(|a| a.id == new.id);
        let (Some(entry), None) = (same.next(), same.next()) else {
            return false;
        };
        if entry.unlocked {
            return false;
        }
        *entry = new.clone();
        self.unlocked += 1;
        self.gamerscore.earned += new.gamerscore;
        true
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gamerscore {
    pub earned: u32,
    pub possible: u32,
}

/// A locked secret one has no name, description, icon or progress.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Achievement {
    pub id: String,
    #[serde(deserialize_with = "text")]
    pub name: Option<String>,
    #[serde(deserialize_with = "text")]
    pub description: Option<String>,
    #[serde(deserialize_with = "address")]
    pub icon: Option<String>,
    pub gamerscore: u32,
    pub secret: bool,
    pub unlocked: bool,
    /// RFC 3339, in UTC.
    #[serde(deserialize_with = "text")]
    pub unlocked_at: Option<String>,
    pub progress: Option<Progress>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub percent: u32,
    #[serde(deserialize_with = "text")]
    pub current: Option<String>,
    #[serde(deserialize_with = "text")]
    pub target: Option<String>,
}

/// An achievement unlocked during this game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AchievementUnlocked {
    pub achievement: Achievement,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Update {
    /// What the client calls the Player: their gamertag.
    Player(String),
    Friends(FriendsState),
    Achievements(AchievementsState),
    Unlocked(AchievementUnlocked),
    /// What came of [`SocialCommand::Picture`]. `None`: there is none to show.
    /// One that comes after all is then told by itself.
    Picture {
        url: String,
        path: Option<PathBuf>,
    },
    /// The worker has stopped, the watch included. Nothing follows.
    Finished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocialCommand {
    /// Whether the widget is on screen. Showing it sends its state at once.
    ShowFriends(bool),
    ShowAchievements(bool),
    /// The person asked to try again. It sends the state at once. A wait that
    /// Xbox asked for goes on, and it then says how long that still is.
    RefreshFriends,
    RefreshAchievements,
    /// Get a friend's `picture` or an achievement's `icon`, [`FACE_PX`] or
    /// [`ICON_PX`] wide, from the disk or from its host.
    Picture {
        url: String,
        px: u32,
    },
    /// The Player signs out: [`forget`] was called, and this launch is done
    /// with them.
    SignedOut,
}

/// The longest texts kept: far longer than anything Xbox shows.
const MAX_TEXT: usize = 500;

fn clean(text: &str) -> Option<String> {
    let text = clean_line(text, MAX_TEXT);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn clean_line(text: &str, most: usize) -> String {
    text.chars()
        // Control characters, and those that turn the text around them.
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(most)
        .collect()
}

fn text<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(from)?.and_then(|t| clean(&t)))
}

/// An address is kept whole or not at all.
fn address<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(from)?
        .filter(|url| url.len() <= 2048 && !url.chars().any(|c| c.is_control() || c == ' ')))
}

/// Every entry that can be read. One odd one does not cost the rest.
fn entries<T: DeserializeOwned>(list: &Value) -> Option<Vec<T>> {
    let list = list.as_array()?;
    Some(
        list.iter()
            .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
            .collect(),
    )
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The Xodus client's program.
    pub client: PathBuf,
    /// From [`super::Launch`].
    pub player: Option<String>,
    pub title_id: Option<String>,
    /// Ferestre's cache folder. The pictures and the last lists are kept there.
    pub cache: PathBuf,
    /// For names, such as `en-US`. `None`: the session's.
    pub language: Option<String>,
}

fn picture_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("bar-pictures")
}

/// Delete what is kept for a Player who signs out: all the pictures, which do
/// not say whose they are, and this Player's lists, or without one everybody's.
pub fn forget(cache_dir: &Path, player: Option<&str>) {
    pictures::forget(&picture_dir(cache_dir));
    saved::forget(cache_dir, player);
}

/// The same for every Player who is not signed in any more: who signed out in a
/// terminal, for example. `profiles` asks the client, and is called only if
/// lists are there. Nothing goes if it does not know.
pub fn forget_signed_out(cache_dir: &Path, profiles: impl FnOnce() -> Option<Profiles>) {
    let kept = saved::players(cache_dir);
    if kept.is_empty() {
        return;
    }
    let Some(known) = profiles() else { return };
    let is_there = |id: &String| known.profiles.iter().any(|p| p.signed_in && p.id == *id);
    for player in kept.iter().filter(|id| !is_there(id)) {
        forget(cache_dir, Some(player));
    }
}

/// How long things take. Tests shorten the waits.
#[derive(Debug, Clone, Copy)]
struct Timing {
    /// A second of a wait between requests.
    second: Duration,
    /// How long the client may take to answer, and to stop.
    answer: Duration,
    stop: Duration,
}

const TIMING: Timing = Timing {
    second: Duration::from_secs(1),
    // The client ends a read within 60 seconds by itself.
    answer: Duration::from_secs(75),
    // Its last read when it stops takes up to 5 seconds.
    stop: Duration::from_secs(6),
};

impl Timing {
    fn seconds(&self, n: u64) -> Duration {
        // A day at most: a wrong number must not overflow the clock.
        self.second * n.min(24 * 60 * 60) as u32
    }
}

const THROTTLE_FALLBACK: u64 = 300;
/// Friends are not read more often than this, whatever the client says.
const FRIENDS_MIN: u64 = 30;
/// Progress in the list. The watch reports unlocks sooner.
const ACHIEVEMENTS_EVERY: u64 = 120;
/// After an unlock, at the soonest.
const ACHIEVEMENTS_MIN: u64 = 15;
/// After a failure that only a person can fix, showing the widget again asks
/// again, but not sooner than this.
const ASK_AGAIN: u64 = 30;
/// Trying again by hand is not sooner than this after the last request.
const REFRESH_MIN: u64 = 5;
const BACKOFF_FIRST: u64 = 30;
const BACKOFF_LAST: u64 = 300;
/// How often a list that nobody looks at is asked for.
const TRIES_AHEAD: u32 = 5;
/// In the Player's folder, beside a file for each title.
const FRIENDS_FILE: &str = "friends";
const WAIT_FILE: &str = "achievements-wait";
const WATCH_RESTARTS: u32 = 5;
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;
const MAX_LINE: u64 = 64 * 1024;

fn backoff(failures: u32) -> u64 {
    (BACKOFF_FIRST << failures.min(8)).min(BACKOFF_LAST)
}

/// The worker of one launch. Dropping it stops the worker without waiting:
/// the last unlocks can still arrive before [`Update::Finished`].
pub struct Social {
    messages: mpsc::Sender<Message>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Social {
    /// Begin watching for unlocks. Call it when the launch registers, before
    /// the game is up. `updates` is called on the worker's thread and should
    /// only pass the update on.
    pub fn start(
        config: Config,
        updates: impl FnMut(Update) + Send + 'static,
    ) -> std::io::Result<Social> {
        Self::start_with(config, TIMING, pictures::fetch, Box::new(updates))
    }

    fn start_with(
        config: Config,
        timing: Timing,
        fetch: Fetch,
        updates: Box<dyn FnMut(Update) + Send>,
    ) -> std::io::Result<Social> {
        let (messages, received) = mpsc::channel();
        let worker = Worker::new(config, timing, fetch, updates, messages.clone());
        let worker = std::thread::Builder::new()
            .name("bar-social".into())
            .spawn(move || worker.run(&received))?;
        Ok(Social {
            messages,
            worker: Some(worker),
        })
    }

    /// Never blocks.
    pub fn send(&self, command: SocialCommand) {
        let _ = self.messages.send(Message::Command(command));
    }

    /// The game is over. Asks the watch to stop, which reads once more, and
    /// returns when it has: up to about 7 seconds. Before the overlay exits.
    pub fn finish(mut self) {
        let _ = self.messages.send(Message::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Social {
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Stop);
    }
}

enum Message {
    Command(SocialCommand),
    Stop,
    Probed(Result<About, Failed>),
    Friends(Result<Value, Failed>),
    Achievements(Result<Value, Failed>),
    /// A line of the watch with this number.
    Watch(u32, String),
    WatchEnded(u32),
    Picture(String, u32, Result<PathBuf, Miss>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Failed {
    failure: Failure,
    retry_after: Option<u64>,
}

impl From<Failure> for Failed {
    fn from(failure: Failure) -> Self {
        Failed {
            failure,
            retry_after: None,
        }
    }
}

// Running the client.

/// What the client wrote and its exit code, or why there is nothing. `input`
/// is a line for its stdin.
fn output(
    mut command: Command,
    input: Option<String>,
    limit: Duration,
    cancelled: &AtomicBool,
) -> Result<(Vec<u8>, Option<i32>), Failure> {
    let stdin = if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Failure::ClientMissing)?;
    if let (Some(line), Some(mut stdin)) = (input, child.stdin.take()) {
        // Short enough for the pipe. A client that does not read it says so.
        let _ = writeln!(stdin, "{line}");
    }
    let (done, read) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout.take(MAX_OUTPUT + 1).read_to_end(&mut bytes);
            let _ = done.send(result.map(|_| bytes));
        });
    }
    let end = Instant::now() + limit;
    let bytes = loop {
        if cancelled.load(Ordering::SeqCst) || Instant::now() >= end {
            end_child(&mut child);
            return Err(Failure::Timeout);
        }
        match read.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(bytes)) if bytes.len() as u64 <= MAX_OUTPUT => break bytes,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => {
                end_child(&mut child);
                return Err(Failure::BadResponse);
            }
        }
    };
    // Its output is closed. It has nothing left to do but exit.
    let status = match wait_until(&mut child, Instant::now() + Duration::from_secs(5)) {
        Some(status) => status,
        None => {
            end_child(&mut child);
            return Err(Failure::BadResponse);
        }
    };
    Ok((bytes, status.code()))
}

fn wait_until(child: &mut Child, end: Instant) -> Option<std::process::ExitStatus> {
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn end_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// What the client can do, and what it calls the Player.
#[derive(Debug, Clone, PartialEq, Eq)]
struct About {
    capabilities: Vec<String>,
    name: Option<String>,
}

fn probe(
    client: &Path,
    player: &str,
    limit: Duration,
    cancelled: &AtomicBool,
) -> Result<About, Failed> {
    #[derive(Deserialize)]
    struct Client {
        capabilities: Vec<String>,
        #[serde(default)]
        profiles: Value,
    }
    #[derive(Deserialize)]
    struct Profile {
        id: String,
        #[serde(deserialize_with = "text")]
        label: Option<String>,
    }
    let mut command = Command::new(client);
    command.args(["account-profiles", "--json"]);
    match output(command, None, limit, cancelled)? {
        // One from before profiles calls this a usage error, and one from
        // before capabilities does not list any.
        (_, Some(2)) => Err(Failure::ClientTooOld.into()),
        (bytes, Some(0)) => {
            let client: Client =
                serde_json::from_slice(&bytes).map_err(|_| Failure::ClientTooOld)?;
            let profiles = entries::<Profile>(&client.profiles).unwrap_or_default();
            let profile = profiles.into_iter().find(|p| p.id == player);
            Ok(About {
                capabilities: client.capabilities,
                name: profile.and_then(|p| p.label),
            })
        }
        // It could not read the keyring.
        _ => Err(Failure::SignInFailed.into()),
    }
}

/// A one-shot read: the client's object when its status is "ok".
fn read(
    command: Command,
    which: &str,
    limit: Duration,
    cancelled: &AtomicBool,
) -> Result<Value, Failed> {
    let (bytes, _) = output(command, None, limit, cancelled)?;
    answer(&bytes, which)
}

fn answer(bytes: &[u8], which: &str) -> Result<Value, Failed> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| Failure::BadResponse)?;
    if value["schema"] != 1 || value["command"] != which {
        return Err(Failure::BadResponse.into());
    }
    match value["status"].as_str() {
        Some("ok") => Ok(value),
        Some("error") => Err(Failed {
            failure: Failure::parse(value["code"].as_str().unwrap_or_default()),
            retry_after: value["retry_after"].as_u64(),
        }),
        _ => Err(Failure::BadResponse.into()),
    }
}

// When to ask.

/// When one list may be asked for, and what came of it last.
#[derive(Debug, Default)]
struct Pace {
    shown: bool,
    /// Wanted before anybody looks: once, when the game starts.
    ahead: bool,
    asking: bool,
    asked_at: Option<Instant>,
    not_before: Option<Instant>,
    /// Trying again by hand does not change `not_before`: Xbox asked for the
    /// wait, or the list is a fresh one.
    firm: bool,
    /// Failed in a way that takes a person: wait for the widget to be shown.
    waiting: bool,
    failures: u32,
    /// When the last good answer is old.
    old_at: Option<Instant>,
    /// This launch has put one on the disk. The next one goes there when the
    /// game ends.
    saved: bool,
}

impl Pace {
    /// Whether an answer, or a wait that Xbox asked for, is the first.
    fn is_first(&mut self) -> bool {
        self.firm && !std::mem::replace(&mut self.saved, true)
    }

    fn is_wanted(&self) -> bool {
        (self.shown || self.ahead) && !self.asking && !self.waiting
    }

    fn due(&self, now: Instant) -> bool {
        self.is_wanted() && self.not_before.is_none_or(|at| now >= at)
    }

    fn next(&self) -> Option<Instant> {
        self.is_wanted().then_some(self.not_before).flatten()
    }

    fn asked(&mut self, now: Instant) {
        self.asking = true;
        self.asked_at = Some(now);
    }

    /// A list from the disk, and what is left of the wait it came with.
    fn recall(&mut self, left: u64, as_of: Option<u64>, timing: Timing) {
        if left > 0 {
            let every = left + now_unix().saturating_sub(as_of.unwrap_or(0));
            self.firm = true;
            self.not_before = Some(Instant::now() + timing.seconds(left));
            self.old_at = Some(Instant::now() + timing.seconds(left + every));
        }
    }

    /// Seconds that Xbox still wants to be left alone.
    fn asked_wait(&self, timing: Timing) -> u64 {
        if self.firm {
            self.left(Instant::now(), timing)
        } else {
            0
        }
    }

    fn succeeded(&mut self, now: Instant, every: Duration) {
        self.asking = false;
        self.failures = 0;
        self.firm = true;
        self.not_before = Some(now + every);
        // Twice the time: one late answer is not old news.
        self.old_at = Some(now + every * 2);
    }

    fn failed(&mut self, now: Instant, failed: Failed, timing: Timing) {
        self.asking = false;
        self.waiting = !failed.failure.passes();
        let wait = match failed.failure {
            Failure::Throttled => failed.retry_after.unwrap_or(THROTTLE_FALLBACK),
            _ if self.waiting => failed.retry_after.unwrap_or(0).max(ASK_AGAIN),
            _ => failed.retry_after.unwrap_or(0).max(backoff(self.failures)),
        };
        self.failures = self.failures.saturating_add(1);
        self.ahead &= !self.waiting && self.failures < TRIES_AHEAD;
        self.firm = failed.retry_after.is_some() || failed.failure == Failure::Throttled;
        self.not_before = Some(now + timing.seconds(wait));
    }

    /// The person asked to try again.
    fn hurry(&mut self, timing: Timing) {
        self.waiting = false;
        if !self.firm {
            self.not_before = hurried(self.not_before, self.asked_at, timing);
        }
    }

    /// Whether an answer is on its way, or the request for it is about to be.
    fn is_soon(&self, timing: Timing) -> bool {
        let soon = Instant::now() + timing.seconds(REFRESH_MIN);
        self.asking || self.not_before.is_none_or(|at| at <= soon)
    }

    fn show(&mut self, shown: bool) {
        if shown && !self.shown {
            self.waiting = false;
        }
        self.shown = shown;
    }

    /// Seconds left of a wait, rounded up.
    fn left(&self, now: Instant, timing: Timing) -> u64 {
        let left = self
            .not_before
            .map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
        (left.as_secs_f64() / timing.second.as_secs_f64()).ceil() as u64
    }
}

/// When to ask again after somebody has pressed "Try again".
fn hurried(
    not_before: Option<Instant>,
    asked_at: Option<Instant>,
    timing: Timing,
) -> Option<Instant> {
    let soon = asked_at.map(|at| at + timing.seconds(REFRESH_MIN));
    not_before.min(soon)
}

/// What one Player's friends commands said last, for every launch of theirs:
/// Xbox counts the requests of the account, not of the game.
#[derive(Clone, Default)]
struct FriendsMemory {
    state: FriendsState,
    /// One of the launches is asking right now.
    asking: bool,
    asked_at: Option<Instant>,
    not_before: Option<Instant>,
    /// As in [`Pace`].
    firm: bool,
    old_at: Option<Instant>,
}

/// The client's program and the Player.
type Key = (PathBuf, String);
type Memories = BTreeMap<Key, FriendsMemory>;

fn memories() -> MutexGuard<'static, Memories> {
    static MEMORIES: Mutex<Memories> = Mutex::new(BTreeMap::new());
    MEMORIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Until when the achievements service asked to be left alone, and how it said
/// so. This too is for every launch of the Player.
#[derive(Clone, Copy)]
struct ServiceWait {
    until: Instant,
    failure: Failure,
}

fn service_waits() -> MutexGuard<'static, BTreeMap<Key, ServiceWait>> {
    static WAITS: Mutex<BTreeMap<Key, ServiceWait>> = Mutex::new(BTreeMap::new());
    WAITS.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// The worker.

/// The running `achievements watch`.
struct Watch {
    number: u32,
    child: Child,
    /// Closing it is what asks the client to stop.
    stdin: Option<ChildStdin>,
    stopped: bool,
}

struct Worker {
    config: Config,
    timing: Timing,
    updates: Box<dyn FnMut(Update) + Send>,
    messages: mpsc::Sender<Message>,
    cancelled: Arc<AtomicBool>,
    pictures: Pictures,

    capabilities: Option<Vec<String>>,
    probing: bool,
    probe_at: Option<Instant>,
    probe_failures: u32,

    friends: FriendsState,
    friends_pace: Pace,
    achievements: AchievementsState,
    achievements_pace: Pace,
    /// What the watch reported. A list can be older than that.
    new_unlocks: Vec<Achievement>,
    /// One of them came while a list was being read.
    unlocked_meanwhile: bool,

    watch: Option<Watch>,
    watch_number: u32,
    watch_failures: u32,
    /// When to start the watch, if it should be started.
    watch_at: Option<Instant>,
}

impl Worker {
    fn new(
        config: Config,
        timing: Timing,
        fetch: Fetch,
        updates: Box<dyn FnMut(Update) + Send>,
        messages: mpsc::Sender<Message>,
    ) -> Worker {
        let mut worker = Worker {
            pictures: Pictures::new(picture_dir(&config.cache), fetch),
            config,
            timing,
            updates,
            messages,
            cancelled: Arc::default(),
            capabilities: None,
            probing: false,
            probe_at: Some(Instant::now()),
            probe_failures: 0,
            friends: FriendsState::default(),
            friends_pace: Pace::default(),
            achievements: AchievementsState::default(),
            achievements_pace: Pace::default(),
            new_unlocks: Vec::new(),
            unlocked_meanwhile: false,
            watch: None,
            watch_number: 0,
            watch_failures: 0,
            watch_at: None,
        };
        let title = worker.config.title_id.as_deref();
        if title.and_then(|id| id.parse::<u32>().ok()).unwrap_or(0) == 0 {
            worker.config.title_id = None;
            worker.fail_achievements(Failure::NoTitle.into());
        }
        let player = worker.config.player.as_deref();
        if !player.is_some_and(valid_profile_id) {
            worker.config.player = None;
            worker.probe_at = None;
            worker.fail_friends(Failure::NoPlayer.into());
            if worker.config.title_id.is_some() {
                worker.fail_achievements(Failure::NoPlayer.into());
            }
        }
        worker.friends_pace.ahead = worker.config.player.is_some();
        worker.achievements_pace.ahead =
            worker.config.player.is_some() && worker.config.title_id.is_some();
        worker
    }

    fn run(mut self, messages: &mpsc::Receiver<Message>) {
        self.recall();
        loop {
            self.act();
            let next = [
                self.probe_at,
                self.watch_at,
                self.pictures.next(),
                self.ready(FRIENDS_CAPABILITY)
                    .then(|| self.friends_pace.next())
                    .flatten(),
                self.ready(ACHIEVEMENTS_CAPABILITY)
                    .then(|| self.achievements_pace.next())
                    .flatten(),
            ];
            let message = match next.into_iter().flatten().min() {
                Some(at) => {
                    match messages.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        message => message.ok(),
                    }
                }
                None => messages.recv().ok(),
            };
            match message {
                Some(Message::Stop) | None => break,
                Some(message) => self.handle(message),
            }
        }
        self.stop(messages);
        (self.updates)(Update::Finished);
    }

    /// Whether there is someone to ask about and a client that can.
    fn ready(&self, capability: &str) -> bool {
        let title = capability != ACHIEVEMENTS_CAPABILITY || self.config.title_id.is_some();
        let known = self.capabilities.as_ref();
        self.config.player.is_some()
            && title
            && known.is_some_and(|all| all.iter().any(|c| c == capability))
    }

    /// Start whatever is due.
    fn act(&mut self) {
        let now = Instant::now();
        if self.probe_at.is_some_and(|at| now >= at) {
            self.probe_at = None;
            self.probing = true;
            let client = self.config.client.clone();
            let player = self.config.player.clone().unwrap_or_default();
            self.ask(Message::Probed, move |limit, cancelled| {
                probe(&client, &player, limit, cancelled)
            });
        }
        if self.ready(FRIENDS_CAPABILITY) && self.friends_pace.due(now) && self.may_ask_friends(now)
        {
            self.friends_pace.asked(now);
            let command = self.command(&["friends", "--json"]);
            self.ask(Message::Friends, move |limit, cancelled| {
                read(command, "friends", limit, cancelled)
            });
        }
        if self.ready(ACHIEVEMENTS_CAPABILITY)
            && self.achievements_pace.due(now)
            && self.may_ask_achievements(now)
        {
            self.achievements_pace.asked(now);
            self.unlocked_meanwhile = false;
            let title = self.config.title_id.clone().unwrap_or_default();
            let list = ["achievements", "list", "--json", "--title-id", &title];
            let command = self.command(&list);
            self.ask(Message::Achievements, move |limit, cancelled| {
                read(command, "achievements", limit, cancelled)
            });
        }
        if self.watch_at.is_some_and(|at| now >= at) {
            self.watch_at = self.service_wait(now).map(|wait| wait.until);
            if self.watch_at.is_none() {
                self.start_watch();
            }
        }
        while let Some(picture) = self.pictures.start(now) {
            let messages = self.messages.clone();
            std::thread::spawn(move || {
                let result = picture.run();
                let _ = messages.send(Message::Picture(picture.url, picture.px, result));
            });
        }
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let player = self.config.player.as_deref().unwrap_or_default();
        let mut command = crate::presence::for_player(self.config.client.as_os_str(), player);
        command.args(arguments);
        if let Some(language) = &self.config.language {
            command.arg("--language").arg(language);
        }
        command
    }

    fn ask<T: 'static>(
        &self,
        message: fn(Result<T, Failed>) -> Message,
        work: impl FnOnce(Duration, &AtomicBool) -> Result<T, Failed> + Send + 'static,
    ) {
        let (messages, cancelled) = (self.messages.clone(), Arc::clone(&self.cancelled));
        let limit = self.timing.answer;
        std::thread::spawn(move || {
            let _ = messages.send(message(work(limit, &cancelled)));
        });
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Command(SocialCommand::ShowFriends(shown)) => {
                self.friends_pace.show(shown);
                if shown {
                    self.recall_friends();
                    self.retry_probe();
                    self.say_friends();
                }
            }
            Message::Command(SocialCommand::ShowAchievements(shown)) => {
                self.achievements_pace.show(shown);
                if shown {
                    self.retry_probe();
                    self.say_achievements();
                }
            }
            Message::Command(SocialCommand::RefreshFriends) => self.refresh_friends(),
            Message::Command(SocialCommand::RefreshAchievements) => self.refresh_achievements(),
            Message::Command(SocialCommand::Picture { url, px }) => {
                if let Some(path) = self.pictures.ask(&url, px) {
                    (self.updates)(Update::Picture { url, path });
                }
            }
            Message::Command(SocialCommand::SignedOut) => self.signed_out(),
            Message::Picture(url, px, result) => {
                if let Some(path) = self.pictures.got(&url, px, result, self.timing) {
                    (self.updates)(Update::Picture { url, path });
                }
            }
            // From before the Player signed out.
            Message::Probed(_) | Message::Friends(_) | Message::Achievements(_)
                if self.config.player.is_none() => {}
            Message::Probed(result) => self.probed(result),
            Message::Friends(result) => self.got_friends(result),
            Message::Achievements(result) => self.got_achievements(result),
            Message::Watch(number, line) => {
                if self.watch.as_ref().is_some_and(|w| w.number == number) {
                    self.watched(&line);
                }
            }
            Message::WatchEnded(number) => {
                if let Some(watch) = self.watch.take_if(|w| w.number == number) {
                    self.watch_ended(watch);
                }
            }
            Message::Stop => {}
        }
    }

    // What the client can do.

    /// A widget that was shown should not sit out a long wait for the probe.
    fn retry_probe(&mut self) {
        let soon = Instant::now() + self.timing.seconds(1);
        self.probe_at = self.probe_at.map(|at| at.min(soon));
    }

    /// The person asked again for something this client could not do so far. It
    /// may have been replaced, or the keyring unlocked.
    fn probe_again(&mut self) {
        if !self.probing && self.config.player.is_some() {
            self.probe_at = Some(Instant::now());
        }
    }

    fn probed(&mut self, result: Result<About, Failed>) {
        self.probing = false;
        let failed = match result {
            Ok(about) => {
                if let Some(name) = about.name {
                    (self.updates)(Update::Player(name));
                }
                let lacks = |name: &str| !about.capabilities.iter().any(|c| c == name);
                // Then `people` reads the friends before anybody looks.
                self.friends_pace.ahead &= lacks(people::CAPABILITY);
                let (friends, achievements) =
                    (lacks(FRIENDS_CAPABILITY), lacks(ACHIEVEMENTS_CAPABILITY));
                self.capabilities = Some(about.capabilities);
                self.probe_failures = 0;
                if friends {
                    self.fail_friends(Failure::ClientTooOld.into());
                }
                if self.config.title_id.is_some() {
                    if achievements {
                        self.fail_achievements(Failure::ClientTooOld.into());
                    } else if self.watch.is_none() && self.watch_at.is_none() {
                        self.watch_at = Some(Instant::now());
                    }
                }
                self.say_shown();
                return;
            }
            Err(failed) => failed,
        };
        // Any other failure can pass: a client that is missing or broken may
        // just be being replaced.
        if failed.failure != Failure::ClientTooOld {
            let wait = self.timing.seconds(backoff(self.probe_failures));
            self.probe_failures = self.probe_failures.saturating_add(1);
            self.probe_at = Some(Instant::now() + wait);
        }
        self.friends.status = failed.failure.status(None);
        self.friends.failure = Some(failed.failure);
        if self.config.title_id.is_some() {
            self.achievements.status = failed.failure.status(None);
            self.achievements.failure = Some(failed.failure);
        }
        self.say_shown();
    }

    /// To a widget that is shown. A client that is too old is said to one that
    /// is not as well: it can be left out then.
    fn say_shown(&mut self) {
        if self.friends_pace.shown || self.friends.status == Status::TooOld {
            self.say_friends();
        }
        if self.achievements_pace.shown || self.achievements.status == Status::TooOld {
            self.say_achievements();
        }
    }

    // What is kept on the disk.

    /// Only `new` things make a new file. The window deletes those of a Player
    /// who signs out, and they must not come back.
    fn save<T: Serialize>(&self, name: &str, new: bool, wait: u64, what: &T) {
        let Some(player) = &self.config.player else {
            return;
        };
        let dir = saved::dir(&self.config.cache, player);
        if new || saved::is_there(&dir, name) {
            saved::write(&dir, name, wait, what);
        }
    }

    fn save_friends(&mut self, new: bool) {
        // Another launch may have read them since.
        self.recall_friends();
        let state = &self.friends;
        let waits = self.friends_pace.firm && state.failure.is_some_and(Failure::passes);
        if state.as_of.is_some() || waits {
            let wait = self.friends_pace.asked_wait(self.timing);
            self.save(FRIENDS_FILE, new, wait, state);
        }
    }

    fn save_achievements(&self, new: bool) {
        let title = self.config.title_id.as_deref();
        if let Some(title) = title.filter(|_| self.achievements.as_of.is_some()) {
            let wait = self.achievements_pace.asked_wait(self.timing);
            self.save(title, new, wait, &self.achievements);
        }
    }

    /// What was kept the last time, to be shown until there is something newer.
    fn recall(&mut self) {
        let Some(key) = self.key() else {
            return;
        };
        // This launch has just begun, so they may have signed in again since.
        memories()
            .retain(|of, memory| *of != key || memory.state.failure != Some(Failure::SignedOut));
        let dir = saved::dir(&self.config.cache, &key.1);
        if let Some((mut state, left)) = saved::read::<FriendsState>(&dir, FRIENDS_FILE) {
            if left == 0 {
                (state.status, state.failure) = (Status::Loading, None);
            }
            let mut pace = Pace::default();
            pace.recall(left, state.as_of, self.timing);
            let memory = FriendsMemory {
                state,
                not_before: pace.not_before,
                firm: pace.firm,
                old_at: pace.old_at,
                ..FriendsMemory::default()
            };
            // Another launch of theirs, which has it, knows better.
            memories().entry(key).or_insert(memory);
        }
        self.recall_friends();
        if self.friends.as_of.is_some() {
            self.new_friends();
            self.say_friends();
        }
        let Some(title) = self.config.title_id.clone() else {
            return;
        };
        if let Some((failure, left)) = saved::read::<Failure>(&dir, WAIT_FILE) {
            if left > 0 {
                self.keep_service_wait(failure, left);
            }
        }
        if let Some((mut state, left)) = saved::read::<AchievementsState>(&dir, &title) {
            if left == 0 {
                (state.status, state.failure) = (Status::Loading, None);
            }
            state.watching = false;
            self.achievements_pace
                .recall(left, state.as_of, self.timing);
            self.achievements = state;
            self.new_achievements();
            self.say_achievements();
        }
    }

    /// The Player has signed out: nothing of theirs stays, here or on the disk.
    fn forget(&mut self) {
        // A list that there cannot be does not begin to ask for them.
        let cannot_be =
            |failure: &Failure| matches!(failure, Failure::ClientTooOld | Failure::NoTitle);
        let friends = self.friends.failure.filter(cannot_be);
        let achievements = self.achievements.failure.filter(cannot_be);
        let failed = Failed::from(Failure::SignedOut);
        self.fail_friends(failed);
        self.fail_achievements(failed);
        if let Some(failure) = friends {
            self.friends.status = failure.status(None);
            self.friends.failure = friends;
        }
        if let Some(failure) = achievements {
            self.achievements.status = failure.status(None);
            self.achievements.failure = achievements;
        }
        self.pictures.forget();
        forget(&self.config.cache, self.config.player.as_deref());
    }

    /// The window signs the Player out. This launch does not begin again with
    /// them: the client can still answer for a moment, and that would be kept.
    fn signed_out(&mut self) {
        self.forget();
        self.share_friends();
        self.config.player = None;
        (self.probe_at, self.watch_at) = (None, None);
        if let Some(mut watch) = self.watch.take() {
            end_child(&mut watch.child);
        }
        self.achievements.watching = false;
        self.say_friends();
        self.say_achievements();
    }

    // Friends.

    fn key(&self) -> Option<Key> {
        Some((self.config.client.clone(), self.config.player.clone()?))
    }

    /// When the widget is shown: what another launch of this Player read.
    fn recall_friends(&mut self) {
        let Some(key) = self.key() else {
            return;
        };
        let Some(memory) = memories().get(&key).cloned() else {
            return;
        };
        let nothing_yet = self.friends.status == Status::Loading;
        if memory.state.as_of > self.friends.as_of || nothing_yet {
            self.friends = memory.state;
            self.friends_pace.old_at = memory.old_at;
        }
        if !memory.asking && memory.not_before > self.friends_pace.not_before {
            self.friends_pace.not_before = memory.not_before;
            self.friends_pace.firm = memory.firm;
        }
    }

    fn refresh_friends(&mut self) {
        if !self.ready(FRIENDS_CAPABILITY) {
            self.probe_again();
        }
        self.friends_pace.hurry(self.timing);
        if let Some(key) = self.key() {
            // The last request may have been another launch's.
            if let Some(memory) = memories().get_mut(&key).filter(|memory| !memory.asking) {
                if !memory.firm {
                    memory.not_before = hurried(memory.not_before, memory.asked_at, self.timing);
                }
                self.friends_pace.not_before = memory.not_before;
                self.friends_pace.firm = memory.firm;
            }
            if self.friends.items.is_empty() && self.friends_pace.is_soon(self.timing) {
                self.friends.status = Status::Loading;
                self.friends.failure = None;
            }
        }
        self.say_friends();
    }

    /// Whether this launch may ask now. If another one of this Player has
    /// just done so, its answer is taken instead, as soon as it is there.
    fn may_ask_friends(&mut self, now: Instant) -> bool {
        let Some(key) = self.key() else {
            return false;
        };
        let mut all = memories();
        let memory = all.entry(key).or_default();
        let Some(at) = memory.not_before.filter(|at| *at > now) else {
            memory.asking = true;
            memory.asked_at = Some(now);
            // Should the other end without an answer, this passes.
            memory.not_before = Some(now + self.timing.answer);
            return true;
        };
        if memory.asking {
            self.friends_pace.not_before = Some(at.min(now + self.timing.seconds(1)));
            return false;
        }
        let memory = memory.clone();
        drop(all);
        self.friends = memory.state;
        self.friends_pace.old_at = memory.old_at;
        self.friends_pace.not_before = Some(at);
        self.friends_pace.firm = memory.firm;
        self.new_friends();
        self.say_friends();
        false
    }

    /// There is a list: its pictures should be there when somebody looks.
    fn new_friends(&mut self) {
        if self.friends.status == Status::Ready {
            self.friends_pace.ahead = false;
        }
        let faces = self.friends.items.iter().filter_map(|f| f.picture.as_ref());
        self.pictures.ahead(faces, FACE_PX);
    }

    fn got_friends(&mut self, result: Result<Value, Failed>) {
        let now = Instant::now();
        let read = result.and_then(|value| {
            let items = entries::<Friend>(&value["friends"]).ok_or(Failure::BadResponse)?;
            Ok((value, items))
        });
        match read {
            Ok((value, items)) => {
                let every = value["refresh_after"]
                    .as_u64()
                    .unwrap_or(0)
                    .max(FRIENDS_MIN);
                self.friends_pace.succeeded(now, self.timing.seconds(every));
                self.friends = FriendsState {
                    status: Status::Ready,
                    failure: None,
                    items,
                    truncated: value["truncated"] == true,
                    as_of: Some(now_unix()),
                    stale: false,
                };
                self.new_friends();
            }
            Err(failed) if failed.failure == Failure::SignedOut => {
                self.forget();
                self.say_achievements();
            }
            Err(failed) => self.fail_friends(failed),
        }
        self.share_friends();
        if self.friends_pace.is_first() {
            self.save_friends(true);
        }
        self.say_friends();
    }

    /// With the other launches of this Player.
    fn share_friends(&self) {
        if let Some(key) = self.key() {
            memories().insert(
                key,
                FriendsMemory {
                    state: self.friends.clone(),
                    asking: false,
                    asked_at: self.friends_pace.asked_at,
                    not_before: self.friends_pace.not_before,
                    firm: self.friends_pace.firm,
                    old_at: self.friends_pace.old_at,
                },
            );
        }
    }

    /// The answer to a running request will not be waited for. Another launch
    /// may ask, but this request counted too.
    fn leave_friends(&mut self) {
        if !self.friends_pace.asking {
            return;
        }
        let Some(key) = self.key() else {
            return;
        };
        if let Some(memory) = memories().get_mut(&key) {
            let wait = self.timing.seconds(FRIENDS_MIN);
            memory.asking = false;
            memory.not_before = self.friends_pace.asked_at.map(|at| at + wait);
            memory.firm = false;
        }
    }

    fn fail_friends(&mut self, failed: Failed) {
        self.friends_pace
            .failed(Instant::now(), failed, self.timing);
        self.friends.status = failed.failure.status(failed.retry_after);
        self.friends.failure = Some(failed.failure);
        if self.friends.status == Status::SignInNeeded {
            self.friends.items.clear();
            self.friends.as_of = None;
        }
    }

    fn say_friends(&mut self) {
        let mut state = self.friends.clone();
        self.finish_state(&self.friends_pace, &mut state.status);
        state.stale = is_stale(&self.friends_pace, state.status, state.as_of);
        (self.updates)(Update::Friends(state));
    }

    fn finish_state(&self, pace: &Pace, status: &mut Status) {
        if let Status::Throttled { retry_after_s } = status {
            *retry_after_s = pace.left(Instant::now(), self.timing);
        }
    }

    // Achievements.

    fn service_wait(&self, now: Instant) -> Option<ServiceWait> {
        let wait = service_waits().get(&self.key()?).copied();
        wait.filter(|wait| wait.until > now)
    }

    fn keep_service_wait(&self, failure: Failure, seconds: u64) {
        let Some(key) = self.key() else {
            return;
        };
        let until = Instant::now() + self.timing.seconds(seconds);
        let mut all = service_waits();
        if all.get(&key).is_none_or(|wait| wait.until < until) {
            all.insert(key, ServiceWait { until, failure });
            drop(all);
            self.save(WAIT_FILE, true, seconds, &failure);
        }
    }

    fn refresh_achievements(&mut self) {
        let has_title = self.config.title_id.is_some();
        if has_title && !self.ready(ACHIEVEMENTS_CAPABILITY) {
            self.probe_again();
        }
        self.achievements_pace.hurry(self.timing);
        let waits = self.service_wait(Instant::now()).is_some();
        if has_title
            && self.config.player.is_some()
            && self.achievements.items.is_empty()
            && !waits
            && self.achievements_pace.is_soon(self.timing)
        {
            self.achievements.status = Status::Loading;
            self.achievements.failure = None;
        }
        self.say_achievements();
    }

    /// Not while a wait is running that another launch, or the watch, was
    /// given. The widget then says so, unless it has a good list.
    fn may_ask_achievements(&mut self, now: Instant) -> bool {
        let Some(wait) = self.service_wait(now) else {
            return true;
        };
        self.achievements_pace.not_before = Some(wait.until);
        self.achievements_pace.firm = true;
        if self.achievements.status != Status::Ready {
            self.achievements.status = wait.failure.status(None);
            self.achievements.failure = Some(wait.failure);
        }
        self.say_achievements();
        false
    }

    /// As [`Worker::new_friends`].
    fn new_achievements(&mut self) {
        if self.achievements.status == Status::Ready {
            self.achievements_pace.ahead = false;
        }
        let icons = self
            .achievements
            .items
            .iter()
            .filter_map(|a| a.icon.as_ref());
        self.pictures.ahead(icons, ICON_PX);
    }

    fn got_achievements(&mut self, result: Result<Value, Failed>) {
        let now = Instant::now();
        let read = result.and_then(|value| {
            let items = entries::<Achievement>(&value["achievements"]);
            Ok((items.ok_or(Failure::BadResponse)?, value))
        });
        match read {
            Ok((items, value)) => {
                let every = self.timing.seconds(ACHIEVEMENTS_EVERY);
                self.achievements_pace.succeeded(now, every);
                let count = |n: &Value| n.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
                self.achievements = AchievementsState {
                    status: Status::Ready,
                    failure: None,
                    items,
                    unlocked: count(&value["unlocked"]),
                    gamerscore: Gamerscore {
                        earned: count(&value["gamerscore"]["earned"]),
                        possible: count(&value["gamerscore"]["possible"]),
                    },
                    truncated: value["truncated"] == true,
                    as_of: Some(now_unix()),
                    stale: false,
                    watching: self.achievements.watching,
                };
                let mut older = false;
                for new in &self.new_unlocks {
                    older |= self.achievements.unlock(new);
                }
                if older && self.unlocked_meanwhile {
                    self.read_achievements_soon();
                }
                // The account answers. A watch that gave up on it can go on.
                if self.watch.is_none() && self.watch_at.is_none() {
                    self.watch_failures = 0;
                    self.watch_at = Some(now);
                }
                self.new_achievements();
                if self.achievements_pace.is_first() {
                    self.save_achievements(true);
                }
            }
            Err(failed) if failed.failure == Failure::SignedOut => {
                self.forget();
                self.share_friends();
                self.say_friends();
            }
            Err(failed) => {
                let throttled = failed.failure == Failure::Throttled;
                let wait = failed.retry_after;
                if let Some(wait) = wait.or(throttled.then_some(THROTTLE_FALLBACK)) {
                    self.keep_service_wait(failed.failure, wait);
                }
                self.fail_achievements(failed);
            }
        }
        self.say_achievements();
    }

    fn fail_achievements(&mut self, failed: Failed) {
        self.achievements_pace
            .failed(Instant::now(), failed, self.timing);
        let state = &mut self.achievements;
        state.status = failed.failure.status(failed.retry_after);
        state.failure = Some(failed.failure);
        if state.status == Status::SignInNeeded {
            *state = AchievementsState {
                status: state.status,
                failure: state.failure,
                watching: state.watching,
                ..AchievementsState::default()
            };
        }
    }

    fn say_achievements(&mut self) {
        let mut state = self.achievements.clone();
        self.finish_state(&self.achievements_pace, &mut state.status);
        state.stale = is_stale(&self.achievements_pace, state.status, state.as_of);
        (self.updates)(Update::Achievements(state));
    }

    // The watch.

    fn start_watch(&mut self) {
        let title = self.config.title_id.clone().unwrap_or_default();
        let watch = ["achievements", "watch", "--json", "--title-id", &title];
        let mut command = self.command(&watch);
        self.watch_number += 1;
        let number = self.watch_number;
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else {
            self.restart_watch();
            return;
        };
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        self.watch = Some(Watch {
            number,
            child,
            stdin,
            stopped: false,
        });
        let messages = self.messages.clone();
        std::thread::spawn(move || {
            if let Some(stdout) = stdout {
                let mut stdout = BufReader::new(stdout);
                let mut line = Vec::new();
                while matches!(
                    (&mut stdout).take(MAX_LINE).read_until(b'\n', &mut line),
                    Ok(n) if n > 0
                ) {
                    let text = String::from_utf8_lossy(&line).into_owned();
                    let _ = messages.send(Message::Watch(number, text));
                    line.clear();
                }
            }
            let _ = messages.send(Message::WatchEnded(number));
        });
    }

    fn restart_watch(&mut self) {
        if self.watch_failures < WATCH_RESTARTS {
            let wait = self.timing.seconds(backoff(self.watch_failures));
            self.watch_failures += 1;
            self.watch_at = Some(Instant::now() + wait);
        }
    }

    /// One line of the watch. Anything unknown is passed over: a newer client
    /// may say more.
    fn watched(&mut self, line: &str) {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match event["event"].as_str().unwrap_or_default() {
            "baseline" | "resumed" => {
                self.watch_failures = 0;
                self.set_watching(true);
            }
            "retrying" => {
                let reason = Failure::parse(event["reason"].as_str().unwrap_or_default());
                // The other reasons are not the service's, and the wait is
                // only the watch's own.
                if matches!(reason, Failure::Throttled | Failure::Unavailable) {
                    let wait = event["in"].as_u64().unwrap_or(THROTTLE_FALLBACK);
                    self.keep_service_wait(reason, wait);
                }
                self.set_watching(false);
            }
            "error" if event["fatal"] != false => {
                self.set_watching(false);
                // It ends on purpose now: starting it again would not help.
                self.watch_failures = WATCH_RESTARTS;
            }
            "stopped" => {
                if let Some(watch) = &mut self.watch {
                    watch.stopped = true;
                }
            }
            "unlocked" => {
                if let Ok(achievement) = serde_json::from_value(event["achievement"].clone()) {
                    self.unlocked(achievement);
                }
            }
            _ => {}
        }
    }

    fn set_watching(&mut self, watching: bool) {
        if self.achievements.watching != watching {
            self.achievements.watching = watching;
            if self.achievements_pace.shown {
                self.say_achievements();
            }
        }
    }

    fn unlocked(&mut self, achievement: Achievement) {
        (self.updates)(Update::Unlocked(AchievementUnlocked {
            achievement: achievement.clone(),
        }));
        // A secret one has its icon only now.
        self.pictures.ahead(achievement.icon.iter(), ICON_PX);
        let is_news = self.achievements.unlock(&achievement);
        self.new_unlocks.push(achievement);
        self.unlocked_meanwhile |= self.achievements_pace.asking;
        if self.achievements.status == Status::Ready {
            self.read_achievements_soon();
        }
        if is_news {
            self.save_achievements(false);
        }
        if self.achievements_pace.shown {
            self.say_achievements();
        }
    }

    /// The list is known to be behind.
    fn read_achievements_soon(&mut self) {
        let pace = &mut self.achievements_pace;
        let soon = self.timing.seconds(ACHIEVEMENTS_MIN);
        let soon = pace.asked_at.map(|at| at + soon);
        pace.not_before = pace.not_before.min(soon);
    }

    fn watch_ended(&mut self, mut watch: Watch) {
        self.set_watching(false);
        // Its output ended, so it is gone or stuck on the way out.
        let end = Instant::now() + Duration::from_secs(1);
        if wait_until(&mut watch.child, end).is_none() {
            end_child(&mut watch.child);
        }
        self.restart_watch();
    }

    /// Let the watch finish: it reads once more and then says so.
    fn stop(&mut self, messages: &mpsc::Receiver<Message>) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.pictures.stop();
        self.leave_friends();
        self.save_friends(false);
        self.save_achievements(false);
        let Some(watch) = &mut self.watch else {
            return;
        };
        watch.stdin = None;
        let end = Instant::now() + self.timing.stop;
        while self.watch.as_ref().is_some_and(|w| !w.stopped) {
            let left = end.saturating_duration_since(Instant::now());
            match messages.recv_timeout(left) {
                Ok(Message::Watch(_, line)) => self.watched(&line),
                Ok(Message::Command(SocialCommand::SignedOut)) => self.signed_out(),
                Ok(Message::WatchEnded(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
        if let Some(mut watch) = self.watch.take() {
            let grace = if watch.stopped { 1000 } else { 100 };
            let end = Instant::now() + Duration::from_millis(grace);
            if wait_until(&mut watch.child, end).is_none() {
                end_child(&mut watch.child);
            }
        }
    }
}

fn is_stale(pace: &Pace, status: Status, as_of: Option<u64>) -> bool {
    let old = pace.old_at.is_some_and(|at| Instant::now() >= at);
    as_of.is_some() && (status != Status::Ready || old)
}

#[cfg(test)]
mod tests;
