//! What the Friends page writes: its rows, its times and its sentences, made
//! from the model without a widget.
use ferestre_core::bar::social::people::{
    Act, Badge, Change, Conversation, Id, Item, Listing, Message, Part, Person, PersonId, Query,
    View,
};
use ferestre_core::bar::social::{Failure, Status};
use gtk::glib;

/// What a row is about. It keeps its widget, and the focus, for as long as
/// this is in the list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Key {
    Heading(&'static str),
    Invite(PersonId),
    Party(Option<Id>),
    Requests,
    Person(PersonId),
    Group(Option<Id>),
    /// Asks Xbox for the text in the search, and says how that goes.
    Xbox,
}

/// What a page beside the list shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Open {
    Requests,
    Chat(PersonId),
    Card(PersonId),
}

/// What pressing a row does.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Go {
    Open(Open),
    Do(Item),
    Search(Query),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Face {
    Person {
        name: String,
        url: Option<String>,
        badge: Badge,
    },
    Icon(&'static str),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Row {
    pub key: Key,
    pub face: Face,
    pub title: String,
    /// Behind the title, smaller: the `#204` of a stranger, a real name.
    pub aside: String,
    pub line: String,
    /// At the right: how old a chat is.
    pub end: String,
    pub count: u32,
    pub unread: bool,
    pub headset: bool,
    pub busy: bool,
    /// Its page is the one beside the list.
    pub current: bool,
    pub go: Option<Go>,
    pub buttons: Vec<Item>,
    pub menu: Option<PersonId>,
}

impl Row {
    fn new(key: Key, face: Face, title: impl Into<String>) -> Row {
        Row {
            key,
            face,
            title: title.into(),
            aside: String::new(),
            line: String::new(),
            end: String::new(),
            count: 0,
            unread: false,
            headset: false,
            busy: false,
            current: false,
            go: None,
            buttons: Vec::new(),
            menu: None,
        }
    }

    fn heading(key: &'static str, text: String) -> Row {
        Row::new(Key::Heading(key), Face::Icon(""), text)
    }

    pub fn is_heading(&self) -> bool {
        matches!(self.key, Key::Heading(_))
    }

    /// For a screen reader.
    pub fn name(&self) -> String {
        match self.aside.as_str() {
            "" => self.title.clone(),
            aside if aside.starts_with('#') => format!("{}{aside}", self.title),
            aside => format!("{}, {aside}", self.title),
        }
    }

    pub fn about(&self) -> String {
        let is_favorite = match self.face {
            Face::Person { badge, .. } => matches!(badge, Badge::Favorite | Badge::FavoriteOnline),
            Face::Icon(_) => false,
        };
        let count = match self.count {
            0 => String::new(),
            n => format!("{n} waiting"),
        };
        let parts = [
            if self.unread { "Unread" } else { "" },
            &count,
            &self.line,
            if is_favorite { "Favorite" } else { "" },
            if self.headset {
                "In a party you can join"
            } else {
                ""
            },
            &self.end,
        ];
        let said: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
        said.join(" · ")
    }
}

/// `#204` and the real name.
pub(super) fn aside(person: &Person) -> String {
    let suffix = person.suffix().filter(|_| person.friend != Some(true));
    let parts = [suffix, person.real_name.as_deref()];
    let parts: Vec<&str> = parts.into_iter().flatten().collect();
    parts.join("  ")
}

fn face(view: &View, id: &PersonId) -> Face {
    let person = view.person(id);
    Face::Person {
        name: view.name(id).into(),
        url: person.and_then(|person| person.picture.clone()),
        badge: person.map_or(Badge::None, Person::badge),
    }
}

fn person(view: &View, person: &Person) -> Row {
    Row {
        aside: aside(person),
        line: person.line().into(),
        headset: person.has_open_party(),
        busy: view.busy.contains(&person.id),
        menu: Some(person.id.clone()),
        ..Row::new(
            Key::Person(person.id.clone()),
            face(view, &person.id),
            person.name(),
        )
    }
}

/// The Friends tab: what waits, then the friends.
pub(super) fn friends(view: &View, search: &str, open: Option<&Open>) -> Vec<Row> {
    let mut rows = Vec::new();
    if search.trim().is_empty() {
        for invite in &view.invites.items {
            rows.push(Row {
                line: "Join party on Xbox.com".into(),
                go: Some(Go::Do(view.invite_button(invite))),
                ..Row::new(
                    Key::Invite(invite.person.clone()),
                    face(view, &invite.person),
                    format!("{} invited you to a party", view.name(&invite.person)),
                )
            });
        }
        for party in &view.parties.items {
            let others = party.members.iter().filter_map(|m| m.person.as_ref());
            let others: Vec<&str> = others.map(|id| view.name(id)).collect();
            let with = if others.is_empty() {
                "Only you so far".into()
            } else {
                format!("With {}", others.join(", "))
            };
            rows.push(Row {
                line: match party.joinable() {
                    Some(joinable) => format!("{joinable} · {with}"),
                    None => with,
                },
                go: Some(Go::Do(view.page_button())),
                ..Row::new(
                    Key::Party(party.id.clone()),
                    Face::Icon("friends-headset-symbolic"),
                    view.party_name(party),
                )
            });
        }
        rows.push(Row {
            count: view.requests_received.unwrap_or(0),
            current: open == Some(&Open::Requests),
            go: Some(Go::Open(Open::Requests)),
            ..Row::new(
                Key::Requests,
                Face::Icon("friends-add-symbolic"),
                "Friend requests",
            )
        });
    }
    for section in view.sections(search) {
        let key = section.title.split(' ').next().map_or("Friends", |word| {
            ["Online", "Offline"]
                .into_iter()
                .find(|known| *known == word)
                .unwrap_or("Friends")
        });
        rows.push(Row::heading(key, section.title));
        rows.extend(section.people.into_iter().map(|friend| Row {
            current: is_about(open, &friend.id),
            go: Some(Go::Open(Open::Chat(friend.id.clone()))),
            ..person(view, friend)
        }));
    }
    rows
}

pub(super) fn requests(view: &View) -> Vec<Row> {
    let row = |sender: &Person| Row {
        // Where they are is not known of a stranger.
        line: String::new(),
        go: Some(Go::Open(Open::Card(sender.id.clone()))),
        buttons: view.request_buttons(&sender.id),
        ..person(view, sender)
    };
    view.requests.items.iter().map(row).collect()
}

/// The Chats tab. Those of strangers have a heading of their own.
pub(super) fn chats(
    view: &View,
    search: &str,
    open: Option<&Open>,
    now: &glib::DateTime,
) -> Vec<Row> {
    let search = search.trim().to_lowercase();
    let row = |chat: &Conversation| {
        let end = chat.last.as_ref().and_then(|last| last.at.as_deref());
        let end = end.and_then(|at| when(at, now)).unwrap_or_default();
        let row = match chat.person() {
            Some(id) => Row {
                aside: view.person(id).map(aside).unwrap_or_default(),
                current: is_about(open, id),
                go: Some(Go::Open(Open::Chat(id.clone()))),
                menu: Some(id.clone()),
                busy: view.busy.contains(id),
                ..Row::new(
                    Key::Person(id.clone()),
                    face(view, id),
                    view.chat_name(chat),
                )
            },
            None => Row {
                go: Some(Go::Do(view.page_button())),
                ..Row::new(
                    Key::Group(chat.id.clone()),
                    Face::Icon("system-users-symbolic"),
                    view.chat_name(chat),
                )
            },
        };
        Row {
            line: chat.preview(),
            end: match (chat.muted, end.as_str()) {
                (true, "") => "Muted".into(),
                (true, end) => format!("Muted · {end}"),
                (false, end) => end.into(),
            },
            unread: chat.unread,
            ..row
        }
    };
    let found = view
        .chats
        .items
        .iter()
        .filter(|chat| view.chat_name(chat).to_lowercase().contains(&search));
    let (strangers, known): (Vec<_>, Vec<_>) = found.partition(|chat| chat.from_stranger);
    let mut rows: Vec<Row> = known.into_iter().map(row).collect();
    if !strangers.is_empty() {
        let title = format!("Chat requests ({})", strangers.len());
        rows.push(Row::heading("Chat requests", title));
        rows.extend(strangers.into_iter().map(row));
    }
    rows
}

/// Below the rows of either tab: who else Xbox has for the same text, or the row
/// that asks for them. Nothing if the client or the text is none for that.
pub(super) fn at_xbox(view: &View, search: &str, open: Option<&Open>, above: &[Row]) -> Vec<Row> {
    let Some(query) = view.query(search) else {
        return Vec::new();
    };
    // What was found for another text is not shown.
    let last = view.search.as_ref().filter(|last| last.query == query);
    let found = last.map(|last| &last.found);
    let people = found.map_or(&[][..], |found| &found.items);
    let is_above = |person: &Person| {
        let key = Key::Person(person.id.clone());
        above.iter().any(|row| row.key == key)
    };
    let mut rows: Vec<Row> = people
        .iter()
        .filter(|person| !is_above(person))
        .map(|found| {
            let known = view.person(&found.id).unwrap_or(found);
            Row {
                line: standing(view, known).into(),
                current: is_about(open, &known.id),
                go: Some(Go::Open(Open::Card(known.id.clone()))),
                ..person(view, known)
            }
        })
        .collect();
    if !rows.is_empty() {
        rows.insert(0, Row::heading("On Xbox", "On Xbox".into()));
        return rows;
    }
    let ask = Some(Go::Search(query));
    let (line, go) = match found {
        None => (String::new(), ask),
        Some(found) => match (found.failure, found.status) {
            (Some(failure), status) => (not_searched(failure, status), ask),
            (None, Status::Ready) if above.iter().all(Row::is_heading) => {
                ("Nobody was found on Xbox".into(), None)
            }
            (None, Status::Ready) => ("Nobody else was found on Xbox".into(), None),
            (None, _) => ("Searching…".into(), None),
        },
    };
    vec![Row {
        line,
        busy: found.is_some_and(|found| found.status == Status::Loading),
        go,
        ..Row::new(
            Key::Xbox,
            Face::Icon("edit-find-symbolic"),
            format!("Search Xbox for “{}”", search.trim()),
        )
    }]
}

/// The line of somebody who need not be a friend. Where a stranger is is not
/// known, nor where a friend is whom only a search has found.
pub(super) fn standing<'a>(view: &View, person: &'a Person) -> &'a str {
    let is_listed = || {
        view.friends
            .items
            .iter()
            .any(|friend| friend.id == person.id)
    };
    match person.standing() {
        "" if person.friend != Some(true) => "",
        "" if person.state.is_none() && person.presence.is_none() && !is_listed() => "Friend",
        "" => person.line(),
        standing => standing,
    }
}

fn is_about(open: Option<&Open>, id: &PersonId) -> bool {
    matches!(open, Some(Open::Chat(shown) | Open::Card(shown)) if shown == id)
}

/// The icon of an item that is drawn without its words.
pub(super) fn icon(act: Act) -> &'static str {
    match act {
        Act::Change(Change::Accept) => "object-select-symbolic",
        Act::Change(Change::Decline) => "window-close-symbolic",
        _ => "view-more-symbolic",
    }
}

/// Takes something away that is not easily had again.
pub(super) fn is_grave(act: Act) -> bool {
    matches!(act, Act::Change(Change::RemoveFriend | Change::Block))
}

// Times.

fn local(at: &str, now: &glib::DateTime) -> Option<glib::DateTime> {
    let at = glib::DateTime::from_iso8601(at, Some(&glib::TimeZone::utc())).ok()?;
    at.to_timezone(&now.timezone()).ok()
}

fn is_same_day(a: &glib::DateTime, b: &glib::DateTime) -> bool {
    a.ymd() == b.ymd()
}

fn day(at: &glib::DateTime, now: &glib::DateTime) -> &'static str {
    if at.year() == now.year() {
        "%-d %b"
    } else {
        "%-d %b %Y"
    }
}

fn format(at: &glib::DateTime, how: &str) -> Option<String> {
    at.format(how).ok().map(String::from)
}

/// The time if it was today, or else the day.
pub(super) fn when(at: &str, now: &glib::DateTime) -> Option<String> {
    let at = local(at, now)?;
    let how = if is_same_day(&at, now) {
        "%H:%M"
    } else {
        day(&at, now)
    };
    format(&at, how)
}

/// The time, and the day if it was not today.
fn day_and_time(at: &glib::DateTime, now: &glib::DateTime) -> Option<String> {
    let time = format(at, "%H:%M")?;
    if is_same_day(at, now) {
        return Some(time);
    }
    Some(format!("{}, {time}", format(at, day(at, now))?))
}

/// Messages one after another from the same side belong together, unless this
/// long went by.
const PAUSE_MINUTES: i64 = 5;

/// For each message the line above it: the time where a new group begins.
pub(super) fn time_lines(messages: &[Message], now: &glib::DateTime) -> Vec<Option<String>> {
    let mut before: Option<(&Message, Option<glib::DateTime>)> = None;
    let mut lines = Vec::with_capacity(messages.len());
    for message in messages {
        let at = message.at.as_deref().and_then(|at| local(at, now));
        let goes_on = before.as_ref().is_some_and(|(last, last_at)| {
            let is_soon = match (last_at, &at) {
                (Some(last), Some(at)) => at.difference(last).as_minutes() < PAUSE_MINUTES,
                _ => true,
            };
            last.sender == message.sender && last.mine == message.mine && is_soon
        });
        let line = at.as_ref().and_then(|at| day_and_time(at, now));
        lines.push(line.filter(|_| !goes_on));
        before = Some((message, at));
    }
    lines
}

// Sentences.

/// What helps when there is nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fix {
    TryAgain,
    Accounts,
    Update,
    Reset,
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Fix::TryAgain => "Try again",
            Fix::Accounts => "Open Accounts",
            Fix::Update => "Check for updates",
            Fix::Reset => "Reset accounts",
        }
    }
}

/// Said in place of a list, a chat or a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Blank {
    pub icon: &'static str,
    pub title: String,
    pub text: String,
    pub fix: Option<Fix>,
}

pub(super) fn trouble(failure: Failure, status: Status, player: &str) -> Blank {
    let blank = |icon, title: String, text: &str, fix| Blank {
        icon,
        title,
        text: text.into(),
        fix: Some(fix),
    };
    let sign_in = "Sign in to see friends and chats.";
    match failure {
        Failure::NoPlayer => blank(
            "avatar-default-symbolic",
            "Nobody is signed in".into(),
            sign_in,
            Fix::Accounts,
        ),
        Failure::SignedOut => blank(
            "avatar-default-symbolic",
            format!("{player} is signed out"),
            sign_in,
            Fix::Accounts,
        ),
        Failure::SignInExpired => blank(
            "avatar-default-symbolic",
            format!("{player}'s sign-in has expired"),
            "Sign in again to see friends and chats.",
            Fix::Accounts,
        ),
        Failure::ClientTooOld => blank(
            "software-update-available-symbolic",
            "The Xodus client is too old".into(),
            "Friends and chats need a newer one, which comes with an update of Ferestre.",
            Fix::Update,
        ),
        Failure::Network => blank(
            "dialog-warning-symbolic",
            "Cannot reach Xbox".into(),
            "Check your connection. Ferestre also tries again by itself.",
            Fix::TryAgain,
        ),
        _ => {
            let said = failure.message().trim_end_matches('.');
            let (title, text) = said.split_once(". ").unwrap_or((said, ""));
            let text = match (status, text) {
                (Status::Throttled { retry_after_s }, _) if retry_after_s > 0 => {
                    format!("Ferestre asks again in {}.", wait(retry_after_s))
                }
                (_, "") => "Try again in a moment.".into(),
                (_, text) => format!("{text}."),
            };
            blank(
                "dialog-warning-symbolic",
                title.into(),
                &text,
                Fix::TryAgain,
            )
        }
    }
}

/// Why a search has no answer, and that it is not tried again by itself.
fn not_searched(failure: Failure, status: Status) -> String {
    let why = failure.message().replace("from the Library", "in Accounts");
    let why = why.trim_end_matches('.');
    match status {
        Status::Throttled { retry_after_s } if retry_after_s > 0 => {
            format!("{why}. Try again in {}.", wait(retry_after_s))
        }
        _ => format!("{why}. Press to try again."),
    }
}

/// The file with the chosen accounts cannot be read.
pub(super) fn unreadable() -> Blank {
    Blank {
        icon: "dialog-warning-symbolic",
        title: "Your chosen accounts cannot be read".into(),
        text: "Without them Ferestre cannot tell whose friends to show. Resetting keeps the old \
               file and lets you choose again."
            .into(),
        fix: Some(Fix::Reset),
    }
}

pub(super) fn not_found(search: &str) -> Blank {
    Blank {
        icon: "edit-find-symbolic",
        title: format!("No results for “{}”", search.trim()),
        text: "Names, gamertags and real names are searched.".into(),
        fix: None,
    }
}

/// Rough, so that the words need not change each second.
fn wait(seconds: u64) -> String {
    match seconds {
        ..=60 => "a minute".into(),
        _ => format!("{} minutes", seconds.div_ceil(60)),
    }
}

/// Nothing works without this: said on the whole page, not in the list.
pub(super) fn stops_all(failure: Failure) -> bool {
    matches!(
        failure,
        Failure::NoPlayer
            | Failure::SignedOut
            | Failure::SignInExpired
            | Failure::ClientTooOld
            | Failure::ClientMissing
    )
}

/// What stands below or in place of a list's rows. `None` where the rows say
/// it all; `Some(None)` while they are on their way.
pub(super) fn blank<T>(list: &Listing<T>, part: Part, player: &str) -> Option<Option<Blank>> {
    if !list.items.is_empty() {
        return None;
    }
    if let Some(failure) = list.failure {
        return Some(Some(trouble(failure, list.status, player)));
    }
    if list.status != Status::Ready {
        return Some(None);
    }
    let [title, text] = View::nothing(part);
    Some(Some(Blank {
        icon: match part {
            Part::Chats | Part::Chat => "friends-chat-symbolic",
            _ => "system-users-symbolic",
        },
        title: title.into(),
        text: text.into(),
        fix: None,
    }))
}

/// Above rows that are not fresh.
pub(super) fn old_news<T>(list: &Listing<T>, now: &glib::DateTime) -> Option<String> {
    if list.items.is_empty() || !list.stale || list.status == Status::Loading {
        return None;
    }
    let as_of = i64::try_from(list.as_of?).ok()?;
    let as_of = glib::DateTime::from_unix_utc(as_of).ok()?;
    let as_of = day_and_time(&as_of.to_timezone(&now.timezone()).ok()?, now)?;
    let why = list.message().map(|why| why.trim_end_matches('.'));
    Some(match why {
        Some(why) => format!("{why}. This is from {as_of}."),
        None => format!("This is from {as_of}."),
    })
}

/// "3 friend requests and 1 unread chat", for the count beside Friends.
pub(super) fn waiting(requests: usize, chats: usize) -> String {
    let of = |n: usize, what: &str| match n {
        0 => None,
        1 => Some(format!("1 {what}")),
        n => Some(format!("{n} {what}s")),
    };
    let parts = [of(requests, "friend request"), of(chats, "unread chat")];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join(" and ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferestre_core::bar::social::people::{Search, Support};
    use serde_json::json;

    fn view() -> View {
        serde_json::from_value(json!({
            "player": "Anna",
            "friends": {"status": "Ready", "as_of": 100, "items": [
                {"xuid": "1", "gamertag": "Amber Fox#118", "friend": true, "state": "Online",
                 "presence": "Example Quest", "real_name": "Mira L.", "in_party": true,
                 "party": {"id": "p", "join": "followed", "count": 2}},
                {"xuid": "2", "gamertag": "Slow Comet", "friend": true, "favorite": true},
            ]},
            "requests_received": 1,
            "requests": {"status": "Ready", "items": [
                {"xuid": "20", "gamertag": "Red Kite#77", "friend": false,
                 "request_received": true, "real_name": "Lena K."},
            ]},
            "chats": {"status": "Ready", "items": [
                {"id": "a", "people": ["2"], "one_to_one": true, "unread": true, "muted": true,
                 "from_stranger": false,
                 "last": {"id": "5", "at": "2026-12-24T10:15:00Z", "sender": "2",
                          "parts": [{"kind": "text", "text": "Ready?"}]}},
                {"id": "b", "people": ["1", "2"], "one_to_one": false, "unread": false,
                 "muted": false, "from_stranger": false, "last": null},
                {"id": "c", "people": ["30"], "one_to_one": true, "unread": false,
                 "muted": false, "from_stranger": true, "last": null},
            ]},
            "invites": {"status": "Ready", "items": [{"id": "i", "xuid": "1"}]},
            "parties": {"status": "Ready", "items": [
                {"id": "p", "mine": true, "joinability": "followedByMembers",
                 "members": [{"mine": true}, {"xuid": "2"}]},
            ]},
        }))
        .unwrap()
    }

    fn now() -> glib::DateTime {
        glib::DateTime::from_utc(2026, 12, 24, 18, 0, 0.0).unwrap()
    }

    fn titles(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|row| row.title.as_str()).collect()
    }

    #[test]
    fn what_waits_comes_before_the_friends() {
        let view = view();
        let rows = friends(&view, "", None);
        assert_eq!(
            titles(&rows),
            [
                "Amber Fox invited you to a party",
                "Your party",
                "Friend requests",
                "Online (1)",
                "Amber Fox",
                "Offline (1)",
                "Slow Comet"
            ]
        );
        assert_eq!(rows[1].line, "Joinable · With Slow Comet");
        assert_eq!(rows[2].count, 1);
        // The number of a friend's gamertag is not shown.
        assert_eq!(rows[4].name(), "Amber Fox, Mira L.");
        assert_eq!(rows[4].about(), "Example Quest · In a party you can join");
        assert_eq!(rows[6].about(), "Offline · Favorite");
    }

    #[test]
    fn a_search_shows_only_friends() {
        let view = view();
        assert_eq!(
            titles(&friends(&view, "mira", None)),
            ["Friends (1)", "Amber Fox"]
        );
        assert_eq!(titles(&friends(&view, "nobody", None)), ["Friends (0)"]);
    }

    /// A view of a client that can search, which has found these for this text.
    fn searched(text: &str, status: Status, items: serde_json::Value) -> View {
        let mut view = view();
        (view.support, view.can_search, view.can_add) = (Support::Ready, true, true);
        let query = view.query(text).unwrap();
        let mut found: Listing<Person> = serde_json::from_value(json!({"items": items})).unwrap();
        found.status = status;
        found.failure = match status {
            Status::Throttled { .. } => Some(Failure::Throttled),
            Status::Offline => Some(Failure::Network),
            _ => None,
        };
        view.search = Some(Search { query, found });
        view
    }

    /// Both tabs as they are searched, each with what Xbox adds.
    fn with_xbox(view: &View, search: &str) -> [Vec<Row>; 2] {
        [
            friends(view, search, None),
            chats(view, search, None, &now()),
        ]
        .map(|mut rows| {
            rows.extend(at_xbox(view, search, None, &rows));
            rows
        })
    }

    #[test]
    fn a_text_can_be_searched_for_at_xbox_in_both_tabs() {
        let mut view = view();
        // An older client's page is as it was.
        view.support = Support::Ready;
        for rows in with_xbox(&view, "comet") {
            assert!(rows.iter().all(|row| row.key != Key::Xbox));
        }
        view.can_search = true;
        for rows in with_xbox(&view, " comet ") {
            assert_eq!(rows[rows.len() - 2].title, "Slow Comet");
            let row = rows.last().unwrap();
            assert_eq!(row.title, "Search Xbox for “comet”");
            assert_eq!(row.line, "");
            assert_eq!(row.go, view.query("comet").map(Go::Search));
        }
        // Too short, or none.
        for text in ["", "c"] {
            assert!(at_xbox(&view, text, None, &[]).is_empty());
        }
    }

    #[test]
    fn who_was_found_stands_below_in_xboxs_order_and_once() {
        let items = json!([
            {"xuid": "50", "gamertag": "Zinc Comet#12", "real_name": "Lena K.", "friend": false},
            {"xuid": "2", "gamertag": "Slow Comet", "friend": true},
            {"xuid": "51", "gamertag": "Comet Lamp#4", "friend": false, "request_sent": true},
            {"xuid": "52", "gamertag": "Comet Tail#5", "friend": false, "blocked": true},
            {"xuid": "20", "gamertag": "Red Kite#77", "friend": false, "request_received": true},
        ]);
        let view = searched("comet", Status::Ready, items.clone());
        for rows in with_xbox(&view, "comet") {
            let at = rows.iter().position(|row| row.title == "On Xbox").unwrap();
            assert!(rows[at].is_heading());
            assert_eq!(rows[at - 1].title, "Slow Comet");
            let found = &rows[at + 1..];
            let names: Vec<String> = found.iter().map(Row::name).collect();
            assert_eq!(
                names,
                [
                    "Zinc Comet#12  Lena K.",
                    "Comet Lamp#4",
                    "Comet Tail#5",
                    "Red Kite#77  Lena K."
                ]
            );
            let lines: Vec<&str> = found.iter().map(|row| row.line.as_str()).collect();
            let said = ["", "Friend request sent", "Blocked", "Wants to be friends"];
            assert_eq!(lines, said);
            for row in found {
                assert!(matches!(row.go, Some(Go::Open(Open::Card(_)))));
                assert!(row.menu.is_some());
            }
        }
        // Not under another text, which can be searched for in turn.
        let rows = at_xbox(&view, "comets", None, &[]);
        assert_eq!(titles(&rows), ["Search Xbox for “comets”"]);
        // Where a friend is, a search does not say.
        let mut view = view;
        let slow = view
            .friends
            .items
            .iter()
            .position(|p| p.name() == "Slow Comet");
        let mut slow = view.friends.items.remove(slow.unwrap());
        let line = |view: &View| at_xbox(view, "comet", None, &[])[2].line.clone();
        assert_eq!(line(&view), "Friend");
        // The friends' list calls them that, too.
        (slow.state, slow.presence) = (None, None);
        view.friends.items.push(slow);
        assert_eq!(line(&view), "Offline");
        // What is known by now counts, and not what was found.
        let mut lamp = view.search.as_ref().unwrap().found.items[2].clone();
        (lamp.blocked, lamp.request_sent) = (Some(true), None);
        view.others.insert(lamp.id.clone(), lamp);
        assert_eq!(at_xbox(&view, "comet", None, &[])[3].line, "Blocked");
    }

    #[test]
    fn a_search_says_how_it_goes() {
        let row = |text: &str, status, items| {
            let view = searched(text, status, items);
            let [mut rows, _] = with_xbox(&view, text);
            rows.pop().unwrap()
        };
        let on_its_way = row("comet", Status::Loading, json!([]));
        assert_eq!(on_its_way.line, "Searching…");
        assert!(on_its_way.busy && on_its_way.go.is_none());
        let nobody = row("nobody", Status::Ready, json!([]));
        assert_eq!(nobody.line, "Nobody was found on Xbox");
        assert!(!nobody.busy && nobody.go.is_none());
        let known = json!([{"xuid": "2", "gamertag": "Slow Comet", "friend": true}]);
        let nobody_else = row("comet", Status::Ready, known);
        assert_eq!(nobody_else.line, "Nobody else was found on Xbox");

        let failed = row("comet", Status::Offline, json!([]));
        assert_eq!(failed.line, "Cannot reach Xbox. Press to try again.");
        assert!(matches!(failed.go, Some(Go::Search(_))));
        let wait =
            |retry_after_s| row("comet", Status::Throttled { retry_after_s }, json!([])).line;
        assert_eq!(wait(240), "Xbox asked to wait. Try again in 4 minutes.");
        assert_eq!(wait(0), "Xbox asked to wait. Press to try again.");
    }

    #[test]
    fn a_request_has_its_two_buttons_and_the_whole_name() {
        let rows = requests(&view());
        let labels: Vec<&str> = rows[0].buttons.iter().map(|item| item.label).collect();
        assert_eq!(labels, ["Accept friend request", "Decline friend request"]);
        assert_eq!(rows[0].aside, "#77  Lena K.");
        assert!(matches!(rows[0].go, Some(Go::Open(Open::Card(_)))));
    }

    #[test]
    fn chats_say_how_old_they_are_and_whose() {
        let view = view();
        let rows = chats(&view, "", None, &now());
        assert_eq!(
            titles(&rows),
            [
                "Slow Comet",
                "Group chat",
                "Chat requests (1)",
                "Unknown name"
            ]
        );
        assert_eq!(
            rows[0].about(),
            "Unread · Ready? · Favorite · Muted · 10:15"
        );
        // A group opens on Xbox's page only.
        assert!(matches!(rows[1].go, Some(Go::Do(_))));
        assert_eq!(titles(&chats(&view, "COMET", None, &now())), ["Slow Comet"]);
    }

    #[test]
    fn the_open_page_marks_its_row() {
        let view = view();
        let id = view.friends.items[0].id.clone();
        let current = |rows: Vec<Row>| rows.iter().filter(|row| row.current).count();
        assert_eq!(
            current(friends(&view, "", Some(&Open::Card(id.clone())))),
            1
        );
        assert_eq!(current(chats(&view, "", Some(&Open::Chat(id)), &now())), 0);
        assert_eq!(current(friends(&view, "", Some(&Open::Requests))), 1);
    }

    #[test]
    fn times_are_as_short_as_they_can_be() {
        let now = now();
        let short = |at| when(at, &now).unwrap();
        assert_eq!(short("2026-12-24T09:05:00Z"), "09:05");
        assert_eq!(short("2026-12-03T09:05:00Z"), "3 Dec");
        assert_eq!(short("2025-12-24T09:05:00Z"), "24 Dec 2025");
        assert_eq!(when("yesterday", &now), None);
    }

    #[test]
    fn a_time_stands_where_a_group_of_messages_begins() {
        let message = |at: &str, sender: Option<&str>| -> Message {
            serde_json::from_value(json!({"at": at, "sender": sender, "mine": sender.is_none()}))
                .unwrap()
        };
        let lines = time_lines(
            &[
                message("2026-12-23T10:00:00Z", Some("1")),
                message("2026-12-23T10:04:00Z", Some("1")),
                message("2026-12-23T10:05:00Z", None),
                message("2026-12-24T10:06:00Z", None),
            ],
            &now(),
        );
        let lines: Vec<Option<&str>> = lines.iter().map(Option::as_deref).collect();
        assert_eq!(
            lines,
            [
                Some("23 Dec, 10:00"),
                None,
                Some("23 Dec, 10:05"),
                Some("10:06")
            ]
        );
    }

    #[test]
    fn every_failure_says_what_to_do() {
        for failure in [
            Failure::SignedOut,
            Failure::SignInFailed,
            Failure::Network,
            Failure::Throttled,
            Failure::ClientTooOld,
            Failure::ClientMissing,
            Failure::NoPlayer,
            Failure::Unknown,
        ] {
            let said = trouble(failure, Status::Offline, "Anna");
            assert!(said.text.ends_with('.'), "{said:?}");
            assert!(!said.title.ends_with('.'), "{said:?}");
            assert!(said.fix.is_some());
        }
        let throttled = Status::Throttled { retry_after_s: 90 };
        let said = trouble(Failure::Throttled, throttled, "Anna");
        assert_eq!(said.text, "Ferestre asks again in 2 minutes.");
        let said = trouble(Failure::SignInFailed, Status::Offline, "Anna");
        assert_eq!(said.text, "Check that your keyring is unlocked.");
    }

    #[test]
    fn old_rows_say_from_when_they_are() {
        let mut list = view().friends;
        assert_eq!(old_news(&list, &now()), None);
        list.stale = true;
        list.failure = Some(Failure::Network);
        list.status = Status::Offline;
        assert_eq!(
            old_news(&list, &now()).unwrap(),
            "Cannot reach Xbox. This is from 1 Jan 1970, 00:01."
        );
        list.items.clear();
        assert_eq!(old_news(&list, &now()), None);
        assert_eq!(
            blank(&list, Part::Friends, "Anna").unwrap().unwrap().title,
            "Cannot reach Xbox"
        );
    }

    #[test]
    fn the_count_says_what_it_counts() {
        assert_eq!(waiting(0, 0), "");
        assert_eq!(waiting(1, 2), "1 friend request and 2 unread chats");
        assert_eq!(waiting(3, 0), "3 friend requests");
    }
}
