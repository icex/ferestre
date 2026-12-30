//! Friends, friend requests, chats and parties of one Player, for the bar's
//! Friends widget and the main window's Friends page.
//!
//! [`People`] runs the client's `social` commands on a worker of its own and
//! tells what there is to draw as one [`View`], as a whole each time. Whom a
//! button is about is always a [`PersonId`], never a place in a list, so that
//! the focus and open pages stay with the person when the rows move. What can
//! be done with a person comes from the view as [`Item`]s: draw them in their
//! order with their words, ask their [`Question`] if they have one, and give
//! them to [`People::press`].
//!
//! Only what [`Command::Show`] names is read again, at the pace the client
//! gives. The friends and the requests are kept on the disk for each Player and
//! shown at once, with their age. Chats, cards, parties and invites are not
//! kept: what people write to each other is not left lying around for a second
//! of waiting.
//!
//! Players who are no friends are found by their name, see [`View::query`]. Xbox
//! is asked only by [`Command::Search`], once for each. What was typed and who
//! was found is not kept either, and goes with [`Command::CloseSearch`].
//!
//! Everything belongs to the Player it was read for. [`People::set_player`]
//! drops all of it at once, also the answers and the presses still on their
//! way.
//!
//! A message is shown as soon as it is entered ([`View::send_text`]), and goes out
//! once. [`View::outbox`] has it until the chat, read again, has it as well. One
//! that did not arrive, or may not have, stays there and is never sent again by
//! itself, and those after it wait. While a chat is open one process of the client
//! serves it and is ready for the next message; an older client is started for
//! each one. Party actions open Xbox's own page, see [`super::super::xbox_page`], and their words say so.
//!
//! No ID gets into a log, an error, an argument or a text to show: the types
//! that hold one do not print it.

mod menu;
mod outbox;
mod session;
mod work;

pub use menu::{Act, Change, Item, Question};
pub use outbox::{Delivery, Outgoing};

use super::{address, now_unix, text, Failure, Status, TIMING};
use super::{pictures, Fetch};
use serde::{Deserialize, Deserializer, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

/// What `account-profiles --json` lists for the `social` commands.
pub const CAPABILITY: &str = "social-v2";
/// And for `social search`, and for `social add-friend`.
const SEARCH_CAPABILITY: &str = "social-search-v1";
const ADD_CAPABILITY: &str = "add-friend-v1";

/// Whom something is about. It lasts for as long as the person has an account.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PersonId(String);

impl TryFrom<String> for PersonId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<PersonId, &'static str> {
        let fits = (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
        fits.then_some(PersonId(id)).ok_or("not a person's ID")
    }
}

impl From<PersonId> for String {
    fn from(id: PersonId) -> String {
        id.0
    }
}

impl fmt::Debug for PersonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PersonId")
    }
}

/// The service's name for a chat, a message, a party or an invite.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Id(String);

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Id")
    }
}

impl Id {
    /// Messages in their order: numbers too long for 64 bits.
    fn order(&self) -> (usize, &str) {
        let digits = self.0.trim_start_matches('0');
        (digits.len(), digits)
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

/// A field Xbox did not give is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    #[serde(rename = "xuid")]
    pub id: PersonId,
    /// With the suffix, as in `QuietMaple#204`. See [`Person::name`].
    #[serde(default, deserialize_with = "text")]
    pub gamertag: Option<String>,
    #[serde(default, deserialize_with = "text")]
    pub plain_gamertag: Option<String>,
    #[serde(default, deserialize_with = "text")]
    pub real_name: Option<String>,
    /// For [`Command::Picture`].
    #[serde(default, deserialize_with = "address")]
    pub picture: Option<String>,
    pub state: Option<Online>,
    #[serde(default, deserialize_with = "text")]
    pub presence: Option<String>,
    pub favorite: Option<bool>,
    pub friend: Option<bool>,
    pub request_received: Option<bool>,
    pub request_sent: Option<bool>,
    pub blocked: Option<bool>,
    pub in_party: Option<bool>,
    pub party: Option<FriendsParty>,
    pub gamerscore: Option<u64>,
}

/// The party somebody is in, as far as the Player may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendsParty {
    pub id: Option<Id>,
    #[serde(default, deserialize_with = "text")]
    pub join: Option<String>,
    pub count: Option<u32>,
}

/// The mark on a person's picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    None,
    Online,
    /// A favourite who is online, and one who is not.
    FavoriteOnline,
    Favorite,
}

impl Person {
    /// Somebody of whom only the name is known.
    fn named(id: PersonId, gamertag: Option<String>) -> Person {
        Person {
            id,
            gamertag,
            plain_gamertag: None,
            real_name: None,
            picture: None,
            state: None,
            presence: None,
            favorite: None,
            friend: None,
            request_received: None,
            request_sent: None,
            blocked: None,
            in_party: None,
            party: None,
            gamerscore: None,
        }
    }

    /// Without what changes: how they are, and what they are to the Player.
    fn only_who(self) -> Person {
        Person {
            plain_gamertag: self.plain_gamertag,
            real_name: self.real_name,
            picture: self.picture,
            ..Person::named(self.id, self.gamertag)
        }
    }

    /// Without the suffix, as a friends list shows it.
    pub fn name(&self) -> &str {
        let whole = self.gamertag.as_deref().or(self.plain_gamertag.as_deref());
        whole.map_or(UNKNOWN_NAME, |tag| tag.split('#').next().unwrap_or(tag))
    }

    /// Such as `#204`. Shown smaller, and only for people who are not friends.
    pub fn suffix(&self) -> Option<&str> {
        let tag = self.gamertag.as_deref()?;
        tag.find('#').map(|at| &tag[at..])
    }

    pub fn is_online(&self) -> bool {
        matches!(self.state, Some(Online::Online | Online::Away))
    }

    /// The second line of a row. A friend whose state is not known is listed
    /// under "Offline". For anybody else that would be a guess.
    pub fn line(&self) -> &str {
        let given = self.presence.as_deref().unwrap_or_default();
        let given = given.strip_suffix(':').unwrap_or(given).trim_end();
        match self.state {
            _ if !given.is_empty() => given,
            Some(Online::Online) => "Online",
            Some(Online::Away) => "Away",
            Some(Online::Offline) => "Offline",
            _ if self.friend == Some(true) => "Offline",
            _ => "",
        }
    }

    pub fn badge(&self) -> Badge {
        match (self.favorite == Some(true), self.is_online()) {
            (true, true) => Badge::FavoriteOnline,
            (true, false) => Badge::Favorite,
            (false, true) => Badge::Online,
            (false, false) => Badge::None,
        }
    }

    /// In a party that friends may come into: the headset at the row's end.
    pub fn has_open_party(&self) -> bool {
        self.in_party == Some(true)
            && self
                .party
                .as_ref()
                .is_some_and(|party| party.join.as_deref() == Some("followed"))
    }

    /// What there is between the Player and somebody who is no friend, or that
    /// they are blocked. Nothing if that is not known.
    pub fn standing(&self) -> &'static str {
        let is = |flag: Option<bool>| flag == Some(true);
        if is(self.blocked) {
            "Blocked"
        } else if is(self.friend) {
            ""
        } else if is(self.request_received) {
            "Wants to be friends"
        } else if is(self.request_sent) {
            REQUEST_SENT
        } else {
            ""
        }
    }

    /// Of no friend it is not known where they are.
    fn leave_friends(&mut self) {
        (self.friend, self.favorite) = (Some(false), Some(false));
        (self.state, self.presence) = (None, None);
        (self.in_party, self.party) = (None, None);
    }

    /// A name that is newer than this one. Without another name nothing changes.
    fn take_name(&mut self, newer: &Person) {
        if newer.gamertag.is_some() && newer.gamertag != self.gamertag {
            self.gamertag.clone_from(&newer.gamertag);
            self.plain_gamertag.clone_from(&newer.plain_gamertag);
        }
        if newer.picture.is_some() {
            self.picture.clone_from(&newer.picture);
        }
    }

    /// Takes in what was not known about them.
    fn fill_in(&mut self, found: &Person) {
        for (known, new) in [
            (&mut self.friend, found.friend),
            (&mut self.favorite, found.favorite),
            (&mut self.request_received, found.request_received),
            (&mut self.request_sent, found.request_sent),
            (&mut self.blocked, found.blocked),
        ] {
            *known = known.or(new);
        }
        if self.picture.is_none() {
            self.picture.clone_from(&found.picture);
        }
    }

    /// As in the address of their page.
    fn page_name(&self) -> Option<String> {
        let tag = self.plain_gamertag.as_ref().or(self.gamertag.as_ref())?;
        Some(tag.replace('#', ""))
    }

    fn matches(&self, search: &str) -> bool {
        [&self.gamertag, &self.plain_gamertag, &self.real_name]
            .into_iter()
            .flatten()
            .any(|name| name.to_lowercase().contains(search))
    }
}

const UNKNOWN_NAME: &str = "Unknown name";
const REQUEST_SENT: &str = "Friend request sent";

/// One list, and what became of reading it. `items` stay through a failure,
/// which `status` and `failure` then describe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Listing<T> {
    pub status: Status,
    pub failure: Option<Failure>,
    pub items: Vec<T>,
    /// When `items` were read, in seconds since 1970. `None`: never.
    pub as_of: Option<u64>,
    /// `items` are older than they should be: say how old.
    pub stale: bool,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            status: Status::default(),
            failure: None,
            items: Vec::new(),
            as_of: None,
            stale: false,
        }
    }
}

impl<T> Listing<T> {
    /// Why it is not fresh, in a sentence without its full stop.
    pub fn message(&self) -> Option<&'static str> {
        self.failure.map(Failure::message)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: Option<Id>,
    /// Who else is in it.
    #[serde(default)]
    pub people: Vec<PersonId>,
    /// `false` for a group, which the client cannot open.
    pub one_to_one: bool,
    pub unread: bool,
    pub muted: bool,
    /// From somebody the Player does not know.
    pub from_stranger: bool,
    pub last: Option<Message>,
}

impl Conversation {
    /// Whom [`Command::OpenChat`] opens it with.
    pub fn person(&self) -> Option<&PersonId> {
        self.people.first().filter(|_| self.one_to_one)
    }

    /// What was last said, on one line.
    pub fn preview(&self) -> String {
        let Some(last) = &self.last else {
            return String::new();
        };
        let said = last.words().replace('\n', " ");
        if last.mine {
            format!("You: {said}")
        } else {
            said
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: Option<Id>,
    /// RFC 3339.
    #[serde(default, deserialize_with = "text")]
    pub at: Option<String>,
    /// The Player wrote it.
    #[serde(default)]
    pub mine: bool,
    /// `None` for the Player's own.
    pub sender: Option<PersonId>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub parts: Vec<Piece>,
}

impl Message {
    /// All of it as text. What the client cannot give has a word for it.
    pub fn words(&self) -> String {
        if self.deleted {
            return "Message deleted".into();
        }
        let parts: Vec<&str> = self.parts.iter().map(Piece::words).collect();
        parts.join("\n")
    }

    /// Whether Xbox itself wrote it.
    pub fn is_from_xbox(&self) -> bool {
        self.sender.as_ref().is_some_and(|sender| sender.0 == "0")
    }
}

/// A part of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    pub kind: Kind,
    #[serde(default, deserialize_with = "lines")]
    pub text: Option<String>,
    /// The Player's safety settings hide it.
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Text,
    Link,
    Mention,
    Button,
    Picture,
    Voice,
    Post,
    Game,
    Code,
    #[serde(other)]
    Unknown,
}

impl Piece {
    pub fn words(&self) -> &str {
        if self.hidden {
            return "Hidden by your safety settings";
        }
        if let Some(text) = &self.text {
            return text;
        }
        match self.kind {
            Kind::Picture => "Picture",
            Kind::Voice => "Voice message",
            Kind::Post => "Shared post",
            Kind::Game => "Game",
            Kind::Code => "Code to redeem",
            Kind::Link => "Link",
            Kind::Text | Kind::Mention | Kind::Button | Kind::Unknown => {
                "Something Ferestre can't show"
            }
        }
    }
}

/// The longest text of a message that is kept.
const MAX_MESSAGE: usize = 10_000;

/// A text of several lines.
fn lines<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    let text = Option::<String>::deserialize(from)?;
    Ok(text.and_then(|text| lines_of(&text)))
}

fn lines_of(text: &str) -> Option<String> {
    let text: String = text.chars().take(MAX_MESSAGE).collect();
    let is_blank = |line: &str| line.trim().is_empty();
    let lines: Vec<String> = text
        .lines()
        .map(|line| super::clean_line(line, MAX_MESSAGE))
        .collect();
    let text = lines.join("\n").trim().to_string();
    (!is_blank(&text)).then_some(text)
}

/// The open chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub person: PersonId,
    /// `items` has the oldest message first. None, and `Ready`: nobody has
    /// written yet.
    pub messages: Listing<Message>,
    /// [`Command::OlderMessages`] can get more.
    pub has_older: bool,
    pub loading_older: bool,
    /// The newest message that is not the Player's is unread. Send
    /// [`Command::MarkRead`] once it is on the screen.
    pub unread: bool,
}

/// The open card. The rest of the person comes from [`View::person`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub person: PersonId,
    pub status: Status,
    pub failure: Option<Failure>,
    pub about: About,
    pub recent_games: Vec<RecentGame>,
    /// Why there are none. Many people hide theirs ([`Failure::Forbidden`]).
    pub games_failure: Option<Failure>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    #[serde(deserialize_with = "lines")]
    pub bio: Option<String>,
    #[serde(deserialize_with = "text")]
    pub location: Option<String>,
    pub friends: Option<u64>,
    pub followers: Option<u64>,
    pub following: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentGame {
    #[serde(deserialize_with = "text")]
    pub name: Option<String>,
    #[serde(deserialize_with = "address")]
    pub picture: Option<String>,
    /// RFC 3339.
    #[serde(deserialize_with = "text")]
    pub last_played: Option<String>,
    pub achievements: Option<GameProgress>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameProgress {
    pub unlocked: Option<u64>,
    pub total: Option<u64>,
    pub gamerscore: Option<u64>,
    pub possible_gamerscore: Option<u64>,
    pub percent: Option<u64>,
}

/// A party the Player is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Party {
    pub id: Option<Id>,
    /// The Player's own.
    #[serde(default)]
    pub mine: bool,
    pub owner: Option<PersonId>,
    #[serde(default, deserialize_with = "text")]
    pub joinability: Option<String>,
    pub count: Option<u32>,
    #[serde(default)]
    pub members: Vec<Member>,
}

impl Party {
    pub fn joinable(&self) -> Option<&'static str> {
        match self.joinability.as_deref() {
            Some("followedByMembers") => Some("Joinable"),
            Some("inviteOnly") => Some("Invite only"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// The Player, who has no `person`.
    #[serde(default)]
    pub mine: bool,
    #[serde(rename = "xuid")]
    pub person: Option<PersonId>,
}

/// Somebody waits for the Player in a party.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub id: Option<Id>,
    #[serde(rename = "xuid")]
    pub person: PersonId,
    #[serde(default, deserialize_with = "text")]
    pub gamertag: Option<String>,
    /// RFC 3339.
    #[serde(default, deserialize_with = "text")]
    pub at: Option<String>,
    #[serde(default, deserialize_with = "text")]
    pub expires: Option<String>,
}

/// A name to look for at Xbox, from [`View::query`]. It is bound to the Player
/// who was on the screen, and does not print what was typed.
#[derive(Clone, PartialEq, Eq)]
pub struct Query {
    epoch: u64,
    text: String,
}

impl fmt::Debug for Query {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Query")
    }
}

/// What a search for players came to.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub query: Query,
    /// In the service's order, friends among them. Ask [`View::person`] for how
    /// they are by now.
    pub found: Listing<Person>,
}

/// Whether the client has the `social` commands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Support {
    /// Not known yet.
    #[default]
    Asking,
    Ready,
    /// It has not. The bar leaves its widget out then.
    TooOld,
    /// It could not be asked, or there is no Player. The lists say so too.
    Trouble(Failure),
}

/// Everything there is to draw.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    #[serde(skip)]
    epoch: u64,
    pub support: Support,
    /// The Player's own name.
    pub player: Option<String>,
    /// See [`View::sections`] for their order.
    pub friends: Listing<Person>,
    /// How many wait, also before `requests` were read.
    pub requests_received: Option<u32>,
    pub requests: Listing<Person>,
    /// The newest first, those of strangers after the others.
    pub chats: Listing<Conversation>,
    pub parties: Listing<Party>,
    /// `None`: not known.
    pub in_party: Option<bool>,
    pub invites: Listing<Invite>,
    pub chat: Option<Chat>,
    #[serde(skip)]
    pub messaging: bool,
    /// The Player's messages in the open chat that its `messages` do not have
    /// yet. They stand after those, in this order.
    #[serde(skip)]
    pub outbox: Vec<Outgoing>,
    pub card: Option<Card>,
    /// The client can look for players, and send a friend request.
    #[serde(skip)]
    pub can_search: bool,
    #[serde(skip)]
    pub can_add: bool,
    /// The last [`Command::Search`].
    #[serde(skip)]
    pub search: Option<Search>,
    /// Something is being done with them, and nothing else is until that is
    /// over. [`View::menu`] leaves it out already.
    pub busy: BTreeSet<PersonId>,
    /// Xbox's page was opened for this Player before.
    pub page_known: bool,
    /// People who may be in neither list, friends or requests.
    pub others: BTreeMap<PersonId, Person>,
}

/// Friends under one heading.
#[derive(Debug, Clone, PartialEq)]
pub struct Section<'a> {
    /// Such as `Online (3)`.
    pub title: String,
    pub people: Vec<&'a Person>,
}

impl View {
    /// The friends as the list shows them: online before offline, in each the
    /// favourites first, then by name. With something to search for, one
    /// section with those it fits, empty if there are none.
    pub fn sections(&self, search: &str) -> Vec<Section<'_>> {
        let search = search.trim().to_lowercase();
        let mut people: Vec<&Person> = self
            .friends
            .items
            .iter()
            .filter(|person| person.matches(&search) || search.is_empty())
            .collect();
        people.sort_by_cached_key(|person| {
            (
                !person.is_online(),
                person.favorite != Some(true),
                person.name().to_lowercase(),
                person.id.clone(),
            )
        });
        let section = |title: &str, people: Vec<_>| Section {
            title: format!("{title} ({})", people.len()),
            people,
        };
        if !search.is_empty() {
            return vec![section("Friends", people)];
        }
        let (online, offline): (Vec<_>, Vec<_>) =
            people.into_iter().partition(|person| person.is_online());
        [("Online", online), ("Offline", offline)]
            .into_iter()
            .filter(|(_, people)| !people.is_empty())
            .map(|(title, people)| section(title, people))
            .collect()
    }

    /// Whatever is known about somebody.
    pub fn person(&self, id: &PersonId) -> Option<&Person> {
        let lists = self.friends.items.iter().chain(&self.requests.items);
        let found = self.search.iter().flat_map(|search| &search.found.items);
        lists
            .chain(self.others.values())
            .chain(found)
            .find(|person| person.id == *id)
    }

    /// This text as something to look for at Xbox, unless the client cannot do
    /// that or the text is none that finds anybody: one letter, or one that the
    /// client does not take.
    pub fn query(&self, text: &str) -> Option<Query> {
        let text = text.trim();
        let fits = (2..=64).contains(&text.chars().count()) && !text.chars().any(char::is_control);
        (fits && self.can_search && self.support == Support::Ready).then(|| Query {
            epoch: self.epoch,
            text: text.into(),
        })
    }

    /// Somebody's name, or that it is not known.
    pub fn name(&self, id: &PersonId) -> &str {
        if id.0 == "0" {
            return "Xbox";
        }
        self.person(id).map_or(UNKNOWN_NAME, Person::name)
    }

    pub fn chat_name(&self, chat: &Conversation) -> &str {
        chat.person().map_or("Group chat", |id| self.name(id))
    }

    pub fn party_name(&self, party: &Party) -> String {
        match &party.owner {
            Some(owner) if !party.mine => format!("{}'s party", self.name(owner)),
            _ => "Your party".into(),
        }
    }

    /// For the number on Chats.
    pub fn unread_chats(&self) -> usize {
        self.chats.items.iter().filter(|chat| chat.unread).count()
    }

    /// A title and a line for a list that was read and has nothing in it.
    pub fn nothing(part: Part) -> [&'static str; 2] {
        match part {
            Part::Friends => ["No friends yet", "People you add on Xbox show up here."],
            Part::Requests => ["No new requests", "Friend requests you get show up here."],
            Part::Chats => ["No chats yet", "Chats on Xbox show up here."],
            Part::Chat => ["No messages yet", "What you two write shows up here."],
            Part::Parties => ["You are in no party", "Parties run on Xbox's own page."],
            Part::Invites => ["No invites", "Invites to a party show up here."],
        }
    }
}

/// What a view can show, and so have read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Part {
    Friends,
    Requests,
    Chats,
    /// The messages of the chat that is open.
    Chat,
    Parties,
    Invites,
}

/// A single submission bound to the Player and recipient who were on screen.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    epoch: u64,
    key: u64,
    peer: PersonId,
    text: String,
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Draft")
    }
}

/// Why Xbox would not take this text as a message, for whoever is typing it.
/// An empty one is no mistake, although it cannot be sent either.
pub fn text_problem(text: &str) -> Option<&'static str> {
    let is_odd = |c: char| c.is_control() && !matches!(c, '\t' | '\n' | '\r');
    if text.chars().count() > 256 {
        Some("Messages can have up to 256 characters")
    } else if text.chars().any(is_odd) {
        Some("Messages cannot have control characters")
    } else {
        None
    }
}

impl View {
    pub fn can_write(&self, id: &PersonId) -> bool {
        self.messaging && id.0 != "0" && self.person(id).and_then(|p| p.blocked) != Some(true)
    }

    /// Whether a message to them can go out now, and not only at some time.
    pub fn takes_text(&self, id: &PersonId) -> bool {
        !self.busy.contains(id)
            && self.support == Support::Ready
            && self.can_write(id)
            && self.chat.as_ref().is_some_and(|chat| chat.person == *id)
    }

    pub fn send_text(&self, id: &PersonId, text: &str) -> Option<Command> {
        if !self.takes_text(id) || text.trim().is_empty() || text_problem(text).is_some() {
            return None;
        }
        Some(Command::SendText(Draft {
            epoch: self.epoch,
            key: outbox::new_key(),
            peer: id.clone(),
            text: text.to_owned(),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    SendText(Draft),
    /// One of [`View::outbox`] that is stuck, by its key: once more, and then
    /// those that only waited for it. Only when somebody pressed a button that
    /// says so.
    SendAgain(u64),
    /// The same, and it is dropped. Its text goes back into the field.
    TakeBack(u64),
    /// All that is on the screen now. Nothing: the view is hidden.
    Show(Vec<Part>),
    /// "Try again". A wait that Xbox asked for goes on.
    Refresh,
    /// [`View::chat`] is this one from now on.
    OpenChat(PersonId),
    CloseChat,
    OlderMessages,
    /// The newest message of the open chat was on the screen.
    MarkRead,
    /// [`View::card`] is this one's from now on.
    OpenCard(PersonId),
    CloseCard,
    /// [`View::search`] is this one from now on. For one that failed: tries
    /// again, unless Xbox asked for a wait that is not over.
    Search(Query),
    /// The text is another one by now, or none.
    CloseSearch,
    /// A person's or a game's `picture`, from the disk or its host. Answered
    /// with [`News::Picture`].
    Picture {
        url: String,
        px: u32,
    },
    /// Those on the screen now whom [`View::person`] does not know, from the
    /// top. They are looked up before the others.
    Names(Vec<PersonId>),
}

/// What a press came to, for a short message on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub person: Option<PersonId>,
    /// It was done as asked.
    pub good: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum News {
    /// In place of the one before.
    View(Arc<View>),
    Notice(Notice),
    /// `None`: there is none to show. One that comes after all is told again.
    Picture {
        url: String,
        path: Option<PathBuf>,
    },
}

/// Something for [`People::take`].
#[derive(Debug, Clone)]
pub struct Update {
    epoch: u64,
    news: News,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The Xodus client's program.
    pub client: PathBuf,
    /// The Player's profile at the client.
    pub player: Option<String>,
    /// Ferestre's cache folder, for the lists and the pictures.
    pub cache: PathBuf,
    /// Ferestre's state folder, for the storage of Xbox's page.
    pub state: PathBuf,
    /// For texts, such as `en-US`. `None`: the session's.
    pub language: Option<String>,
    /// Read the friends once before anybody looks.
    pub ahead: bool,
}

/// The worker of one view. Dropping it stops the worker without waiting; a
/// change that was sent is still made, and a message that the client has still
/// goes out.
pub struct People {
    messages: mpsc::Sender<work::Message>,
    /// Goes up with each change of the Player.
    epoch: Cell<u64>,
    player: RefCell<Option<String>>,
}

impl People {
    /// `updates` is called on the worker's thread. It should only pass the
    /// update on to the thread that draws, and that one gives it to
    /// [`People::take`].
    pub fn start(
        config: Config,
        updates: impl FnMut(Update) + Send + 'static,
    ) -> std::io::Result<People> {
        let tools = work::Tools {
            timing: TIMING,
            fetch: pictures::fetch,
            open: super::super::xbox_page::open,
        };
        Self::start_with(config, tools, Box::new(updates))
    }

    fn start_with(
        config: Config,
        tools: work::Tools,
        updates: Box<dyn FnMut(Update) + Send>,
    ) -> std::io::Result<People> {
        let (messages, received) = mpsc::channel();
        let player = RefCell::new(config.player.clone());
        let worker = work::Worker::new(config, tools, updates, messages.clone());
        std::thread::Builder::new()
            .name("people".into())
            .spawn(move || worker.run(&received))?;
        Ok(People {
            messages,
            epoch: Cell::new(0),
            player,
        })
    }

    /// Never blocks.
    pub fn send(&self, command: Command) {
        self.tell(work::What::Command(command));
    }

    /// Does what an item says, after its question was answered with yes. One
    /// from before the Player changed does nothing. Never blocks.
    ///
    /// For [`Act::ViewChat`] and [`Act::ViewProfile`] the view also goes to
    /// the page that shows it.
    pub fn press(&self, item: &Item) {
        if item.epoch != self.epoch.get() {
            return;
        }
        self.tell(match (item.act, item.person.clone()) {
            (Act::ViewChat, Some(id)) => work::What::Command(Command::OpenChat(id)),
            (Act::ViewProfile, Some(id)) => work::What::Command(Command::OpenCard(id)),
            (Act::Change(change), Some(id)) => work::What::Change(change, id),
            (Act::OnXbox, person) => work::What::OpenPage(person),
            (_, None) => return,
        });
    }

    /// Shows another Player, or with `None` nobody. Nothing of the one before
    /// comes out of [`People::take`] after this, and nothing of theirs stays
    /// but the lists on the disk, and in the worker the names that were looked
    /// up, for when they are shown again. What is shown stays shown; an open
    /// chat and an open card are closed.
    pub fn set_player(&self, player: Option<String>) {
        if *self.player.borrow() == player {
            return;
        }
        self.player.replace(player.clone());
        self.epoch.set(self.epoch.get() + 1);
        self.tell(work::What::Player(player));
    }

    /// This Player signs out, or without one it may be anybody. What is on the
    /// disk for the one shown goes as well, the pictures included. For another
    /// one the window has done that with [`super::forget`].
    pub fn signed_out(&self, player: Option<&str>) {
        self.tell(work::What::Forget(player.map(str::to_string)));
        let shown = self.player.borrow().clone();
        if shown.is_some_and(|shown| player.is_none_or(|player| player == shown)) {
            self.tell(work::What::SignedOut);
            self.set_player(None);
        }
    }

    /// What an update says, unless it is about an earlier Player.
    pub fn take(&self, update: Update) -> Option<News> {
        (update.epoch == self.epoch.get()).then_some(update.news)
    }

    fn tell(&self, what: work::What) {
        let epoch = self.epoch.get();
        let _ = self.messages.send(work::Message { epoch, what });
    }
}

impl Drop for People {
    fn drop(&mut self) {
        self.tell(work::What::Stop);
    }
}

#[cfg(test)]
mod tests;
