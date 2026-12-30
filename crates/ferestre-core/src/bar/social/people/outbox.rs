//! The messages of the Player that are not in the chat as Xbox gives it yet:
//! those on their way, and those that did not arrive.
//!
//! One is shown from when it was entered until a reading of the chat has it. In
//! between a reading must neither show it twice nor take it away, although for a
//! while nobody knows which of the Player's messages in there it is: Xbox names it
//! only in the answer to it.

use super::{lines_of, Id, Message, PersonId};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Readings that lack a message Xbox has taken, until it is no longer shown for
/// that.
const MISSED: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// For the ones before it.
    Waiting,
    Sending,
    /// Xbox has it.
    Sent,
    /// Why, as a sentence.
    NotSent(String),
    /// The one before it is stuck.
    Held,
    /// Xbox may have it.
    Uncertain,
}

/// One message of [`super::View::outbox`].
#[derive(Clone, PartialEq, Eq)]
pub struct Outgoing {
    key: u64,
    peer: PersonId,
    text: String,
    delivery: Delivery,
    /// The client has it, by a request with this number if by the process of the
    /// chat.
    given: Option<Option<u64>>,
    /// The newest message in the chat before this one went out, without an ID if
    /// there was none. `None`: the chat was not known yet.
    after: Option<Id>,
    /// The chat was first read while it was on its way, and it may have been in
    /// there already.
    is_vague: bool,
    /// What Xbox calls it.
    id: Option<Id>,
    /// When it went out, or when Xbox had it.
    since: Option<Instant>,
    missed: u8,
}

impl fmt::Debug for Outgoing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Outgoing({:?})", self.delivery)
    }
}

impl Outgoing {
    /// For [`super::Command::SendAgain`] and [`super::Command::TakeBack`]. No two
    /// have the same.
    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn delivery(&self) -> &Delivery {
        &self.delivery
    }

    /// It stays until somebody sends it again or takes it back.
    pub fn is_stuck(&self) -> bool {
        use Delivery::{Held, NotSent, Uncertain};
        matches!(self.delivery, NotSent(_) | Held | Uncertain)
    }

    /// The small line under it. Empty once Xbox has it.
    pub fn note(&self) -> String {
        match &self.delivery {
            Delivery::Waiting | Delivery::Sending => "Sending…".into(),
            Delivery::Sent => String::new(),
            Delivery::NotSent(why) => format!("Not sent. {why}"),
            Delivery::Held => "Not sent. It waited for the one before it.".into(),
            Delivery::Uncertain => {
                "Delivery uncertain. Check the chat before sending again.".into()
            }
        }
    }

    /// Whether this message of the chat can be the one that went out.
    fn may_be(&self, message: &Message) -> bool {
        let Some(id) = message.id.as_ref().filter(|_| message.mine) else {
            return false;
        };
        match &self.after {
            Some(after) => id.order() > after.order(),
            None => self.is_like(message),
        }
    }

    /// Whether it is this one for all that can be known: later, and the same.
    fn must_be(&self, message: &Message) -> bool {
        let is_known = self.after.is_some() && !self.is_vague;
        is_known && self.may_be(message) && self.is_like(message)
    }

    fn is_like(&self, message: &Message) -> bool {
        lines_of(&self.text).is_some_and(|text| text == message.words())
    }

    /// It went out, and it is not known which of the messages it is.
    fn is_nameless(&self) -> bool {
        match self.delivery {
            Delivery::Sending => true,
            // From a client that does not say.
            Delivery::Sent => self.id.is_none(),
            _ => false,
        }
    }
}

pub(super) fn new_key() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// Those of one Player, for everybody they write to, in their order.
#[derive(Default)]
pub(super) struct Outbox {
    all: Vec<Outgoing>,
    /// The messages of the chats that some of these turned out to be. None of
    /// them is another one as well.
    found: Vec<Id>,
}

/// The one to give to the client.
pub(super) struct Next {
    pub(super) key: u64,
    pub(super) peer: PersonId,
    pub(super) text: String,
    /// The request before it in the process of the chat. It goes out only if
    /// that one did.
    pub(super) behind: Option<u64>,
}

impl Outbox {
    pub(super) fn add(&mut self, key: u64, peer: PersonId, text: String) {
        // The Player wrote it as the next one, and not in place of the others.
        let is_held = self.with(&peer).any(Outgoing::is_stuck);
        self.all.push(Outgoing {
            key,
            peer,
            text,
            delivery: if is_held {
                Delivery::Held
            } else {
                Delivery::Waiting
            },
            given: None,
            after: None,
            is_vague: false,
            id: None,
            since: None,
            missed: 0,
        });
    }

    fn with(&self, peer: &PersonId) -> impl Iterator<Item = &Outgoing> {
        let peer = peer.clone();
        self.all.iter().filter(move |entry| entry.peer == peer)
    }

    fn entry(&mut self, key: u64) -> Option<&mut Outgoing> {
        self.all.iter_mut().find(|entry| entry.key == key)
    }

    pub(super) fn to_draw(&self, peer: &PersonId) -> Vec<Outgoing> {
        self.with(peer).cloned().collect()
    }

    fn sending(&self) -> Option<&Outgoing> {
        let mut all = self.all.iter();
        all.find(|entry| entry.delivery == Delivery::Sending)
    }

    pub(super) fn is_sending(&self, key: u64) -> bool {
        self.sending().is_some_and(|entry| entry.key == key)
    }

    /// Something for them is still to go out.
    pub(super) fn is_busy_with(&self, peer: &PersonId) -> bool {
        self.with(peer)
            .any(|e| matches!(e.delivery, Delivery::Waiting | Delivery::Sending))
    }

    /// One that the client does not have goes with this.
    pub(super) fn has_waiting(&self) -> bool {
        let is_waiting = |e: &Outgoing| e.delivery == Delivery::Waiting && e.given.is_none();
        self.all.iter().any(is_waiting)
    }

    /// The one to give to the client now. One goes out at a time, so that they
    /// keep their order. The process of the chat with `served` gets those behind
    /// it as well. `is_held_up`: nothing goes to them just now.
    pub(super) fn next(
        &self,
        served: Option<&PersonId>,
        is_held_up: impl Fn(&PersonId) -> bool,
    ) -> Option<Next> {
        let is_free = |e: &&Outgoing| {
            e.delivery == Delivery::Waiting && e.given.is_none() && !is_held_up(&e.peer)
        };
        let (entry, behind) = match self.sending() {
            None => (self.all.iter().find(is_free)?, None),
            Some(sending) => {
                let peer = served.filter(|peer| **peer == sending.peer)?;
                let given = self.with(peer).filter_map(|e| match e.delivery {
                    Delivery::Waiting | Delivery::Sending => e.given,
                    _ => None,
                });
                (self.with(peer).find(is_free)?, Some(given.last()??))
            }
        };
        Some(Next {
            key: entry.key,
            peer: entry.peer.clone(),
            text: entry.text.clone(),
            behind,
        })
    }

    /// The client has it, see [`Outgoing::given`].
    pub(super) fn give(&mut self, key: u64, request: Option<u64>) {
        if let Some(entry) = self.entry(key) {
            entry.given = Some(request);
        }
    }

    /// The first one that the client has is on its way, if none is. `chat` has
    /// the messages of an open chat that was read.
    pub(super) fn go_on(&mut self, chat: impl Fn(&PersonId) -> Option<Vec<Id>>) {
        let is_given = |e: &Outgoing| e.delivery == Delivery::Waiting && e.given.is_some();
        let Some(at) = self.all.iter().position(is_given) else {
            return;
        };
        if self.sending().is_some() {
            return;
        }
        let peer = &self.all[at].peer;
        let read = chat(peer).map(|mut ids| {
            // Before all others.
            ids.push(Id(String::new()));
            ids
        });
        let sent = self.with(peer).filter_map(|entry| entry.id.clone());
        let after = newest(read.into_iter().flatten().chain(sent));
        let entry = &mut self.all[at];
        entry.delivery = Delivery::Sending;
        (entry.after, entry.since) = (after, Some(Instant::now()));
    }

    /// Xbox has it, and calls it this.
    pub(super) fn sent(&mut self, key: u64, id: Option<Id>, chat: &[Message]) {
        self.found.extend(id.clone());
        if let Some(entry) = self.entry(key) {
            entry.delivery = Delivery::Sent;
            (entry.id, entry.since) = (id, Some(Instant::now()));
        }
        // A reading may have been faster than the answer.
        self.all
            .retain(|entry| entry.key != key || !is_in(entry, chat));
    }

    /// It did not arrive, or that is not known. Those behind it do not go out
    /// either: they may make no sense without it.
    pub(super) fn stuck(&mut self, key: u64, delivery: Delivery) {
        let Some(at) = self.all.iter().position(|entry| entry.key == key) else {
            return;
        };
        let peer = self.all[at].peer.clone();
        self.all[at].delivery = delivery;
        let behind = self.all[at + 1..].iter_mut();
        for entry in behind.filter(|e| e.peer == peer && e.delivery == Delivery::Waiting) {
            entry.delivery = Delivery::Held;
        }
    }

    /// Nobody can say whether it arrived, unless a reading was faster than the
    /// answer. Gives whether that is so.
    pub(super) fn uncertain(&mut self, key: u64, chat: &[Message]) -> bool {
        self.stuck(key, Delivery::Uncertain);
        let Some(at) = self.all.iter().position(|entry| entry.key == key) else {
            return false;
        };
        let is_out = |e: &Outgoing| matches!(e.delivery, Delivery::Sending | Delivery::Sent);
        let is_there = !self.with(&self.all[at].peer).any(is_out)
            && find(&self.all[at], chat, &mut self.found);
        if is_there {
            self.all.remove(at);
        }
        is_there
    }

    /// Somebody wants one that is stuck to go out once more. It keeps its place,
    /// and those that only waited for it go after it. Gives its new key.
    pub(super) fn again(&mut self, key: u64) -> Option<(u64, PersonId)> {
        let is_it = |entry: &Outgoing| entry.key == key && entry.is_stuck();
        let at = self.all.iter().position(is_it)?;
        let peer = self.all[at].peer.clone();
        self.all[at].delivery = Delivery::Held;
        let behind = self.all[at..].iter_mut().filter(|e| e.peer == peer);
        for entry in behind.take_while(|e| e.delivery == Delivery::Held || !e.is_stuck()) {
            if entry.delivery == Delivery::Held {
                // A second press on its button is about one that is gone.
                entry.key = new_key();
                entry.delivery = Delivery::Waiting;
                (entry.given, entry.after, entry.is_vague) = (None, None, false);
            }
        }
        Some((self.all[at].key, peer))
    }

    /// Takes out one that is stuck.
    pub(super) fn take_back(&mut self, key: u64) {
        self.all
            .retain(|entry| entry.key != key || !entry.is_stuck());
    }

    /// The chat was read, by a request from `asked_at`: what it has is not shown
    /// here any more.
    pub(super) fn read(&mut self, peer: &PersonId, chat: &[Message], asked_at: Instant) {
        let is_sending = self.with(peer).any(|e| e.delivery == Delivery::Sending);
        let found = &mut self.found;
        // Those that Xbox has are first: a message that may be one of them does
        // not prove that an uncertain one arrived.
        for is_certain in [true, false] {
            self.all.retain_mut(|entry| {
                let is_sent = entry.delivery == Delivery::Sent;
                if entry.peer != *peer || is_sent != is_certain {
                    return true;
                }
                let is_later = entry.since.is_some_and(|since| asked_at >= since);
                match entry.delivery {
                    Delivery::Sending if !is_later && entry.after.is_none() => {
                        let is_it = |m: &&Message| m.mine && entry.is_like(m);
                        let ids = chat.iter().filter_map(|message| message.id.clone());
                        let own = chat.iter().filter(is_it).filter_map(|m| m.id.clone());
                        let own = newest(own);
                        let before = chat.iter().filter(|m| !is_it(m));
                        let before = newest(before.filter_map(|message| message.id.clone()));
                        entry.is_vague = own.is_some() && own == newest(ids);
                        entry.after = before.or(Some(Id(String::new())));
                        true
                    }
                    Delivery::Sent if is_in(entry, chat) => false,
                    // Perhaps Xbox calls it something else here, or the client did
                    // not say.
                    Delivery::Sent => {
                        let is_there = is_later && !is_sending && find(entry, chat, found);
                        entry.missed += u8::from(is_later);
                        let is_named = entry.id.is_some();
                        let is_over = if is_named {
                            entry.missed >= MISSED
                        } else {
                            is_later && !is_sending
                        };
                        !is_there && !is_over
                    }
                    // It has arrived after all. While another one is on its way it
                    // may be that one.
                    Delivery::Uncertain => is_sending || !find(entry, chat, found),
                    _ => true,
                }
            });
        }
    }

    /// Leaves out of a chat what may be one of these.
    pub(super) fn hide(&self, peer: &PersonId, chat: &mut Vec<Message>) {
        let nameless: Vec<_> = self.with(peer).filter(|e| e.is_nameless()).collect();
        chat.retain(|message| !nameless.iter().any(|entry| entry.may_be(message)));
    }
}

fn newest(ids: impl Iterator<Item = Id>) -> Option<Id> {
    ids.max_by(|a, b| a.order().cmp(&b.order()))
}

fn is_in(entry: &Outgoing, chat: &[Message]) -> bool {
    entry.id.is_some() && chat.iter().any(|message| message.id == entry.id)
}

/// Whether the chat has a message that must be this one and is no other's. From
/// then on it is this one's.
fn find(entry: &Outgoing, chat: &[Message], found: &mut Vec<Id>) -> bool {
    let is_free = |m: &&Message| m.id.as_ref().is_some_and(|id| !found.contains(id));
    let mut free = chat.iter().filter(is_free);
    let id = free.find(|m| entry.must_be(m)).and_then(|m| m.id.clone());
    let is_there = id.is_some();
    found.extend(id);
    is_there
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn person(number: u32) -> PersonId {
        PersonId::try_from(number.to_string()).unwrap()
    }

    fn message(id: u32, mine: bool, text: &str) -> Message {
        serde_json::from_value(json!({"id": id.to_string(), "mine": mine,
            "parts": [{"kind": "text", "text": text}]}))
        .unwrap()
    }

    /// What is drawn, in one list: the chat, then what is on its way.
    fn drawn(outbox: &Outbox, chat: &[Message]) -> Vec<String> {
        let mut chat = chat.to_vec();
        outbox.hide(&person(1), &mut chat);
        let own = outbox.to_draw(&person(1));
        let words = chat.iter().map(Message::words);
        words.chain(own.iter().map(|e| e.text.clone())).collect()
    }

    fn ids(chat: &[Message]) -> Vec<Id> {
        chat.iter().filter_map(|m| m.id.clone()).collect()
    }

    fn outbox(texts: &[&str]) -> (Outbox, Vec<u64>) {
        let mut outbox = Outbox::default();
        let keys: Vec<u64> = texts.iter().map(|_| new_key()).collect();
        for (key, text) in keys.iter().zip(texts) {
            outbox.add(*key, person(1), text.to_string());
        }
        (outbox, keys)
    }

    /// The next one goes out. `chat`: what is known of it.
    fn start(outbox: &mut Outbox, chat: Option<&[Message]>) -> Option<(u64, PersonId)> {
        let next = outbox.next(None, |_| false)?;
        outbox.give(next.key, None);
        outbox.go_on(|_| chat.map(ids));
        assert!(outbox.is_sending(next.key));
        Some((next.key, next.peer))
    }

    #[test]
    fn a_reading_neither_doubles_nor_drops_a_message() {
        // Three times the same words, one of them from before.
        let before = vec![message(5, true, "ok"), message(6, false, "Hi")];
        for names_it in [true, false] {
            let (mut outbox, keys) = outbox(&["ok", "ok"]);
            let all = ["ok", "Hi", "ok", "ok"];
            let read = |outbox: &mut Outbox, chat: &[Message], asked_at| {
                outbox.read(&person(1), chat, asked_at);
                assert_eq!(drawn(outbox, chat), all, "{:?}", outbox.all);
            };
            let id = |id: u32| names_it.then(|| Id(id.to_string()));
            let early = Instant::now();
            read(&mut outbox, &before, early);
            start(&mut outbox, Some(&before)).unwrap();
            assert!(start(&mut outbox, Some(&before)).is_none(), "one at a time");
            read(&mut outbox, &before, early);
            // Xbox has the first one, and its answer is still to come.
            let mut chat = before.clone();
            chat.push(message(7, true, "ok"));
            read(&mut outbox, &chat, Instant::now());
            outbox.sent(keys[0], id(7), &chat);
            assert_eq!(drawn(&outbox, &chat), all);
            // The same for the second.
            start(&mut outbox, Some(&chat)).unwrap();
            assert_eq!(drawn(&outbox, &chat), all);
            read(&mut outbox, &chat, Instant::now());
            chat.push(message(8, true, "ok"));
            read(&mut outbox, &chat, Instant::now());
            outbox.sent(keys[1], id(8), &before);
            assert_eq!(outbox.to_draw(&person(1)).last().unwrap().note(), "");
            read(&mut outbox, &chat, Instant::now());
            assert!(outbox.all.is_empty(), "{:?}", outbox.all);
        }
    }

    #[test]
    fn a_reading_from_before_the_answer_takes_nothing_away() {
        for names_it in [true, false] {
            let early = Instant::now();
            let mut chat = vec![message(6, false, "Hi")];
            let (mut outbox, keys) = outbox(&["one", "two"]);
            start(&mut outbox, Some(&chat)).unwrap();
            outbox.sent(keys[0], names_it.then(|| Id("7".into())), &chat);
            outbox.read(&person(1), &chat, early);
            assert_eq!(drawn(&outbox, &chat), ["Hi", "one", "two"]);
            // The next one is after it, although the chat does not have it yet.
            start(&mut outbox, Some(&chat)).unwrap();
            chat.push(message(7, true, "one"));
            outbox.read(&person(1), &chat, Instant::now());
            assert_eq!(drawn(&outbox, &chat), ["Hi", "one", "two"]);
        }
    }

    #[test]
    fn a_message_that_xbox_calls_something_else_is_not_shown_for_ever() {
        for (words, readings) in [("Hi", 1), ("H i", 3)] {
            let (mut outbox, keys) = outbox(&["Hi"]);
            start(&mut outbox, Some(&[])).unwrap();
            outbox.sent(keys[0], Some(Id("99".into())), &[]);
            let chat = [message(7, true, words)];
            outbox.read(&person(1), &chat, Instant::now() - Duration::from_secs(5));
            for left in (0..readings).rev() {
                assert_eq!(outbox.all.len(), 1);
                outbox.read(&person(1), &chat, Instant::now());
                assert_eq!(outbox.all.len(), usize::from(left > 0));
            }
        }
    }

    #[test]
    fn one_that_is_stuck_stops_those_behind_it_in_the_same_chat() {
        let (mut outbox, keys) = outbox(&["one", "two"]);
        outbox.add(new_key(), person(2), "for another".into());
        start(&mut outbox, None).unwrap();
        outbox.stuck(keys[0], Delivery::Uncertain);
        let states: Vec<bool> = outbox.all.iter().map(Outgoing::is_stuck).collect();
        assert_eq!(states, [true, true, false]);
        assert_eq!(start(&mut outbox, None).unwrap().1, person(2));
        // One that is written now is behind them too.
        outbox.add(new_key(), person(1), "three".into());
        assert_eq!(outbox.all[3].note(), outbox.all[1].note());
        assert!(!outbox.all[1].note().contains("did not"), "nobody knows");
        let printed = format!("{:?}", outbox.all);
        assert!(!printed.contains("another"), "{printed}");
    }

    #[test]
    fn an_uncertain_one_goes_when_the_chat_has_it() {
        let before = [message(5, true, "Hi")];
        let (mut outbox, keys) = outbox(&["Hi"]);
        start(&mut outbox, Some(&before)).unwrap();
        outbox.stuck(keys[0], Delivery::Uncertain);
        outbox.read(&person(1), &before, Instant::now());
        assert_eq!(outbox.all.len(), 1, "the one before is another one");
        let mut after = before.to_vec();
        after.push(message(6, true, "something else"));
        outbox.read(&person(1), &after, Instant::now());
        assert_eq!(outbox.all.len(), 1);
        after.push(message(7, true, "Hi"));
        outbox.read(&person(1), &after, Instant::now());
        assert!(outbox.all.is_empty());
    }

    #[test]
    fn a_first_reading_that_comes_while_one_goes_out_counts_as_from_before() {
        let early = Instant::now();
        let (mut outbox, _) = outbox(&["ok"]);
        // Nothing of the chat is known yet.
        start(&mut outbox, None).unwrap();
        let mut chat = vec![message(5, true, "Up for a round?"), message(6, false, "Hi")];
        outbox.read(&person(1), &chat, early);
        assert_eq!(drawn(&outbox, &chat), ["Up for a round?", "Hi", "ok"]);
        chat.push(message(7, true, "ok"));
        outbox.read(&person(1), &chat, Instant::now());
        assert_eq!(drawn(&outbox, &chat), ["Up for a round?", "Hi", "ok"]);
    }

    #[test]
    fn sending_again_keeps_the_place_and_takes_those_that_only_waited() {
        let (mut outbox, keys) = outbox(&["one", "two", "three", "four"]);
        start(&mut outbox, None).unwrap();
        outbox.stuck(keys[0], Delivery::Uncertain);
        // This one has a reason of its own by now.
        let (third, _) = outbox.again(keys[2]).unwrap();
        outbox.stuck(third, Delivery::NotSent("No.".into()));
        let (first, _) = outbox.again(keys[0]).unwrap();
        assert!(outbox.again(keys[0]).is_none(), "a second press");
        outbox.take_back(first);
        let states: Vec<_> = (outbox.all.iter())
            .map(|entry| (entry.text.as_str(), entry.is_stuck()))
            .collect();
        let expected = [
            ("one", false),
            ("two", false),
            ("three", true),
            ("four", true),
        ];
        assert_eq!(states, expected);
        assert_eq!(start(&mut outbox, None).unwrap().0, first);
    }

    #[test]
    fn the_process_of_a_chat_gets_all_of_its_messages_one_behind_the_other() {
        let (mut outbox, keys) = outbox(&["one", "two", "three"]);
        let other = new_key();
        outbox.add(other, person(2), "for another".into());
        let next = |outbox: &Outbox| {
            let next = outbox.next(Some(&person(1)), |_| false)?;
            Some((next.key, next.behind))
        };
        assert_eq!(next(&outbox), Some((keys[0], None)));
        outbox.give(keys[0], Some(70));
        outbox.go_on(|_| None);
        assert_eq!(next(&outbox), Some((keys[1], Some(70))));
        outbox.give(keys[1], Some(71));
        assert_eq!(next(&outbox), Some((keys[2], Some(71))));
        // By a command of its own, for which the rest waits here.
        outbox.give(keys[2], None);
        assert_eq!(next(&outbox), None);
        assert!(outbox.has_waiting(), "the one for another");
        // They go on in the same order.
        outbox.sent(keys[0], None, &[]);
        outbox.go_on(|_| None);
        assert!(outbox.is_sending(keys[1]));
        outbox.stuck(keys[1], Delivery::Uncertain);
        outbox.go_on(|_| None);
        assert_eq!(next(&outbox), Some((other, None)));
    }

    #[test]
    fn an_uncertain_one_does_not_go_for_an_older_message_with_its_words() {
        // The chat was not read before. In the last one it is not even known
        // whether the message in there is it.
        let old = [message(5, true, "gg"), message(6, false, "Hi")];
        let last = [message(5, false, "Hi"), message(6, true, "gg")];
        for (chat, is_early) in [(&old, false), (&old, true), (&last, false), (&last, true)] {
            let early = Instant::now();
            let (mut outbox, keys) = outbox(&["gg"]);
            start(&mut outbox, None).unwrap();
            if is_early {
                outbox.read(&person(1), chat, early);
            }
            outbox.stuck(keys[0], Delivery::Uncertain);
            for _ in 0..5 {
                outbox.read(&person(1), chat, Instant::now());
                assert_eq!(outbox.all.len(), 1, "it is gone without a word");
            }
        }
        // A chat without any message is known as well.
        let (mut outbox, keys) = outbox(&["gg"]);
        start(&mut outbox, Some(&[])).unwrap();
        outbox.stuck(keys[0], Delivery::Uncertain);
        outbox.read(&person(1), &old, Instant::now());
        assert!(outbox.all.is_empty());
    }

    #[test]
    fn one_message_of_the_chat_stands_for_one_of_these() {
        for names_it in [true, false] {
            let (mut outbox, keys) = outbox(&["ok"]);
            let mut chat = vec![message(5, false, "Hi")];
            start(&mut outbox, Some(&chat)).unwrap();
            outbox.stuck(keys[0], Delivery::Uncertain);
            // Typed again, and by hand sent past the first.
            outbox.add(new_key(), person(1), "ok".into());
            let (second, _) = outbox.again(outbox.all[1].key).unwrap();
            start(&mut outbox, Some(&chat)).unwrap();
            chat.push(message(7, true, "ok"));
            outbox.read(&person(1), &chat, Instant::now());
            assert_eq!(outbox.all.len(), 2, "it may be the second one");
            outbox.sent(second, names_it.then(|| Id("7".into())), &chat);
            for _ in 0..5 {
                outbox.read(&person(1), &chat, Instant::now());
                assert_eq!(outbox.all.len(), 1);
                assert_eq!(outbox.all[0].key, keys[0]);
            }
            chat.push(message(8, true, "ok"));
            outbox.read(&person(1), &chat, Instant::now());
            assert!(outbox.all.is_empty());
        }
        // Two that are uncertain, of which one has arrived.
        let (mut outbox, keys) = outbox(&["ok", "ok"]);
        start(&mut outbox, Some(&[])).unwrap();
        outbox.stuck(keys[0], Delivery::Uncertain);
        let (second, _) = outbox.again(keys[1]).unwrap();
        start(&mut outbox, Some(&[])).unwrap();
        outbox.stuck(second, Delivery::Uncertain);
        for _ in 0..3 {
            outbox.read(&person(1), &[message(7, true, "ok")], Instant::now());
            assert_eq!(outbox.all.len(), 1);
        }
    }
}
