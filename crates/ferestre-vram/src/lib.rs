//! Takes the memory of a game out to files, and puts it back, while the game
//! stands still: its normal memory, see [`memory`], and what it has on the graphics
//! card, for AMD cards with Linux 6.18 or newer. Either can go without the other.
//!
//! Nothing is loaded into the game, and neither Mesa nor Wine is changed. The
//! work is done from outside, on the kernel's buffers and the program's pages. A game
//! knows a buffer by number, by GPU address and by CPU address, and gets the same
//! ones back:
//!
//! - [`out`] stops the game's processes with ptrace, waits for the GPU, copies
//!   each buffer to a file with the card's copy engine, and the pages to another. It
//!   has the game give its pages back to the system, puts empty address space
//!   where the game had the buffers mapped, freezes the control group and closes
//!   the buffers.
//! - [`Held::fetch`] writes the pages back, makes the buffers again, copies the
//!   content back and maps them where they were, and [`Held::go_on`] lets the game
//!   run.
//!
//! Until the first page is given back and the first buffer is closed the game has all that it had, and any error
//! leaves it so. Before that, all of the above is done to some buffers of our own,
//! as versions of Linux differ in what they say about one. From then on it depends on the file and on this process. Should
//! that be killed, a second one ends the game, or keeps what another needs to take
//! it over where the system allows that: see [`can_adopt`].
//!
//! Being killed is another matter. The kernel takes whoever last changed the
//! game's GPU address space for its user, and shuts it for good if that one is
//! killed, on the way out and on the way back. [`Card::leave`] takes that back
//! after each change, which leaves moments in which a kill ends the game.
//!
//! Only an ancestor may trace a game (Yama's `ptrace_scope` 1), so this runs
//! inside `ferestre run`, after [`stay_above`]. That is not loosened: no other
//! program may look into the game, whether it runs or is held. Tracing is tied to a thread, so
//! each game has one here. **Do not wait for all children** (`waitpid(-1)`) in the same process:
//! that would take the news that this waits for.

#[cfg(feature = "faults")]
pub mod anew;
mod broken;
mod card;
mod copy;
pub mod faults;
mod handed;
mod keeper;
mod linux;
pub mod memory;
mod notes;
mod process;
mod report;
mod room;
mod settle;
mod store;
mod trace;
pub mod whole;

use anyhow::{anyhow, bail, ensure, Context, Result};
pub use broken::Broken;
use card::{Card, GpuMap, Metadata};
use copy::{Pace, Pieces, Way};
use handed::Handed;
use keeper::Keeper;
use memory::{Busy, Memory};
use serde::{Deserialize, Serialize};
use settle::Settling;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
pub use store::KEEP_FREE;
use store::{Secret, Store};
use trace::{Caller, Piece, Traced};

const PROC: &str = "/proc";
/// How long the GPU may take to finish what the game gave it.
const GPU_ENDS_WITHIN: Duration = Duration::from_secs(5);
/// How long the copy to the file may take. The player looks at a game that stands
/// still, and one that is as slow to come back is no use.
const COPIES_WITHIN: Duration = Duration::from_secs(20);
/// A game that fills the card gets longer, for as much as a common drive writes in a second. What
/// asks for the move, and another suspended game, wait for no more than this besides what
/// [`MEMORY_WITHIN`] allows.
const COPIES_WITHIN_AT_MOST: Duration = Duration::from_secs(35);
const A_SECOND: u64 = 400 << 20;
/// The same for the normal memory, of which there is more.
const MEMORY_WITHIN: Duration = Duration::from_secs(40);
/// How long one game may wait for another one's memory to be back.
const TURN_WITHIN: Duration = Duration::from_secs(60);
/// How long to look for a moment in which the game starts no more processes.
const CALM_WITHIN: Duration = Duration::from_secs(2);
/// How often a held game is looked after.
const TICK: Duration = Duration::from_millis(200);
/// Memory that has to be there besides what a copy takes.
const SPARE: u64 = 256 << 20;

/// What kind of program a game is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// In Wine.
    Windows,
    /// Perhaps in a sandbox: see [`linux`].
    Linux,
}

/// What came of an [`out`]. A launch answers with it, perhaps one of an older or a
/// newer Ferestre than who asks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    #[serde(flatten)]
    pub graphics: Moved,
    /// Why the graphics memory stays on the card.
    #[serde(default)]
    pub graphics_stay: Option<String>,
    #[serde(default)]
    pub memory: memory::Moved,
    /// Why the normal memory stays where it is.
    #[serde(default)]
    pub memory_stays: Option<String>,
}

/// What came of the graphics memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    /// Bytes that went to the file.
    pub bytes: u64,
    /// Bytes of those that were in the computer's memory (GTT).
    pub shared: u64,
    pub buffers: usize,
    /// Bytes that stay: mostly the window's pictures, which the desktop has too.
    pub stay: u64,
}

/// A buffer, and what it takes to make it again.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
struct Buffer {
    handle: u32,
    size: u64,
    align: u64,
    domains: u64,
    flags: u64,
    metadata: Metadata,
    maps: Vec<GpuMap>,
}

/// One open graphics device of the game.
#[derive(Serialize, Deserialize)]
struct Client {
    /// A process that has it, and its number there.
    pid: i32,
    fd: i32,
    buffers: Vec<Buffer>,
    /// Where its part of the file begins.
    file: u64,
    /// The numbers of all other buffers that it had. What there is besides, as the game stands
    /// still, is ours. `None` in what an older Ferestre has written.
    #[serde(default)]
    stay: Option<Vec<u32>>,
}

/// A piece of a buffer that a process has mapped for itself.
#[derive(Serialize, Deserialize)]
struct CpuMap {
    pid: i32,
    /// The number of the device in that process.
    fd: i32,
    client: usize,
    buffer: usize,
    addr: u64,
    size: u64,
    /// Within the buffer.
    offset: u64,
    access: i32,
}

/// What it takes to bring a game back.
#[derive(Serialize, Deserialize)]
struct Record {
    cgroup: PathBuf,
    /// The processes that are held, and when they started.
    processes: Vec<(i32, u64)>,
    clients: Vec<Client>,
    cpu_maps: Vec<CpuMap>,
    secret: Secret,
    /// Only for whoever takes the game over.
    #[serde(default)]
    memory: Option<memory::Record>,
    outcome: Outcome,
}

/// Stay above every process of the games that this one starts from now on, also
/// of those that leave the one that started them, as Wine's do. Nobody else may
/// trace them. Such a process that ends stays in the list of processes until
/// this one ends, or waits for it by its number.
pub fn stay_above() -> Result<()> {
    // Safety: a plain call.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) } != 0 {
        return Err(std::io::Error::last_os_error()).context("cannot stay above the game");
    }
    Ok(())
}

fn is_memory(entry: &card::Entry) -> bool {
    entry.domains != 0 && entry.domains & !(card::VRAM | card::GTT) == 0
}

/// What it takes to make the buffer `entry` of `card` again.
fn describe(card: &Card, entry: &card::Entry) -> Result<Buffer> {
    Ok(Buffer {
        handle: entry.handle,
        size: entry.size,
        align: card.align(entry.handle)?,
        domains: entry.domains,
        flags: entry.flags_of_buffer,
        metadata: card.metadata(entry.handle)?,
        maps: card.gpu_maps(entry.handle)?,
    })
}

/// Do on a device of our own all that is done to a game, the way back too: once a
/// game's first buffer is closed, it is lost if this kernel or card differs from
/// what we expect. Returns the device, and how many hold a buffer that is not shared.
fn try_card(node: &Path, store: &dyn Pieces) -> Result<(Card, u64)> {
    let card = Card::open(node)?;
    let small = || card.create(card::PAGE, card::PAGE, card::GTT, 0);
    let alone = card.holders(small()?)?.count;

    // As in a game, there is a free number between them, and each is mapped in
    // pieces: where Mesa has most, in the upper half of the addresses, and below.
    let half = 128 << 10;
    let above = card.upper_half()?.map(|from| from + (1 << 32));
    let mut asked = Vec::new();
    for (number, domains) in (0..).zip([card::VRAM, card::GTT]) {
        let (size, align) = (2 * half, 64 << 10);
        let handle = card.create(size, align, domains, 0)?;
        let gap = small()?;
        let map = |(offset, from)| GpuMap {
            addr: from + number * size,
            size: half,
            offset,
            flags: (card::READ | card::WRITE).into(),
        };
        let maps: Vec<_> = [(half, Some(1 << 32)), (0, above)]
            .into_iter()
            .filter_map(|(offset, from)| Some(map((offset, from?))))
            .collect();
        maps.iter().try_for_each(|map| card.map(handle, *map))?;
        let metadata = Metadata {
            flags: 1,
            tiling: 1,
            data: vec![1, 2, 3],
        };
        card.set_metadata(handle, &metadata)?;
        card.close(gap);
        asked.push(Buffer {
            handle,
            size,
            align,
            metadata,
            maps,
            ..Buffer::default()
        });
    }
    let look = || -> Result<Vec<Buffer>> {
        let all = card.buffers()?;
        ensure!(all.len() == 3, "this kernel lists buffers wrongly");
        let of = |it: &Buffer| {
            let entry = all.iter().find(|entry| entry.handle == it.handle);
            let entry = entry.context("this kernel lists buffers wrongly")?;
            let buffer = describe(&card, entry)?;
            let (domains, flags) = (buffer.domains, buffer.flags);
            let as_asked = Buffer {
                domains,
                flags,
                ..it.clone()
            };
            ensure!(
                buffer == as_asked,
                "this kernel tells something else about a buffer than it was told"
            );
            Ok(buffer)
        };
        asked.iter().map(of).collect()
    };
    let is_asked = |it: &card::Entry| asked.iter().any(|asked| asked.handle == it.handle);
    let mut others = card.buffers()?;
    others.retain(|it| !is_asked(it));
    let others = others.iter().map(|it| it.handle).collect();
    let ours = Client {
        pid: 0,
        fd: 0,
        buffers: look()?,
        file: 0,
        stay: Some(others),
    };
    copy::try_out(&card, &ours.buffers, store, || restore(&ours, &card, store))
        .and_then(|()| look())
        .context("this kernel does not let us bring graphics memory back")?;
    ours.buffers.iter().for_each(|it| card.close(it.handle));
    Ok((card, alone))
}

/// Make a small buffer of each kind that a game has on `card`, a device of our own,
/// and map it where and how the game has the first of them.
fn try_kinds(card: &Card, clients: &[Client]) -> Result<()> {
    let (mut kinds, mut accesses) = (BTreeSet::new(), BTreeSet::new());
    for buffer in clients.iter().flat_map(|it| &it.buffers) {
        let maps: Vec<_> = (buffer.maps.iter())
            .filter(|map| accesses.insert(map.flags))
            .collect();
        let metadata = &buffer.metadata;
        let kind = (
            (buffer.align, buffer.domains, buffer.flags),
            (metadata.flags, metadata.tiling),
        );
        if !kinds.insert(kind) && maps.is_empty() {
            continue;
        }
        let handle = card.create(card::PAGE, buffer.align, buffer.domains, buffer.flags)?;
        let small = |map: &GpuMap| GpuMap {
            size: card::PAGE,
            offset: 0,
            ..*map
        };
        let tried = card
            .set_metadata(handle, metadata)
            .and_then(|()| (maps.into_iter()).try_for_each(|map| card.map(handle, small(map))));
        card.close(handle);
        tried?;
    }
    Ok(())
}

enum Ask {
    Fetch(Duration),
    GoOn,
}

/// A game whose memory is in files. When this is dropped, the game is ended, or
/// where [`can_adopt`] says so stays frozen, for [`adopt`].
pub struct Held {
    outcome: Outcome,
    ask: Sender<Ask>,
    answer: Receiver<Result<()>>,
    thread: JoinHandle<()>,
}

/// Neither the graphics memory nor the normal memory can be moved, and why.
#[derive(Debug)]
struct Stays {
    graphics: String,
    memory: String,
}

impl std::fmt::Display for Stays {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "{}; {}", self.graphics, self.memory)
    }
}

impl std::error::Error for Stays {}

/// Take the memory of the game in `cgroup` out to files in `dir`, and freeze the
/// game. `stands` is called as soon as it stands still, before anything is copied.
/// Without a [`Held`] the game has all that it had. It runs then if `stands` was not
/// called, and else it is frozen.
pub fn out(
    cgroup: &Path,
    dir: &Path,
    program: Program,
    stands: impl FnOnce() + Send + 'static,
) -> (Option<Held>, Outcome) {
    let stands = Arc::new(Mutex::new(Some(stands)));
    let still_runs = || stands.lock().is_ok_and(|it| it.is_some());
    let attempt = |memory| {
        let (cgroup, dir) = (cgroup.to_path_buf(), dir.to_path_buf());
        let stands = stands.clone();
        let stands = move || {
            if let Some(stands) = stands.lock().ok().and_then(|mut it| it.take()) {
                stands();
            }
        };
        Held::hold(move || Game::out(&cgroup, &dir, program, memory, stands))
    };
    let done = match memory::candidates(&process::game(cgroup), program) {
        Err(why) => attempt(Err(why)),
        // It takes a hold of more than the graphics memory needs, which is not to
        // keep that from being moved.
        Ok(pids) => attempt(Ok(pids)).or_else(|why| match still_runs() {
            true => attempt(Err(why)),
            false => Err(why),
        }),
    };
    match done {
        Ok(held) => {
            let outcome = held.outcome.clone();
            (Some(held), outcome)
        }
        Err(error) => {
            let (graphics, memory) = match error.downcast::<Stays>() {
                Ok(it) => (it.graphics, it.memory),
                Err(error) => (format!("{error:#}"), format!("{error:#}")),
            };
            let outcome = Outcome {
                graphics_stay: Some(graphics),
                memory_stays: Some(memory),
                ..Outcome::default()
            };
            (None, outcome)
        }
    }
}

/// What there is of a game whose holder has died.
pub enum Found {
    Nothing,
    /// The holder was killed as it changed the game's GPU address space, and that
    /// is shut. The game can never go on.
    Shut,
    Held(Held),
}

/// Whether another process than the game's ancestor could bring its memory back:
/// only where any program may trace any other of the same person (`ptrace_scope`
/// 0, or no Yama).
pub fn can_adopt() -> bool {
    faults::may_all_trace() || trace_scope() == 0
}

/// What becomes of the normal memory of a game whose holder has died, where nobody
/// can take it over and no graphics memory had gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    /// It is on its way back, or waits for room.
    Soon,
    Done,
    /// Nobody brings it back.
    Never,
}

pub fn returns(cgroup: &Path) -> Returns {
    if keeper::is_returning(cgroup) {
        return Returns::Soon;
    }
    // The one who brought it back has let them go.
    match process::game(cgroup).into_iter().any(process::is_stopped) {
        true => Returns::Never,
        false => Returns::Done,
    }
}

/// Whom this system lets trace a program: 0 any other of the same person, 1 only
/// its ancestors, 2 only the administrator, 3 nobody.
pub fn trace_scope() -> u32 {
    let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope");
    scope.map_or(0, |scope| scope.trim().parse().unwrap_or(3))
}

/// Take over the game in `cgroup` from a process that has died while it held the
/// memory. Without [`can_adopt`] there is nothing to take over.
pub fn adopt(cgroup: &Path) -> Result<Found> {
    for (keeper, record) in Keeper::all() {
        let Ok(record) = serde_json::from_slice::<Record>(&record) else {
            continue;
        };
        if record.cgroup != cgroup || !record.is_sound() {
            continue;
        }
        if !record.is_alive() {
            keeper.end();
            continue;
        }
        if !record.is_all_in(&process::members(cgroup)) {
            continue;
        }
        for client in record.clients.iter().filter(|it| record.lives(it.pid)) {
            let card = Card::of(process::borrow(client.pid, client.fd)?);
            if copy::is_shut(&card, client)? {
                keeper.end();
                return Ok(Found::Shut);
            }
        }
        return Held::hold(move || Game::adopt(record, keeper)).map(Found::Held);
    }
    Ok(Found::Nothing)
}

impl Held {
    /// Run `begin` in a thread of its own, which then looks after the game.
    fn hold(begin: impl FnOnce() -> Result<Game> + Send + 'static) -> Result<Held> {
        let (ask, asked) = channel();
        let (tell, answer) = channel();
        let (begun, first) = channel();
        let thread = std::thread::Builder::new()
            .name("graphics-memory".into())
            .spawn(move || {
                let game = match begin() {
                    Ok(game) => game,
                    Err(error) => return drop(begun.send(Err(error))),
                };
                let _ = begun.send(Ok(game.record.outcome.clone()));
                game.look_after(&asked, &tell);
            })?;
        let begun = first.recv().context("moving the memory failed");
        let outcome = match begun.and_then(|it| it) {
            Ok(outcome) => outcome,
            Err(error) => {
                // It has the game's threads until it is over.
                let _ = thread.join();
                return Err(error);
            }
        };
        Ok(Held {
            outcome,
            ask,
            answer,
            thread,
        })
    }

    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }

    /// Put the memory back, for a game that still stands still. Where there is too
    /// little memory now, it is tried again for `patience`. After an error the
    /// memory is in the file as before, and this can be called again, unless
    /// [`Held::is_over`]. With a [`Broken`] in the error that is of no use.
    pub fn fetch(&self, patience: Duration) -> Result<()> {
        self.ask(Ask::Fetch(patience))
    }

    /// Let the game run with the memory that was fetched, which takes a moment.
    /// After an error it still stands still, and this can be called again.
    ///
    /// Keep this one after that, until [`Held::leave`]: if the card was full,
    /// it has more of the game's memory moved there once there is room.
    pub fn go_on(&self) -> Result<()> {
        self.ask(Ask::GoOn)
    }

    fn ask(&self, what: Ask) -> Result<()> {
        let over = "the game has ended or is back";
        self.ask.send(what).ok().context(over)?;
        self.answer.recv().context(over)?
    }

    /// Whether there is nothing to do any more: the game has ended, or is back and
    /// has its place on the card.
    pub fn is_over(&self) -> bool {
        self.thread.is_finished()
    }

    /// Have nothing more to do with a game that is back.
    pub fn leave(self) {
        drop(self.ask);
        let _ = self.thread.join();
    }
}

impl Record {
    /// Whether it can be one of ours: any program can say that it keeps one.
    fn is_sound(&self) -> bool {
        let is_whole = |size: u64| size > 0 && size.is_multiple_of(card::PAGE);
        let are_buffers = self.clients.iter().flat_map(|it| &it.buffers).all(|it| {
            is_whole(it.size) && it.size <= 1 << 40 && it.metadata.data.len() <= card::WORDS
        });
        let mut pids = (self.clients.iter().map(|it| it.pid))
            .chain(self.cpu_maps.iter().map(|it| it.pid))
            .chain(self.memory.iter().flat_map(memory::Record::pids));
        let are_known = pids.all(|pid| self.processes.iter().any(|(it, _)| *it == pid));
        are_buffers
            && are_known
            && self.memory.as_ref().is_none_or(memory::Record::is_sound)
            && self.cpu_maps.iter().all(|map| {
                let client = self.clients.get(map.client);
                let buffer = client.and_then(|it| it.buffers.get(map.buffer));
                let end = map.offset.checked_add(map.size);
                buffer.is_some_and(|it| end.is_some_and(|end| end <= it.size))
            })
    }

    /// Whether all of its processes that still live are among `members`: what it says
    /// of any other program is not true, and we would write into that one.
    fn is_all_in(&self, members: &[i32]) -> bool {
        let mut living = self.processes.iter().filter(|(pid, _)| self.lives(*pid));
        living.all(|(pid, _)| members.contains(pid))
    }

    fn is_alive(&self) -> bool {
        self.processes
            .iter()
            .any(|(pid, started)| process::started(Path::new(PROC), *pid) == Some(*started))
    }

    fn lives(&self, pid: i32) -> bool {
        self.processes.iter().any(|(it, started)| {
            *it == pid && process::started(Path::new(PROC), pid) == Some(*started)
        })
    }
}

/// What a game has on the card, as it is now.
struct Survey {
    clients: Vec<Client>,
    cards: Vec<Card>,
    cpu_maps: Vec<CpuMap>,
    /// Where buffers can be mapped: the driver's answers to whoever asks. Also of those
    /// that are mapped, as a program can map one twice, or two threads the same at once.
    answers: HashSet<u64>,
    /// Those that the program has as other files too, by client: the number of the buffer, and
    /// of that file.
    pictures: Vec<Vec<(u32, u64)>>,
    /// Ordinary buffers that somebody else has too.
    elsewhere: usize,
    moved: Moved,
    /// What stays of each client, and why.
    stays: Vec<BTreeMap<&'static str, report::Sum>>,
    /// Why none of it can be moved.
    refusals: BTreeSet<&'static str>,
}

/// What a game has on the card. An error if none of it can be moved.
fn survey(open: &process::Open, alone: u64, handed: &Handed, program: Program) -> Result<Survey> {
    let found = look_over(open, alone, handed, program)?;
    match found.refusals.first() {
        Some(why) => bail!(*why),
        None => Ok(found),
    }
}

/// The same, and in [`Survey::refusals`] all that speaks against moving it.
/// `alone` is how many hold a buffer that is not shared. One that only the program's own
/// descriptors in `handed` have besides is not shared either.
fn look_over(
    open: &process::Open,
    alone: u64,
    handed: &Handed,
    program: Program,
) -> Result<Survey> {
    let mut found = Survey {
        clients: Vec::new(),
        cards: Vec::new(),
        cpu_maps: Vec::new(),
        answers: HashSet::new(),
        pictures: Vec::new(),
        elsewhere: 0,
        moved: Moved::default(),
        stays: Vec::new(),
        refusals: BTreeSet::new(),
    };
    // By where it can be mapped: which buffer, and how long it is.
    let mut places = BTreeMap::new();
    for holders in open.clients.values() {
        let (pid, fd) = holders[0];
        let card = Card::of(process::borrow(pid, fd)?);
        let mut client = Client {
            pid,
            fd,
            buffers: Vec::new(),
            file: found.moved.bytes,
            stay: None,
        };
        let mut pictures = Vec::new();
        let (mut stay, mut stays) = (Vec::new(), BTreeMap::<_, report::Sum>::new());
        let all = card.buffers();
        let all = match linux::may_have_none(program, &all) {
            true => Vec::new(),
            false => all?,
        };
        for entry in all {
            if entry.domains & card::DOORBELL != 0 {
                (found.refusals).insert("it gives the card work without the kernel (user queues)");
            }
            let offset = card.mmap_offset(entry.handle);
            // What stays: special areas, encrypted buffers, memory of the game's
            // own that it lent to the GPU, which is swapped with the rest, and
            // what another program has too. Buffers of one device's address
            // space cannot be shared.
            let lent = offset.is_err() && entry.flags_of_buffer & card::NO_CPU_ACCESS == 0;
            let mut why = if !is_memory(&entry) {
                Some("no memory")
            } else if entry.flags_of_buffer & card::ENCRYPTED != 0 {
                Some("encrypted")
            } else if entry.is_import() {
                Some("of another program")
            } else if lent {
                Some("its own memory")
            } else {
                None
            };
            if why.is_none() && entry.flags_of_buffer & card::ALWAYS_VALID == 0 {
                let holders = card.holders(entry.handle)?;
                let own = handed.own(pid, holders.number);
                if holders.count != alone + own {
                    found.elsewhere += 1;
                    why = Some("shared");
                } else if own > 0 {
                    pictures.push((entry.handle, holders.number));
                }
            }
            if let Some(why) = why {
                found.moved.stay += entry.size;
                stay.push(entry.handle);
                stays.entry(why).or_default().add(entry.size);
                continue;
            }
            let buffer = describe(&card, &entry)?;
            if let Ok(offset) = offset {
                let place = (found.clients.len(), client.buffers.len(), entry.size);
                places.insert(offset, place);
                found.answers.insert(offset);
            }
            found.moved.bytes += entry.size;
            if entry.domains & card::VRAM == 0 {
                found.moved.shared += entry.size;
            }
            found.moved.buffers += 1;
            client.buffers.push(buffer);
        }
        client.stay = Some(stay);
        found.clients.push(client);
        found.pictures.push(pictures);
        found.cards.push(card);
        found.stays.push(stays);
    }

    for &pid in &open.pids {
        for map in process::cpu_maps(Path::new(PROC), pid)? {
            let below = places.range(..=map.offset).next_back();
            let Some((&start, &(client, buffer, size))) = below else {
                continue;
            };
            if map.offset >= start + size {
                continue;
            }
            // It is mapped again through the process's own descriptor.
            let holders = open.clients.values().nth(client);
            let holder = holders.and_then(|all| all.iter().find(|(it, _)| *it == pid));
            let Some(&(_, fd)) = holder else {
                (found.refusals).insert("a process has graphics memory of another one");
                continue;
            };
            if map.offset + map.size > start + size {
                (found.refusals).insert("it has mapped more than a buffer in one piece");
                continue;
            }
            found.cpu_maps.push(CpuMap {
                pid,
                fd,
                client,
                buffer,
                addr: map.addr,
                size: map.size,
                offset: map.offset - start,
                access: map.access,
            });
        }
    }
    Ok(found)
}

/// Graphics memory of a held game that is in a file, and what the game had it for.
struct Graphics {
    clients: Vec<Client>,
    cards: Vec<Card>,
    cpu_maps: Vec<CpuMap>,
    moved: Moved,
    store: Store,
}

/// Both of them, or an error if neither can go.
fn both<G, M>(graphics: Result<G>, memory: Result<M>) -> Result<(Result<G>, Result<M>)> {
    match (graphics, memory) {
        (Err(graphics), Err(memory)) => Err(Stays {
            graphics: format!("{graphics:#}"),
            memory: format!("{memory:#}"),
        }
        .into()),
        both => Ok(both),
    }
}

impl Graphics {
    /// Copy what the held processes `traced` have on the card, and wait for the card
    /// before. `ours` is what [`try_card`] gave.
    fn copy(
        cgroup: &Path,
        dir: &Path,
        (ours, alone): (Card, u64),
        traced: &[Traced],
        program: Program,
    ) -> Result<Graphics> {
        let look = || process::open(Path::new(PROC), &process::game(cgroup));
        let is_held = |open: &process::Open| {
            let mut pids = open.pids.iter();
            pids.all(|pid| traced.iter().any(|it| it.pid == *pid))
        };
        let mut open = look()?;
        ensure!(is_held(&open), "a program that has to go on has some of it");
        // What a window has shows on: that stays as it is.
        let nothing = Handed::default();
        let mut found = look_over(&open, alone, &nothing, program)?;
        let mut has_run = false;
        for process in traced {
            has_run |= process.finish_mapping(&found.answers)?;
        }
        if has_run {
            open = look()?;
            ensure!(is_held(&open) && are_whole(traced), STARTS);
            found = look_over(&open, alone, &nothing, program)?;
        }
        let refusals = refusals(&ours, traced, &open, &found, program);
        drop(ours);
        if let Some(first) = refusals.first() {
            report::after(&found, &refusals);
            bail!("{first}");
        }
        let store = copy_out(dir, &found)
            .inspect_err(|why| report::after(&found, &[format!("{why:#}")]))?;
        Ok(Graphics {
            clients: found.clients,
            cards: found.cards,
            cpu_maps: found.cpu_maps,
            moved: found.moved,
            store,
        })
    }
}

/// All that speaks against moving what was found: not just the first, so that one try tells
/// everything. Nothing of the game's is changed.
fn refusals(
    ours: &Card,
    traced: &[Traced],
    open: &process::Open,
    found: &Survey,
    program: Program,
) -> Vec<String> {
    let mut all: Vec<String> = found.refusals.iter().map(|it| it.to_string()).collect();
    let mut check = |done: Result<()>| {
        let why = done.err().map(|why| format!("{why:#}"));
        why.map(|why| all.push(why)).is_none()
    };
    let mut may_ask = true;
    if program == Program::Linux {
        for process in traced.iter().filter(|it| open.pids.contains(&it.pid)) {
            may_ask &= check(linux::is_quiet(process));
            may_ask &= check(linux::maps_are_plain(process.pid));
        }
    }
    check(
        try_kinds(ours, &found.clients)
            .context("this kernel would not make the game's buffers again"),
    );
    // The game itself makes these calls, which one of the above could make end badly.
    if may_ask {
        check(
            try_pieces(traced, found)
                .context("this system would not map the game's graphics memory again"),
        );
    }
    let mut idle = found.clients.iter().zip(&found.cards);
    check(idle.try_for_each(|(client, card)| {
        let mut buffers = client.buffers.iter();
        buffers.try_for_each(|it| card.wait_idle(it.handle, GPU_ENDS_WITHIN))
    }));
    all
}

/// How long `bytes` of graphics memory may take to the file.
fn copies_within(bytes: u64) -> Duration {
    Duration::from_secs(bytes / A_SECOND).clamp(COPIES_WITHIN, COPIES_WITHIN_AT_MOST)
}

/// A file with all that was found on the card, which is on the disk then.
fn copy_out(dir: &Path, found: &Survey) -> Result<Store> {
    let bytes = found.moved.bytes;
    let store = Store::new(dir, bytes)?;
    let pace = Pace::new(bytes, copies_within(bytes));
    for (client, card) in found.clients.iter().zip(&found.cards) {
        let (buffers, file) = (&client.buffers, client.file);
        copy::all(card, buffers, file, &store, Way::Out, Some(&pace))?;
    }
    // Within the same time: a disk can take what it is given at once, and be busy with it for long.
    let finish = move || store.finish(bytes).map(|()| store);
    memory::unless_late(finish, || pace.is_too_slow())
}

fn handle_in(clients: &[Client]) -> impl Fn(&CpuMap) -> u32 + '_ {
    |map| clients[map.client].buffers[map.buffer].handle
}

/// Where on their devices the buffers of these pieces are now, and the pieces there. `handle`
/// says which buffer a piece is of.
fn pieces<'a>(
    maps: impl Iterator<Item = &'a CpuMap>,
    handle: impl Fn(&CpuMap) -> u32,
    cards: &[Card],
) -> Result<Vec<Piece>> {
    // Many can be of the same one.
    let mut found = BTreeMap::new();
    let piece = |map: &CpuMap| {
        let which = (map.client, map.buffer);
        let buffer = match found.get(&which) {
            Some(buffer) => *buffer,
            None => {
                let buffer = cards[map.client].mmap_offset(handle(map))?;
                found.insert(which, buffer);
                buffer
            }
        };
        Ok(Piece {
            at: map.addr,
            size: map.size,
            access: map.access,
            fd: map.fd,
            buffer,
            offset: map.offset,
        })
    };
    maps.map(piece).collect()
}

/// Have the held processes map some of the pieces that they have once more, elsewhere, in the
/// way in which they will have to once those are gone. The kernel can refuse one that it once
/// allowed, or a process can be at a limit: of mappings, or of address space.
fn try_pieces(traced: &[Traced], found: &Survey) -> Result<()> {
    for process in traced {
        // Of each kind the one that needs the most room.
        let mut kinds = BTreeMap::new();
        for map in found.cpu_maps.iter().filter(|it| it.pid == process.pid) {
            let of_kind = kinds.entry((map.fd, map.access, map.offset > 0));
            let most = of_kind.or_insert(map);
            if map.offset + map.size > most.offset + most.size {
                *most = map;
            }
        }
        if kinds.is_empty() {
            continue;
        }
        let some = pieces(kinds.into_values(), handle_in(&found.clients), &found.cards)?;
        let own = found.cpu_maps.iter().filter(|it| it.pid == process.pid);
        let count = own.count();
        let look = |some: &[Piece]| {
            let maps = process::cpu_maps(Path::new(PROC), process.pid)?;
            let is_there = |it: &Piece| {
                maps.contains(&process::CpuMap {
                    addr: it.at,
                    size: it.size,
                    offset: it.buffer + it.offset,
                    access: it.access,
                })
            };
            ensure!(some.iter().all(is_there), "it came out differently");
            Ok(())
        };
        process.borrow(|thread| thread.try_pieces(some, count, look))?;
    }
    Ok(())
}

const STARTS: &str = "it is starting programs";

/// Whether no thread of the held processes goes on: one that we have let go on for a moment
/// can have started another, which would find memory gone.
fn are_whole(traced: &[Traced]) -> bool {
    traced.iter().all(Traced::is_whole)
}

/// Have each process make as many calls as it will have to, once it depends on them.
fn try_all_calls(
    traced: &[Traced],
    graphics: Option<&Graphics>,
    memory: Option<&Memory>,
) -> Result<()> {
    for process in traced {
        let maps = graphics.map_or(0, |it| {
            let own = it.cpu_maps.iter().filter(|it| it.pid == process.pid);
            own.count() * trace::CALLS
        });
        let gives = memory.and_then(|it| it.gives.iter().find(|it| it.0 == process.pid));
        let count = maps.max(gives.map_or(0, |it| it.1.len()));
        if count > 0 {
            process.try_calls(count)?;
        }
    }
    Ok(())
}

/// A game that is held, in the thread that holds it.
struct Game {
    record: Record,
    cards: Vec<Card>,
    traced: Vec<Traced>,
    /// Of the graphics memory, if that was moved.
    store: Option<Store>,
    memory: Option<Memory>,
    keeper: Keeper,
    /// The normal memory is where it was again.
    has_memory: bool,
    /// All of it is.
    is_fetched: bool,
    is_back: bool,
}

impl Game {
    /// `memory` are the processes whose normal memory is to go, or why it cannot.
    /// Any error in here ends the thread, and with it the hold on the game.
    fn out(
        cgroup: &Path,
        dir: &Path,
        program: Program,
        memory: Result<Vec<i32>>,
        stands: impl FnOnce(),
    ) -> Result<Game> {
        let look = || process::open(Path::new(PROC), &process::game(cgroup));
        let graphics = (|| {
            let open = look()?;
            if process::is_open_elsewhere(Path::new(PROC), &process::game(cgroup), &open) {
                bail!("another program uses the game's graphics");
            }
            if process::available() < copy::MEMORY + SPARE {
                bail!("too little memory is free");
            }
            let room = Store::new(dir, 1 << 20)?;
            if program == Program::Windows {
                return try_card(&open.node, &room);
            }
            linux::graphics_stay(&open)?;
            try_card(&linux::render_node(&open.node), &room)
        })()
        .inspect_err(|why| report::before(cgroup, program, why));
        let (graphics, memory) = both(graphics, memory)?;

        // Normal memory may be another process's business too, as with Wine's server.
        let moves_memory = memory.is_ok();
        let to_hold = || -> Result<Vec<i32>> {
            if moves_memory {
                let all = process::game(cgroup);
                return Ok(process::without_file_servers(Path::new(PROC), all));
            }
            Ok(look()?.pids.into_iter().collect())
        };
        let mut pids = to_hold()?;
        let end = Instant::now() + CALM_WITHIN;
        let traced = loop {
            let stop = |pid: &i32| Traced::stop(*pid);
            let traced = pids.iter().map(stop).collect::<Result<Vec<_>>>()?;
            pids = to_hold()?;
            // Without those that have ended meanwhile.
            let (stay, gone): (Vec<_>, Vec<_>) =
                (traced.into_iter()).partition(|it| pids.contains(&it.pid));
            gone.into_iter().for_each(Traced::release);
            if stay.len() == pids.len() {
                break stay;
            }
            ensure!(Instant::now() < end, STARTS);
            stay.into_iter().for_each(Traced::release);
            std::thread::sleep(Duration::from_millis(5));
        };
        stands();
        let graphics =
            graphics.and_then(|ours| Graphics::copy(cgroup, dir, ours, &traced, program));
        // After that: it may have let a thread go on for a moment.
        let memory = memory.and_then(|mut pids| {
            let is_held = |pid: &i32| traced.iter().any(|it| it.pid == *pid);
            ensure!(are_whole(&traced) && to_hold()?.iter().all(is_held), STARTS);
            pids.retain(|pid| traced.iter().any(|it| it.pid == *pid));
            if program == Program::Linux {
                let is_quiet = |pid| traced.iter().find(|it| it.pid == pid).map(linux::is_quiet);
                for pid in &pids {
                    is_quiet(*pid).unwrap_or(Ok(()))?;
                }
            }
            let limit = MEMORY_WITHIN * if faults::is_patient() { 100 } else { 1 };
            let pace = |size| Pace::new(size, limit);
            Memory::copy(&pids, program, dir, pace, |pid| {
                let held = traced.iter().find(|it| it.pid == pid);
                held.map_or(Ok(Vec::new()), Traced::written_by_the_kernel)
            })
        });
        both(graphics, memory)
            .and_then(|(graphics, memory)| {
                if program == Program::Linux {
                    try_all_calls(&traced, graphics.as_ref().ok(), memory.as_ref().ok())?;
                }
                Game::empty(cgroup, traced, graphics, memory)
            })
            .inspect_err(|_| {
                // Its window may be away by now, which it must not see.
                let _ = process::freeze(cgroup, true);
            })
    }

    /// Have a game that stands still let go of the memory that has been copied.
    fn empty(
        cgroup: &Path,
        traced: Vec<Traced>,
        graphics: Result<Graphics>,
        memory: Result<Memory>,
    ) -> Result<Game> {
        let mut processes = Vec::new();
        for it in &traced {
            let started = process::started(Path::new(PROC), it.pid);
            processes.push((it.pid, started.context("the game has ended")?));
        }
        // The game itself first: a keeper stays for as long as that one.
        let game = memory.as_ref().ok().and_then(|it| it.gives.first());
        processes.sort_by_key(|(pid, _)| game.is_some_and(|(game, _)| game != pid));
        let mut outcome = Outcome {
            graphics_stay: graphics.as_ref().err().map(|why| format!("{why:#}")),
            memory_stays: memory.as_ref().err().map(|why| format!("{why:#}")),
            ..Outcome::default()
        };
        if let Ok(it) = &memory {
            outcome.memory = it.record.moved;
        }
        let mut record = Record {
            cgroup: cgroup.to_path_buf(),
            processes,
            clients: Vec::new(),
            cpu_maps: Vec::new(),
            secret: Secret::default(),
            memory: None,
            outcome,
        };
        let (mut cards, mut store) = (Vec::new(), None);
        if let Ok(it) = graphics {
            record.outcome.graphics = it.moved;
            record.secret = it.store.secret();
            (record.clients, record.cpu_maps) = (it.clients, it.cpu_maps);
            (cards, store) = (it.cards, Some(it.store));
        }
        let memory = memory.ok();
        let keeper = if can_adopt() {
            record.memory = memory.as_ref().map(|it| it.record.clone());
            let text = serde_json::to_vec(&record)?;
            record.memory = None;
            // One of them for the other where there is only one.
            let own = memory.as_ref().map(|it| &it.store.file);
            let graphics = store.as_ref().map(|it| &it.file);
            let file = |it: Option<_>| it.or(own).or(graphics).context("nothing to keep");
            let files = [file(graphics)?, file(own)?];
            keeper::keep(&text, files, record.processes[0].0)?
        } else if let (None, Some(memory)) = (&store, &memory) {
            keeper::return_after_us(cgroup, memory, &record.processes)?
        } else {
            keeper::end_after_us(cgroup)?
        };
        let mut game = Game {
            record,
            cards,
            traced,
            store,
            memory,
            keeper,
            has_memory: false,
            is_fetched: false,
            is_back: false,
        };
        // An error here is one after which it must not run: then it ends with us.
        if game.let_go().context("the game cannot go on")? {
            return Ok(game);
        }
        game.keeper.end();
        let _ = process::freeze(cgroup, true);
        game.traced.into_iter().for_each(Traced::release);
        let Outcome {
            graphics_stay,
            memory_stays,
            ..
        } = game.record.outcome;
        Err(Stays {
            graphics: graphics_stay.unwrap_or_default(),
            memory: memory_stays.unwrap_or_default(),
        }
        .into())
    }

    fn adopt(mut record: Record, keeper: Keeper) -> Result<Game> {
        let store = match record.clients.is_empty() {
            true => None,
            false => Some(Store::open(keeper.data(0)?, record.secret.clone())?),
        };
        let memory = match record.memory.take() {
            Some(it) => Some(Memory::kept(it, keeper.data(1)?)?),
            None => None,
        };
        let mut traced = Vec::new();
        for (pid, _) in &record.processes {
            if record.lives(*pid) {
                traced.push(Traced::stop(*pid)?);
            }
        }
        let borrow = |client: &Client| Ok(Card::of(process::borrow(client.pid, client.fd)?));
        let cards = record.clients.iter().map(borrow).collect::<Result<_>>()?;
        Ok(Game {
            record,
            cards,
            traced,
            store,
            memory,
            keeper,
            has_memory: false,
            is_fetched: false,
            is_back: false,
        })
    }

    /// Do what is asked until the game is back or has ended, or nobody is there
    /// to ask any more.
    fn look_after(mut self, asked: &Receiver<Ask>, tell: &Sender<Result<()>>) {
        while !self.is_back {
            match asked.recv_timeout(TICK) {
                Ok(Ask::Fetch(patience)) => {
                    let _ = tell.send(self.fetch(patience));
                }
                Ok(Ask::GoOn) => {
                    let _ = tell.send(self.go_on());
                }
                Err(RecvTimeoutError::Timeout) => {
                    trace::reap();
                    if !self.record.is_alive() {
                        return self.keeper.end();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        let cgroup = self.record.cgroup.clone();
        let mut settling = self.into_settling();
        let mut wait = settle::LOOKS;
        while !settling.is_empty() {
            let waited = asked.recv_timeout(wait);
            if !matches!(waited, Err(RecvTimeoutError::Timeout)) {
                settling.iter_mut().for_each(|it| drop(it.stop()));
                return;
            }
            // Ours is of no use without the game's, and keeps its memory.
            settling.retain_mut(|it| it.is_open_in(&cgroup));
            wait = settle::LOOKS;
            settling.retain_mut(|it| {
                // What fails now may do later: the game is changing things too.
                let next = it.step().unwrap_or(Some(settle::LOOKS));
                next.inspect(|next| wait = wait.min(*next)).is_some()
            });
        }
    }

    /// Nothing but the devices of a game that is back. The file, which can have
    /// gigabytes, and its key are of no use any more.
    fn into_settling(mut self) -> Vec<Settling> {
        let clients = self.record.clients.iter().map(|it| (it.pid, it.fd));
        let settling = self.cards.drain(..).zip(clients);
        settling
            .filter_map(|(card, game)| Settling::new(card, game).ok())
            .collect()
    }

    fn send_all(&self, signal: i32) {
        let living = self.traced.iter().filter(|it| self.record.lives(it.pid));
        living.for_each(|it| process::send(it.pid, signal));
    }

    fn end_with_us(&self, on: bool) -> Result<()> {
        self.traced.iter().try_for_each(|it| it.end_with_us(on))
    }

    /// Give the memory back to the system, now that all of it is in the files.
    /// Whether any is out: else the game has all that it had.
    fn let_go(&mut self) -> Result<bool> {
        if let Err(error) = self.end_with_us(true) {
            self.memory_stays(&error);
            self.graphics_stay(&error);
            return Ok(false);
        }
        // Only a thread of the game can do this, so before it is frozen.
        if let Err(error) = self.give_back() {
            // If even this fails, they are in the file, and the game is suspended
            // without them as it should be.
            if self.put_back().is_ok() {
                self.memory_stays(&error);
            }
        }
        if self.store.is_some() {
            if let Err(error) = self.let_go_of_graphics() {
                if self.map_again().is_ok() {
                    self.graphics_stay(&error);
                } else {
                    // As above: it is in the file, and is made and mapped anew from there. What
                    // cannot be taken away now only keeps its room on the card.
                    let _ = self.reserve();
                    let _ = process::freeze(&self.record.cgroup, true);
                }
            }
        }
        if self.store.is_none() {
            // If not all of the group stands still in time, whoever asked says so, and
            // has the game go on. What we hold does in any case.
            let _ = process::freeze(&self.record.cgroup, true);
        }
        if self.memory.is_none() && self.store.is_none() {
            return Ok(false);
        }
        self.hold_still();
        // Nothing can be undone from here on.
        self.close_all();
        Ok(true)
    }

    fn memory_stays(&mut self, why: &anyhow::Error) {
        if self.memory.take().is_some() {
            self.record.outcome.memory = memory::Moved::default();
            self.record.outcome.memory_stays = Some(format!("{why:#}"));
        }
    }

    fn graphics_stay(&mut self, why: &anyhow::Error) {
        if self.store.take().is_some() {
            self.record.clients.clear();
            self.record.cpu_maps.clear();
            self.cards.clear();
            self.record.outcome.graphics = Moved::default();
            self.record.outcome.graphics_stay = Some(format!("{why:#}"));
        }
    }

    fn put_back(&self) -> Result<()> {
        let lives = |pid| self.record.lives(pid);
        let cgroup = &self.record.cgroup;
        let memory = self.memory.as_ref();
        memory.map_or(Ok(()), |it| it.put_back(cgroup, lives, true))
    }

    fn let_go_of_graphics(&self) -> Result<()> {
        self.reserve()?;
        process::freeze(&self.record.cgroup, true).inspect_err(|_| {
            let _ = process::freeze(&self.record.cgroup, false);
        })
    }

    /// Have the game's processes give back the pages that are in the file.
    fn give_back(&mut self) -> Result<()> {
        let Some(memory) = &mut self.memory else {
            return Ok(());
        };
        for (pid, pieces) in std::mem::take(&mut memory.gives) {
            let process = self.traced.iter().find(|it| it.pid == pid);
            let process = process.context("the game has ended")?;
            process
                .borrow(|thread| thread.give_back(&pieces))
                .context("the game cannot give its memory back")?;
        }
        Ok(())
    }

    /// The frozen game must not go on without its memory, whoever thaws it. We
    /// hold it, and should we end, this signal is the first thing that it finds.
    fn hold_still(&self) {
        self.send_all(libc::SIGSTOP);
        // If this fails, the game just ends with us.
        let _ = self.end_with_us(false);
    }

    fn close_all(&self) {
        for (client, card) in self.record.clients.iter().zip(&self.cards) {
            for buffer in &client.buffers {
                card.close(buffer.handle);
            }
            card.leave();
        }
    }

    /// Put empty address space where the game has graphics memory mapped, which
    /// would otherwise not be freed.
    fn reserve(&self) -> Result<()> {
        self.in_each(|thread, maps| {
            let places: Vec<_> = maps.iter().map(|it| (it.addr, it.size)).collect();
            thread.reserve(&places)
        })
    }

    /// Map the buffers again where the game had them.
    fn map_again(&self) -> Result<()> {
        self.in_each(|thread, maps| {
            let maps = maps.iter().copied();
            thread.map_pieces(&pieces(maps, handle_in(&self.record.clients), &self.cards)?)
        })
    }

    /// Have each process do something with the pieces that it had mapped.
    fn in_each(&self, work: impl Fn(&Caller, &[&CpuMap]) -> Result<()>) -> Result<()> {
        for process in &self.traced {
            let own = self.record.cpu_maps.iter();
            let own: Vec<_> = own.filter(|it| it.pid == process.pid).collect();
            if !own.is_empty() {
                process
                    .borrow(|thread| work(thread, &own))
                    .context("cannot change what the game has mapped")?;
            }
        }
        Ok(())
    }

    fn fetch(&mut self, patience: Duration) -> Result<()> {
        let began = Instant::now();
        loop {
            self.look_who_lives()?;
            if self.is_fetched {
                return Ok(());
            }
            match self.try_fetch() {
                Ok(()) => self.is_fetched = true,
                Err(error) if Broken::of(&error) == Some(Broken::Damaged) => return Err(error),
                Err(error) if error.is::<Busy>() && began.elapsed() < TURN_WITHIN => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) if began.elapsed() >= patience => return Err(error),
                Err(_) => std::thread::sleep(Duration::from_secs(1)),
            }
        }
    }

    fn look_who_lives(&mut self) -> Result<()> {
        trace::reap();
        if !self.record.is_alive() {
            self.keeper.end();
            self.is_back = true;
            bail!(Broken::Ended);
        }
        let record = &self.record;
        self.traced.retain(|process| record.lives(process.pid));
        Ok(())
    }

    /// Bring everything back, or leave it all in the files.
    fn try_fetch(&mut self) -> Result<()> {
        // What does not fit on the card goes to the computer's memory.
        let moved = self.record.outcome.graphics;
        // The first may be a node that tells a program nothing.
        let free = self.cards.iter().find_map(|card| card.free().ok());
        let too_much = (moved.bytes - moved.shared).saturating_sub(free.unwrap_or(u64::MAX));
        let memory = self.memory.as_ref().filter(|_| !self.has_memory);
        let _turn = memory.map(Memory::turn).transpose()?;
        if let Some(memory) = memory {
            memory.has_room(&self.record.cgroup, moved.shared + too_much)?;
            self.put_back()?;
            self.has_memory = true;
        }
        let Some(store) = &self.store else {
            return Ok(());
        };
        let needed = moved.shared + too_much + copy::MEMORY + SPARE;
        if process::available() < needed {
            bail!("the game needs {} MB of free memory to go on", needed >> 20);
        }
        let clients = self.record.clients.iter().zip(&self.cards);
        for (client, card) in clients.filter(|(client, _)| self.record.lives(client.pid)) {
            if let Err(error) = restore(client, card, store) {
                self.close_all();
                return Err(broken::by_the_card(error));
            }
        }
        let freeze = |on| process::freeze(&self.record.cgroup, on);
        // A frozen thread makes no calls.
        let thaw = || {
            self.end_with_us(true)?;
            self.send_all(libc::SIGCONT);
            freeze(false)
        };
        let map = || {
            let mapped = self.map_again().and_then(|()| freeze(true));
            mapped.inspect_err(|_| {
                let _ = freeze(false);
                let _ = self.reserve();
            })
        };
        let done = thaw().and_then(|()| map());
        if done.is_err() {
            let _ = freeze(true);
        }
        self.hold_still();
        if done.is_err() {
            self.close_all();
        }
        done
    }

    /// Let the game run with its memory.
    fn go_on(&mut self) -> Result<()> {
        self.look_who_lives()?;
        ensure!(self.is_fetched, "its memory is not back");
        self.send_all(libc::SIGCONT);
        // Before it runs: what is in the file is old then, and must never be
        // brought back.
        self.keeper.end();
        if let Err(error) = process::freeze(&self.record.cgroup, false) {
            let _ = process::freeze(&self.record.cgroup, true);
            self.hold_still();
            return Err(error);
        }
        self.is_back = true;
        self.traced.drain(..).for_each(Traced::release);
        Ok(())
    }
}

/// Make the buffers of a client again, with the numbers, addresses and content
/// that they had.
fn restore(client: &Client, card: &Card, store: &dyn Pieces) -> Result<()> {
    // Nothing went, and nothing of ours was ever there. It may not even list what it has: see
    // [`linux::may_have_none`].
    if client.buffers.is_empty() {
        return Ok(());
    }
    // From a process that died in here, if any.
    copy::clear(card, client)?;
    client.buffers.iter().for_each(|it| card.close(it.handle));

    // The kernel gives a new buffer the lowest free number. So they are made in
    // that order, with a small one for each number that was free.
    let taken: BTreeSet<u32> = card.buffers()?.iter().map(|it| it.handle).collect();
    let mut fillers = Vec::new();
    let mut next = 1;
    let mut make = |buffer: &Buffer| -> Result<()> {
        while next < buffer.handle {
            if !taken.contains(&next) {
                fillers.push(card.create(card::PAGE, card::PAGE, card::GTT, 0)?);
            }
            next += 1;
        }
        let handle = card.create(buffer.size, buffer.align, buffer.domains, buffer.flags)?;
        if handle != buffer.handle {
            card.close(handle);
            return Err(anyhow!("buffer {} became {handle}", buffer.handle)).context(Broken::Card);
        }
        next += 1;
        card.set_metadata(handle, &buffer.metadata)?;
        buffer
            .maps
            .iter()
            .try_for_each(|map| card.map(handle, *map))
    };
    let made = client.buffers.iter().try_for_each(&mut make);
    fillers.into_iter().for_each(|it| card.close(it));
    made?;
    copy::all(card, &client.buffers, client.file, store, Way::In, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_that_cannot_be_one_of_ours_is_left_alone() {
        let buffer = |size, words| {
            let mut buffer = Buffer {
                size,
                ..Buffer::default()
            };
            buffer.metadata.data = vec![0; words];
            buffer
        };
        let record = |buffers, client, buffer| Record {
            cgroup: "/x".into(),
            processes: vec![(1, 0)],
            clients: vec![Client {
                pid: 1,
                fd: 3,
                buffers,
                file: 0,
                stay: None,
            }],
            cpu_maps: vec![CpuMap {
                pid: 1,
                fd: 3,
                client,
                buffer,
                addr: 0,
                size: 4096,
                offset: 0,
                access: 1,
            }],
            secret: Secret::default(),
            memory: None,
            outcome: Outcome::default(),
        };
        assert!(record(vec![buffer(8192, 64)], 0, 0).is_sound());
        for wrong in [
            record(vec![buffer(8192, 65)], 0, 0),
            record(vec![buffer(8191, 1)], 0, 0),
            record(vec![buffer(0, 1)], 0, 0),
            record(vec![buffer(1 << 60, 1)], 0, 0),
            record(vec![buffer(8192, 1)], 0, 1),
            record(vec![buffer(8192, 1)], 1, 0),
        ] {
            assert!(!wrong.is_sound());
        }
        for (offset, is_sound) in [(4096, true), (8192, false), (u64::MAX - 4095, false)] {
            let mut piece = record(vec![buffer(8192, 64)], 0, 0);
            piece.cpu_maps[0].offset = offset;
            assert_eq!(piece.is_sound(), is_sound);
        }
        let mut of_others = record(vec![buffer(8192, 64)], 0, 0);
        of_others.processes = vec![(2, 0)];
        assert!(!of_others.is_sound());
        // Nor may the normal memory be another program's.
        for (pid, is_sound) in [(1, true), (2, false)] {
            let mut record = record(vec![buffer(8192, 64)], 0, 0);
            record.memory = Some(memory::Record::of(pid));
            assert_eq!(record.is_sound(), is_sound);
        }
    }

    #[test]
    fn a_game_that_fills_the_card_gets_longer() {
        assert_eq!(copies_within(1 << 30), COPIES_WITHIN);
        assert_eq!(copies_within(12 << 30), Duration::from_secs(30));
        assert_eq!(copies_within(30 << 30), COPIES_WITHIN_AT_MOST);
    }

    #[test]
    fn a_record_cannot_name_a_program_that_is_not_the_games() {
        let us = std::process::id() as i32;
        let started = process::started(Path::new(PROC), us).unwrap();
        let record = |started| Record {
            cgroup: "/x".into(),
            processes: vec![(us, started)],
            clients: Vec::new(),
            cpu_maps: Vec::new(),
            secret: Secret::default(),
            memory: None,
            outcome: Outcome::default(),
        };
        assert!(record(started).is_all_in(&[us]));
        assert!(!record(started).is_all_in(&[us + 1]));
        // It has ended, and somebody else has its number.
        assert!(record(started + 1).is_all_in(&[]));
    }
}
