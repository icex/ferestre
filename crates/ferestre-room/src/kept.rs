//! Files of the system and of the runtime as they were when a game was kept, so
//! that it finds them after an update. They lie beside the saves, each once, by
//! what is in it: several games, and most updates, share them.

use crate::record::{Entry, Hash};
use crate::sys;
use anyhow::{bail, ensure, Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// `ioctl(to, FICLONE, from)`: the same blocks, until one of the two is changed.
const FICLONE: libc::c_ulong = 0x4004_9409;
/// A folder with no more entries than this can be put together again.
const FEW: usize = 64;

pub struct Kept(pub PathBuf);

impl Kept {
    /// Of the saves in `place`.
    pub fn of(place: &Path) -> Kept {
        Kept(place.join("kept"))
    }

    /// With its permissions: CRIU wants them as they were, too.
    fn path(&self, hash: &Hash, entry: &Entry) -> PathBuf {
        self.0.join(format!("{hash}-{:o}", entry.permissions()))
    }

    pub fn has(&self, entry: &Entry) -> bool {
        let path = entry.hash.map(|hash| self.path(&hash, entry));
        path.and_then(|path| path.metadata().ok())
            .is_some_and(|it| it.len() == entry.size)
    }

    /// Have a copy of `from`, which is `entry`. It is on the disk for certain only
    /// once the save that needs it is.
    pub fn keep(&self, from: &Path, entry: &Entry) -> Result<()> {
        if self.has(entry) {
            return Ok(());
        }
        let hash = entry.hash.context("no hash")?;
        let part = self.copy(from, entry)?;
        if !entry.is_untouched(from) {
            let _ = std::fs::remove_file(&part);
            bail!("{} changed meanwhile", from.display());
        }
        Ok(std::fs::rename(&part, self.path(&hash, entry))?)
    }

    /// The same for one that may change at any moment. Returns the size and the hash of
    /// the copy.
    pub fn keep_as_it_is(&self, from: &Path, entry: &Entry) -> Result<(u64, Option<Hash>)> {
        let part = self.copy(from, entry)?;
        let mut file = File::open(&part)?;
        let hash = Hash::of(&mut file)?;
        std::fs::rename(&part, self.path(&hash, entry))?;
        Ok((file.metadata()?.len(), Some(hash)))
    }

    /// A copy that has no name of its own yet.
    fn copy(&self, from: &Path, entry: &Entry) -> Result<PathBuf> {
        static COPIES: AtomicU32 = AtomicU32::new(0);
        std::fs::create_dir_all(&self.0)?;
        let number = COPIES.fetch_add(1, Ordering::Relaxed);
        let part = self.0.join(format!("part{}-{number}", std::process::id()));
        let _ = std::fs::remove_file(&part);
        let copy = || -> Result<()> {
            let mut from = File::open(from)?;
            let mut file = File::options().write(true).create_new(true).open(&part)?;
            // Safety: two descriptors that are open.
            let same = unsafe { libc::ioctl(file.as_raw_fd(), FICLONE, from.as_raw_fd()) } == 0;
            if !same {
                std::io::copy(&mut from, &mut file)?;
            }
            std::fs::set_permissions(&part, PermissionsExt::from_mode(entry.permissions()))?;
            Ok(())
        };
        let done = copy().with_context(|| format!("keeping {}", from.display()));
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done.map(|()| part)
    }

    /// Delete what none of `wanted` needs.
    pub fn clean(&self, wanted: &BTreeSet<Hash>) {
        for entry in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let hash = name.split_once('-').and_then(|(hash, _)| Hash::parse(hash));
            if !hash.is_some_and(|hash| wanted.contains(&hash)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Read a copy from the disk, and not what the system still has of it in memory. One that is
    /// damaged is deleted, so that the next save makes it anew. One that cannot be read just now
    /// is not: an earlier save may need it.
    pub fn check_on_disk(&self, entry: &Entry) -> Result<()> {
        let hash = entry.hash.context("no hash")?;
        let path = self.path(&hash, entry);
        let mut file = File::open(&path)?;
        // Safety: a descriptor that is open. Only a hint: what is not written yet stays.
        unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        if Hash::of(&mut file)? != hash {
            let _ = std::fs::remove_file(&path);
            bail!("a kept system file is damaged");
        }
        Ok(())
    }

    /// The file with the content of `entry`, once that has been read and is right.
    pub fn checked(&self, entry: &Entry) -> Result<PathBuf> {
        let hash = entry.hash.context("no hash")?;
        let path = self.path(&hash, entry);
        let is = File::open(&path).and_then(|mut file| Hash::of(&mut file));
        ensure!(
            is.is_ok_and(|is| is == hash),
            "a kept system file is damaged"
        );
        Ok(path)
    }
}

/// In a new room: show it the old files `old` in place of what is there now, and
/// the folders `moved` at the paths where they were. `work` is an empty folder of
/// the save's, in the same file system as what is kept.
pub fn lay_over(
    kept: &Kept,
    old: &BTreeMap<PathBuf, Entry>,
    moved: &[(PathBuf, PathBuf)],
    work: &Path,
) -> Result<()> {
    for (was, is) in moved {
        appear(was, &sys::name_of(is)?)?;
    }
    // Last, as what is laid over a folder hides what was shown in it before. For the
    // missing ones too: CRIU compares devices, and a file below two layers has none
    // of its own.
    let mut shown: Vec<(&Path, &Entry)> = Vec::new();
    let mut missing: BTreeMap<PathBuf, Vec<(PathBuf, &Entry)>> = BTreeMap::new();
    for (path, entry) in old {
        // A link that leads elsewhere now can only be replaced with its folder.
        let is_there = path.symlink_metadata().is_ok_and(|now| now.is_file());
        if is_there && entry.link.is_none() {
            shown.push((path, entry));
        } else {
            let folder = path.parent().context("a file without a folder")?;
            let there = folder.ancestors().find(|it| it.is_dir()).unwrap_or(folder);
            // The room's own: an AppImage was mounted there, and is elsewhere now.
            if there.starts_with("/tmp") && !is_mounted_in_tmp(there) {
                std::fs::create_dir_all(folder)?;
                match &entry.link {
                    Some(target) => symlink(target, path)?,
                    None => {
                        File::create(path)?;
                        shown.push((path, entry));
                    }
                }
                continue;
            }
            let list = missing.entry(there.into()).or_default();
            list.push((path.clone(), entry));
            if entry.link.is_none() {
                shown.push((path, entry));
            }
        }
    }
    for (i, (folder, files)) in missing.iter().enumerate() {
        let above = work.join(i.to_string());
        for (path, entry) in files {
            let to = above.join(path.strip_prefix(folder)?);
            std::fs::create_dir_all(to.parent().unwrap_or(&above))?;
            match &entry.link {
                Some(target) => symlink(target, &to)?,
                None => std::fs::hard_link(kept.checked(entry)?, &to)?,
            }
        }
        cover(folder, &above)?;
    }
    for (i, (path, entry)) in shown.into_iter().enumerate() {
        let from = kept.checked(entry)?;
        if entry.is_cache() {
            let own = work.join(format!("own-{i}"));
            std::fs::copy(from, &own)?;
            sys::bind(own, path)?;
            continue;
        }
        sys::bind(from, path)?;
        // It is not only this game's.
        sys::only_read(path)?;
    }
    Ok(())
}

/// Whether a folder below `/tmp` is not the room's own.
fn is_mounted_in_tmp(folder: &Path) -> bool {
    let device = |path: &Path| path.metadata().map(|it| it.dev()).ok();
    device(folder) != device(Path::new("/tmp"))
}

/// Lay what is in `above` over `folder`, for reading.
fn cover(folder: &Path, above: &Path) -> Result<()> {
    let plain = |path: &Path| -> Result<String> {
        let text = path.to_str().context("a path that is no text")?;
        ensure!(!text.contains([':', ',', '\\']), "a path with a mark in it");
        Ok(text.to_string())
    };
    let layers = format!("lowerdir={}:{},userxattr", plain(above)?, plain(folder)?);
    sys::mount("overlay", folder, "overlay", libc::MS_RDONLY, &layers)
        .context("showing the game the old files")
}

/// Show the folder `from` at `path`, which may not be there.
fn appear(path: &Path, from: &impl AsRawFd) -> Result<()> {
    let from = PathBuf::from(format!("/proc/self/fd/{}", from.as_raw_fd()));
    if !path.exists() {
        let there = path.ancestors().skip(1).find(|it| it.is_dir());
        let there = there.context("a path without a folder")?.to_path_buf();
        // Only the room is to see it, so its folder is put together again there.
        let entries: Vec<_> = std::fs::read_dir(&there)?.collect::<std::io::Result<_>>()?;
        if entries.len() > FEW {
            bail!("The game's folder has moved.");
        }
        let mut all = Vec::new();
        for entry in entries {
            all.push((
                entry.path(),
                entry.file_type()?,
                sys::name_of(entry.path())?,
            ));
        }
        sys::mount(
            "room",
            &there,
            "tmpfs",
            libc::MS_NOSUID | libc::MS_NODEV,
            "mode=755",
        )?;
        for (path, kind, was) in all {
            if kind.is_symlink() {
                let link = PathBuf::from(format!("/proc/self/fd/{}", was.as_raw_fd()));
                if let Ok(target) = std::fs::read_link(link) {
                    symlink(target, &path)?;
                }
                continue;
            }
            if kind.is_dir() {
                std::fs::create_dir(&path)?;
            } else {
                File::create(&path)?;
            }
            sys::bind(format!("/proc/self/fd/{}", was.as_raw_fd()), &path)?;
        }
        std::fs::create_dir_all(path)?;
    }
    sys::bind(from, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_kept_once_and_goes_with_its_last_save() {
        let dir = tempfile::tempdir().unwrap();
        let kept = Kept::of(dir.path());
        let entry = |name: &str, content: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, content).unwrap();
            (path.clone(), Entry::of(&path, u64::MAX).unwrap())
        };
        let (a, one) = entry("a", "libc 1");
        let (b, same) = entry("b", "libc 1");
        let (c, other) = entry("c", "mesa");
        for (path, entry) in [(&a, &one), (&b, &same), (&c, &other)] {
            kept.keep(path, entry).unwrap();
        }
        assert_eq!(std::fs::read_dir(&kept.0).unwrap().count(), 2);
        // The update.
        std::fs::write(&a, "libc 2").unwrap();
        assert_eq!(
            std::fs::read(kept.checked(&one).unwrap()).unwrap(),
            b"libc 1"
        );
        kept.clean(&one.hash.into_iter().collect());
        assert!(kept.has(&one) && !kept.has(&other));

        let path = kept.checked(&one).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).unwrap();
        std::fs::write(&path, "libc X").unwrap();
        assert!(kept.checked(&one).is_err(), "damaged");
    }

    #[test]
    fn an_update_that_changes_one_file_and_takes_another_away_is_not_seen() {
        let dir = tempfile::tempdir().unwrap();
        let kept = Kept::of(dir.path());
        let system = dir.path().join("lib");
        let work = dir.path().join("work");
        for new in [&system, &work] {
            std::fs::create_dir(new).unwrap();
        }
        let mut old = BTreeMap::new();
        for name in ["libc.so.6", "libLLVM.so.23.1"] {
            let path = system.join(name);
            std::fs::write(&path, format!("old {name}")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
            let entry = Entry::of(&path, u64::MAX).unwrap();
            kept.keep(&path, &entry).unwrap();
            old.insert(path, entry);
        }
        std::fs::write(system.join("libc.so.6"), "new").unwrap();
        std::fs::remove_file(system.join("libLLVM.so.23.1")).unwrap();
        std::fs::write(system.join("libLLVM.so.23.2"), "new").unwrap();

        // Safety: the child only looks at files, and ends without the parent's exit.
        let child = unsafe { libc::fork() };
        if child == 0 {
            // Safety: no pointers.
            let alone = unsafe {
                let user = libc::getuid();
                let done = libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) == 0;
                done && std::fs::write("/proc/self/uid_map", format!("{user} {user} 1")).is_ok()
            };
            let is_private = || sys::mount("", "/", "", libc::MS_REC | libc::MS_PRIVATE, "");
            let code = if !alone || is_private().is_err() {
                2
            } else {
                let done = lay_over(&kept, &old, &[], &work);
                let is_old = |path: &PathBuf| {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    std::fs::read_to_string(path).is_ok_and(|it| it == format!("old {name}"))
                        && path.metadata().is_ok_and(|it| it.mode() & 0o7777 == 0o755)
                        && File::options().write(true).open(path).is_err()
                };
                i32::from(done.is_err() || !old.keys().all(is_old))
            };
            // Safety: ends the child only.
            unsafe { libc::_exit(code) };
        }
        let mut status = 0;
        // Safety: waits for the child from above.
        unsafe { libc::waitpid(child, &mut status, 0) };
        match libc::WEXITSTATUS(status) {
            2 => println!("not tried: this system does not let a program have its own mounts"),
            code => assert_eq!(code, 0),
        }
    }

    #[test]
    fn a_file_that_changes_while_it_is_kept_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        std::fs::write(&path, "one").unwrap();
        let entry = Entry::of(&path, u64::MAX).unwrap();
        std::fs::write(&path, "two").unwrap();
        let kept = Kept::of(dir.path());
        assert!(kept.keep(&path, &entry).is_err());
        assert!(std::fs::read_dir(&kept.0).unwrap().next().is_none());
    }
}
