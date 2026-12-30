//! A small process that outlives `ferestre run`, should that be killed while a
//! game's memory is out. Where another process may then take the game
//! over, it has the file and the key. Elsewhere nobody can bring the game back, so
//! it ends the game, which would else stand still for good. But if it is only
//! normal memory that is out, it puts that back itself: the ways into the game that
//! we have opened stay open to it. It does nothing but wait for that.

use crate::memory::Memory;
use crate::{faults, process, Broken};
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{Error, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What the process is called. Not after Ferestre: `pkill ferestre` would end it
/// too, and the game would stand still for good.
const NAME: &std::ffi::CStr = c"graphics-keeper";
/// Its descriptors, if it keeps something: the record, two files and the game's
/// process.
const RECORD: i32 = 3;
const DATA: i32 = 4;
/// All that it is to have begin with this one.
const FIRST: i32 = 3;
/// How often a file that is damaged is read again.
const TRIES: u32 = 5;
/// The longest pause after a drive has failed.
const PAUSES_FOR: Duration = Duration::from_secs(30);
/// More than the record of any game: a big one's has some megabytes.
const RECORD_MOST: u64 = 256 << 20;

pub struct Keeper {
    pid: i32,
    /// A hold on it: its number may be another's once it has ended.
    process: OwnedFd,
    /// Closed when we end, however that is.
    _here: Option<OwnedFd>,
}

/// Keep `record` in memory and `data` open for as long as process `game` lives.
pub fn keep(record: &[u8], data: [&File; 2], game: i32) -> Result<Keeper> {
    let game = process::handle(game)?;
    // Safety: it gives a new descriptor or -1.
    let memory = unsafe { libc::memfd_create(NAME.as_ptr(), libc::MFD_CLOEXEC) };
    if memory < 0 {
        return Err(Error::last_os_error()).context("cannot keep the game's memory");
    }
    // Safety: made just above.
    let mut memory = unsafe { File::from_raw_fd(memory) };
    memory.write_all(record)?;
    let [one, two] = data.map(File::as_raw_fd);
    let has = [memory.as_raw_fd(), one, two, game.as_raw_fd()];
    // Safety: it makes only system calls.
    unsafe { start(has, None, |[.., game]| wait_for(game, libc::POLLIN)) }
}

/// End everything in `cgroup` when we end, or when what this returns is dropped.
pub fn end_after_us(cgroup: &Path) -> Result<Keeper> {
    let kill = std::fs::OpenOptions::new()
        .write(true)
        .open(cgroup.join("cgroup.kill"))
        .context("the game could not be ended")?;
    let (there, here) = std::io::pipe()?;
    let has = [there.as_raw_fd(), kill.as_raw_fd()];
    // Safety: it makes only system calls.
    unsafe {
        start(has, Some(here.into()), |[there, kill]| {
            wait_for(there, 0);
            libc::write(kill, c"1".as_ptr().cast(), 1);
        })
    }
}

/// Put the normal memory of the frozen game in `cgroup` back when we end, and let its
/// processes go: it is as suspended then as without us. This waits for as long as there is
/// no room for it, or its drive fails. Only if the file is damaged, end them.
pub fn return_after_us(cgroup: &Path, memory: &Memory, game: &[(i32, u64)]) -> Result<Keeper> {
    let kill = (std::fs::OpenOptions::new().write(true))
        .open(cgroup.join("cgroup.kill"))
        .context("the game could not be ended")?;
    let (there, here) = std::io::pipe()?;
    let mut stay: Vec<i32> = memory.files().map(File::as_raw_fd).collect();
    stay.extend([there.as_raw_fd(), kill.as_raw_fd()]);
    stay.sort_unstable();
    let name = name_for(cgroup);
    faults::pass()?;
    // Safety: the C library has its memory in order after a fork, and the locks in
    // `memory` are taken by nobody now. It uses no others that another thread had.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(Error::last_os_error()).context("cannot keep the game's memory");
    }
    if pid > 0 {
        let process = process::handle(pid).inspect_err(|_| {
            // It must not touch a game that goes on.
            // Safety: a child of ours that nobody has waited for.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, std::ptr::null_mut(), 0);
            }
        })?;
        return Ok(Keeper {
            pid,
            process,
            _here: Some(here.into()),
        });
    }
    // Safety: numbers of ours, and none that is used after it was closed.
    unsafe {
        begin(&name);
        let mut from = 0;
        for fd in stay {
            if fd > from {
                libc::syscall(libc::SYS_close_range, from, fd - 1, 0);
            }
            from = fd + 1;
        }
        libc::syscall(libc::SYS_close_range, from, !0u32, 0);
        wait_for(there.as_raw_fd(), 0);
    }
    let proc = Path::new("/proc");
    let lives = |pid| game.contains(&(pid, process::started(proc, pid).unwrap_or(0)));
    // Its first process is the one that most of the memory is of.
    let is_there = || game.first().is_some_and(|(pid, _)| lives(*pid));
    let second = Duration::from_secs(1);
    let is_back = || {
        let (mut pause, mut tries) = (second, 0);
        while tries < TRIES && is_there() {
            let turn = memory.turn();
            if turn.is_ok() && memory.has_room(cgroup, 0).is_ok() {
                match memory.put_back(cgroup, lives, false) {
                    Ok(()) => return true,
                    Err(error) if Broken::of(&error) == Some(Broken::Damaged) => tries += 1,
                    Err(_) => pause = (pause * 2).min(PAUSES_FOR),
                }
            }
            drop(turn);
            let end = Instant::now() + pause;
            while Instant::now() < end && is_there() {
                std::thread::sleep(second);
            }
        }
        false
    };
    if while_frozen(&cgroup.join("cgroup.freeze"), || {
        let is_back = is_back();
        if is_back {
            let living = game.iter().filter(|(pid, _)| lives(*pid));
            living.for_each(|(pid, _)| process::send(*pid, libc::SIGCONT));
        }
        is_back
    }) {
        // Safety: a plain call.
        unsafe { libc::_exit(0) };
    }
    // Safety: `kill` is open.
    unsafe {
        libc::write(kill.as_raw_fd(), c"1".as_ptr().cast(), 1);
        libc::_exit(0)
    }
}

/// Do `work` while the control group of the file `freeze` is frozen, also if somebody
/// thaws it meanwhile. That is done after, then. A `SIGSTOP` waits for each process, but
/// one may handle another signal first.
fn while_frozen<T>(freeze: &Path, work: impl FnOnce() -> T) -> T {
    let is_done = AtomicBool::new(false);
    let hold = || {
        let is_thawed = std::fs::read(freeze).is_ok_and(|it| it.starts_with(b"0"));
        is_thawed && std::fs::write(freeze, "1").is_ok()
    };
    std::thread::scope(|scope| {
        let was_thawed = hold();
        let watch = scope.spawn(|| {
            let mut was_thawed = false;
            while !is_done.load(Ordering::Acquire) {
                was_thawed |= hold();
                std::thread::sleep(Duration::from_millis(1));
            }
            was_thawed
        });
        let done = work();
        is_done.store(true, Ordering::Release);
        if watch.join().unwrap_or_default() || was_thawed {
            let _ = std::fs::write(freeze, "0");
        }
        done
    })
}

/// What the keeper that puts back what is of `cgroup` is called: anybody can see that
/// of a process, and nothing else that would tell which one it is.
fn name_for(cgroup: &Path) -> std::ffi::CString {
    let path = cgroup.as_os_str().as_bytes();
    let mix = |sum: u64, byte: &u8| (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    let sum = path.iter().fold(0xcbf2_9ce4_8422_2325, mix);
    std::ffi::CString::new(format!("gk{:013x}", sum >> 12)).expect("it has no zero")
}

/// Whether there is one for `cgroup` that has not put it back yet.
pub fn is_returning(cgroup: &Path) -> bool {
    let name = name_for(cgroup);
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let names = all.filter_map(|entry| std::fs::read(entry.path().join("comm")).ok());
    names
        .into_iter()
        .any(|it| it.strip_suffix(b"\n") == Some(name.to_bytes()))
}

/// Be a process of its own that nothing but its end can disturb.
unsafe fn begin(name: &std::ffi::CStr) {
    let mut all: libc::sigset_t = std::mem::zeroed();
    libc::sigfillset(&mut all);
    libc::sigprocmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
    libc::setsid();
    libc::prctl(libc::PR_SET_NAME, name.as_ptr());
}

/// Until `fd` is ready for `events`, or its other end is closed.
unsafe fn wait_for(fd: i32, events: i16) {
    let mut end = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    libc::poll(&mut end, 1, -1);
}

/// Start the process with these descriptors and no others, and have it do `work`,
/// which gets their numbers there.
///
/// # Safety
/// `work` is done in a process that has just been forked. It can only make system
/// calls: another thread of ours may have had any lock.
unsafe fn start<const N: usize>(
    has: [i32; N],
    here: Option<OwnedFd>,
    work: impl FnOnce([i32; N]),
) -> Result<Keeper> {
    faults::pass()?;
    let pid = libc::fork();
    if pid < 0 {
        return Err(Error::last_os_error()).context("cannot keep the game's memory");
    }
    if pid > 0 {
        return Ok(Keeper {
            pid,
            process: process::handle(pid)?,
            _here: here,
        });
    }
    begin(NAME);
    let high = has.map(|fd| libc::fcntl(fd, libc::F_DUPFD, 100));
    let mut own = [0; N];
    for (at, fd) in high.into_iter().enumerate() {
        own[at] = FIRST + at as i32;
        if libc::dup2(fd, own[at]) < 0 {
            libc::_exit(1);
        }
    }
    libc::syscall(libc::SYS_close_range, 0, FIRST - 1, 0);
    libc::syscall(libc::SYS_close_range, FIRST + N as i32, !0u32, 0);
    work(own);
    libc::_exit(0)
}

impl Keeper {
    /// Every one that keeps something for this person, with its record.
    pub fn all() -> Vec<(Keeper, Vec<u8>)> {
        let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        all.filter_map(|entry| {
            let name = std::fs::read(entry.path().join("comm")).ok()?;
            if name.strip_suffix(b"\n")? != NAME.to_bytes() {
                return None;
            }
            let pid = entry.file_name().to_str()?.parse().ok()?;
            if !process::is_beside_us(Path::new("/proc"), pid) {
                return None;
            }
            let keeper = Keeper {
                pid,
                process: process::handle(pid).ok()?,
                _here: None,
            };
            let mut record = Vec::new();
            let mut memory = File::from(process::borrow(pid, RECORD).ok()?);
            memory.rewind().ok()?;
            // Any program can call itself that.
            memory.take(RECORD_MOST).read_to_end(&mut record).ok()?;
            Some((keeper, record))
        })
        .collect()
    }

    /// The first or the second of its files.
    pub fn data(&self, which: i32) -> Result<File> {
        Ok(process::borrow(self.pid, DATA + which)?.into())
    }

    /// End it, and with it the last trace of the file.
    pub fn end(&self) {
        // Safety: at most these say that it has ended, or is no child of ours.
        unsafe {
            let none = std::ptr::null_mut::<libc::c_void>();
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.process.as_raw_fd(),
                libc::SIGKILL,
                none,
                0,
            );
            libc::waitpid(self.pid, std::ptr::null_mut(), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_thawed_meanwhile_is_thawed_after() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("cgroup.freeze");
        let said = || std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, "1").unwrap();
        while_frozen(&file, || assert_eq!(said(), "1"));
        assert_eq!(said(), "1");
        while_frozen(&file, || {
            std::fs::write(&file, "0").unwrap();
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while said() != "1" {
                assert!(std::time::Instant::now() < end);
            }
        });
        assert_eq!(said(), "0");
        while_frozen(&file, || assert_eq!(said(), "1"));
        assert_eq!(said(), "0");
    }

    #[test]
    fn each_game_has_a_keeper_of_another_name() {
        let [one, other] = ["a.scope", "b.scope"].map(|it| name_for(Path::new(it)));
        // What the kernel keeps of a name.
        assert_eq!((one.count_bytes(), other.count_bytes()), (15, 15));
        assert_ne!(one, other);
        assert!(!is_returning(Path::new("a.scope")));
    }

    #[test]
    fn a_game_is_ended_when_nobody_can_bring_it_back() {
        let tmp = tempfile::tempdir().unwrap();
        let kill = tmp.path().join("cgroup.kill");
        assert!(end_after_us(tmp.path()).is_err());
        std::fs::write(&kill, "").unwrap();
        let said = || std::fs::read_to_string(&kill).unwrap();
        // One that is back.
        let keeper = end_after_us(tmp.path()).unwrap();
        let name = || std::fs::read_to_string(format!("/proc/{}/comm", keeper.pid)).unwrap();
        while name() != "graphics-keeper\n" {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        keeper.end();
        drop(keeper);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(said(), "");
        drop(end_after_us(tmp.path()).unwrap());
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while said() != "1" {
            assert!(std::time::Instant::now() < end, "it is not ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
