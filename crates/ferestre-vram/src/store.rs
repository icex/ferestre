//! A file that memory of a game is kept in.
//!
//! It has no name, so that it goes with the last process that has it open. It
//! holds pictures of what somebody did, so it is encrypted, with a key that is
//! never written to a file.

use crate::{broken, faults, Broken};
use anyhow::{bail, Context, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, Tag, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::sync::Mutex;

/// What stays free on the disk.
pub const KEEP_FREE: u64 = 2 << 30;
const TMPFS: i64 = 0x0102_1994;
const RAMFS: i64 = 0x8584_58f6;
const GETFLAGS: u64 = 0x8008_6601;
const SETFLAGS: u64 = 0x4008_6602;
/// On btrfs: written in place, and so without compression too.
const NO_COPY_ON_WRITE: i32 = 0x0080_0000;

/// What is needed to read the file again.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Secret {
    key: [u8; 32],
    /// For each piece, by its place in the file: whether it is as it was.
    seals: BTreeMap<u64, [u8; 16]>,
}

pub struct Store {
    pub file: File,
    /// Whether what is written goes around the page cache.
    is_direct: bool,
    cipher: LessSafeKey,
    secret: Mutex<Secret>,
}

/// Whether `size` more bytes can go to a file in `dir`: only on a disk, for the
/// file is there to free memory.
pub fn room(dir: &Path, size: u64) -> Result<()> {
    faults::pass()?;
    let path = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())?;
    // Safety: only numbers, and the call only writes to them.
    let info = unsafe {
        let mut info: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.as_ptr(), &mut info) != 0 {
            let error = std::io::Error::last_os_error();
            return Err(error).with_context(|| format!("cannot use {}", dir.display()));
        }
        info
    };
    if matches!(info.f_type, TMPFS | RAMFS) {
        bail!("{} is in memory, not on a disk", dir.display());
    }
    let free = info.f_bavail * info.f_bsize as u64;
    if free < size + KEEP_FREE {
        bail!(
            "{} has {} MB free, and {} MB are needed",
            dir.display(),
            free >> 20,
            (size + KEEP_FREE) >> 20
        );
    }
    Ok(())
}

impl Store {
    /// A new file in `dir` with room for `size` bytes, all of it taken now.
    pub fn new(dir: &Path, size: u64) -> Result<Store> {
        room(dir, size)?;
        let open = |flags| {
            File::options()
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_TMPFILE | flags)
                .open(dir)
        };
        // Around the page cache, which would only fill the memory again. Not
        // every file system can.
        let (file, is_direct) = match open(libc::O_DIRECT) {
            Ok(file) => (file, true),
            Err(_) => (
                open(0).with_context(|| format!("cannot make a file in {}", dir.display()))?,
                false,
            ),
        };
        let mut flags = 0i32;
        // Safety: both calls take a pointer to such a number, and `file` is open.
        let room = unsafe {
            if libc::ioctl(file.as_raw_fd(), GETFLAGS as _, &mut flags) == 0 {
                flags |= NO_COPY_ON_WRITE;
                libc::ioctl(file.as_raw_fd(), SETFLAGS as _, &flags);
            }
            faults::pass()?;
            libc::fallocate(file.as_raw_fd(), 0, 0, size.max(1) as i64)
        };
        if room != 0 {
            let error = std::io::Error::last_os_error();
            return Err(error).with_context(|| format!("no room in {}", dir.display()));
        }
        let mut secret = Secret::default();
        if SystemRandom::new().fill(&mut secret.key).is_err() {
            bail!("the system gives no random numbers");
        }
        let mut store = Store::open(file, secret)?;
        store.is_direct = is_direct;
        Ok(store)
    }

    pub fn open(file: File, secret: Secret) -> Result<Store> {
        let Ok(key) = UnboundKey::new(&AES_256_GCM, &secret.key) else {
            bail!("the key of the file is not one");
        };
        Ok(Store {
            file,
            is_direct: false,
            cipher: LessSafeKey::new(key),
            secret: Mutex::new(secret),
        })
    }

    /// All is written, `size` bytes. Give the rest of the file back, and have what
    /// is still on its way to the disk arrive there: what fails after the game has
    /// given its memory back could not be made up for.
    pub fn finish(&self, size: u64) -> Result<()> {
        faults::pass()?;
        self.file.set_len(size)?;
        if !self.is_direct {
            self.file
                .sync_data()
                .context("cannot write the game's memory to the disk")?;
            // Safety: a plain call. It is only a wish.
            unsafe { libc::posix_fadvise(self.file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        }
        Ok(())
    }

    pub fn secret(&self) -> Secret {
        self.secret.lock().expect("nobody panics with it").clone()
    }

    /// Encrypt `content` where it is, and write it to `at`. Each place is written
    /// once with a key, so its number is a nonce that is never used again.
    pub fn write(&self, at: u64, content: &mut [u8]) -> Result<()> {
        faults::pass()?;
        let sealed = self
            .cipher
            .seal_in_place_separate_tag(nonce(at), Aad::empty(), content);
        let Ok(seal) = sealed else {
            bail!("cannot encrypt the game's memory");
        };
        let seal = seal.as_ref().try_into().expect("a seal has 16 bytes");
        let mut secret = self.secret.lock().expect("nobody panics with it");
        secret.seals.insert(at, seal);
        drop(secret);
        self.file
            .write_all_at(content, at)
            .context("cannot write the game's memory to the disk")
    }

    pub fn read(&self, at: u64, content: &mut [u8]) -> Result<()> {
        faults::pass()?;
        self.file
            .read_exact_at(content, at)
            .map_err(broken::by_the_disk)?;
        let secret = self.secret.lock().expect("nobody panics with it");
        let seal = secret.seals.get(&at).copied();
        drop(secret);
        let seal = Tag::from(seal.context(Broken::Damaged)?);
        let opened =
            self.cipher
                .open_in_place_separate_tag(nonce(at), Aad::empty(), seal, content, 0..);
        if opened.is_err() {
            bail!(Broken::Damaged);
        }
        Ok(())
    }
}

fn nonce(at: u64) -> Nonce {
    let mut bytes = [0; 12];
    bytes[..8].copy_from_slice(&at.to_le_bytes());
    Nonce::assume_unique_for_key(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory that a file opened with `O_DIRECT` takes.
    #[repr(align(4096))]
    struct Pages([u8; 8192]);

    fn dir() -> tempfile::TempDir {
        // Not `/tmp`, which may be in memory.
        tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap()
    }

    #[test]
    fn what_was_written_is_read_and_is_not_plain_on_the_disk() {
        let dir = dir();
        let store = Store::new(dir.path(), 16384).unwrap();
        let mut pages = Pages([7; 8192]);
        store.write(4096, &mut pages.0).unwrap();
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        let mut raw = Pages([0; 8192]);
        store.file.read_exact_at(&mut raw.0, 4096).unwrap();
        assert!(raw.0.iter().filter(|byte| **byte == 7).count() < 200);

        let again = Store::open(store.file.try_clone().unwrap(), store.secret()).unwrap();
        again.read(4096, &mut pages.0).unwrap();
        assert_eq!(pages.0, [7; 8192]);
        assert!(again.read(0, &mut pages.0).is_err());

        raw.0[100] ^= 1;
        store.file.write_all_at(&raw.0, 4096).unwrap();
        let error = again.read(4096, &mut pages.0).unwrap_err();
        assert_eq!(Broken::of(&error), Some(Broken::Damaged));
    }

    #[test]
    fn memory_and_a_full_disk_are_refused() {
        let error = room(Path::new("/dev/shm"), 0).unwrap_err();
        assert!(error.to_string().contains("in memory"), "{error}");
        let dir = dir();
        let error = room(dir.path(), 1 << 60).unwrap_err();
        assert!(error.to_string().contains("free"), "{error}");
        assert!(Store::new(dir.path(), 1 << 60).is_err());
    }
}
