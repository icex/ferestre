//! A game's own control group: the systemd scope its launch started it in.
//!
//! It is only ever found by the name of its unit, never by a process, so
//! that nothing else can be frozen by mistake.

use std::fs::File;
use std::io::{ErrorKind, Read, Result, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) const ROOT: &str = "/sys/fs/cgroup";
/// How long the service manager may take to answer.
const MANAGER_ANSWER: Duration = Duration::from_secs(5);
/// More than one writer: the kernel moves memory out for each of them, and is
/// several times as fast with this many.
const WRITERS: usize = 4;
/// What one of them asks for at a time, so that a resume is never held up long.
const PIECE: u64 = 64 << 20;
/// Less than this coming out of a piece is as good as nothing.
const PROGRESS: u64 = 1 << 20;

/// What starts a program in a scope named `unit`, in front of its command
/// line. The same for the try-out and the game.
pub(super) fn scope_command(unit: &str) -> Vec<String> {
    [
        "systemd-run",
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--no-ask-password",
        "--slice=app.slice",
        // One helper that runs out of memory must not take the game along.
        "--property=OOMPolicy=continue",
        // It cannot outlast its windows. Where the login's systemd stays after
        // a sign-out, nothing else would end it.
        "--property=PartOf=graphical-session.target",
        // A frozen game does not hear that it should end, and a sign-out waits
        // this long for it. The usual is a minute and a half.
        "--property=TimeoutStopSec=5",
        &format!("--unit={unit}"),
        "--",
    ]
    .map(str::to_string)
    .to_vec()
}

/// Whether the memory of one of the login's scopes can be moved out: not on an
/// old kernel, or where the login's systemd does not control memory.
pub(super) fn can_reclaim() -> bool {
    let uid = crate::running::own_uid();
    let login = format!("{ROOT}/user.slice/user-{uid}.slice/user@{uid}.service");
    let login = Path::new(&login);
    !login.is_dir() || login.join("memory.reclaim").exists()
}

/// Whether the login's systemd starts a program in a scope like that.
pub(super) fn can_scope(unit: &str) -> bool {
    let words = scope_command(unit);
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]).arg("true");
    crate::deadline::status(&mut command, MANAGER_ANSWER).is_ok_and(|status| status.success())
}

fn property(unit: &str, name: &str) -> Option<String> {
    let mut command = Command::new("systemctl");
    command.args(["--user", "show", "--property", name, "--value", unit]);
    let answer = crate::deadline::output(&mut command, MANAGER_ANSWER).ok()?;
    Some(String::from_utf8(answer.stdout).ok()?.trim().to_string())
}

/// Whether systemd is not ending `unit`, as it does at the end of the session.
pub(super) fn is_wanted(unit: &str) -> bool {
    property(unit, "ActiveState").as_deref() == Some("active")
}

/// Whether systemd is ending `unit` now. It lets a frozen one run for that.
pub(super) fn is_ending(unit: &str) -> bool {
    property(unit, "ActiveState").as_deref() == Some("deactivating")
}

/// Where systemd has put `unit`, once it runs.
pub(super) fn path_of(unit: &str) -> Option<PathBuf> {
    let path = property(unit, "ControlGroup")?;
    let path = path.strip_prefix('/')?;
    (!path.is_empty()).then(|| Path::new(ROOT).join(path))
}

/// Whether the login's systemd has the desktop session, and is not about to end it. As
/// it ends it ends the games too: see [`scope_command`]. Some desktops never begin theirs.
pub(super) fn has_session() -> bool {
    let mut command = Command::new("systemctl");
    let of = "graphical-session.target";
    command.args(["--user", "show", "--property=Job,ActiveState", of]);
    crate::deadline::output(&mut command, MANAGER_ANSWER)
        .is_ok_and(|answer| is_active(&String::from_utf8_lossy(&answer.stdout)))
}

/// Whether the login's systemd, or that of the computer, is on its way out.
pub(super) fn is_stopping() -> bool {
    [&["--user", "is-system-running"][..], &["is-system-running"]]
        .into_iter()
        .any(|args| {
            // It ends with an error for all but "running".
            crate::deadline::output(Command::new("systemctl").args(args), MANAGER_ANSWER)
                .is_ok_and(|answer| answer.stdout.trim_ascii() == b"stopping")
        })
}

/// With a job, an active unit waits to be stopped.
fn is_active(shown: &str) -> bool {
    let has_job = |line: &str| !matches!(line.strip_prefix("Job="), None | Some("" | "0"));
    shown.lines().any(|line| line == "ActiveState=active") && !shown.lines().any(has_job)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cgroup(PathBuf);

/// What the system has of a group's memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Left {
    pub stays: u64,
    /// As big as it was before it was swapped: compressed it takes less.
    pub swapped: u64,
}

impl Cgroup {
    /// The group at `path`, if it is `unit`'s, below `root`, and still there.
    pub(super) fn open(root: &Path, path: &Path, unit: &str) -> Option<Cgroup> {
        let below = path.strip_prefix(root).ok()?;
        let plain = below
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        (plain
            && path.file_name().is_some_and(|name| name == unit)
            && path.join("cgroup.events").is_file())
        .then(|| Cgroup(path.to_path_buf()))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }

    fn event(&self, name: &str) -> bool {
        std::fs::read_to_string(self.0.join("cgroup.events")).is_ok_and(|text| on(&text, name))
    }

    pub(super) fn is_frozen(&self) -> bool {
        self.event("frozen")
    }

    /// Whether any process is left in it.
    pub(super) fn is_populated(&self) -> bool {
        self.event("populated")
    }

    /// Every process in it and in the groups below it.
    pub(super) fn processes(&self) -> Vec<u32> {
        fn add(dir: &Path, to: &mut Vec<u32>) {
            let list = std::fs::read_to_string(dir.join("cgroup.procs")).unwrap_or_default();
            to.extend(list.lines().filter_map(|pid| pid.parse::<u32>().ok()));
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    add(&entry.path(), to);
                }
            }
        }
        let mut all = Vec::new();
        add(&self.0, &mut all);
        all
    }

    /// Stop every process in it. On failure it is running as before.
    pub(super) fn freeze(&self, limit: Duration) -> Result<()> {
        write(&self.0.join("cgroup.freeze"), "1")?;
        if self.wait("frozen", true, limit) {
            return Ok(());
        }
        let _ = write(&self.0.join("cgroup.freeze"), "0");
        Err(ErrorKind::TimedOut.into())
    }

    pub(super) fn thaw(&self, limit: Duration) -> Result<()> {
        write(&self.0.join("cgroup.freeze"), "0")?;
        if self.wait("frozen", false, limit) {
            Ok(())
        } else {
            Err(ErrorKind::TimedOut.into())
        }
    }

    /// End every process in it at once, frozen or not.
    pub(super) fn kill(&self, limit: Duration) -> Result<()> {
        write(&self.0.join("cgroup.kill"), "1")?;
        if self.wait("populated", false, limit) {
            Ok(())
        } else {
            Err(ErrorKind::TimedOut.into())
        }
    }

    /// Whether `event` becomes `value` in time. A group that has gone has
    /// nothing in it, and nothing frozen.
    pub(super) fn wait(&self, event: &str, value: bool, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while self.event(event) != value {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    fn memory(&self) -> u64 {
        std::fs::read_to_string(self.0.join("memory.current"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0)
    }

    /// How often it had to wait for memory from a disk.
    pub(super) fn faults(&self) -> Option<u64> {
        let text = std::fs::read_to_string(self.0.join("memory.stat")).ok()?;
        let mut lines = text.lines();
        let line = lines.find_map(|line| line.strip_prefix("pgmajfault "));
        line?.trim().parse().ok()
    }

    /// How much of the group's memory is where. Files that the system only keeps in
    /// case somebody reads them again are not counted: it drops them for any need.
    pub(super) fn left(&self) -> Left {
        let read = |name| std::fs::read_to_string(self.0.join(name)).unwrap_or_default();
        let files: u64 = read("memory.stat")
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter(|(name, _)| matches!(*name, "active_file" | "inactive_file"))
            .filter_map(|(_, bytes)| bytes.parse::<u64>().ok())
            .sum();
        let swapped = read("memory.swap.current");
        Left {
            stays: self.memory().saturating_sub(files),
            swapped: swapped.trim().parse().unwrap_or(0),
        }
    }

    /// Move the memory of the frozen group out to wherever the system swaps
    /// to, until no more goes or it no longer `stays`. Returns the bytes that
    /// left: none where the system cannot do this.
    pub(super) fn reclaim(&self, stays: impl Fn() -> bool + Sync) -> u64 {
        let before = self.memory();
        // Not into the compressed memory in front of a disk (zswap), where it
        // would take room and time first. Only for now: it is quicker for a
        // game that runs.
        let zswap = self.0.join("memory.zswap.max");
        let limit = std::fs::read_to_string(&zswap).ok();
        if limit.is_some() {
            let _ = write(&zswap, "0");
        }
        std::thread::scope(|scope| {
            for _ in 0..WRITERS {
                scope.spawn(|| {
                    let mut stuck = 0;
                    while stuck < 3 && stays() {
                        let now = self.memory();
                        let piece = PIECE.min(now);
                        if piece < PROGRESS {
                            break;
                        }
                        let done = write(&self.0.join("memory.reclaim"), &piece.to_string());
                        // EAGAIN only says that less went than was asked for.
                        if done.is_err() && now.saturating_sub(self.memory()) < PROGRESS {
                            stuck += 1;
                        } else {
                            stuck = 0;
                        }
                    }
                });
            }
        });
        if let Some(limit) = limit {
            let _ = write(&zswap, limit.trim());
        }
        before.saturating_sub(self.memory())
    }

    /// Whether it was told to go on. What is killed while it is frozen stops
    /// being frozen too, and is not that.
    pub(super) fn is_let_go(&self) -> bool {
        std::fs::read_to_string(self.0.join("cgroup.freeze")).is_ok_and(|it| it.trim() == "0")
    }

    /// Tell `changed` whenever the group is frozen or thawed, whoever does it,
    /// until it is empty or the other end of `stop` is closed. While it `is_put_aside` it
    /// counts as frozen. `check` is called
    /// again and again meanwhile, with whether it is frozen, and says after how long the
    /// next time is.
    pub(super) fn follow(
        &self,
        stop: &UnixStream,
        is_put_aside: impl Fn() -> bool,
        mut check: impl FnMut(bool) -> Duration,
        mut changed: impl FnMut(bool),
    ) -> Result<()> {
        let mut events = File::open(self.0.join("cgroup.events"))?;
        let mut frozen = false;
        let mut limit = check(frozen);
        loop {
            let mut text = String::new();
            let read = events
                .rewind()
                .and_then(|()| events.read_to_string(&mut text));
            match read {
                // The group has been removed.
                Err(error) if error.raw_os_error() == Some(libc::ENODEV) => return Ok(()),
                read => read?,
            };
            let now = on(&text, "frozen") || frozen && on(&text, "populated") && is_put_aside();
            if now != frozen && (now || self.is_let_go()) {
                frozen = now;
                changed(now);
                limit = check(now);
                // It may have changed again meanwhile.
                continue;
            }
            if !on(&text, "populated") {
                return Ok(());
            }
            let mut wait = [
                (events.as_raw_fd(), libc::POLLPRI),
                (stop.as_raw_fd(), libc::POLLIN),
            ]
            .map(|(fd, events)| libc::pollfd {
                fd,
                events,
                revents: 0,
            });
            let millis = limit.as_millis() as i32;
            // Safety: two descriptors that are open here.
            let ready = unsafe { libc::poll(wait.as_mut_ptr(), 2, millis) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != ErrorKind::Interrupted {
                    return Err(error);
                }
            } else if wait[1].revents != 0 {
                return Ok(());
            } else if ready == 0 {
                limit = check(frozen);
            }
        }
    }
}

/// Whether `events`, a `cgroup.events`, says that `name` is so.
fn on(events: &str, name: &str) -> bool {
    events
        .lines()
        .any(|line| line.split_once(' ') == Some((name, "1")))
}

fn write(path: &Path, value: &str) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .write_all(value.as_bytes())
}

/// Whether process `pid` is in a frozen group.
pub(crate) fn is_process_frozen(proc_root: &Path, root: &Path, pid: u32) -> bool {
    let list = std::fs::read_to_string(proc_root.join(pid.to_string()).join("cgroup"));
    list.ok()
        .and_then(|list| {
            let path = list.lines().find_map(|line| line.strip_prefix("0::/"))?;
            std::fs::read_to_string(root.join(path).join("cgroup.events")).ok()
        })
        .is_some_and(|events| on(&events, "frozen"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIT: &str = "ferestre-game-0123456789abcdef.scope";

    fn group(root: &Path, events: &str) -> PathBuf {
        let path = root.join("app.slice").join(UNIT);
        std::fs::create_dir_all(path.join("below")).unwrap();
        std::fs::write(path.join("cgroup.events"), events).unwrap();
        std::fs::write(path.join("cgroup.procs"), "10\n11\n").unwrap();
        std::fs::write(path.join("below/cgroup.procs"), "12\n").unwrap();
        path
    }

    #[test]
    fn only_the_named_scope_is_ever_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let path = group(root, "populated 1\nfrozen 0\n");
        assert!(Cgroup::open(root, &path, UNIT).is_some());
        // Another scope, the slice it is in, the root, and a way out of it.
        assert_eq!(Cgroup::open(root, &path, "ferestre-game-1.scope"), None);
        let slice = root.join("app.slice");
        std::fs::write(slice.join("cgroup.events"), "").unwrap();
        assert_eq!(Cgroup::open(root, &slice, UNIT), None);
        assert_eq!(Cgroup::open(root, root, UNIT), None);
        assert_eq!(Cgroup::open(root, Path::new(""), UNIT), None);
        let out = root.join("app.slice/../app.slice").join(UNIT);
        assert_eq!(Cgroup::open(root, &out, UNIT), None);
        assert_eq!(Cgroup::open(&root.join("other"), &path, UNIT), None);
        std::fs::remove_file(path.join("cgroup.events")).unwrap();
        assert_eq!(Cgroup::open(root, &path, UNIT), None);
    }

    #[test]
    fn a_group_says_what_is_in_it_and_whether_it_stands_still() {
        let tmp = tempfile::tempdir().unwrap();
        let path = group(tmp.path(), "populated 1\nfrozen 1\n");
        let cgroup = Cgroup::open(tmp.path(), &path, UNIT).unwrap();
        assert!(cgroup.is_frozen() && cgroup.is_populated());
        let mut processes = cgroup.processes();
        processes.sort();
        assert_eq!(processes, [10, 11, 12]);
        std::fs::write(path.join("cgroup.events"), "populated 0\nfrozen 0\n").unwrap();
        assert!(!cgroup.is_frozen() && !cgroup.is_populated());
    }

    #[test]
    fn a_session_that_waits_to_be_stopped_is_over() {
        assert!(is_active("ActiveState=active\nJob=\n") && is_active("ActiveState=active\n"));
        assert!(!is_active("Job=12\nActiveState=active\n"));
        assert!(!is_active("ActiveState=inactive\n") && !is_active(""));
        assert!(!is_active("ActiveState=deactivating\n"));
    }

    #[test]
    fn a_freeze_that_does_not_come_is_taken_back() {
        let tmp = tempfile::tempdir().unwrap();
        let path = group(tmp.path(), "populated 1\nfrozen 0\n");
        std::fs::write(path.join("cgroup.freeze"), "0").unwrap();
        let cgroup = Cgroup::open(tmp.path(), &path, UNIT).unwrap();
        assert!(cgroup.freeze(Duration::from_millis(20)).is_err());
        let left = std::fs::read_to_string(path.join("cgroup.freeze")).unwrap();
        assert_eq!(left, "0");
    }

    #[test]
    fn nothing_moves_where_the_system_cannot_do_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = group(tmp.path(), "populated 1\nfrozen 1\n");
        std::fs::write(path.join("memory.current"), "1000000000\n").unwrap();
        let cgroup = Cgroup::open(tmp.path(), &path, UNIT).unwrap();
        assert_eq!(cgroup.reclaim(|| cgroup.is_frozen()), 0);
    }

    #[test]
    fn memory_does_not_stop_in_zswap_on_its_way() {
        let tmp = tempfile::tempdir().unwrap();
        let path = group(tmp.path(), "populated 1\nfrozen 1\n");
        let limit = path.join("memory.zswap.max");
        std::fs::write(&limit, "7").unwrap();
        std::fs::write(path.join("memory.current"), "1000000000\n").unwrap();
        std::fs::write(path.join("memory.reclaim"), "").unwrap();
        let cgroup = Cgroup::open(tmp.path(), &path, UNIT).unwrap();
        let seen = std::sync::Mutex::new(Vec::new());
        cgroup.reclaim(|| {
            let now = std::fs::read_to_string(&limit).unwrap();
            seen.lock().unwrap().push(now);
            false
        });
        assert!(seen.into_inner().unwrap().iter().all(|limit| limit == "0"));
        assert_eq!(std::fs::read_to_string(&limit).unwrap(), "7");
    }

    #[test]
    fn a_process_is_frozen_with_its_group() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, proc_root) = (tmp.path().join("cg"), tmp.path().join("proc"));
        let path = group(&root, "populated 1\nfrozen 1\n");
        std::fs::create_dir_all(proc_root.join("10")).unwrap();
        let line = format!("0::/app.slice/{UNIT}\n");
        std::fs::write(proc_root.join("10/cgroup"), line).unwrap();
        assert!(is_process_frozen(&proc_root, &root, 10));
        assert!(!is_process_frozen(&proc_root, &root, 11));
        std::fs::write(path.join("cgroup.events"), "populated 1\nfrozen 0\n").unwrap();
        assert!(!is_process_frozen(&proc_root, &root, 10));
    }
}
