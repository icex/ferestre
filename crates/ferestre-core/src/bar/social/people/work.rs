//! The worker behind [`super::People`]: when to ask the client for what, and
//! what becomes of its answers.

use super::super::{
    answer, backoff, entries, output, picture_dir, probe, saved, Failed, Timing, ASK_AGAIN,
    REFRESH_MIN, THROTTLE_FALLBACK, TRIES_AHEAD,
};
use super::super::{pictures::Get, About as Client, FACE_PX};
use super::outbox::{Next, Outbox};
use super::session::{self, Asked, Heard, Session};
use super::*;
use crate::accounts::valid_profile_id;
use crate::bar::xbox_page;
use pictures::{Miss, Pictures};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A list is not read more often than this, whatever the client says, and a
/// chat not more often than that.
const LIST_MIN: u64 = 30;
const CHAT_MIN: u64 = 5;
/// A card that is opened again within this is not read again.
const CARD_KEPT: u64 = 60;
/// The process for a chat that is open but not on the screen stays for this long.
const UNSEEN: u64 = 120;
/// People looked up by themselves because a chat or a party names them, and the
/// time from one answer to the next question.
const MOST_NAMES: usize = 30;
const NAMES_APART: u64 = 3;
/// So many of them may be of people who have a name from the disk already.
const MOST_KNOWN: usize = MOST_NAMES / 2;
/// How long the name of somebody who is not looked up again stays, in seconds.
const NAME_KEPT: u64 = 30 * 24 * 60 * 60;
const MOST_KEPT: usize = 500;
const FRIENDS_FILE: &str = "people-friends";
const REQUESTS_FILE: &str = "people-requests";
const NAMES_FILE: &str = "people-names";
const NOT_THEN: &str = "It could not go out just then.";

/// Opens Xbox's page: the state folder, the Player, and whose page. Says in
/// which browser, or why not.
pub(super) type Open = fn(&Path, &str, Option<&str>) -> Result<String, String>;

/// What a test replaces.
#[derive(Clone, Copy)]
pub(super) struct Tools {
    pub(super) timing: Timing,
    pub(super) fetch: Fetch,
    pub(super) open: Open,
}

/// `epoch`: which Player it is for, by [`People::set_player`]'s count.
pub(super) struct Message {
    pub(super) epoch: u64,
    pub(super) what: What,
}

pub(super) enum What {
    Command(Command),
    Change(Change, PersonId),
    OpenPage(Option<PersonId>),
    Player(Option<String>),
    SignedOut,
    /// Nothing that was learnt for this Player stays, or for any.
    Forget(Option<String>),
    Stop,
    Probed(Result<Client, Failed>),
    /// About whom, for what is about one person.
    Answer(Lane, Option<PersonId>, Result<Value, Failed>),
    Changed(PersonId, Result<Value, Refusal>),
    Marked(Id, bool),
    /// By its key, and what Xbox calls it.
    Sent(PersonId, u64, Result<Option<Id>, Refusal>),
    Page(Result<String, String>),
    Picture(String, u32, Result<PathBuf, Miss>),
}

/// A change that was not confirmed.
pub(super) struct Refusal {
    failed: Failed,
    /// Xbox may have done it.
    unknown: bool,
}

/// What is asked for apart from the rest, one at a time each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Lane {
    Friends,
    Requests,
    Chats,
    Parties,
    Invites,
    Chat,
    Older,
    Card,
    Search,
    /// Somebody a chat or a party names.
    Names,
    /// Somebody a change is not certain for.
    Check,
    Change,
}

/// Those with one pace.
const LANES: [Lane; 9] = [
    Lane::Friends,
    Lane::Invites,
    Lane::Parties,
    Lane::Chats,
    Lane::Requests,
    Lane::Chat,
    Lane::Card,
    Lane::Search,
    Lane::Names,
];

impl Part {
    fn lane(self) -> Lane {
        match self {
            Part::Friends => Lane::Friends,
            Part::Requests => Lane::Requests,
            Part::Chats => Lane::Chats,
            Part::Chat => Lane::Chat,
            Part::Parties => Lane::Parties,
            Part::Invites => Lane::Invites,
        }
    }
}

/// When a lane may ask, and what came of it last.
#[derive(Debug, Clone, Default)]
struct Pace {
    asking: bool,
    /// The answer on its way is from before a change. Another one is needed.
    outdated: bool,
    asked_at: Option<Instant>,
    next: Option<Instant>,
    /// Xbox asked to be left alone until then.
    barred: Option<Instant>,
    /// Wanted also while nobody looks.
    must: bool,
    /// Failed in a way that takes a person.
    waiting: bool,
    failures: u32,
    old_at: Option<Instant>,
}

impl Pace {
    /// When to ask, if at all: a time that has passed means now.
    fn due(&self, wanted: bool, now: Instant) -> Option<Instant> {
        let wanted = self.must || wanted && !self.waiting;
        let at = self.next.max(self.barred).unwrap_or(now);
        (wanted && !self.asking).then_some(at)
    }

    fn succeeded(&mut self, every: Duration) {
        let now = Instant::now();
        (self.must, self.waiting, self.failures) = (false, false, 0);
        self.next = Some(now + every);
        // Twice the time: one late answer is not old news.
        self.old_at = Some(now + every * 2);
    }

    fn failed(&mut self, failed: Failed, timing: Timing) {
        let now = Instant::now();
        self.waiting = !failed.failure.passes();
        let wait = if self.waiting {
            ASK_AGAIN
        } else {
            backoff(self.failures)
        };
        self.failures = self.failures.saturating_add(1);
        self.must &= !self.waiting && self.failures < TRIES_AHEAD;
        self.next = Some(now + timing.seconds(wait));
        if let Some(wait) = asked_wait(failed) {
            self.barred = Some(now + timing.seconds(wait));
        }
    }

    /// As [`Pace::again`], but not at once after the last time.
    fn soon(&mut self, timing: Timing) {
        self.again();
        let least = timing.seconds(REFRESH_MIN);
        self.next = self.asked_at.map(|at| at + least);
    }

    /// Something was changed: what is there, or on its way, does not count.
    fn again(&mut self) {
        self.outdated = self.asking;
        (self.must, self.waiting, self.next) = (true, false, None);
    }

    /// Somebody asked to try again.
    fn hurry(&mut self, timing: Timing) {
        if self.failures > 0 {
            self.waiting = false;
            let soon = self.asked_at.map(|at| at + timing.seconds(REFRESH_MIN));
            self.next = self.next.min(soon);
        }
    }

    /// Seconds that Xbox still wants to be left alone, rounded up.
    fn barred_for(&self, timing: Timing) -> u64 {
        seconds_until(self.barred, timing)
    }
}

fn seconds_until(at: Option<Instant>, timing: Timing) -> u64 {
    let left = at.map_or(Duration::ZERO, |at| {
        at.saturating_duration_since(Instant::now())
    });
    (left.as_secs_f64() / timing.second.as_secs_f64()).ceil() as u64
}

/// The seconds Xbox asked for with a failure.
fn asked_wait(failed: Failed) -> Option<u64> {
    let throttled = failed.failure == Failure::Throttled;
    failed
        .retry_after
        .or(throttled.then_some(THROTTLE_FALLBACK))
}

/// What is on the disk of a list.
#[derive(Serialize, Deserialize)]
struct Kept {
    items: Vec<Person>,
    received: Option<u32>,
    as_of: Option<u64>,
    /// Its wait is one that Xbox asked for.
    barred: bool,
}

/// Somebody who was looked up, and when, in seconds since 1970.
#[derive(Clone, Serialize, Deserialize)]
struct KeptName {
    who: Person,
    at: u64,
}

struct Pending {
    change: Change,
    /// It is not known whether it was done. Their entry is read until it is.
    check: Option<Pace>,
}

/// All there is of one Player. Another Player gets a new one.
#[derive(Default)]
struct Own {
    epoch: u64,
    player: Option<String>,
    /// Ends the reads that are under way.
    cancelled: Arc<AtomicBool>,
    view: View,
    probe_at: Option<Instant>,
    probe_failures: u32,
    paces: BTreeMap<Lane, Pace>,
    /// The chat last opened. It may be closed again.
    chat: Option<Chat>,
    chat_id: Option<Id>,
    chat_open: bool,
    outbox: Outbox,
    /// The last one that was entered. A command counts once.
    last_draft: u64,
    send_after: Option<Instant>,
    /// The client can serve an open chat, and does.
    has_sessions: bool,
    session: Option<Session>,
    /// Since when the open chat is not on the screen.
    unseen: Option<Instant>,
    /// Hears whether the last message that the client got went out.
    turn: Option<mpsc::Receiver<bool>>,
    /// It went by itself. Until then each call is a command of its own.
    session_at: Option<Instant>,
    session_failures: u32,
    /// Gets the page before the first one.
    older: Option<String>,
    /// The message that Xbox was told of as the last one read, and the one
    /// it took.
    marked: Option<Id>,
    read_to: Option<Id>,
    card: Option<Card>,
    card_open: bool,
    /// Looked up already, whatever came of it.
    named: BTreeSet<PersonId>,
    /// Known from the disk alone: their name may be old, and whether they are
    /// blocked is not known.
    old_names: BTreeSet<PersonId>,
    /// Nobody knows them, and they are on the screen.
    in_sight: Vec<PersonId>,
    /// Signs out: what was learnt goes with them.
    leaving: bool,
    pending: BTreeMap<PersonId, Pending>,
    opening: bool,
    /// The lists that were put on the disk since the Player is shown.
    saved: BTreeSet<Lane>,
}

pub(super) struct Worker {
    config: Config,
    tools: Tools,
    updates: Box<dyn FnMut(Update) + Send>,
    messages: mpsc::Sender<Message>,
    pictures: Pictures,
    shown: BTreeSet<Part>,
    own: Own,
    /// The view that was last told.
    said: Option<Arc<View>>,
    /// The waits of the Players who were shown before.
    rests: BTreeMap<String, BTreeMap<Lane, Pace>>,
    /// Whom those Players had looked up, and what they are called.
    learnt: BTreeMap<String, (BTreeSet<PersonId>, BTreeMap<PersonId, Person>)>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.own.cancelled.store(true, Ordering::SeqCst);
    }
}

impl Worker {
    pub(super) fn new(
        config: Config,
        tools: Tools,
        updates: Box<dyn FnMut(Update) + Send>,
        messages: mpsc::Sender<Message>,
    ) -> Worker {
        Worker {
            pictures: Pictures::new(picture_dir(&config.cache), tools.fetch),
            config,
            tools,
            updates,
            messages,
            shown: BTreeSet::new(),
            own: Own::default(),
            said: None,
            rests: BTreeMap::new(),
            learnt: BTreeMap::new(),
        }
    }

    pub(super) fn run(mut self, messages: &mpsc::Receiver<Message>) {
        xbox_page::clear_old_chats(&self.config.state);
        self.begin(0, self.config.player.clone());
        loop {
            let next = self.act();
            self.say();
            let message = match next {
                Some(at) => {
                    match messages.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        message => message.ok(),
                    }
                }
                None => messages.recv().ok(),
            };
            let Some(Message { epoch, what }) = message else {
                return;
            };
            match what {
                What::Stop => return,
                What::Player(player) => self.begin(epoch, player),
                // These are not about the Player who is shown.
                What::Command(Command::Show(parts)) => self.show(parts),
                What::Forget(player) => match player {
                    Some(player) => drop(self.learnt.remove(&player)),
                    None => self.learnt.clear(),
                },
                what if epoch == self.own.epoch => self.handle(what),
                // The rest is for, or about, a Player who is not shown any more.
                What::Sent(_, _, Err(error)) => self.lost(error.unknown),
                What::Command(Command::SendText(_)) => self.lost(false),
                _ => {}
            }
        }
    }

    /// Another Player, or the first. Of the one before stays when Xbox may be
    /// asked about them again, and the names that were looked up for them.
    fn begin(&mut self, epoch: u64, player: Option<String>) {
        let own = std::mem::take(&mut self.own);
        own.cancelled.store(true, Ordering::SeqCst);
        self.pictures.stop();
        let was_waiting = own.outbox.has_waiting();
        if let Some(before) = own.player {
            let soon = self.tools.timing.seconds(REFRESH_MIN);
            let waits = own.paces.into_iter().map(|(lane, pace)| {
                let rest = Pace {
                    next: pace.asked_at.map(|at| at + soon),
                    asked_at: pace.asked_at,
                    barred: pace.barred,
                    ..Pace::default()
                };
                (lane, rest)
            });
            self.rests.insert(before.clone(), waits.collect());
            if !own.leaving {
                let others = own.view.others.into_iter();
                // Not those whom only a search has found, or a card.
                let names = others.filter(|(id, _)| own.named.contains(id));
                let names = names.map(|(id, person)| (id, person.only_who()));
                let names = names.collect();
                self.learnt.insert(before, (own.named, names));
            }
        }
        let player = player.filter(|id| valid_profile_id(id));
        let rest = player.as_ref().and_then(|id| self.rests.remove(id));
        let learnt = player.as_ref().and_then(|id| self.learnt.remove(id));
        let (named, others) = learnt.unwrap_or_default();
        self.own = Own {
            epoch,
            paces: rest.unwrap_or_default(),
            view: View {
                epoch,
                support: if player.is_some() {
                    Support::Asking
                } else {
                    Support::Trouble(Failure::NoPlayer)
                },
                page_known: player
                    .as_ref()
                    .is_some_and(|id| xbox_page::is_known(&self.config.state, id)),
                others,
                ..View::default()
            },
            named,
            probe_at: player.is_some().then(Instant::now),
            player,
            ..Own::default()
        };
        self.said = None;
        if self.own.player.is_some() {
            self.pace(Lane::Friends).must = self.config.ahead;
        }
        self.recall();
        if was_waiting {
            self.lost(false);
        }
    }

    /// A message of a Player who is not shown any more.
    fn lost(&mut self, is_uncertain: bool) {
        let text = if is_uncertain {
            "Delivery of the previous Player's message is uncertain. \
             Check their chat before sending it again."
        } else {
            "The previous Player's message was not sent."
        };
        self.notice(None, false, text.into());
    }

    fn pace(&mut self, lane: Lane) -> &mut Pace {
        self.own.paces.entry(lane).or_default()
    }

    // Asking.

    fn is_shown(&self, lane: Lane) -> bool {
        self.shown.iter().any(|part| part.lane() == lane)
    }

    fn wants(&self, lane: Lane) -> bool {
        match lane {
            Lane::Chat => self.own.chat_open && self.is_shown(lane),
            Lane::Names => {
                let names_people = [Lane::Chat, Lane::Chats, Lane::Parties];
                names_people.iter().any(|lane| self.is_shown(*lane)) && self.nameless().is_some()
            }
            // Read when they are opened, or searched for.
            Lane::Card | Lane::Search | Lane::Older | Lane::Check | Lane::Change => false,
            _ => self.is_shown(lane),
        }
    }

    /// Starts what is due. Returns when the next thing is.
    fn act(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next = Vec::new();
        if self.own.probe_at.is_some_and(|at| at <= now) {
            self.own.probe_at = None;
            let client = self.config.client.clone();
            let player = self.own.player.clone().unwrap_or_default();
            let (limit, cancelled) = (self.tools.timing.answer, Arc::clone(&self.own.cancelled));
            self.spawn(move || What::Probed(probe(&client, &player, limit, &cancelled)));
        }
        next.extend(self.own.probe_at);
        if self.own.view.support == Support::Ready {
            next.extend(self.keep_session(now));
            self.send_next();
            // Names can wait for as long as Xbox asks to be left alone at all.
            let barred = self.own.paces.values().filter_map(|pace| pace.barred).max();
            for lane in LANES {
                let wanted = self.wants(lane);
                let mut at = self.pace(lane).due(wanted, now);
                if lane == Lane::Names {
                    at = at.map(|at| barred.map_or(at, |barred| at.max(barred)));
                }
                match at {
                    Some(at) if at <= now => self.ask(lane),
                    at => next.extend(at),
                }
            }
            // A search is not tried again by itself, but says when it can be.
            let failed = |search: &Search| search.found.failure.is_some();
            if self.own.view.search.as_ref().is_some_and(failed) {
                next.extend(self.pace(Lane::Search).barred.filter(|at| *at > now));
            }
            let is_shown = !self.shown.is_empty();
            let checks = self.own.pending.iter().filter_map(|(id, pending)| {
                Some((id.clone(), pending.check.as_ref()?.due(is_shown, now)?))
            });
            let checks: Vec<_> = checks.collect();
            for (id, at) in checks {
                if at > now {
                    next.push(at);
                    continue;
                }
                if let Some(check) = self.check(&id) {
                    (check.asking, check.asked_at) = (true, Some(now));
                }
                let input = json!({"xuid": id.0});
                self.read(Lane::Check, "person", Some(id), Some(input));
            }
        }
        while let Some(picture) = self.pictures.start(now) {
            self.fetch(picture);
        }
        next.extend(self.pictures.next());
        next.into_iter().min()
    }

    fn check(&mut self, id: &PersonId) -> Option<&mut Pace> {
        self.own.pending.get_mut(id)?.check.as_mut()
    }

    fn fetch(&self, picture: Get) {
        self.spawn(move || {
            let result = picture.run();
            What::Picture(picture.url, picture.px, result)
        });
    }

    fn ask(&mut self, lane: Lane) {
        let (command, about) = match lane {
            Lane::Friends => ("friends", None),
            Lane::Requests => ("requests", None),
            Lane::Chats => ("conversations", None),
            Lane::Parties => ("parties", None),
            Lane::Invites => ("party-invites", None),
            Lane::Chat => (
                "conversation",
                self.own.chat.as_ref().map(|chat| chat.person.clone()),
            ),
            Lane::Card => (
                "person",
                self.own.card.as_ref().map(|card| card.person.clone()),
            ),
            Lane::Search => ("search", None),
            Lane::Names => ("person", self.nameless()),
            Lane::Older | Lane::Check | Lane::Change => return,
        };
        if let (Lane::Names, Some(id)) = (lane, &about) {
            self.own.named.insert(id.clone());
        }
        let input = if lane == Lane::Search {
            let search = self.own.view.search.as_ref();
            search.map(|search| json!({"query": search.query.text}))
        } else {
            about.as_ref().map(|id| json!({"xuid": id.0}))
        };
        let pace = self.pace(lane);
        (pace.asking, pace.outdated) = (true, false);
        pace.asked_at = Some(Instant::now());
        self.read(lane, command, about, input);
    }

    fn read(
        &self,
        lane: Lane,
        command: &'static str,
        about: Option<PersonId>,
        input: Option<Value>,
    ) {
        let asked = self.ask_session(command, about.as_ref(), input.as_ref());
        let call = self.call(command, asked, input);
        let cancelled = Arc::clone(&self.own.cancelled);
        self.spawn(move || {
            let result = call(&cancelled)
                .map_err(Failed::from)
                .and_then(|(bytes, _)| answer(&bytes, &format!("social {command}")));
            What::Answer(lane, about, result)
        });
    }

    /// Asks the process of the open chat, if that is with `about` and can do it.
    fn ask_session(
        &self,
        name: &str,
        about: Option<&PersonId>,
        input: Option<&Value>,
    ) -> Option<Asked> {
        let session = self.own.session.as_ref()?;
        let is_its = Some(&session.person) == about && session::COMMANDS.contains(&name);
        session.ask(name, input.filter(|_| is_its)?)
    }

    /// One call of the client: `asked` already, or else by a process of its own.
    fn call(
        &self,
        name: &'static str,
        asked: Option<Asked>,
        input: Option<Value>,
    ) -> impl FnOnce(&AtomicBool) -> Result<(Vec<u8>, Option<i32>), Failure> + Send + 'static {
        let (program, limit) = (self.command(name), self.tools.timing.answer);
        move |cancelled| {
            match asked.map(|asked| asked.wait(limit)) {
                Some(Heard::Answer(line)) => return Ok((line, None)),
                Some(Heard::Late) => return Err(Failure::Timeout),
                // It may have been done, and is not done twice.
                Some(Heard::Lost) if name != session::READ => return Err(Failure::BadResponse),
                Some(Heard::Lost | Heard::NotBegun) if cancelled.load(Ordering::SeqCst) => {
                    return Err(Failure::Timeout);
                }
                Some(Heard::Lost | Heard::NotBegun) | None => {}
            }
            output(
                program,
                input.map(|input| input.to_string()),
                limit,
                cancelled,
            )
        }
    }

    /// The process for the open chat begins when that is on the screen. It stays
    /// through a short look at something else, and until what it was given to
    /// write is written. Returns when to look at it again.
    fn keep_session(&mut self, now: Instant) -> Option<Instant> {
        let is_seen = self.wants(Lane::Chat);
        self.own.unseen = (!is_seen).then(|| self.own.unseen.unwrap_or(now));
        let until = self.own.unseen;
        let until = until.map(|at| at + self.tools.timing.seconds(UNSEEN));
        let is_wanted = self.own.has_sessions
            && !self.own.leaving
            && self.own.chat_open
            && until.is_none_or(|until| now < until);
        let chat = self.own.chat.as_ref().filter(|_| is_wanted);
        let person = chat.map(|chat| chat.person.clone());
        if let Some(session) = &self.own.session {
            let is_busy = session.is_writing() || self.own.outbox.is_busy_with(&session.person);
            if session.is_over() {
                if session.has_answered() {
                    self.own.session_failures = 0;
                }
                self.own.session = None;
                self.rest_session(now);
            } else if person.as_ref() != Some(&session.person) && !is_busy {
                self.own.session = None;
            }
        }
        let is_time = self.own.session_at.is_none_or(|at| at <= now);
        let is_missing = self.own.session.is_none() && is_seen && is_time;
        let Some(person) = person.filter(|_| is_missing) else {
            return until.filter(|_| is_wanted && self.own.session.is_some());
        };
        let limit = self.tools.timing.answer;
        match Session::start(self.command("chat-session"), person, limit) {
            Ok(session) => self.own.session = Some(session),
            Err(_) => self.rest_session(now),
        }
        None
    }

    fn rest_session(&mut self, now: Instant) {
        let wait = self
            .tools
            .timing
            .seconds(backoff(self.own.session_failures));
        self.own.session_failures = self.own.session_failures.saturating_add(1);
        self.own.session_at = Some(now + wait);
    }

    fn command(&self, name: &str) -> std::process::Command {
        let player = self.own.player.as_deref().unwrap_or_default();
        let mut command = crate::presence::for_player(self.config.client.as_os_str(), player);
        command.args(["social", name]);
        if let Some(language) = &self.config.language {
            command.arg("--language").arg(language);
        }
        command
    }

    fn spawn(&self, work: impl FnOnce() -> What + Send + 'static) {
        let (messages, epoch) = (self.messages.clone(), self.own.epoch);
        std::thread::spawn(move || {
            let _ = messages.send(Message {
                epoch,
                what: work(),
            });
        });
    }

    // What the view asks for.

    fn show(&mut self, parts: Vec<Part>) {
        let before = std::mem::replace(&mut self.shown, parts.into_iter().collect());
        let new: Vec<Part> = self.shown.difference(&before).copied().collect();
        for part in &new {
            self.pace(part.lane()).waiting = false;
        }
        if new
            .iter()
            .any(|part| matches!(part, Part::Friends | Part::Requests))
        {
            // The bar and the window are two programs, with one disk.
            self.recall();
        }
        if !new.is_empty() {
            self.probe_soon();
        }
    }

    /// Whoever looks should not sit out a long wait for the probe.
    fn probe_soon(&mut self) {
        let soon = Instant::now() + self.tools.timing.seconds(1);
        self.own.probe_at = self.own.probe_at.map(|at| at.min(soon));
    }

    fn handle(&mut self, what: What) {
        match what {
            What::Command(command) => self.obey(command),
            What::Change(change, id) => self.change(change, id),
            What::OpenPage(person) => self.open_page(person),
            What::SignedOut => {
                self.pictures.forget();
                super::super::forget(&self.config.cache, self.own.player.as_deref());
                self.own.leaving = true;
                if let Some(session) = &self.own.session {
                    session.cancel();
                }
                // The window switches to nobody right after this.
                self.own
                    .saved
                    .extend([Lane::Friends, Lane::Requests, Lane::Names]);
            }
            What::Probed(result) => self.probed(result),
            What::Answer(lane, about, result) => self.answered(lane, about, result),
            What::Changed(id, result) => self.changed(&id, result),
            What::Sent(id, key, result) => self.sent(&id, key, result),
            What::Marked(id, done) => self.marked(&id, done),
            What::Page(result) => {
                self.own.opening = false;
                self.own.view.page_known |= result.is_ok();
                let (good, text) = match result {
                    Ok(browser) => (true, format!("Xbox's page opens in {browser}.")),
                    Err(why) => (false, why),
                };
                self.notice(None, good, text);
            }
            What::Picture(url, px, result) => {
                if let Some(path) = self.pictures.got(&url, px, result, self.tools.timing) {
                    self.tell(News::Picture { url, path });
                }
            }
            What::Player(_) | What::Forget(_) | What::Stop => {}
        }
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Show(parts) => self.show(parts),
            Command::Refresh => self.refresh(),
            Command::OpenChat(id) => {
                self.keep_found(&id);
                if self.own.chat.as_ref().is_none_or(|chat| chat.person != id) {
                    self.own.chat = Some(Chat {
                        person: id,
                        messages: Listing::default(),
                        has_older: false,
                        loading_older: false,
                        unread: false,
                    });
                    (self.own.chat_id, self.own.older) = (None, None);
                    (self.own.marked, self.own.read_to) = (None, None);
                    let pace = self.pace(Lane::Chat);
                    *pace = Pace {
                        barred: pace.barred,
                        asking: pace.asking,
                        // Another chat's.
                        outdated: pace.asking,
                        ..Pace::default()
                    };
                }
                self.pace(Lane::Chat).waiting = false;
                self.own.chat_open = true;
            }
            Command::CloseChat => self.own.chat_open = false,
            Command::OlderMessages => self.ask_older(),
            Command::SendText(draft) => {
                if draft.epoch == self.own.epoch && draft.key > self.own.last_draft {
                    self.own.last_draft = draft.key;
                    self.enter(draft.key, draft.peer, draft.text);
                }
            }
            Command::SendAgain(key) => {
                if let Some((key, peer)) = self.own.outbox.again(key) {
                    self.check_entered(key, &peer);
                }
            }
            Command::TakeBack(key) => self.own.outbox.take_back(key),
            Command::MarkRead => self.mark_read(),
            Command::OpenCard(id) => {
                self.keep_found(&id);
                self.own.card_open = true;
                let timing = self.tools.timing;
                let same = self.own.card.as_ref().is_some_and(|c| c.person == id);
                let pace = self.pace(Lane::Card);
                let kept = pace.asked_at.map(|at| at + timing.seconds(CARD_KEPT));
                if same && pace.failures == 0 && kept.is_some_and(|at| at > Instant::now()) {
                    return;
                }
                pace.failures = 0;
                pace.again();
                if !same {
                    self.own.card = Some(Card {
                        person: id,
                        status: Status::Loading,
                        failure: None,
                        about: super::About::default(),
                        recent_games: Vec::new(),
                        games_failure: None,
                    });
                }
            }
            Command::CloseCard => self.own.card_open = false,
            Command::Search(query) => self.search(query),
            Command::CloseSearch => {
                self.own.view.search = None;
                let pace = self.pace(Lane::Search);
                (pace.outdated, pace.must) = (pace.asking, false);
            }
            Command::Names(people) => self.own.in_sight = people,
            Command::Picture { url, px } => {
                if let Some(path) = self.pictures.ask(&url, px) {
                    self.tell(News::Picture { url, path });
                }
            }
        }
    }

    /// Each press asks once: a failure is tried again only by the next one.
    fn search(&mut self, query: Query) {
        let view = &mut self.own.view;
        if !view.can_search || view.support != Support::Ready || view.epoch != query.epoch {
            return;
        }
        let same = view.search.as_ref().filter(|last| last.query == query);
        let is_again = same.is_some();
        if same.is_some_and(|last| last.found.failure.is_none()) {
            // It is there, or on its way.
            return;
        }
        view.search = Some(Search {
            query,
            found: Listing::default(),
        });
        let timing = self.tools.timing;
        let pace = self.pace(Lane::Search);
        pace.again();
        if is_again {
            pace.next = pace.asked_at.map(|at| at + timing.seconds(REFRESH_MIN));
        }
        let left = pace.barred_for(timing);
        if left > 0 {
            pace.must = false;
            let failed = Failed {
                failure: Failure::Throttled,
                retry_after: Some(left),
            };
            self.failed(Lane::Search, failed);
        }
    }

    fn refresh(&mut self) {
        let timing = self.tools.timing;
        if self.own.view.support != Support::Ready && self.own.player.is_some() {
            // The client may have been replaced, or the keyring unlocked.
            self.own.probe_at = Some(Instant::now());
        }
        let lanes: Vec<Lane> = self.shown.iter().map(|part| part.lane()).collect();
        for lane in lanes {
            self.pace(lane).hurry(timing);
            self.load_again(lane);
        }
        if self.own.card_open {
            let card = self.pace(Lane::Card);
            card.must |= card.failures > 0;
            card.hurry(timing);
            self.load_again(Lane::Card);
        }
        let checks = self.own.pending.values_mut();
        for check in checks.filter_map(|pending| pending.check.as_mut()) {
            check.hurry(timing);
        }
    }

    /// "Try again" was pressed: a place with nothing in it shows that it is.
    fn load_again(&mut self, lane: Lane) {
        fn load<T>(list: &mut Listing<T>) {
            if list.items.is_empty() && list.failure.is_some() {
                (list.status, list.failure) = (Status::Loading, None);
            }
        }
        let view = &mut self.own.view;
        match lane {
            Lane::Friends => load(&mut view.friends),
            Lane::Requests => load(&mut view.requests),
            Lane::Chats => load(&mut view.chats),
            Lane::Parties => load(&mut view.parties),
            Lane::Invites => load(&mut view.invites),
            Lane::Chat => {
                if let Some(chat) = &mut self.own.chat {
                    load(&mut chat.messages);
                }
            }
            Lane::Card => {
                if let Some(card) = self.own.card.as_mut().filter(|c| c.failure.is_some()) {
                    (card.status, card.failure) = (Status::Loading, None);
                }
            }
            Lane::Search | Lane::Older | Lane::Names | Lane::Check | Lane::Change => {}
        }
    }

    fn open_page(&mut self, person: Option<PersonId>) {
        let Some(player) = self.own.player.clone().filter(|_| !self.own.opening) else {
            return;
        };
        self.own.opening = true;
        let name = person.and_then(|id| self.own.view.person(&id)?.page_name());
        let (state, open) = (self.config.state.clone(), self.tools.open);
        self.spawn(move || What::Page(open(&state, &player, name.as_deref())));
    }

    // Answers.

    fn probed(&mut self, result: Result<Client, Failed>) {
        let failure = match result {
            Ok(client) => {
                self.own.probe_failures = 0;
                let can = |what: &str| client.capabilities.iter().any(|c| c == what);
                self.own.view.messaging = can("send-message-v1");
                self.own.view.can_search = can(SEARCH_CAPABILITY);
                self.own.view.can_add = can(ADD_CAPABILITY);
                self.own.has_sessions = can(session::CAPABILITY);
                let is_ready = can(CAPABILITY);
                self.own.view.player = client.name.or(self.own.view.player.take());
                if is_ready {
                    self.own.view.support = Support::Ready;
                } else {
                    self.own.view.support = Support::TooOld;
                }
                return;
            }
            Err(failed) => failed.failure,
        };
        if failure == Failure::ClientTooOld {
            self.own.view.support = Support::TooOld;
            return;
        }
        // It may just be being replaced, or the keyring locked.
        let wait = self.tools.timing.seconds(backoff(self.own.probe_failures));
        self.own.probe_failures = self.own.probe_failures.saturating_add(1);
        self.own.probe_at = Some(Instant::now() + wait);
        self.own.view.support = Support::Trouble(failure);
    }

    fn answered(&mut self, lane: Lane, about: Option<PersonId>, mut result: Result<Value, Failed>) {
        let is_read = !matches!(lane, Lane::Check | Lane::Older);
        if is_read && !self.pace(lane).asking {
            // From before the client said that the Player is signed out.
            return;
        }
        let failure = result.as_ref().err().map(|failed| failed.failure);
        if failure == Some(Failure::SignedOut) {
            return self.signed_out();
        }
        match (lane, about) {
            (Lane::Check, Some(id)) => return self.checked(&id, result),
            (Lane::Older, Some(id)) => return self.got_older(&id, result),
            (Lane::Names, Some(id)) if failure.is_some_and(Failure::passes) => {
                self.own.named.remove(&id);
            }
            // Nobody has written yet.
            (Lane::Chat, _) if failure == Some(Failure::NotFound) => {
                result = Ok(json!({"messages": []}));
            }
            _ => {}
        }
        let timing = self.tools.timing;
        let pace = self.pace(lane);
        pace.asking = false;
        if std::mem::take(&mut pace.outdated) {
            if let Err(failed) = result {
                if let Some(wait) = asked_wait(failed) {
                    pace.barred = Some(Instant::now() + timing.seconds(wait));
                    if lane == Lane::Search {
                        // The new text has to wait as well, for another press.
                        pace.must = false;
                        self.failed(lane, failed);
                    }
                }
            }
            return;
        }
        let read = result.and_then(|value| {
            let every = value["refresh_after"].as_u64().unwrap_or(0);
            let least = if lane == Lane::Chat {
                CHAT_MIN
            } else {
                LIST_MIN
            };
            self.got(lane, &value)?;
            Ok(if lane == Lane::Names {
                NAMES_APART
            } else {
                every.max(least)
            })
        });
        match read {
            Ok(every) => self.pace(lane).succeeded(timing.seconds(every)),
            Err(failed) => {
                self.pace(lane).failed(failed, timing);
                // One who cannot be looked up does not stop the others.
                self.pace(lane).waiting &= lane != Lane::Names;
                self.pace(lane).must &= lane != Lane::Search;
                self.failed(lane, failed);
            }
        }
        if matches!(lane, Lane::Friends | Lane::Requests) {
            self.save(lane);
        }
    }

    /// Takes in a good answer, or says what is wrong with it.
    fn got(&mut self, lane: Lane, value: &Value) -> Result<(), Failure> {
        let view = &mut self.own.view;
        match lane {
            Lane::Friends => {
                let mut friends: Vec<Person> = items(value, "friends")?;
                for friend in &mut friends {
                    friend.friend.get_or_insert(true);
                }
                for (id, other) in &mut view.others {
                    match friends.iter().find(|friend| friend.id == *id) {
                        // A request that led to this is over, too.
                        Some(friend) => other.request_sent = friend.request_sent,
                        None if other.friend == Some(true) => other.leave_friends(),
                        None => {}
                    }
                }
                view.friends = fresh(friends);
                view.requests_received = count(&value["requests_received"]);
                self.faces();
            }
            Lane::Requests => {
                let mut requests: Vec<Person> = items(value, "requests")?;
                for request in &mut requests {
                    request.friend.get_or_insert(false);
                    request.request_received.get_or_insert(true);
                }
                view.requests_received = u32::try_from(requests.len()).ok();
                for (id, other) in &mut view.others {
                    if !requests.iter().any(|request| request.id == *id) {
                        other.request_received = other.request_received.map(|_| false);
                    }
                }
                view.requests = fresh(requests);
                self.faces();
            }
            Lane::Chats => {
                let mut chats = conversations(&value["primary"], false)?;
                chats.extend(conversations(&value["secondary"], true)?);
                view.chats = fresh(chats);
            }
            Lane::Parties => {
                view.parties = fresh(items(value, "parties")?);
                view.in_party = match value["state"].as_str() {
                    Some("none") => Some(false),
                    Some("in-party") => Some(true),
                    _ => None,
                };
            }
            Lane::Invites => {
                let invites: Vec<Invite> = items(value, "invites")?;
                for invite in &invites {
                    let person = Person::named(invite.person.clone(), invite.gamertag.clone());
                    if view.person(&invite.person).is_none() {
                        view.others.insert(invite.person.clone(), person);
                    } else if self.own.old_names.contains(&invite.person) {
                        let known = view.others.get_mut(&invite.person);
                        known.into_iter().for_each(|known| known.take_name(&person));
                    }
                }
                view.invites = fresh(invites);
            }
            Lane::Chat => self.got_chat(value)?,
            Lane::Card => self.got_card(value)?,
            Lane::Search => {
                let mut found: Vec<Person> = items(value, "people")?;
                if value["partial"] == true {
                    // As in a card, some fields may be mere defaults.
                    found = found.into_iter().map(Person::only_who).collect();
                }
                // A search may be behind: it does not overrule a list or a card.
                for person in &found {
                    if let Some(known) = view.others.get_mut(&person.id) {
                        known.fill_in(person);
                        if self.own.old_names.contains(&person.id) {
                            known.take_name(person);
                        }
                    }
                }
                if let Some(search) = &mut view.search {
                    search.found = fresh(found);
                }
                let chat = self.own.chat.iter().filter(|_| self.own.chat_open);
                let card = self.own.card.iter().filter(|_| self.own.card_open);
                let open = chat.map(|chat| &chat.person);
                let open: Vec<_> = open.chain(card.map(|card| &card.person)).cloned().collect();
                for id in open {
                    self.keep_found(&id);
                }
            }
            Lane::Names => {
                if let Some(person) = person_in(value) {
                    self.own.old_names.remove(&person.id);
                    self.learn(person.clone());
                    self.save_name(person.only_who());
                } else if let Some(person) = read_person(value) {
                    let named = Person::named(person.id, person.gamertag);
                    let known = view.others.get(&named.id).cloned();
                    let mut who = known.unwrap_or_else(|| named.clone());
                    who.take_name(&named);
                    self.learn(who.clone());
                    self.save_name(who.only_who());
                }
            }
            Lane::Older | Lane::Check | Lane::Change => {}
        }
        Ok(())
    }

    fn failed(&mut self, lane: Lane, failed: Failed) {
        fn mark<T>(list: &mut Listing<T>, failed: Failed) {
            list.status = failed.failure.status(failed.retry_after);
            list.failure = Some(failed.failure);
            if list.status == Status::SignInNeeded {
                list.items.clear();
                list.as_of = None;
            }
        }
        let view = &mut self.own.view;
        match lane {
            Lane::Friends => mark(&mut view.friends, failed),
            Lane::Requests => mark(&mut view.requests, failed),
            Lane::Chats => mark(&mut view.chats, failed),
            Lane::Parties => {
                mark(&mut view.parties, failed);
                // It is over sooner than any list is old.
                view.parties.items.clear();
                view.in_party = None;
            }
            Lane::Invites => {
                mark(&mut view.invites, failed);
                view.invites.items.clear();
            }
            Lane::Chat => {
                if let Some(chat) = &mut self.own.chat {
                    mark(&mut chat.messages, failed);
                }
            }
            Lane::Card => {
                if let Some(card) = &mut self.own.card {
                    card.status = failed.failure.status(failed.retry_after);
                    card.failure = Some(failed.failure);
                }
            }
            Lane::Search => {
                if let Some(search) = &mut view.search {
                    mark(&mut search.found, failed);
                }
            }
            Lane::Older | Lane::Names | Lane::Check | Lane::Change => {}
        }
    }

    /// The client knows no sign-in for this Player: nothing of theirs stays,
    /// here or on the disk.
    fn signed_out(&mut self) {
        self.pictures.forget();
        super::super::forget(&self.config.cache, self.own.player.as_deref());
        let failed = Failed::from(Failure::SignedOut);
        let own = &mut self.own;
        own.cancelled.store(true, Ordering::SeqCst);
        let was_waiting = own.outbox.has_waiting();
        if let Some(session) = &own.session {
            session.cancel();
        }
        self.own = Own {
            epoch: own.epoch,
            player: own.player.take(),
            view: View {
                epoch: own.epoch,
                support: Support::Ready,
                page_known: own.view.page_known,
                ..View::default()
            },
            // What the client can do is not known any more either.
            probe_at: Some(Instant::now()),
            last_draft: own.last_draft,
            ..Own::default()
        };
        let timing = self.tools.timing;
        for lane in LANES {
            // Showing it again asks again.
            self.pace(lane).failed(failed, timing);
            self.failed(lane, failed);
        }
        if was_waiting {
            self.lost(false);
        }
    }

    fn faces(&mut self) {
        let view = &self.own.view;
        let people = view.friends.items.iter().chain(&view.requests.items);
        let faces = people.filter_map(|person| person.picture.as_ref());
        self.pictures.ahead(faces, FACE_PX);
    }

    // People.

    /// Somebody a chat or a party names and nobody knows yet, or else somebody
    /// known from the disk alone.
    fn nameless(&self) -> Option<PersonId> {
        let view = &self.own.view;
        let looked_up = self.own.named.len();
        if looked_up >= MOST_NAMES {
            return None;
        }
        let chats = view.chats.items.iter().filter_map(Conversation::person);
        let open = self.own.chat.iter().filter(|_| self.own.chat_open);
        let parties = view.parties.items.iter();
        let members = parties.flat_map(|p| p.members.iter().filter_map(|m| m.person.as_ref()));
        let people = open
            .map(|chat| &chat.person)
            .chain(&self.own.in_sight)
            .chain(members)
            .chain(chats)
            .filter(|id| id.0 != "0" && !self.own.named.contains(*id));
        let is_open = |id: &PersonId| {
            let chat = self.own.chat.as_ref().filter(|_| self.own.chat_open);
            chat.is_some_and(|chat| chat.person == *id)
        };
        let old = |id: &&PersonId| {
            self.own.old_names.contains(*id) && (is_open(id) || looked_up < MOST_KNOWN)
        };
        let mut unknown = people.clone().filter(|id| view.person(id).is_none());
        // Whether one can write to them comes before anybody's name.
        let first = people.clone().find(|id| is_open(id) && old(id));
        first
            .or_else(|| unknown.next())
            .or_else(|| people.clone().find(old))
            .cloned()
    }

    /// What is known about somebody stays when the list that has them goes.
    fn keep(&mut self, id: &PersonId) {
        if let Some(person) = self.own.view.person(id).cloned() {
            self.own.view.others.insert(id.clone(), person);
        }
    }

    /// The same for somebody who is open and whom only a search has found. A list
    /// that others are in says itself when they are gone.
    fn keep_found(&mut self, id: &PersonId) {
        let view = &self.own.view;
        let mut lists = view.friends.items.iter().chain(&view.requests.items);
        if !lists.any(|person| person.id == *id) {
            self.keep(id);
        }
    }

    /// Takes in what Xbox says now about one person.
    fn learn(&mut self, person: Person) {
        let view = &mut self.own.view;
        let put = |list: &mut Vec<Person>, belongs: Option<bool>| {
            if belongs == Some(false) {
                list.retain(|other| other.id != person.id);
            } else if let Some(entry) = list.iter_mut().find(|other| other.id == person.id) {
                *entry = person.clone();
            }
        };
        put(&mut view.friends.items, person.friend);
        let waited = view.requests.items.len();
        put(&mut view.requests.items, person.request_received);
        let gone = (waited - view.requests.items.len()) as u32;
        view.requests_received = view.requests_received.map(|n| n.saturating_sub(gone));
        view.others.insert(person.id.clone(), person);
    }

    /// As [`Worker::learn`], from an answer without the person's presence.
    fn relearn(&mut self, now: &Person) {
        let Some(mut person) = self.own.view.person(&now.id).cloned() else {
            return;
        };
        person.friend = now.friend.or(person.friend);
        person.favorite = now.favorite.or(person.favorite);
        person.request_received = now.request_received.or(person.request_received);
        person.request_sent = now.request_sent.or(person.request_sent);
        person.blocked = now.blocked.or(person.blocked);
        self.learn(person);
    }

    fn got_card(&mut self, value: &Value) -> Result<(), Failure> {
        let person = read_person(value).ok_or(Failure::BadResponse)?;
        let Some(card) = self.own.card.as_mut().filter(|c| c.person == person.id) else {
            return Ok(());
        };
        let raw = &value["person"];
        let error = &value["recent_games_error"];
        *card = Card {
            person: person.id.clone(),
            status: Status::Ready,
            failure: None,
            about: serde_json::from_value(raw.clone()).unwrap_or_default(),
            recent_games: entries(&value["recent_games"]).unwrap_or_default(),
            games_failure: error["code"].as_str().map(Failure::parse),
        };
        let is_known = self.own.view.person(&person.id).is_some();
        // Some of its fields may be mere defaults.
        if value["partial"] != true || !is_known {
            self.learn(person.clone());
        }
        // Whoever was only found by a search is not kept.
        if value["partial"] != true && self.own.old_names.remove(&person.id) {
            self.save_name(person.only_who());
        }
        Ok(())
    }

    // Changes.

    fn change(&mut self, change: Change, id: PersonId) {
        if self.own.pending.contains_key(&id) || self.own.view.support != Support::Ready {
            return;
        }
        let timing = self.tools.timing;
        let left = self.pace(Lane::Change).barred_for(timing);
        if left > 0 {
            let failed = Failed {
                failure: Failure::Throttled,
                retry_after: Some(left),
            };
            return self.not_done(change, &id, failed);
        }
        // A list that comes before the answer may be without them.
        self.keep(&id);
        let name = change.command();
        let program = self.command(name);
        let line = json!({"xuid": id.0}).to_string();
        let limit = timing.answer;
        let about = id.clone();
        self.spawn(move || {
            // Never cancelled: it would not be known whether it was done.
            let never = AtomicBool::new(false);
            let result = output(program, Some(line), limit, &never);
            What::Changed(about, written(result, &format!("social {name}")))
        });
        let pending = Pending {
            change,
            check: None,
        };
        self.own.pending.insert(id, pending);
    }

    fn changed(&mut self, id: &PersonId, result: Result<Value, Refusal>) {
        let Some(change) = self.own.pending.get(id).map(|pending| pending.change) else {
            return;
        };
        let name = self.own.view.name(id).to_string();
        match result {
            Ok(value) if value["status"] == "changed" => {
                self.own.pending.remove(id);
                let now = read_person(&value).filter(|person| person.id == *id);
                match &now {
                    Some(now) => self.relearn(now),
                    // Xbox does not know them any more.
                    None if change == Change::RemoveFriend => self.apply(change, id),
                    None => self.apply(Change::Decline, id),
                }
                self.notice(Some(id), false, change.changed(&name, now.as_ref()));
                self.read_again(id);
            }
            Ok(_) => {
                self.own.pending.remove(id);
                self.apply(change, id);
                self.notice(Some(id), true, change.done(&name));
                self.read_again(id);
            }
            Err(Refusal { failed, .. }) if failed.failure == Failure::SignedOut => {
                self.signed_out();
            }
            Err(refusal) => {
                if let Some(wait) = asked_wait(refusal.failed) {
                    let until = Instant::now() + self.tools.timing.seconds(wait);
                    self.pace(Lane::Change).barred = Some(until);
                }
                if refusal.unknown {
                    let check = Pace {
                        must: true,
                        ..Pace::default()
                    };
                    let pending = Pending {
                        change,
                        check: Some(check),
                    };
                    self.own.pending.insert(id.clone(), pending);
                    self.notice(Some(id), false, change.unknown(&name));
                    self.read_again(id);
                } else {
                    self.own.pending.remove(id);
                    self.not_done(change, id, refusal.failed);
                }
            }
        }
    }

    fn not_done(&mut self, change: Change, id: &PersonId, failed: Failed) {
        let mut why = failed.failure.message().to_string();
        if let Some(wait) = asked_wait(failed) {
            let wait = match wait {
                1 => "a second".into(),
                2..=90 => format!("{wait} seconds"),
                _ => format!("{} minutes", wait.div_ceil(60)),
            };
            why = format!("{why}. Try again in {wait}");
        }
        let text = change.not_done(self.own.view.name(id), &why);
        self.notice(Some(id), false, text);
    }

    /// The change was made: shows it before the lists are read again.
    fn apply(&mut self, change: Change, id: &PersonId) {
        if let Some(mut person) = self.own.view.person(id).cloned() {
            change.apply(&mut person);
            self.learn(person);
        }
        if change != Change::Accept {
            return;
        }
        // The new friend, until the list with them is there.
        let view = &mut self.own.view;
        let is_there = view.friends.items.iter().any(|friend| friend.id == *id);
        if let Some(person) = view.others.get(id).filter(|_| !is_there) {
            let person = person.clone();
            view.friends.items.push(person);
        }
    }

    /// The lists and the card that a change may have made old.
    fn read_again(&mut self, id: &PersonId) {
        let view = &self.own.view;
        let has = [
            (Lane::Friends, view.friends.as_of.is_some()),
            (Lane::Requests, view.requests.as_of.is_some()),
        ];
        for (lane, has) in has {
            if has || self.is_shown(lane) {
                self.pace(lane).again();
            }
        }
        let card = self.own.card.as_ref();
        if card.is_some_and(|card| card.person == *id && self.own.card_open) {
            self.pace(Lane::Card).again();
        }
        let search = self.pace(Lane::Search);
        // One whose text is gone is not asked again.
        if search.asking && !search.outdated {
            search.again();
        }
    }

    /// Somebody a change was not certain for.
    fn checked(&mut self, id: &PersonId, result: Result<Value, Failed>) {
        let timing = self.tools.timing;
        let Some(change) = self.own.pending.get(id).map(|pending| pending.change) else {
            return;
        };
        let sure = result.and_then(|value| {
            let person = person_in(&value).filter(|person| person.id == *id);
            let person = person.ok_or(Failure::Unavailable)?;
            let done = change.is_done(&person).ok_or(Failure::Unavailable)?;
            Ok((person, done))
        });
        match sure {
            Ok((person, done)) => {
                self.own.pending.remove(id);
                self.learn(person);
                let name = self.own.view.name(id).to_string();
                let text = if done {
                    change.done(&name)
                } else {
                    change.not_done(&name, "You can try again")
                };
                self.notice(Some(id), done, text);
            }
            Err(failed) => {
                if let Some(check) = self.check(id) {
                    check.asking = false;
                    check.failed(failed, timing);
                    // Whatever the reason is, only an answer ends this.
                    check.waiting = false;
                }
            }
        }
    }

    // The open chat.

    /// A message was entered. From here on it is shown, also when it cannot go
    /// out.
    fn enter(&mut self, key: u64, peer: PersonId, text: String) {
        self.own.outbox.add(key, peer.clone(), text);
        self.check_entered(key, &peer);
    }

    fn check_entered(&mut self, key: u64, peer: &PersonId) {
        let is_ready = self.own.view.support == Support::Ready && !self.own.leaving;
        if !(is_ready && self.is_open(peer) && !self.own.pending.contains_key(peer)) {
            self.not_sent(peer, key, NOT_THEN.into());
        }
    }

    fn is_open(&self, person: &PersonId) -> bool {
        let chat = self.own.chat.as_ref().filter(|_| self.own.chat_open);
        chat.is_some_and(|chat| chat.person == *person)
    }

    /// Gives what waits to the client, for as long as it may go out.
    fn send_next(&mut self) {
        loop {
            let own = &mut self.own;
            let chat = own.chat.as_ref().filter(|c| c.messages.as_of.is_some());
            own.outbox.go_on(|peer| {
                let chat = chat.filter(|chat| chat.person == *peer)?;
                let messages = chat.messages.items.iter();
                Some(messages.filter_map(|m| m.id.clone()).collect())
            });
            let served = own.session.as_ref().map(|session| &session.person);
            let is_held_up = |peer: &PersonId| own.leaving || own.pending.contains_key(peer);
            let Some(next) = own.outbox.next(served, is_held_up) else {
                return;
            };
            let wait = seconds_until(own.send_after, self.tools.timing);
            if !own.view.can_write(&next.peer) {
                self.not_sent(&next.peer, next.key, NOT_THEN.into());
            } else if wait > 0 {
                let why = format!("Xbox asked to wait {wait} seconds before sending again.");
                self.not_sent(&next.peer, next.key, why);
            } else {
                self.give(next);
            }
        }
    }

    fn give(&mut self, next: Next) {
        let Next { key, peer, .. } = next;
        let input = json!({"xuid": peer.0, "text": next.text});
        let mut line = input.clone();
        if let Some(behind) = next.behind {
            line["behind"] = behind.into();
        }
        let asked = self.ask_session("send-message", Some(&peer), Some(&line));
        let request = asked.as_ref().map(|asked| asked.number);
        self.own.outbox.give(key, request);
        let call = self.call("send-message", asked, Some(input));
        let (went, turn) = mpsc::channel();
        let before = self.own.turn.replace(turn);
        let before = before.filter(|_| next.behind.is_some());
        let (messages, epoch) = (self.messages.clone(), self.own.epoch);
        std::thread::spawn(move || {
            // After the one before it, and not at all if that one is stuck: then
            // this one is held already.
            if before.is_some_and(|before| before.recv() != Ok(true)) {
                return;
            }
            // Never cancelled: it would not be known whether it arrived.
            let result = written(call(&AtomicBool::new(false)), "social send-message");
            let (is_ok, id) = (
                result.is_ok(),
                result.map(|value| opaque(&value["message_id"])),
            );
            let _ = messages.send(Message {
                epoch,
                what: What::Sent(peer, key, id),
            });
            let _ = went.send(is_ok);
        });
    }

    fn sent(&mut self, peer: &PersonId, key: u64, result: Result<Option<Id>, Refusal>) {
        if !self.own.outbox.is_sending(key) {
            // The sign-in went meanwhile, and what was shown with it.
            if let Err(error) = result {
                self.lost(error.unknown);
            }
            return;
        }
        if !matches!(&result, Err(error) if !error.unknown) {
            let timing = self.tools.timing;
            self.pace(Lane::Chats).soon(timing);
            if self.own.chat.as_ref().is_some_and(|c| c.person == *peer) {
                self.pace(Lane::Chat).again();
            }
        }
        let chat = self.own.chat.as_ref().filter(|c| c.person == *peer);
        let messages = chat.map_or(&[][..], |chat| &chat.messages.items);
        let error = match result {
            Ok(id) => return self.own.outbox.sent(key, id, messages),
            Err(error) => error,
        };
        if let Some(wait) = asked_wait(error.failed) {
            self.own.send_after = Some(Instant::now() + self.tools.timing.seconds(wait));
        }
        if error.unknown {
            if self.own.outbox.uncertain(key, messages) {
                return;
            }
            let name = self.own.view.name(peer);
            let text =
                format!("Delivery to {name} uncertain. Check the chat before sending again.");
            return self.say_unseen(peer, text);
        }
        let why = match error.failed.failure {
            // Theirs or the Player's: the client does not say.
            Failure::Forbidden => "Xbox's privacy and safety settings do not allow it.".into(),
            failure => format!("{}.", failure.message().trim_end_matches('.')),
        };
        self.not_sent(peer, key, why);
    }

    fn not_sent(&mut self, peer: &PersonId, key: u64, why: String) {
        let text = format!("Message to {} not sent. {why}", self.own.view.name(peer));
        self.own.outbox.stuck(key, Delivery::NotSent(why));
        self.say_unseen(peer, text);
    }

    /// The chat says it itself, if it is on the screen.
    fn say_unseen(&mut self, peer: &PersonId, text: String) {
        if !(self.is_open(peer) && self.is_shown(Lane::Chat)) {
            self.notice(Some(peer), false, text);
        }
    }

    fn got_chat(&mut self, value: &Value) -> Result<(), Failure> {
        let new: Vec<super::Message> = items(value, "messages")?;
        let next = value["next"].as_str().map(str::to_string);
        let asked_at = self.pace(Lane::Chat).asked_at;
        let Some(chat) = &mut self.own.chat else {
            return Ok(());
        };
        let old = std::mem::take(&mut chat.messages.items);
        let (messages, kept) = joined(old, new);
        if !kept {
            self.own.older = next;
            chat.loading_older = false;
        }
        chat.messages = fresh(messages);
        if let Some(asked_at) = asked_at {
            let outbox = &mut self.own.outbox;
            outbox.read(&chat.person, &chat.messages.items, asked_at);
        }
        chat.has_older = self.own.older.is_some();
        self.own.chat_id = opaque(&value["id"]);
        let read_to = opaque(&value["read_to"]);
        chat.unread = newest_from_others(chat).is_some_and(|id| {
            let read = [&read_to, &self.own.read_to].into_iter().flatten();
            read.map(Id::order).all(|read| id.order() > read)
        });
        Ok(())
    }

    fn ask_older(&mut self) {
        let Some(next) = self.own.older.clone() else {
            return;
        };
        let timing = self.tools.timing;
        let barred = self.pace(Lane::Chat).barred_for(timing);
        let Some(chat) = self.own.chat.as_mut() else {
            return;
        };
        if barred > 0 || std::mem::replace(&mut chat.loading_older, true) {
            return;
        }
        let about = Some(chat.person.clone());
        self.pace(Lane::Older).outdated = false;
        // The answer has to say what it goes before.
        let input = json!({"xuid": about.as_ref().map(|id| &id.0), "next": next});
        let asked = self.ask_session("conversation", about.as_ref(), Some(&input));
        let call = self.call("conversation", asked, Some(input));
        let cancelled = Arc::clone(&self.own.cancelled);
        self.spawn(move || {
            let result = call(&cancelled)
                .map_err(Failed::from)
                .and_then(|(bytes, _)| answer(&bytes, "social conversation"))
                .map(|mut value| {
                    value["before"] = next.into();
                    value
                });
            What::Answer(Lane::Older, about, result)
        });
    }

    fn got_older(&mut self, about: &PersonId, result: Result<Value, Failed>) {
        let Some(chat) = self.own.chat.as_mut().filter(|c| c.person == *about) else {
            return;
        };
        let value = match result {
            Ok(value) => value,
            Err(failed) => {
                chat.loading_older = false;
                if let Some(wait) = asked_wait(failed) {
                    let until = Instant::now() + self.tools.timing.seconds(wait);
                    self.pace(Lane::Chat).barred = Some(until);
                }
                self.notice(
                    None,
                    false,
                    format!(
                        "Older messages could not be read. {}.",
                        failed.failure.message()
                    ),
                );
                return;
            }
        };
        // What is shown begins somewhere else by now.
        if value["before"].as_str() != self.own.older.as_deref() {
            return;
        }
        chat.loading_older = false;
        let mut messages: Vec<super::Message> = items(&value, "messages").unwrap_or_default();
        let first = chat.messages.items.first().and_then(|m| m.id.clone());
        messages.retain(|m| match (&m.id, &first) {
            (Some(id), Some(first)) => id.order() < first.order(),
            _ => true,
        });
        messages.append(&mut chat.messages.items);
        chat.messages.items = messages;
        self.own.older = value["next"].as_str().map(str::to_string);
        chat.has_older = self.own.older.is_some();
    }

    fn mark_read(&mut self) {
        let chat = self.own.chat.as_ref().filter(|chat| chat.unread);
        let Some(message) = chat.and_then(newest_from_others).cloned() else {
            return;
        };
        let person = self.own.chat.as_ref().map(|chat| chat.person.clone());
        let Some(chat) = self.own.chat_id.clone() else {
            return;
        };
        if self.own.marked.as_ref() == Some(&message) {
            return;
        }
        self.own.marked = Some(message.clone());
        let input = json!({"conversation_id": chat.0, "message_id": message.0});
        let asked = self.ask_session("mark-read", person.as_ref(), Some(&input));
        let call = self.call("mark-read", asked, Some(input));
        self.spawn(move || {
            let result = call(&AtomicBool::new(false));
            What::Marked(chat, written(result, "social mark-read").is_ok())
        });
    }

    fn marked(&mut self, id: &Id, done: bool) {
        // Not sent again by itself: the next message brings the next one.
        if !done {
            return;
        }
        if self.own.chat_id.as_ref() == Some(id) {
            self.own.read_to.clone_from(&self.own.marked);
            if let Some(chat) = &mut self.own.chat {
                chat.unread = newest_from_others(chat) != self.own.marked.as_ref();
            }
        }
        let chats = self.own.view.chats.items.iter_mut();
        for chat in chats.filter(|chat| chat.id.as_ref() == Some(id)) {
            chat.unread = false;
        }
        let pace = self.pace(Lane::Chats);
        if pace.asking {
            pace.again();
        }
    }

    // The disk.

    fn save(&mut self, lane: Lane) {
        let Some(player) = &self.own.player else {
            return;
        };
        let dir = saved::dir(&self.config.cache, player);
        let view = &self.own.view;
        let (name, list) = match lane {
            Lane::Friends => (FRIENDS_FILE, &view.friends),
            _ => (REQUESTS_FILE, &view.requests),
        };
        let pace = self.own.paces.get(&lane).cloned().unwrap_or_default();
        let left = pace.barred_for(self.tools.timing);
        let barred = left > 0;
        if !barred && list.status != Status::Ready {
            return;
        }
        let kept = Kept {
            items: list.items.clone(),
            received: view.requests_received,
            as_of: list.as_of,
            barred,
        };
        let wait = if barred {
            left
        } else {
            seconds_until(pace.next, self.tools.timing)
        };
        // The window deletes those of a Player who signs out, and they must
        // not come back.
        if self.own.saved.insert(lane) || saved::is_there(&dir, name) {
            saved::write(&dir, name, wait, &kept);
        }
    }

    /// Adds one name to those on the disk. Another game or the window may have
    /// put some there meanwhile.
    fn save_name(&mut self, who: Person) {
        let Some(player) = self.own.player.as_ref().filter(|_| !self.own.leaving) else {
            return;
        };
        if who.gamertag.is_none() && who.plain_gamertag.is_none() {
            return;
        }
        let dir = saved::dir(&self.config.cache, player);
        // As in `save`.
        if !(self.own.saved.insert(Lane::Names) || saved::is_there(&dir, NAMES_FILE)) {
            return;
        }
        let mut names = kept_names(&dir);
        names.retain(|kept| kept.who.id != who.id);
        let at = now_unix();
        names.insert(0, KeptName { who, at });
        names.truncate(MOST_KEPT);
        saved::write(&dir, NAMES_FILE, 0, &names);
    }

    fn recall_names(&mut self, dir: &Path) {
        for KeptName { who, .. } in kept_names(dir) {
            if !self.own.view.others.contains_key(&who.id) {
                self.own.old_names.insert(who.id.clone());
                self.own.view.others.insert(who.id.clone(), who);
            }
        }
    }

    /// Takes the lists from the disk that are newer than those here.
    fn recall(&mut self) {
        let Some(player) = &self.own.player else {
            return;
        };
        let dir = saved::dir(&self.config.cache, player);
        self.recall_names(&dir);
        let timing = self.tools.timing;
        for (lane, name) in [
            (Lane::Friends, FRIENDS_FILE),
            (Lane::Requests, REQUESTS_FILE),
        ] {
            let Some((kept, left)) = saved::read::<Kept>(&dir, name) else {
                continue;
            };
            let until = (left > 0).then(|| Instant::now() + timing.seconds(left));
            let view = &mut self.own.view;
            let list = match lane {
                Lane::Friends => &mut view.friends,
                _ => &mut view.requests,
            };
            if kept.as_of > list.as_of {
                *list = Listing {
                    status: if left > 0 && !kept.barred {
                        Status::Ready
                    } else {
                        Status::Loading
                    },
                    items: kept.items,
                    as_of: kept.as_of,
                    ..Listing::default()
                };
                view.requests_received = kept.received.or(view.requests_received);
                let pace = self.pace(lane);
                if !kept.barred {
                    pace.next = pace.next.max(until);
                    pace.old_at = until.map(|at| at + timing.seconds(2 * LIST_MIN));
                    pace.must &= until.is_none();
                }
            }
            if kept.barred && until.is_some() {
                let pace = self.pace(lane);
                pace.barred = pace.barred.max(until);
                self.failed(
                    lane,
                    Failed {
                        failure: Failure::Throttled,
                        retry_after: Some(left),
                    },
                );
            }
        }
        self.faces();
    }

    // Telling.

    fn tell(&mut self, news: News) {
        let epoch = self.own.epoch;
        (self.updates)(Update { epoch, news });
    }

    fn notice(&mut self, person: Option<&PersonId>, good: bool, text: String) {
        self.say();
        self.tell(News::Notice(Notice {
            person: person.cloned(),
            good,
            text,
        }));
    }

    /// Tells the view, if it is another one than the last.
    fn say(&mut self) {
        let view = self.finished();
        if self.said.as_deref() == Some(&view) {
            return;
        }
        let view = Arc::new(view);
        self.said = Some(Arc::clone(&view));
        self.tell(News::View(view));
    }

    /// The view with what depends on the time and on the rest.
    fn finished(&self) -> View {
        let mut view = self.own.view.clone();
        view.busy = self.own.pending.keys().cloned().collect();
        view.chat.clone_from(&self.own.chat);
        view.chat.take_if(|_| !self.own.chat_open);
        if let Some(chat) = &mut view.chat {
            view.outbox = self.own.outbox.to_draw(&chat.person);
            self.own.outbox.hide(&chat.person, &mut chat.messages.items);
        }
        view.card.clone_from(&self.own.card);
        view.card.take_if(|_| !self.own.card_open);
        let trouble = match view.support {
            Support::TooOld => Some(Failure::ClientTooOld),
            Support::Trouble(failure) => Some(failure),
            Support::Asking | Support::Ready => None,
        };
        self.finish(Lane::Friends, &mut view.friends, trouble);
        self.finish(Lane::Requests, &mut view.requests, trouble);
        self.finish(Lane::Chats, &mut view.chats, trouble);
        self.finish(Lane::Parties, &mut view.parties, trouble);
        self.finish(Lane::Invites, &mut view.invites, trouble);
        if let Some(search) = &mut view.search {
            self.finish(Lane::Search, &mut search.found, trouble);
        }
        if let Some(chat) = &mut view.chat {
            self.finish(Lane::Chat, &mut chat.messages, trouble);
        }
        if let Some(card) = &mut view.card {
            self.finish_status(Lane::Card, &mut card.status, &mut card.failure, trouble);
        }
        view
    }

    fn finish<T>(&self, lane: Lane, list: &mut Listing<T>, trouble: Option<Failure>) {
        self.finish_status(lane, &mut list.status, &mut list.failure, trouble);
        let old_at = self.own.paces.get(&lane).and_then(|pace| pace.old_at);
        let is_old = old_at.is_none_or(|at| Instant::now() >= at);
        list.stale = list.as_of.is_some() && (list.status != Status::Ready || is_old);
    }

    fn finish_status(
        &self,
        lane: Lane,
        status: &mut Status,
        failure: &mut Option<Failure>,
        trouble: Option<Failure>,
    ) {
        if trouble.is_some() {
            *failure = trouble;
            *status = trouble.map_or(*status, |why| why.status(None));
        }
        let Some(pace) = self.own.paces.get(&lane) else {
            return;
        };
        // Such as when the Player was shown before.
        if *status == Status::Loading && pace.barred_for(self.tools.timing) > 0 {
            *failure = Some(Failure::Throttled);
            *status = Status::Throttled { retry_after_s: 0 };
        }
        if let Status::Throttled { retry_after_s } = status {
            *retry_after_s = pace.barred_for(self.tools.timing);
        }
    }
}

/// What a write came to.
fn written(result: Result<(Vec<u8>, Option<i32>), Failure>, which: &str) -> Result<Value, Refusal> {
    let bytes = match result {
        Ok((bytes, _)) => bytes,
        Err(failure) => {
            return Err(Refusal {
                failed: failure.into(),
                // It never ran.
                unknown: failure != Failure::ClientMissing,
            });
        }
    };
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if value["schema"] == 1 && value["command"] == which && value["status"] == "changed" {
        return Ok(value);
    }
    answer(&bytes, which).map_err(|failed| Refusal {
        failed,
        unknown: value["outcome"] != "not-done",
    })
}

fn items<T: DeserializeOwned>(value: &Value, name: &str) -> Result<Vec<T>, Failure> {
    entries(&value[name]).ok_or(Failure::BadResponse)
}

fn fresh<T>(items: Vec<T>) -> Listing<T> {
    Listing {
        status: Status::Ready,
        items,
        as_of: Some(now_unix()),
        ..Listing::default()
    }
}

fn count(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn opaque(value: &Value) -> Option<Id> {
    Some(Id(value.as_str()?.to_string()))
}

fn read_person(value: &Value) -> Option<Person> {
    serde_json::from_value(value["person"].clone()).ok()
}

/// The person of an answer that has no fields that may be mere defaults.
fn person_in(value: &Value) -> Option<Person> {
    read_person(value).filter(|_| value["partial"] != true)
}

fn conversations(folder: &Value, from_stranger: bool) -> Result<Vec<Conversation>, Failure> {
    let raw = folder["conversations"]
        .as_array()
        .ok_or(Failure::BadResponse)?;
    let read = |raw: &Value| Conversation {
        id: opaque(&raw["id"]),
        people: entries(&raw["people"]).unwrap_or_default(),
        one_to_one: raw["type"] == "OneToOne",
        unread: raw["unread"] == true,
        muted: raw["muted"] == true,
        from_stranger,
        last: serde_json::from_value(raw["last"].clone()).ok(),
    };
    Ok(raw.iter().map(read).collect())
}

/// The names on the disk, the newest first. Not those that are too old, or from
/// the future: the clock was wrong then, or is now.
fn kept_names(dir: &Path) -> Vec<KeptName> {
    let names = saved::read::<Vec<KeptName>>(dir, NAMES_FILE);
    let mut names = names.map(|(names, _)| names).unwrap_or_default();
    let now = now_unix();
    names.retain(|kept| now.checked_sub(kept.at).is_some_and(|age| age < NAME_KEPT));
    names
}

fn newest_from_others(chat: &Chat) -> Option<&Id> {
    let mut messages = chat.messages.items.iter().rev();
    messages.find(|m| !m.mine)?.id.as_ref()
}

/// The newest page with the older ones that were read before, and whether any
/// of those are still there. When so much was written that something is missing
/// between the two, the older ones go.
fn joined(old: Vec<super::Message>, new: Vec<super::Message>) -> (Vec<super::Message>, bool) {
    let first = new.first().and_then(|m| m.id.clone());
    let last = old.last().and_then(|m| m.id.clone());
    let (Some(first), Some(last)) = (first, last) else {
        return (new, false);
    };
    if last.order() < first.order() {
        return (new, false);
    }
    let is_older = |m: &super::Message| m.id.as_ref().is_some_and(|id| id.order() < first.order());
    let mut all: Vec<_> = old.into_iter().filter(is_older).collect();
    let kept = !all.is_empty();
    all.extend(new);
    (all, kept)
}
