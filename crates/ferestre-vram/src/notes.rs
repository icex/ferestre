//! What `native/card-notes`, a library loaded into the game from its start, has noted: what
//! the program asked of the card and the kernel tells nobody. It is in the
//! game's own memory, and is read and corrected from outside while the game stands still.

use crate::trace;
use anyhow::{ensure, Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// As in `card_notes.c`.
const LIBRARY: &str = "/ferestre-card-notes.so";
const MARK: &[u8; 16] = b"ferestre notes\n\0";
const VERSION: u32 = 2;
const NOTE: usize = 32;
const AHEAD: u64 = 48;
const MOST: u32 = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File = 1,
    Empty,
    Lent,
    Priority,
    Shared,
    Handed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Note {
    fd: i32,
    kind: u32,
    key: u64,
    a: u64,
    b: u64,
}

/// Memory of the program's own that it has lent to the card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lent {
    pub addr: u64,
    pub size: u64,
    pub flags: u64,
}

/// One syncobj that a program has handed out as a descriptor, or taken in as one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shared {
    /// All numbers that it has in the card file, in order.
    pub handles: Vec<u32>,
    /// The library's own descriptors for it. `None` for one that it could not have.
    pub handed: Vec<Option<i32>>,
    /// It came from somewhere else, so another program may have it too.
    pub is_foreign: bool,
}

#[derive(Debug, Default)]
pub struct Notes {
    pid: i32,
    /// Where they are in the program.
    head: u64,
    list: u64,
    all: Vec<Note>,
    /// How far the program's clock was ahead of the computer's when it came back last.
    pub ahead: i64,
    /// A thread has just asked for something that is not noted yet.
    pub is_busy: bool,
}

impl Notes {
    /// Those of a process, if it has the library.
    pub fn of(proc: &Path, pid: i32) -> Result<Option<Notes>> {
        let maps = std::fs::read_to_string(proc.join(format!("{pid}/maps")))?;
        for (from, size) in own_memory(&maps) {
            let bytes = trace::read_bytes(pid, from, size);
            let mut places = bytes.as_chunks::<16>().0.iter().zip((0u64..).step_by(16));
            if let Some((_, at)) = places.find(|(it, _)| *it == MARK) {
                return Notes::read(pid, from + at).map(Some);
            }
        }
        Ok(None)
    }

    fn read(pid: i32, head: u64) -> Result<Notes> {
        let bytes = trace::read_bytes(pid, head, 56);
        ensure!(bytes.len() == 56, "the notes of the card cannot be read");
        let number = |at: usize| u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
        let long = |at: usize| u64::from_ne_bytes(bytes[at..at + 8].try_into().unwrap());
        ensure!(
            number(16) == VERSION,
            "the notes of the card are of another version"
        );
        let (list, count) = (long(24), number(32));
        ensure!(
            number(36) == 0 && count <= MOST,
            "there was no room for all notes of the card"
        );
        let words = trace::read(pid, list, count as usize * NOTE);
        ensure!(
            words.len() == count as usize * NOTE / 8,
            "the notes of the card cannot be read"
        );
        let note = |it: &[u64; NOTE / 8]| Note {
            fd: (it[0] >> 32) as i32,
            kind: it[0] as u32,
            key: it[1],
            a: it[2],
            b: it[3],
        };
        Ok(Notes {
            pid,
            head,
            list,
            all: words.as_chunks().0.iter().map(note).collect(),
            ahead: long(AHEAD as usize) as i64,
            is_busy: number(40) != 0,
        })
    }

    fn all<'a>(&'a self, fds: &'a [i32], kind: Kind) -> impl Iterator<Item = &'a Note> {
        let is = move |it: &&Note| it.kind == kind as u32;
        self.all
            .iter()
            .filter(is)
            .filter(move |it| fds.contains(&it.fd))
    }

    /// An error unless all is here that a program asked of card file `number`, which it
    /// has as `fds`.
    pub fn check(&self, fds: &[i32], number: u64, has_buffers: bool) -> Result<()> {
        let mut saw = false;
        for it in self.all(fds, Kind::File) {
            ensure!(
                it.a == number,
                "the notes are of another card file than descriptor {} is now",
                it.fd
            );
            saw |= it.b != 0;
        }
        // By a descriptor that is closed since, while the file is open as another one: what
        // was noted there would be left out without a word.
        let closed = |it: &Note| !fds.contains(&it.fd);
        let same: HashSet<i32> = (self.all.iter())
            .filter(|it| it.kind == Kind::File as u32 && it.a == number && closed(it))
            .map(|it| it.fd)
            .collect();
        ensure!(
            !(self.all.iter()).any(|it| it.kind != Kind::File as u32 && same.contains(&it.fd)),
            "it asked for something on the card by a descriptor that it has closed since"
        );
        ensure!(
            saw || !has_buffers,
            "the program asks the card for memory in a way that is not noted"
        );
        Ok(())
    }

    /// The ranges without memory, in order. An error if two of them overlap, which no card
    /// file can have: an older library did not see what one descriptor changed of another's, and
    /// nobody can tell what is right.
    pub fn empty(&self, fds: &[i32]) -> Result<Vec<(u64, u64)>> {
        let mut all: Vec<_> = self
            .all(fds, Kind::Empty)
            .map(|it| (it.key, it.a))
            .collect();
        // Noted twice where a program has used two descriptors.
        all.sort_unstable();
        all.dedup();
        ensure!(
            all.windows(2).all(|it| it[1].0 - it[0].0 >= it[0].1),
            "its notes of sparse memory contradict each other"
        );
        Ok(all)
    }

    /// What it has lent as buffer `handle`, if that was `size` bytes long.
    pub fn lent(&self, fds: &[i32], handle: u32, size: u64) -> Option<Lent> {
        let mut all = self.all(fds, Kind::Lent).map(|it| {
            let lent = Lent {
                addr: it.a,
                size: it.b >> 8,
                flags: it.b & 0xff,
            };
            (it.key, lent)
        });
        let found = all.find(|(key, lent)| *key == u64::from(handle) && lent.size == size);
        found.map(|it| it.1)
    }

    pub fn priority(&self, fds: &[i32], context: u32) -> i32 {
        let mut all = self.all(fds, Kind::Priority);
        let found = all.find(|it| it.key == u64::from(context));
        found.map_or(0, |it| it.a as i32)
    }

    pub fn shared_syncs(&self, fds: &[i32]) -> Vec<Shared> {
        let mut all: BTreeMap<u64, Shared> = BTreeMap::new();
        for it in self.all(fds, Kind::Shared) {
            let one = all.entry(it.a).or_default();
            one.handles.push(it.key as u32);
            one.is_foreign |= it.b != 0;
        }
        for it in self.all(fds, Kind::Handed) {
            let own = i32::try_from(it.key as i64).ok().filter(|it| *it >= 0);
            all.entry(it.a).or_default().handed.push(own);
        }
        let mut all: Vec<Shared> = all.into_values().collect();
        all.iter_mut().for_each(|it| it.handles.sort_unstable());
        all.sort_by(|a, b| a.handles.cmp(&b.handles));
        all
    }

    /// The program goes on with another card file as `fds`, and with a clock that is
    /// `ahead` of the computer's.
    pub fn go_on_as(&self, fds: &[i32], number: u64, ahead: i64) -> Result<()> {
        for (at, it) in (0u64..).zip(&self.all) {
            if it.kind == Kind::File as u32 && fds.contains(&it.fd) {
                let place = self.list + at * NOTE as u64 + 16;
                trace::write(self.pid, place, &number.to_ne_bytes())?;
            }
        }
        trace::write(self.pid, self.head + AHEAD, &ahead.to_ne_bytes())
            .context("the notes cannot be corrected")
    }
}

/// The memory that the library may change, in what `maps` says: where, and how much.
fn own_memory(maps: &str) -> Vec<(u64, usize)> {
    let own = maps.lines().filter(|it| it.contains(LIBRARY));
    let place = |line: &str| {
        let mut words = line.split_whitespace();
        let (from, to) = words.next()?.split_once('-')?;
        let from = u64::from_str_radix(from, 16).ok()?;
        let size = u64::from_str_radix(to, 16).ok()?.checked_sub(from)?;
        let is_own = words.next()?.starts_with("rw") && size <= 1 << 20;
        is_own.then_some((from, size as usize))
    };
    own.filter_map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(fd: i32, kind: Kind, key: u64, a: u64, b: u64) -> Note {
        let kind = kind as u32;
        Note {
            fd,
            kind,
            key,
            a,
            b,
        }
    }

    #[test]
    fn notes_are_told_apart_by_descriptor() {
        let notes = Notes {
            all: vec![
                note(5, Kind::File, 0, 70, 1),
                note(5, Kind::Empty, 4096, 8192, 0),
                note(5, Kind::Lent, 3, 0x1000, 4096 << 8 | 0xe),
                note(5, Kind::Priority, 2, -512i64 as u64, 0),
                note(6, Kind::File, 0, 70, 0),
                note(6, Kind::Empty, 4096, 8192, 0),
                note(7, Kind::Shared, 9, 1, 0),
                note(7, Kind::Shared, 12, 2, 1),
                note(7, Kind::Handed, 1030, 1, 0),
                note(7, Kind::Handed, -7i64 as u64, 1, 0),
                note(8, Kind::Shared, 4, 1, 0),
            ],
            ..Notes::default()
        };
        assert_eq!(notes.empty(&[5, 6]).unwrap(), [(4096, 8192)]);
        assert!(notes.empty(&[7]).unwrap().is_empty());
        notes.check(&[5, 6], 70, true).unwrap();
        assert!(notes.check(&[6], 70, true).is_err());
        assert!(notes.check(&[5], 71, true).is_err());
        assert!(notes.check(&[8], 1, true).is_err());
        // The same file as 5 and 6, of which one is closed.
        let why = notes.check(&[5], 70, true).unwrap_err().to_string();
        assert!(why.contains("closed since"), "{why}");
        let lent = notes.lent(&[5], 3, 4096).unwrap();
        assert_eq!((lent.addr, lent.flags), (0x1000, 0xe));
        // A buffer with the number of one that is gone.
        assert_eq!(notes.lent(&[5], 3, 8192), None);
        assert_eq!(notes.priority(&[5], 2), -512);
        assert_eq!(notes.priority(&[5], 3), 0);
        let shared = |handles: &[u32], handed: &[Option<i32>], is_foreign| Shared {
            handles: handles.to_vec(),
            handed: handed.to_vec(),
            is_foreign,
        };
        assert_eq!(
            notes.shared_syncs(&[5, 7]),
            [
                shared(&[9], &[Some(1030), None], false),
                shared(&[12], &[], true)
            ]
        );
        assert_eq!(notes.shared_syncs(&[8, 7])[0].handles, [4, 9]);
        assert!(notes.shared_syncs(&[6]).is_empty());
    }

    #[test]
    fn ranges_that_contradict_each_other_are_refused() {
        let of = |ranges: &[(i32, u64, u64)]| {
            let note = |it: &(i32, u64, u64)| note(it.0, Kind::Empty, it.1, it.2, 0);
            let all = ranges.iter().map(note).collect();
            let notes = Notes {
                all,
                ..Notes::default()
            };
            notes.empty(&[5, 6])
        };
        // One descriptor made it, and by another one half of it was given up.
        let why = of(&[(5, 0x10000, 0x10000), (6, 0x10000, 0x8000)]).unwrap_err();
        assert!(why.to_string().contains("contradict"), "{why}");
        assert!(of(&[(5, 0x10000, 0x10000), (6, 0x18000, 0x10000)]).is_err());
        let next_to = of(&[(6, 0x20000, 0x1000), (5, 0x10000, 0x10000)]).unwrap();
        assert_eq!(next_to, [(0x10000, 0x10000), (0x20000, 0x1000)]);
        // Of another card file.
        assert!(of(&[(5, 0x10000, 0x10000), (7, 0x10000, 0x8000)]).is_ok());
    }

    #[test]
    fn they_are_looked_for_only_in_the_librarys_own_memory() {
        let maps = "7f00-8f00 r-xp 0 00:1f 5 /tmp/ferestre-card-notes.so\n\
                    9000-a000 rw-p 0 00:1f 5 /tmp/ferestre-card-notes.so\n\
                    a000-b000 rw-p 0 00:1f 6 /tmp/other.so\n";
        assert_eq!(own_memory(maps), [(0x9000, 0x1000)]);
    }
}
