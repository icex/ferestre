//! After a game came back to a card that was full.
//!
//! What had no room there was made in the computer's memory. The kernel leaves
//! it there for good, as Mesa allows both places for a game's buffers, and the
//! game stays slow. So have the kernel take it back to the card once there is
//! room.
//!
//! It does not tell which buffers are not on the card, only how much. To ask it for
//! one holds up what the game gives the card, for some 10 ms in a big game, also if
//! that buffer is there already. Such a game has thousands, but nearly all of the
//! memory is in the biggest few hundred. So the biggest are asked for first, each
//! once and with a pause in between, and the small ones not at all.

use crate::card::{Card, Entry, GTT, VRAM};
use crate::process;
use anyhow::{Context, Result};
use std::ops::Deref;
use std::path::Path;
use std::time::{Duration, Instant};

const PROC: &str = "/proc";
/// Less than this is not worth it.
const LITTLE: u64 = 64 << 20;
/// What stays free for others.
const KEEP_FREE: u64 = 256 << 20;
/// The most that are asked for before they are left to the kernel again.
const PORTION: usize = 100;
/// How often to look whether there is room, and how long the kernel gets to move a
/// portion: it does as the game draws.
pub const LOOKS: Duration = Duration::from_secs(1);
/// How long to go on asking, and to let the game draw after that.
const ASKS: Duration = Duration::from_millis(1);
const DRAWS: Duration = Duration::from_millis(20);

/// A device that a running game has too.
///
/// Whoever closes a copy of it waits, without a limit, until the card has begun
/// all that the game gave it (Linux: `drm_sched_entity_flush`). In a game that is slowed
/// down by the card there is always more waiting, and so it would never end. So
/// a thread of its own closes it. That is over at the latest once the game stands
/// still, as before the next move, or has ended.
struct Theirs(Option<Card>);

impl Deref for Theirs {
    type Target = Card;

    fn deref(&self) -> &Card {
        self.0.as_ref().expect("it is there until the end")
    }
}

impl Drop for Theirs {
    fn drop(&mut self) {
        let card = self.0.take();
        let thread = std::thread::Builder::new().name("graphics-close".into());
        let _ = thread.spawn(move || drop(card));
    }
}

/// One device of the game.
pub struct Settling {
    card: Theirs,
    /// The kernel's number for it.
    client: u64,
    /// A process of the game that has it, and its number there.
    game: (i32, i32),
    /// Those to ask for now.
    next: Vec<Entry>,
    /// The buffers that may only be on the card for now.
    asked: Vec<Entry>,
    /// Those that were not asked for yet, the biggest last. `None` until there was room.
    left: Option<Vec<Entry>>,
}

impl Settling {
    pub fn new(card: Card, game: (i32, i32)) -> Result<Settling> {
        let card = Theirs(Some(card));
        let ours = (std::process::id() as i32, card.fd());
        let client = process::client(Path::new(PROC), ours);
        Ok(Settling {
            card,
            client: client.context("the device has no number")?,
            game,
            next: Vec::new(),
            asked: Vec::new(),
            left: None,
        })
    }

    /// Whether the game, which is in `cgroup`, still has the device open.
    pub fn is_open_in(&mut self, cgroup: &Path) -> bool {
        let proc = Path::new(PROC);
        if process::client(proc, self.game) != Some(self.client) {
            // Another of its processes may have it, or this one by another number.
            let all = process::game(cgroup);
            match process::who_has(proc, &all, self.client) {
                Some(game) => self.game = game,
                None => return false,
            }
        }
        true
    }

    /// Do the next piece of it. Returns how long to wait before the one after, or
    /// `None` once there is nothing more to do.
    pub fn step(&mut self) -> Result<Option<Duration>> {
        if !self.next.is_empty() {
            self.ask()?;
            return Ok(Some(if self.next.is_empty() { LOOKS } else { DRAWS }));
        }
        if !self.asked.is_empty() {
            self.give_back(ASKS)?;
            return Ok(Some(DRAWS));
        }
        if self.card.missing()? <= LITTLE {
            return Ok(None);
        }
        let room = self.card.free()?.saturating_sub(KEEP_FREE);
        if room < LITTLE {
            return Ok(Some(LOOKS));
        }
        if self.left.is_none() {
            let mut all = self.card.buffers()?;
            all.retain(|it| it.domains == VRAM | GTT);
            all.sort_by_key(|it| it.size);
            self.left = Some(all);
        }
        let left = self.left.as_mut().expect("it was just made");
        if !is_worth_it(left) {
            return Ok(None);
        }
        self.next = portion(left, room);
        self.next.reverse();
        Ok(Some(if self.next.is_empty() { LOOKS } else { DRAWS }))
    }

    fn ask(&mut self) -> Result<()> {
        let all = self.card.buffers()?;
        let end = Instant::now() + ASKS;
        while let Some(buffer) = self.next.pop() {
            // Unless the game has closed it.
            if is_now(&all, &buffer, VRAM | GTT) && self.card.belongs(buffer.handle, VRAM).is_ok() {
                self.asked.push(buffer);
            }
            if Instant::now() > end {
                break;
            }
        }
        Ok(())
    }

    /// Let those be where they like again that were asked for, for as long as
    /// `limit`.
    fn give_back(&mut self, limit: Duration) -> Result<()> {
        let all = self.card.buffers()?;
        let began = Instant::now();
        while let Some(buffer) = self.asked.pop() {
            if is_now(&all, &buffer, VRAM) {
                let _ = self.card.belongs(buffer.handle, VRAM | GTT);
            }
            if began.elapsed() > limit {
                break;
            }
        }
        Ok(())
    }

    /// Leave everything as the game had it.
    pub fn stop(&mut self) -> Result<()> {
        self.give_back(Duration::MAX)
    }
}

/// Whether `buffer` is still there, and may be in `domains`. The game may have
/// closed it, and made another with its number.
fn is_now(all: &[Entry], buffer: &Entry, domains: u64) -> bool {
    let at = all.binary_search_by_key(&buffer.handle, |it| it.handle);
    at.is_ok_and(|at| all[at].size == buffer.size && all[at].domains == domains)
}

/// Whether the next portion of `left` can bring enough for what it costs the game.
fn is_worth_it(left: &[Entry]) -> bool {
    let next = left.iter().rev().take(PORTION);
    next.map(|it| it.size).sum::<u64>() > LITTLE
}

/// Take the next ones that fit in `room` out of `left`.
fn portion(left: &mut Vec<Entry>, mut room: u64) -> Vec<Entry> {
    let mut taken = Vec::new();
    for at in (0..left.len()).rev() {
        if taken.len() == PORTION {
            break;
        }
        if left[at].size <= room {
            room -= left[at].size;
            taken.push(left.remove(at));
        }
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(handle: u32, size: u64, domains: u64) -> Entry {
        let mut buffer = Entry::default();
        (buffer.handle, buffer.size, buffer.domains) = (handle, size, domains);
        buffer
    }

    #[test]
    fn each_buffer_is_asked_for_once_and_few_at_a_time() {
        let buffer = |handle| buffer(handle, u64::from(handle) << 12, VRAM | GTT);
        let mut left: Vec<Entry> = (1..=1000).map(buffer).collect();
        assert!(is_worth_it(&left) && !is_worth_it(&left[..100]));
        let mut seen = Vec::new();
        while !left.is_empty() {
            let taken = portion(&mut left, u64::MAX);
            assert!((1..=PORTION).contains(&taken.len()));
            seen.extend(taken.iter().map(|it| it.handle));
        }
        assert!(seen.iter().copied().eq((1..=1000).rev()), "{seen:?}");

        // What does not fit waits for more room.
        let mut left: Vec<Entry> = [1, 2, 5, 9].map(buffer).into();
        let taken = portion(&mut left, 7 << 12);
        assert!(taken.iter().map(|it| it.handle).eq([5, 2]));
        assert!(left.iter().map(|it| it.handle).eq([1, 9]));
        assert!(portion(&mut left, 0).is_empty());
    }

    #[test]
    fn a_buffer_with_the_number_of_a_closed_one_is_left_alone() {
        let all = [buffer(3, 4096, VRAM), buffer(7, 8192, VRAM | GTT)];
        assert!(is_now(&all, &buffer(7, 8192, 0), VRAM | GTT));
        assert!(!is_now(&all, &buffer(7, 4096, 0), VRAM | GTT));
        assert!(!is_now(&all, &buffer(3, 4096, 0), VRAM | GTT));
        assert!(!is_now(&all, &buffer(5, 4096, 0), VRAM));
    }
}
