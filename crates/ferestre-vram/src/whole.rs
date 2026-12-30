//! All that a game has on an AMD card, taken out to pieces that somebody else keeps
//! ([`take`]), and built again from them on a card file that the kernel has never seen
//! ([`build`]): in the same processes, or in others with the same memory, as a restore
//! after a restart makes them.
//!
//! What a program remembers of its card file is put back like this:
//!
//! - **Descriptors.** The program itself opens the card, and the new file takes every
//!   number that the old one had.
//! - **Buffers, contexts, syncobjs** have numbers that the kernel gives out lowest
//!   first, so a small filler goes where a number was free.
//! - **GPU addresses** are chosen by the program, and mapped where they were.
//! - **Sparse ranges without memory, memory of its own that it lent to the card, and
//!   priorities** are in no list of the kernel: a library in the program notes them
//!   ([`crate::notes`]). Without that library a game is refused.
//! - **A window's pictures and their syncobjs** are open as files too. After the window has
//!   let go they are the game's own ([`crate::handed`]): the program makes the files again,
//!   and each gets the number that it had.
//! - **Timelines** are signalled at the point that they had come to.
//! - **The numbers of work** begin at 1 again in a new context. RADV asks for the
//!   number of its last work only when it looks into a hang (`RADV_DEBUG=hang`).
//! - **Limits of waits** are on the computer's clock, which another start of it has
//!   another one of. Those of threads that wait in the driver are moved, and the
//!   library moves later ones.
//!
//! Refused, with the reason: work that does not end, buffers that another program or the
//! desktop has too, syncobjs that came from another program, user queues, video, lost
//! contexts, memory of a buffer that the program has closed, 32-bit programs.
//!
//! The order for a game that is kept over a restart:
//!
//! 1. [`can_be_kept`] while it runs, and [`has_let_go`] once its window has.
//! 2. It stands still: [`is_ready`]. If that says no, let it go on for a moment.
//! 3. Its memory is saved, then [`take`]. Up to here it has all that it had, and can go
//!    on. Then it is ended. ([`close`] is for a game that stays.)
//! 4. The processes are there again and stand still (`SIGSTOP`), each descriptor of the
//!    card open as anything else, and at each place where a buffer was mapped memory that
//!    nobody may touch: [`build`]. They stand still after it too.
//!
//! What the kernel might refuse later is tried in [`take`], in the program itself where it
//! depends on that: buffers of each kind, a mapping of each kind, memory that it lent, contexts
//! of each priority. So a game that could not be built again stays.
//!
//! What was taken is only read by [`build`]. If that fails, the processes are of no use
//! any more and are ended, and it can be tried again with new ones.

use crate::card::{self, Card, Sync, ENGINES};
pub use crate::copy::Pieces;
use crate::copy::{self, InMemory, Way};
use crate::handed::{File, Handed, Shared};
use crate::notes::{Lent, Notes};
use crate::trace::{self, Caller, Traced};
use crate::{describe, pieces, process, survey, try_card, try_kinds, try_pieces};
use crate::{Buffer, Client, CpuMap, Program, Survey, GPU_ENDS_WITHIN, PROC, SPARE};
use anyhow::{bail, ensure, Context, Result};
use ring::digest::{digest, SHA256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
#[cfg(feature = "faults")]
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Of [`State`]. Another one is refused.
const FORMAT: u32 = 2;
/// How long a desktop may take to give back the pictures of a window that is gone.
const LETS_GO_WITHIN: Duration = Duration::from_secs(5);
/// How many free numbers in a row say that there are no more. Mesa makes few contexts,
/// and frees syncobjs in no order.
const CONTEXTS: u32 = 1024;
const SYNCOBJS: u32 = 16 << 10;
/// The most rings that an engine has.
const RINGS: u32 = 8;
/// What a program has instead of a card that is closed.
const NOTHING: &str = "/dev/null";

/// Why [`build`] does not even begin: nothing has been changed, and the state is as good as
/// before. To be found with `downcast_ref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// These are not as they were. It will never work, unless they are changed back.
    Changed(Vec<String>),
    /// This many bytes of the computer's memory are missing, also for what has no room on the
    /// card. Now, or from [`can_be_kept`] and [`take`]: even if nothing else had any.
    NoRoom(u64),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Refused::Changed(what) => {
                write!(to, "not as they were: {}", what.join(", "))
            }
            Refused::NoRoom(bytes) => {
                write!(to, "{} MB more have to be free", (bytes >> 20) + 1)
            }
        }
    }
}

impl std::error::Error for Refused {}

/// What the state on the card depends on. Each has a name for people, and all of them
/// must be the same.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub struct On(BTreeMap<String, String>);

impl On {
    /// The kernel, the card and its firmware. (Mesa's code is in the program's memory:
    /// see [`State`].)
    fn of(card: &Card, node: &Path) -> Result<On> {
        let device = device(node).unwrap_or_default();
        let read = |name: &str| {
            let text = std::fs::read_to_string(device.join(name));
            text.unwrap_or_default().trim().to_string()
        };
        let kernel = |name| {
            let text = std::fs::read_to_string(Path::new("/proc/sys/kernel").join(name));
            text.unwrap_or_default().trim().to_string()
        };
        let mut firmware = vec![read("vbios_version")];
        let files = std::fs::read_dir(device.join("fw_version"));
        for entry in files.into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            firmware.push(format!("{name} {}", read(&format!("fw_version/{name}"))));
        }
        firmware[1..].sort();
        let names = [
            "vendor",
            "device",
            "subsystem_vendor",
            "subsystem_device",
            "revision",
        ];
        let mut about = card.about()?;
        // Clocks, and how fast the slot is: these change with settings, and nothing that
        // is on the card depends on them.
        for (word, keep) in [
            (4, 0),
            (5, 0),
            (16, 0xffff_ffff),
            (33, 0xffff_ffff),
            (46, 0),
            (47, 0),
        ] {
            about[word] &= keep;
        }
        let about = about.map(u64::to_le_bytes).concat();
        let [all, visible] = card.memory()?;
        let on = [
            (
                "Linux",
                format!("{} {}", kernel("osrelease"), kernel("version")),
            ),
            ("the graphics card", names.map(read).join(" ")),
            ("its firmware", firmware.join(", ")),
            ("its memory", format!("{all} {visible}")),
            ("its properties", hex(&about)),
        ];
        Ok(On(on.map(|(name, it)| (name.to_string(), it)).into()))
    }

    /// For the AMD cards that are there now, in one line each.
    pub fn now() -> String {
        let nodes = nodes("renderD");
        let on = |node: &PathBuf| On::of(&Card::open(node).ok()?, node).ok();
        let all: BTreeSet<String> = nodes.iter().filter_map(on).map(|it| it.text()).collect();
        Vec::from_iter(all).join("\n")
    }

    fn text(&self) -> String {
        let all = self.0.iter().map(|(name, it)| format!("{name}: {it}"));
        all.collect::<Vec<_>>().join("; ")
    }

    /// The names of those that differ.
    fn changed(&self, now: &On) -> Vec<String> {
        let names: BTreeSet<&String> = self.0.keys().chain(now.0.keys()).collect();
        let differs = |name: &&&String| self.0.get(**name) != now.0.get(**name);
        names
            .iter()
            .filter(differs)
            .map(|it| it.to_string())
            .collect()
    }
}

fn hex(bytes: &[u8]) -> String {
    let digest = digest(&SHA256, bytes);
    digest
        .as_ref()
        .iter()
        .map(|it| format!("{it:02x}"))
        .collect()
}

/// The device of the card that `node`, in `/dev/dri`, is for.
fn device(node: &Path) -> Result<PathBuf> {
    let name = node.file_name().context("a device without a name")?;
    let path = Path::new("/sys/class/drm").join(name).join("device");
    path.canonicalize().context("a card without a device")
}

/// The devices of AMD cards whose name begins like this.
fn nodes(kind: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten();
    let mut all: Vec<PathBuf> = entries.map(|it| it.path()).collect();
    all.retain(|it| {
        let name = it.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with(kind) && process::driver(it).is_some_and(|it| it == "amdgpu")
    });
    all.sort();
    all
}

/// Whether this computer has an AMD card.
pub fn is_there() -> bool {
    !nodes("renderD").is_empty()
}

fn kind(node: &Path) -> &'static str {
    let name = node.file_name().unwrap_or_default().to_string_lossy();
    if name.starts_with("card") {
        "card"
    } else {
        "renderD"
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
struct Ring {
    context: u32,
    engine: u32,
    ring: u32,
    /// The number that its next work would have got.
    next: u64,
}

/// A piece of the card's addresses that has no memory, but may be used.
#[derive(Serialize, Deserialize, Debug, PartialEq, Clone, Copy)]
struct Empty {
    addr: u64,
    size: u64,
}

/// What a card file has besides its buffers.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
struct Rest {
    /// With their priorities.
    contexts: Vec<(u32, i32)>,
    /// Those that work was given to.
    rings: Vec<Ring>,
    syncobjs: Vec<(u32, Sync)>,
    empty: Vec<Empty>,
}

/// One open card file.
#[derive(Serialize, Deserialize)]
struct CardFile {
    client: Client,
    /// Each descriptor that has it, with its flags, the lowest first.
    fds: Vec<(i32, i32)>,
    node: PathBuf,
    rest: Rest,
    /// Memory of the program's own that it has lent to the card. Its content is there
    /// again with the program.
    lent: Vec<(Buffer, [u64; 3])>,
    shared: Shared,
}

impl CardFile {
    fn numbers(&self) -> Vec<i32> {
        self.fds.iter().map(|it| it.0).collect()
    }
}

/// A device of another driver that a program has only looked at.
#[derive(Serialize, Deserialize)]
struct Other {
    pid: i32,
    fds: Vec<(i32, i32)>,
    node: PathBuf,
    device: PathBuf,
}

/// A library of the driver in the program's memory: where it begins, and its
/// `NT_GNU_BUILD_ID`.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Library {
    pid: i32,
    name: String,
    addr: u64,
    build: Vec<u8>,
}

/// All that it takes to build it again, but for the content of the buffers. The numbers
/// of processes in it are those that they have in their own room.
#[derive(Serialize, Deserialize)]
pub struct State {
    format: u32,
    on: On,
    libraries: Vec<Library>,
    files: Vec<CardFile>,
    others: Vec<Other>,
    maps: Vec<CpuMap>,
    /// For each process with notes: how far its clock was ahead.
    ahead: BTreeMap<i32, i64>,
    /// The SHA-256 of each piece of the content, by its place.
    sums: BTreeMap<u64, String>,
    /// The size of that content, and of the part that belongs on the card.
    pub bytes: u64,
    pub on_card: u64,
    pub buffers: usize,
    /// The memory that its programs have besides. 0 in what an older Ferestre has written.
    #[serde(default)]
    pub own: u64,
}

impl State {
    pub fn read(bytes: &[u8]) -> Result<State> {
        #[derive(Deserialize)]
        struct Head {
            format: u32,
        }
        let head: Head = serde_json::from_slice(bytes).context("this is no state of a card")?;
        if head.format != FORMAT {
            bail!(Refused::Changed(vec!["the version of Ferestre".into()]));
        }
        serde_json::from_slice(bytes).context("the state of the card is damaged")
    }

    pub fn write(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    /// In a few words, for a log.
    pub fn text(&self) -> String {
        let count = |of: fn(&CardFile) -> usize| self.files.iter().map(of).sum::<usize>();
        format!(
            "{} card files, {} buffers with {} MB, {} lent, {} contexts, {} syncobjs, {} empty sparse pieces, {} mappings",
            self.files.len(),
            self.buffers,
            self.bytes >> 20,
            count(|it| it.lent.len()),
            count(|it| it.rest.contexts.len()),
            count(|it| it.rest.syncobjs.len()),
            count(|it| it.rest.empty.len()),
            self.maps.len(),
        )
    }
}

/// Memory that a game needs to come back.
#[derive(Debug, Clone, Copy, Default)]
struct Needs {
    /// All of its buffers, and those that belong on the card.
    bytes: u64,
    on_card: u64,
    /// Its programs' own, unless they have it already.
    own: u64,
}

/// Memory that is there for it: on the card, of the computer's what the card may use, and all
/// of the computer's.
#[derive(Debug, Clone, Copy)]
struct Room {
    card: u64,
    shared: u64,
    memory: u64,
}

impl Room {
    fn now(card: &Card) -> Result<Room> {
        let [own, shared] = card.heaps()?;
        Ok(Room {
            card: own.free,
            shared: shared.free,
            memory: process::available(),
        })
    }

    /// The most that this computer can ever have.
    fn at_best(card: &Card) -> Result<Room> {
        let [own, shared] = card.heaps()?;
        Ok(Room {
            card: own.usable,
            shared: shared.usable,
            memory: process::total(),
        })
    }
}

impl Needs {
    /// What the programs `pids`, which are there, have now.
    fn of(proc: &Path, open: &process::Open, pids: &[i32]) -> Result<Needs> {
        let mut needs = Needs {
            own: pids.iter().map(|it| process::own_memory(proc, *it)).sum(),
            ..Needs::default()
        };
        for holders in open.clients.values() {
            let card = Card::of(process::borrow(holders[0].0, holders[0].1)?);
            for it in card.buffers()? {
                let is_on_card = it.domains & card::VRAM != 0;
                // What it has lent is its own memory.
                if !crate::is_memory(&it) || it.is_import() || !is_on_card && card.is_lent(&it) {
                    continue;
                }
                needs.bytes += it.size;
                needs.on_card += if is_on_card { it.size } else { 0 };
            }
        }
        Ok(needs)
    }

    /// An error if there is not enough. The card need not have room for all that belongs
    /// there: the driver puts the rest into the computer's memory, as it did in the game.
    fn fit(&self, room: Room) -> Result<()> {
        let beside = self.on_card.saturating_sub(room.card);
        // What a copy goes through is lent to the card.
        let shared = self.bytes - self.on_card + beside + copy::MEMORY;
        let missing = shared.saturating_sub(room.shared);
        let missing = missing.max((shared + SPARE + self.own).saturating_sub(room.memory));
        if missing > 0 {
            bail!(Refused::NoRoom(missing));
        }
        Ok(())
    }
}

/// Only for tests.
#[derive(Default)]
pub struct How {
    /// Read all buffers back after they were built, and compare.
    pub check: bool,
    /// Give rings empty work up to their old numbers, if those are not above this.
    pub advance: u64,
}

/// The content on its way, with the sums of its pieces.
struct Summed<'a> {
    pieces: Option<&'a dyn Pieces>,
    sums: Mutex<BTreeMap<u64, String>>,
}

impl Pieces for Summed<'_> {
    fn write(&self, at: u64, content: &mut [u8]) -> Result<()> {
        let sum = hex(content);
        let mut sums = self.sums.lock().expect("nobody panics with it");
        let Some(pieces) = self.pieces else {
            // A second look at what was built.
            ensure!(
                sums.get(&at) == Some(&sum),
                "what is on the card is not what was taken from there"
            );
            return Ok(());
        };
        sums.insert(at, sum);
        drop(sums);
        pieces.write(at, content)
    }

    fn read(&self, at: u64, content: &mut [u8]) -> Result<()> {
        let pieces = self.pieces.context("there is nothing to read")?;
        pieces.read(at, content)?;
        let sums = self.sums.lock().expect("nobody panics with it");
        let wanted = sums.get(&at).cloned();
        drop(sums);
        ensure!(
            wanted == Some(hex(content)),
            "what was kept of the card is damaged"
        );
        Ok(())
    }
}

/// What of `ranges` is not covered by `maps`.
fn without(ranges: &[(u64, u64)], maps: impl Iterator<Item = (u64, u64)>) -> Vec<Empty> {
    let mut maps: Vec<_> = maps.collect();
    maps.sort_unstable();
    let mut left = Vec::new();
    let mut add = |addr: u64, end: u64| {
        if addr < end {
            let size = end - addr;
            left.push(Empty { addr, size });
        }
    };
    for &(from, size) in ranges {
        let (mut at, end) = (from, from + size);
        let first = maps.partition_point(|it| it.0 < at);
        // One before it can reach into it: buffers do not overlap.
        for &(from, size) in &maps[first.saturating_sub(1)..] {
            if from >= end {
                break;
            }
            if from + size > at {
                add(at, from.min(end));
                at = from + size;
            }
        }
        add(at, end);
    }
    left
}

fn look_at_rest(card: &Card, is_pending_fine: bool) -> Result<Rest> {
    let mut rest = Rest::default();
    let (mut number, mut last) = (1, 0);
    while number <= last + CONTEXTS {
        if card.has_context(number)? {
            rest.contexts.push((number, 0));
            last = number;
        }
        number += 1;
    }
    for &(context, _) in &rest.contexts {
        for engine in ENGINES {
            for ring in 0..RINGS {
                let Some(next) = card.next_number(context, (engine, ring))? else {
                    break;
                };
                if next == 1 {
                    continue;
                }
                let ended = card.wait_for(context, (engine, ring), next - 1, GPU_ENDS_WITHIN)?;
                ensure!(
                    ended == Some(true),
                    "the game's work on the card does not end"
                );
                rest.rings.push(Ring {
                    context,
                    engine,
                    ring,
                    next,
                });
            }
        }
    }
    let (mut number, mut last) = (1, 0);
    while number <= last + SYNCOBJS {
        if let Some(state) = card.sync(number)? {
            ensure!(
                is_pending_fine || state != Sync::Pending,
                "work that others do for the game does not end (syncobj {number})"
            );
            rest.syncobjs.push((number, state));
            last = number;
        }
        number += 1;
    }
    Ok(rest)
}

/// Make things with the numbers in `wanted`, which are in order, where the lowest
/// free number is always the next.
fn number(
    wanted: &[u32],
    mut make: impl FnMut(Option<usize>) -> Result<u32>,
    mut end: impl FnMut(u32),
) -> Result<()> {
    let mut fillers = Vec::new();
    let mut next = 1;
    let mut all = || -> Result<()> {
        for (which, &number) in wanted.iter().enumerate() {
            while next <= number {
                let given = make((next == number).then_some(which))?;
                if given != next || next != number {
                    fillers.push(given);
                }
                ensure!(given == next, "number {next} became {given}");
                next += 1;
            }
        }
        Ok(())
    };
    let made = all();
    fillers.into_iter().for_each(&mut end);
    made
}

fn build_rest(
    card: &Card,
    rest: &Rest,
    shared: &Shared,
    #[cfg(feature = "faults")] syncs: &[OwnedFd],
) -> Result<()> {
    for it in &rest.empty {
        card.map_sparse(it.addr, it.size)?;
    }
    let numbers: Vec<u32> = rest.contexts.iter().map(|it| it.0).collect();
    let make = |which: Option<usize>| card.context_with(which.map_or(0, |it| rest.contexts[it].1));
    number(&numbers, make, |it| card.free_context(it)).context("cannot make the contexts again")?;
    let numbers: Vec<u32> = rest.syncobjs.iter().map(|it| it.0).collect();
    let make = |which: Option<usize>| {
        #[cfg(feature = "faults")]
        if let Some(sync) = which.and_then(|it| syncs.get(it)) {
            return card.take_sync(sync);
        }
        if let Some(first) = which.and_then(|it| shared.first(numbers[it])) {
            return card.take_sync(&card.share_sync(first)?);
        }
        card.create_sync(which.map_or(Sync::Empty, |it| rest.syncobjs[it].1))
    };
    number(&numbers, make, |it| card.destroy_sync(it)).context("cannot make the syncobjs again")
}

/// Give a ring empty work until its next one gets number `next`.
fn advance(card: &Card, ring: &Ring, commands: (u64, u32)) -> Result<()> {
    let (addr, buffer) = commands;
    let place = (ring.engine, ring.ring);
    let mut last = 0;
    while last + 1 < ring.next {
        last = card.submit(ring.context, place, addr, 64, &[buffer])?;
        // The kernel keeps only so many at once, and waits then.
    }
    match card.wait_for(ring.context, place, last, GPU_ENDS_WITHIN)? {
        Some(true) => Ok(()),
        _ => bail!("empty work does not end"),
    }
}

/// Bring the rings whose number is at most `limit` to it. `buffers` are those of the game.
fn advance_all(card: &Card, buffers: &[Buffer], rings: &[Ring], limit: u64) -> Result<()> {
    let rings: Vec<_> = rings.iter().filter(|it| it.next <= limit).collect();
    if rings.is_empty() {
        return Ok(());
    }
    let mut done = Ok(());
    for (words, engines) in [(0u32, [2, 2]), (0xffff_1000, [0, 1])] {
        let buffer = card.create(card::PAGE, card::PAGE, card::GTT, 0)?;
        let one = || -> Result<()> {
            let offset = card.mmap_offset(buffer)?;
            let mut memory = copy::Mapping::new(card::PAGE, libc::MAP_SHARED, card.fd(), offset)?;
            let text: Vec<u8> = (0..16).flat_map(|_| words.to_le_bytes()).collect();
            memory.content(64).copy_from_slice(&text);
            let access = card::READ | card::EXECUTE;
            let addr = copy::map_apart(card, buffers, buffer, card::PAGE, access)?;
            let mut own = rings.iter().filter(|it| engines.contains(&it.engine));
            own.try_for_each(|it| advance(card, it, (addr, buffer)))
        };
        done = done.and_then(|()| one());
        card.close(buffer);
    }
    done
}

fn fds_of(holders: &[(i32, i32)]) -> Vec<i32> {
    holders.iter().map(|it| it.1).collect()
}

/// What of each card file in `open` is open as other files too. `None` if somebody else has
/// some of it now, or if something is just being made or thrown away.
fn shared_of(
    open: &process::Open,
    handed: &Handed,
    found: &Survey,
    ours: &Card,
) -> Result<Option<Vec<Shared>>> {
    if found.elsewhere > 0 {
        return Ok(None);
    }
    let mut all = Vec::new();
    for (which, (number, holders)) in open.clients.iter().enumerate() {
        let notes = notes_of(Path::new(PROC), *number, holders, false)?;
        let (pid, fds) = (holders[0].0, fds_of(holders));
        let card = &found.cards[which];
        let pictures = &found.pictures[which];
        let one = handed.of_card((pid, &fds), card, ours, &notes, pictures)?;
        if notes.is_busy {
            return Ok(None);
        }
        let Some(one) = one else { return Ok(None) };
        all.push(one);
    }
    Ok(handed.is_all(all.iter()).then_some(all))
}

/// Whether the desktop, and whoever else had some of it, has given back all pictures of these
/// processes, which may run. An error if somebody still has some after a while. A program that
/// always makes and ends things gives no answer while it runs: [`is_ready`] says it then.
pub fn has_let_go(pids: &[i32]) -> Result<()> {
    let end = Instant::now() + LETS_GO_WITHIN;
    let look = || -> Result<Given> {
        let open = process::open_any(Path::new(PROC), pids)?;
        let Some(handed) = Handed::of(Path::new(PROC), pids)? else {
            return Ok(Given::Unknown);
        };
        if open.clients.is_empty() {
            return Ok(if handed.is_empty() {
                Given::Back
            } else {
                Given::Unknown
            });
        }
        let found = survey(&open, alone(&open.node)?, &handed, Program::Windows)?;
        if found.elsewhere > 0 {
            return Ok(Given::NotYet);
        }
        let ours = Card::open(&open.node)?;
        let all = shared_of(&open, &handed, &found, &ours)?;
        Ok(if all.is_some() {
            Given::Back
        } else {
            Given::Unknown
        })
    };
    loop {
        // While it runs, something can go between two looks.
        let given = look();
        if matches!(given, Ok(Given::Back)) {
            return Ok(());
        }
        if Instant::now() > end {
            ensure!(
                !matches!(given, Ok(Given::NotYet)),
                "another program has some of its pictures, or gave it some"
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What one look at a program that runs says of its pictures.
enum Given {
    Back,
    NotYet,
    Unknown,
}

/// Whether a game that runs can be kept, as far as that can be told then. `pids` are all
/// of its processes.
pub fn can_be_kept(pids: &[i32]) -> Result<()> {
    let proc = Path::new(PROC);
    let open = process::open_any(proc, pids)?;
    // What will not go with the window.
    Handed::of(proc, pids)?;
    for (number, holders) in &open.clients {
        let notes = notes_of(proc, *number, holders, false)?;
        let syncs = notes.shared_syncs(&fds_of(holders));
        ensure!(
            !syncs.iter().any(|it| it.is_foreign),
            "it uses a syncobj that came from another program"
        );
    }
    if open.clients.is_empty() {
        return Ok(());
    }
    Needs::of(proc, &open, pids)?.fit(Room::at_best(&Card::open(&open.node)?)?)
}

/// The notes of the one process that has card file `number`.
fn notes_of(proc: &Path, number: u64, holders: &[(i32, i32)], has_buffers: bool) -> Result<Notes> {
    let pid = holders[0].0;
    ensure!(
        holders.iter().all(|it| it.0 == pid),
        "two of its programs share a file of the card"
    );
    let fds = fds_of(holders);
    let notes = Notes::of(proc, pid)?.context(
        "it was started without the library that notes what it asks of the graphics card",
    )?;
    notes.check(&fds, number, has_buffers)?;
    Ok(notes)
}

/// How many hold a buffer that is not shared, on this kernel.
fn alone(node: &Path) -> Result<u64> {
    let card = Card::open(node)?;
    let buffer = card.create(card::PAGE, card::PAGE, card::GTT, 0)?;
    Ok(card.holders(buffer)?.count)
}

/// Whether the processes `pids`, which stand still right now, can be saved like this. All work
/// that the card does for them has ended then. False if one has just asked the
/// driver for something: let them go on, and ask again a moment later. They need not be
/// traced by this program.
pub fn is_ready(pids: &[i32]) -> Result<bool> {
    let proc = Path::new(PROC);
    let open = process::open_any(proc, pids)?;
    // Known at once, before all of its memory is written down for nothing.
    let Some(handed) = Handed::of(proc, pids)? else {
        return Ok(false);
    };
    if open.clients.is_empty() {
        ensure!(
            handed.is_empty(),
            "it has pictures of another program, and none of its own"
        );
        return Ok(true);
    }
    for (number, holders) in &open.clients {
        let notes = notes_of(proc, *number, holders, false)?;
        if notes.is_busy {
            return Ok(false);
        }
        let card = Card::of(process::borrow(holders[0].0, holders[0].1)?);
        for buffer in card.buffers()? {
            card.wait_idle(buffer.handle, GPU_ENDS_WITHIN)?;
        }
    }
    let found = survey(&open, alone(&open.node)?, &handed, Program::Windows)?;
    if shared_of(&open, &handed, &found, &Card::open(&open.node)?)?.is_none() {
        return Ok(false);
    }
    let answers = found.answers;
    for &pid in &open.pids {
        for tid in std::fs::read_dir(proc.join(format!("{pid}/task")))?.flatten() {
            let tid = tid.file_name().to_string_lossy().parse()?;
            if trace::may_be_mapping(pid, tid, &answers)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Only for a trial within one boot: what the desktop has too (the window's pictures, and
/// all syncobjs, as nobody can tell which of them it has) goes over to the new file as it is.
#[cfg(feature = "faults")]
#[derive(Default)]
pub struct Carry {
    /// For each card file.
    buffers: Vec<Vec<(Buffer, OwnedFd)>>,
    syncs: Vec<Vec<OwnedFd>>,
}

/// Take all that the processes `pids` have on the card out to `to`. They stand still until
/// this returns, and [`is_ready`] has said yes. Nothing of theirs is changed.
pub fn take(pids: &[i32], to: &dyn Pieces) -> Result<State> {
    take_with(
        pids,
        to,
        #[cfg(feature = "faults")]
        None,
    )
}

/// The same, but `carry` gets what cannot be taken out.
pub fn take_with(
    pids: &[i32],
    to: &dyn Pieces,
    #[cfg(feature = "faults")] mut carry: Option<&mut Carry>,
) -> Result<State> {
    let proc = Path::new(PROC);
    #[cfg(feature = "faults")]
    let is_carried = carry.is_some();
    #[cfg(not(feature = "faults"))]
    let is_carried = false;

    let handed = Handed::of(proc, pids)?.context("it was stopped as it handed something over")?;
    let open = process::open(proc, pids)?;
    ensure!(
        !process::is_open_elsewhere(proc, pids, &open),
        "another program uses the game's graphics"
    );
    ensure!(
        process::available() > copy::MEMORY + SPARE,
        "too little memory is free"
    );
    // Before anything is copied: a computer that is too small for it stays so.
    let needs = Needs::of(proc, &open, pids)?;
    needs.fit(Room::at_best(&Card::open(&open.node)?)?)?;
    // On a file of our own: that this kernel does all that `build` will need.
    let (ours, alone) = try_card(&open.node, &InMemory::default())?;
    let nothing = Handed::default();
    let own = if is_carried { &nothing } else { &handed };
    let found = survey(&open, alone, own, Program::Windows)?;
    try_kinds(&ours, &found.clients).context("this kernel would not make its buffers again")?;
    // After that, as it leaves something at an address that a buffer can have too.
    try_rest(&ours)?;
    // The kernel lets a program see a buffer that it has closed, and does not list it any more.
    let mut seen = 0;
    for &pid in &open.pids {
        seen += process::cpu_maps(proc, pid)?.len();
    }
    ensure!(
        seen == found.cpu_maps.len(),
        "it sees memory of the card whose buffer it has closed"
    );
    // By now it can still go on: what would fail in `build` for a reason of its own has to
    // fail here.
    let pids_with_maps: BTreeSet<i32> = found.cpu_maps.iter().map(|it| it.pid).collect();
    borrow_all(pids_with_maps, |traced| try_pieces(traced, &found))
        .context("this system would not map its graphics memory again")?;
    let of_window = match is_carried {
        true => Some(open.clients.iter().map(|_| Shared::default()).collect()),
        false => shared_of(&open, &handed, &found, &ours)?,
    };
    let mut of_window = of_window.map(Vec::into_iter);
    drop(ours);

    let mut files = Vec::new();
    let mut ahead = BTreeMap::new();
    let all = found.clients.into_iter().zip(&found.cards);
    for ((client, card), (number, holders)) in all.zip(&open.clients) {
        let entries = card.buffers()?;
        let notes = notes_of(proc, *number, holders, !entries.is_empty())?;
        ensure!(
            !notes.is_busy,
            "it was stopped as it asked for something on the card"
        );
        ahead.insert(client.pid, notes.ahead);
        for entry in &entries {
            card.wait_idle(entry.handle, GPU_ENDS_WITHIN)?;
        }
        let mut fds = holders
            .iter()
            .map(|(pid, fd)| Ok((*fd, process::flags(proc, *pid, *fd)?)))
            .collect::<Result<Vec<_>>>()?;
        fds.sort_unstable();
        let numbers: Vec<i32> = fds.iter().map(|it| it.0).collect();

        // Those that `survey` leaves out.
        let known: HashSet<u32> = client.buffers.iter().map(|it| it.handle).collect();
        let mut lent = Vec::new();
        #[cfg(feature = "faults")]
        let mut shared = Vec::new();
        for entry in entries.iter().filter(|it| !known.contains(&it.handle)) {
            let (handle, size) = (entry.handle, entry.size);
            let is_lent = !entry.is_import() && card.is_lent(entry);
            if let Some(it) = is_lent
                .then(|| notes.lent(&numbers, handle, size))
                .flatten()
            {
                let Lent { addr, size, flags } = it;
                lent.push((describe(card, entry)?, [addr, size, flags]));
                continue;
            }
            #[cfg(feature = "faults")]
            if is_carried && !is_lent && crate::is_memory(entry) {
                ensure!(
                    !is_seen(proc, card, client.pid, entry)?,
                    "the processor sees a shared buffer"
                );
                shared.push((describe(card, entry)?, card.share(handle)?));
                continue;
            }
            let what = match is_lent {
                true => "memory of its own, of which nothing is noted",
                false => "shared with another program, or special",
            };
            bail!(
                "a buffer cannot be made again: {} KiB, domains {:#x}, {what}",
                size >> 10,
                entry.domains
            );
        }

        let shared_files = of_window.as_mut().and_then(Iterator::next);
        let shared_files = shared_files.context("it was stopped as its window came or went")?;
        let mut rest = look_at_rest(card, is_carried)?;
        for (context, priority) in &mut rest.contexts {
            *priority = notes.priority(&numbers, *context);
        }
        let own = client.buffers.iter().chain(lent.iter().map(|it| &it.0));
        let mut maps: Vec<_> = own
            .flat_map(|it| &it.maps)
            .map(|it| (it.addr, it.size))
            .collect();
        #[cfg(feature = "faults")]
        maps.extend(
            shared
                .iter()
                .flat_map(|it| &it.0.maps)
                .map(|it| (it.addr, it.size)),
        );
        maps.sort_unstable();
        rest.empty = without(&notes.empty(&numbers)?, maps.into_iter());
        #[cfg(feature = "faults")]
        if let Some(carry) = &mut carry {
            let syncs = rest.syncobjs.iter().map(|it| card.share_sync(it.0));
            carry.syncs.push(syncs.collect::<Result<_>>()?);
            carry.buffers.push(shared);
        }
        let node = std::fs::read_link(proc.join(format!("{}/fd/{}", client.pid, client.fd)))?;
        files.push(CardFile {
            client,
            fds,
            node,
            rest,
            lent,
            shared: shared_files,
        });
    }

    let mut others = Vec::new();
    for &pid in pids {
        for (_, (node, fds)) in process::only_looked_at(proc, pid)? {
            let with_flags = |fd| Ok((fd, process::flags(proc, pid, fd)?));
            others.push(Other {
                pid,
                fds: fds.into_iter().map(with_flags).collect::<Result<_>>()?,
                device: device(&node)?,
                node,
            });
        }
    }
    let mut libraries = Vec::new();
    for &pid in &open.pids {
        libraries.extend(libraries_of(proc, pid)?);
    }

    let own_card = Card::open(&open.node)?;
    let contexts = files.iter().flat_map(|it| &it.rest.contexts);
    for priority in contexts.map(|it| it.1).collect::<BTreeSet<_>>() {
        // One above the normal may need rights that the program had, and we have not.
        let context = own_card
            .context_with(priority)
            .with_context(|| format!("this system would not give it the priority {priority}"))?;
        own_card.free_context(context);
    }
    try_lent(&files, &found.cards)?;

    let summed = Summed {
        pieces: Some(to),
        sums: Mutex::default(),
    };
    for (it, card) in files.iter().zip(&found.cards) {
        let (buffers, file) = (&it.client.buffers, it.client.file);
        copy::all(card, buffers, file, &summed, Way::Out, None)?;
    }
    let on_card = files.iter().flat_map(|it| &it.client.buffers);
    let on_card = on_card.filter(|it| it.domains & card::VRAM != 0);
    let mut state = State {
        format: FORMAT,
        on: On::of(&own_card, &open.node)?,
        libraries,
        on_card: on_card.map(|it| it.size).sum(),
        files,
        others,
        maps: found.cpu_maps,
        ahead,
        sums: summed.sums.into_inner().expect("nobody panics with it"),
        bytes: found.moved.bytes,
        buffers: found.moved.buffers,
        own: needs.own,
    };
    renumber(&mut state, |pid| {
        process::inner(proc, pid).context("a process has ended")
    })?;
    Ok(state)
}

/// Have `work` borrow threads of processes that stand still by `SIGSTOP`, and do so again
/// after it. If this program is killed meanwhile, they end too: a thread would go on in the
/// middle of a call that is not its own.
fn borrow_all(
    pids: impl IntoIterator<Item = i32>,
    work: impl FnOnce(&[Traced]) -> Result<()>,
) -> Result<()> {
    let mut traced = Vec::new();
    let stopped = pids.into_iter().try_for_each(|pid| -> Result<()> {
        traced.push(Traced::stop(pid)?);
        Ok(())
    });
    let done = stopped
        .and_then(|()| traced.iter().try_for_each(|it| it.end_with_us(true)))
        .and_then(|()| work(&traced));
    leave(traced, true);
    done
}

/// Have the program lend each piece of its own memory to the card a second time, and end that.
/// The kernel can refuse what it once allowed: the program can have given the memory back since.
fn try_lent(files: &[CardFile], cards: &[Card]) -> Result<()> {
    let with_lent = || files.iter().zip(cards).filter(|it| !it.0.lent.is_empty());
    let pids: BTreeSet<i32> = with_lent().map(|it| it.0.client.pid).collect();
    borrow_all(pids, |traced| {
        for (file, card) in with_lent() {
            let process = of(traced, file.client.pid)?;
            let before: HashSet<u32> = card.buffers()?.iter().map(|it| it.handle).collect();
            let done = file.lent.iter().try_for_each(|(_, at)| -> Result<()> {
                let handle = process.borrow(|thread| thread.lend(file.client.fd, *at))?;
                card.close(handle);
                Ok(())
            });
            // Also one that came although something failed after it: nobody notes it, and the
            // game could never be kept again.
            for new in card.buffers()? {
                if !before.contains(&new.handle) {
                    card.close(new.handle);
                }
            }
            done?;
        }
        Ok(())
    })
}

#[cfg(feature = "faults")]
fn is_seen(proc: &Path, card: &Card, pid: i32, entry: &card::Entry) -> Result<bool> {
    let Ok(from) = card.mmap_offset(entry.handle) else {
        return Ok(false);
    };
    let maps = process::cpu_maps(proc, pid)?;
    Ok(maps
        .iter()
        .any(|it| it.offset >= from && it.offset - from < entry.size))
}

/// Contexts, syncobjs and a sparse range, once on a device of our own.
fn try_rest(ours: &Card) -> Result<()> {
    let trial = Rest {
        contexts: vec![(2, 0)],
        rings: Vec::new(),
        syncobjs: vec![
            (2, Sync::Point(1 << 40)),
            (4, Sync::Signalled),
            (5, Sync::Empty),
            (6, Sync::Point(1 << 40)),
        ],
        empty: vec![Empty {
            addr: 1 << 33,
            size: 1 << 21,
        }],
    };
    // Two numbers of one syncobj, as each picture of a window has them.
    let shared = Shared {
        same: vec![vec![2, 6]],
        ..Shared::default()
    };
    build_rest(
        ours,
        &trial,
        &shared,
        #[cfg(feature = "faults")]
        &[],
    )?;
    let mut seen = look_at_rest(ours, false)?;
    seen.rings.clear();
    seen.empty.clone_from(&trial.empty);
    ensure!(
        seen == trial,
        "this kernel makes something else than it was asked for"
    );
    ours.signal(6, 1 << 41)?;
    ensure!(
        ours.sync(2)? == Some(Sync::Point(1 << 41)),
        "this kernel makes a second syncobj where one was asked for"
    );
    Ok(())
}

/// The driver's libraries that a process has in its memory.
fn libraries_of(proc: &Path, pid: i32) -> Result<Vec<Library>> {
    let maps = std::fs::read_to_string(proc.join(format!("{pid}/maps")))?;
    let mut all = Vec::new();
    for line in maps.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let (Some(range), Some(offset), Some(path)) = (words.first(), words.get(2), words.get(5))
        else {
            continue;
        };
        let name = path.rsplit('/').next().unwrap_or_default();
        let is_driver = ["libvulkan_radeon", "libdrm_amdgpu", "libgallium"]
            .iter()
            .any(|it| name.starts_with(it));
        if is_driver && offset.bytes().all(|it| it == b'0') {
            let addr = u64::from_str_radix(range.split('-').next().unwrap_or_default(), 16)?;
            all.push(Library {
                pid,
                name: name.into(),
                addr,
                build: build_id(pid, addr),
            });
        }
    }
    Ok(all)
}

/// The number that the linker gave the library whose first page is at `addr`.
fn build_id(pid: i32, addr: u64) -> Vec<u8> {
    const HEAD: [u8; 16] = *b"\x04\0\0\0\x14\0\0\0\x03\0\0\0GNU\0";
    let page = trace::read_bytes(pid, addr, 4096);
    let at = page.windows(16).position(|it| *it == HEAD);
    let id = at.and_then(|at| page.get(at + 16..at + 36));
    id.unwrap_or_default().to_vec()
}

fn renumber(state: &mut State, to: impl Fn(i32) -> Result<i32>) -> Result<()> {
    for it in &mut state.files {
        it.client.pid = to(it.client.pid)?;
    }
    for it in &mut state.maps {
        it.pid = to(it.pid)?;
    }
    for it in &mut state.others {
        it.pid = to(it.pid)?;
    }
    for it in &mut state.libraries {
        it.pid = to(it.pid)?;
    }
    let ahead = std::mem::take(&mut state.ahead).into_iter();
    state.ahead = ahead
        .map(|(pid, it)| Ok((to(pid)?, it)))
        .collect::<Result<_>>()?;
    Ok(())
}

/// The numbers of processes in `state` become those that `pids` have here.
fn find_processes(state: &mut State, pids: &[i32]) -> Result<()> {
    let proc = Path::new(PROC);
    let pairs = pids
        .iter()
        .filter_map(|&pid| Some((process::inner(proc, pid)?, pid)));
    let here: BTreeMap<i32, i32> = pairs.collect();
    renumber(state, |pid| {
        let found = here.get(&pid).copied();
        found.with_context(|| format!("process {pid} is not there"))
    })
}

/// Stop the processes that `state` is about, and all their threads.
fn stop(state: &State) -> Result<Vec<Traced>> {
    let of_files = state.files.iter().map(|it| it.client.pid);
    let others = state.others.iter().map(|it| it.pid);
    let all: BTreeSet<i32> = of_files
        .chain(others)
        .chain(state.maps.iter().map(|it| it.pid))
        .collect();
    all.into_iter().map(Traced::stop).collect()
}

fn of(traced: &[Traced], pid: i32) -> Result<&Traced> {
    let found = traced.iter().find(|it| it.pid == pid);
    found.context("a process has ended")
}

/// Have each process do something with the pieces of buffers that it has mapped.
fn with_maps<T>(
    traced: &[Traced],
    maps: &[CpuMap],
    list: impl Fn(&mut dyn Iterator<Item = &CpuMap>) -> Result<Vec<T>>,
    work: impl Fn(&Caller, &[T]) -> Result<()>,
) -> Result<()> {
    for process in traced {
        let own = list(&mut maps.iter().filter(|it| it.pid == process.pid))?;
        if !own.is_empty() {
            process.borrow(|thread| work(thread, &own))?;
        }
    }
    Ok(())
}

fn open_in(traced: &[Traced], pid: i32, node: &Path, fds: &[(i32, i32)]) -> Result<()> {
    let node = std::ffi::CString::new(node.as_os_str().as_encoded_bytes())?;
    of(traced, pid)?.borrow(|thread| thread.open_as(&node, fds))
}

/// Let go of processes, or end them if they are of no use any more.
fn leave(traced: Vec<Traced>, are_well: bool) {
    let how = if are_well {
        Traced::release
    } else {
        Traced::kill
    };
    traced.into_iter().for_each(how);
    trace::reap();
}

/// Close the card in a game that stays in memory, after [`take`]: it has nothing there any
/// more, and cannot go on until [`build`]. It stands still (`SIGSTOP`). After an error it is ended.
pub fn close(state: &State, pids: &[i32]) -> Result<()> {
    let mut state = State::read(&state.write()?)?;
    find_processes(&mut state, pids)?;
    let traced = stop(&state)?;
    let done = (|| {
        traced.iter().try_for_each(|it| it.end_with_us(true))?;
        with_maps(
            &traced,
            &state.maps,
            |maps| Ok(maps.map(|it| (it.addr, it.size)).collect()),
            Caller::reserve,
        )?;
        for it in &state.files {
            open_in(&traced, it.client.pid, Path::new(NOTHING), &it.fds)?;
            for file in it.shared.files() {
                open_in(&traced, it.client.pid, Path::new(NOTHING), &file.fds)?;
            }
        }
        traced.iter().try_for_each(|it| it.end_with_us(false))
    })();
    leave(traced, done.is_ok());
    done.context("closing the card")
}

/// Whether something of what `build` would do speaks against it now. `None` where all is
/// well. Changes nothing.
fn node_for(state: &State) -> Result<BTreeMap<&'static str, PathBuf>> {
    let mut found = BTreeMap::new();
    let mut why: Option<Vec<String>> = None;
    for it in &state.files {
        let kind = kind(&it.node);
        if found.contains_key(kind) {
            continue;
        }
        for node in nodes(kind) {
            let changed = state.on.changed(&On::of(&Card::open(&node)?, &node)?);
            if changed.is_empty() {
                found.insert(kind, node);
                break;
            }
            // The most similar one says best what it is.
            if why.as_ref().is_none_or(|it| it.len() > changed.len()) {
                why = Some(changed);
            }
        }
        if !found.contains_key(kind) {
            let nothing = || vec!["the graphics card".into()];
            bail!(Refused::Changed(why.unwrap_or_else(nothing)));
        }
    }
    Ok(found)
}

/// Whether `state` can be built now, as far as that can be told without the processes: the
/// error is a [`Refused`] then.
pub fn check(state: &State) -> Result<()> {
    check_with(state, state.own)
}

/// The same where its programs need `own` bytes more for themselves.
fn check_with(state: &State, own: u64) -> Result<()> {
    let nodes = node_for(state)?;
    let Some(node) = nodes.values().next() else {
        return Ok(());
    };
    let needs = Needs {
        bytes: state.bytes,
        on_card: state.on_card,
        own,
    };
    needs.fit(Room::now(&Card::open(node)?)?)
}

/// Give the processes `pids` all that `state` and `from` have. They stand still by `SIGSTOP`,
/// before and after it, and are as described at the top. If the error is a [`Refused`],
/// nothing has been changed; after any other they are ended. `from` is only read.
pub fn build(state: &State, from: &dyn Pieces, pids: &[i32]) -> Result<()> {
    build_with(
        state,
        from,
        pids,
        &How::default(),
        #[cfg(feature = "faults")]
        None,
    )
}

pub fn build_with(
    state: &State,
    from: &dyn Pieces,
    pids: &[i32],
    how: &How,
    #[cfg(feature = "faults")] carry: Option<&Carry>,
) -> Result<()> {
    let proc = Path::new(PROC);
    let mut state = State::read(&state.write()?)?;
    // Its programs are there, with their memory.
    check_with(&state, 0)?;
    let nodes = node_for(&state)?;
    let Some(first) = nodes.values().next() else {
        return Ok(());
    };
    // A last look at whether this kernel can do it, before anything of the game's.
    let (ours, _) = try_card(first, &InMemory::default())?;
    try_rest(&ours)?;
    drop(ours);
    find_processes(&mut state, pids)?;
    for it in &state.libraries {
        if it.build != build_id(it.pid, it.addr) {
            bail!(Refused::Changed(vec![it.name.clone()]));
        }
    }

    let traced = stop(&state)?;
    let done = (|| -> Result<()> {
        // A thread makes calls for us although its process is stopped, and stops again
        // when we let go of it. Until then all of it ends with us.
        traced.iter().try_for_each(|it| it.end_with_us(true))?;
        are_reserved(proc, &state)?;
        for it in &state.others {
            let node = same_device(it).context("a device that it looked at is not there")?;
            open_in(&traced, it.pid, &node, &it.fds)?;
        }
        let mut cards = Vec::new();
        for it in &state.files {
            open_in(&traced, it.client.pid, &nodes[kind(&it.node)], &it.fds)?;
            let card = Card::of(process::borrow(it.client.pid, it.fds[0].0)?);
            ensure!(card.buffers()?.is_empty(), "the new file is not empty");
            cards.push(card);
        }
        let summed = |pieces| Summed {
            pieces,
            sums: Mutex::new(state.sums.clone()),
        };
        for (which, (it, card)) in state.files.iter().zip(&cards).enumerate() {
            #[cfg(feature = "faults")]
            let (shared, syncs) = match carry {
                Some(carry) => (&carry.buffers[which][..], &carry.syncs[which][..]),
                None => (&[][..], &[][..]),
            };
            let _ = which;
            build_buffers(
                it,
                card,
                of(&traced, it.client.pid)?,
                #[cfg(feature = "faults")]
                shared,
            )
            .context("cannot make the buffers again")?;
            build_rest(
                card,
                &it.rest,
                &it.shared,
                #[cfg(feature = "faults")]
                syncs,
            )?;
            hand_out(of(&traced, it.client.pid)?, it)?;
            let (buffers, file) = (&it.client.buffers, it.client.file);
            copy::all(card, buffers, file, &summed(Some(from)), Way::In, None)?;
            advance_all(card, buffers, &it.rest.rings, how.advance)?;
            card.leave();
        }
        #[cfg(feature = "faults")]
        let is_carried = carry.is_some();
        #[cfg(not(feature = "faults"))]
        let is_carried = false;
        for (it, card) in state.files.iter().zip(&cards) {
            is_as_it_was(it, card, is_carried)?;
            if how.check {
                let (buffers, file) = (&it.client.buffers, it.client.file);
                copy::all(card, buffers, file, &summed(None), Way::Out, None)?;
            }
        }
        let handle = |map: &CpuMap| state.files[map.client].client.buffers[map.buffer].handle;
        with_maps(
            &traced,
            &state.maps,
            |maps| pieces(maps, handle, &cards),
            Caller::map_pieces,
        )?;
        for it in &state.files {
            let pid = it.client.pid;
            let fds = it.numbers();
            let ahead = process::clock_ahead(proc, pid);
            let was = state.ahead.get(&pid).copied().unwrap_or(0);
            of(&traced, pid)?.move_limits(&fds, was - ahead)?;
            let number = process::client(proc, (pid, fds[0])).context("the new file is gone")?;
            let notes = Notes::of(proc, pid)?.context("the notes are gone")?;
            notes.go_on_as(&fds, number, ahead)?;
        }
        if !is_carried {
            are_shared_as_they_were(&state, pids, first)?;
        }
        traced.iter().try_for_each(|it| it.end_with_us(false))
    })();
    leave(traced, done.is_ok());
    done
}

/// Where buffers are to be mapped there must be nothing that the program uses.
fn are_reserved(proc: &Path, state: &State) -> Result<()> {
    let mut free: BTreeMap<i32, Vec<(u64, u64)>> = BTreeMap::new();
    for map in &state.maps {
        let own = match free.entry(map.pid) {
            std::collections::btree_map::Entry::Occupied(it) => it.into_mut(),
            std::collections::btree_map::Entry::Vacant(it) => {
                let maps = std::fs::read_to_string(proc.join(format!("{}/maps", map.pid)))?;
                it.insert(nobody_may_touch(&maps))
            }
        };
        let (addr, end) = (map.addr, map.addr + map.size);
        let at = own.partition_point(|it| it.0 <= addr);
        ensure!(
            at > 0 && own[at - 1].1 >= end,
            "something else is at {addr:#x}, where a buffer was"
        );
    }
    Ok(())
}

/// The ranges in `maps` that are memory without any access. Neighbours are one.
fn nobody_may_touch(maps: &str) -> Vec<(u64, u64)> {
    let mut all: Vec<(u64, u64)> = Vec::new();
    for line in maps.lines().filter(|it| it.contains(" ---p ")) {
        let range = line.split(' ').next().and_then(|it| it.split_once('-'));
        let number = |it| u64::from_str_radix(it, 16).ok();
        let Some((Some(from), Some(to))) = range.map(|(from, to)| (number(from), number(to)))
        else {
            continue;
        };
        match all.last_mut() {
            Some(last) if last.1 == from => last.1 = to,
            _ => all.push((from, to)),
        }
    }
    all
}

/// The device of another driver, which may have another name after a restart.
fn same_device(it: &Other) -> Option<PathBuf> {
    let entries = std::fs::read_dir("/dev/dri").ok()?.flatten();
    let mut nodes = entries.map(|entry| entry.path());
    nodes.find(|node| {
        kind(node) == kind(&it.node) && device(node).is_ok_and(|device| device == it.device)
    })
}

fn build_buffers(
    it: &CardFile,
    card: &Card,
    process: &Traced,
    #[cfg(feature = "faults")] shared: &[(Buffer, OwnedFd)],
) -> Result<()> {
    enum From<'a> {
        Own,
        Lent([u64; 3]),
        #[cfg(feature = "faults")]
        Shared(&'a OwnedFd),
        #[allow(dead_code)]
        Nothing(std::marker::PhantomData<&'a ()>),
    }
    let mut wanted: Vec<(&Buffer, From)> = (it.client.buffers.iter())
        .map(|it| (it, From::Own))
        .collect();
    wanted.extend(it.lent.iter().map(|(it, at)| (it, From::Lent(*at))));
    #[cfg(feature = "faults")]
    wanted.extend(shared.iter().map(|(it, fd)| (it, From::Shared(fd))));
    wanted.sort_by_key(|it| it.0.handle);
    let numbers: Vec<u32> = wanted.iter().map(|it| it.0.handle).collect();
    let make = |which: Option<usize>| -> Result<u32> {
        let Some(which) = which else {
            return card.create(card::PAGE, card::PAGE, card::GTT, 0);
        };
        let (buffer, from) = &wanted[which];
        let handle = match from {
            From::Lent(at) => process.borrow(|thread| thread.lend(it.client.fd, *at))?,
            #[cfg(feature = "faults")]
            From::Shared(fd) => card.take_shared(fd)?,
            _ => {
                let (align, domains) = (buffer.align, buffer.domains);
                let handle = card.create(buffer.size, align, domains, buffer.flags)?;
                card.set_metadata(handle, &buffer.metadata)?;
                handle
            }
        };
        (buffer.maps.iter()).try_for_each(|map| card.map(handle, *map))?;
        Ok(handle)
    };
    number(&numbers, make, |it| card.close(it))?;
    // Where the card was full, and nothing could be moved away from it, the driver has made it a
    // buffer that may be in either memory for good, and not one that only had to go there.
    let own: BTreeMap<u32, &Buffer> = (it.client.buffers.iter())
        .map(|it| (it.handle, it))
        .collect();
    for entry in card.buffers()? {
        match own.get(&entry.handle) {
            Some(was) if was.domains == card::VRAM && entry.domains == card::VRAM | card::GTT => {
                card.belongs(entry.handle, was.domains)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Have the program make those files again that are of something on the card.
fn hand_out(process: &Traced, it: &CardFile) -> Result<()> {
    let own = libc::O_CLOEXEC | libc::O_ACCMODE;
    let make = |request, file: &File, how: i32| {
        process.borrow(|thread| {
            let what = (file.handle, how as u32);
            thread.hand_out(it.fds[0].0, request, what, &file.fds)
        })
    };
    for file in &it.shared.pictures {
        make(card::PRIME_HANDLE_TO_FD, file, file.fds[0].1 & own)?;
    }
    for file in &it.shared.syncs {
        make(card::SYNCOBJ_HANDLE_TO_FD, file, 0)?;
    }
    Ok(())
}

/// The same look as in [`take_with`] at what is open as files too.
fn are_shared_as_they_were(state: &State, pids: &[i32], node: &Path) -> Result<()> {
    let proc = Path::new(PROC);
    let open = process::open_any(proc, pids)?;
    let handed = Handed::of(proc, pids)?.context("something else is open")?;
    let found = survey(&open, alone(node)?, &handed, Program::Windows)?;
    let now = shared_of(&open, &handed, &found, &Card::open(node)?)?;
    let mut now = now.context("the pictures of its window are not as they were")?;
    let place = |pid: i32, fd: i32| {
        let mut all = open.clients.values();
        all.position(|it| it.contains(&(pid, fd)))
    };
    for it in &state.files {
        let which = place(it.client.pid, it.client.fd).context("a card file is gone")?;
        ensure!(
            std::mem::take(&mut now[which]) == it.shared,
            "the pictures of its window are not as they were"
        );
    }
    Ok(())
}

/// Look at all that was built, and compare.
fn is_as_it_was(it: &CardFile, card: &Card, is_carried: bool) -> Result<()> {
    let own = it
        .client
        .buffers
        .iter()
        .chain(it.lent.iter().map(|it| &it.0));
    let wanted: BTreeMap<u32, &Buffer> = own.map(|it| (it.handle, it)).collect();
    let mut count = 0;
    for entry in card.buffers()? {
        let Some(was) = wanted.get(&entry.handle) else {
            ensure!(is_carried, "buffer {} is new", entry.handle);
            continue;
        };
        let mut now = describe(card, &entry)?;
        // The kernel sets this flag when the processor first touches a buffer.
        now.flags |= was.flags & card::CPU_ACCESS;
        ensure!(
            now == **was,
            "a buffer is not as it was (now, before): {now:#x?} {was:#x?}"
        );
        count += 1;
    }
    ensure!(count == wanted.len(), "buffers are missing");
    let rest = look_at_rest(card, is_carried)?;
    let numbers = |rest: &Rest| rest.contexts.iter().map(|it| it.0).collect::<Vec<_>>();
    ensure!(
        numbers(&rest) == numbers(&it.rest),
        "the contexts are not as they were"
    );
    ensure!(
        is_carried || rest.syncobjs == it.rest.syncobjs,
        "the syncobjs are not as they were"
    );
    Ok(())
}

/// Stop the processes `pids` and have each thread that is about to map a buffer do so: for a
/// game that this program started, and that [`close`] and [`build`] change where it is.
/// They stand still by `SIGSTOP` after it, all work of the card for them has ended.
pub fn stand_still(pids: &[i32]) -> Result<()> {
    let proc = Path::new(PROC);
    let traced = pids
        .iter()
        .map(|pid| Traced::stop(*pid))
        .collect::<Result<Vec<_>>>()?;
    let open = process::open(proc, pids)?;
    let answers = survey(
        &open,
        alone(&open.node)?,
        &Handed::default(),
        Program::Windows,
    )?
    .answers;
    traced
        .iter()
        .try_for_each(|it| it.finish_mapping(&answers).map(drop))?;
    pids.iter().for_each(|it| process::send(*it, libc::SIGSTOP));
    traced.into_iter().for_each(Traced::release);
    trace::reap();
    are_stopped(pids)
}

/// Wait until every thread of these has come to a stop.
fn are_stopped(pids: &[i32]) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(5);
    let stands = |pid: &i32| {
        let tasks = std::fs::read_dir(format!("{PROC}/{pid}/task"));
        tasks.into_iter().flatten().flatten().all(|it| {
            let stat = std::fs::read_to_string(it.path().join("stat")).unwrap_or_default();
            let state = stat.rsplit_once(") ").and_then(|it| it.1.chars().next());
            matches!(state, None | Some('T' | 't' | 'Z' | 'X'))
        })
    };
    while !pids.iter().all(stands) {
        ensure!(Instant::now() < end, "the game does not stop");
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// How many bytes [`take`] will give away, at most. The game may run.
pub fn size(pids: &[i32]) -> Result<u64> {
    let open = process::open_any(Path::new(PROC), pids)?;
    let mut size = 0;
    for holders in open.clients.values() {
        let card = Card::of(process::borrow(holders[0].0, holders[0].1)?);
        size += card.buffers()?.iter().map(|it| it.size).sum::<u64>();
    }
    Ok(size)
}

/// Let them go on.
pub fn go_on(pids: &[i32]) {
    pids.iter().for_each(|it| process::send(*it, libc::SIGCONT));
}

/// All processes that `above` has started, and what those have started.
pub fn below(above: i32) -> Vec<i32> {
    process::descendants(Path::new(PROC), above)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_memory_is_no_empty_piece() {
        let empty = |addr, size| Empty { addr, size };
        let all = [(100, 100), (300, 10)];
        assert_eq!(
            without(&all, [].into_iter()),
            [empty(100, 100), empty(300, 10)]
        );
        let maps = [(150, 10), (90, 20), (190, 200)];
        assert_eq!(
            without(&all, maps.into_iter()),
            [empty(110, 40), empty(160, 30)]
        );
        assert!(without(&all, [(0, 1000)].into_iter()).is_empty());
        let next_to = [(0, 100), (200, 100), (310, 5)];
        assert_eq!(without(&all, next_to.into_iter()).len(), 2);
    }

    #[test]
    fn what_has_no_room_on_the_card_goes_to_the_computers_memory() {
        const GB: u64 = 1 << 30;
        let missing = |needs: Needs, room: Room| match needs.fit(room) {
            Ok(()) => 0,
            Err(error) => match error.downcast_ref() {
                Some(Refused::NoRoom(bytes)) => *bytes,
                _ => panic!("{error}"),
            },
        };
        let needs = Needs {
            bytes: 15 * GB,
            on_card: 14 * GB,
            own: 0,
        };
        let room = |card, shared, memory| Room {
            card: card * GB,
            shared: shared * GB,
            memory: memory * GB,
        };
        // More than the card has: 2 GB of it go beside the 1 GB that were never there.
        assert_eq!(missing(needs, room(12, 8, 8)), 0);
        assert_eq!(missing(needs, room(16, 8, 2)), 0);
        // Too little memory, or the driver may not use enough of it.
        assert_eq!(missing(needs, room(12, 8, 3)), copy::MEMORY + SPARE);
        assert_eq!(missing(needs, room(12, 2, 8)), GB + copy::MEMORY);
        assert_eq!(
            missing(needs, room(0, 32, 10)),
            5 * GB + copy::MEMORY + SPARE
        );
        // Its programs have to come back too.
        let whole = Needs {
            own: 6 * GB,
            ..needs
        };
        assert_eq!(missing(whole, room(12, 8, 8)), GB + copy::MEMORY + SPARE);
        assert_eq!(missing(whole, room(12, 8, 10)), 0);
    }

    #[test]
    fn numbers_are_given_as_they_were_and_fillers_go() {
        let there = std::cell::RefCell::new(BTreeSet::new());
        let make = |_| {
            let mut there = there.borrow_mut();
            let next = (1..).find(|it| !there.contains(it)).unwrap();
            there.insert(next);
            Ok(next)
        };
        number(&[2, 5, 6], make, |it| _ = there.borrow_mut().remove(&it)).unwrap();
        assert_eq!(*there.borrow(), BTreeSet::from([2, 5, 6]));
    }

    #[test]
    fn a_kernel_with_another_order_is_noticed() {
        let mut gone = Vec::new();
        let error = number(&[2], |_| Ok(7), |it| gone.push(it)).unwrap_err();
        assert!(error.to_string().contains("became 7"));
        assert_eq!(gone, [7]);
    }

    #[test]
    fn a_damaged_piece_is_noticed_on_its_way() {
        let memory = InMemory::default();
        let out = Summed {
            pieces: Some(&memory),
            sums: Mutex::default(),
        };
        out.write(0, &mut [1; 100]).unwrap();
        out.write(100, &mut [2; 50]).unwrap();
        let sums = out.sums.into_inner().unwrap();
        let summed = |pieces| Summed {
            pieces,
            sums: Mutex::new(sums.clone()),
        };
        let mut content = [0; 50];
        summed(Some(&memory as &dyn Pieces))
            .read(100, &mut content)
            .unwrap();
        assert_eq!(content, [2; 50]);
        // The second look at the card.
        summed(None).write(100, &mut [2; 50]).unwrap();
        assert!(summed(None).write(100, &mut [3; 50]).is_err());
        memory.write(100, &mut [3; 50]).unwrap();
        let error = summed(Some(&memory)).read(100, &mut content).unwrap_err();
        assert!(error.to_string().contains("damaged"));
        assert!(summed(Some(&memory)).read(7, &mut content).is_err());
    }

    #[test]
    fn what_has_changed_is_named() {
        let on = |kernel: &str, card: &str| {
            On([("Linux", kernel), ("the graphics card", card)]
                .map(|(name, it)| (name.to_string(), it.to_string()))
                .into())
        };
        assert!(on("7.4", "x").changed(&on("7.4", "x")).is_empty());
        assert_eq!(on("7.4", "x").changed(&on("7.5", "x")), ["Linux"]);
        assert_eq!(on("7.4", "x").changed(&On::default()).len(), 2);
    }

    #[test]
    fn a_state_of_another_version_is_refused_by_that() {
        let error = State::read(br#"{"format": 999, "new": 1}"#).err().unwrap();
        assert!(matches!(
            error.downcast_ref::<Refused>(),
            Some(Refused::Changed(_))
        ));
        assert!(State::read(b"{}").is_err());
        assert!(State::read(br#"{"format": 2}"#).is_err());
    }

    #[test]
    fn a_place_for_buffers_can_be_made_of_several_mappings() {
        let maps = "1000-2000 ---p 0 00:00 0 \n2000-3000 ---p 0 00:00 0 \n\
                    3000-4000 rw-p 0 00:00 0 \n5000-6000 ---p 0 00:00 0 \n";
        assert_eq!(nobody_may_touch(maps), [(0x1000, 0x3000), (0x5000, 0x6000)]);
    }

    #[test]
    fn a_process_knows_its_own_number_and_clock() {
        let me = std::process::id() as i32;
        assert_eq!(process::inner(Path::new(PROC), me), Some(me));
        assert_eq!(process::clock_ahead(Path::new(PROC), me), 0);
    }
}
