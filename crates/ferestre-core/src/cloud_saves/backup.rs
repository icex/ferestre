//! Copies of whole states, made before anything is replaced.
//!
//! ```text
//! <number>/backup.json     what it is, and the hash of each file
//! <number>/wgs/            the folder of this PC as it was, damaged or not
//! <number>/snapshot.json   or a state of the cloud, in the client's form,
//! <number>/blobs/          and its parts
//! ```
//!
//! A backup counts once it was flushed, read back and renamed into place. The
//! order is that of the numbers: a clock can be wrong.

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::state::State;
use super::step;
use super::wgs::{self, Local};

const SCHEMA: u32 = 1;
/// How many are kept of one game and Player.
const KEEP: usize = 10;
/// How long the saves that were not chosen are kept in any case.
const KEEP_CHOICE: u64 = 30 * 24 * 60 * 60;
/// Above this the oldest go first.
const KEEP_BYTES: u64 = 1 << 30;
/// What is left free on a disk.
const SPARE: u64 = 64 << 20;

/// Why a backup was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// Something was downloaded over it.
    Download,
    /// Something is uploaded over it.
    Upload,
    /// The player chose between two saves.
    Choice,
    /// Both sides had it before the game was played.
    Played,
    /// Another backup was put back.
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Pc,
    Cloud,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Copied {
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    schema: u32,
    /// The name of its folder.
    #[serde(skip)]
    pub number: u32,
    pub why: Why,
    pub side: Side,
    pub time: u64,
    pub game_version: Option<String>,
    /// None for a folder that could not be read as saves.
    pub digest: Option<String>,
    /// When the latest of its saves was made: 100 ns since 1601.
    #[serde(default)]
    pub saved: u64,
    files: BTreeMap<String, Copied>,
}

impl Backup {
    pub fn size(&self) -> u64 {
        self.files.values().map(|file| file.size).sum()
    }
}

/// Saves, and where the parts of them are by SHA-256.
#[derive(Clone, Debug)]
pub struct Content {
    pub state: State,
    pub files: BTreeMap<String, PathBuf>,
}

impl Content {
    pub fn file(&self, hash: &str) -> Option<PathBuf> {
        self.files.get(hash).cloned()
    }
}

/// What a new backup is told.
#[derive(Clone, Debug)]
pub struct Note<'a> {
    pub why: Why,
    pub now: u64,
    pub game_version: Option<&'a str>,
}

/// There is not enough room on the disk.
#[derive(Debug)]
pub struct NoRoom;

impl std::fmt::Display for NoRoom {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "not enough room on the disk")
    }
}

impl std::error::Error for NoRoom {}

/// Whether `size` more fits below `dir`, which may not be there yet.
pub fn check_room(dir: &Path, size: u64) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let dir = dir.ancestors().find(|dir| dir.exists());
    let dir = dir.context("no folder to write to")?;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
    // Safety: a path that ends in a zero, and a struct that the call fills in.
    let mut found: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut found) } != 0 {
        return Err(std::io::Error::last_os_error()).context("looking for room on the disk");
    }
    #[allow(clippy::unnecessary_cast)]
    let free = (found.f_bavail as u64).saturating_mul(found.f_frsize as u64);
    match free >= size.saturating_add(SPARE) {
        true => Ok(()),
        false => Err(NoRoom.into()),
    }
}

/// The backups of one game and Player.
#[derive(Clone, Debug)]
pub struct Backups(PathBuf);

impl Backups {
    pub fn new(folder: PathBuf) -> Self {
        Self(folder)
    }

    /// The numbers that are taken, also by one that cannot be read.
    fn numbers(&self) -> Vec<u32> {
        let mut numbers: Vec<u32> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect();
        numbers.sort_unstable();
        numbers
    }

    fn dir(&self, number: u32) -> PathBuf {
        self.0.join(format!("{number:06}"))
    }

    pub fn get(&self, number: u32) -> Option<Backup> {
        let bytes = std::fs::read(self.dir(number).join("backup.json")).ok()?;
        let mut backup: Backup = serde_json::from_slice(&bytes).ok()?;
        backup.number = number;
        let are_ours = backup.files.keys().all(|name| is_plain(name));
        (backup.schema == SCHEMA && are_ours).then_some(backup)
    }

    /// All that can be read, the oldest first.
    pub fn all(&self) -> Vec<Backup> {
        let numbers = self.numbers().into_iter();
        numbers.filter_map(|number| self.get(number)).collect()
    }

    /// Whether a backup has the state with this digest, with all its files.
    pub fn has(&self, digest: &str) -> bool {
        self.find(digest).is_some()
    }

    fn find(&self, digest: &str) -> Option<u32> {
        let has_all = |backup: &Backup| {
            let dir = self.dir(backup.number);
            backup.files.iter().all(|(name, file)| {
                std::fs::metadata(dir.join(name)).is_ok_and(|it| it.len() == file.size)
            })
        };
        let mut all = self.all().into_iter().rev();
        let found = all.find(|it| it.digest.as_deref() == Some(digest) && has_all(it));
        found.map(|it| it.number)
    }

    /// The same for a state that is about to be replaced. Its backup becomes the
    /// newest: it can be an old one, which would be the next to be deleted.
    pub fn renew(&self, digest: &str) -> bool {
        let Some(number) = self.find(digest) else {
            return false;
        };
        let newest = self.numbers().last().copied().unwrap_or(number);
        if number != newest {
            // Where it was is as good if this does not work.
            let _ = std::fs::rename(self.dir(number), self.dir(newest + 1));
            crate::cache::sync_directory(&self.0);
        }
        true
    }

    /// Copy a folder of this PC as it is, without what XGameSaveFiles has.
    pub fn of_folder(&self, leaf: &Path, local: &Local, note: &Note) -> Result<u32> {
        let mut files = Vec::new();
        walk(leaf, Path::new(""), &mut files)?;
        let files = files
            .into_iter()
            .map(|name| (leaf.join(&name), Path::new("wgs").join(name)));
        let state = local.whole().map(|whole| &whole.state);
        self.make(files.collect(), None, Side::Pc, state, note)
    }

    /// Keep a state of the cloud.
    pub fn of_cloud(&self, content: &Content, note: &Note) -> Result<u32> {
        let hashes: BTreeSet<&str> = content
            .state
            .containers
            .iter()
            .flat_map(|container| &container.blobs)
            .map(|blob| blob.sha256.as_str())
            .collect();
        let files = hashes.into_iter().map(|hash| {
            let from = content.file(hash).context("a part of a save is missing")?;
            Ok((from, Path::new("blobs").join(hash)))
        });
        let files = files.collect::<Result<_>>()?;
        self.make(
            files,
            Some(&content.state),
            Side::Cloud,
            Some(&content.state),
            note,
        )
    }

    fn make(
        &self,
        files: Vec<(PathBuf, PathBuf)>,
        snapshot: Option<&State>,
        side: Side,
        state: Option<&State>,
        note: &Note,
    ) -> Result<u32> {
        wgs::make_dir(&self.0)?;
        let mut size = 0;
        for (from, _) in &files {
            size += std::fs::metadata(from)?.len();
        }
        check_room(&self.0, size)?;
        // Of one that was cut short.
        for entry in std::fs::read_dir(&self.0)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with(".new") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        let part = self.0.join(".new");
        wgs::make_dir(&part)?;
        let mut copied = BTreeMap::new();
        for (from, name) in &files {
            step("backup file");
            let to = part.join(name);
            wgs::make_dir(to.parent().context("a file without a folder")?)?;
            let (_, sha256) = wgs::hash_file(from)?;
            wgs::copy_new(from, &to)?;
            let name = name.to_str().context("a file with an unusual name")?;
            let size = std::fs::metadata(&to)?.len();
            copied.insert(name.to_string(), Copied { size, sha256 });
        }
        if let Some(snapshot) = snapshot {
            let bytes = serde_json::to_vec(snapshot)?;
            wgs::write_new(&part.join("snapshot.json"), &bytes)?;
            let file = Copied {
                size: bytes.len() as u64,
                sha256: wgs::sha256(&bytes),
            };
            copied.insert("snapshot.json".into(), file);
        }
        let number = self.numbers().last().map_or(1, |last| last + 1);
        let backup = Backup {
            schema: SCHEMA,
            number,
            why: note.why,
            side,
            time: note.now,
            game_version: note.game_version.map(str::to_string),
            digest: state.map(State::digest),
            saved: state.map_or(0, State::time),
            files: copied,
        };
        wgs::write_new(&part.join("backup.json"), &serde_json::to_vec(&backup)?)?;
        check(&part, &backup)?;
        sync_dirs(&part)?;
        step("backup made");
        std::fs::rename(&part, self.dir(number))?;
        crate::cache::sync_directory(&self.0);
        Ok(number)
    }

    /// What a backup holds, once all of it was read and is right.
    pub fn open(&self, number: u32) -> Result<Content> {
        let backup = self.get(number).context("There is no such backup")?;
        let dir = self.dir(number);
        check(&dir, &backup)?;
        let content = match backup.side {
            Side::Cloud => {
                let bytes = std::fs::read(dir.join("snapshot.json"))?;
                let state: State = serde_json::from_slice(&bytes)?;
                let blobs = state.containers.iter().flat_map(|it| &it.blobs);
                let files = blobs
                    .map(|blob| (blob.sha256.clone(), dir.join("blobs").join(&blob.sha256)))
                    .collect();
                Content { state, files }
            }
            Side::Pc => match wgs::read(&dir.join("wgs"))? {
                Local::Whole(whole) => Content {
                    state: whole.state,
                    files: whole.files,
                },
                _ => anyhow::bail!("This backup is of a save that was damaged"),
            },
        };
        let is_right = Some(content.state.digest()) == backup.digest;
        ensure!(is_right, "This backup is damaged");
        Ok(content)
    }

    /// Delete old ones: more than [`KEEP`], or the oldest if all are large. The
    /// one with the digest `agreed` stays, and so do those of a choice for a
    /// month.
    pub fn tidy(&self, agreed: Option<&str>, now: u64) {
        let all = self.all();
        let is_agreed = |it: &&Backup| agreed.is_some() && it.digest.as_deref() == agreed;
        let kept = all.iter().rev().find(is_agreed).map(|it| it.number);
        // A time in the future is a clock that was wrong, then or now.
        let is_choice = |it: &Backup| {
            it.why == Why::Choice && now.checked_sub(it.time).is_none_or(|age| age < KEEP_CHOICE)
        };
        let mut size: u64 = all.iter().map(Backup::size).sum();
        for (at, backup) in all.iter().enumerate() {
            let newer = all.len() - 1 - at;
            // The newest two: what was replaced last, and what is there now.
            let stays = newer < 2 || Some(backup.number) == kept || is_choice(backup);
            let is_old = newer >= KEEP || size > KEEP_BYTES;
            if is_old && !stays && std::fs::remove_dir_all(self.dir(backup.number)).is_ok() {
                size -= backup.size();
            }
        }
    }
}

/// A path below the backup's own folder.
fn is_plain(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    !name.is_empty() && parts.all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn walk(root: &Path, below: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(root.join(below))? {
        let entry = entry?;
        let name = below.join(entry.file_name());
        let kind = entry.file_type()?;
        let is_files = below.as_os_str().is_empty()
            && entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(wgs::FILES);
        if kind.is_dir() && !is_files {
            walk(root, &name, files)?;
        } else if kind.is_file() {
            files.push(name);
        }
    }
    Ok(())
}

/// Read all files again and compare them.
fn check(dir: &Path, backup: &Backup) -> Result<()> {
    for (name, file) in &backup.files {
        let (size, sha256) = wgs::hash_file(&dir.join(name)).context("reading a backup")?;
        let is_right = size == file.size && sha256 == file.sha256;
        ensure!(is_right, "This backup is damaged");
    }
    Ok(())
}

fn sync_dirs(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)?.flatten() {
        if entry.file_type()?.is_dir() {
            sync_dirs(&entry.path())?;
        }
    }
    crate::cache::sync_directory(dir);
    Ok(())
}
