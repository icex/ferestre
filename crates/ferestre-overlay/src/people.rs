//! The Friends widget with a client that can do more than list them: friends,
//! requests, chats, cards and parties, as pages of one widget.
//!
//! What there is to show and what can be done with somebody comes from
//! [`ferestre_core::bar::social::people`]. A page is made into [`What`]s, each
//! with a [`Key`] that says whom or what it is about. When there is news, what
//! stayed the same keeps its place in the widget tree and with it the focus, so
//! that a press is never about somebody who only moved there.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use ferestre_core::bar::social::people::{
    Act as Deed, Badge, Command, Conversation, Id, Item, Listing, Message, Notice, Outgoing, Part,
    Person, PersonId, Support, View,
};
use ferestre_core::bar::social::{Failure, Status};
use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::draw::{icon, Icon};
use crate::keyboard::ERASE;
use crate::nav;
use crate::pictures::{Pictures, Place};
use crate::state::Request;
use crate::widgets::{
    action, ago, clear, column, icon_button, label, message, name, row, wrapped, Act, Acts,
    MAX_ROWS,
};

/// How long a sentence stays, and one that says what went wrong.
const SAID: Duration = Duration::from_secs(5);
const SAID_TROUBLE: Duration = Duration::from_secs(12);
/// Until the page is laid out again.
const LAID_OUT: Duration = Duration::from_millis(30);
/// Messages of one person within this many seconds have one time over them.
const TOGETHER: i64 = 5 * 60;
/// This near the top of a chat, in pixels, the page before it is read.
const NEAR_TOP: f64 = 60.0;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Page {
    Friends,
    Chats,
    Requests,
    Party,
    Chat(PersonId),
    Card(PersonId),
}

const OLDER: Key = Key::Only("older");

/// What an entry is about.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    /// There is one like it on a page.
    Only(&'static str),
    Person(PersonId),
    Invite(PersonId),
    /// With its number on the page if it has no name.
    Chat(Option<Id>, usize),
    Message(Option<Id>, usize),
    /// One that the chat does not have yet.
    Outgoing(u64),
    Time(Option<Id>, usize),
    Game(usize),
}

#[derive(Clone, Debug, PartialEq)]
enum Face {
    Of {
        name: String,
        picture: Option<String>,
        badge: Badge,
    },
    Sign(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
enum To {
    Page(Page),
    Item(Item),
}

/// A line of a list that can be pressed.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    face: Face,
    name: String,
    /// Smaller, behind the name.
    after: String,
    line: String,
    /// Has something new in it.
    new: bool,
    /// At its end: an age or a number, and signs.
    end: String,
    signs: Vec<&'static str>,
    /// Buttons of their own after it.
    buttons: Vec<Item>,
    to: To,
    /// Whose menu it has.
    person: Option<PersonId>,
    /// For a screen reader.
    spoken: String,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    Heading(String),
    Note(String),
    /// In place of a list.
    Nothing {
        sign: &'static str,
        title: String,
        text: String,
        again: bool,
    },
    Row(Row),
    /// One that waits, with the button that answers it.
    Invite(Row, Item),
    /// When the messages after it were written.
    Time(String, bool),
    Message {
        words: String,
        mine: bool,
        /// Not what somebody wrote, but about it.
        quiet: bool,
        spoken: String,
    },
    /// Of the Player, and the chat does not have it yet.
    Outgoing {
        words: String,
        /// How it goes. Empty once Xbox has it.
        note: String,
        /// If it waits for somebody to say what to do.
        stuck: Option<u64>,
    },
    Older {
        loading: bool,
    },
    About {
        face: Face,
        name: String,
        after: String,
        lines: Vec<String>,
        bio: String,
    },
    Item(Item),
    Line,
    Game {
        name: String,
        line: String,
        picture: Option<String>,
    },
    /// The Player, in a party.
    Own(String, String),
    More(usize),
}

type Entry = (Key, What);

// From the model to the entries.

fn face(person: &Person) -> Face {
    Face::Of {
        name: person.name().into(),
        picture: person.picture.clone(),
        badge: person.badge(),
    }
}

/// The suffix is for people one does not know.
fn after(person: &Person) -> String {
    let is_friend = person.friend == Some(true);
    let suffix = person.suffix().filter(|_| !is_friend).unwrap_or_default();
    let real = person.real_name.as_deref().unwrap_or_default();
    [suffix, real].join(" ").trim().into()
}

fn badge_words(badge: Badge) -> &'static str {
    match badge {
        Badge::None => "",
        Badge::Online => "online",
        Badge::FavoriteOnline => "favorite, online",
        Badge::Favorite => "favorite",
    }
}

fn spoken(parts: &[&str]) -> String {
    let parts: Vec<_> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    parts.join(", ")
}

fn person_row(view: &View, person: &Person) -> Row {
    let mut signs = Vec::new();
    if person.has_open_party() {
        signs.push("headset");
    }
    if view.busy.contains(&person.id) {
        signs.push("waiting");
    }
    let after = after(person);
    let party = if person.has_open_party() {
        "in a party you can join"
    } else {
        ""
    };
    Row {
        spoken: spoken(&[
            person.name(),
            &after,
            badge_words(person.badge()),
            person.line(),
            party,
        ]),
        face: face(person),
        name: person.name().into(),
        after,
        line: person.line().into(),
        new: false,
        end: String::new(),
        signs,
        buttons: Vec::new(),
        to: To::Page(Page::Chat(person.id.clone())),
        person: Some(person.id.clone()),
    }
}

/// A line that leads to another page.
fn way(sign: &'static str, title: &str, line: &str, number: Option<u32>, to: Page) -> Row {
    let number = number.filter(|number| *number > 0);
    let number = number.map_or(String::new(), |number| number.to_string());
    Row {
        spoken: spoken(&[title, line, &number]),
        face: Face::Sign(sign),
        name: title.into(),
        after: String::new(),
        line: line.into(),
        new: !number.is_empty(),
        end: number,
        signs: vec!["chevron"],
        buttons: Vec::new(),
        to: To::Page(to),
        person: None,
    }
}

/// Why a list has nothing in it.
fn nothing<T>(list: &Listing<T>, part: Part, sign: &'static str) -> What {
    let plain = |sign, title: &str, text: String, again| What::Nothing {
        sign,
        title: title.into(),
        text,
        again,
    };
    let why = list.message().unwrap_or("Something went wrong");
    let why = why.trim_end_matches('.');
    match list.status {
        Status::Ready => {
            let [title, text] = View::nothing(part);
            plain(sign, title, text.into(), false)
        }
        Status::Loading => plain("waiting", "Loading…", String::new(), false),
        Status::Offline => {
            let text = "It is tried again while this is open.";
            plain("offline", why, text.into(), true)
        }
        Status::Throttled { retry_after_s } => {
            let text = match retry_after_s.div_ceil(60) {
                0 | 1 => "It is tried again within a minute.".into(),
                minutes => format!("It is tried again in about {minutes} minutes."),
            };
            plain("waiting", why, text, false)
        }
        Status::SignInNeeded => plain("account", why, String::new(), true),
        Status::Refused | Status::TooOld => plain("warning", why, String::new(), true),
    }
}

/// Over a list that is not from now.
fn note<T>(list: &Listing<T>) -> Option<Entry> {
    if list.items.is_empty() || (list.failure.is_none() && !list.stale) {
        return None;
    }
    let why = list.message().unwrap_or("Not up to date");
    let when = list.as_of.map_or(String::new(), |at| {
        format!(" · from {}", ago(at).trim_start_matches("just "))
    });
    let text = format!("{}{when}", why.trim_end_matches('.'));
    Some((Key::Only("note"), What::Note(text)))
}

fn friends(view: &View, search: &str, most: usize) -> Vec<Entry> {
    let mut all = Vec::new();
    let searching = !search.trim().is_empty();
    if !searching {
        for invite in &view.invites.items {
            let name = view.name(&invite.person);
            let row = Row {
                spoken: spoken(&[name, "invited you to a party"]),
                face: view.person(&invite.person).map_or(
                    Face::Of {
                        name: name.into(),
                        picture: None,
                        badge: Badge::None,
                    },
                    face,
                ),
                name: name.into(),
                after: String::new(),
                line: "Invited you to a party".into(),
                new: false,
                end: String::new(),
                signs: Vec::new(),
                buttons: Vec::new(),
                to: To::Page(Page::Chat(invite.person.clone())),
                person: Some(invite.person.clone()),
            };
            let what = What::Invite(row, view.invite_button(invite));
            all.push((Key::Invite(invite.person.clone()), what));
        }
        if let Some(party) = view.parties.items.first() {
            let row = way(
                "headset",
                &view.party_name(party),
                &party_line(party),
                None,
                Page::Party,
            );
            all.push((Key::Only("party"), What::Row(row)));
        }
        if view.friends.as_of.is_some() || view.requests_received.is_some() {
            let number = view.requests_received;
            let row = way("add", "Friend requests", "", number, Page::Requests);
            all.push((Key::Only("requests"), What::Row(row)));
        }
    }
    all.extend(sections(view, search, most));
    all
}

/// The friends alone, as they are shown over the game too.
fn sections(view: &View, search: &str, most: usize) -> Vec<Entry> {
    let list = &view.friends;
    if list.items.is_empty() {
        let what = nothing(list, Part::Friends, "friends");
        return vec![(Key::Only("nothing"), what)];
    }
    let mut all: Vec<_> = note(list).into_iter().collect();
    let mut left = most;
    let mut count = 0;
    for section in view.sections(search) {
        count += section.people.len();
        if section.people.is_empty() {
            let what = What::Nothing {
                sign: "search",
                title: format!("No results for \"{}\"", search.trim()),
                text: "This looks through your friends.".into(),
                again: false,
            };
            all.push((Key::Only("nothing"), what));
            continue;
        }
        if left == 0 {
            continue;
        }
        let key = match section.title.split(' ').next() {
            Some("Online") => "online",
            Some("Offline") => "offline",
            _ => "found",
        };
        all.push((Key::Only(key), What::Heading(section.title)));
        for person in section.people.iter().take(left) {
            let what = What::Row(person_row(view, person));
            all.push((Key::Person(person.id.clone()), what));
        }
        left = left.saturating_sub(section.people.len());
    }
    if count > most {
        all.push((Key::Only("more"), What::More(count - most)));
    }
    all
}

fn party_line(party: &ferestre_core::bar::social::people::Party) -> String {
    let count = party.count.or(u32::try_from(party.members.len()).ok());
    let people = match count {
        Some(1) => "1 person".into(),
        Some(count) => format!("{count} people"),
        None => String::new(),
    };
    let parts = [people.as_str(), party.joinable().unwrap_or_default()];
    let parts: Vec<_> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join(" · ")
}

fn requests(view: &View) -> Vec<Entry> {
    let list = &view.requests;
    if list.items.is_empty() {
        let what = nothing(list, Part::Requests, "add");
        return vec![(Key::Only("nothing"), what)];
    }
    let people = list.items.iter().map(|person| {
        let mut row = person_row(view, person);
        // Who that is comes before what they write.
        row.to = To::Page(Page::Card(person.id.clone()));
        row.buttons = view.request_buttons(&person.id);
        let line = "Wants to be friends".to_string();
        row.spoken = spoken(&[&row.name, &row.after, &line]);
        row.line = line;
        (Key::Person(person.id.clone()), What::Row(row))
    });
    note(list).into_iter().chain(people).collect()
}

fn party(view: &View) -> Vec<Entry> {
    let Some(party) = view.parties.items.first() else {
        let what = nothing(&view.parties, Part::Parties, "headset");
        return vec![(Key::Only("nothing"), what)];
    };
    let mut all: Vec<_> = note(&view.parties).into_iter().collect();
    for (at, member) in party.members.iter().enumerate() {
        let role = |is_owner: bool| if is_owner { "Party owner" } else { "" };
        let entry = match &member.person {
            Some(id) => {
                let known = view.person(id);
                let is_owner = party.owner.as_ref() == Some(id);
                let line = known.map_or("", Person::line);
                let line = if is_owner { role(true) } else { line };
                let (name, after) = (view.name(id), known.map_or(String::new(), after));
                let face = known.map_or(
                    Face::Of {
                        name: name.into(),
                        picture: None,
                        badge: Badge::None,
                    },
                    face,
                );
                let row = Row {
                    spoken: spoken(&[name, &after, line]),
                    face,
                    name: name.into(),
                    after,
                    line: line.into(),
                    new: false,
                    end: String::new(),
                    signs: Vec::new(),
                    buttons: Vec::new(),
                    to: To::Page(Page::Card(id.clone())),
                    person: Some(id.clone()),
                };
                (Key::Person(id.clone()), What::Row(row))
            }
            None => {
                let name = view.player.clone().unwrap_or_else(|| "You".into());
                let line = spoken(&["You", role(party.mine)]);
                (Key::Game(at), What::Own(name, line))
            }
        };
        all.push(entry);
    }
    all.push((Key::Only("line"), What::Line));
    let text = "Talking, leaving and who may join are on Xbox's own page.";
    all.push((Key::Only("about"), What::Note(text.into())));
    all.push((Key::Only("page"), What::Item(view.page_button())));
    all
}

fn chats(view: &View, most: usize) -> Vec<Entry> {
    let list = &view.chats;
    if list.items.is_empty() {
        return vec![(Key::Only("nothing"), nothing(list, Part::Chats, "chat"))];
    }
    let mut all: Vec<_> = note(list).into_iter().collect();
    let mut strangers = false;
    for (at, chat) in list.items.iter().take(most).enumerate() {
        if chat.from_stranger && !strangers {
            strangers = true;
            let text = "From people you don't know".to_string();
            all.push((Key::Only("strangers"), What::Heading(text)));
        }
        let key = Key::Chat(chat.id.clone(), if chat.id.is_some() { 0 } else { at });
        all.push((key, What::Row(chat_row(view, chat))));
    }
    if list.items.len() > most {
        all.push((Key::Only("more"), What::More(list.items.len() - most)));
    }
    all
}

fn chat_row(view: &View, chat: &Conversation) -> Row {
    let name = view.chat_name(chat);
    let id = chat.person();
    let known = id.and_then(|id| view.person(id));
    let line = chat.preview();
    let at = chat.last.as_ref().and_then(|last| last.at.as_deref());
    let end = at.and_then(moment).map_or(String::new(), |at| age(&at));
    Row {
        spoken: spoken(&[
            name,
            if chat.unread { "unread" } else { "" },
            &line,
            if chat.muted { "muted" } else { "" },
        ]),
        face: match known {
            Some(person) => face(person),
            None if id.is_none() => Face::Sign("friends"),
            None => Face::Of {
                name: name.into(),
                picture: None,
                badge: Badge::None,
            },
        },
        name: name.into(),
        after: known.map_or(String::new(), after),
        line,
        new: chat.unread,
        end,
        signs: if chat.muted {
            vec!["muted"]
        } else {
            Vec::new()
        },
        buttons: Vec::new(),
        to: match id {
            Some(id) => To::Page(Page::Chat(id.clone())),
            None => To::Item(view.page_button()),
        },
        person: id.cloned(),
    }
}

/// The open chat, if it is this one's already.
fn messages<'a>(view: &'a View, id: &PersonId) -> Option<&'a Listing<Message>> {
    let chat = view.chat.as_ref().filter(|chat| chat.person == *id)?;
    Some(&chat.messages)
}

fn chat(view: &View, id: &PersonId) -> Vec<Entry> {
    let none = Listing::default();
    let list = messages(view, id).unwrap_or(&none);
    let mut outbox = Vec::new();
    if view.chat.as_ref().is_some_and(|chat| chat.person == *id) {
        outbox.extend(view.outbox.iter().map(outgoing));
    }
    let mut all = Vec::new();
    if list.items.is_empty() {
        let is_well = matches!(list.status, Status::Ready | Status::Loading);
        if outbox.is_empty() || !is_well {
            all.push((Key::Only("nothing"), nothing(list, Part::Chat, "chat")));
        }
        all.extend(outbox);
        return all;
    }
    if let Some(chat) = view.chat.as_ref().filter(|chat| chat.has_older) {
        let loading = chat.loading_older;
        all.push((OLDER, What::Older { loading }));
    }
    let mut before: Option<(&Message, i64)> = None;
    for (at, message) in list.items.iter().enumerate() {
        let nth = if message.id.is_some() { 0 } else { at };
        let when = message.at.as_deref().and_then(moment);
        let seconds = when.as_ref().map_or(0, glib::DateTime::to_unix);
        let together = before.is_some_and(|(before, then)| {
            before.sender == message.sender
                && before.mine == message.mine
                && seconds - then <= TOGETHER
        });
        let time = when.map_or(String::new(), |when| clock(&when));
        if !together && !time.is_empty() {
            let what = What::Time(time.clone(), message.mine);
            all.push((Key::Time(message.id.clone(), nth), what));
        }
        before = Some((message, seconds));
        let words = message.words();
        let who = if message.mine {
            "You"
        } else if message.is_from_xbox() {
            "Xbox"
        } else {
            view.name(id)
        };
        let is_written = |piece: &ferestre_core::bar::social::people::Piece| {
            piece.text.is_some() && !piece.hidden
        };
        let what = What::Message {
            spoken: spoken(&[who, &words, &time]),
            mine: message.mine,
            quiet: message.deleted || !message.parts.iter().any(is_written),
            words,
        };
        all.push((Key::Message(message.id.clone(), nth), what));
    }
    all.extend(outbox);
    // Where the newest ones are, which is what is looked at.
    all.extend(note(list));
    all
}

fn outgoing(own: &Outgoing) -> Entry {
    let what = What::Outgoing {
        words: own.text().into(),
        note: own.note(),
        stuck: own.is_stuck().then(|| own.key()),
    };
    (Key::Outgoing(own.key()), what)
}

fn card(view: &View, id: &PersonId) -> Vec<Entry> {
    let known = view.person(id);
    let card = view.card.as_ref().filter(|card| card.person == *id);
    let mut lines = Vec::new();
    let mut bio = String::new();
    if let Some(person) = known {
        lines.push(person.line().to_string());
        let tag = [
            (person.blocked, "Blocked"),
            (person.favorite, "Favorite"),
            (person.friend, "Friend"),
            (person.request_received, "Wants to be friends"),
            (person.request_sent, "Friend request sent"),
        ];
        let tag = tag.iter().find(|(is, _)| *is == Some(true));
        let score = person
            .gamerscore
            .map(|score| format!("{} Gamerscore", grouped(score)));
        let facts = [tag.map(|(_, tag)| tag.to_string()), score];
        let facts: Vec<_> = facts.into_iter().flatten().collect();
        lines.push(facts.join(" · "));
    }
    if let Some(card) = card {
        let about = &card.about;
        let numbers = [
            (about.friends, "friends"),
            (about.followers, "followers"),
            (about.following, "following"),
        ];
        let numbers: Vec<_> = numbers
            .iter()
            .filter_map(|(number, what)| Some(format!("{} {what}", grouped((*number)?))))
            .collect();
        lines.push(numbers.join(" · "));
        lines.extend(about.location.clone());
        bio = about.bio.clone().unwrap_or_default();
    }
    lines.retain(|line| !line.is_empty());
    let mut all = vec![(
        Key::Only("about"),
        What::About {
            face: known.map_or(
                Face::Of {
                    name: view.name(id).into(),
                    picture: None,
                    badge: Badge::None,
                },
                face,
            ),
            name: view.name(id).into(),
            after: known.map_or(String::new(), after),
            lines,
            bio,
        },
    )];
    const LINES: [&str; 6] = ["l1", "l2", "l3", "l4", "l5", "l6"];
    for (group, line) in view.card_menu(id).into_iter().zip(LINES) {
        all.push((Key::Only(line), What::Line));
        for item in group {
            all.push((Key::Only(item.label), What::Item(item)));
        }
    }
    let status = card.map_or(Status::Loading, |card| card.status);
    match (status, card) {
        (Status::Ready, Some(card)) => {
            let heading = What::Heading("Recently played".into());
            all.push((Key::Only("played"), heading));
            for (at, game) in card.recent_games.iter().enumerate() {
                all.push((Key::Game(at), recent(game)));
            }
            if card.recent_games.is_empty() {
                let text = match card.games_failure {
                    None => "Nothing yet",
                    Some(Failure::Forbidden) => "Not shared with you",
                    Some(failure) => failure.message(),
                };
                all.push((Key::Only("no games"), What::Note(text.into())));
            }
        }
        (Status::Loading, _) | (_, None) => {
            all.push((Key::Only("no games"), What::Note("Loading…".into())));
        }
        (_, Some(card)) => {
            let why = card
                .failure
                .map_or("Something went wrong", Failure::message);
            let what = What::Nothing {
                sign: "warning",
                title: why.trim_end_matches('.').into(),
                text: String::new(),
                again: true,
            };
            all.push((Key::Only("no games"), what));
        }
    }
    all
}

fn recent(game: &ferestre_core::bar::social::people::RecentGame) -> What {
    let done = game.achievements.as_ref().and_then(|done| {
        let total = done.total.filter(|total| *total > 0)?;
        Some(format!(
            "{} of {total} achievements",
            done.unlocked.unwrap_or(0)
        ))
    });
    let when = game.last_played.as_deref().and_then(moment);
    let when = when.map(|when| day(&when));
    let parts: Vec<_> = [when, done].into_iter().flatten().collect();
    What::Game {
        name: game.name.clone().unwrap_or_else(|| "A game".into()),
        line: parts.join(" · "),
        picture: game.picture.clone(),
    }
}

/// With a comma after each three digits.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn moment(text: &str) -> Option<glib::DateTime> {
    glib::DateTime::from_iso8601(text, Some(&glib::TimeZone::utc()))
        .and_then(|at| at.to_local())
        .ok()
}

fn age(at: &glib::DateTime) -> String {
    let now = glib::DateTime::now_local().map_or(0, |now| now.to_unix());
    let seconds = now - at.to_unix();
    match (seconds / 86400, seconds / 3600, seconds / 60) {
        (days @ 365.., _, _) => format!("{}y", days / 365),
        (days @ 30.., _, _) => format!("{}mo", days / 30),
        (days @ 1.., _, _) => format!("{days}d"),
        (_, hours @ 1.., _) => format!("{hours}h"),
        (_, _, minutes @ 1..) => format!("{minutes}m"),
        _ => "now".into(),
    }
}

fn format(at: &glib::DateTime, how: &str) -> String {
    at.format(how).map(String::from).unwrap_or_default()
}

/// The time today, else with the day, and with the year if it is another one.
fn clock(at: &glib::DateTime) -> String {
    let now = glib::DateTime::now_local();
    let same = |how| {
        now.as_ref()
            .is_ok_and(|now| format(now, how) == format(at, how))
    };
    if same("%F") {
        format(at, "%H:%M")
    } else if same("%Y") {
        format(at, "%-d %b, %H:%M")
    } else {
        format(at, "%-d %b %Y, %H:%M")
    }
}

fn day(at: &glib::DateTime) -> String {
    let now = glib::DateTime::now_local();
    match now {
        Ok(now) if format(&now, "%F") == format(at, "%F") => "Today".into(),
        Ok(now) if format(&now, "%Y") == format(at, "%Y") => format(at, "%-d %b"),
        _ => format(at, "%-d %b %Y"),
    }
}

/// Whether there is something to draw. Without a client for it Friends is left
/// out, and without a Player [`crate::widgets::Friends`] says so.
pub fn is_for(view: &View) -> bool {
    !matches!(
        view.support,
        Support::TooOld | Support::Trouble(Failure::NoPlayer)
    )
}

// The widget.

/// Who can see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    No,
    /// Over the game, where nobody can use it: only the friends.
    Pinned,
    Open,
}

/// The entry with the focus, and which of its parts has it.
type Focus = (Key, usize);

struct Open {
    page: Page,
    /// Where the player was when they went on from it.
    focus: Option<Focus>,
}

impl From<Page> for Open {
    fn from(page: Page) -> Self {
        Open { page, focus: None }
    }
}

struct Shown {
    key: Key,
    what: What,
    widget: gtk::Widget,
}

/// Over the page: a menu, or a question.
enum Over {
    Menu {
        person: PersonId,
        items: Vec<Vec<Item>>,
    },
    Question,
}

/// What the model was last told.
#[derive(Default)]
struct Told {
    chat: Option<PersonId>,
    card: Option<PersonId>,
    parts: Vec<Part>,
    names: Vec<PersonId>,
}

pub struct People {
    own: Weak<Self>,
    pub root: gtk::Overlay,
    acts: Acts,
    pictures: Rc<Pictures>,
    view: RefCell<Arc<View>>,
    /// Never empty. The first is Friends or Chats.
    stack: RefCell<Vec<Open>>,
    seen: Cell<Seen>,
    told: RefCell<Told>,
    body: gtk::Box,
    // Over the two lists.
    lists: gtk::Box,
    own_row: gtk::Box,
    own_face: gtk::Box,
    own_name: gtk::Label,
    own_line: gtk::Label,
    search: gtk::Entry,
    tabs: gtk::Box,
    friends_tab: gtk::Button,
    chats_tab: gtk::Button,
    unread: gtk::Label,
    // Over any other page.
    head: gtk::Box,
    back: gtk::Button,
    head_face: gtk::Button,
    head_name: gtk::Label,
    head_after: gtk::Label,
    head_line: gtk::Label,
    party: gtk::Button,
    more: gtk::Button,
    scroll: gtk::ScrolledWindow,
    list: gtk::Box,
    shown: RefCell<Vec<Shown>>,
    foot: gtk::Box,
    composer: Rc<ferestre_composer::Composer>,
    /// Rows a list shows before it says how many more there are.
    most: Cell<usize>,
    layer: gtk::Box,
    over: RefCell<Option<Over>>,
    /// What had the focus before something came over the page.
    under: RefCell<Option<gtk::Widget>>,
    said: gtk::Label,
    /// Counts the sentences, so that one's time does not end the next one.
    said_round: Cell<u32>,
    /// Until this is known the bar stays open: it may have to say why not.
    opening: Cell<bool>,
    /// The end of the chat is on the screen, and stays there.
    at_end: Cell<bool>,
    /// The height of the page the last time, to stay at the same message when
    /// older ones come before it.
    height: Cell<f64>,
    grows_up: Cell<bool>,
    /// The entry with the focus has to be on the screen after the next layout.
    follow: Cell<bool>,
    /// The on-screen keyboard is editing a Friends text field.
    typing: Cell<bool>,
}

fn sign_button(what: &str, sign: &'static str) -> (gtk::Button, Icon) {
    let (button, icon) = icon_button(what, sign, 20);
    button.add_css_class("sign");
    button.set_valign(gtk::Align::Center);
    (button, icon)
}

fn names() -> (gtk::Box, gtk::Label, gtk::Label, gtk::Label) {
    let text = column(1);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let line = row(6);
    let (name, after, about) = (label("", "strong"), label("", "note"), label("", "quiet"));
    line.append(&name);
    line.append(&after);
    text.append(&line);
    text.append(&about);
    (text, name, after, about)
}

fn label_of(widget: &gtk::Widget) -> Option<glib::GString> {
    widget.downcast_ref::<gtk::Button>()?.label()
}

fn set_text(label: &gtk::Label, text: &str) {
    if label.label() != text {
        label.set_label(text);
    }
    label.set_visible(!text.is_empty());
}

impl People {
    pub fn new(acts: &Acts, pictures: &Rc<Pictures>) -> Rc<Self> {
        let root = gtk::Overlay::new();
        let body = column(0);
        root.set_child(Some(&body));

        let lists = column(0);
        let own_row = row(12);
        own_row.add_css_class("own");
        let own_face = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let (text, own_name, _, own_line) = names();
        let (page, _) = sign_button("Open Xbox.com", "outside");
        own_row.append(&own_face);
        own_row.append(&text);
        own_row.append(&page);
        lists.append(&own_row);
        let field = row(8);
        field.add_css_class("field");
        field.append(&icon("search", 18).area);
        let search = gtk::Entry::builder()
            .placeholder_text("Search friends")
            .has_frame(false)
            .hexpand(true)
            .build();
        name(&search, "Search friends");
        field.append(&search);
        lists.append(&field);
        let tabs = row(0);
        tabs.set_homogeneous(true);
        tabs.add_css_class("pages");
        let friends_tab = gtk::Button::builder().label("Friends").build();
        let unread = label("", "count");
        let chats_tab = {
            let face = row(6);
            face.set_halign(gtk::Align::Center);
            let text = label("Chats", "plain");
            text.set_ellipsize(gtk::pango::EllipsizeMode::None);
            face.append(&text);
            unread.set_ellipsize(gtk::pango::EllipsizeMode::None);
            unread.set_xalign(0.5);
            unread.set_valign(gtk::Align::Center);
            face.append(&unread);
            gtk::Button::builder().child(&face).build()
        };
        for tab in [&friends_tab, &chats_tab] {
            // Its words are all there is to say about it.
            tab.add_css_class("entry");
            tabs.append(tab);
        }
        lists.append(&tabs);
        body.append(&lists);

        let head = row(8);
        head.add_css_class("page-head");
        let (back, _) = sign_button("Back", "back");
        let head_face = gtk::Button::builder()
            .css_classes(["face-button"])
            .valign(gtk::Align::Center)
            .build();
        name(&head_face, "View profile");
        let (text, head_name, head_after, head_line) = names();
        let (party, _) = sign_button("Invite to party", "headset");
        let (more, _) = sign_button("More options", "dots");
        head.append(&back);
        head.append(&head_face);
        head.append(&text);
        head.append(&party);
        head.append(&more);
        body.append(&head);
        body.append(&gtk::Box::builder().css_classes(["line"]).build());

        let list = column(0);
        list.add_css_class("entries");
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .focusable(false)
            .build();
        body.append(&scroll);
        let foot = column(0);
        foot.add_css_class("foot");
        let composer = ferestre_composer::Composer::new();
        composer.send.add_css_class("action");
        composer.send.add_css_class("main");
        composer.entry.add_css_class("field");
        foot.append(&composer.root);
        body.append(&foot);

        let layer = column(0);
        layer.add_css_class("shade");
        layer.set_visible(false);
        root.add_overlay(&layer);
        let said = wrapped("", "said");
        said.set_accessible_role(gtk::AccessibleRole::Alert);
        said.set_valign(gtk::Align::End);
        said.set_can_target(false);
        said.set_visible(false);
        root.add_overlay(&said);

        let people = Rc::new_cyclic(|own| People {
            own: own.clone(),
            root,
            acts: acts.clone(),
            pictures: pictures.clone(),
            view: RefCell::default(),
            stack: RefCell::new(vec![Page::Friends.into()]),
            seen: Cell::new(Seen::No),
            told: RefCell::default(),
            body,
            lists,
            own_row,
            own_face,
            own_name,
            own_line,
            search,
            tabs,
            friends_tab,
            chats_tab,
            unread,
            head,
            back,
            head_face,
            head_name,
            head_after,
            head_line,
            party,
            more,
            scroll,
            list,
            shown: RefCell::default(),
            foot,
            composer,
            most: Cell::new(MAX_ROWS),
            layer,
            over: RefCell::default(),
            under: RefCell::default(),
            said,
            said_round: Cell::new(0),
            opening: Cell::new(false),
            at_end: Cell::new(true),
            height: Cell::new(0.0),
            grows_up: Cell::new(false),
            follow: Cell::new(false),
            typing: Cell::new(false),
        });
        people.connect(&page);
        people
    }

    fn connect(&self, page: &gtk::Button) {
        self.on(page, |people| {
            let item = people.view().page_button();
            people.take(&item);
        });
        self.on(&self.friends_tab, |people| people.turn(Page::Friends));
        self.on(&self.chats_tab, |people| people.turn(Page::Chats));
        self.on(&self.back, |people| {
            people.back();
        });
        self.on(&self.head_face, |people| {
            if let Page::Chat(id) = people.page() {
                people.go(Page::Card(id));
            }
        });
        self.on(&self.party, |people| {
            if let Some(item) = people.party_item() {
                people.take(&item);
            }
        });
        self.on(&self.more, |people| {
            people.open_menu();
        });
        self.on(&self.composer.send, |people| {
            if let Some(command) = people.composer.submit(&people.view()) {
                // Whoever writes sees it, wherever they were reading.
                people.at_end.set(true);
                people.send(command);
            }
        });
        let own = self.own.clone();
        self.search.connect_changed(move |_| {
            if let Some(people) = own.upgrade() {
                people.most.set(MAX_ROWS);
                people.draw();
                people.scroll.vadjustment().set_value(0.0);
            }
        });
        let own = self.own.clone();
        self.search.connect_activate(move |_| {
            if let Some(people) = own.upgrade() {
                people.enter();
            }
        });
        let adjustment = self.scroll.vadjustment();
        let own = self.own.clone();
        adjustment.connect_changed(move |at| {
            if let Some(people) = own.upgrade() {
                people.laid_out(at);
            }
        });
        let own = self.own.clone();
        adjustment.connect_value_changed(move |at| {
            if let Some(people) = own.upgrade() {
                people.scrolled(at);
            }
        });
        let click = gtk::GestureClick::new();
        let own = self.own.clone();
        click.connect_pressed(move |click, _, x, y| {
            let Some(people) = own.upgrade() else { return };
            let on = people.layer.pick(x, y, gtk::PickFlags::DEFAULT);
            if on.as_ref() == Some(people.layer.upcast_ref()) {
                click.set_state(gtk::EventSequenceState::Claimed);
                people.close_over();
            }
        });
        self.layer.add_controller(click);
    }

    fn on(&self, button: &gtk::Button, act: impl Fn(&People) + 'static) {
        let own = self.own.clone();
        button.connect_clicked(move |_| {
            if let Some(people) = own.upgrade() {
                act(&people);
            }
        });
    }

    fn view(&self) -> Arc<View> {
        self.view.borrow().clone()
    }

    fn page(&self) -> Page {
        let stack = self.stack.borrow();
        stack.last().map_or(Page::Friends, |open| open.page.clone())
    }

    fn send(&self, command: Command) {
        (self.acts)(Act::Request(Request::People(command)));
    }

    /// For another Player, or another game: nothing of the last one stays.
    pub fn reset(&self) {
        self.composer.reset();
        self.view.take();
        self.stack.replace(vec![Page::Friends.into()]);
        {
            // The model has closed them.
            let mut told = self.told.borrow_mut();
            (told.chat, told.card) = (None, None);
            told.names.clear();
        }
        self.opening.set(false);
        self.drop_over();
        self.hush();
        for shown in self.shown.take() {
            self.list.remove(&shown.widget);
        }
        clear(&self.own_face);
        self.head_face.set_child(gtk::Widget::NONE);
        for text in [
            &self.own_name,
            &self.own_line,
            &self.head_name,
            &self.head_after,
            &self.head_line,
        ] {
            text.set_label("");
        }
        self.search.set_text("");
    }

    /// Who can see it now. Only what they see is read again.
    pub fn watch(&self, seen: Seen) {
        let before = self.seen.replace(seen);
        if before != seen && seen != Seen::Open {
            self.drop_over();
        }
        self.tell();
    }

    fn tell(&self) {
        let stack = self.stack.borrow();
        let chat = stack.iter().find_map(|open| match &open.page {
            Page::Chat(id) => Some(id.clone()),
            _ => None,
        });
        let card = stack.iter().find_map(|open| match &open.page {
            Page::Card(id) => Some(id.clone()),
            _ => None,
        });
        drop(stack);
        let parts = match (self.seen.get(), self.page()) {
            (Seen::No, _) => Vec::new(),
            (Seen::Pinned, _) => vec![Part::Friends],
            // The chats for the number on them.
            (_, Page::Friends) => vec![
                Part::Friends,
                Part::Requests,
                Part::Parties,
                Part::Invites,
                Part::Chats,
            ],
            (_, Page::Chats) => vec![Part::Chats, Part::Parties],
            (_, Page::Requests) => vec![Part::Requests, Part::Parties],
            (_, Page::Party) => vec![Part::Parties, Part::Friends],
            (_, Page::Chat(_)) => vec![Part::Chats, Part::Chat, Part::Parties],
            (_, Page::Card(_)) => vec![Part::Friends, Part::Parties],
        };
        let mut commands = Vec::new();
        {
            let mut told = self.told.borrow_mut();
            if told.chat != chat {
                commands.push(chat.clone().map_or(Command::CloseChat, Command::OpenChat));
                told.chat = chat;
            }
            if told.card != card {
                commands.push(card.clone().map_or(Command::CloseCard, Command::OpenCard));
                told.card = card;
            }
            if told.parts != parts {
                commands.push(Command::Show(parts.clone()));
                told.parts = parts;
            }
        }
        for command in commands {
            self.send(command);
        }
    }

    // Drawing.

    pub fn render(&self, view: &Arc<View>, seen: Seen) {
        if self.seen.replace(seen) != seen && seen != Seen::Open {
            self.drop_over();
        }
        self.view.replace(view.clone());
        self.draw();
        self.renew_menu();
    }

    fn entries(&self, view: &View) -> Vec<Entry> {
        let most = self.most.get();
        if self.seen.get() != Seen::Open {
            return sections(view, "", MAX_ROWS);
        }
        match self.page() {
            Page::Friends => friends(view, &self.search.text(), most),
            Page::Chats => chats(view, most),
            Page::Requests => requests(view),
            Page::Party => party(view),
            Page::Chat(id) => chat(view, &id),
            Page::Card(id) => card(view, &id),
        }
    }

    fn draw(&self) {
        let view = self.view();
        self.draw_heads(&view);
        let entries = self.entries(&view);
        self.show(entries);
        self.settle();
    }

    fn draw_heads(&self, view: &View) {
        let page = self.page();
        let is_open = self.seen.get() == Seen::Open;
        let is_list = matches!(page, Page::Friends | Page::Chats);
        self.lists.set_visible(is_open && is_list);
        self.head.set_visible(is_open && !is_list);
        let had_focus = self
            .focus()
            .is_some_and(|focus| focus.is_ancestor(&self.head) || focus.is_ancestor(&self.foot));
        if is_list {
            // Room for what is found.
            let searching =
                page == Page::Friends && (self.typing.get() || !self.search.text().is_empty());
            self.own_row.set_visible(!searching);
            self.tabs.set_visible(!searching);
            if let Some(field) = self.search.parent() {
                field.set_visible(page == Page::Friends);
            }
            let name_ = view.player.as_deref().unwrap_or_default();
            if self.own_name.label() != name_ || self.own_face.first_child().is_none() {
                clear(&self.own_face);
                self.own_face.append(&self.face(
                    &Face::Of {
                        name: name_.into(),
                        picture: None,
                        badge: Badge::None,
                    },
                    Place::Face,
                ));
            }
            set_text(&self.own_name, name_);
            let friends = &view.friends.items;
            let online = friends.iter().filter(|friend| friend.is_online()).count();
            let line = match friends.len() {
                0 => String::new(),
                all => format!("{online} of {all} friends online"),
            };
            set_text(&self.own_line, &line);
            let unread = view.unread_chats();
            set_text(
                &self.unread,
                &if unread > 0 {
                    unread.to_string()
                } else {
                    String::new()
                },
            );
            name(
                &self.chats_tab,
                &if unread > 0 {
                    format!("Chats, {unread} unread")
                } else {
                    "Chats".into()
                },
            );
            name(&self.friends_tab, "Friends");
            for (tab, of) in [
                (&self.friends_tab, Page::Friends),
                (&self.chats_tab, Page::Chats),
            ] {
                if page == of {
                    tab.add_css_class("on");
                } else {
                    tab.remove_css_class("on");
                }
            }
        }
        let person = match &page {
            Page::Chat(id) => Some(id),
            _ => None,
        };
        let (title, after_, line) = match &page {
            Page::Requests => ("Friend requests".into(), String::new(), String::new()),
            Page::Party => {
                let party = view.parties.items.first();
                let title = party.map_or("Party".into(), |party| view.party_name(party));
                (
                    title,
                    String::new(),
                    party.map_or(String::new(), party_line),
                )
            }
            Page::Card(_) => ("Profile".into(), String::new(), String::new()),
            Page::Chat(id) => {
                let known = view.person(id);
                let line = known.map_or(String::new(), |person| person.line().into());
                (
                    view.name(id).into(),
                    known.map_or(String::new(), after),
                    line,
                )
            }
            Page::Friends | Page::Chats => Default::default(),
        };
        set_text(&self.head_name, &title);
        set_text(&self.head_after, &after_);
        set_text(&self.head_line, &line);
        self.head_face.set_visible(person.is_some());
        if let Some(id) = person {
            let of = view.person(id).map_or(
                Face::Of {
                    name: title,
                    picture: None,
                    badge: Badge::None,
                },
                face,
            );
            self.head_face.set_child(Some(&self.face(&of, Place::Face)));
        }
        let party = self.party_item();
        self.party.set_visible(party.is_some());
        if let Some(item) = party {
            name(&self.party, item.label);
        }
        let has_menu = person.is_some_and(|id| !self.menu_of(view, id).is_empty());
        self.more.set_visible(has_menu);
        if let Some(id) = person {
            self.composer.draw(view, id);
        }
        self.foot
            .set_visible(is_open && person.is_some() && self.composer.root.get_visible());
        if had_focus && self.focus().is_none_or(|focus| !focus.is_mapped()) {
            self.back.grab_focus();
        }
    }

    /// The most likely thing to do about a party with whom the chat is.
    fn party_item(&self) -> Option<Item> {
        let Page::Chat(id) = self.page() else {
            return None;
        };
        let items = self.view().menu(&id).into_iter().flatten();
        let mut about = items.filter(|item| item.act == Deed::OnXbox);
        about.find(|item| item.label.contains("party"))
    }

    /// Without what the page itself is.
    fn menu_of(&self, view: &View, id: &PersonId) -> Vec<Vec<Item>> {
        let page = self.page();
        let is_here = |item: &Item| match item.act {
            Deed::ViewChat => page == Page::Chat(id.clone()),
            Deed::ViewProfile => page == Page::Card(id.clone()),
            _ => false,
        };
        let groups = view.menu(id).into_iter();
        groups
            .map(|group| group.into_iter().filter(|item| !is_here(item)).collect())
            .filter(|group: &Vec<_>| !group.is_empty())
            .collect()
    }

    /// Puts these in place of what was shown. What is the same stays.
    fn show(&self, entries: Vec<Entry>) {
        let focus = self.focused();
        let at = focus.as_ref().and_then(|(key, _)| {
            let shown = self.shown.borrow();
            shown.iter().position(|shown| shown.key == *key)
        });
        if focus.as_ref().is_some_and(|(key, _)| self.is_in_sight(key)) {
            self.follow.set(true);
        }
        let first = |shown: &[Shown]| {
            let messages = shown.iter().map(|shown| &shown.key);
            let mut messages = messages.filter(|key| matches!(key, Key::Message(..)));
            messages.next().cloned()
        };
        let first_before = first(&self.shown.borrow());
        let mut seen = HashSet::new();
        let entries: Vec<_> = entries
            .into_iter()
            .filter(|(key, _)| seen.insert(key.clone()))
            .collect();
        let mut old = HashMap::new();
        for shown in self.shown.take() {
            if seen.contains(&shown.key) {
                old.insert(shown.key.clone(), shown);
            } else {
                self.list.remove(&shown.widget);
            }
        }
        let mut last: Option<gtk::Widget> = None;
        let mut now = Vec::with_capacity(entries.len());
        for (key, what) in entries {
            let widget = match old.remove(&key) {
                Some(shown) if shown.what == what => {
                    if shown.widget.prev_sibling() != last {
                        self.list.reorder_child_after(&shown.widget, last.as_ref());
                    }
                    shown.widget
                }
                changed => {
                    let widget = self.widget(&what);
                    self.list.insert_child_after(&widget, last.as_ref());
                    if let Some(changed) = changed {
                        self.list.remove(&changed.widget);
                    }
                    widget
                }
            };
            last = Some(widget.clone());
            now.push(Shown { key, what, widget });
        }
        let first_now = first(&now);
        self.grows_up
            .set(first_before.is_some() && first_before != first_now);
        self.shown.replace(now);
        if self.grows_up.get() && focus.as_ref().is_some_and(|(key, _)| *key == OLDER) {
            // On from there, to the newest of those that came.
            let shown = self.shown.borrow();
            let keys = shown.iter().map(|shown| &shown.key);
            let new = keys.take_while(|key| Some(*key) != first_before.as_ref());
            let last = new
                .filter(|key| matches!(key, Key::Message(..)))
                .last()
                .cloned();
            drop(shown);
            if last.is_some_and(|last| self.focus_on(&(last, 0))) {
                self.follow.set(true);
                return;
            }
        }
        let (Some(focus), None) = (focus, self.focused()) else {
            return;
        };
        if self.focus_on(&focus) {
            return;
        }
        // It is gone. The next one gets the focus, and none of its buttons, and
        // nothing that changes something: the press that is on its way was not
        // for them.
        let shown = self.shown.borrow();
        let from = at.unwrap_or(0).min(shown.len());
        let (before, after) = shown.split_at(from);
        let next = after.iter().chain(before.iter().rev());
        let next = next
            .filter(|shown| !matches!(&shown.what, What::Item(item) if item.is_change()))
            .filter_map(|shown| nav::focusable(&shown.widget).into_iter().next())
            .next();
        drop(shown);
        match next {
            Some(widget) => widget.grab_focus(),
            None => self.back.grab_focus(),
        };
    }

    fn focus(&self) -> Option<gtk::Widget> {
        let window = self.root.root().and_downcast::<gtk::Window>()?;
        GtkWindowExt::focus(&window)
    }

    fn focused(&self) -> Option<Focus> {
        let focus = self.focus()?;
        let shown = self.shown.borrow();
        let shown = shown
            .iter()
            .find(|shown| focus == shown.widget || focus.is_ancestor(&shown.widget))?;
        let parts = nav::focusable(&shown.widget);
        let part = parts.iter().position(|part| *part == focus).unwrap_or(0);
        Some((shown.key.clone(), part))
    }

    fn focus_on(&self, (key, part): &Focus) -> bool {
        let parts = {
            let shown = self.shown.borrow();
            let shown = shown.iter().find(|shown| shown.key == *key);
            shown.map_or(Vec::new(), |shown| nav::focusable(&shown.widget))
        };
        let widget = parts.get(*part).or(parts.first());
        widget.is_some_and(|widget| widget.grab_focus())
    }

    fn place_of(&self, key: &Key) -> Option<(f64, f64)> {
        let shown = self.shown.borrow();
        let shown = shown.iter().find(|shown| shown.key == *key)?;
        let bounds = shown.widget.compute_bounds(&self.list)?;
        let top = f64::from(bounds.y());
        Some((top, top + f64::from(bounds.height())))
    }

    fn is_in_sight(&self, key: &Key) -> bool {
        let at = self.scroll.vadjustment();
        self.place_of(key)
            .is_some_and(|(top, bottom)| bottom > at.value() && top < at.value() + at.page_size())
    }

    /// Once the page has been laid out again.
    fn settle(&self) {
        let own = self.own.clone();
        glib::timeout_add_local_once(LAID_OUT, move || {
            let Some(people) = own.upgrade() else { return };
            let at = people.scroll.vadjustment();
            if people.follow.take() && !(people.at_end.get() && people.is_chat()) {
                if let Some((key, _)) = people.focused() {
                    if let Some((top, bottom)) = people.place_of(&key) {
                        at.clamp_page(top, bottom);
                    }
                }
            }
            people.mind_chat(&at);
            people.tell_names();
        });
    }

    /// Whose names are missing on the screen: they are looked up first.
    fn tell_names(&self) {
        if self.seen.get() != Seen::Open {
            return;
        }
        let view = self.view();
        let names: Vec<_> = {
            let shown = self.shown.borrow();
            let nameless = shown.iter().filter_map(|shown| match &shown.what {
                What::Row(Row {
                    person: Some(id), ..
                }) => view.person(id).is_none().then_some((&shown.key, id)),
                _ => None,
            });
            let in_sight = nameless.filter(|(key, _)| self.is_in_sight(key));
            in_sight.map(|(_, id)| id.clone()).collect()
        };
        if self.told.borrow().names != names {
            self.told.borrow_mut().names.clone_from(&names);
            self.send(Command::Names(names));
        }
    }

    fn is_chat(&self) -> bool {
        matches!(self.page(), Page::Chat(_))
    }

    /// The height of the page or of what is seen of it has changed. GTK is
    /// laying it out just then, and would not see a new place.
    fn laid_out(&self, at: &gtk::Adjustment) {
        let grown = at.upper() - self.height.replace(at.upper());
        let grown = if self.grows_up.get() && grown > 0.0 {
            self.grows_up.set(false);
            grown
        } else {
            0.0
        };
        if !self.is_chat() || (grown == 0.0 && !self.at_end.get()) {
            return;
        }
        let (own, at) = (self.own.clone(), at.clone());
        glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
            if let Some(people) = own.upgrade().filter(|people| people.is_chat()) {
                at.set_value(if people.at_end.get() {
                    at.upper() - at.page_size()
                } else {
                    at.value() + grown
                });
            }
            glib::ControlFlow::Break
        });
    }

    fn scrolled(&self, at: &gtk::Adjustment) {
        self.tell_names();
        if !self.is_chat() {
            return;
        }
        self.at_end
            .set(at.value() + at.page_size() >= at.upper() - 8.0);
        let can_scroll = at.upper() > at.page_size() + 1.0;
        if can_scroll && at.value() < NEAR_TOP && !self.at_end.get() {
            self.read_older();
        }
        self.mind_chat(at);
    }

    fn read_older(&self) {
        let view = self.view();
        let chat = view.chat.as_ref();
        if chat.is_some_and(|chat| chat.has_older && !chat.loading_older) {
            self.send(Command::OlderMessages);
        }
    }

    /// The newest message is read once it was on the screen.
    fn mind_chat(&self, at: &gtk::Adjustment) {
        let Page::Chat(id) = self.page() else { return };
        let view = self.view();
        let chat = view.chat.as_ref().filter(|chat| chat.person == id);
        let sees_end = at.value() + at.page_size() >= at.upper() - 8.0;
        if self.seen.get() == Seen::Open
            && self.scroll.is_mapped()
            && sees_end
            && chat.is_some_and(|chat| chat.unread)
        {
            self.send(Command::MarkRead);
        }
    }

    // One entry.

    fn face(&self, face: &Face, place: Place) -> gtk::Widget {
        let (name, picture, badge) = match face {
            Face::Sign(sign) => {
                let ground = gtk::Box::builder().css_classes(["face", "plain"]).build();
                let sign = icon(sign, 20).area;
                sign.set_hexpand(true);
                ground.append(&sign);
                ground.set_hexpand(false);
                ground.set_valign(gtk::Align::Center);
                return ground.upcast();
            }
            Face::Of {
                name,
                picture,
                badge,
            } => (name, picture, badge),
        };
        let all = gtk::Overlay::new();
        all.set_valign(gtk::Align::Center);
        let initial = initial(name);
        if place == Place::Portrait {
            initial.add_css_class("large");
        }
        all.set_child(Some(&initial));
        if let Some(url) = picture {
            all.add_overlay(&self.pictures.of(url, place));
        }
        let (sign, class) = match badge {
            Badge::None => return all.upcast(),
            Badge::Online => ("check", "online"),
            Badge::FavoriteOnline => ("star", "online"),
            Badge::Favorite => ("star", "offline"),
        };
        let badge = gtk::Box::builder()
            .css_classes(["badge", class])
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .build();
        let sign = icon(sign, 12).area;
        sign.set_hexpand(true);
        badge.append(&sign);
        badge.set_hexpand(false);
        all.add_overlay(&badge);
        all.upcast()
    }

    fn widget(&self, what: &What) -> gtk::Widget {
        match what {
            What::Heading(text) => {
                let head = label(text, "section");
                head.add_css_class("heading-row");
                head.upcast()
            }
            What::Note(text) => {
                let note = wrapped(text, "note");
                note.add_css_class("note-row");
                note.upcast()
            }
            What::Nothing {
                sign,
                title,
                text,
                again,
            } => {
                let again = again.then(|| {
                    let refresh = Act::Request(Request::People(Command::Refresh));
                    action("Try again", &self.acts, refresh)
                });
                message(sign, title, text, again).upcast()
            }
            What::Row(row) => self.row(row).upcast(),
            What::Invite(row, item) => {
                let all = column(0);
                all.add_css_class("invite");
                all.append(&self.row(row));
                let button = self.item_button(item, "action");
                button.add_css_class("main");
                all.append(&button);
                all.upcast()
            }
            What::Time(text, mine) => {
                let time = label(text, "note");
                time.add_css_class("time-row");
                time.set_xalign(if *mine { 1.0 } else { 0.0 });
                time.upcast()
            }
            What::Message {
                words,
                mine,
                quiet,
                spoken,
            } => bubble(words, *mine, *quiet, spoken).upcast(),
            What::Outgoing { words, note, stuck } => self.outgoing(words, note, *stuck).upcast(),
            What::Older { loading } => {
                let button = gtk::Button::builder()
                    .label(if *loading {
                        "Loading older messages…"
                    } else {
                        "Older messages"
                    })
                    .css_classes(["item"])
                    .build();
                self.on(&button, People::read_older);
                button.upcast()
            }
            What::About {
                face,
                name,
                after,
                lines,
                bio,
            } => self.about(face, name, after, lines, bio).upcast(),
            What::Item(item) => self.item_button(item, "item").upcast(),
            What::Line => {
                let line = gtk::Box::builder().css_classes(["line", "between"]).build();
                line.upcast()
            }
            What::Game {
                name,
                line,
                picture,
            } => {
                let ground = gtk::Overlay::new();
                ground.set_valign(gtk::Align::Center);
                let plain = initial(name);
                plain.add_css_class("game");
                ground.set_child(Some(&plain));
                if let Some(url) = picture {
                    ground.add_overlay(&self.pictures.of(url, Place::Game));
                }
                only_text(&ground, name, line).upcast()
            }
            What::Own(name, line) => only_text(&initial(name), name, line).upcast(),
            What::More(left) => {
                let button = gtk::Button::builder()
                    .label(format!("Show more ({left})"))
                    .css_classes(["item"])
                    .build();
                self.on(&button, |people| {
                    people.most.set(people.most.get() + MAX_ROWS);
                    people.draw();
                });
                button.upcast()
            }
        }
    }

    fn outgoing(&self, words: &str, note: &str, stuck: Option<u64>) -> gtk::Box {
        let line = bubble(words, true, false, &spoken(&["You", words, note]));
        if note.is_empty() {
            return line;
        }
        let text = line.last_child();
        let Some(key) = stuck else {
            // Beside it, so that it takes no room of its own.
            let note = label(note, "note");
            note.set_xalign(1.0);
            note.set_hexpand(true);
            note.set_margin_end(8);
            line.prepend(&note);
            if let Some(text) = text {
                text.add_css_class("sending");
                text.set_hexpand(false);
            }
            return line;
        };
        if let Some(text) = text {
            text.add_css_class("sending");
        }
        let note = wrapped(note, "note");
        note.add_css_class("stuck");
        note.set_xalign(1.0);
        note.set_justify(gtk::Justification::Right);
        note.set_margin_end(10);
        let all = column(4);
        all.append(&line);
        all.append(&note);
        let buttons = row(6);
        buttons.set_halign(gtk::Align::End);
        buttons.set_margin_end(8);
        let again = gtk::Button::with_label("Send again");
        self.on(&again, move |people| {
            if let Some(command) = people.composer.send_again(key) {
                people.at_end.set(true);
                people.send(command);
            }
        });
        let back = gtk::Button::with_label("Take back");
        self.on(&back, move |people| {
            if let Some(command) = people.composer.take_back(&people.view(), key) {
                people.send(command);
            }
        });
        for button in [again, back] {
            button.add_css_class("action");
            buttons.append(&button);
        }
        all.append(&buttons);
        all
    }

    /// The main part and each button take the focus apart.
    fn row(&self, about: &Row) -> gtk::Box {
        let face = row(12);
        face.append(&self.face(&about.face, Place::Face));
        let (text, name_, after, line) = names();
        set_text(&name_, &about.name);
        set_text(&after, &about.after);
        set_text(&line, &about.line);
        if about.new {
            line.add_css_class("new");
        }
        face.append(&text);
        let is_number = about.end.parse::<u32>().is_ok();
        if !about.end.is_empty() {
            let end = label(&about.end, if is_number { "count" } else { "note" });
            end.set_ellipsize(gtk::pango::EllipsizeMode::None);
            end.set_xalign(0.5);
            end.set_valign(gtk::Align::Center);
            face.append(&end);
        }
        if about.new && !is_number {
            let dot = gtk::Box::builder()
                .css_classes(["unread"])
                .valign(gtk::Align::Center)
                .build();
            face.append(&dot);
        }
        for sign in &about.signs {
            let sign = icon(sign, 18).area;
            sign.add_css_class("dim");
            face.append(&sign);
        }
        let main = gtk::Button::builder()
            .child(&face)
            .css_classes(["row", "entry"])
            .hexpand(true)
            .build();
        name(&main, &about.spoken);
        let to = about.to.clone();
        self.on(&main, move |people| match &to {
            To::Page(page) => people.go(page.clone()),
            To::Item(item) => people.take(item),
        });
        let all = row(4);
        all.append(&main);
        for item in &about.buttons {
            let sign = match item.act {
                Deed::Change(ferestre_core::bar::social::people::Change::Accept) => "check",
                _ => "close",
            };
            let (button, _) = sign_button(item.label, sign);
            button.add_css_class("round");
            let item = item.clone();
            self.on(&button, move |people| people.take(&item));
            all.append(&button);
        }
        if about.person.is_some() {
            let click = gtk::GestureClick::builder()
                .button(gdk::BUTTON_SECONDARY)
                .build();
            let own = self.own.clone();
            let main = main.downgrade();
            click.connect_pressed(move |click, _, _, _| {
                click.set_state(gtk::EventSequenceState::Claimed);
                if let (Some(people), Some(main)) = (own.upgrade(), main.upgrade()) {
                    main.grab_focus();
                    people.open_menu();
                }
            });
            all.add_controller(click);
        }
        all
    }

    fn item_button(&self, item: &Item, class: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(item.label)
            .css_classes([class])
            .build();
        if class == "item" {
            if let Some(label) = button.child().and_downcast::<gtk::Label>() {
                label.set_xalign(0.0);
                label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            }
        }
        let item = item.clone();
        self.on(&button, move |people| people.take(&item));
        button
    }

    fn about(
        &self,
        face: &Face,
        name_: &str,
        after: &str,
        lines: &[String],
        bio: &str,
    ) -> gtk::Box {
        let all = column(8);
        all.add_css_class("about");
        // So that a controller gets back up here.
        all.set_focusable(true);
        all.set_accessible_role(gtk::AccessibleRole::Group);
        let spoken_: Vec<_> = [name_, after]
            .into_iter()
            .chain(lines.iter().map(String::as_str))
            .chain([bio])
            .collect();
        name(&all, &spoken(&spoken_));
        let top = row(14);
        top.append(&self.face(face, Place::Portrait));
        let text = column(2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&label(name_, "heading"));
        if !after.is_empty() {
            text.append(&label(after, "quiet"));
        }
        for line in lines {
            let line = wrapped(line, "note");
            text.append(&line);
        }
        top.append(&text);
        all.append(&top);
        if !bio.is_empty() {
            all.append(&wrapped(bio, "quiet"));
        }
        all
    }

    // Going around.

    /// One of the two lists.
    fn turn(&self, page: Page) {
        self.stack.replace(vec![page.into()]);
        self.turned();
    }

    /// To the chats, or to the friends, if that is not where it is.
    pub fn turn_to(&self, chats: bool) {
        let page = if chats { Page::Chats } else { Page::Friends };
        if self.page() != page {
            self.turn(page);
        }
    }

    /// Whether it shows the chats, or one of them.
    pub fn is_on_chats(&self) -> bool {
        matches!(self.page(), Page::Chats | Page::Chat(_))
    }

    /// Where the player is after a press on Chats.
    pub fn enter_chats(&self) {
        self.chats_tab.grab_focus();
    }

    /// To a page, or back to it if it is one of those that led here.
    fn go(&self, page: Page) {
        let focus = self.focused();
        {
            let mut stack = self.stack.borrow_mut();
            if let Some(open) = stack.last_mut() {
                open.focus = focus;
            }
            match stack.iter().position(|open| open.page == page) {
                Some(at) => stack.truncate(at + 1),
                None => stack.push(page.into()),
            }
        }
        self.turned();
        self.enter();
    }

    fn turned(&self) {
        self.most.set(MAX_ROWS);
        self.at_end.set(true);
        self.grows_up.set(false);
        self.drop_over();
        for shown in self.shown.take() {
            self.list.remove(&shown.widget);
        }
        self.tell();
        self.draw();
        if !self.is_chat() {
            self.scroll.vadjustment().set_value(0.0);
        }
        (self.acts)(Act::Turned);
    }

    /// One step back. False on the first page.
    pub fn back(&self) -> bool {
        if self.close_over() {
            return true;
        }
        if self.is_searching() {
            self.search.set_text("");
            self.enter();
            return true;
        }
        if self.stack.borrow().len() < 2 {
            return false;
        }
        self.stack.borrow_mut().pop();
        self.turned();
        let focus = self
            .stack
            .borrow_mut()
            .last_mut()
            .and_then(|o| o.focus.take());
        if focus.is_some_and(|focus| self.focus_on(&focus)) {
            self.follow.set(true);
            self.settle();
        } else {
            self.enter();
        }
        true
    }

    pub fn can_go_back(&self) -> bool {
        self.over.borrow().is_some() || self.stack.borrow().len() > 1 || self.is_searching()
    }

    fn is_searching(&self) -> bool {
        let has_focus = || self.focus().is_some_and(|focus| self.is_text_field(&focus));
        self.page() == Page::Friends && (!self.search.text().is_empty() || has_focus())
    }

    /// What scrolls, if this is in it.
    pub fn scrolled_root(&self, focus: &gtk::Widget) -> Option<gtk::Widget> {
        let inside = focus.is_ancestor(&self.scroll);
        inside.then(|| self.scroll.clone().upcast())
    }

    /// Up from the first message has to wait for the ones before it.
    pub fn waits_at_top(&self) -> bool {
        let is_loading = || {
            let view = self.view();
            view.chat.as_ref().is_some_and(|chat| chat.loading_older)
        };
        self.focused().is_some_and(|(key, _)| key == OLDER) && is_loading()
    }

    /// Puts the focus where a player starts on this page.
    pub fn enter(&self) {
        if self.over_root().is_some() && self.enter_over() {
            return;
        }
        if self.is_chat()
            && self.foot.is_visible()
            && self.composer.entry.grab_focus_without_selecting()
        {
            return;
        }
        let first = {
            let shown = self.shown.borrow();
            let mut parts = shown.iter().flat_map(|shown| nav::focusable(&shown.widget));
            parts.next()
        };
        let is_list = matches!(self.page(), Page::Friends | Page::Chats);
        let done = first.is_some_and(|first| first.grab_focus());
        if !done && is_list {
            self.friends_tab.grab_focus();
        } else if !done {
            self.back.grab_focus();
        }
    }

    /// Where one starts in a menu or a question: on nothing that changes
    /// something.
    fn enter_over(&self) -> bool {
        let changes: Vec<_> = match &*self.over.borrow() {
            Some(Over::Menu { items, .. }) => {
                let items = items.iter().flatten();
                let changes = items.filter(|item| item.is_change());
                changes.map(|item| item.label).collect()
            }
            _ => Vec::new(),
        };
        let all = nav::focusable(self.layer.upcast_ref());
        let mut calm = all.iter().filter(|widget| {
            let label = label_of(widget);
            !label.is_some_and(|label| changes.contains(&label.as_str()))
        });
        calm.next().is_some_and(|widget| widget.grab_focus())
    }

    /// Whether the focus may only go around in this for now.
    pub fn over_root(&self) -> Option<gtk::Widget> {
        let is_over = self.over.borrow().is_some();
        is_over.then(|| self.layer.clone().upcast())
    }

    /// To the search, from any page.
    pub fn start_search(&self) {
        self.close_over();
        if self.page() != Page::Friends {
            self.turn(Page::Friends);
        }
        self.search.grab_focus();
    }

    pub fn is_text_field(&self, focus: &gtk::Widget) -> bool {
        focus.is_ancestor(&self.search) || focus.is_ancestor(&self.composer.entry)
    }

    pub fn set_typing(&self, on: bool) {
        if self.typing.replace(on) != on {
            self.draw();
        }
    }

    /// From the keyboard on the screen.
    pub fn type_text(&self, text: &str) {
        let field = if self.is_chat() {
            &self.composer.entry
        } else {
            &self.search
        };
        if !field.is_editable() {
            return;
        }
        let mut now = field.text().to_string();
        if text == ERASE {
            now.pop();
        } else {
            now.push_str(text);
        }
        field.set_text(&now);
        field.set_position(-1);
    }

    /// Whom the focus is on.
    fn subject(&self) -> Option<PersonId> {
        let focus = self.focused().map(|(key, _)| key);
        let on_row = focus.and_then(|key| {
            let shown = self.shown.borrow();
            let shown = shown.iter().find(|shown| shown.key == key)?;
            match &shown.what {
                What::Row(row) | What::Invite(row, _) => row.person.clone(),
                _ => None,
            }
        });
        on_row.or_else(|| match self.page() {
            Page::Chat(id) => Some(id),
            _ => None,
        })
    }

    /// Whether ☰ opens a menu here.
    pub fn has_menu(&self) -> bool {
        let subject = self.subject();
        self.over.borrow().is_none()
            && subject.is_some_and(|id| !self.menu_of(&self.view(), &id).is_empty())
    }

    // Menus and questions.

    /// The menu of whom the focus is on. False if there is nobody.
    pub fn open_menu(&self) -> bool {
        if self.over.borrow().is_some() {
            return true;
        }
        let Some(person) = self.subject() else {
            return false;
        };
        let view = self.view();
        let items = self.menu_of(&view, &person);
        if items.is_empty() {
            return false;
        }
        let near = self.focus().and_then(|focus| {
            let bounds = focus.compute_bounds(&self.root)?;
            Some(bounds.y() as i32 + bounds.height() as i32 / 2)
        });
        let panel = self.menu_panel(&view, &person, &items);
        self.put_over(Over::Menu { person, items }, &panel, near);
        true
    }

    fn menu_panel(&self, view: &View, person: &PersonId, items: &[Vec<Item>]) -> gtk::Box {
        let panel = column(0);
        panel.set_css_classes(&["panel", "menu"]);
        panel.set_accessible_role(gtk::AccessibleRole::Menu);
        let title = label(view.name(person), "menu-title");
        title.set_max_width_chars(28);
        panel.append(&title);
        name(&panel, view.name(person));
        if let Some(asked) = view.asked(person) {
            panel.append(&label(asked, "menu-title"));
        }
        for (at, group) in items.iter().enumerate() {
            if at > 0 {
                panel.append(&gtk::Box::builder().css_classes(["line", "between"]).build());
            }
            for item in group {
                let button = self.item_button(item, "item");
                button.set_accessible_role(gtk::AccessibleRole::MenuItem);
                panel.append(&button);
            }
        }
        panel
    }

    /// What can be done with them may be something else by now.
    fn renew_menu(&self) {
        let (person, before) = match &*self.over.borrow() {
            Some(Over::Menu { person, items }) => (person.clone(), items.clone()),
            _ => return,
        };
        let view = self.view();
        let items = self.menu_of(&view, &person);
        if items == before {
            return;
        }
        if items.is_empty() {
            self.close_over();
            return;
        }
        let had = self.focus().and_then(|focus| label_of(&focus));
        let panel = self.menu_panel(&view, &person, &items);
        let near = self.layer.first_child().map(|panel| panel.margin_top());
        self.over.replace(Some(Over::Menu { person, items }));
        self.fill_layer(&panel, near);
        let all = nav::focusable(self.layer.upcast_ref());
        let same = all.iter().find(|widget| label_of(widget) == had);
        if !same.is_some_and(|widget| widget.grab_focus()) {
            self.enter_over();
        }
    }

    fn fill_layer(&self, panel: &gtk::Box, top: Option<i32>) {
        clear(&self.layer);
        let room = self.root.height();
        let height = panel.measure(gtk::Orientation::Vertical, -1).1;
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height((room - 16).max(80))
            .child(panel)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_end(10)
            .focusable(false)
            .build();
        match top {
            Some(top) => {
                let most = (room - height - 8).max(8);
                scroll.set_margin_top(top.clamp(8, most));
            }
            None => {
                scroll.set_halign(gtk::Align::Fill);
                scroll.set_margin_start(10);
                scroll.set_margin_top(((room - height) / 2).max(8));
            }
        }
        self.layer.append(&scroll);
    }

    /// `top`: how far down, or in the middle.
    fn put_over(&self, over: Over, panel: &gtk::Box, top: Option<i32>) {
        if self.over.borrow().is_none() {
            self.under.replace(self.focus());
        }
        self.over.replace(Some(over));
        self.layer.set_visible(true);
        self.fill_layer(panel, top);
        self.enter_over();
        // Nothing under it can get the focus.
        self.body.set_can_focus(false);
        (self.acts)(Act::Turned);
    }

    fn drop_over(&self) -> bool {
        self.body.set_can_focus(true);
        let was = self.over.take().is_some();
        self.layer.set_visible(false);
        clear(&self.layer);
        was
    }

    /// False if nothing was over the page.
    pub fn close_over(&self) -> bool {
        if !self.drop_over() {
            return false;
        }
        let under = self.under.take();
        let is_there = |widget: &gtk::Widget| widget.is_mapped() && widget.grab_focus();
        if !under.is_some_and(|widget| is_there(&widget)) {
            self.enter();
        }
        (self.acts)(Act::Turned);
        true
    }

    fn ask(&self, item: &Item) {
        let Some(question) = &item.question else {
            return;
        };
        let panel = column(10);
        panel.set_css_classes(&["panel", "question"]);
        panel.set_accessible_role(gtk::AccessibleRole::AlertDialog);
        name(&panel, &question.title);
        panel.append(&wrapped(&question.title, "strong"));
        panel.append(&wrapped(&question.text, "quiet"));
        let buttons = row(8);
        buttons.set_homogeneous(true);
        let cancel = gtk::Button::builder()
            .label("Cancel")
            .css_classes(["action"])
            .build();
        self.on(&cancel, |people| {
            people.close_over();
        });
        let is_change = matches!(item.act, Deed::Change(_));
        let yes = gtk::Button::builder()
            .label(question.yes)
            .css_classes(["action", if is_change { "danger" } else { "main" }])
            .build();
        let mut item = item.clone();
        item.question = None;
        self.on(&yes, move |people| {
            people.close_over();
            people.take(&item);
        });
        // The harmless one is first, and so has the focus.
        buttons.append(&cancel);
        buttons.append(&yes);
        panel.append(&buttons);
        self.put_over(Over::Question, &panel, None);
    }

    /// Does what an item says, or first asks.
    fn take(&self, item: &Item) {
        if item.question.is_some() {
            return self.ask(item);
        }
        self.close_over();
        match (item.act, &item.person) {
            (Deed::ViewChat, Some(id)) => return self.go(Page::Chat(id.clone())),
            (Deed::ViewProfile, Some(id)) => return self.go(Page::Card(id.clone())),
            (Deed::OnXbox, _) => {
                if self.opening.replace(true) {
                    return;
                }
                self.say("Opening Xbox's page…", None);
            }
            _ => {}
        }
        (self.acts)(Act::Request(Request::Press(item.clone())));
    }

    // What came of it.

    pub fn hear(&self, notice: &Notice) {
        // The page is the only thing that goes well without being about
        // somebody.
        let is_page = notice.person.is_none() && self.opening.get();
        if is_page {
            self.opening.set(false);
            if notice.good {
                self.hush();
                return (self.acts)(Act::OpenedPage);
            }
        }
        let time = if notice.good { SAID } else { SAID_TROUBLE };
        self.say(&notice.text, Some(time));
    }

    fn say(&self, text: &str, time: Option<Duration>) {
        self.said.set_label(text);
        self.said.set_margin_bottom(if self.foot.is_visible() {
            self.foot.height() + 8
        } else {
            10
        });
        self.said.set_visible(true);
        let round = self.said_round.get().wrapping_add(1);
        self.said_round.set(round);
        let Some(time) = time else { return };
        let own = self.own.clone();
        glib::timeout_add_local_once(time, move || {
            if let Some(people) = own.upgrade().filter(|p| p.said_round.get() == round) {
                people.hush();
            }
        });
    }

    fn hush(&self) {
        self.said_round.set(self.said_round.get().wrapping_add(1));
        self.said.set_visible(false);
        self.said.set_label("");
    }
}

/// In place of a picture, and under it.
fn initial(name: &str) -> gtk::Label {
    let letter = name.chars().next().unwrap_or('?');
    let initial = label(&letter.to_uppercase().to_string(), "face");
    initial.set_xalign(0.5);
    initial.set_valign(gtk::Align::Center);
    initial
}

/// Something that can only be looked at.
fn only_text(face: &impl IsA<gtk::Widget>, title: &str, about: &str) -> gtk::Box {
    let all = row(12);
    all.add_css_class("row");
    all.set_focusable(true);
    all.set_accessible_role(gtk::AccessibleRole::ListItem);
    name(&all, &spoken(&[title, about]));
    all.append(face);
    let (text, first, _, second) = names();
    set_text(&first, title);
    set_text(&second, about);
    all.append(&text);
    all
}

/// The whole line takes the focus, so that up and down go from one to the next
/// whichever side it is on.
fn bubble(words: &str, mine: bool, quiet: bool, spoken: &str) -> gtk::Box {
    let line = row(0);
    line.add_css_class("message-row");
    line.set_focusable(true);
    line.set_accessible_role(gtk::AccessibleRole::ListItem);
    name(&line, spoken);
    let text = wrapped(words, "bubble");
    text.set_max_width_chars(34);
    text.set_hexpand(true);
    text.set_halign(if mine {
        gtk::Align::End
    } else {
        gtk::Align::Start
    });
    if mine {
        text.add_css_class("mine");
    }
    if quiet {
        text.add_css_class("about-it");
    }
    line.append(&text);
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn person(id: u32, name: &str, more: Value) -> Value {
        let mut all =
            json!({"xuid": id.to_string(), "gamertag": name, "friend": true, "state": "Offline"});
        all.as_object_mut()
            .unwrap()
            .extend(more.as_object().cloned().unwrap_or_default());
        all
    }

    fn view(fields: Value) -> View {
        serde_json::from_value(fields).unwrap()
    }

    fn list(items: Value) -> Value {
        json!({"status": "Ready", "items": items, "as_of": 1})
    }

    fn id(number: u32) -> PersonId {
        number.to_string().try_into().unwrap()
    }

    fn rows(entries: &[Entry]) -> Vec<String> {
        let name = |(_, what): &Entry| match what {
            What::Row(row) | What::Invite(row, _) => Some(row.name.clone()),
            _ => None,
        };
        entries.iter().filter_map(name).collect()
    }

    #[test]
    fn who_waits_comes_first_and_a_search_has_the_friends_alone() {
        let view = view(json!({
            "support": "Ready",
            "friends": list(json!([
                person(1, "Red Kite", json!({"state": "Online"})),
                person(2, "Paper Boat", json!({})),
            ])),
            "requests_received": 2,
            "invites": list(json!([{"xuid": "1", "gamertag": "Red Kite"}])),
        }));
        let all = friends(&view, "", 200);
        assert_eq!(
            rows(&all),
            ["Red Kite", "Friend requests", "Red Kite", "Paper Boat"]
        );
        assert!(matches!(all[0].1, What::Invite(..)));
        assert_eq!(rows(&friends(&view, "boat", 200)), ["Paper Boat"]);
        // Each has a key of its own, whatever comes twice.
        let keys: HashSet<_> = all.iter().map(|(key, _)| key).collect();
        assert_eq!(keys.len(), all.len());
    }

    #[test]
    fn a_long_list_says_how_many_are_left() {
        let people: Vec<_> = (1..=30)
            .map(|n| person(n, &format!("Harbour {n:02}"), json!({})))
            .collect();
        let view = view(json!({"support": "Ready", "friends": list(json!(people))}));
        let all = sections(&view, "", 20);
        assert_eq!(rows(&all).len(), 20);
        assert!(matches!(all.last(), Some((_, What::More(10)))));
        assert!(!sections(&view, "", 30)
            .iter()
            .any(|(_, what)| matches!(what, What::More(_))));
    }

    #[test]
    fn a_person_is_spoken_as_shown_and_without_an_id() {
        let view = view(json!({"support": "Ready", "friends": list(json!([person(
            2_500_000,
            "QuietMaple#204",
            json!({"state": "Online", "favorite": true, "real_name": "Ann Example", "presence": "Home"}),
        )]))}));
        let row = person_row(&view, &view.friends.items[0]);
        assert_eq!(
            row.spoken,
            "QuietMaple, Ann Example, favorite, online, Home"
        );
        assert!(!format!("{row:?}").contains("2500000"));
    }

    #[test]
    fn a_card_adds_a_friend_or_says_that_they_were_asked() {
        let stranger = |more| person(1, "Maple Leaf#12", more);
        let labels = |more: Value, can_add: bool| {
            let mut view = view(json!({
                "support": "Ready",
                "others": {"1": stranger(more)},
            }));
            view.can_add = can_add;
            let entries = card(&view, &id(1));
            let add = |(_, what): &Entry| match what {
                What::Item(item) => item.label == "Add friend",
                _ => false,
            };
            let said = |(_, what): &Entry| match what {
                What::About { lines, .. } => lines.join(" ").contains("Friend request sent"),
                _ => false,
            };
            (entries.iter().any(add), entries.iter().any(said))
        };
        let none = json!({"friend": false, "request_sent": false});
        assert_eq!(labels(none.clone(), true), (true, false));
        assert_eq!(labels(none, false), (false, false));
        let sent = json!({"friend": false, "request_sent": true});
        assert_eq!(labels(sent, true), (false, true));
        assert_eq!(labels(json!({}), true), (false, false));
    }

    #[test]
    fn messages_soon_after_each_other_have_one_time() {
        let said = |number: u32, at: &str, mine: bool| {
            json!({"id": number.to_string(), "at": format!("2026-12-01T{at}:00Z"), "mine": mine,
                   "sender": if mine { Value::Null } else { json!("1") },
                   "parts": [{"kind": "text", "text": format!("Message {number}")}]})
        };
        let view = view(json!({
            "support": "Ready",
            "friends": list(json!([person(1, "Red Kite", json!({}))])),
            "chat": {"person": "1", "has_older": true, "loading_older": false, "unread": false,
                     "messages": list(json!([
                         said(1, "10:00", false), said(2, "10:04", false), said(3, "10:05", true),
                         said(4, "10:20", true),
                     ]))},
        }));
        let kinds: String = chat(&view, &id(1))
            .iter()
            .map(|(_, what)| match what {
                What::Older { .. } => 'o',
                What::Time(..) => 't',
                What::Message { mine: true, .. } => 'M',
                What::Message { .. } => 'm',
                _ => '?',
            })
            .collect();
        assert_eq!(kinds, "otmmtMtM");
        // Another chat's messages are never under this name.
        let other = chat(&view, &id(2));
        assert!(!other
            .iter()
            .any(|(_, what)| matches!(what, What::Message { .. })));
    }

    #[test]
    fn an_empty_list_says_why() {
        for (status, failure, again) in [
            (json!("Ready"), Value::Null, false),
            (json!("Loading"), Value::Null, false),
            (json!("Offline"), json!("Network"), true),
            (
                json!({"Throttled": {"retry_after_s": 300}}),
                json!("Throttled"),
                false,
            ),
        ] {
            let list: Listing<Person> =
                serde_json::from_value(json!({"status": status, "failure": failure})).unwrap();
            let What::Nothing {
                title, again: is, ..
            } = nothing(&list, Part::Friends, "friends")
            else {
                panic!("{status}");
            };
            assert!(!title.is_empty());
            assert_eq!(is, again, "{status}");
        }
    }

    #[test]
    fn an_old_client_and_no_player_have_nothing_to_draw() {
        for (support, own) in [
            (Support::Asking, true),
            (Support::Ready, true),
            (Support::Trouble(Failure::Network), true),
            (Support::Trouble(Failure::NoPlayer), false),
            (Support::TooOld, false),
        ] {
            let mut view = View::default();
            view.support = support;
            assert_eq!(is_for(&view), own, "{support:?}");
        }
    }

    #[test]
    fn numbers_and_ages_are_short() {
        assert_eq!(
            [0, 999, 1000, 1_234_567].map(grouped),
            ["0", "999", "1,000", "1,234,567"]
        );
        let before = |seconds: i64| {
            let now = glib::DateTime::now_local().unwrap();
            age(&now.add_seconds(-seconds as f64).unwrap())
        };
        assert_eq!(
            [5, 90, 7300, 90_000, 40 * 86_400, 800 * 86_400].map(before),
            ["now", "1m", "2h", "1d", "1mo", "2y"]
        );
        assert!(moment("yesterday").is_none());
    }
}
