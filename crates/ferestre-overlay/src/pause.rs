//! Tells the runtime to keep controller input from the game.
//!
//! The launcher creates the file `input` in the launch's directory. Wine
//! reads it, and ignores it once the heartbeat is a second old, so a panel
//! that crashes gives the controller back.
//!
//! GTK blocks for seconds while it sets up the graphics driver, so a thread
//! keeps the heartbeat. It does so only for a limited time after the last sign
//! of life from the main loop: a panel that hangs gives the controller back
//! too.
//!
//! 64 bytes, little endian: "FBIN", u32 version = 1, u32 paused, u32
//! reserved, u64 heartbeat in CLOCK_MONOTONIC nanoseconds, zeros.

use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::Thread;
use std::time::Duration;

use anyhow::{bail, Result};

const SIZE: usize = 64;

/// Well under the 250 ms the runtime is promised.
const BEAT: Duration = Duration::from_millis(100);
/// In place of a time: the thread is to end.
const END: u64 = u64::MAX;

struct Map(*mut u8);

// Only atomics are reached through it, and it is unmapped by its last owner.
unsafe impl Send for Map {}
unsafe impl Sync for Map {}

impl Map {
    fn word(&self, offset: usize) -> &AtomicU32 {
        unsafe { &*self.0.add(offset).cast() }
    }

    fn beat(&self) {
        let heartbeat: &AtomicU64 = unsafe { &*self.0.add(16).cast() };
        heartbeat.store(monotonic_ns().to_le(), Ordering::Release);
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0.cast(), SIZE) };
    }
}

pub struct PauseFile {
    map: Arc<Map>,
    /// The time the thread keeps the heartbeat up to. In the past while the
    /// controller is not paused.
    until: Arc<AtomicU64>,
    thread: Thread,
}

impl PauseFile {
    pub fn open(dir: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join("input"))?;
        let info = file.metadata()?;
        if !info.is_file() || info.len() != SIZE as u64 {
            bail!("the input file is not {SIZE} bytes");
        }
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                SIZE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error().into());
        }
        let map = Arc::new(Map(map.cast()));
        if map.word(0).load(Ordering::Relaxed) != u32::from_ne_bytes(*b"FBIN")
            || u32::from_le(map.word(4).load(Ordering::Relaxed)) != 1
        {
            bail!("the input file has an unknown format");
        }
        let until = Arc::new(AtomicU64::new(0));
        let thread = std::thread::Builder::new()
            .name("heartbeat".into())
            .spawn({
                let (map, until) = (map.clone(), until.clone());
                move || keep_beating(&map, &until)
            })?
            .thread()
            .clone();
        Ok(PauseFile { map, until, thread })
    }

    /// Pauses the controller, or keeps it paused, for this long unless called
    /// again.
    pub fn pause(&self, at_most: Duration) {
        self.map.beat();
        self.map.word(8).store(1u32.to_le(), Ordering::Release);
        let until = monotonic_ns() + at_most.as_nanos() as u64;
        self.until.store(until, Ordering::Release);
        self.thread.unpark();
    }

    pub fn resume(&self) {
        self.until.store(0, Ordering::Release);
        self.map.word(8).store(0, Ordering::Release);
    }
}

impl Drop for PauseFile {
    fn drop(&mut self) {
        self.resume();
        self.until.store(END, Ordering::Release);
        self.thread.unpark();
    }
}

/// Writes the heartbeat only, never the paused word: a beat that comes just
/// after `resume` then changes nothing.
fn keep_beating(map: &Map, until: &AtomicU64) {
    loop {
        match until.load(Ordering::Acquire) {
            END => return,
            until if monotonic_ns() < until => {
                map.beat();
                std::thread::park_timeout(BEAT);
            }
            _ => std::thread::park(),
        }
    }
}

fn monotonic_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new(name: &str, content: &[u8]) -> Self {
            let dir = std::env::temp_dir().join(format!("overlay-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("input"), content).unwrap();
            Dir(dir)
        }
        fn read(&self) -> Vec<u8> {
            std::fs::read(self.0.join("input")).unwrap()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fresh() -> Vec<u8> {
        let mut bytes = b"FBIN\x01\0\0\0".to_vec();
        bytes.resize(SIZE, 0);
        bytes
    }

    #[test]
    fn pauses_with_a_heartbeat_and_resumes() {
        let dir = Dir::new("pause", &fresh());
        let file = PauseFile::open(&dir.0).unwrap();
        let before = monotonic_ns();
        file.pause(Duration::from_secs(1));
        let bytes = dir.read();
        assert_eq!(&bytes[..16], b"FBIN\x01\0\0\0\x01\0\0\0\0\0\0\0");
        let beat = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        assert!((before..=monotonic_ns()).contains(&beat));
        assert!(bytes[24..].iter().all(|b| *b == 0));
        file.resume();
        assert_eq!(dir.read()[8..12], [0; 4]);
    }

    #[test]
    fn beats_by_itself_but_not_for_ever() {
        let dir = Dir::new("beat", &fresh());
        let file = PauseFile::open(&dir.0).unwrap();
        let age = || {
            let beat = u64::from_le_bytes(dir.read()[16..24].try_into().unwrap());
            Duration::from_nanos(monotonic_ns() - beat)
        };
        // The caller is stuck from here on.
        file.pause(Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(700));
        assert!(age() < Duration::from_millis(250), "{:?}", age());
        std::thread::sleep(Duration::from_millis(1000));
        assert!(age() > Duration::from_millis(500), "{:?}", age());
        // And when it is back, so is the heartbeat.
        file.pause(Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(500));
        assert!(age() < Duration::from_millis(250), "{:?}", age());
    }

    #[test]
    fn refuses_a_file_it_does_not_know() {
        let mut newer = fresh();
        newer[4] = 2;
        for (name, content) in [
            ("short", b"FBIN\x01\0\0\0".to_vec()),
            ("magic", vec![0; SIZE]),
            ("version", newer),
        ] {
            let dir = Dir::new(name, &content);
            assert!(PauseFile::open(&dir.0).is_err(), "{name}");
            assert_eq!(dir.read(), content);
        }
    }
}
