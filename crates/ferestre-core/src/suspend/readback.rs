//! Reading a frozen game's memory back in before it goes on.
//!
//! A game that is thawed with its memory on a disk fetches it page by page as
//! it needs it, and stutters for as long as that takes. Read in from outside,
//! by many at once, it comes back several times as fast, and the game does not
//! notice.
//!
//! Most systems (Yama's `ptrace_scope` 1) let a process look only into its own
//! descendants. A game's are those of `ferestre run`, also where they have left the
//! one that started them, as Wine's do, so that reads them: see
//! [`super::graphics::read_back`]. Stricter systems let nobody. Shared memory is not read: the kernel
//! does not say from outside which of it is swapped.

use std::fs::File;
use std::io::{Error, Result};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Duration;

/// Each waits for the disk, one page at a time. With 16 it took twice as long.
const READERS: usize = 128;
const STACK: usize = 128 << 10;
const PAGE: u64 = 4096;
/// Pages that a reader looks up at a time.
const PAGES: u64 = 512;
/// In a page's entry of `pagemap`.
const SWAPPED: u64 = 1 << 62;

/// Read what is swapped out of `pids` back in, while `go_on` says so. Returns
/// the bytes read, or an error where this is not allowed.
pub(super) fn read_back(pids: &[u32], go_on: impl Fn() -> bool) -> Result<u64> {
    let mut refused = false;
    let maps: Vec<(u32, File, String)> = pids
        .iter()
        .filter_map(|pid| {
            // Nothing is there. Once each: the kernel logs every refusal.
            if touch(*pid, 0).is_err_and(|e| e.raw_os_error() == Some(libc::EPERM)) {
                refused = true;
                return None;
            }
            let dir = Path::new("/proc").join(pid.to_string());
            let maps = std::fs::read_to_string(dir.join("maps")).ok()?;
            Some((*pid, File::open(dir.join("pagemap")).ok()?, maps))
        })
        .collect();
    // Cut as they are taken: a program can reserve terabytes, which are millions.
    let pieces = Mutex::new(maps.iter().flat_map(|(pid, pagemap, maps)| {
        let all = maps.lines().filter_map(readable).flat_map(pieces);
        all.map(move |(start, end)| (*pid, pagemap, start, end))
    }));
    let next = || pieces.lock().expect("nobody panics with it").next();
    let (stop, read) = (AtomicBool::new(false), AtomicU64::new(0));
    let reader = || {
        while let Some((pid, pagemap, start, end)) = next() {
            let mut entries = [0; PAGES as usize * 8];
            let entries = &mut entries[..((end - start) / PAGE * 8) as usize];
            if pagemap.read_exact_at(entries, start / PAGE * 8).is_err() {
                continue;
            }
            for (number, entry) in (0..).zip(entries.as_chunks().0) {
                if stop.load(Relaxed) {
                    return;
                }
                if u64::from_ne_bytes(*entry) & SWAPPED == 0 {
                    continue;
                }
                // It has ended, or this is not memory that can be read.
                if touch(pid, start + number * PAGE).is_err() {
                    break;
                }
                read.fetch_add(PAGE, Relaxed);
            }
        }
    };
    std::thread::scope(|scope| {
        let builder = || std::thread::Builder::new().stack_size(STACK);
        let readers: Vec<_> = (0..READERS)
            .filter_map(|_| builder().spawn_scoped(scope, reader).ok())
            .collect();
        while readers.iter().any(|reader| !reader.is_finished()) && go_on() {
            std::thread::sleep(Duration::from_millis(5));
        }
        stop.store(true, Relaxed);
    });
    match (read.into_inner(), refused) {
        (0, true) => Err(Error::from_raw_os_error(libc::EPERM)),
        (read, _) => Ok(read),
    }
}

/// The addresses of a line of `maps`, if the process can read there.
fn readable(line: &str) -> Option<(u64, u64)> {
    let mut words = line.split_whitespace();
    let (start, end) = words.next()?.split_once('-')?;
    let address = |hex| u64::from_str_radix(hex, 16).ok();
    // The kernel's own page lies beyond what `pagemap` knows.
    (words.next()?.starts_with('r') && !line.ends_with("[vsyscall]"))
        .then_some((address(start)?, address(end)?))
}

fn pieces((start, end): (u64, u64)) -> impl Iterator<Item = (u64, u64)> {
    let size = PAGES * PAGE;
    (start..end)
        .step_by(size as usize)
        .map(move |at| (at, end.min(at + size)))
}

/// Read a byte of another process, which brings its page back.
fn touch(pid: u32, address: u64) -> Result<()> {
    let mut byte = 0u8;
    let one = |base| libc::iovec {
        iov_base: base,
        iov_len: 1,
    };
    let here = one((&raw mut byte).cast());
    let there = one(address as *mut libc::c_void);
    // Safety: writes one byte, to `byte`.
    let read = unsafe { libc::process_vm_readv(pid as i32, &here, 1, &there, 1, 0) };
    if read == 1 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_process_can_read_is_looked_at() {
        let line = "7f00-1f7f00 rw-p 00000000 00:00 0 ";
        assert_eq!(readable(line), Some((0x7f00, 0x1f7f00)));
        assert_eq!(readable("7f00-8f00 ---p 00000000 00:00 0"), None);
        let own = "ffffffffff600000-ffffffffff601000 r-xp 00000000 00:00 0 [vsyscall]";
        assert_eq!(readable(own), None);
        assert_eq!(readable(""), None);
        let all: Vec<_> = pieces((0x1000, 0x201000 + 0x3000)).collect();
        assert_eq!(all, [(0x1000, 0x201000), (0x201000, 0x204000)]);
    }

    #[test]
    fn a_page_of_another_process_is_read_or_it_says_why_not() {
        let here = 7u8;
        touch(std::process::id(), &raw const here as u64).unwrap();
        let error = touch(std::process::id(), 8).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EFAULT));
        // Nothing of ours is swapped, or little, and a process that has gone
        // has nothing.
        assert!(read_back(&[std::process::id(), u32::MAX], || true).is_ok());
    }
}
