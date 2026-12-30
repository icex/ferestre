//! What a program with a window has besides its card file: its pictures as files, and the
//! syncobjs that say when each may be drawn to and shown. The desktop gets both. Once the
//! window has let go, only the game has them, and only for as long as it does not
//! throw its old pictures away. So they are the game's own and are built again.
//!
//! What is proven for each:
//!
//! - **A picture** is a buffer of the card file whose file the kernel gives a number of its own
//!   (`ino` of a dma-buf), and says how many have it. That must be the game's own descriptors
//!   and nobody else. A desktop that shows it still, a second program or a mapping counts.
//! - **A syncobj** has no number, and nobody counts. [`crate::notes`] know which descriptor
//!   came of which, and the kernel says whether two descriptors are the same. One that came
//!   from elsewhere is refused. The desktop can still have one that was given to it. It has
//!   no window of the game any more, and after a restart nobody has it.
//!
//! Refused: what came from elsewhere, what two processes have, and what the driver that draws
//! with the processor (lavapipe) keeps open.

use crate::card::{Card, Holders};
use crate::notes::Notes;
use crate::process;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// One open file, and each descriptor that has it, with its flags, the lowest first.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct File {
    /// The number of what it is of, in the card file.
    pub handle: u32,
    pub fds: Vec<(i32, i32)>,
}

/// What of a card file is open as other files too.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct Shared {
    pub pictures: Vec<File>,
    pub syncs: Vec<File>,
    /// Numbers of syncobjs that are the same one, each in order.
    pub same: Vec<Vec<u32>>,
}

impl Shared {
    pub fn files(&self) -> impl Iterator<Item = &File> {
        self.pictures.iter().chain(&self.syncs)
    }

    /// The first number of the syncobj that `handle` is a further one of.
    pub fn first(&self, handle: u32) -> Option<u32> {
        let one = self.same.iter().find(|it| it[1..].contains(&handle));
        one.map(|it| it[0])
    }

    fn count(&self) -> usize {
        self.files().map(|it| it.fds.len()).sum()
    }
}

struct Picture {
    pid: i32,
    fds: Vec<(i32, i32)>,
}

/// All such files of a game, before it is known what of the card they are.
#[derive(Default)]
pub struct Handed {
    /// By the kernel's number.
    pictures: BTreeMap<u64, Picture>,
    syncs: Vec<(i32, (i32, i32))>,
}

impl Handed {
    /// `None` if something is just on its way: a file that says when one piece of work
    /// has ended. A program makes that, gives it to the driver and closes it.
    pub fn of(proc: &Path, pids: &[i32]) -> Result<Option<Handed>> {
        let mut all = Handed::default();
        let mut is_on_its_way = false;
        for &pid in pids {
            for (fd, link) in process::open_links(proc, pid)? {
                let name = link.to_string_lossy();
                let is_picture = name.starts_with("/dmabuf:");
                let is_sync = name.starts_with("anon_inode:") && name.contains("syncobj");
                is_on_its_way |= name.starts_with("anon_inode:") && name.contains("sync_file");
                if !is_picture && !is_sync {
                    continue;
                }
                let info = std::fs::read_to_string(proc.join(format!("{pid}/fdinfo/{fd}")));
                // Closed meanwhile.
                let Ok(info) = info else { continue };
                let flags = process::flags_in(&info)?;
                if is_sync {
                    all.syncs.push((pid, (fd, flags)));
                    continue;
                }
                ensure!(
                    !info.lines().any(is_of_the_processor),
                    "it also uses a graphics driver that draws with the processor (lavapipe)"
                );
                let number = Holders::read(&info)
                    .context("this kernel does not tell pictures apart")?
                    .number;
                let new = || Picture {
                    pid,
                    fds: Vec::new(),
                };
                let one = all.pictures.entry(number).or_insert_with(new);
                ensure!(one.pid == pid, "two of its programs have the same picture");
                one.fds.push((fd, flags));
            }
        }
        for one in all.pictures.values_mut() {
            one.fds.sort_unstable();
        }
        all.syncs.sort_unstable();
        Ok((!is_on_its_way).then_some(all))
    }

    pub fn is_empty(&self) -> bool {
        self.pictures.is_empty() && self.syncs.is_empty()
    }

    fn count(&self) -> usize {
        self.syncs.len() + (self.pictures.values().map(|it| it.fds.len())).sum::<usize>()
    }

    /// How many descriptors process `pid` has for the picture with this number.
    pub fn own(&self, pid: i32, number: u64) -> u64 {
        let one = self.pictures.get(&number).filter(|it| it.pid == pid);
        one.map_or(0, |it| it.fds.len() as u64)
    }

    /// Those that belong to `card`, which process `pid` has as `fds`. `pictures` are the
    /// buffers that only the program has, with the numbers of their files. `None` if the
    /// notes and the kernel do not agree right now.
    pub fn of_card(
        &self,
        (pid, fds): (i32, &[i32]),
        card: &Card,
        ours: &Card,
        notes: &Notes,
        pictures: &[(u32, u64)],
    ) -> Result<Option<Shared>> {
        let mut all = Shared::default();
        for (handle, number) in pictures {
            if let Some(one) = self.pictures.get(number).filter(|it| it.pid == pid) {
                all.pictures.push(File {
                    handle: *handle,
                    fds: one.fds.clone(),
                });
            }
        }
        let mut files: BTreeMap<i32, File> = BTreeMap::new();
        for one in notes.shared_syncs(fds) {
            ensure!(
                !one.is_foreign,
                "it uses a syncobj that came from another program"
            );
            let Some(&handle) = one.handles.first() else {
                return Ok(None);
            };
            let state = card.sync(handle)?;
            for other in &one.handles {
                if state.is_none() || card.sync(*other)? != state {
                    return Ok(None);
                }
            }
            for &own in one.handed.iter().flatten() {
                for &(_, (fd, flags)) in self.syncs.iter().filter(|it| it.0 == pid) {
                    if !process::are_same(pid, own, fd)? {
                        continue;
                    }
                    // Whatever the notes say, it must at least look like that.
                    let copy = ours.take_sync(&process::borrow(pid, fd)?)?;
                    let seen = ours.sync(copy);
                    ours.destroy_sync(copy);
                    if seen? != state {
                        return Ok(None);
                    }
                    let new = || File {
                        handle,
                        fds: Vec::new(),
                    };
                    let file = files.entry(own).or_insert_with(new);
                    file.fds.push((fd, flags));
                }
            }
            if one.handles.len() > 1 {
                all.same.push(one.handles);
            }
        }
        all.syncs = files.into_values().collect();
        all.syncs.sort_by_key(|it| it.fds[0]);
        all.pictures.sort_by_key(|it| it.handle);
        Ok(Some(all))
    }

    /// Whether `all` that was found for the card files is everything.
    pub fn is_all<'a>(&self, all: impl Iterator<Item = &'a Shared>) -> bool {
        all.map(Shared::count).sum::<usize>() == self.count()
    }
}

/// A line of `fdinfo` that says that the picture is in normal memory (`/dev/udmabuf`).
fn is_of_the_processor(line: &str) -> bool {
    line.strip_prefix("exp_name:")
        .is_some_and(|it| it.trim() == "udmabuf")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process with these descriptors, in a stand-in `/proc`.
    fn process(proc: &Path, pid: i32, all: &[(&str, &str)]) {
        let dir = proc.join(pid.to_string());
        std::fs::create_dir_all(dir.join("fd")).unwrap();
        std::fs::create_dir_all(dir.join("fdinfo")).unwrap();
        for (fd, (link, info)) in all.iter().enumerate() {
            std::os::unix::fs::symlink(link, dir.join(format!("fd/{fd}"))).unwrap();
            std::fs::write(dir.join(format!("fdinfo/{fd}")), info).unwrap();
        }
    }

    const PICTURE: &str =
        "pos:\t0\nflags:\t02000002\nino:\t77\nsize:\t4096\ncount:\t5\nexp_name:\tdrm\n";
    const SYNC: &str = "pos:\t0\nflags:\t02000000\nino:\t9\n";

    #[test]
    fn descriptors_of_one_picture_belong_together() {
        let dir = tempfile::tempdir().unwrap();
        let sync = "anon_inode:syncobj_file";
        let own = "/home/me/sync_file and syncobj.txt";
        process(
            dir.path(),
            1,
            &[
                ("/dmabuf:", PICTURE),
                (sync, SYNC),
                ("/dmabuf:x", PICTURE),
                (own, SYNC),
            ],
        );
        process(dir.path(), 2, &[(sync, SYNC)]);
        let all = Handed::of(dir.path(), &[1, 2]).unwrap().unwrap();
        assert_eq!((all.own(1, 77), all.own(2, 77), all.own(1, 78)), (2, 0, 0));
        assert_eq!((all.syncs.len(), all.count()), (2, 4));
        assert!(!all.is_all([Shared::default()].iter()));
        // The same one in a second process.
        process(dir.path(), 3, &[("/dmabuf:", PICTURE)]);
        let why = Handed::of(dir.path(), &[1, 3]).err().unwrap().to_string();
        assert!(why.contains("two of its programs"), "{why}");
    }

    #[test]
    fn what_ends_soon_is_no_reason_and_the_processors_driver_is_one() {
        let dir = tempfile::tempdir().unwrap();
        process(dir.path(), 1, &[("anon_inode:sync_file", SYNC)]);
        assert!(Handed::of(dir.path(), &[1]).unwrap().is_none());
        let own = PICTURE.replace("drm", "udmabuf");
        process(dir.path(), 2, &[("/dmabuf:", &own)]);
        let why = Handed::of(dir.path(), &[1, 2]).err().unwrap().to_string();
        assert!(why.contains("lavapipe"), "{why}");
    }

    #[test]
    fn further_numbers_of_a_syncobj_lead_to_the_first() {
        let all = Shared {
            same: vec![vec![3, 5, 9], vec![4, 6]],
            ..Shared::default()
        };
        let first = [3, 5, 9, 4, 6, 7].map(|it| all.first(it));
        assert_eq!(first, [None, Some(3), Some(3), None, Some(4), None]);
    }
}
