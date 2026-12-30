//! A game's normal memory: what of it can go to a file while the game is held,
//! and the way there and back.
//!
//! Only pages that belong to one program alone are taken. A page that is given
//! back to the system reads as zeros, or as the file that it was mapped from,
//! until it is written again, which is done from outside through `/proc/PID/mem`.
//! So a page is taken only where nobody looks at it meanwhile, and where nothing
//! but its content is lost with it. All else stays, and is swapped as before:
//!
//! - what several programs have (`MAP_SHARED`, or not written since a `fork`);
//! - what is locked, watched (`userfaultfd`, soft-dirty, which Wine's write
//!   watches use), sealed, or the kernel's own (`VmFlags` of `smaps`);
//! - all of a program that has lent memory to a device or the kernel, which would
//!   go on with the old pages, or may have: see [`refusal`];
//! - pages of files that a program may have to deliver, for that may stand still
//!   with the game;
//! - where the kernel itself keeps a thread's processor number (`rseq`): it
//!   remembers what it wrote there.

use crate::copy::{Mapping, Pace};
use crate::store::{Secret, Store};
use crate::{card, faults, linux, process, Program};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Error;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PAGE: u64 = card::PAGE;
/// Copied at once, and by how many.
const CHUNK: u64 = 2 << 20;
const WORKERS: usize = 6;
pub const NEEDS: u64 = WORKERS as u64 * CHUNK;
/// A program with less than this is not worth it: Wine's server and services.
const WORTH_IT: u64 = 32 << 20;
/// What the system may give a program for one page that it writes, if it wants to.
const HUGE: u64 = 2 << 20;
/// How long the threads of a copy that is too slow may take to end.
const END_WITHIN: Duration = Duration::from_secs(2);
/// After how many chunks to see whether there is still room for more.
const LOOKS_EVERY: usize = 8;
/// In the login's runtime folder: locked by whoever brings a game's memory back.
const TURN: &str = "ferestre-memory-back.lock";

/// Bits of a page's entry in `pagemap`.
const UFFD: u64 = 1 << 57;
const GUARD: u64 = 1 << 58;
const ALONE: u64 = 1 << 56;
const OF_A_FILE: u64 = 1 << 61;
const SWAPPED: u64 = 1 << 62;
const PRESENT: u64 = 1 << 63;

type Range = (u64, u64);

/// What came of the normal memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    /// Bytes that no longer are in memory. Those that were zero are not written.
    pub bytes: u64,
    /// Bytes that went to the file.
    pub written: u64,
}

/// Pages of one program that are next to each other in the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Chunk {
    pid: i32,
    file: u64,
    size: u64,
    /// Address and size of each piece.
    pages: Vec<Range>,
    /// They are the game's own copies of pages of a mapped file.
    #[serde(default)]
    is_of_file: bool,
}

/// What it takes to bring the memory back.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Record {
    chunks: Vec<Chunk>,
    /// Where one page can bring a huge one with it: a process, address and size.
    #[serde(default)]
    huge: Vec<(i32, u64, u64)>,
    secret: Secret,
    pub moved: Moved,
}

/// The pages of one program that can go.
pub struct Found {
    pub pid: i32,
    /// Those that are nobody's but the program's.
    own: Vec<Range>,
    /// The same in a mapped file: without them it has the file's content there.
    of_files: Vec<Range>,
    /// Areas that the system may give huge pages.
    huge: Vec<Range>,
}

impl Found {
    fn size(&self) -> u64 {
        let all = self.own.iter().chain(&self.of_files);
        all.map(|(_, size)| size).sum()
    }
}

/// What `smaps` says about a piece of a program's addresses.
#[derive(Debug, Default, PartialEq)]
pub struct Area {
    pub from: u64,
    to: u64,
    is_private: bool,
    /// The device and name of the file that is mapped there.
    pub file: Option<(String, String)>,
    /// Its number on that device.
    pub inode: u64,
    /// Bytes of it that are the program's own, in memory and swapped.
    own: u64,
    has_huge: bool,
    pub flags: BTreeSet<String>,
}

/// `VmFlags` that mean no harm. What is not known here may.
const HARMLESS: [&str; 19] = [
    "rd", "wr", "ex", "mr", "mw", "me", "gd", "gu", "ac", "nr", "sd", "hg", "nh", "mg", "dc", "wf",
    "sr", "rr", "dd",
];

/// File systems that give a page without another program's help.
const FILE_SYSTEMS: [&str; 16] = [
    "ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "bcachefs", "zfs", "ntfs3", "exfat", "vfat",
    "tmpfs", "overlay", "erofs", "squashfs", "jfs",
];

pub fn areas(smaps: &str) -> Vec<Area> {
    let mut all: Vec<Area> = Vec::new();
    let number = |hex| u64::from_str_radix(hex, 16).ok();
    for line in smaps.lines() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { continue };
        if let Some(name) = first.strip_suffix(':') {
            let Some(area) = all.last_mut() else { continue };
            match name {
                "Anonymous" | "Swap" => {
                    let kib: u64 = words.next().and_then(|it| it.parse().ok()).unwrap_or(0);
                    area.own += kib << 10;
                }
                "THPeligible" => area.has_huge = words.next() == Some("1"),
                "VmFlags" => area.flags = words.map(str::to_string).collect(),
                _ => {}
            }
            continue;
        }
        let ends = first
            .split_once('-')
            .and_then(|(from, to)| Some((number(from)?, number(to)?)));
        let Some((from, to)) = ends else { continue };
        let access = words.next().unwrap_or_default();
        let device = words.nth(1).unwrap_or_default().to_string();
        let inode = words.next().and_then(|it| it.parse().ok()).unwrap_or(0);
        let name = words.collect::<Vec<_>>().join(" ");
        all.push(Area {
            from,
            to,
            is_private: access.ends_with('p'),
            file: (inode != 0).then_some((device, name)),
            inode,
            ..Area::default()
        });
    }
    all
}

/// The devices of the file systems in a `mountinfo` that can be relied on, as
/// `maps` writes them, and all that there are.
fn devices(mountinfo: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut good, mut all) = (BTreeSet::new(), BTreeSet::new());
    for line in mountinfo.lines() {
        let device = line.split(' ').nth(2).and_then(|it| it.split_once(':'));
        let Some((Ok(major), Ok(minor))) =
            device.map(|(major, minor)| (major.parse::<u32>(), minor.parse::<u32>()))
        else {
            continue;
        };
        let device = format!("{major:02x}:{minor:02x}");
        let kind = line.split_once(" - ").and_then(|it| it.1.split(' ').next());
        if kind.is_some_and(|kind| FILE_SYSTEMS.contains(&kind)) {
            good.insert(device.clone());
        }
        all.insert(device);
    }
    (good, all)
}

impl Area {
    /// Whether pages can be taken from it. `tracks` is whether this kernel can note
    /// which pages are written (soft-dirty): each area says `sd` until somebody has
    /// it begin to.
    fn is_ours_to_take(
        &self,
        tracks: bool,
        devices: &(BTreeSet<String>, BTreeSet<String>),
    ) -> bool {
        let file = |(device, name): &(String, String)| {
            // The kernel's own file system for what has no name is mounted nowhere.
            let is_memfd = name.starts_with("/memfd:") && !devices.1.contains(device);
            is_memfd || devices.0.contains(device)
        };
        self.is_private
            && self.own > 0
            && !self.flags.is_empty()
            && self.flags.iter().all(|it| HARMLESS.contains(&it.as_str()))
            && (!tracks || self.flags.contains("sd"))
            && self.file.as_ref().is_none_or(file)
    }
}

/// Whether this kernel can note which pages are written.
fn tracks() -> bool {
    let own = std::fs::read_to_string("/proc/self/smaps").unwrap_or_default();
    areas(&own).iter().any(|area| area.flags.contains("sd"))
}

/// Whether a program may be ended for what it asks of the system: it has filters
/// (seccomp) that we do not have as well. Wine has one in each of its programs, which only
/// catches what Windows code asks past Wine, and we ask from elsewhere.
pub fn is_limited(status: &str, own: &str, maps: &str) -> bool {
    let filters = |status: &str| {
        let count = |name| status.lines().find_map(|line| line.strip_prefix(name));
        let count = count("Seccomp_filters:").or(count("Seccomp:"));
        count.map_or(0, |it| it.trim().parse().unwrap_or(u32::MAX))
    };
    let is_wine = || maps.lines().any(|line| line.ends_with("-unix/ntdll.so"));
    filters(status) > filters(own) && !is_wine()
}

/// Whether all that is swapped is in compressed memory. What is on a disk already
/// is better left there. A swap that has nothing in it does not matter.
pub fn is_swap_in_memory(swaps: &str) -> bool {
    let is_used = |line: &&str| line.split_whitespace().nth(3) != Some("0");
    let mut used = swaps.lines().skip(1).filter(is_used).peekable();
    used.peek().is_some() && used.all(|line| line.starts_with("/dev/zram"))
}

/// What is free for the game in `cgroup`. Of the swap only a half counts, for what
/// comes back into memory has to go out for it first.
fn room(cgroup: &Path) -> u64 {
    let swaps = std::fs::read_to_string("/proc/swaps").unwrap_or_default();
    let has = process::available() + process::free_swap(&swaps) / 2;
    has.min(process::allowed(cgroup))
}

/// Why nothing of process `pid` may be moved: somebody else may write to its
/// memory or read it without going through its addresses, or we cannot tell.
/// What it has lent to the graphics card is only seen once it `is_held`.
pub fn refusal(pid: i32, is_held: bool, program: Program) -> Result<()> {
    let proc = Path::new("/proc").join(pid.to_string());
    process::is_64_bit(Path::new(crate::PROC), pid)?;
    process::lends_nothing(Path::new(crate::PROC), pid, is_held, program)?;
    let status = std::fs::read_to_string(proc.join("status"))?;
    let pinned = status.lines().find_map(|line| line.strip_prefix("VmPin:"));
    ensure!(
        pinned.is_none_or(|it| it.trim().starts_with("0 ")),
        "the system has pinned some of its memory"
    );
    let maps = std::fs::read_to_string(proc.join("maps"))?;
    let own = std::fs::read_to_string("/proc/self/status")?;
    ensure!(
        !is_limited(&status, &own, &maps),
        "it is limited in what it may ask of the system (seccomp), which could end it"
    );
    let kernels = |line: &str| {
        ["anon_inode:[io_uring]", "/[aio]"]
            .iter()
            .any(|name| line.contains(name))
    };
    ensure!(
        !maps.lines().any(kernels),
        "the system may still be reading files into its memory"
    );
    match program {
        Program::Windows => Ok(()),
        Program::Linux => linux::memory_stays(pid, is_held),
    }
}

/// Look for processes whose memory is worth moving, before any stands still.
pub fn candidates(pids: &[i32], program: Program) -> Result<Vec<i32>> {
    let own = |pid: i32| {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let sizes = status.lines().filter_map(|line| {
            let (name, size) = line.split_once(':')?;
            let size = size.trim().strip_suffix(" kB")?.parse::<u64>().ok()?;
            matches!(name, "RssAnon" | "VmSwap").then_some(size << 10)
        });
        sizes.sum::<u64>()
    };
    let mut all: Vec<(u64, i32)> = pids.iter().map(|&pid| (own(pid), pid)).collect();
    all.retain(|(size, _)| *size >= WORTH_IT);
    ensure!(!all.is_empty(), "it has hardly any memory");
    // The biggest first: that is the game.
    all.sort_unstable_by(|a, b| b.cmp(a));
    let pids: Vec<i32> = all.into_iter().map(|(_, pid)| pid).collect();
    without_refused(&pids, false, program)
}

/// Those of `pids` whose memory may be moved, or why none of it may.
fn without_refused(pids: &[i32], is_held: bool, program: Program) -> Result<Vec<i32>> {
    let (mut may, mut why) = (Vec::new(), None);
    for &pid in pids {
        match refusal(pid, is_held, program) {
            Ok(()) => may.push(pid),
            Err(error) => {
                why.get_or_insert(error);
            }
        }
    }
    match why {
        Some(why) if may.is_empty() => Err(why),
        _ => Ok(may),
    }
}

/// The pages of a held process that can go. `keep` are addresses whose pages stay.
/// Swapped pages count towards `room`, the memory that there is for reading them.
fn look(pid: i32, keep: &[u64], room: &mut u64) -> Result<Found> {
    faults::pass()?;
    let proc = Path::new("/proc").join(pid.to_string());
    let read = |name| {
        std::fs::read_to_string(proc.join(name)).context("cannot look into the game's memory")
    };
    let (smaps, mounts) = (read("smaps")?, read("mountinfo")?);
    let devices = devices(&mounts);
    let tracks = tracks();
    let swaps = std::fs::read_to_string("/proc/swaps").unwrap_or_default();
    let takes_swapped = is_swap_in_memory(&swaps);
    let pagemap = File::open(proc.join("pagemap"))?;
    let keep: BTreeSet<u64> = keep.iter().map(|at| at & !(PAGE - 1)).collect();
    let mut found = Found {
        pid,
        own: Vec::new(),
        of_files: Vec::new(),
        huge: Vec::new(),
    };
    let mut entries = vec![0u8; 8 << 13];
    for area in areas(&smaps) {
        if !area.is_ours_to_take(tracks, &devices) {
            continue;
        }
        // Of each area by itself: another one may not let its pages be put back.
        let mut own = Vec::new();
        for (from, end) in there(&pagemap, area.from, area.to)? {
            let mut at = from;
            while at < end {
                let count = ((end - at) / PAGE).min(entries.len() as u64 / 8);
                let entries = &mut entries[..count as usize * 8];
                pagemap.read_exact_at(entries, at / PAGE * 8)?;
                for entry in entries.as_chunks().0 {
                    let entry = u64::from_ne_bytes(*entry);
                    let takes = entry & (OF_A_FILE | GUARD | UFFD) == 0
                        && if entry & PRESENT != 0 {
                            entry & ALONE != 0
                        } else {
                            entry & SWAPPED != 0 && takes_swapped && *room >= PAGE
                        };
                    if takes && !keep.contains(&at) {
                        if entry & PRESENT == 0 {
                            *room -= PAGE;
                        }
                        push(&mut own, at, PAGE);
                    }
                    at += PAGE;
                }
            }
        }
        match area.file {
            None => {
                if area.has_huge && !own.is_empty() {
                    found.huge.push((area.from, area.to - area.from));
                }
                found.own.extend(own)
            }
            Some(_) => found.of_files.extend(own),
        }
    }
    Ok(found)
}

/// Add a piece to a list, or make the last one longer.
fn push(to: &mut Vec<Range>, at: u64, size: u64) {
    match to.last_mut() {
        Some((from, had)) if *from + *had == at => *had += size,
        _ => to.push((at, size)),
    }
}

/// The parts of a range with any pages. A program can reserve terabytes, and to
/// read an entry for each page would take seconds. Linux 6.7 can say it.
fn there(pagemap: &File, from: u64, to: u64) -> Result<Vec<Range>> {
    const SCAN: u64 = 0xc060_6610;
    const ANY: u64 = 1 << 3 | 1 << 4;
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Region {
        from: u64,
        to: u64,
        kinds: u64,
    }
    let mut regions = vec![Region::default(); 1024];
    let (mut all, mut at) = (Vec::new(), from);
    while at < to {
        // As the kernel's `struct pm_scan_arg`.
        let list = regions.as_mut_ptr() as u64;
        let mut ask = [96, 0, at, to, 0, list, 1024, 0, 0, 0, ANY, ANY];
        // Safety: the size is that of `ask`, and the list is as long as it says.
        let count = unsafe { libc::ioctl(pagemap.as_raw_fd(), SCAN as _, ask.as_mut_ptr()) };
        if count < 0 {
            return match Error::last_os_error().raw_os_error() {
                Some(libc::ENOTTY | libc::EINVAL) => Ok(vec![(from, to)]),
                _ => Err(Error::last_os_error()).context("cannot look into the game's memory"),
            };
        }
        all.extend(regions[..count as usize].iter().map(|it| (it.from, it.to)));
        ensure!(ask[4] > at, "the system does not say what is in memory");
        at = ask[4];
    }
    Ok(all)
}

/// The way into a process: open, for one that would not be let in later.
struct Way {
    pid: i32,
    /// Its memory, whatever the process itself may do with it.
    memory: File,
    /// What there is of it.
    pagemap: File,
}

impl Way {
    fn open(pid: i32) -> Result<Way> {
        faults::pass()?;
        let open = |write, name| {
            let file = File::options().read(true).write(write).open(name);
            file.context("cannot reach the game's memory")
        };
        Ok(Way {
            pid,
            memory: open(true, format!("/proc/{pid}/mem"))?,
            pagemap: open(false, format!("/proc/{pid}/pagemap"))?,
        })
    }

    /// What the system says of `size` bytes from `at` on, a number for each page.
    /// Zero, which is said of what is not there, also if it does not say it.
    fn entries(&self, at: u64, size: u64) -> Vec<u64> {
        let mut entries = vec![0u8; (size / PAGE * 8) as usize];
        let _ = self.pagemap.read_exact_at(&mut entries, at / PAGE * 8);
        let entries = entries.as_chunks().0.iter();
        entries.map(|it| u64::from_ne_bytes(*it)).collect()
    }

    /// Put back what the process had from `at` on. If it is not `is_held`, the kernel
    /// may have written to a page meanwhile, to have a signal handled should somebody
    /// wake it. Nothing but that, or we before, writes to one: so what is no longer
    /// empty stays as it is.
    fn put(&self, content: &[u8], at: u64, is_held: bool) -> Result<()> {
        if is_held && write_at(&self.memory, content, at).is_ok() {
            return Ok(());
        }
        let entries = self.entries(at, content.len() as u64);
        let is_new = |entry: u64, at| {
            let mut page = [0; PAGE as usize];
            entry & (PRESENT | SWAPPED) != 0
                && entry & OF_A_FILE == 0
                && read_at(&self.memory, &mut page, at).is_ok()
                && !is_zero(&page)
        };
        let mut pieces: Vec<Range> = Vec::new();
        for (entry, at) in entries.iter().zip((at..).step_by(PAGE as usize)) {
            if is_held || !is_new(*entry, at) {
                // By itself if something is wrong with one of them.
                match is_held {
                    true => pieces.push((at, PAGE)),
                    false => push(&mut pieces, at, PAGE),
                }
            }
        }
        for (from, size) in pieces {
            let first = (from - at) as usize;
            let content = &content[first..first + size as usize];
            if let Err(error) = write_at(&self.memory, content, from) {
                if size > PAGE {
                    self.put(content, from, true)?;
                } else if !is_beyond_its_file(self.pid, from) {
                    return Err(error).context("cannot give the game its memory back");
                }
            }
        }
        Ok(())
    }
}

/// Whether a page is of a mapped file that has become too short to have it. The
/// system has taken it from the game then, as it does from one that runs.
fn is_beyond_its_file(pid: i32, at: u64) -> bool {
    let proc = Path::new("/proc").join(pid.to_string());
    let maps = std::fs::read_to_string(proc.join("maps")).unwrap_or_default();
    let has_ended = |line: &str| {
        let mut words = line.splitn(6, ' ');
        let (from, to) = words.next()?.split_once('-')?;
        let number = |hex| u64::from_str_radix(hex, 16).ok();
        let from = number(from).filter(|from| *from <= at && at < number(to).unwrap_or(0))?;
        let place = at - from + number(words.nth(1)?)?;
        let file: u64 = words.nth(1)?.parse().ok()?;
        let name = words.next()?.trim_start().strip_prefix('/')?;
        let info = std::fs::metadata(proc.join("root").join(name)).ok()?;
        Some(info.ino() == file && info.len() <= place)
    };
    maps.lines().find_map(has_ended).unwrap_or(false)
}

fn read_at(memory: &File, to: &mut [u8], at: u64) -> std::io::Result<()> {
    faults::pass()?;
    memory.read_exact_at(to, at)
}

fn write_at(memory: &File, from: &[u8], at: u64) -> std::io::Result<()> {
    faults::pass()?;
    memory.write_all_at(from, at)
}

/// Whether what is taken from a page can be put back there: do it once, with what
/// it has. In a thread as the one that will do it, for some systems allow it only
/// to the one that holds the game.
fn can_return(memory: &File, at: u64) -> bool {
    let mut page = [0; PAGE as usize];
    read_at(memory, &mut page, at).is_ok() && write_at(memory, &page, at).is_ok()
}

/// Pages to read at once.
struct Source {
    game: usize,
    is_file: bool,
    pages: Vec<Range>,
}

/// Cut pieces into sources of a chunk's size at most.
fn cut(game: usize, is_file: bool, pieces: &[Range], to: &mut Vec<Source>) {
    let mut left = 0;
    for &(mut at, mut size) in pieces {
        while size > 0 {
            if left == 0 {
                left = CHUNK;
                to.push(Source {
                    game,
                    is_file,
                    pages: Vec::new(),
                });
            }
            let now = size.min(left);
            let last = to.last_mut().expect("just made");
            last.pages.push((at, now));
            (at, size, left) = (at + now, size - now, left - now);
        }
    }
}

/// Normal memory that is in a file.
pub struct Memory {
    pub record: Record,
    pub store: Store,
    /// What the game gives back to the system, for each process.
    pub gives: Vec<(i32, Vec<Range>)>,
    /// Into each process that has some.
    ways: Vec<Way>,
    turn: Option<File>,
}

/// Another game's memory is on its way back.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str("another suspended game is just getting its memory back")
    }
}

impl std::error::Error for Busy {}

/// It is this game's turn until this is dropped.
pub struct Turn<'a>(Option<&'a File>);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Some(file) = self.0 {
            // Safety: a plain call, and `file` is open.
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}

/// What all of this person's launches lock in turn. Like the login, it is not on a disk.
fn turns() -> Result<File> {
    faults::pass()?;
    let folder = std::env::var_os("XDG_RUNTIME_DIR").filter(|it| !it.is_empty());
    // Safety: a plain call.
    let own = || format!("/run/user/{}", unsafe { libc::getuid() }).into();
    let folder = folder.map_or_else(own, PathBuf::from);
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(folder.join(TURN));
    file.with_context(|| format!("cannot make a file in {}", folder.display()))
}

/// What `work` gives. If it does not end though it `is_late`, it is left behind, with
/// all that it needs: a drive that does not answer holds whoever writes to it for as
/// long as that lasts, and nothing can call that off.
pub(crate) fn unless_late<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
    is_late: impl Fn() -> bool,
) -> Result<T> {
    let (tell, told) = channel();
    let thread = std::thread::Builder::new().name("memory".into());
    let thread = thread.spawn(move || drop(tell.send(work())))?;
    let mut since = None;
    loop {
        match told.recv_timeout(Duration::from_millis(50)) {
            Ok(done) => {
                let _ = thread.join();
                return done;
            }
            Err(RecvTimeoutError::Disconnected) => bail!("the copy ended early"),
            Err(RecvTimeoutError::Timeout) if is_late() => {
                let since = *since.get_or_insert_with(Instant::now);
                ensure!(since.elapsed() < END_WITHIN, "the disk does not answer");
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

impl Memory {
    /// Copy what can go of the held processes `pids` to a file in `dir`. The game
    /// has it all as before. `keep` gives addresses whose pages stay.
    pub fn copy(
        pids: &[i32],
        program: Program,
        dir: &Path,
        pace: impl FnOnce(u64) -> Pace,
        keep: impl Fn(i32) -> Result<Vec<u64>>,
    ) -> Result<Memory> {
        // To read what is in compressed memory brings it back for a moment.
        let mut room = process::available().saturating_sub(crate::SPARE + NEEDS) / 2;
        let mut found = Vec::new();
        for pid in without_refused(pids, true, program)? {
            found.push(look(pid, &keep(pid)?, &mut room)?);
        }
        found.retain(|it| it.size() > 0);
        let ways: Vec<Way> = (found.iter().map(|it| Way::open(it.pid))).collect::<Result<_>>()?;
        leave_what_cannot_return(&mut found, &ways);
        let turn = turns()?;

        let mut sources = Vec::new();
        for (game, it) in found.iter().enumerate() {
            cut(game, false, &it.own, &mut sources);
            cut(game, true, &it.of_files, &mut sources);
        }
        let size = found.iter().map(Found::size).sum();
        ensure!(size >= WORTH_IT, "nearly all of it has to stay");
        let pace = Arc::new(pace(size));
        let (its_pace, dir) = (pace.clone(), dir.to_path_buf());
        let copy = move || Memory::copy_found(found, ways, turn, sources, &dir, size, &its_pace);
        unless_late(copy, || pace.is_too_slow())
    }

    /// The part of it that waits for the disk.
    fn copy_found(
        found: Vec<Found>,
        ways: Vec<Way>,
        turn: File,
        sources: Vec<Source>,
        dir: &Path,
        size: u64,
        pace: &Pace,
    ) -> Result<Memory> {
        let store = Store::new(dir, size)?;
        let end = AtomicU64::new(0);
        let chunks = Mutex::new((Vec::new(), vec![Vec::new(); found.len()]));
        in_threads(sources.len(), |number, buffer| {
            let source = &sources[number];
            ensure!(!pace.is_too_slow(), "the disk is too slow for it");
            let (mut filled, mut pages, mut gives) = (0, Vec::new(), Vec::new());
            for &(from, size) in &source.pages {
                let to = &mut buffer[filled..filled + size as usize];
                if read_at(&ways[source.game].memory, to, from).is_err() {
                    // It stays where it is, whatever it is.
                    continue;
                }
                push(&mut gives, from, size);
                if source.is_file {
                    push(&mut pages, from, size);
                    filled += size as usize;
                    continue;
                }
                // What is given back reads as zeros anyway.
                let first = filled;
                for number in 0..size / PAGE {
                    let page = first + (number * PAGE) as usize;
                    let page = page..page + PAGE as usize;
                    if is_zero(&buffer[page.clone()]) {
                        continue;
                    }
                    if page.start != filled {
                        buffer.copy_within(page, filled);
                    }
                    push(&mut pages, from + number * PAGE, PAGE);
                    filled += PAGE as usize;
                }
            }
            let size = filled as u64;
            let file = end.fetch_add(size, Ordering::Relaxed);
            if size > 0 {
                store.write(file, &mut buffer[..filled])?;
            }
            pace.add(source.pages.iter().map(|it| it.1).sum());
            let mut done = chunks.lock().expect("nobody panics with it");
            done.1[source.game].extend(gives);
            if size > 0 {
                done.0.push(Chunk {
                    pid: found[source.game].pid,
                    file,
                    size,
                    pages,
                    is_of_file: source.is_file,
                });
            }
            Ok(())
        })?;
        store.finish(end.into_inner())?;
        let (mut chunks, gives) = chunks.into_inner().expect("nobody panics with it");
        chunks.sort_unstable_by_key(|chunk| chunk.file);
        let moved = Moved {
            bytes: gives.iter().flatten().map(|it| it.1).sum(),
            written: chunks.iter().map(|chunk| chunk.size).sum(),
        };
        let huge = found.iter().flat_map(|it| {
            let areas = it.huge.iter();
            areas.map(|&(at, size)| (it.pid, at, size))
        });
        Ok(Memory {
            record: Record {
                chunks,
                huge: huge.collect(),
                secret: store.secret(),
                moved,
            },
            store,
            gives: found.iter().map(|it| it.pid).zip(gives).collect(),
            ways,
            turn: Some(turn),
        })
    }

    /// What somebody else has kept.
    pub fn kept(record: Record, file: File) -> Result<Memory> {
        let pids: BTreeSet<i32> = record.chunks.iter().map(|it| it.pid).collect();
        Ok(Memory {
            ways: (pids.into_iter().filter_map(|pid| Way::open(pid).ok())).collect(),
            turn: turns().ok(),
            store: Store::open(file, record.secret.clone())?,
            record,
            gives: Vec::new(),
        })
    }

    /// All that has to stay open for whoever is to put it back.
    pub fn files(&self) -> impl Iterator<Item = &File> {
        let ways = self.ways.iter().flat_map(|it| [&it.memory, &it.pagemap]);
        ways.chain([&self.store.file]).chain(&self.turn)
    }

    /// Whether this one may go back now, or [`Busy`]. Each game sees only what is free
    /// now, and not what another is about to take. Whoever dies as it holds this leaves
    /// it to the process that it has started for the game.
    pub fn turn(&self) -> Result<Turn<'_>> {
        if let Some(file) = &self.turn {
            // Safety: a plain call, and `file` is open.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                return Err(Busy.into());
            }
        }
        Ok(Turn(self.turn.as_ref()))
    }

    /// Put everything back, for the processes that are still there. After an error
    /// it is all in the file as before. `is_held` is whether they are held, and not only
    /// frozen: see [`Way::put`].
    pub fn put_back(
        &self,
        cgroup: &Path,
        lives: impl Fn(i32) -> bool,
        is_held: bool,
    ) -> Result<()> {
        let pids: BTreeSet<i32> = self.record.chunks.iter().map(|it| it.pid).collect();
        let mut ways = BTreeMap::new();
        for pid in pids.into_iter().filter(|pid| lives(*pid)) {
            let way = self.ways.iter().find(|it| it.pid == pid);
            ways.insert(pid, way.context("cannot reach the game's memory")?);
        }
        in_threads(self.record.chunks.len(), |number, buffer| {
            let chunk = &self.record.chunks[number];
            let Some(way) = ways.get(&chunk.pid) else {
                return Ok(());
            };
            if number % LOOKS_EVERY == 0 {
                // Another program may have taken what there was.
                ensure!(room(cgroup) >= crate::SPARE / 2, "memory is running out");
            }
            let content = &mut buffer[..chunk.size as usize];
            self.store.read(chunk.file, content)?;
            // A page of a file is never empty. If whoever wrote to it was killed in that
            // moment, it is a copy of the file's.
            let has_nothing_new = is_held || chunk.is_of_file;
            let mut rest = &*content;
            for &(at, size) in &chunk.pages {
                let (now, after) = rest.split_at(size as usize);
                way.put(now, at, has_nothing_new)?;
                rest = after;
            }
            Ok(())
        })
    }

    /// Whether there is room in memory for all of it in the game's control group.
    pub fn has_room(&self, cgroup: &Path, besides: u64) -> Result<()> {
        let needed = self.takes() + NEEDS + crate::SPARE + besides;
        ensure!(
            room(cgroup) >= needed,
            "the game needs {} MB of free memory to go on",
            needed >> 20
        );
        Ok(())
    }

    /// How much memory it takes at most to put it all back. That can be more than was
    /// written, with huge pages, and less if some is there after a try that was cut
    /// short.
    fn takes(&self) -> u64 {
        // For each huge page: what is missing of it, and whether some is there.
        let mut blocks: BTreeMap<(i32, u64), (u64, bool)> = BTreeMap::new();
        for chunk in &self.record.chunks {
            let way = self.ways.iter().find(|it| it.pid == chunk.pid);
            for &(from, size) in &chunk.pages {
                let mut at = from;
                while at < from + size {
                    let now = (HUGE - at % HUGE).min(from + size - at);
                    let entries = way.map(|it| it.entries(at, now)).unwrap_or_default();
                    // One of a file is not the game's own yet.
                    let is_there = |it: &&u64| **it & PRESENT != 0 && **it & OF_A_FILE == 0;
                    let there = entries.iter().filter(is_there).count() as u64 * PAGE;
                    let block = blocks.entry((chunk.pid, at - at % HUGE)).or_default();
                    block.0 += now - there;
                    block.1 |= there > 0;
                    at += now;
                }
            }
        }
        let is_huge = |pid, at| {
            let mut areas = self.record.huge.iter();
            areas.any(|(of, from, size)| *of == pid && *from <= at && at + HUGE <= from + size)
        };
        let takes = blocks.into_iter().map(|((pid, at), (missing, some))| {
            match !some && is_huge(pid, at) {
                true => HUGE,
                false => missing,
            }
        });
        takes.sum()
    }
}

impl Record {
    /// The programs whose memory it says it is.
    pub fn pids(&self) -> impl Iterator<Item = i32> + '_ {
        self.chunks.iter().map(|it| it.pid)
    }

    #[cfg(test)]
    pub fn of(pid: i32) -> Record {
        let chunk = Chunk {
            pid,
            file: 0,
            size: PAGE,
            pages: vec![(PAGE, PAGE)],
            is_of_file: false,
        };
        Record {
            chunks: vec![chunk],
            ..Record::default()
        }
    }

    /// Whether it can be one of ours: see [`crate::Record::is_sound`].
    pub fn is_sound(&self) -> bool {
        self.chunks.iter().all(|it| {
            let sizes = it.pages.iter().map(|(_, size)| *size);
            let sum = sizes.fold(0u64, u64::saturating_add);
            it.size <= CHUNK && it.size.is_multiple_of(PAGE) && sum == it.size
        })
    }
}

fn is_zero(page: &[u8]) -> bool {
    page.as_chunks()
        .0
        .iter()
        .all(|it| u64::from_ne_bytes(*it) == 0)
}

/// Take areas out of `found` whose first page cannot be put back.
fn leave_what_cannot_return(found: &mut [Found], ways: &[Way]) {
    let tried = std::thread::scope(|scope| {
        let work = || {
            for (it, way) in found.iter_mut().zip(ways) {
                it.own.retain(|(at, _)| can_return(&way.memory, *at));
                it.of_files.retain(|(at, _)| can_return(&way.memory, *at));
            }
        };
        scope.spawn(work).join()
    });
    tried.expect("reading does not panic");
}

/// Have several threads do `work` for each number below `count`, each with memory
/// of its own for a chunk. The first error ends it.
fn in_threads(count: usize, work: impl Fn(usize, &mut [u8]) -> Result<()> + Sync) -> Result<()> {
    let private = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_POPULATE;
    let mut buffers = (0..WORKERS.min(count))
        .map(|_| Mapping::new(CHUNK, private, -1, 0))
        .collect::<Result<Vec<_>>>()?;
    let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let run = |buffer: &mut Mapping| -> Result<()> {
        while !failed.load(Ordering::Relaxed) {
            let number = next.fetch_add(1, Ordering::Relaxed);
            if number >= count {
                break;
            }
            let done = work(number, buffer.content(CHUNK));
            done.inspect_err(|_| failed.store(true, Ordering::Relaxed))?;
        }
        Ok(())
    };
    std::thread::scope(|scope| {
        let start = |buffer| {
            let thread = std::thread::Builder::new().name("memory".into());
            thread.spawn_scoped(scope, || run(buffer))
        };
        let threads: Vec<_> = buffers.iter_mut().map(start).collect();
        if threads.iter().any(|it| it.is_err()) {
            failed.store(true, Ordering::Relaxed);
        }
        let mut done = Ok(());
        for thread in threads {
            let this = match thread {
                Ok(thread) => thread.join().expect("a copy does not panic"),
                Err(error) => Err(error.into()),
            };
            done = done.and(this);
        }
        done
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "7f0000000000-7f0000400000 rw-p 00000000 00:00 0 \n";
    const REST: &str =
        "Size:               4096 kB\nAnonymous:          1024 kB\nSwap:                 12 kB\n";

    fn takes(head: &str, flags: &str, tracks: bool) -> bool {
        let mounts = "22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw\n\
                      40 22 0:51 / /games rw - fuse.xodus xodus rw\n";
        let areas = areas(&format!("{head}{REST}VmFlags: {flags} \n"));
        assert_eq!(areas.len(), 1);
        assert_eq!(areas[0].own, 1036 << 10);
        areas[0].is_ours_to_take(tracks, &devices(mounts))
    }

    #[test]
    fn only_what_loses_nothing_but_its_content_is_taken() {
        let plain = "rd wr mr mw me ac sd";
        assert!(takes(HEAD, plain, true));
        assert!(!takes(&HEAD.replace("rw-p", "rw-s"), plain, true));
        // Locked, watched, the kernel's own, and what nobody knows yet.
        for flag in ["lo", "uw", "um", "io", "pf", "de", "ht", "sl", "dp", "??"] {
            assert!(!takes(HEAD, &format!("{plain} {flag}"), true), "{flag}");
        }
        assert!(!takes(HEAD, "", true));
        // Somebody has begun to note which pages are written.
        assert!(!takes(HEAD, "rd wr mr mw me ac", true));
        assert!(takes(HEAD, "rd wr mr mw me ac", false));
    }

    #[test]
    fn a_mapped_file_is_only_taken_if_it_needs_no_other_program() {
        let of = |file: &str| {
            takes(
                &HEAD.replace("00:00 0 ", file),
                "rd wr mr mw me ac sd",
                true,
            )
        };
        assert!(of("103:02 77    /usr/lib/a b.so"));
        assert!(!of("00:33 77    /games/Game.exe"));
        assert!(!of("00:44 77    /gone"));
        assert!(of("00:01 77    /memfd:image (deleted)"));
        // A file can have that name.
        assert!(!of("00:33 77    /memfd:image (deleted)"));
    }

    #[test]
    fn swap_is_read_only_where_it_is_in_memory() {
        let head = "Filename\tType\tSize\tUsed\tPriority\n";
        let zram = "/dev/zram0    partition\t32\t1\t100\n";
        let disk = "/swapfile     file\t33\t0\t10\n";
        assert!(is_swap_in_memory(&format!("{head}{zram}")));
        // One that nothing is in does not count, as on a computer with both.
        assert!(is_swap_in_memory(&format!("{head}{zram}{disk}")));
        let disk = disk.replace("\t0\t", "\t5\t");
        assert!(!is_swap_in_memory(&format!("{head}{zram}{disk}")));
        assert!(!is_swap_in_memory(&format!("{head}{disk}")));
        assert!(!is_swap_in_memory(head) && !is_swap_in_memory(""));
    }

    /// As a drive that does not answer: nobody can say when it will.
    #[test]
    fn a_copy_that_does_not_end_is_left_behind() {
        let (go_on, told) = channel::<()>();
        let work = move || Ok(told.recv()?);
        let began = Instant::now();
        let error = unless_late(work, || began.elapsed() > Duration::from_millis(100));
        assert_eq!(error.unwrap_err().to_string(), "the disk does not answer");
        assert!(began.elapsed() < END_WITHIN * 3);
        go_on.send(()).unwrap();
        // One that ends is waited for.
        let slow = || {
            std::thread::sleep(Duration::from_millis(300));
            Ok(7)
        };
        assert_eq!(unless_late(slow, || true).unwrap(), 7);
        assert!(unless_late(|| -> Result<()> { bail!("no") }, || false).is_err());
    }

    /// A process of its own, that is not held, and its page at `at`.
    fn page_of(way: &Way, at: u64) -> [u8; PAGE as usize] {
        let mut page = [0; PAGE as usize];
        way.memory.read_exact_at(&mut page, at).unwrap();
        page
    }

    #[test]
    fn what_the_kernel_wrote_to_a_page_meanwhile_stays() {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let mut area = Mapping::new(4 * PAGE, flags, -1, 0).unwrap();
        let content = area.content(4 * PAGE);
        let at = content.as_ptr() as u64;
        (content[1], content[PAGE as usize]) = (0, 5);
        let way = Way::open(std::process::id() as i32).unwrap();
        way.put(&[7; 3 * PAGE as usize], at, false).unwrap();
        for (page, is) in [(0, 7), (2, 7), (3, 0)] {
            assert_eq!(page_of(&way, at + page * PAGE), [is; PAGE as usize]);
        }
        let kept = page_of(&way, at + PAGE);
        assert!(kept[0] == 5 && kept[1..].iter().all(|it| *it == 0));
        // One that is held has nothing new.
        way.put(&[8; 3 * PAGE as usize], at, true).unwrap();
        assert_eq!(page_of(&way, at + PAGE), [8; PAGE as usize]);
    }

    /// The kernel makes the game's own copy first. Whoever is killed then has not
    /// written to it.
    #[test]
    fn a_copy_of_a_page_of_a_file_is_nothing_new() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut file = tempfile::tempfile_in(dir.path()).unwrap();
        std::io::Write::write_all(&mut file, &[1; PAGE as usize]).unwrap();
        let mut area = Mapping::new(PAGE, libc::MAP_PRIVATE, file.as_raw_fd(), 0).unwrap();
        let page = area.content(PAGE);
        page[0] = 1;
        let store = Store::new(dir.path(), PAGE).unwrap();
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let mut had = Mapping::new(PAGE, flags, -1, 0).unwrap();
        had.content(PAGE).fill(7);
        store.write(0, had.content(PAGE)).unwrap();
        let pid = std::process::id() as i32;
        let chunk = Chunk {
            pid,
            file: 0,
            size: PAGE,
            pages: vec![(page.as_ptr() as u64, PAGE)],
            is_of_file: true,
        };
        let memory = Memory {
            record: Record {
                chunks: vec![chunk],
                ..Record::default()
            },
            store,
            gives: Vec::new(),
            ways: vec![Way::open(pid).unwrap()],
            turn: None,
        };
        memory.put_back(dir.path(), |_| true, false).unwrap();
        assert!(page.iter().all(|it| *it == 7));
    }

    #[test]
    fn a_page_that_a_file_has_no_longer_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a name");
        std::fs::write(&path, vec![1; 3 * PAGE as usize]).unwrap();
        let file = File::options().read(true).write(true).open(&path).unwrap();
        let mut area = Mapping::new(3 * PAGE, libc::MAP_PRIVATE, file.as_raw_fd(), 0).unwrap();
        let at = area.content(PAGE).as_ptr() as u64;
        file.set_len(PAGE + 9).unwrap();
        let way = Way::open(std::process::id() as i32).unwrap();
        for is_held in [true, false] {
            way.put(&[7; 3 * PAGE as usize], at, is_held).unwrap();
            assert_eq!(page_of(&way, at + PAGE), [7; PAGE as usize]);
        }
        assert!(is_beyond_its_file(way.pid, at + 2 * PAGE));
        assert!(!is_beyond_its_file(way.pid, at + PAGE));
        // Any other page has to go back, also one of a file that cannot be looked at.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "").unwrap();
        assert!(way.put(&[7; 3 * PAGE as usize], at, true).is_err());
        assert!(way.put(&[7; PAGE as usize], 1 << 46, true).is_err());
    }

    #[test]
    fn only_filters_that_could_end_it_are_in_the_way() {
        let has = |filters| format!("Name:\tx\nSeccomp:\t2\nSeccomp_filters:\t{filters}\n");
        let none = "Seccomp:\t0\nSeccomp_filters:\t0\n";
        let maps = "7f00-7f01 r-xp 0 00:00 1 /usr/lib/libc.so.6\n";
        let wine = "7f00-7f01 r-xp 0 00:00 1 /x/lib/wine/x86_64-unix/ntdll.so\n";
        assert!(!is_limited(none, none, maps));
        assert!(is_limited(&has(1), none, maps));
        assert!(!is_limited(&has(1), none, wine));
        // All of a container has the same one.
        assert!(!is_limited(&has(1), &has(1), maps));
        assert!(is_limited(&has(2), &has(1), maps));
    }

    #[test]
    fn huge_pages_and_what_is_there_count() {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let mut area = Mapping::new(4 * HUGE, flags, -1, 0).unwrap();
        let content = area.content(4 * HUGE);
        let at = (content.as_ptr() as u64).next_multiple_of(HUGE);
        // Safety: within the area, which only this test uses.
        unsafe { libc::madvise(at as _, 2 * HUGE as usize, libc::MADV_NOHUGEPAGE) };
        let pid = std::process::id() as i32;
        let chunk = |at| Chunk {
            pid,
            file: 0,
            size: PAGE,
            pages: vec![(at, PAGE)],
            is_of_file: false,
        };
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let chunks = vec![chunk(at), chunk(at + PAGE), chunk(at + HUGE)];
        let mut memory = Memory {
            record: Record {
                chunks,
                ..Record::default()
            },
            store: Store::new(dir.path(), PAGE).unwrap(),
            gives: Vec::new(),
            ways: vec![Way::open(pid).unwrap()],
            turn: None,
        };
        assert_eq!(memory.takes(), 3 * PAGE);
        memory.record.huge = vec![(pid, at, 2 * HUGE - PAGE)];
        assert_eq!(memory.takes(), HUGE + PAGE);
        memory.record.huge = vec![(pid, at, 2 * HUGE)];
        assert_eq!(memory.takes(), 2 * HUGE);
        // Where some of it is there, the rest comes page by page.
        let way = Way::open(pid).unwrap();
        way.put(&[7; PAGE as usize], at + PAGE, true).unwrap();
        assert_eq!(memory.takes(), HUGE + PAGE);
    }

    #[test]
    fn one_game_after_the_other() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let lock = dir.path().join("lock");
        let memory = || Memory {
            record: Record::default(),
            store: Store::new(dir.path(), PAGE).unwrap(),
            gives: Vec::new(),
            ways: Vec::new(),
            turn: Some(File::create(&lock).unwrap()),
        };
        let (one, other) = (memory(), memory());
        let turn = one.turn().unwrap();
        assert!(other.turn().err().unwrap().is::<Busy>());
        drop(turn);
        assert!(other.turn().is_ok() && one.turn().is_ok());
    }

    #[test]
    fn every_page_is_in_one_source() {
        let pieces = [(0, CHUNK + PAGE), (8 * CHUNK, PAGE), (9 * CHUNK, 2 * CHUNK)];
        let mut sources = Vec::new();
        cut(3, false, &pieces, &mut sources);
        cut(4, true, &[(PAGE, PAGE)], &mut sources);
        let mut again = Vec::new();
        for source in sources.iter().filter(|it| it.game == 3) {
            assert!(source.pages.iter().map(|it| it.1).sum::<u64>() <= CHUNK);
            source
                .pages
                .iter()
                .for_each(|it| push(&mut again, it.0, it.1));
        }
        assert_eq!(again, pieces);
        assert_eq!(sources.len(), 5);
    }

    #[test]
    fn a_record_that_cannot_be_one_of_ours_is_left_alone() {
        let is_sound = |size, pages| {
            let chunk = Chunk {
                pid: 1,
                file: 0,
                size,
                pages,
                is_of_file: false,
            };
            let record = Record {
                chunks: vec![chunk],
                ..Record::default()
            };
            record.is_sound()
        };
        assert!(is_sound(8192, vec![(0, 4096), (8192, 4096)]));
        assert!(!is_sound(8192, vec![(0, 4096)]));
        assert!(!is_sound(CHUNK * 2, vec![(0, CHUNK * 2)]));
        assert!(!is_sound(4096, vec![(0, 4096), (8192, u64::MAX)]));
    }
}
