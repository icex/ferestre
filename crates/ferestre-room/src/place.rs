//! The folder that kept games are in.
//!
//! ```text
//! <id>/          a kept game. It has this name only once all of it is on the disk
//!   game         its processes, encrypted
//!   key          the key of that, which only this user's systemd opens
//!   record.json  what it depends on
//!   files.json   and which files
//!   why          why it could not be resumed, if that was tried
//!   tries        how far each try came that failed for no known reason
//! <id>.part/     one that is being written, or was not finished
//! <id>.used/     one that goes on. Old files that it sees are in there
//! kept/          files of the system and the runtime for all of them
//! ```
//!
//! Whoever writes a `.part`, and the room of a `.used`, hold a lock on the folder.

use crate::kept::Kept;
use crate::record::{self, Files, Hash, Record, Why};
use crate::store::{Key, Reader};
use crate::sys::done;
use anyhow::{bail, ensure, Context, Result};
use ring::digest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

pub(crate) const GAME: &str = "game";
pub(crate) const KEY: &str = "key";
const RECORD: &str = "record.json";
const FILES: &str = "files.json";
const WHY: &str = "why";
const TRIES: &str = "tries";
/// The stream with the hashes of the record and the files.
pub(crate) const SEAL: &str = "ferestre/record";

pub(crate) const ANOTHERS: &str = "the record of the kept game is another one's";

/// With less than that a disk is full.
const NOTHING_FREE: u64 = 16 << 20;
pub(crate) const FULL: &str =
    "There is no free room on the disk with the suspended game. Make some, then try again.";

/// What a try to bring a game back failed at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Stage {
    Programs,
    Card,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Try {
    stage: Stage,
    /// The start of the computer in which it was.
    boot: String,
}

fn boot() -> String {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id");
    boot.unwrap_or_default().trim().into()
}

/// A kept game.
#[derive(Debug, Clone)]
pub struct Save {
    pub dir: PathBuf,
    pub record: Record,
    /// What it takes on the disk.
    pub bytes: u64,
    /// Why it could not be resumed.
    pub why: Option<Why>,
    tries: Vec<Try>,
}

/// A try to bring a game back that has begun. It counts as one that failed until the save is
/// used up, so also if this program is killed, or the computer stops.
pub(crate) struct Tried {
    file: PathBuf,
    tries: Vec<Try>,
}

impl Tried {
    /// What became of it, or will if this program ends now.
    pub(crate) fn came_to(&mut self, why: &Why) {
        let stage = match why {
            Why::Card(_) => Stage::Card,
            Why::Failed(_) => Stage::Programs,
            // It says itself what is wrong.
            _ => {
                self.tries.pop();
                let _ = self.write();
                return;
            }
        };
        if let Some(last) = self.tries.last_mut().filter(|it| it.stage != stage) {
            last.stage = stage;
            let _ = self.write();
        }
    }

    /// There after a crash of the computer too, which a graphics card can cause.
    fn write(&self) -> Result<()> {
        let new = self.file.with_extension("new");
        std::fs::write(&new, serde_json::to_vec(&self.tries)?)?;
        File::open(&new)?.sync_all()?;
        std::fs::rename(new, &self.file)?;
        sync_parent(&self.file)
    }
}

impl Save {
    pub fn open(dir: &Path) -> Result<Save> {
        let id = dir.file_name().unwrap_or_default().to_string_lossy();
        let record: Record = serde_json::from_slice(&std::fs::read(dir.join(RECORD))?)?;
        ensure!(record.about.id == id, "a kept game with another's name");
        Ok(Save {
            bytes: dir.join(GAME).metadata()?.len(),
            why: std::fs::read(dir.join(WHY))
                .ok()
                .map(|it| serde_json::from_slice(&it).unwrap_or(Why::Failed(String::new()))),
            tries: std::fs::read(dir.join(TRIES))
                .ok()
                .and_then(|it| serde_json::from_slice(&it).ok())
                .unwrap_or_default(),
            dir: dir.into(),
            record,
        })
    }

    pub fn files(&self) -> Result<Files> {
        files_of(&self.dir)
    }

    /// For whoever started this, who deletes it then, if it is not only for now. All of it
    /// is there or nothing, as the disk may be full.
    pub fn note(&self, why: &Why) {
        let new = self.dir.join(WHY).with_extension("new");
        let written = serde_json::to_vec(why).map(|it| std::fs::write(&new, it));
        if written.is_ok_and(|it| it.is_ok()) {
            let _ = std::fs::rename(new, self.dir.join(WHY));
        }
    }

    /// It is tried, once more perhaps. Only for whoever holds the folder.
    pub(crate) fn begin(&self) -> Result<Tried> {
        let _ = std::fs::remove_file(self.dir.join(WHY));
        let mut tries = Save::open(&self.dir)?.tries;
        tries.push(Try {
            stage: Stage::Programs,
            boot: boot(),
        });
        let file = self.dir.join(TRIES);
        let tried = Tried { file, tries };
        tried.write().context("writing down that it is tried")?;
        Ok(tried)
    }

    /// Why nobody should try it again, if so: its programs did not come back twice, or the
    /// graphics card did not take it in two starts of the computer. One failure may be
    /// anything, such as a program that was killed, and says nothing about the save.
    fn failed_twice(&self) -> Option<Why> {
        let of = |stage| self.tries.iter().filter(move |it| it.stage == stage);
        let boots: BTreeSet<&str> = of(Stage::Card).map(|it| it.boot.as_str()).collect();
        if of(Stage::Programs).count() > 1 {
            Some(Why::Failed(String::new()))
        } else if boots.len() > 1 {
            Some(Why::Card(String::new()))
        } else {
            None
        }
    }

    /// Whether it is of use yet, if it did not come back for this reason.
    pub fn is_worth_keeping(&self, why: &Why) -> bool {
        match why {
            Why::Card(_) | Why::Failed(_) => self.failed_twice().is_none(),
            why => why.may_pass(),
        }
    }

    /// Why it can never come back, by the tries so far.
    pub fn is_over(&self) -> Option<Why> {
        let why = self.why.clone().filter(|why| !self.is_worth_keeping(why));
        why.or_else(|| self.failed_twice())
    }

    /// What to say of a try that failed, if it may be tried once more.
    pub fn last_try(&self) -> Option<&'static str> {
        let last = self.tries.last().filter(|_| self.is_over().is_none())?;
        Some(match last.stage {
            Stage::Card if last.boot == boot() => record::AFTER_A_RESTART,
            _ => record::ONCE_MORE,
        })
    }

    /// Why it did not come back though it was tried, if it is all still there.
    pub fn why_not(&self) -> Why {
        let is_full = || free(&self.dir).is_ok_and(|free| free < NOTHING_FREE);
        match &self.why {
            Some(why) => why.clone(),
            // Then nobody could write down why either.
            None if is_full() => Why::NotNow(FULL.into()),
            None => Why::Failed(String::new()),
        }
    }

    /// Whether the record and the files are those that the game was kept with.
    pub(crate) fn is_of(&self, game: &Reader) -> Result<()> {
        let is = game.bytes(SEAL)? == seal_of(&self.dir)?;
        ensure!(is, ANOTHERS);
        Ok(())
    }

    /// Read all of it from the disk, as whoever brings the game back would, and the copies of
    /// the system's files that it needs: an error if any of it is not what was written.
    /// `goes_on` is told how many bytes of the game are read, and stops it early.
    pub fn verify(&self, goes_on: impl Fn(u64) -> bool + Sync) -> Result<()> {
        let key = std::fs::read(self.dir.join(KEY))?;
        let key = crate::key::open(&self.record.about.id, &key)?;
        self.verify_with(&key, goes_on)
    }

    fn verify_with(&self, key: &Key, goes_on: impl Fn(u64) -> bool + Sync) -> Result<()> {
        let game = Reader::open(&self.dir.join(GAME), key)?;
        self.is_of(&game)?;
        let mut done = 0;
        for stream in game.names() {
            game.read(stream, |piece| {
                done += piece.len() as u64;
                Ok(goes_on(done))
            })?;
            ensure!(goes_on(done), "it was not read to the end");
        }
        let place = self.dir.parent().context("no folder")?;
        record::check_kept(&self.files()?, &Kept::of(place), || goes_on(done))
    }

    /// The save cannot be used again after this, whatever happens: it has lost its
    /// name, and its key. Returns where the folder is now.
    pub(crate) fn use_up(&self) -> Result<PathBuf> {
        let used = self.dir.with_extension("used");
        // Of the same launch, before another restart.
        let _ = std::fs::remove_dir_all(&used);
        std::fs::rename(&self.dir, &used)?;
        sync_parent(&used)?;
        std::fs::remove_file(used.join(KEY))?;
        File::open(&used)?.sync_all()?;
        Ok(used)
    }

    pub fn delete(&self) -> Result<()> {
        // First, so that half of it is never taken for all.
        let _ = std::fs::remove_file(self.dir.join(KEY));
        std::fs::remove_dir_all(&self.dir)
            .with_context(|| format!("deleting {}", self.dir.display()))
    }
}

fn files_of(dir: &Path) -> Result<Files> {
    Ok(serde_json::from_slice(&std::fs::read(dir.join(FILES))?)?)
}

/// All in `place`, but not what is not whole.
pub fn all(place: &Path) -> Vec<Save> {
    let entries = std::fs::read_dir(place).into_iter().flatten().flatten();
    let mut all: Vec<Save> = entries
        .filter(|it| it.path().join(KEY).is_file())
        .filter(|it| !it.file_name().to_string_lossy().contains('.'))
        .filter_map(|it| Save::open(&it.path()).ok())
        .collect();
    all.sort_by(|a, b| a.record.about.id.cmp(&b.record.about.id));
    all
}

/// Write what a save depends on beside it, and return the hashes for [`SEAL`].
pub(crate) fn write(dir: &Path, record: &Record, files: &Files) -> Result<Vec<u8>> {
    std::fs::write(dir.join(RECORD), serde_json::to_vec_pretty(record)?)?;
    std::fs::write(dir.join(FILES), serde_json::to_vec(files)?)?;
    seal_of(dir)
}

fn seal_of(dir: &Path) -> Result<Vec<u8>> {
    let hash = |name: &str| -> Result<Vec<u8>> {
        let content = std::fs::read(dir.join(name))?;
        Ok(digest::digest(&digest::SHA256, &content).as_ref().to_vec())
    };
    Ok([hash(RECORD)?, hash(FILES)?].concat())
}

/// Everything is on the disk, then it gets its name, then that is there too: at
/// any moment there is all of a save or none.
pub(crate) fn finish(part: &Path, dir: &Path) -> Result<()> {
    // With what is kept beside it.
    flush(part)?;
    std::fs::rename(part, dir)?;
    sync_parent(dir)
}

/// How much of the save of launch `id` in `place` is written, while that is under way.
pub fn written(place: &Path, id: &str) -> u64 {
    let part = place.join(id).with_extension("part").join(GAME);
    part.metadata().map_or(0, |it| it.len())
}

/// How many bytes can still be written there.
pub fn free(folder: &Path) -> Result<u64> {
    let folder = crate::sys::c(folder)?;
    // Safety: the call only writes to `info`.
    unsafe {
        let mut info: libc::statvfs = std::mem::zeroed();
        done(libc::statvfs(folder.as_ptr(), &mut info))?;
        Ok(info.f_bavail * info.f_frsize)
    }
}

/// Have all that was written to the file system of `folder` on the disk.
pub(crate) fn flush(folder: &Path) -> Result<()> {
    let folder = File::open(folder)?;
    // Safety: a descriptor that is open.
    done(unsafe { libc::syncfs(folder.as_raw_fd()) }).context("writing to the disk")?;
    Ok(())
}

fn sync_parent(path: &Path) -> Result<()> {
    Ok(File::open(path.parent().context("no folder")?)?.sync_all()?)
}

/// Hold a folder until the file is closed. `None`: somebody has it.
pub(crate) fn hold(dir: &Path) -> Result<Option<File>> {
    let folder = File::open(dir)?;
    // Safety: a descriptor that is open.
    match done(unsafe { libc::flock(folder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }) {
        Ok(_) => Ok(Some(folder)),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => bail!(error),
    }
}

/// Whether it was tried, can never come back, and nobody tries it now.
fn is_left(dir: &Path) -> bool {
    dir.join(WHY).is_file()
        && Save::open(dir).map_or(true, |save| save.is_over().is_some())
        && matches!(hold(dir), Ok(Some(_)))
}

/// Clear away what was not finished, what is not used any more, and the files that
/// nothing needs.
pub fn clean(place: &Path) {
    let mut wanted: BTreeSet<Hash> = BTreeSet::new();
    let mut is_sure = true;
    for entry in std::fs::read_dir(place).into_iter().flatten().flatten() {
        let dir = entry.path();
        let kind = dir.extension().map(|it| it.to_string_lossy().into_owned());
        if matches!(kind.as_deref(), Some("part" | "used")) {
            match hold(&dir) {
                Ok(Some(_)) => {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                // The next save of a game that goes on needs the same again. The
                // files of one that is being written are not known yet.
                _ => match files_of(&dir) {
                    Ok(files) if kind.as_deref() == Some("used") => {
                        wanted.extend(record::wanted(&files));
                    }
                    _ => is_sure = false,
                },
            }
        } else if is_left(&dir) {
            // It could not be resumed, and whoever tried has died.
            let _ = std::fs::remove_dir_all(&dir);
        } else if dir.join(KEY).is_file() {
            match Save::open(&dir).and_then(|save| save.files()) {
                Ok(files) => wanted.extend(record::wanted(&files)),
                Err(_) => is_sure = false,
            }
        }
    }
    if is_sure {
        Kept::of(place).clean(&wanted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::About;
    use crate::survey::Survey;

    fn save(place: &Path, name: &str) -> PathBuf {
        let dir = place.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let about = About {
            id: name.split('.').next().unwrap().into(),
            product_id: "LOCAL-1".into(),
            name: "A game".into(),
            player: None,
            prefix: "/p".into(),
            game: "/g".into(),
            runtime: "/r".into(),
            suspended_at: 5,
        };
        let record = Record::new(about, &Survey::default(), None);
        write(&dir, &record, &Files::new()).unwrap();
        std::fs::write(dir.join(GAME), "x").unwrap();
        std::fs::write(dir.join(KEY), "k").unwrap();
        dir
    }

    /// A test beside this one may start a program just then, which has the file open for a
    /// moment too.
    fn let_go(held: File) {
        // Safety: a descriptor that is open.
        done(unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_UN) }).unwrap();
    }

    #[test]
    fn a_save_is_good_only_if_all_of_it_can_be_read() {
        use crate::store::{Buffer, Writer, PIECE};
        let place = tempfile::tempdir().unwrap();
        let dir = save(place.path(), "a");
        let key = [5; 32];
        let mut game = Writer::new(&dir.join(GAME), &key).unwrap();
        for _ in 0..3 {
            let mut piece = Buffer::new(PIECE);
            piece.len = PIECE;
            game.add("memory", piece).unwrap();
        }
        game.add_bytes(SEAL, &seal_of(&dir).unwrap()).unwrap();
        let size = game.finish().unwrap();
        let is_good = |key: &Key, goes_on: bool| {
            let save = Save::open(&dir).unwrap();
            save.verify_with(key, |_| goes_on).is_ok()
        };
        assert!(is_good(&key, true));
        assert!(!is_good(&[6; 32], true) && !is_good(&key, false));
        // One byte in the middle of the memory.
        use std::os::unix::fs::FileExt;
        let game = File::options().read(true).write(true).open(dir.join(GAME));
        let game = game.unwrap();
        let mut byte = [0];
        game.read_exact_at(&mut byte, size / 2).unwrap();
        game.write_all_at(&[byte[0] ^ 1], size / 2).unwrap();
        assert!(!is_good(&key, true));
        game.write_all_at(&byte, size / 2).unwrap();
        assert!(is_good(&key, true));
        // Nor without the copy of a system's file that it needs, though it has the right size.
        let system = place.path().join("libc.so.6");
        std::fs::write(&system, "libc 1").unwrap();
        let entry = record::Entry::of(&system, u64::MAX).unwrap();
        let kept = Kept::of(place.path());
        kept.keep(&system, &entry).unwrap();
        let needs = Files::from([(system.clone(), entry.clone())]);
        let goes_on = || true;
        assert!(record::check_kept(&needs, &kept, goes_on).is_ok());
        let copy = kept.checked(&entry).unwrap();
        std::fs::write(&copy, "libc X").unwrap();
        assert!(record::check_kept(&needs, &kept, goes_on).is_err());
        assert!(!kept.has(&entry), "the next save makes it anew");
        kept.keep(&system, &entry).unwrap();
        assert!(record::check_kept(&needs, &kept, goes_on).is_ok());
        // Its list of files is another's.
        std::fs::write(dir.join("files.json"), "{ }").unwrap();
        assert!(!is_good(&key, true));
    }

    /// Row 13 of the table: the power went, or the disk was full.
    #[test]
    fn row_13_what_was_not_finished_is_no_save_and_is_cleared_away() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path();
        let part = save(place, "a.part");
        assert!(all(place).is_empty());
        let held = hold(&part).unwrap().unwrap();
        clean(place);
        assert!(part.exists(), "it is being written");
        finish(&part, &place.join("a")).unwrap();
        let_go(held);
        clean(place);
        assert_eq!(all(place).len(), 1);
        save(place, "b.part");
        clean(place);
        assert_eq!(std::fs::read_dir(place).unwrap().count(), 1);
    }

    #[test]
    fn a_save_is_used_once() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path();
        save(place, "a");
        save(place, "a.used");
        let used = all(place)[0].use_up().unwrap();
        assert!(all(place).is_empty() && !used.join(KEY).exists());
        clean(place);
        assert!(!used.exists());
    }

    #[test]
    fn one_that_could_not_be_resumed_is_cleared_away() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path();
        let dir = save(place, "a");
        let why = Why::Saves("x".into());
        Save::open(&dir).unwrap().note(&why);
        assert_eq!(Save::open(&dir).unwrap().why, Some(why));
        clean(place);
        assert!(!dir.exists());
    }

    #[test]
    fn one_that_cannot_be_resumed_only_for_now_stays() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path();
        let dir = save(place, "a");
        let why = Why::NotNow("Try again.".into());
        Save::open(&dir).unwrap().note(&why);
        clean(place);
        let save = Save::open(&dir).unwrap();
        assert_eq!(save.why_not(), why);
        assert!(save.is_over().is_none() && save.last_try().is_none());
    }

    /// The program that brings it back is killed, or has no memory: nobody says why.
    #[test]
    fn one_whose_try_was_cut_short_stays_once() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path();
        let dir = save(place, "a");
        let open = || Save::open(&dir).unwrap();
        // What passes by itself is no failure, however often.
        for _ in 0..3 {
            let mut tried = open().begin().unwrap();
            tried.came_to(&Why::NotNow("Try again.".into()));
        }
        assert!(open().tries.is_empty() && open().last_try().is_none());
        open().begin().unwrap();
        let once = open();
        assert_eq!(once.why_not(), Why::Failed(String::new()));
        assert!(once.is_worth_keeping(&once.why_not()));
        assert_eq!(once.last_try(), Some(record::ONCE_MORE));
        clean(place);
        // Now with a reason that nobody knows better than before.
        let why = Why::Failed("CRIU".into());
        open().begin().unwrap().came_to(&why);
        open().note(&why);
        assert!(!open().is_worth_keeping(&why) && open().last_try().is_none());
        assert!(matches!(open().is_over(), Some(Why::Failed(_))));
        let held = hold(&dir).unwrap().unwrap();
        clean(place);
        assert!(dir.exists(), "somebody has it");
        let_go(held);
        clean(place);
        assert!(!dir.exists());
    }

    #[test]
    fn a_card_that_failed_is_tried_again_until_after_a_restart() {
        let place = tempfile::tempdir().unwrap();
        let dir = save(place.path(), "a");
        let open = || Save::open(&dir).unwrap();
        let why = Why::Card("it ended on the way".into());
        for _ in 0..2 {
            open().begin().unwrap().came_to(&why);
            open().note(&why);
            assert!(open().is_over().is_none());
            assert_eq!(open().last_try(), Some(record::AFTER_A_RESTART));
        }
        // Another start of the computer, and another kind of failure in between.
        let mut tries = open().tries;
        for one in &mut tries {
            one.boot = "another".into();
        }
        std::fs::write(dir.join(TRIES), serde_json::to_vec(&tries).unwrap()).unwrap();
        assert_eq!(open().last_try(), Some(record::ONCE_MORE));
        open().begin().unwrap();
        assert!(open().is_over().is_none());
        // The computer stopped as the card was to take it: there is no reason beside it.
        open().begin().unwrap().came_to(&why);
        std::fs::remove_file(dir.join(WHY)).unwrap_or_default();
        assert!(matches!(open().is_over(), Some(Why::Card(_))));
    }

    #[test]
    fn a_kept_file_stays_while_a_save_needs_it_or_is_written() {
        let place = tempfile::tempdir().unwrap();
        let place = place.path();
        let file = place.join("kept").join("0".repeat(64));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        let held = hold(&save(place, "a.part")).unwrap().unwrap();
        clean(place);
        assert!(file.exists());
        let_go(held);
        clean(place);
        assert!(!file.exists());
    }
}
