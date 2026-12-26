//! Whether the system still has room with a game suspended, and where the
//! game's memory goes.

use super::GIB;
use std::collections::BTreeMap;
use std::path::Path;

/// What must stay free with a game suspended, for the desktop and what is
/// played next. Tried with a few real games: see `docs/SUSPEND-GAMES.md`.
pub const KEEP_FREE: u64 = 4 * GIB;
/// Below this another game is not started without a question.
pub const FREE_TO_PLAY: u64 = 8 * GIB;

/// The graphics memory of some processes, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Graphics {
    /// On the card.
    pub video: u64,
    /// The driver's, in the computer's own memory.
    pub shared: u64,
}

/// What the graphics drivers say `pids` hold. NVIDIA's own driver says
/// nothing, and counts as none.
pub(super) fn graphics(proc_root: &Path, pids: &[u32]) -> Graphics {
    // One client can be open under several descriptors, in several processes.
    let mut clients: BTreeMap<(String, String), Graphics> = BTreeMap::new();
    for pid in pids {
        let dir = proc_root.join(pid.to_string());
        for entry in std::fs::read_dir(dir.join("fdinfo"))
            .into_iter()
            .flatten()
            .flatten()
        {
            // Only the graphics devices: there may be thousands of others.
            let target = std::fs::read_link(dir.join("fd").join(entry.file_name()));
            if !target.is_ok_and(|target| target.starts_with("/dev/dri")) {
                continue;
            }
            let Ok(info) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Some((client, graphics)) = client(&info) {
                clients.insert(client, graphics);
            }
        }
    }
    clients
        .values()
        .fold(Graphics::default(), |sum, one| Graphics {
            video: sum.video + one.video,
            shared: sum.shared + one.shared,
        })
}

/// One `fdinfo` of a graphics device: whose it is, and what it holds.
fn client(info: &str) -> Option<((String, String), Graphics)> {
    let field = |name: &str| {
        info.lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.trim().to_string())
    };
    let id = (
        field("drm-pdev").unwrap_or_default(),
        field("drm-client-id")?,
    );
    let sum = |kinds: &[&str]| {
        // The older name of the same number, where the new one is missing.
        ["drm-resident-", "drm-memory-"]
            .iter()
            .map(|prefix| {
                info.lines()
                    .filter_map(|line| line.split_once(':'))
                    .filter(|(key, _)| {
                        key.strip_prefix(prefix)
                            .is_some_and(|region| kinds.iter().any(|kind| region.starts_with(kind)))
                    })
                    .filter_map(|(_, value)| bytes(value))
                    .sum::<u64>()
            })
            .find(|sum| *sum > 0)
            .unwrap_or(0)
    };
    let graphics = Graphics {
        video: sum(&["vram", "local"]),
        shared: sum(&["gtt"]),
    };
    Some((id, graphics))
}

fn bytes(value: &str) -> Option<u64> {
    let mut words = value.split_whitespace();
    let number: u64 = words.next()?.parse().ok()?;
    number.checked_mul(match words.next() {
        None => 1,
        Some("KiB") => 1 << 10,
        Some("MiB") => 1 << 20,
        Some(_) => return None,
    })
}

/// The memory that can still be had without swapping.
pub(super) fn available(proc_root: &Path) -> Option<u64> {
    let info = std::fs::read_to_string(proc_root.join("meminfo")).ok()?;
    let line = info.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?;
    bytes(&line.replace("kB", "KiB"))
}

/// The memory of process `pid`, wherever it is now.
pub(super) fn held(proc_root: &Path, pid: u32) -> u64 {
    let status = std::fs::read_to_string(proc_root.join(pid.to_string()).join("status"));
    status
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| matches!(*key, "VmRSS" | "VmSwap"))
        .filter_map(|(_, value)| bytes(&value.replace("kB", "KiB")))
        .sum()
}

/// How much graphics memory the kernel keeps in the computer's memory before
/// it starts to swap it. `None` where the driver has no such limit.
pub(super) fn shared_limit() -> Option<u64> {
    let pages = std::fs::read_to_string("/sys/module/ttm/parameters/pages_limit").ok()?;
    // Safety: sysconf only reads.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    pages.trim().parse::<u64>().ok()?.checked_mul(page)
}

/// What is free once the kernel has had to move the video memory of the
/// suspended games into the computer's own, which it does when another game
/// needs the card. What they share already is not free now.
pub(super) fn left(available: u64, suspended: Graphics) -> u64 {
    available.saturating_sub(suspended.video)
}

/// Whether the suspended games can stay so with `keep` free.
pub(super) fn enough(
    available: u64,
    suspended: Graphics,
    shared_limit: Option<u64>,
    keep: u64,
) -> bool {
    left(available, suspended) >= keep
        && shared_limit.is_none_or(|limit| suspended.video + suspended.shared < limit)
}

/// Where the memory of a suspended game goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swap {
    /// To memory again, compressed.
    Compressed,
    Disk,
    /// Nowhere: there is no swap, or it is full.
    Nowhere,
    /// Nowhere: this system cannot move one program's.
    Unmovable,
}

impl Swap {
    pub fn text(self) -> &'static str {
        match self {
            Swap::Compressed => "compressed memory (zram)",
            Swap::Disk => "the disk (swap)",
            Swap::Nowhere => "nowhere: there is no free swap, so it stays in memory",
            Swap::Unmovable => {
                "nowhere: this system cannot move one program's memory, so it stays in use"
            }
        }
    }
}

pub fn swap() -> Swap {
    if !super::cgroup::can_reclaim() {
        return Swap::Unmovable;
    }
    swap_of(&std::fs::read_to_string("/proc/swaps").unwrap_or_default())
}

/// The kernel fills the device with the highest priority first.
fn swap_of(swaps: &str) -> Swap {
    let first = swaps
        .lines()
        .skip(1)
        .filter_map(|line| {
            // The name may hold spaces, escaped; the fields never do.
            let words: Vec<&str> = line.split_whitespace().collect();
            let [name, _, size, used, priority] = words[..] else {
                return None;
            };
            let (size, used): (u64, u64) = (size.parse().ok()?, used.parse().ok()?);
            let priority: i64 = priority.parse().ok()?;
            (used < size).then_some((priority, name.starts_with("/dev/zram")))
        })
        .max_by_key(|(priority, _)| *priority);
    match first {
        Some((_, true)) => Swap::Compressed,
        Some((_, false)) => Swap::Disk,
        None => Swap::Nowhere,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMD: &str = "pos:\t0\ndrm-driver:\tamdgpu\ndrm-client-id:\t77\ndrm-pdev:\t0000:03:00.0\n\
        drm-memory-vram:\t2048 KiB\ndrm-memory-gtt: \t1024 KiB\ndrm-memory-cpu:\t9 KiB\n\
        drm-resident-vram:\t2 MiB\ndrm-resident-gtt:\t1 MiB\n";

    #[test]
    fn graphics_memory_is_counted_once_for_each_client() {
        let tmp = tempfile::tempdir().unwrap();
        let old = AMD.replace("client-id:\t77", "client-id:\t78");
        let old: String = old
            .lines()
            .filter(|l| !l.contains("resident"))
            .map(|l| format!("{l}\n"))
            .collect();
        for (pid, fd, target, info) in [
            (1, 3, "/dev/dri/renderD128", AMD),
            (1, 4, "/dev/dri/renderD128", AMD),
            (2, 3, "/dev/dri/renderD128", AMD),
            (2, 5, "/dev/dri/card1", old.as_str()),
            (2, 6, "/home/x/file", AMD.replace("77", "79").as_str()),
        ] {
            let dir = tmp.path().join(pid.to_string());
            std::fs::create_dir_all(dir.join("fd")).unwrap();
            std::fs::create_dir_all(dir.join("fdinfo")).unwrap();
            std::os::unix::fs::symlink(target, dir.join(format!("fd/{fd}"))).unwrap();
            std::fs::write(dir.join(format!("fdinfo/{fd}")), info).unwrap();
        }
        let found = graphics(tmp.path(), &[1, 2, 3]);
        assert_eq!((found.video, found.shared), (4 << 20, 2 << 20));
    }

    #[test]
    fn video_memory_needs_room_in_the_computers_own() {
        let held = |video, shared| Graphics {
            video: video * GIB,
            shared: shared * GIB,
        };
        let enough = |available, held| enough(available * GIB, held, Some(15 * GIB), 4 * GIB);
        assert!(enough(12, held(8, 1)));
        assert!(!enough(11, held(8, 1)));
        // More than the kernel keeps there, however much is free.
        assert!(!enough(64, held(14, 1)));
        assert!(super::enough(20 * GIB, held(14, 1), None, 4 * GIB));
        assert!(!enough(1, held(8, 0)));
    }

    #[test]
    fn swap_goes_to_the_highest_priority_that_has_room() {
        let head = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n";
        let zram = "/dev/zram0                              partition\t32000\t\t100\t\t100\n";
        let full = "/dev/zram0                              partition\t32000\t\t32000\t\t100\n";
        let disk = "/swap/swapfile                          file\t\t33000\t\t0\t\t10\n";
        let of = |lines: &[&str]| swap_of(&[&[head], lines].concat().concat());
        assert_eq!(of(&[zram, disk]), Swap::Compressed);
        assert_eq!(of(&[disk, zram]), Swap::Compressed);
        assert_eq!(of(&[full, disk]), Swap::Disk);
        assert_eq!(of(&[full]), Swap::Nowhere);
        assert_eq!(of(&[]), Swap::Nowhere);
        assert_eq!(swap_of(""), Swap::Nowhere);
    }
}
