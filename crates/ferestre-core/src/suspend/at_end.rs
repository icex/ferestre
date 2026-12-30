//! The computer is about to shut down, restart or sign out, and suspended games that are only
//! in memory would be lost. What can become of them, and how they are written to the disk
//! after all: each runs for a moment, out of sight, and is suspended once more.
//!
//! A game that was kept as it was suspended needs none of this. This is for one whose save did
//! not work then, for a disk that was full say, and one that is only just being suspended.

use super::graphics::{GraphicsMemory, Holder, NormalMemory};
use super::kwin::Kwin;
use super::place::{InMemory, Place, Problem};
use super::*;
use std::collections::HashMap;

/// What can become of a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// It can be written to the disk, and takes about so many bytes there. That is 0 if it is
    /// just being suspended, which may do it already, or only has to be read back.
    CanBeSaved(u64),
    /// It cannot, for this reason.
    IsLost(String),
}

/// Where a save is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Its memory comes back from the disk, or a suspend that has begun ends.
    Waits,
    /// So many bytes are written.
    Writes(u64),
    /// It is written, and read once more: so many bytes of it.
    Checks(u64),
}

impl Games {
    /// What can become of the games that [`Games::put_aside`] says are lost otherwise, in the
    /// order in which they would be saved. The drives are asked, so this may take a while.
    pub fn fates(&self, games: &[Game]) -> Vec<Fate> {
        let place = self.places.find();
        // What is left on each drive, and what the first game in each folder takes along for all.
        let mut left = HashMap::new();
        let mut files = HashMap::new();
        let fates = games.iter().map(|game| {
            let folder = match restart::can_be_written(&game.record) {
                Ok(folder) => folder,
                Err(why) => return Fate::IsLost(why),
            };
            // A drive that is not there leaves its empty folder, on another one or in memory.
            if let Some(why) = self.is_no_place(&place, &folder) {
                return Fate::IsLost(why);
            }
            // The second was written, but not read back.
            if game.is_moving() || restart::is_kept(&game.record) {
                return Fate::CanBeSaved(0);
            }
            let (needs, gives) = size(&game.record);
            // What of it is on the same disk now is not any more then.
            let drive = device(&folder);
            let is_beside = place.folder().is_some_and(|it| device(it) == drive);
            let left = left
                .entry(drive)
                .or_insert_with(|| restart::room_in(&folder));
            let has = left.saturating_add(if is_beside { gives } else { 0 });
            let files = files
                .entry(folder.clone())
                .or_insert_with(|| restart::files_to_come(&folder));
            if needs + *files > has {
                return Fate::IsLost(no_room(needs + *files, has));
            }
            *left = has - needs - std::mem::take(files);
            Fate::CanBeSaved(needs)
        });
        fates.collect()
    }

    /// Why nothing that is written to `folder` would be there after a restart, if so.
    fn is_no_place(&self, place: &Place, folder: &Path) -> Option<String> {
        if let Place::Memory(InMemory::Unusable(chosen, why)) = place {
            let is_gone = matches!(why, Problem::Gone | Problem::InMemory | Problem::Silent);
            if is_gone && folder.starts_with(chosen) {
                return Some(format!("{} {}.", chosen.display(), why.text()));
            }
        }
        let is_there = folder.ancestors().find(|it| it.is_dir())?;
        let is_lost = self.places.is_in_memory(is_there);
        is_lost.then(|| "The folder for suspended games is in memory, not on a disk.".into())
    }

    /// How many suspended games are on the disk already, and so are not lost.
    pub fn on_the_disk(&self) -> usize {
        let is_kept = |game: &&Game| match game.state {
            State::Kept => true,
            State::Suspended => game.record.is_safe(),
            _ => false,
        };
        self.all().iter().filter(is_kept).count()
    }

    /// Whether suspended games are kept on an SSD, and not on another kind of drive.
    pub fn are_kept_on_ssd(&self, paths: &Paths) -> bool {
        self.places.is_on_ssd(&restart::place(paths))
    }

    /// How far the save of launch `id` is.
    pub fn step(&self, id: &str) -> Step {
        let Some(record) = self.read(id) else {
            return Step::Waits;
        };
        match restart::written(&record) {
            0 if restart::is_kept(&record) => Step::Checks(0),
            0 => Step::Waits,
            bytes => Step::Writes(bytes),
        }
    }

    /// Write a game that [can be saved](Fate::CanBeSaved) to the disk, and read all of it back:
    /// only then is there nothing to lose. It stays suspended whether that works or not, unless
    /// the error says that it runs. With `is_last` its memory is not moved out once more. One
    /// that `goes_on` no longer allows is not begun. One that was begun is done to the end.
    /// `read` is told how much of it was read back.
    pub fn save_to_disk(
        &self,
        id: &str,
        is_last: bool,
        goes_on: impl Fn() -> bool,
        read: impl Fn(u64) + Sync,
    ) -> Result<()> {
        let game = self.get(id).context("There is no such game")?;
        let name = game.record.name.clone();
        ensure!(
            !game.is_moving() || self.finish_suspend(id)?,
            "{name} was not suspended"
        );
        let record = self.read(id).context("The game has ended")?;
        // By a save that was cancelled, and went on to its end.
        if !game.is_moving() && record.is_safe() {
            return Ok(());
        }
        let is_bad = matches!(record.kept, Some(restart::Kept::No { .. }));
        if is_bad || !restart::is_kept(&record) {
            ensure!(goes_on(), "It was not begun");
            self.suspend_anew(id, is_last)?;
        }
        let record = self.read(id).context("The game has ended")?;
        if let Some(kept @ restart::Kept::No { .. }) = &record.kept {
            bail!("{}", kept.why());
        }
        let copy = restart::Copy::of(&record);
        let done = restart::verify(&record, read);
        // Somebody may have resumed or ended it meanwhile, and have suspended it again.
        let _lock = self.lock()?;
        let mut now = self.read(id).context("The game has ended")?;
        ensure!(
            now.suspended_at.is_some() && restart::Copy::of(&now) == copy,
            "{name} is not suspended as it was"
        );
        let Err(error) = done else {
            now.unchecked = false;
            return self.write(&now);
        };
        eprintln!("-- what was written of {name} is no use: {error:#}");
        let why = "What was written to the disk could not be read back.";
        // Without the game it is all there is, and may be good after all.
        if now.cgroup().is_some_and(|group| group.is_populated()) {
            restart::drop_bad(&now);
            now.kept = Some(restart::Kept::No { why: why.into() });
            // If it could not be deleted it still is no good.
            now.unchecked = true;
            self.write(&now)?;
        }
        bail!(why)
    }

    /// Let a suspended game run, with its windows where they are, and suspend it again at once.
    fn suspend_anew(&self, id: &str, is_last: bool) -> Result<()> {
        // While it is still as safe as before.
        let _mark = self.read_back(id, READS_WITHIN);
        let _lock = self.lock()?;
        let mut record = self.read(id).context("The game has ended")?;
        let name = record.name.clone();
        let cgroup = record.cgroup().context("The game has ended")?;
        ensure!(
            record.suspended_at.is_some() && cgroup.is_frozen(),
            "{name} is not suspended any more"
        );
        if let Err(why) = restart::can_be_written(&record) {
            bail!("{why}");
        }
        let unit = record.unit();
        let mut kwin = Kwin::connect(&self.scripts, &unit)?;
        let pids = cgroup.processes();
        let is_native = record.is_native(&pids);
        let is_kwin = kwin.pid().is_some() || !record.has_room();
        let before = record.clone();
        // First, for the launch, which would take it for resumed.
        (record.moving, record.saving, record.unchecked) = (true, true, true);
        self.write(&record)?;
        if let Err(error) = self.run_unseen(&record, &cgroup) {
            // As if nothing had been: its memory is where it was, or is in memory.
            let _ = self.write(&before);
            return Err(error.context(format!("{name} stays suspended")));
        }
        std::thread::sleep(SETTLES);
        // It has its memory again, whatever happens now.
        (record.graphics, record.memory, record.kept) = (None, None, None);
        let _ = self.write(&record);
        let to = |is_kept| match is_last && is_kept {
            true => Place::Memory(InMemory::Saved),
            false => self.places.find(),
        };
        match self.stand_still(&mut record, &mut kwin, &pids, is_kwin, is_native, to) {
            Ok(_) => {
                (record.moving, record.saving) = (false, false);
                self.write(&record)
            }
            Err(error) => {
                // As when a suspend fails: it runs, and says why.
                restart::drop_copy(&record);
                let error = error.context(format!("{name} runs again"));
                if let Err(stays) = self.thaw(&record, Some(&self.beside(id))) {
                    (record.moving, record.saving) = (false, false);
                    let _ = self.write(&record);
                    return Err(error.context(format!("{stays:#}")));
                }
                self.settle(record);
                Err(error)
            }
        }
    }

    /// With the lock held: let a suspended game run where nobody sees it.
    fn run_unseen(&self, record: &Record, cgroup: &Cgroup) -> Result<()> {
        if let Some(lost) = record.lost_by() {
            bail!(lost);
        }
        ensure!(record.has_desktop(), cannot_go_on(&record.name));
        let Some(holder) = Holder::of(record, cgroup)? else {
            bail!(Lost::LaunchEnded);
        };
        restart::may_write(&cgroup.processes(), true);
        let done = holder.fetch().and_then(|()| {
            holder.go_on()?;
            cgroup.thaw(FREEZES_WITHIN).context("it does not run")
        });
        if done.is_err() {
            let _ = cgroup.freeze(FREEZES_WITHIN);
        }
        done
    }
}

/// How much a save of the game will be, about, and how much of that is on a disk already.
fn size(record: &Record) -> (u64, u64) {
    let left = record.left().map_or(0, |it| it.stays + it.swapped);
    let (moved, written) = match &record.memory {
        Some(NormalMemory::Moved(it)) => (it.bytes, it.written),
        _ => (0, 0),
    };
    let (card, on_disk) = match &record.graphics {
        Some(GraphicsMemory::Moved(it)) => (it.bytes, it.bytes),
        Some(GraphicsMemory::Stays { bytes, .. }) => (*bytes, 0),
        None => (0, 0),
    };
    (left + moved + card, written + on_disk)
}

fn no_room(needs: u64, has: u64) -> String {
    format!(
        "The disk has no room for it: it needs about {}, and {} can be used.",
        crate::human_bytes(needs),
        crate::human_bytes(has)
    )
}

/// The file system of a folder, or of the one that it will be in.
fn device(folder: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let there = folder.ancestors().find_map(|it| it.metadata().ok())?;
    Some(there.dev())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef";

    #[test]
    fn what_cannot_be_saved_says_why() {
        let state = tempfile::tempdir().unwrap();
        let env = crate::paths::Env::from_map([
            ("HOME", "/home/x"),
            ("XDG_STATE_HOME", state.path().to_str().unwrap()),
        ]);
        let games = Games::of(&Paths::resolve(&env).unwrap());
        let mut game = Game {
            record: super::super::tests::record(ID),
            state: State::Suspended,
        };
        let why = |game: &Game| match games.fates(std::slice::from_ref(game)).remove(0) {
            Fate::IsLost(why) => why,
            fate => panic!("{fate:?}"),
        };
        assert_eq!(why(&game), restart::NO_ROOM);
        // The launch has said more.
        game.record.kept = Some(restart::Kept::No { why: "So.".into() });
        assert_eq!(why(&game), "So.");
        assert!(games.save_to_disk(ID, true, || true, |_| ()).is_err());
        assert_eq!(games.step(ID), Step::Waits);
    }

    #[test]
    fn a_game_that_is_too_big_is_told_by_its_size() {
        let mut record = super::super::tests::record(ID);
        assert_eq!(size(&record), (0, 0));
        record.graphics = Some(GraphicsMemory::Stays {
            bytes: 5 << 30,
            why: "x".into(),
        });
        assert_eq!(
            size(&record),
            (5 << 30, 0),
            "and all of it is new on the disk"
        );
        let said = no_room(5 << 30, 1 << 30);
        assert!(said.contains("needs about 5.4 GB, and 1.1 GB"), "{said}");
    }

    #[test]
    fn a_folder_that_is_not_there_yet_is_on_the_drive_of_the_one_above() {
        let dir = tempfile::tempdir().unwrap();
        assert!(device(dir.path()).is_some());
        assert_eq!(device(&dir.path().join("a/b")), device(dir.path()));
    }
}
