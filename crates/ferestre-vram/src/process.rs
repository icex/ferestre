//! What `/proc` and the control group say about a game's processes.

use crate::card::Card;
use crate::linux;
use crate::Program;
use anyhow::{bail, ensure, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Error, ErrorKind, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Every process in the control group and in those below it.
pub fn members(cgroup: &Path) -> Vec<i32> {
    let list = std::fs::read_to_string(cgroup.join("cgroup.procs")).unwrap_or_default();
    let mut all: Vec<i32> = list.lines().filter_map(|pid| pid.parse().ok()).collect();
    for entry in std::fs::read_dir(cgroup).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            all.extend(members(&entry.path()));
        }
    }
    all
}

/// Those of them that are the game's. Gamescope, which can be its parent, shows
/// the game's pictures and is frozen with it, but what it has on the card stays:
/// it is little, and shared with the desktop.
pub fn game(cgroup: &Path) -> Vec<i32> {
    let mut all = members(cgroup);
    all.retain(|pid| {
        // Its other files cannot be read where it may raise its own priority.
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        !is_gamescope(name.trim())
    });
    all
}

/// Gamescope itself, and what it starts beside the game.
fn is_gamescope(name: &str) -> bool {
    name.starts_with("gamescope") || matches!(name, "Xwayland" | "mangoapp")
}

/// Freeze the group, or let it go on, and wait until that is so.
pub fn freeze(cgroup: &Path, on: bool) -> Result<()> {
    crate::faults::pass()?;
    let value = if on { "1" } else { "0" };
    std::fs::write(cgroup.join("cgroup.freeze"), value).context("cannot freeze the game")?;
    let state = format!("frozen {value}");
    let end = Instant::now() + Duration::from_secs(5);
    while !std::fs::read_to_string(cgroup.join("cgroup.events"))?.contains(&state) {
        if Instant::now() > end {
            bail!("the game does not stand still");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

pub fn send(pid: i32, signal: i32) {
    // Safety: a plain call.
    unsafe { libc::kill(pid, signal) };
}

/// Whether it stands still, or will as soon as its control group lets it, until
/// somebody sends it `SIGCONT`.
pub fn is_stopped(pid: i32) -> bool {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let field = |name| status.lines().find_map(|line| line.strip_prefix(name));
    let waits = field("ShdPnd:").and_then(|it| u64::from_str_radix(it.trim(), 16).ok());
    waits.is_some_and(|it| it & 1 << (libc::SIGSTOP - 1) != 0)
        || field("State:").is_some_and(|it| it.trim_start().starts_with('T'))
}

/// When a process started. With its number, this is only ever one process.
pub fn started(proc: &Path, pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(proc.join(format!("{pid}/stat"))).ok()?;
    let mut fields = stat.rsplit_once(") ")?.1.split(' ');
    let state = fields.next()?;
    (state != "Z" && state != "X").then(|| fields.nth(18)?.parse().ok())?
}

/// Whether it is this person's and in no sandbox that we are not in: what is in one
/// must not get us to do what it may not.
pub fn is_beside_us(proc: &Path, pid: i32) -> bool {
    use std::os::unix::fs::MetadataExt;
    let of = |name: &str| {
        let dir = proc.join(name);
        let space = |it| std::fs::read_link(dir.join("ns").join(it)).ok();
        let owner = std::fs::metadata(&dir).ok()?.uid();
        Some((owner, space("pid")?, space("user")?))
    };
    let Some((it, us)) = of(&pid.to_string()).zip(of("self")) else {
        return false;
    };
    // A test can only trace what is in a user namespace of its own.
    (it.0, it.1) == (us.0, us.1) && (it.2 == us.2 || crate::faults::may_all_trace())
}

/// Bytes, by its name in a file of the kernel's with one in each line.
fn field(text: &str, name: &str) -> Option<u64> {
    let mut lines = text.lines();
    let kib = lines.find_map(|line| line.strip_prefix(name)?.split_whitespace().next())?;
    Some(kib.parse::<u64>().ok()? << 10)
}

fn of_computer(name: &str) -> u64 {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    field(&text, name).unwrap_or(0)
}

/// The computer's memory that can still be had.
pub fn available() -> u64 {
    of_computer("MemAvailable:")
}

/// All of the computer's memory.
pub fn total() -> u64 {
    of_computer("MemTotal:")
}

/// The memory that a process has for itself, also what of it is swapped.
pub fn own_memory(proc: &Path, pid: i32) -> u64 {
    let text = std::fs::read_to_string(proc.join(format!("{pid}/status"))).unwrap_or_default();
    let of = |name| field(&text, name).unwrap_or(0);
    of("RssAnon:") + of("VmSwap:")
}

/// What is free of the swap on a disk, in a `/proc/swaps`. The kernel fills the swap
/// with the highest priority first. If that is compressed memory (zram), it takes
/// memory itself, up to as much as it is given, and nothing after it counts either.
pub fn free_swap(swaps: &str) -> u64 {
    let of = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [name, _, size, used, priority] = words[..] else {
            return None;
        };
        let free = size.parse::<u64>().ok()?.checked_sub(used.parse().ok()?)?;
        let priority: i64 = priority.parse().ok()?;
        Some((-priority, !name.starts_with("/dev/zram"), free << 10))
    };
    let mut all: Vec<_> = swaps.lines().skip(1).filter_map(of).collect();
    all.sort_unstable();
    let on_disk = all.iter().take_while(|it| it.1 || it.2 == 0);
    on_disk.map(|it| it.2).sum()
}

/// What the control group and those above it may still take.
pub fn allowed(cgroup: &Path) -> u64 {
    let number = |dir: &Path, name| {
        let text = std::fs::read_to_string(dir.join(name)).ok()?;
        text.trim().parse::<u64>().ok()
    };
    let left = |dir: &Path| {
        let most = number(dir, "memory.max")?;
        Some(most.saturating_sub(number(dir, "memory.current")?))
    };
    cgroup
        .ancestors()
        .filter_map(left)
        .min()
        .unwrap_or(u64::MAX)
}

/// A hold on process `pid`, whoever gets its number after it.
pub fn handle(pid: i32) -> Result<OwnedFd> {
    // Safety: the call only takes numbers, and gives a new descriptor.
    unsafe {
        let process = libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32;
        if process < 0 {
            return Err(Error::last_os_error()).context("the process has ended");
        }
        Ok(OwnedFd::from_raw_fd(process))
    }
}

/// Descriptor `fd` of process `pid`, as one of our own.
pub fn borrow(pid: i32, fd: i32) -> Result<OwnedFd> {
    crate::faults::pass()?;
    let process = handle(pid)?;
    // Safety: as above.
    unsafe {
        let ours = libc::syscall(libc::SYS_pidfd_getfd, process.as_raw_fd(), fd, 0) as i32;
        if ours < 0 {
            let error = Error::last_os_error();
            return Err(error).context("the system does not let us reach the game's graphics");
        }
        Ok(OwnedFd::from_raw_fd(ours))
    }
}

/// The graphics devices that a process, or several, have open.
#[derive(Debug, Default)]
pub struct Open {
    /// For each, by the kernel's number for it: the process and descriptor.
    pub clients: BTreeMap<u64, Vec<(i32, i32)>>,
    /// The device to open for one of the same card.
    pub node: PathBuf,
    /// All that are to be stopped: also those that only have some of it mapped.
    pub pids: BTreeSet<i32>,
}

const NOTHING: &str = "it has nothing on an AMD graphics card";

/// Whether [`open`] found no graphics device.
pub fn has_nothing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<&str>() == Some(&NOTHING)
}

/// Look through the processes of a game. The error says why its graphics
/// memory cannot be moved.
pub fn open(proc: &Path, game: &[i32]) -> Result<Open> {
    let found = open_any(proc, game)?;
    if found.clients.is_empty() {
        bail!(NOTHING);
    }
    Ok(found)
}

/// Whether two descriptors of process `pid` are the same open file.
pub fn are_same(pid: i32, one: i32, other: i32) -> Result<bool> {
    const FILE: i32 = 0;
    // Safety: no pointers.
    match unsafe { libc::syscall(libc::SYS_kcmp, pid, pid, FILE, one as u64, other as u64) } {
        -1 => {
            let error = std::io::Error::last_os_error();
            // One of them is closed.
            if error.raw_os_error() == Some(libc::EBADF) {
                return Ok(false);
            }
            Err(error).context("this kernel does not tell which open files are the same")
        }
        order => Ok(order == 0),
    }
}

/// As [`open`], also for a game that has none.
pub fn open_any(proc: &Path, game: &[i32]) -> Result<Open> {
    let mut found = Open::default();
    let mut card = String::new();
    for &pid in game {
        for (fd, link) in links(proc, pid)? {
            let name = link.to_string_lossy();
            if name.starts_with("/dev/nvidia") {
                bail!("it uses an NVIDIA card, where this is not possible yet");
            }
            if name == "/dev/kfd" {
                bail!("it calculates with the card (ROCm), where this is not possible yet");
            }
            let Some(info) = info(proc, pid, fd, &link) else {
                continue;
            };
            // What a program only looked at, to choose a card, does not count.
            if info.driver != "amdgpu" {
                if info.holds {
                    bail!(
                        "it uses a graphics card with the driver \"{}\"",
                        info.driver
                    );
                }
                continue;
            }
            if info.has_video {
                bail!("it has used the card for video, which has not been tried enough");
            }
            if info.holds {
                if !card.is_empty() && card != info.card {
                    bail!("it uses two graphics cards");
                }
                card = info.card;
            }
            found.node = link;
            found.pids.insert(pid);
            found
                .clients
                .entry(info.client)
                .or_default()
                .push((pid, fd));
        }
        if !cpu_maps(proc, pid)?.is_empty() {
            found.pids.insert(pid);
        }
    }
    found
        .pids
        .iter()
        .try_for_each(|pid| is_64_bit(proc, *pid))?;
    Ok(found)
}

/// An error for a 32-bit program.
pub fn is_64_bit(proc: &Path, pid: i32) -> Result<()> {
    let mut head = [0; 5];
    let program = std::fs::File::open(proc.join(format!("{pid}/exe")));
    match program.and_then(|mut file| file.read_exact(&mut head)) {
        Err(error) if has_gone(&error) => return Ok(()),
        read => read.context("cannot read the game's program")?,
    }
    ensure!(head[4] == 2, "it is a 32-bit program");
    Ok(())
}

/// Devices that take what a program gives them in the call, and keep no hold on
/// its memory after that.
const HARMLESS: [&str; 13] = [
    "null", "zero", "full", "random", "urandom", "tty", "ptmx", "pts/", "shm/", "ntsync", "snd/",
    "input/", "hidraw",
];

/// Whether that is so of a device, from its name below `/dev`.
pub fn is_harmless(device: &str) -> bool {
    HARMLESS.iter().any(|it| device.starts_with(it))
}

/// Makes graphics buffers of memory: see [`shares_only_files`].
const UDMABUF: &str = "/dev/udmabuf";

/// Whether descriptor `fd` of process `pid` is the kernel's `udmabuf`, with which Mesa's
/// software driver shares its pictures. Where that is installed each game that uses Vulkan has
/// it open, for Vulkan asks each driver, and so has what such a program starts.
///
/// It never uses a program's own memory. In all of Linux from 6.0 to 7.4
/// (`drivers/dma-buf/udmabuf.c`) all that can be done with it is to name a memfd, never
/// an address, and it holds pages of that file, for as long as the buffer is there. What a
/// program has written to a private mapping of the same file are copies, which are
/// not the file's, whether they were made before or after the buffer. Only those are
/// moved, and pages of a file stay (`OF_A_FILE` in [`crate::memory`]).
///
/// The name alone says little: other drivers have made a `/dev/udmabuf0`, and a sandbox
/// can call anything so. So it has to be the same file as here, and that has to be the
/// device which the kernel itself calls so.
fn shares_only_files(proc: &Path, pid: i32, fd: i32) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let of = |path: &Path| {
        let info = std::fs::metadata(path).ok()?;
        let is_device = info.file_type().is_char_device();
        is_device.then(|| (info.dev(), info.ino(), info.rdev()))
    };
    let Some(ours) = of(Path::new(UDMABUF)) else {
        return false;
    };
    let (major, minor) = (libc::major(ours.2), libc::minor(ours.2));
    let device = std::fs::read_link(format!("/sys/dev/char/{major}:{minor}"));
    device.is_ok_and(|it| it.ends_with("devices/virtual/misc/udmabuf"))
        && of(&proc.join(format!("{pid}/fd/{fd}"))) == Some(ours)
}

/// An error if process `pid` has lent, or may have lent, normal memory to a device
/// or to the kernel, which use it without asking the program.
///
/// Its graphics buffers are only looked at once it `is_held`. A game that runs lets
/// go of some between two questions. And each question through a device that another
/// program has used since the last one waits for all of the computer's processors
/// (Linux: `drm_file_update_pid`), and so does the game's next: with one for each
/// buffer it went on for two seconds, and a game can have thousands.
pub fn lends_nothing(proc: &Path, pid: i32, is_held: bool, program: Program) -> Result<()> {
    for (fd, link) in all_links(proc, pid)? {
        let name = link.to_string_lossy();
        ensure!(
            !name.contains("io_uring"),
            "the system may still be reading files into its memory"
        );
        let Some(device) = name.strip_prefix("/dev/") else {
            continue;
        };
        ensure!(
            !device.starts_with("nvidia"),
            "NVIDIA's driver does not say which of it the card uses"
        );
        if is_harmless(device) || name == UDMABUF && shares_only_files(proc, pid, fd) {
            continue;
        }
        ensure!(
            device.starts_with("dri/"),
            "it uses {name}, which may be using its memory"
        );
        let info = info(proc, pid, fd, &link).context("its graphics driver says nothing")?;
        if info.driver == "amdgpu" {
            let card = match is_held {
                true => Card::of(borrow(pid, fd)?),
                // Only to see whether this system tells.
                false => Card::open(&link)?,
            };
            let all = card.buffers();
            if linux::may_have_none(program, &all) {
                continue;
            }
            let all = all.context("this system does not say which of it the graphics card uses")?;
            ensure!(
                !all.iter().any(|it| card.is_lent(it)),
                "it has lent some of it to the graphics card"
            );
        } else {
            // A program looks at each card to choose one.
            ensure!(
                !info.holds,
                "the graphics driver \"{}\" does not say which of it the card uses",
                info.driver
            );
        }
    }
    Ok(())
}

/// Those of `pids` that can be held with the game. One that gives others their
/// files, as the client does with a Store game's, must go on until they stand
/// still: they may be waiting for it.
pub fn without_file_servers(proc: &Path, mut pids: Vec<i32>) -> Vec<i32> {
    let serves = |pid: i32| {
        // One that we cannot look into is not touched either.
        all_links(proc, pid).map_or(true, |all| {
            all.iter().any(|(_, link)| link == Path::new("/dev/fuse"))
        })
    };
    pids.retain(|pid| !serves(*pid));
    pids
}

/// Whether a process that is not the game's has one of `open`'s devices too.
pub fn is_open_elsewhere(proc: &Path, game: &[i32], open: &Open) -> bool {
    let all = std::fs::read_dir(proc).into_iter().flatten().flatten();
    all.filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| !game.contains(pid) && *pid != std::process::id() as i32)
        .any(|pid| {
            // Another person's processes cannot be looked into.
            links(proc, pid)
                .unwrap_or_default()
                .iter()
                .any(|(fd, link)| {
                    info(proc, pid, *fd, link)
                        .is_some_and(|it| open.clients.contains_key(&it.client))
                })
        })
}

/// The kernel's number for the graphics device that a process has as `fd`.
pub fn client(proc: &Path, (pid, fd): (i32, i32)) -> Option<u64> {
    let info = std::fs::read_to_string(proc.join(format!("{pid}/fdinfo/{fd}"))).ok()?;
    let mut lines = info.lines();
    let number = lines.find_map(|line| line.strip_prefix("drm-client-id:"))?;
    number.trim().parse().ok()
}

/// Which of these processes has graphics device `number`, and as what.
pub fn who_has(proc: &Path, pids: &[i32], number: u64) -> Option<(i32, i32)> {
    pids.iter().find_map(|&pid| {
        let links = links(proc, pid).unwrap_or_default();
        let mut own = links.iter().map(|(fd, _)| (pid, *fd));
        own.find(|it| client(proc, *it) == Some(number))
    })
}

/// Whether a file in `/proc` could not be read because its process has ended.
pub fn has_gone(error: &Error) -> bool {
    error.kind() == ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// The devices among a process's descriptors.
fn links(proc: &Path, pid: i32) -> Result<Vec<(i32, PathBuf)>> {
    let mut all = all_links(proc, pid)?;
    all.retain(|(_, link)| link.starts_with("/dev"));
    Ok(all)
}

/// All that a process has open. A device has the name that it has here: see [`crate::linux`].
pub fn all_links(proc: &Path, pid: i32) -> Result<Vec<(i32, PathBuf)>> {
    let dir = match std::fs::read_dir(proc.join(format!("{pid}/fd"))) {
        Err(error) if has_gone(&error) => return Ok(Vec::new()),
        dir => dir.with_context(|| format!("cannot look into process {pid}"))?,
    };
    let nodes = linux::is_apart(proc, pid).then(linux::nodes);
    Ok(dir
        .flatten()
        .filter_map(|entry| {
            let link = std::fs::read_link(entry.path()).ok()?;
            let fd = entry.file_name().to_str()?.parse().ok()?;
            let link = match &nodes {
                Some(nodes) => linux::name_here(proc, nodes, (pid, fd), link)?,
                None => link,
            };
            Some((fd, link))
        })
        .collect())
}

struct Info {
    driver: String,
    card: String,
    client: u64,
    holds: bool,
    /// Whether it has had the card decode or encode video.
    has_video: bool,
}

fn info(proc: &Path, pid: i32, fd: i32, link: &Path) -> Option<Info> {
    if !link.starts_with("/dev/dri") {
        return None;
    }
    let text = std::fs::read_to_string(proc.join(format!("{pid}/fdinfo/{fd}"))).ok()?;
    let fields = || text.lines().filter_map(|line| line.split_once(':'));
    let field = |name| {
        fields()
            .find(|(key, _)| *key == name)
            .map(|(_, it)| it.trim())
    };
    let is_more_than_zero =
        |value: &str| value.split_whitespace().next().is_some_and(|it| it != "0");
    Some(Info {
        driver: field("drm-driver")?.to_string(),
        card: field("drm-pdev").unwrap_or_default().to_string(),
        client: field("drm-client-id")?.parse().ok()?,
        holds: fields()
            .filter(|(key, _)| {
                let kinds = ["drm-total-", "drm-resident-", "drm-memory-"];
                kinds.iter().any(|kind| key.starts_with(kind))
            })
            .any(|(_, value)| is_more_than_zero(value)),
        has_video: fields()
            .filter(|(key, _)| {
                let engines = ["drm-engine-dec", "drm-engine-enc", "drm-engine-jpeg"];
                engines.iter().any(|engine| key.starts_with(engine))
            })
            .any(|(_, value)| is_more_than_zero(value)),
    })
}

/// A piece of a graphics device that a process has mapped.
#[derive(Debug, PartialEq)]
pub struct CpuMap {
    pub addr: u64,
    pub size: u64,
    pub offset: u64,
    /// As `mmap` takes it.
    pub access: i32,
}

pub fn cpu_maps(proc: &Path, pid: i32) -> Result<Vec<CpuMap>> {
    let maps = match std::fs::read_to_string(proc.join(format!("{pid}/maps"))) {
        Err(error) if has_gone(&error) => return Ok(Vec::new()),
        maps => maps.with_context(|| format!("cannot look into process {pid}"))?,
    };
    // Where the card has another name, by what file it is.
    let nodes = match linux::is_apart(proc, pid) {
        true => linux::nodes(),
        false => Vec::new(),
    };
    maps.lines()
        .filter(|line| line.contains(" /dev/dri/") || linux::is_of_a_card(&nodes, line))
        .map(|line| {
            let mut words = line.split_whitespace();
            let mut word = || words.next().context("a line of maps is too short");
            let (from, to) = word()?.split_once('-').context("a mapping has no end")?;
            let access = word()?.as_bytes();
            let allows = |at: usize, what| if access[at] == b'-' { 0 } else { what };
            let number = |text| u64::from_str_radix(text, 16);
            Ok(CpuMap {
                addr: number(from)?,
                size: number(to)? - number(from)?,
                access: allows(0, libc::PROT_READ)
                    | allows(1, libc::PROT_WRITE)
                    | allows(2, libc::PROT_EXEC),
                offset: number(word()?)?,
            })
        })
        .collect()
}

/// The name of the driver of a device in `/dev/dri`.
pub fn driver(node: &Path) -> Option<String> {
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .open(node)
        .ok()?;
    let fd = std::os::fd::AsRawFd::as_raw_fd(&file);
    let me = std::process::id() as i32;
    Some(info(Path::new("/proc"), me, fd, node)?.driver)
}

/// The number that a process has in its own room, which it keeps over a restart.
pub fn inner(proc: &Path, pid: i32) -> Option<i32> {
    let status = std::fs::read_to_string(proc.join(format!("{pid}/status"))).ok()?;
    let all = status.lines().find_map(|it| it.strip_prefix("NSpid:"))?;
    all.split_whitespace().next_back()?.parse().ok()
}

/// How far the clock of a process is ahead of the computer's, in nanoseconds.
pub fn clock_ahead(proc: &Path, pid: i32) -> i64 {
    let text = std::fs::read_to_string(proc.join(format!("{pid}/timens_offsets")));
    // Without that file every clock is the computer's.
    let text = text.unwrap_or_default();
    let line = text.lines().find_map(|it| it.strip_prefix("monotonic"));
    let mut numbers = line.into_iter().flat_map(str::split_whitespace);
    let mut number = || {
        numbers
            .next()
            .and_then(|it| it.parse::<i64>().ok())
            .unwrap_or(0)
    };
    number() * 1_000_000_000 + number()
}

/// The descriptors of a process for graphics devices of other drivers, which it only
/// looked at to choose a card ([`open`] refuses all else): by the kernel's number.
pub fn only_looked_at(proc: &Path, pid: i32) -> Result<BTreeMap<u64, (PathBuf, Vec<i32>)>> {
    let mut all: BTreeMap<u64, (PathBuf, Vec<i32>)> = BTreeMap::new();
    for (fd, link) in links(proc, pid)? {
        if !link.starts_with("/dev/dri") {
            continue;
        }
        let info = info(proc, pid, fd, &link).context("a graphics driver says nothing")?;
        if info.driver != "amdgpu" {
            let it = all.entry(info.client).or_default();
            it.0 = link;
            it.1.push(fd);
        }
    }
    Ok(all)
}

/// All that `above` has started, and what those have started.
pub fn descendants(proc: &Path, above: i32) -> Vec<i32> {
    let mut parents = Vec::new();
    for entry in std::fs::read_dir(proc).into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|it| it.parse::<i32>().ok())
        else {
            continue;
        };
        let stat = std::fs::read_to_string(proc.join(format!("{pid}/stat"))).unwrap_or_default();
        let mut fields = stat.rsplit_once(") ").map_or("", |it| it.1).split(' ');
        if let (Some(state), Some(parent)) = (fields.next(), fields.next()) {
            if state != "Z" && state != "X" {
                parents.push((pid, parent.parse::<i32>().unwrap_or(0)));
            }
        }
    }
    let mut all = Vec::new();
    let mut next = vec![above];
    while let Some(parent) = next.pop() {
        let children = parents.iter().filter(|it| it.1 == parent).map(|it| it.0);
        let children: Vec<_> = children.collect();
        all.extend(&children);
        next.extend(children);
    }
    all
}

/// The flags that a descriptor was opened with.
pub fn flags(proc: &Path, pid: i32, fd: i32) -> Result<i32> {
    let info = std::fs::read_to_string(proc.join(format!("{pid}/fdinfo/{fd}")))?;
    flags_in(&info)
}

/// The same, out of what the kernel says of it.
pub fn flags_in(info: &str) -> Result<i32> {
    let flags = info.lines().find_map(|line| line.strip_prefix("flags:"));
    let flags = flags.context("a descriptor without flags")?;
    Ok(i32::from_str_radix(flags.trim(), 8)?)
}

/// What a process has open besides files, for a look: its link by number.
pub fn open_links(proc: &Path, pid: i32) -> Result<Vec<(i32, PathBuf)>> {
    all_links(proc, pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process with one descriptor for each device, in a stand-in `/proc`.
    fn process(proc: &Path, pid: i32, class: u8, devices: &[(&str, &str)]) {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir_all(dir.join("fd")).unwrap();
        std::fs::create_dir_all(dir.join("fdinfo")).unwrap();
        std::fs::write(dir.join("exe"), [0x7f, b'E', b'L', b'F', class, 1]).unwrap();
        std::fs::write(dir.join("maps"), "1000-2000 rw-p 00000000 00:00 0\n").unwrap();
        for (fd, (link, info)) in devices.iter().enumerate() {
            std::os::unix::fs::symlink(link, dir.join(format!("fd/{fd}"))).unwrap();
            std::fs::write(dir.join(format!("fdinfo/{fd}")), info).unwrap();
        }
    }

    fn device(driver: &str, client: u64, card: &str, held: u64) -> String {
        format!(
            "drm-driver:\t{driver}\ndrm-client-id:\t{client}\ndrm-pdev:\t{card}\n\
             drm-total-vram:\t{held} KiB\ndrm-shared-vram:\t0\n"
        )
    }

    const NODE: &str = "/dev/dri/renderD128";

    #[test]
    fn a_program_in_a_sandbox_is_not_beside_us() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        for (name, pid, user) in [("self", 1, 1), ("5", 1, 1), ("6", 2, 1), ("7", 1, 2)] {
            let ns = tmp.path().join(name).join("ns");
            std::fs::create_dir_all(&ns).unwrap();
            symlink(format!("pid:[{pid}]"), ns.join("pid")).unwrap();
            symlink(format!("user:[{user}]"), ns.join("user")).unwrap();
        }
        let are = [5, 6, 7, 8].map(|pid| is_beside_us(tmp.path(), pid));
        assert_eq!(are, [true, false, false, false]);
        assert!(is_beside_us(Path::new("/proc"), std::process::id() as i32));
    }

    #[test]
    fn a_program_that_was_told_to_stand_still_is_seen() {
        let sleep = std::process::Command::new("sleep").arg("100").spawn();
        let mut sleep = sleep.unwrap();
        let pid = sleep.id() as i32;
        assert!(!is_stopped(pid) && !is_stopped(-1));
        for (signal, stops) in [(libc::SIGSTOP, true), (libc::SIGCONT, false)] {
            send(pid, signal);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while is_stopped(pid) != stops {
                assert!(std::time::Instant::now() < end);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        sleep.kill().unwrap();
        sleep.wait().unwrap();
    }

    #[test]
    fn udmabuf_goes_by_what_it_is_and_not_by_its_name() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let fds = tmp.path().join("10/fd");
        std::fs::create_dir_all(&fds).unwrap();
        // What the descriptor leads to, not what it says, as with those in `/proc`.
        for (fd, device) in [("0", UDMABUF), ("1", "/dev/null"), ("2", "/proc/version")] {
            symlink(device, fds.join(fd)).unwrap();
        }
        let is = |fd| shares_only_files(tmp.path(), 10, fd);
        // Whether this computer has it.
        let is_there = Path::new("/sys/class/misc/udmabuf").exists();
        assert_eq!(is(0), is_there && Path::new(UDMABUF).exists());
        assert!(!is(1) && !is(2) && !is(3));
        assert!(!is_harmless("udmabuf") && !is_harmless("udmabuf0"));
    }

    #[test]
    fn what_may_use_its_memory_is_refused() {
        for name in ["udmabuf0", "udmabuf-x", "vhost-net", "infiniband/uverbs0"] {
            let tmp = tempfile::tempdir().unwrap();
            process(tmp.path(), 10, 2, &[(&format!("/dev/{name}"), "")]);
            for program in [Program::Windows, Program::Linux] {
                let error = lends_nothing(tmp.path(), 10, true, program).unwrap_err();
                assert!(error.to_string().contains(name), "{error}");
            }
        }
    }

    #[test]
    fn a_device_is_found_where_it_is_open() {
        let tmp = tempfile::tempdir().unwrap();
        let (one, two) = (device("amdgpu", 7, "a", 5), device("amdgpu", 8, "a", 5));
        process(tmp.path(), 10, 2, &[("/dev/null", ""), (NODE, &one)]);
        process(tmp.path(), 11, 2, &[(NODE, &two), (NODE, &one)]);
        assert_eq!(client(tmp.path(), (10, 1)), Some(7));
        assert_eq!(client(tmp.path(), (10, 0)), None);
        assert_eq!(client(tmp.path(), (12, 0)), None);
        assert_eq!(who_has(tmp.path(), &[12, 10, 11], 7), Some((10, 1)));
        assert_eq!(who_has(tmp.path(), &[10, 11], 8), Some((11, 0)));
        assert_eq!(who_has(tmp.path(), &[10, 11], 9), None);
    }

    fn refusal(class: u8, devices: &[(&str, &str)]) -> String {
        let tmp = tempfile::tempdir().unwrap();
        process(tmp.path(), 10, class, devices);
        match open(tmp.path(), &[10]) {
            Ok(_) => String::new(),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn only_a_64_bit_game_on_one_amd_card_is_taken() {
        let game = device("amdgpu", 7, "03", 100);
        let other = device("amdgpu", 8, "0a", 100);
        let looked_at = device("amdgpu", 8, "0a", 0);
        let intel = device("i915", 9, "02", 5);
        let idle_intel = device("i915", 9, "02", 0);
        let draws = game.clone() + "drm-engine-gfx:\t5 ns\ndrm-engine-dec:\t0 ns\n";
        let decodes = game.clone() + "drm-engine-enc_1:\t5 ns\n";
        assert_eq!(refusal(2, &[(NODE, &game)]), "");
        assert_eq!(refusal(2, &[(NODE, &draws)]), "");
        assert!(refusal(2, &[(NODE, &decodes)]).contains("video"));
        assert_eq!(
            refusal(2, &[(NODE, &game), (NODE, &looked_at), (NODE, &idle_intel)]),
            ""
        );
        assert!(refusal(1, &[(NODE, &game)]).contains("32-bit"));
        assert!(refusal(2, &[(NODE, &game), (NODE, &other)]).contains("two graphics cards"));
        assert!(refusal(2, &[(NODE, &game), (NODE, &intel)]).contains("i915"));
        assert!(refusal(2, &[(NODE, &intel)]).contains("i915"));
        assert!(refusal(2, &[(NODE, &idle_intel)]).contains("nothing on an AMD"));
        assert!(refusal(2, &[(NODE, &game), ("/dev/nvidiactl", "")]).contains("NVIDIA"));
        assert!(refusal(2, &[(NODE, &game), ("/dev/kfd", "")]).contains("ROCm"));
        assert!(refusal(2, &[]).contains("nothing on an AMD"));
    }

    #[test]
    fn only_swap_that_takes_no_memory_counts() {
        let head = "Filename\tType\tSize\tUsed\tPriority\n";
        let zram = "/dev/zram0  partition\t4096\t1024\t100\n";
        let full = "/dev/zram0  partition\t4096\t4096\t100\n";
        let disk = "/swap/swapfile  file\t8192\t1024\t10\n";
        let first = "/dev/sda2  partition\t2048\t0\t200\n";
        let free = |lines: &[&str]| free_swap(&format!("{head}{}", lines.concat())) >> 10;
        assert_eq!(free(&[disk]), 7168);
        assert_eq!(free(&[zram]), 0);
        assert_eq!(free(&[zram, disk]), 0);
        assert_eq!(free(&[disk, full]), 7168);
        assert_eq!(free(&[zram, disk, first]), 2048);
        assert_eq!(free(&[]) + free_swap(""), 0);
    }

    #[test]
    fn gamescope_is_not_the_game() {
        assert!(["gamescope-wl", "gamescopereaper", "Xwayland", "mangoapp"]
            .into_iter()
            .all(is_gamescope));
        assert!(!is_gamescope("Game.exe"));
    }

    #[test]
    fn a_device_is_found_in_every_process_that_has_it() {
        let tmp = tempfile::tempdir().unwrap();
        let info = device("amdgpu", 7, "03", 100);
        process(tmp.path(), 10, 2, &[(NODE, &info), (NODE, &info)]);
        process(tmp.path(), 11, 2, &[(NODE, &info)]);
        process(tmp.path(), 12, 1, &[]);
        let found = open(tmp.path(), &[10, 12, 13]).unwrap();
        assert_eq!(found.clients[&7].len(), 2);
        assert_eq!(found.pids.iter().copied().collect::<Vec<_>>(), [10]);
        assert!(is_open_elsewhere(tmp.path(), &[10, 12], &found));
        assert!(!is_open_elsewhere(tmp.path(), &[10, 11, 12], &found));
    }

    #[test]
    fn mapped_pieces_of_the_card_are_read() {
        let tmp = tempfile::tempdir().unwrap();
        process(tmp.path(), 10, 2, &[]);
        let maps = "7f0000000000-7f0000002000 rw-s 100200000 00:06 519   /dev/dri/renderD128\n\
                    7f0000004000-7f0000005000 r--p 00000000 00:06 9   /usr/lib/libdrm.so\n";
        std::fs::write(tmp.path().join("10/maps"), maps).unwrap();
        let map = CpuMap {
            addr: 0x7f00_0000_0000,
            size: 0x2000,
            offset: 0x1_0020_0000,
            access: libc::PROT_READ | libc::PROT_WRITE,
        };
        assert_eq!(cpu_maps(tmp.path(), 10).unwrap(), [map]);
    }

    #[test]
    fn copies_of_a_descriptor_are_known_from_other_files() {
        let me = std::process::id() as i32;
        let file = || std::fs::File::open("/dev/null").unwrap();
        let (one, other) = (file(), file());
        let copy = one.try_clone().unwrap();
        let same = |it: &std::fs::File| are_same(me, one.as_raw_fd(), it.as_raw_fd()).unwrap();
        assert!(same(&copy) && !same(&other));
        assert!(!are_same(me, one.as_raw_fd(), 1 << 20).unwrap());
    }

    #[test]
    fn a_process_that_has_ended_has_no_start() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("10")).unwrap();
        let stat = |state| format!("10 (a) b) {state} 1 {} 4242 9\n", "0 ".repeat(17).trim());
        let write = |state| std::fs::write(tmp.path().join("10/stat"), stat(state)).unwrap();
        write("S");
        assert_eq!(started(tmp.path(), 10), Some(4242));
        write("Z");
        assert_eq!(started(tmp.path(), 10), None);
        assert!(started(Path::new("/proc"), std::process::id() as i32).is_some());
    }
}
