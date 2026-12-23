//! Tells the runtime to keep controller input from the game.
//!
//! The launcher creates the file `input` in the launch's directory. Wine
//! reads it, and ignores it once the heartbeat is a second old, so a panel
//! that crashes gives the controller back.
//!
//! 64 bytes, little endian: "FBIN", u32 version = 1, u32 paused, u32
//! reserved, u64 heartbeat in CLOCK_MONOTONIC nanoseconds, zeros.

use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use anyhow::{bail, Result};

const SIZE: usize = 64;

pub struct PauseFile(*mut u8);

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
        let this = PauseFile(map.cast());
        if this.word(0).load(Ordering::Relaxed) != u32::from_ne_bytes(*b"FBIN")
            || u32::from_le(this.word(4).load(Ordering::Relaxed)) != 1
        {
            bail!("the input file has an unknown format");
        }
        Ok(this)
    }

    fn word(&self, offset: usize) -> &AtomicU32 {
        unsafe { &*self.0.add(offset).cast() }
    }

    /// Pauses the controller, or keeps it paused. Call at least every 250 ms.
    pub fn pause(&self) {
        let heartbeat: &AtomicU64 = unsafe { &*self.0.add(16).cast() };
        heartbeat.store(monotonic_ns().to_le(), Ordering::Release);
        self.word(8).store(1u32.to_le(), Ordering::Release);
    }

    pub fn resume(&self) {
        self.word(8).store(0, Ordering::Release);
    }
}

impl Drop for PauseFile {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0.cast(), SIZE) };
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
        file.pause();
        let bytes = dir.read();
        assert_eq!(&bytes[..16], b"FBIN\x01\0\0\0\x01\0\0\0\0\0\0\0");
        let beat = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        assert!((before..=monotonic_ns()).contains(&beat));
        assert!(bytes[24..].iter().all(|b| *b == 0));
        file.resume();
        assert_eq!(dir.read()[8..12], [0; 4]);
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
