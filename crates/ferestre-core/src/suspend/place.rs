//! Where a suspended game goes: to a folder on a disk, or nowhere, which leaves
//! it in memory.
//!
//! [`Places::find`] is asked once for each suspend, and what it says holds for
//! that game until it is back: a place that is changed later does not touch it.
//! Whoever writes anything of a game takes [`Place::folder`], and writes nothing
//! where there is none.
//!
//! The player's choice comes first (`[suspend-games]` in the settings). Without
//! one it is a folder on an NVMe drive: Ferestre's own, else the one for games,
//! else one on another such drive. Where there is none, nothing is written.
//!
//! A place that cannot be used is never replaced by another disk: the game stays
//! in memory, and the player is told.

use super::drive::{Drive, Drives, Mount};
use super::DirBuilderExt;
use crate::human_bytes;
use crate::paths::Paths;
use crate::settings::{self, SuspendTo};
use anyhow::{bail, Result};
use std::fs::File;
use std::io::{Error, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// For tests: stands in for `/sys`.
const SYS_ENV: &str = "FERESTRE_SYS_DIR";
/// How long a drive may take to answer. A hard disk that sleeps needs some
/// seconds, and a network drive that is not there never does.
const ANSWERS_WITHIN: Duration = Duration::from_secs(15);

/// A folder that can be written to now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub drive: Drive,
    pub free: u64,
    /// Whether a file there can be written around the page cache. Otherwise what
    /// is written takes memory first.
    pub direct: bool,
}

impl Folder {
    pub fn text(&self) -> String {
        format!("{}, {} free", self.drive.text(), human_bytes(self.free))
    }
}

/// Why a folder cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Gone,
    InMemory,
    ReadOnly,
    NotYours,
    /// Its file system has no files without a name.
    Unfit,
    /// The same of a network drive: NFS.
    UnfitNetwork,
    Full(u64),
    Silent,
    Other(String),
}

impl Problem {
    /// To go after the folder's name.
    pub fn text(&self) -> String {
        match self {
            Problem::Gone => "is not there. Its drive may not be connected".into(),
            Problem::InMemory => "is in memory, not on a drive".into(),
            Problem::ReadOnly => "can only be read".into(),
            Problem::NotYours => "is not a folder you can write to".into(),
            Problem::Unfit => {
                "is on a drive whose format (file system) does not work for this".into()
            }
            Problem::UnfitNetwork => "is on a network drive that does not work for this".into(),
            Problem::Full(free) => format!("is full: {} are free", human_bytes(*free)),
            Problem::Silent => "does not answer".into(),
            Problem::Other(error) => format!("cannot be used: {error}"),
        }
    }
}

/// Why a suspended game stays in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InMemory {
    Chosen,
    /// Nothing was chosen, and there is no NVMe drive that could be written to.
    NoNvme,
    Unusable(PathBuf, Problem),
    /// The settings cannot be read.
    Unread(String),
    /// It was written to a disk whole, as the computer was to shut down.
    Saved,
}

/// Why nothing else of such a game is on a disk.
pub(super) const SAVED: &str = "it was saved for a shutdown";

/// Where a suspended game goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Disk(Folder),
    Memory(InMemory),
}

impl Place {
    /// Where to write what a suspended game has in memory. With `None` nothing of
    /// it may be written to a disk.
    pub fn folder(&self) -> Option<&Path> {
        match self {
            Place::Disk(folder) => Some(&folder.path),
            Place::Memory(_) => None,
        }
    }

    /// Why nothing is written.
    pub fn in_memory_because(&self) -> Option<String> {
        let Place::Memory(why) = self else {
            return None;
        };
        Some(match why {
            InMemory::Chosen => "you chose memory only".into(),
            InMemory::NoNvme => "no NVMe drive was found that you can write to".into(),
            InMemory::Unusable(path, why) => format!("{} {}", path.display(), why.text()),
            InMemory::Saved => SAVED.into(),
            InMemory::Unread(error) => format!("Settings cannot be read ({error})"),
        })
    }

    /// Whether the games should be on a disk, and are not.
    pub fn is_fallback(&self) -> bool {
        matches!(
            self,
            Place::Memory(InMemory::Unusable(..) | InMemory::Unread(_))
        )
    }

    /// What the player has to know about this place.
    pub fn warning(&self) -> Option<String> {
        match self {
            Place::Disk(folder) => folder.drive.warning().map(str::to_string),
            Place::Memory(_) => {
                let why = self.in_memory_because().filter(|_| self.is_fallback())?;
                Some(format!("{why}. For now suspended games stay in memory."))
            }
        }
    }
}

/// What [`Place`] depends on.
#[derive(Debug, Clone)]
pub struct Places {
    config: PathBuf,
    /// Ferestre's own folder.
    own: PathBuf,
    games: PathBuf,
    sys: PathBuf,
    /// With less free than this a folder is full.
    least: u64,
}

impl Places {
    pub fn of(paths: &Paths) -> Places {
        Places {
            config: paths.config_dir().into(),
            own: paths.state_dir().join("game-scopes"),
            games: paths.games_dir().into(),
            sys: paths.var(SYS_ENV).unwrap_or("/sys").into(),
            least: ferestre_vram::KEEP_FREE,
        }
    }

    /// Where a game that is suspended now goes. Asks the drives, so not for the
    /// thread that draws a window.
    pub fn find(&self) -> Place {
        let to = match settings::suspend_to(&self.config) {
            Ok(to) => to,
            Err(error) => return Place::Memory(InMemory::Unread(format!("{error:#}"))),
        };
        if to.disk == Some(false) {
            return Place::Memory(InMemory::Chosen);
        }
        let path = to.folder.clone().unwrap_or_else(|| self.own.clone());
        let places = self.clone();
        within(ANSWERS_WITHIN, move || places.find_for(&to))
            .unwrap_or(Place::Memory(InMemory::Unusable(path, Problem::Silent)))
    }

    fn find_for(&self, to: &SuspendTo) -> Place {
        let drives = Drives::look(&self.sys);
        let (path, found) = if let Some(path) = &to.folder {
            (
                path.clone(),
                self.look(&drives, path, to.mounted_at.as_deref()),
            )
        } else if let Some(found) = self.default(&drives) {
            found
        } else if to.disk == Some(true) {
            (self.own.clone(), self.look(&drives, &self.own, None))
        } else {
            return Place::Memory(InMemory::NoNvme);
        };
        match found {
            Ok(folder) => Place::Disk(folder),
            Err(why) => Place::Memory(InMemory::Unusable(path, why)),
        }
    }

    /// The first folder on an NVMe drive. One that is only full now stays it: the
    /// games do not go to another drive one day because of that.
    fn default(&self, drives: &Drives) -> Option<(PathBuf, Result<Folder, Problem>)> {
        self.nvme_folders(drives).next()
    }

    fn nvme_folders<'a>(
        &'a self,
        drives: &'a Drives,
    ) -> impl Iterator<Item = (PathBuf, Result<Folder, Problem>)> + 'a {
        // Ours can be made. Nobody else's is.
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.own);
        let is_nvme = |mount: &&Mount| drives.under(mount) == Drive::Nvme;
        let others = drives.mounts.iter().filter(is_nvme).flat_map(|mount| {
            let is_root = mount.at == Path::new("/");
            let shared = is_root.then(|| PathBuf::from("/var/tmp"));
            [Some(mount.at.clone()), shared].into_iter().flatten()
        });
        let all = [self.own.clone(), self.games.clone()]
            .into_iter()
            .chain(others);
        let mut seen = Vec::new();
        all.filter_map(move |path| {
            let mount = drives.mount_of(&path).filter(is_nvme)?;
            // One folder for each file system.
            if seen.contains(&mount.device) {
                return None;
            }
            let found = self.look(drives, &path, None);
            match &found {
                Ok(_) | Err(Problem::Full(_)) => {}
                // Something may have gone wrong with the drive just now.
                Err(Problem::ReadOnly | Problem::Other(_))
                    if path == self.own || path == self.games => {}
                Err(_) => return None,
            }
            seen.push(mount.device.clone());
            Some((path, found))
        })
    }

    /// A folder for suspended games on each NVMe drive that the player can write
    /// to, the default one first.
    pub fn nvme(&self) -> Vec<Folder> {
        let places = self.clone();
        let all = move || {
            let drives = Drives::look(&places.sys);
            let folders = places.nvme_folders(&drives);
            folders.filter_map(|(_, found)| found.ok()).collect()
        };
        within(ANSWERS_WITHIN, all).unwrap_or_default()
    }

    /// Whether what is written to this folder, or to the one that it will be in, goes to an SSD.
    pub fn is_on_ssd(&self, folder: &Path) -> bool {
        let there = folder.ancestors().find(|it| it.is_dir());
        let drives = Drives::look(&self.sys);
        let mount = there.and_then(|it| drives.mount_of(it));
        mount.is_some_and(|it| matches!(drives.under(it), Drive::Nvme | Drive::SataSsd))
    }

    /// Whether this folder is in memory, so that what is there is on no disk.
    pub(super) fn is_in_memory(&self, folder: &Path) -> bool {
        let drives = Drives::look(&self.sys);
        let mount = drives.mount_of(folder);
        mount.is_some_and(|mount| drives.under(mount) == Drive::Memory)
    }

    /// Have suspended games go to `folder` from now on, if they can.
    pub fn choose(&self, folder: &Path) -> Result<Folder> {
        let places = self.clone();
        let path = std::path::absolute(folder)?;
        let asked = path.clone();
        let found = within(ANSWERS_WITHIN, move || {
            let drives = Drives::look(&places.sys);
            let mounted_at = drives.mount_of(&asked).map(|mount| mount.at.clone());
            (places.look(&drives, &asked, None), mounted_at)
        });
        let (found, mounted_at) = found.unwrap_or((Err(Problem::Silent), None));
        match found {
            Ok(folder) => {
                let to = SuspendTo {
                    disk: Some(true),
                    folder: Some(path),
                    mounted_at,
                };
                settings::set_suspend_to(&self.config, &to)?;
                Ok(folder)
            }
            Err(why) => bail!("{} {}. Choose another folder", path.display(), why.text()),
        }
    }

    /// Whether anything may go to a disk, from now on. A folder that was chosen
    /// is kept.
    pub fn allow_disk(&self, disk: bool) -> Result<()> {
        let to = settings::suspend_to(&self.config).unwrap_or_default();
        let disk = Some(disk);
        settings::set_suspend_to(&self.config, &SuspendTo { disk, ..to })
    }

    /// Go by the default folder again, or by the default altogether.
    pub fn forget_choice(&self, only_folder: bool) -> Result<()> {
        let disk = settings::suspend_to(&self.config)
            .ok()
            .and_then(|to| to.disk);
        let disk = disk.filter(|_| only_folder);
        let to = SuspendTo {
            disk,
            ..Default::default()
        };
        settings::set_suspend_to(&self.config, &to)
    }

    /// Whether a game can go to `path` now, on the drive mounted at `mounted_at` if
    /// that is known.
    fn look(
        &self,
        drives: &Drives,
        path: &Path,
        mounted_at: Option<&Path>,
    ) -> Result<Folder, Problem> {
        let info = std::fs::metadata(path).map_err(|error| problem(&error))?;
        if !info.is_dir() {
            return Err(Problem::Gone);
        }
        let mount = drives.mount_of(path);
        if mounted_at.is_some_and(|at| mount.is_none_or(|mount| mount.at != at)) {
            return Err(Problem::Gone);
        }
        let drive = mount.map_or(Drive::Unknown, |mount| drives.under(mount));
        if drive == Drive::Memory {
            return Err(Problem::InMemory);
        }
        let (free, is_read_only) = room(path).map_err(|error| problem(&error))?;
        if is_read_only {
            return Err(Problem::ReadOnly);
        }
        let direct = write(path, libc::O_DIRECT).is_ok();
        if !direct {
            write(path, 0).map_err(|error| match problem(&error) {
                Problem::Full(_) => Problem::Full(free),
                Problem::Unfit if drive == Drive::Network => Problem::UnfitNetwork,
                other => other,
            })?;
        }
        if free < self.least {
            return Err(Problem::Full(free));
        }
        Ok(Folder {
            path: path.into(),
            drive,
            free,
            direct,
        })
    }
}

/// What `work` gives, if that does not take longer. It is left alone otherwise.
pub(super) fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (send, receive) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new().name("place".into());
    let thread = thread.spawn(move || {
        let _ = send.send(work());
    });
    thread.ok()?;
    receive.recv_timeout(limit).ok()
}

/// Bytes that are free for the player, and whether nothing can be written.
fn room(path: &Path) -> std::io::Result<(u64, bool)> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    // Safety: only numbers, and the call only writes to them.
    let info = unsafe {
        let mut info: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut info) != 0 {
            return Err(Error::last_os_error());
        }
        info
    };
    let free = (info.f_bavail as u64).saturating_mul(info.f_frsize as u64);
    Ok((free, info.f_flag & libc::ST_RDONLY != 0))
}

/// Try it with one page, in a file without a name: it is gone at once. Its room is
/// taken first, as [`ferestre_vram`] does.
fn write(folder: &Path, flags: i32) -> std::io::Result<()> {
    #[repr(align(4096))]
    struct Page([u8; 4096]);
    let file = File::options()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE | flags)
        .open(folder)?;
    // Safety: a plain call, and `file` is open.
    if unsafe { libc::fallocate(file.as_raw_fd(), 0, 0, 4096) } != 0 {
        return Err(Error::last_os_error());
    }
    file.write_all_at(&Page([0; 4096]).0, 0)
}

fn problem(error: &Error) -> Problem {
    match (error.kind(), error.raw_os_error()) {
        (ErrorKind::NotFound | ErrorKind::NotADirectory, _) => Problem::Gone,
        (ErrorKind::PermissionDenied, _) => Problem::NotYours,
        (ErrorKind::ReadOnlyFilesystem, _) => Problem::ReadOnly,
        (ErrorKind::StorageFull | ErrorKind::QuotaExceeded, _) => Problem::Full(0),
        (_, Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL)) => Problem::Unfit,
        _ => Problem::Other(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::drive::tests::Sys;
    use super::*;

    const NVME: &str = "pci0000:00/nvme/nvme0/nvme0n1";
    const HARD: &str = "pci0000:00/ata1/host1/block/sdb";

    /// A computer whose only drive, the one that the tests are on, is at `path`.
    /// `None` if they are on something that has no block device.
    fn computer(path: &str) -> Option<(tempfile::TempDir, Sys, Places)> {
        let home = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let sys = Sys::new();
        let drives = Drives::look(sys.0.path());
        let mount = drives.mount_of(home.path()).unwrap();
        if mount.device.starts_with("0:") {
            return None;
        }
        sys.device(&mount.device, path, &[("queue/rotational", "1")]);
        let at = |name: &str| home.path().join(name);
        std::fs::create_dir(at("games")).unwrap();
        let places = Places {
            config: at("config"),
            own: at("state/game-scopes"),
            games: at("games"),
            sys: sys.0.path().into(),
            least: 0,
        };
        Some((home, sys, places))
    }

    fn disk(place: Place) -> Folder {
        match place {
            Place::Disk(folder) => folder,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_default_is_an_nvme_drive_and_else_memory() {
        let Some((_home, _sys, places)) = computer(NVME) else {
            return;
        };
        let own = disk(places.find());
        assert_eq!(
            (own.path.as_path(), own.drive),
            (places.own.as_path(), Drive::Nvme)
        );
        assert_eq!(Place::Disk(own).warning(), None);
        // One for each drive.
        assert_eq!(places.nvme().len(), 1);

        let (_home, _sys, places) = computer(HARD).unwrap();
        assert_eq!(places.find(), Place::Memory(InMemory::NoNvme));
        assert_eq!(places.find().folder(), None);
        assert!(!places.find().is_fallback() && places.nvme().is_empty());
        places.allow_disk(true).unwrap();
        let own = disk(places.find());
        assert_eq!(
            (own.path.as_path(), own.drive),
            (places.own.as_path(), Drive::HardDisk)
        );
        assert!(Place::Disk(own).warning().unwrap().contains("hard disk"));
    }

    /// The home folder is no place for it, but the games are on an NVMe drive.
    #[test]
    fn the_games_folder_comes_after_ferestres_own() {
        let Some((_home, _sys, mut places)) = computer(NVME) else {
            return;
        };
        places.own = "/proc/ferestre".into();
        assert_eq!(disk(places.find()).path, places.games);
    }

    #[test]
    fn a_chosen_folder_is_used_or_none() {
        let Some((home, _sys, places)) = computer(NVME) else {
            return;
        };
        let folder = home.path().join("chosen");
        assert!(places.choose(&folder).is_err(), "it is not made");
        std::fs::create_dir(&folder).unwrap();
        places.choose(&folder).unwrap();
        assert_eq!(disk(places.find()).path, folder);

        places.allow_disk(false).unwrap();
        assert_eq!(places.find(), Place::Memory(InMemory::Chosen));
        places.allow_disk(true).unwrap();
        assert_eq!(disk(places.find()).path, folder, "it is remembered");

        std::fs::remove_dir(&folder).unwrap();
        let gone = places.find();
        assert_eq!(
            gone,
            Place::Memory(InMemory::Unusable(folder.clone(), Problem::Gone))
        );
        assert!(gone.is_fallback() && gone.warning().unwrap().contains("not there"));

        // The folder is there, but on the drive below the one that has gone.
        std::fs::create_dir(&folder).unwrap();
        let mut to = settings::suspend_to(&places.config).unwrap();
        to.mounted_at = Some(home.path().into());
        settings::set_suspend_to(&places.config, &to).unwrap();
        assert!(places.find().is_fallback());

        places.forget_choice(true).unwrap();
        assert_eq!(disk(places.find()).path, places.own);
        std::fs::create_dir_all(&places.config).unwrap();
        std::fs::write(
            places.config.join(settings::FILE),
            "[suspend-games]\nto = 1",
        )
        .unwrap();
        assert!(places.find().is_fallback() && places.find().folder().is_none());
    }

    #[test]
    fn a_full_drive_is_not_replaced_by_another_one() {
        let Some((home, _sys, mut places)) = computer(NVME) else {
            return;
        };
        places.least = u64::MAX;
        // The games folder comes next, and others after that.
        let default = places.find();
        assert!(default.is_fallback() && default.folder().is_none());
        let says = default.warning().unwrap();
        assert!(says.contains("game-scopes is full"), "{says}");
        let to = SuspendTo {
            folder: Some(home.path().into()),
            ..Default::default()
        };
        settings::set_suspend_to(&places.config, &to).unwrap();
        assert!(places.find().is_fallback());
    }

    #[test]
    fn memory_and_what_cannot_be_written_to_are_refused() {
        let Some((_home, _sys, places)) = computer(NVME) else {
            return;
        };
        let error = places.choose(Path::new("/dev/shm")).unwrap_err();
        assert!(error.to_string().contains("in memory"), "{error}");
        assert!(places.choose(Path::new("/proc")).is_err());
        let file = places.games.join("file");
        std::fs::write(&file, "").unwrap();
        assert!(places.choose(&file).is_err());
        assert!(!places.config.exists(), "nothing is kept");
    }

    #[test]
    fn a_drive_that_does_not_answer_is_not_waited_for() {
        let slow = || std::thread::sleep(Duration::from_secs(5));
        assert_eq!(within(Duration::from_millis(20), slow), None);
        assert_eq!(within(Duration::from_secs(5), || 1), Some(1));
    }

    #[test]
    fn each_error_has_its_words() {
        let of = |number| problem(&Error::from_raw_os_error(number));
        for (number, is, says) in [
            (libc::ENOENT, Problem::Gone, "not there"),
            (libc::EROFS, Problem::ReadOnly, "only be read"),
            (libc::EACCES, Problem::NotYours, "you can write to"),
            (libc::ENOSPC, Problem::Full(0), "full"),
            (libc::EDQUOT, Problem::Full(0), "full"),
            (libc::EOPNOTSUPP, Problem::Unfit, "file system"),
        ] {
            assert_eq!(of(number), is);
            assert!(is.text().contains(says), "{}", is.text());
        }
        assert!(matches!(of(libc::EIO), Problem::Other(_)));
    }
}
