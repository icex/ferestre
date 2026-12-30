//! What a game has open, seen from inside its room.

use crate::room::{own, OWN};
use crate::sys::done;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where drivers for Vulkan and OpenGL are named, for programs of either size.
const DRIVERS: [&str; 4] = [
    "/usr/share/vulkan/icd.d",
    "/etc/vulkan/icd.d",
    "/usr/share/glvnd/egl_vendor.d",
    "/usr/share/vulkan/implicit_layer.d",
];
const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Survey {
    /// The root of the game's tree, and the largest number in the room.
    pub root: i32,
    pub last: i32,
    /// Processes that are not in that tree.
    pub strays: Vec<String>,
    /// Bytes of its own memory.
    pub memory: u64,
    /// Files outside the room's own, and whether they are open for writing.
    pub files: BTreeMap<PathBuf, bool>,
    /// Files that it may open yet: what its libraries and the drivers need.
    pub later: BTreeSet<PathBuf>,
    /// The devices of graphics cards that are open.
    pub card: BTreeSet<PathBuf>,
    /// The programs outside the room that it is connected to, by their sockets.
    pub outside: BTreeSet<String>,
    /// The Wayland sockets that its programs were told of, whatever their names.
    #[serde(default)]
    pub displays: BTreeSet<PathBuf>,
    pub controllers: BTreeSet<String>,
    /// One of its programs is of the 32-bit kind. (Not a Windows program, which Wine runs in a
    /// 64-bit one.)
    #[serde(default)]
    pub is_32_bit: bool,
}

impl Survey {
    /// The desktop's sockets among [`Survey::outside`].
    pub fn windows(&self) -> impl Iterator<Item = &String> {
        self.outside
            .iter()
            .filter(|name| is_desktop(name) || self.displays.contains(Path::new(name)))
    }
}

fn is_desktop(name: &str) -> bool {
    let last = name.rsplit('/').next().unwrap_or_default();
    name.contains(".X11-unix/X")
        || ((last.starts_with("wayland-") || last.starts_with("gamescope-"))
            && !last.ends_with(".lock"))
}

/// Look at every process of this room. Libraries in `libraries` count as if they
/// were open.
pub fn survey(libraries: &[PathBuf]) -> Result<Survey> {
    let mut it = Survey::default();
    let mut parents = BTreeMap::new();
    for entry in std::fs::read_dir("/proc")?.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
            continue;
        };
        it.last = it.last.max(pid);
        let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        let mut words = stat.rsplit(") ").next().unwrap_or_default().split(' ');
        let state = words.next().unwrap_or("X");
        let parent: i32 = words.next().and_then(|it| it.parse().ok()).unwrap_or(0);
        let exe = std::fs::read_link(entry.path().join("exe")).unwrap_or_default();
        if parent == 1 && exe == own("program") {
            it.root = pid;
        }
        if !matches!(state, "X" | "Z") {
            parents.insert(pid, parent);
        }
    }
    let is_below = |mut pid: i32| {
        while pid > 1 && pid != it.root {
            pid = parents.get(&pid).copied().unwrap_or(0);
        }
        pid == it.root
    };
    let me = std::process::id() as i32;
    let (tree, others): (Vec<i32>, Vec<i32>) = parents
        .keys()
        .filter(|pid| **pid != 1 && **pid != me)
        .partition(|pid| is_below(**pid));
    for pid in others {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        it.strays.push(name.trim().to_string());
    }
    for pid in tree {
        look_at(pid, &mut it).with_context(|| format!("looking at process {pid}"))?;
    }
    let mut later = libraries.to_vec();
    later.extend(drivers());
    it.later = needed(&later);
    it.later.insert("/etc/ld.so.cache".into());
    Ok(it)
}

fn look_at(pid: i32, it: &mut Survey) -> Result<()> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let rollup = std::fs::read_to_string(proc.join("smaps_rollup")).unwrap_or_default();
    for line in rollup.lines() {
        let mut words = line.split_ascii_whitespace();
        if matches!(words.next(), Some("Pss:" | "SwapPss:")) {
            let kb: u64 = words.next().and_then(|it| it.parse().ok()).unwrap_or(0);
            it.memory += kb << 10;
        }
    }
    for line in std::fs::read_to_string(proc.join("maps"))?.lines() {
        if let Some(at) = line.find('/') {
            note(Path::new(&line[at..]), writes_through(line), it);
        }
    }
    it.is_32_bit |= is_32_bit(&proc.join("exe"));
    let told = std::fs::read(proc.join("environ")).unwrap_or_default();
    it.displays.extend(displays(&told));
    let process = pidfd(pid)?;
    for entry in std::fs::read_dir(proc.join("fd"))?.flatten() {
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let number: i32 = entry.file_name().to_string_lossy().parse()?;
        if target.to_string_lossy().starts_with("socket:") {
            it.outside.extend(outside(&process, number));
        } else if target.starts_with("/") {
            let info = std::fs::read_to_string(proc.join(format!("fdinfo/{number}")));
            let info = info.unwrap_or_default();
            let flags = info.lines().find_map(|line| line.strip_prefix("flags:"));
            let flags = flags.and_then(|it| i32::from_str_radix(it.trim(), 8).ok());
            let writes = flags.unwrap_or(0) & libc::O_ACCMODE != libc::O_RDONLY;
            note(&target, writes, it);
            if target.starts_with("/dev/input") {
                it.controllers.extend(controller(&target));
            }
        }
    }
    Ok(())
}

/// Whether what a program writes there, by this line of `maps`, goes to the file.
fn writes_through(line: &str) -> bool {
    let rights = line.split_ascii_whitespace().nth(1).unwrap_or_default();
    rights.contains('w') && rights.ends_with('s')
}

/// The Wayland socket that a program's environment names, and what that leads to.
fn displays(environ: &[u8]) -> Vec<PathBuf> {
    let value = |name: &str| {
        let mut all = environ.split(|byte| *byte == 0);
        let found = all.find_map(|it| it.strip_prefix(name.as_bytes())?.strip_prefix(b"="));
        found.map(|it| PathBuf::from(String::from_utf8_lossy(it).into_owned()))
    };
    let Some(name) = value("WAYLAND_DISPLAY").filter(|it| !it.as_os_str().is_empty()) else {
        return Vec::new();
    };
    // An absolute name stays what it is.
    let path = value("XDG_RUNTIME_DIR").unwrap_or_default().join(name);
    path.canonicalize().into_iter().chain([path]).collect()
}

fn note(path: &Path, writes: bool, it: &mut Survey) {
    let name = path.to_string_lossy();
    if is_card(&name) {
        it.card.insert(path.into());
    }
    // What a session has in /run/user is new after every start. Who resumes the game
    // makes it again.
    let own_places = ["/dev", "/proc", "/sys", "/run/user", OWN];
    let is_own = own_places.iter().any(|own| path.starts_with(own))
        || name.starts_with("/memfd:")
        || name.starts_with("/SYSV");
    // What has no name any more is saved with the game, as all in the room's /tmp.
    if is_own || name.ends_with(" (deleted)") {
        return;
    }
    let Ok(now) = std::fs::metadata(path) else {
        return;
    };
    let is_in_tmp =
        path.starts_with("/tmp") && std::fs::metadata("/tmp").is_ok_and(|it| it.dev() == now.dev());
    if now.is_file() && !is_in_tmp {
        *it.files.entry(path.into()).or_default() |= writes;
    }
}

fn is_card(name: &str) -> bool {
    ["/dev/dri/", "/dev/kfd", "/dev/nvidia"]
        .iter()
        .any(|card| name.starts_with(card))
}

fn is_32_bit(program: &Path) -> bool {
    let mut head = [0; 5];
    let read = std::fs::File::open(program).and_then(|mut it| it.read_exact(&mut head));
    read.is_ok() && head == *b"\x7fELF\x01"
}

fn pidfd(pid: i32) -> Result<OwnedFd> {
    // Safety: no pointers; the descriptor is new and ours.
    unsafe {
        let fd = done(libc::syscall(libc::SYS_pidfd_open, pid, 0))?;
        Ok(OwnedFd::from_raw_fd(fd as i32))
    }
}

/// The name of the program's socket at the other end, if that is not in this room.
fn outside(process: &OwnedFd, number: i32) -> Option<String> {
    // Safety: the calls only write to what they get, which has the size they are told.
    unsafe {
        let fd = libc::syscall(libc::SYS_pidfd_getfd, process.as_raw_fd(), number, 0);
        let fd = OwnedFd::from_raw_fd(done(fd).ok()? as i32);
        let mut who: libc::ucred = std::mem::zeroed();
        let mut size = std::mem::size_of_val(&who) as u32;
        let to = std::ptr::from_mut(&mut who).cast();
        let (level, what) = (libc::SOL_SOCKET, libc::SO_PEERCRED);
        done(libc::getsockopt(fd.as_raw_fd(), level, what, to, &mut size)).ok()?;
        // No process of this room, and not no process at all.
        if who.pid != 0 || who.uid == u32::MAX {
            return None;
        }
        let mut name: libc::sockaddr_un = std::mem::zeroed();
        let mut size = std::mem::size_of_val(&name) as u32;
        let to = std::ptr::from_mut(&mut name).cast();
        done(libc::getpeername(fd.as_raw_fd(), to, &mut size)).ok()?;
        if i32::from(name.sun_family) != libc::AF_UNIX {
            return None;
        }
        let path = name.sun_path.map(|it| it as u8);
        let len = (size as usize).saturating_sub(2).min(path.len());
        let path = String::from_utf8_lossy(&path[..len]).replace('\0', "@");
        Some(path.trim_end_matches('@').to_string())
    }
}

fn controller(device: &Path) -> Option<String> {
    let name = device.file_name()?.to_str()?;
    let name = std::fs::read_to_string(format!("/sys/class/input/{name}/device/name")).ok()?;
    Some(name.trim().to_string())
}

/// Controllers and the like that are there now.
pub fn controllers() -> BTreeSet<String> {
    let all = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default();
    let names = all.lines().filter_map(|line| line.strip_prefix("N: Name="));
    names
        .map(|name| name.trim_matches('"').to_string())
        .collect()
}

/// What the files that name drivers name, and those files.
fn drivers() -> Vec<PathBuf> {
    let mut all = Vec::new();
    for dir in DRIVERS {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let text = std::fs::read(entry.path()).unwrap_or_default();
            let Ok(named) = serde_json::from_slice::<serde_json::Value>(&text) else {
                continue;
            };
            all.push(entry.path());
            let library = named
                .pointer("/ICD/library_path")
                .or(named.pointer("/layer/library_path"));
            let Some(library) = library.and_then(|it| it.as_str()) else {
                continue;
            };
            if library.contains('/') {
                all.push(
                    entry
                        .path()
                        .parent()
                        .unwrap_or(Path::new("/"))
                        .join(library),
                );
            } else {
                let places = ["/usr/lib/x86_64-linux-gnu", "/usr/lib64", "/usr/lib"];
                let places = places.iter().map(|place| Path::new(place).join(library));
                all.extend(places.filter(|it| it.is_file()).take(1));
            }
        }
    }
    all
}

/// These files, and the libraries that they need, by their real paths.
fn needed(files: &[PathBuf]) -> BTreeSet<PathBuf> {
    let lists = |file: &PathBuf| -> Vec<PathBuf> {
        let mut all = vec![file.clone()];
        if file.to_string_lossy().contains(".so") {
            let listed = Command::new(LOADER).arg("--list").arg(file).output();
            let text = listed.map(|it| it.stdout).unwrap_or_default();
            for line in String::from_utf8_lossy(&text).lines() {
                let path = line.rsplit("=> ").next().unwrap_or(line).trim();
                let path = path.split(" (0x").next().unwrap_or(path);
                if path.starts_with('/') {
                    all.push(path.into());
                }
            }
        }
        all
    };
    let all: Vec<PathBuf> = std::thread::scope(|scope| {
        let parts = files.chunks(files.len().div_ceil(4).max(1));
        let lists = &lists;
        let threads: Vec<_> = parts
            .map(|part| scope.spawn(move || part.iter().flat_map(lists).collect::<Vec<_>>()))
            .collect();
        let read = threads.into_iter().map(|it| it.join().unwrap_or_default());
        read.flatten().collect()
    });
    let mut found = BTreeSet::new();
    for path in all {
        // The name by which it is asked for, too, where that is a link.
        if let Ok(real) = path.canonicalize() {
            found.insert(real);
            found.extend(link_name(&path));
        }
    }
    found
}

/// A link's own path, with its folder's real one.
fn link_name(path: &Path) -> Option<PathBuf> {
    let is_link = path.symlink_metadata().is_ok_and(|it| it.is_symlink());
    let dir = path.parent()?.canonicalize().ok()?;
    is_link.then(|| dir.join(path.file_name().unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_mapping_that_can_be_written_writes_to_its_file() {
        assert!(writes_through(
            "7f00-7f10 rw-s 00000000 00:20 5 /home/me/.cache/index"
        ));
        assert!(!writes_through(
            "7f00-7f10 rw-p 00000000 00:20 5 /usr/lib/libc.so.6"
        ));
        assert!(!writes_through(
            "7f00-7f10 r--s 00000000 00:20 5 /usr/share/x"
        ));
    }

    #[test]
    fn the_desktop_is_told_from_other_programs() {
        for (name, is) in [
            ("@/tmp/.X11-unix/X0", true),
            ("/tmp/.X11-unix/X1", true),
            ("/run/user/1000/wayland-0", true),
            ("/run/user/1000/gamescope-0", true),
            ("/run/user/1000/pipewire-0", false),
            ("/run/user/1000/bus", false),
            ("", false),
        ] {
            assert_eq!(is_desktop(name), is, "{name}");
        }
    }

    #[test]
    fn a_desktop_with_a_name_of_its_own_is_one_too() {
        let mut it = Survey::default();
        it.outside.insert("/run/user/1000/kiosk".into());
        it.outside.insert("/run/user/1000/bus".into());
        assert_eq!(it.windows().count(), 0);
        let environ = b"A=1\0XDG_RUNTIME_DIR=/run/user/1000\0WAYLAND_DISPLAY=kiosk\0";
        it.displays.extend(displays(environ));
        assert_eq!(it.windows().collect::<Vec<_>>(), ["/run/user/1000/kiosk"]);
        let whole = displays(b"XDG_RUNTIME_DIR=/run\0WAYLAND_DISPLAY=/other/w");
        assert_eq!(whole, [PathBuf::from("/other/w")]);
        assert!(displays(b"XDG_RUNTIME_DIR=/run\0WAYLAND_DISPLAY=\0").is_empty());
    }

    #[test]
    fn a_program_of_the_32_bit_kind_is_seen() {
        let dir = tempfile::tempdir().unwrap();
        for (head, is) in [(1, true), (2, false)] {
            let path = dir.path().join("program");
            std::fs::write(&path, [0x7f, b'E', b'L', b'F', head, 1]).unwrap();
            assert_eq!(is_32_bit(&path), is);
        }
        assert!(!is_32_bit(&std::env::current_exe().unwrap()));
    }

    #[test]
    fn an_open_card_is_seen() {
        let mut it = Survey::default();
        note(Path::new("/dev/dri/renderD128"), true, &mut it);
        note(Path::new("/dev/nvidiactl"), true, &mut it);
        note(Path::new("/dev/null"), true, &mut it);
        assert_eq!(it.card.len(), 2);
        assert!(it.files.is_empty());
    }

    #[test]
    fn a_program_brings_the_libraries_it_needs() {
        let exe = std::env::current_exe().unwrap();
        let mut it = Survey::default();
        look_at(std::process::id() as i32, &mut it).unwrap();
        assert!(it.files.contains_key(&exe) || exe.starts_with("/tmp"));
        assert!(it
            .files
            .keys()
            .any(|path| path.to_string_lossy().contains("libc")));
        assert!(it.memory > 0);
    }
}
