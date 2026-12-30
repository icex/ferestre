//! Free GPU addresses in a game's address space, for the time of a copy.
//!
//! No place there is free in every game. Mesa asks for the upper half of the addresses and
//! those below 4 GiB, but a game can bring another driver, a card can have the lower half
//! only, and what calculates on the card can use a program's own addresses there. The
//! kernel tells where each buffer is, but not the areas that a game has reserved without a buffer (sparse
//! resources: `AMDGPU_VM_PAGE_PRT`). Only when something is to be mapped in one does it refuse
//! that, and changes nothing. So what is known is left out, and then another place is tried
//! for as long as the kernel refuses. **Never use what replaces or clears a mapping**
//! (`AMDGPU_VA_OP_REPLACE`, `AMDGPU_VA_OP_CLEAR`): the game's own would be gone.
//!
//! The way back asks again. The game stands still, and has all its buffers where they were
//! by then, so there is as much room as on the way out.

use anyhow::{bail, Result};
use std::collections::BinaryHeap;
use std::ops::Range;

/// Everything begins at a multiple of this, and what is as big as a large page at one
/// of that.
const GRAIN: u64 = 64 << 10;
const LARGE_PAGE: u64 = 2 << 20;
/// Mesa goes on at both ends of what it has. So the middle of a big gap comes first.
const BIG: u64 = 64 << 30;
/// How often the kernel may refuse a place. It writes a line to its log each time.
const REFUSALS: usize = 512;
pub const FULL: &str = "there is no room for a copy among the addresses of its graphics memory";

/// By size, and where it begins.
type Gap = (u64, u64);

pub struct Room {
    /// Where the last one was put, and what is left there: the next one goes there too.
    here: Option<Gap>,
    /// Gaps in the lower and the upper half between what is known to be there, the biggest
    /// first.
    halves: [BinaryHeap<Gap>; 2],
    /// Gaps with something in or near them that the kernel does not tell of, and how often it
    /// was met. There are never many.
    doubtful: Vec<(Gap, u32)>,
    refused: usize,
}

/// Where a gap was taken from.
enum Source {
    Half(usize),
    Doubtful(usize),
}

impl Room {
    /// `halves` are the addresses that the card allows, and `taken` those that are used.
    pub fn new(halves: &[Range<u64>], mut taken: Vec<Range<u64>>) -> Room {
        taken.sort_by_key(|it| it.start);
        let mut room = Room {
            here: None,
            halves: Default::default(),
            doubtful: Vec::new(),
            refused: 0,
        };
        for half in halves {
            let mut from = half.start;
            let last = half.end..half.end;
            for it in taken.iter().chain([&last]) {
                let to = it.start.min(half.end);
                if to > from && to - from >= BIG {
                    let middle = from + (to - from) / 2;
                    let middle = middle - middle % LARGE_PAGE;
                    room.give(from, middle);
                    room.give(middle, to);
                } else {
                    room.give(from, to);
                }
                from = from.max(it.end);
            }
        }
        room
    }

    /// Put `size` bytes somewhere: `put` does it at an address, or says that something is
    /// there already.
    pub fn place(&mut self, size: u64, mut put: impl FnMut(u64) -> Result<bool>) -> Result<u64> {
        let best = if size >= LARGE_PAGE {
            LARGE_PAGE
        } else {
            GRAIN
        };
        // What is that big can still lie between large pages where there is little room.
        for align in [best, GRAIN] {
            // Big enough, but not at such an address.
            let mut small = Vec::new();
            let mut placed = None;
            let mut next = self.here.take().map(|gap| (gap, 0));
            while let Some(((all, from), met)) = next.or_else(|| self.next(size)) {
                next = None;
                let to = from + all;
                let addr = from.checked_next_multiple_of(align);
                let Some(addr) = addr.filter(|addr| *addr < to && to - addr >= size) else {
                    small.push(((all, from), met));
                    continue;
                };
                if put(addr)? {
                    self.give(from, addr);
                    self.here = Some((to - addr - size, addr + size));
                    placed = Some(addr);
                    break;
                }
                self.refused += 1;
                if self.refused > REFUSALS {
                    bail!(FULL);
                }
                // Something is there, but not how much. So the next try is far away, and the
                // ones after that are closer and closer.
                let middle = addr + (to - addr) / 2;
                let middle = (middle - middle % GRAIN).max(addr + GRAIN);
                for (from, to) in [(from, addr), (addr + GRAIN, middle), (middle, to)] {
                    let gap = gap(from, to).map(|gap| (gap, met + 1));
                    self.doubtful.extend(gap);
                }
            }
            for ((all, from), met) in small {
                match met {
                    0 => self.give(from, from + all),
                    _ => self.doubtful.push(((all, from), met)),
                }
            }
            if let Some(addr) = placed {
                return Ok(addr);
            }
        }
        bail!(FULL)
    }

    /// Take the gap to try next out, if any has `size` bytes: a big one, rather in the lower
    /// half, where Mesa has nothing that we would not know of, and rather one in which nothing
    /// unknown was met.
    fn next(&mut self, size: u64) -> Option<(Gap, u32)> {
        let worth = |(all, from): Gap, met: u32| {
            let all = if is_upper(from) { all } else { all * 4 };
            all.checked_shr(4 * met).unwrap_or(0)
        };
        let known = self.halves.iter().enumerate().filter_map(|(half, gaps)| {
            let gap = gaps.peek().filter(|it| it.0 >= size)?;
            Some((worth(*gap, 0), Source::Half(half)))
        });
        let doubtful = self.doubtful.iter().enumerate();
        let doubtful = doubtful.filter(|(_, (gap, _))| gap.0 >= size);
        let doubtful = doubtful.map(|(at, (gap, met))| (worth(*gap, *met), Source::Doubtful(at)));
        match known.chain(doubtful).max_by_key(|it| it.0)?.1 {
            Source::Half(half) => self.halves[half].pop().map(|gap| (gap, 0)),
            Source::Doubtful(at) => Some(self.doubtful.swap_remove(at)),
        }
    }

    /// There is a gap here, with nothing in it as far as is known.
    fn give(&mut self, from: u64, to: u64) {
        self.halves[usize::from(is_upper(from))].extend(gap(from, to));
    }

    #[cfg(test)]
    fn refused(&self) -> usize {
        self.refused
    }
}

/// The addresses of the upper half have all upper bits set.
fn is_upper(addr: u64) -> bool {
    addr >> 63 == 1
}

fn gap(from: u64, to: u64) -> Option<Gap> {
    let from = from.checked_next_multiple_of(GRAIN)?;
    (from < to && to - from >= GRAIN).then(|| (to - from, from))
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    const LOWER: Range<u64> = 0x1_0000..0x8000_0000_0000;
    const UPPER: Range<u64> = 0xffff_8000_0000_0000..0xffff_ffff_ffbf_0000;

    /// Put things of these sizes where `hidden` is not, and look at what came out.
    fn fill(
        halves: &[Range<u64>],
        taken: &[Range<u64>],
        hidden: &[Range<u64>],
        sizes: &[u64],
    ) -> Result<(Vec<u64>, usize)> {
        let mut room = Room::new(halves, taken.to_vec());
        let mut all: Vec<Range<u64>> = hidden.to_vec();
        let mut at = Vec::new();
        for &size in sizes {
            at.push(room.place(size, |addr| {
                let end = addr + size;
                assert_eq!(addr % GRAIN, 0);
                assert!(halves.iter().any(|it| it.start <= addr && end <= it.end));
                let is_known = taken.iter().any(|it| it.start < end && addr < it.end);
                assert!(!is_known, "{addr:#x} is known to be taken");
                let is_free = !all.iter().any(|it| it.start < end && addr < it.end);
                if is_free {
                    all.push(addr..end);
                }
                Ok(is_free)
            })?);
        }
        Ok((at, room.refused()))
    }

    #[test]
    fn it_is_far_from_what_is_there_and_in_one_piece() {
        let sizes = [32 << 20, 4 << 20, 3 << 20, 65536, 4096, 4096];
        let taken = [
            0x1_0000..0x1_0000_0000,
            UPPER.start..UPPER.start + (16 << 30),
        ];
        let (at, refused) = fill(&[LOWER, UPPER], &taken, &[], &sizes).unwrap();
        assert_eq!(refused, 0);
        assert!(at[0].abs_diff(0x4000_0000_0000) < 1 << 40, "{:#x}", at[0]);
        assert!(at[..3].iter().all(|addr| addr % LARGE_PAGE == 0));
        assert!(at.windows(2).all(|two| two[0] < two[1]));
        assert!(at[5] - at[0] < 64 << 20);
    }

    #[test]
    fn a_game_that_uses_the_middle_of_the_lower_half_is_kept_clear_of() {
        let taken = [0x3fff_f000_0000..0x4003_0000_0000];
        let (at, refused) = fill(&[LOWER, UPPER], &taken, &[], &[1 << 30, 4096]).unwrap();
        assert_eq!(refused, 0);
        assert!(LOWER.contains(&at[0]));
    }

    #[test]
    fn what_the_kernel_does_not_tell_of_is_found_out() {
        // All of the lower half, and much of the upper one.
        let quarter = (UPPER.end - UPPER.start) / 4;
        let hidden = [
            LOWER,
            UPPER.start + quarter..UPPER.start + 3 * quarter,
            UPPER.start..UPPER.start + (1 << 30),
        ];
        let sizes = [vec![4 << 30, 1 << 30], vec![65536; 3000]].concat();
        let (at, refused) = fill(&[LOWER, UPPER], &[], &hidden, &sizes).unwrap();
        assert!(at.iter().all(|addr| UPPER.contains(addr)));
        assert!(refused < REFUSALS / 2, "{refused}");
        // The same once more, as on the way back.
        let again = fill(&[LOWER, UPPER], &[], &hidden, &sizes).unwrap();
        assert_eq!(again, (at, refused));
    }

    #[test]
    fn a_small_gap_that_is_known_comes_before_a_long_search() {
        // Nothing but 4 GB is free, and only what is on both sides of it is told.
        let free = 0x20_0000_0000..0x21_0000_0000;
        let taken = [free.start - 4096..free.start, free.end..free.end + 4096];
        let hidden = [LOWER.start..free.start, free.end..LOWER.end, UPPER];
        let (at, refused) = fill(&[LOWER, UPPER], &taken, &hidden, &[1 << 30, 4096]).unwrap();
        assert!(at.iter().all(|addr| free.contains(addr)));
        assert!(refused < 100, "{refused}");
    }

    #[test]
    fn hardly_any_room_is_used_to_the_last_gap() {
        // Gaps of 3 MB, all but one of them not at a large page, and two of 64 KB.
        let from = 1 << 32;
        let half = from..from + (40 << 20);
        let mb = 1 << 20;
        let taken: Vec<_> = (0..10)
            .map(|at| from + at * 4 * mb + if at < 9 { 3 * mb + 65536 } else { 131072 })
            .zip((0..10).map(|at| from + (at + 1) * 4 * mb + 65536))
            .map(|(start, end)| start..end)
            .collect();
        let sizes = [vec![3 * mb; 9], vec![65536, 4096]].concat();
        let halves = [half];
        assert!(fill(&halves, &taken, &[], &sizes).is_ok_and(|(at, _)| at.len() == 11));
        let more = [sizes, vec![4096]].concat();
        let error = fill(&halves, &taken, &[], &more).unwrap_err();
        assert_eq!(error.to_string(), FULL);
    }

    #[test]
    fn it_is_given_up_when_nothing_is_free() {
        let mut asked = 0;
        let mut room = Room::new(&[LOWER, UPPER], Vec::new());
        let error = room.place(4096, |_| {
            asked += 1;
            Ok(false)
        });
        assert_eq!(error.unwrap_err().to_string(), FULL);
        assert!(asked <= REFUSALS + 1);
        // Another error is one.
        let mut room = Room::new(&[LOWER], Vec::new());
        assert!(room.place(4096, |_| bail!("no memory")).is_err());
    }

    #[test]
    fn a_card_with_few_addresses_is_kept_to() {
        let halves = [0x1_0000..1 << 36];
        let taken = [0x1_0000..1 << 35];
        let (at, _) = fill(&halves, &taken, &[], &[8 << 30, 4096]).unwrap();
        assert!(at.iter().all(|addr| (1 << 35..1 << 36).contains(addr)));
    }
}
