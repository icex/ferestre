//! What is different about a game that is a Linux program. What a Windows game does with
//! its memory goes through Wine and Proton's Mesa, which are known. A Linux program can do
//! anything itself, and mostly runs in a sandbox (bubblewrap): with other names for its
//! files and devices, other process numbers and fewer rights. So more is asked before any
//! of its memory is moved, and in doubt it stays:
//!
//! - A device can have any name in a sandbox, also that of another one. It goes by what it
//!   is, and gets the name that it has here: see [`name_here`].
//! - The kernel can read files into its memory for it (io_uring), without a descriptor
//!   or a mapping that would tell: see [`is_quiet`].
//! - Its graphics driver may not be Mesa's, and may have the kernel remember buffers
//!   that nobody can ask for: see [`graphics_stay`].
//! - It may have been forbidden calls that we have it make, by a filter or because
//!   it makes no new code. They are tried before it depends on them:
//!   see [`Traced::try_calls`].

use crate::card::Entry;
use crate::memory::{areas, is_limited, Area};
use crate::process::{all_links, has_gone, is_harmless, Open};
use crate::trace::Traced;
use crate::{Program, PROC};
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeSet;
use std::io::Error;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const LIMITED: &str =
    "it is limited in what it may ask of the system (seccomp), which could end it";
const RINGS: &str =
    "it has the system read and write for it (io_uring), which could go on while it stands still";
/// What the name of Mesa's drivers for AMD cards begins with: Vulkan, and OpenGL in newer
/// and older versions.
const MESA: [&str; 4] = [
    "libvulkan_radeon",
    "libgallium",
    "radeonsi_dri",
    "radeonsi_drv",
];
/// The same for others.
const OTHERS: [&str; 5] = [
    "amdvlk",
    "libamdvlk",
    "libamdocl",
    "libhsa-runtime",
    "libamdgpu_dri",
];
/// What the kernel gives without a file, and that uses no memory of the program's.
const KNOWN: [&str; 10] = [
    "[eventfd]",
    "[eventpoll]",
    "[timerfd]",
    "[signalfd]",
    "[pidfd]",
    "[userfaultfd]",
    "[fanotify]",
    "inotify",
    "sync_file",
    "syncobj_file",
];
/// `VmFlags` of a graphics buffer that a program has mapped and done nothing else with.
/// Mapped again, it has no others.
const PLAIN: [&str; 14] = [
    "rd", "wr", "ex", "sh", "mr", "mw", "me", "ms", "pf", "io", "mm", "de", "dd", "sd",
];

/// A graphics device of this computer: the file system and number of its file, which no
/// other name changes.
pub struct Node {
    device: String,
    inode: u64,
    path: PathBuf,
}

/// Whether a process may see other files than we do.
pub fn is_apart(proc: &Path, pid: i32) -> bool {
    let space = |who: &str| std::fs::read_link(proc.join(who).join("ns/mnt")).ok();
    space(&pid.to_string()) != space("self")
}

/// As `maps` writes it.
fn device(major: u32, minor: u32) -> String {
    format!("{major:02x}:{minor:02x}")
}

pub fn nodes() -> Vec<Node> {
    let all = std::fs::read_dir("/dev/dri").into_iter().flatten();
    all.flatten()
        .filter_map(|entry| {
            let info = std::fs::metadata(entry.path()).ok()?;
            (!info.is_dir()).then(|| Node {
                device: device(libc::major(info.dev()), libc::minor(info.dev())),
                inode: info.ino(),
                path: entry.path(),
            })
        })
        .collect()
}

/// Whether a line of `maps` is a piece of one of them.
pub fn is_of_a_card(nodes: &[Node], line: &str) -> bool {
    if nodes.is_empty() {
        return false;
    }
    let mut words = line.split_whitespace().skip(3);
    let (Some(device), Some(inode)) = (words.next(), words.next()) else {
        return false;
    };
    let inode = inode.parse();
    nodes
        .iter()
        .any(|it| it.device == device && inode.as_ref() == Ok(&it.inode))
}

/// What descriptor `fd` of a process that is apart would be called here, if it is a device.
/// Else what it is called there. `None` once it is closed.
pub fn name_here(
    proc: &Path,
    nodes: &[Node],
    (pid, fd): (i32, i32),
    link: PathBuf,
) -> Option<PathBuf> {
    // A pipe, a socket and the like.
    if !link.starts_with("/") {
        return Some(link);
    }
    let path = proc.join(format!("{pid}/fd/{fd}"));
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // Safety: only numbers, for which zero is a value.
    let mut info: libc::statx = unsafe { std::mem::zeroed() };
    // Without asking a file system that needs another program or the network for an answer.
    // Safety: a path that ends, and room for the answer.
    let done = unsafe {
        let (how, what) = (libc::AT_STATX_DONT_SYNC, libc::STATX_TYPE | libc::STATX_INO);
        libc::statx(libc::AT_FDCWD, path.as_ptr(), how, what, &mut info)
    };
    if done != 0 {
        let is_closed = has_gone(&Error::last_os_error());
        return (!is_closed).then(|| "/dev/unknown".into());
    }
    let on = device(info.stx_dev_major, info.stx_dev_minor);
    let mut nodes = nodes.iter();
    if let Some(node) = nodes.find(|it| it.inode == info.stx_ino && it.device == on) {
        return Some(node.path.clone());
    }
    let kind = match u32::from(info.stx_mode) & libc::S_IFMT {
        libc::S_IFCHR => "char",
        libc::S_IFBLK => "block",
        _ => return Some(link),
    };
    let name = device_name(kind, info.stx_rdev_major, info.stx_rdev_minor);
    Some(Path::new("/dev").join(name))
}

/// What the kernel calls a device.
fn device_name(kind: &str, major: u32, minor: u32) -> String {
    // Terminals of windows, of which it has no list.
    if kind == "char" && (136..144).contains(&major) {
        return "pts/".into();
    }
    let about = std::fs::read_to_string(format!("/sys/dev/{kind}/{major}:{minor}/uevent"));
    let about = about.unwrap_or_default();
    if let Some(name) = about.lines().find_map(|it| it.strip_prefix("DEVNAME=")) {
        return name.into();
    }
    // Some drivers do not tell it, but all have a name for their number.
    let all = std::fs::read_to_string("/proc/devices").unwrap_or_default();
    let of = |line: &str| {
        let (number, name) = line.trim().split_once(' ')?;
        (number.parse() == Ok(major)).then(|| name.to_string())
    };
    let char_devices = all.split("Block devices:").next().unwrap_or_default();
    let name = char_devices.lines().filter(|_| kind == "char").find_map(of);
    name.unwrap_or_else(|| "unknown".into())
}

/// Whether a graphics device has no buffers for sure, as it may not even list them: the
/// first node of a card (`card0`), which a program has only looked at. What it was
/// not let in for it cannot have made either.
pub fn may_have_none(program: Program, buffers: &Result<Vec<Entry>>) -> bool {
    let is_refused = |error: &anyhow::Error| {
        let error = error.downcast_ref::<Error>();
        error.and_then(Error::raw_os_error) == Some(libc::EACCES)
    };
    program == Program::Linux && buffers.as_ref().is_err_and(is_refused)
}

/// The node of the same card that needs no rights: `renderD128` for `card0`.
pub fn render_node(node: &Path) -> PathBuf {
    let name = node.file_name().unwrap_or_default().to_string_lossy();
    if !name.starts_with("card") {
        return node.into();
    }
    let all = std::fs::read_dir(format!("/sys/class/drm/{name}/device/drm"));
    let mut names = all.into_iter().flatten().flatten().map(|it| it.file_name());
    let render = names.find(|it| it.to_string_lossy().starts_with("renderD"));
    render.map_or(node.into(), |it| Path::new("/dev/dri").join(it))
}

fn read(pid: i32, name: &str) -> Result<String> {
    let text = std::fs::read_to_string(Path::new(PROC).join(format!("{pid}/{name}")));
    text.with_context(|| format!("cannot look into process {pid}"))
}

/// An error if the graphics memory of a game with `open` has to stay, as far as can be
/// seen while it runs.
pub fn graphics_stay(open: &Open) -> Result<()> {
    let own = std::fs::read_to_string("/proc/self/status")?;
    let has_card = |pid: i32| open.clients.values().flatten().any(|it| it.0 == pid);
    for &pid in &open.pids {
        let maps = read(pid, "maps")?;
        ensure!(!is_limited(&read(pid, "status")?, &own, &maps), LIMITED);
        let links = all_links(Path::new(PROC), pid)?;
        let has_ring = |it: &(i32, PathBuf)| it.1.to_string_lossy().contains("[io_uring]");
        ensure!(
            !links.iter().any(has_ring) && !maps.contains("anon_inode:[io_uring]"),
            RINGS
        );
        ensure!(
            !has_card(pid) || is_mesas(&maps),
            "its graphics driver is not Mesa's, which is the only one that this was tried with"
        );
    }
    Ok(())
}

/// Whether the only driver for AMD cards in `maps` is Mesa's.
fn is_mesas(maps: &str) -> bool {
    let names: BTreeSet<&str> = maps
        .lines()
        .filter_map(|line| line.rsplit_once('/').map(|it| it.1))
        .collect();
    let has = |all: &[&str]| names.iter().any(|it| all.iter().any(|x| it.starts_with(x)));
    has(&MESA) && !has(&OTHERS)
}

/// An error if a held process has mapped its graphics memory in a way that it would not
/// have after that was mapped again.
pub fn maps_are_plain(pid: i32) -> Result<()> {
    let nodes = nodes();
    let smaps = read(pid, "smaps")?;
    for area in areas(&smaps) {
        if is_card_area(&nodes, &area) {
            let is_plain = area.flags.iter().all(|it| PLAIN.contains(&it.as_str()));
            ensure!(
                is_plain && area.flags.contains("sh"),
                "it has set up its graphics memory in a way of its own"
            );
        } else if let Some(name) = unknown_device(&nodes, &area) {
            // It could be the card by yet another name.
            bail!("it uses {name}, which may be its graphics memory");
        }
    }
    Ok(())
}

/// The name of what a program has mapped there if it is a device of which nobody has looked
/// at what it does with memory.
fn unknown_device<'a>(nodes: &[Node], area: &'a Area) -> Option<&'a str> {
    let is_device = ["io", "pf"].iter().any(|it| area.flags.contains(*it));
    let (_, name) = area.file.as_ref().filter(|_| is_device)?;
    let is_known = is_card_area(nodes, area)
        || name.starts_with("/dmabuf:")
        || name.strip_prefix("/dev/").is_some_and(is_harmless);
    (!is_known).then_some(name)
}

fn is_card_area(nodes: &[Node], area: &Area) -> bool {
    let Some((device, name)) = &area.file else {
        return false;
    };
    let mut nodes = nodes.iter();
    name.starts_with("/dev/dri/") || nodes.any(|it| it.inode == area.inode && it.device == *device)
}

/// An error if all the normal memory of a process has to stay, besides what counts for a
/// Windows game too.
pub fn memory_stays(pid: i32, is_held: bool) -> Result<()> {
    for (_, link) in all_links(Path::new(PROC), pid)? {
        let link = link.to_string_lossy();
        let Some(kind) = link.strip_prefix("anon_inode:") else {
            continue;
        };
        // One for each kind of device that lends the program's memory to another, too.
        ensure!(
            KNOWN.contains(&kind),
            "it uses {kind}, which may be using its memory"
        );
    }
    if !is_held {
        return Ok(());
    }
    // A device that it has only mapped, and closed.
    let nodes = nodes();
    for area in areas(&read(pid, "smaps")?) {
        if let Some(name) = unknown_device(&nodes, &area) {
            bail!("it uses {name}, which may be using its memory");
        }
    }
    Ok(())
}

/// An error if the kernel may be reading or writing for a held process.
pub fn is_quiet(process: &Traced) -> Result<()> {
    match process.has_used_io_uring() {
        Ok(false) => Ok(()),
        Ok(true) => bail!(RINGS),
        Err(error) => Err(error.context("the game cannot be asked what the system does for it")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_goes_by_what_it_is_and_not_by_its_name() {
        let proc = Path::new("/proc");
        let us = std::process::id() as i32;
        let file = std::fs::File::open("/dev/null").unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&file);
        let named = |link: &str| name_here(proc, &[], (us, fd), link.into());
        // Whatever a sandbox calls it.
        for link in ["/dev/null", "/dev/nvidia0", "/run/x"] {
            assert_eq!(named(link), Some("/dev/null".into()));
        }
        assert_eq!(named("socket:[5]"), Some("socket:[5]".into()));
        assert_eq!(name_here(proc, &[], (us, 9999), "/x".into()), None);
        // A graphics device by its file.
        let info = std::fs::metadata("/dev/null").unwrap();
        let node = Node {
            device: device(libc::major(info.dev()), libc::minor(info.dev())),
            inode: info.ino(),
            path: "/dev/dri/renderD128".into(),
        };
        let nodes = [node];
        let name = name_here(proc, &nodes, (us, fd), "/run/x".into());
        assert_eq!(name, Some("/dev/dri/renderD128".into()));
        let line = |inode| {
            let device = &nodes[0].device;
            format!("7f00-7f01 rw-s 00000000 {device} {inode}   /run/gpu")
        };
        assert!(is_of_a_card(&nodes, &line(info.ino())));
        assert!(!is_of_a_card(&nodes, &line(info.ino() + 1)));
        assert!(!is_of_a_card(&[], &line(info.ino())));
        // What is no device keeps its name.
        let file = std::fs::File::open("/proc/self/exe").unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&file);
        let name = name_here(proc, &nodes, (us, fd), "/dev/shm/x".into());
        assert_eq!(name, Some("/dev/shm/x".into()));
        assert_eq!(device_name("char", 136, 5), "pts/");
        assert_eq!(device_name("char", 4000, 0), "unknown");
    }

    #[test]
    fn we_are_not_apart_from_ourselves() {
        assert!(!is_apart(Path::new("/proc"), std::process::id() as i32));
        let tmp = tempfile::tempdir().unwrap();
        for (who, space) in [("self", 1), ("5", 1), ("6", 2)] {
            let ns = tmp.path().join(who).join("ns");
            std::fs::create_dir_all(&ns).unwrap();
            std::os::unix::fs::symlink(format!("mnt:[{space}]"), ns.join("mnt")).unwrap();
        }
        let are = [5, 6, 7].map(|pid| is_apart(tmp.path(), pid));
        assert_eq!(are, [false, true, true]);
    }

    #[test]
    fn only_mesas_driver_is_known() {
        let maps = |names: &[&str]| {
            let line = |it: &&str| format!("7f00-7f01 r-xp 0 00:00 1  /usr/lib/{it}\n");
            names.iter().map(line).collect::<String>()
        };
        assert!(is_mesas(&maps(&["libc.so.6", "libvulkan_radeon.so"])));
        assert!(is_mesas(&maps(&["libgallium-26.3.3.so"])));
        assert!(!is_mesas(&maps(&["libc.so.6"])));
        assert!(!is_mesas(&maps(&["amdvlk64.so"])));
        assert!(!is_mesas(&maps(&["amdvlk64.so", "libvulkan_radeon.so"])));
    }

    #[test]
    fn a_card_that_does_not_let_us_in_has_nothing_of_the_games() {
        let refused = |code| Err(anyhow::Error::from(Error::from_raw_os_error(code)).context("x"));
        assert!(may_have_none(Program::Linux, &refused(libc::EACCES)));
        assert!(!may_have_none(Program::Windows, &refused(libc::EACCES)));
        assert!(!may_have_none(Program::Linux, &refused(libc::EINVAL)));
        assert!(!may_have_none(Program::Linux, &Ok(Vec::new())));
        let render = Path::new("/dev/dri/renderD129");
        assert_eq!(render_node(render), render);
    }
}
