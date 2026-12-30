//! The room's own files: `/tmp` and shared memory, which are in memory and go
//! with the room.

use crate::store::{Buffer, Reader, Writer, PIECE};
use crate::sys;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const PLACES: [&str; 2] = ["tmp", "dev/shm"];
/// Where CRIU's sockets and its log are.
const LEFT_OUT: &str = "tmp/.ferestre-room/criu";
const LIST: &str = "room.json";
const CONTENT: &str = "room";

#[derive(Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    mode: u32,
    /// Of the last change, in seconds and nanoseconds.
    at: (i64, i64),
    what: What,
}

#[derive(Serialize, Deserialize)]
enum What {
    Folder,
    File(u64),
    Link(PathBuf),
    Fifo,
    /// Another name of an earlier one.
    Also(PathBuf),
}

struct Walk<'a> {
    root: &'a Path,
    device: u64,
    seen: BTreeMap<u64, PathBuf>,
    all: Vec<Entry>,
}

impl Walk<'_> {
    fn add(&mut self, path: &Path) -> Result<()> {
        let full = self.root.join(path);
        let now = full.symlink_metadata()?;
        let kind = now.file_type();
        // Something mounted there comes from elsewhere. CRIU makes sockets.
        if now.dev() != self.device || kind.is_socket() || path == Path::new(LEFT_OUT) {
            return Ok(());
        }
        let before = self.seen.insert(now.ino(), path.into());
        let what = match before {
            Some(_) if kind.is_dir() => return Ok(()),
            Some(earlier) => What::Also(earlier),
            None if kind.is_dir() => What::Folder,
            None if kind.is_file() => What::File(now.len()),
            None if kind.is_symlink() => What::Link(std::fs::read_link(&full)?),
            None if kind.is_fifo() => What::Fifo,
            None => return Ok(()),
        };
        self.all.push(Entry {
            path: path.into(),
            mode: now.mode() & 0o7777,
            at: (now.mtime(), now.mtime_nsec()),
            what,
        });
        if kind.is_dir() {
            for entry in std::fs::read_dir(&full)? {
                self.add(&path.join(entry?.file_name()))?;
            }
        }
        Ok(())
    }
}

/// Write them to `to`. `root` is the room's root folder.
pub fn save(root: &Path, to: &mut Writer) -> Result<()> {
    let mut all = Vec::new();
    for place in PLACES {
        let mut walk = Walk {
            root,
            device: root.join(place).metadata()?.dev(),
            seen: BTreeMap::new(),
            all: Vec::new(),
        };
        walk.add(Path::new(place))?;
        all.append(&mut walk.all);
    }
    to.add_bytes(LIST, &serde_json::to_vec(&all)?)?;
    let mut content = Buffer::new(PIECE);
    for entry in &all {
        let What::File(size) = entry.what else {
            continue;
        };
        let mut file = File::open(root.join(&entry.path))?.take(size);
        let mut left = size;
        while left > 0 {
            let len = content.len;
            let got = file.read(&mut content.all()[len..])?;
            ensure!(got > 0, "{} got shorter", entry.path.display());
            left -= got as u64;
            content.len += got;
            if content.len == PIECE {
                to.add(CONTENT, std::mem::replace(&mut content, Buffer::new(PIECE)))?;
            }
        }
    }
    to.add(CONTENT, content)
}

/// Put them into a new room.
pub fn restore(root: &Path, from: &Reader) -> Result<()> {
    let all: Vec<Entry> = serde_json::from_slice(&from.bytes(LIST)?)?;
    let mut files = Vec::new();
    for entry in &all {
        let path = root.join(&entry.path);
        let made = match &entry.what {
            What::Folder => std::fs::create_dir(&path).or_else(|error| {
                let is_there = path.is_dir();
                is_there.then_some(()).ok_or(error)
            }),
            What::File(size) => {
                let _ = std::fs::remove_file(&path);
                files.push((path.clone(), *size));
                File::create_new(&path).map(drop)
            }
            What::Link(to) => symlink(to, &path),
            What::Fifo if path.exists() => Ok(()),
            What::Fifo => sys::fifo(&path, 0o600).map_err(std::io::Error::other),
            What::Also(earlier) => std::fs::hard_link(root.join(earlier), &path),
        };
        made.with_context(|| format!("making {}", entry.path.display()))?;
    }
    let mut files = files.into_iter();
    let mut open: Option<(File, u64)> = None;
    from.read(CONTENT, |mut piece| {
        while !piece.is_empty() {
            let (file, left) = match &mut open {
                Some((_, 0)) | None => {
                    let (path, size) = files.next().context("there is more than files")?;
                    open.insert((File::options().write(true).open(path)?, size))
                }
                Some(open) => open,
            };
            let part = piece.len().min(usize::try_from(*left)?);
            file.write_all(&piece[..part])?;
            *left -= part as u64;
            piece = &piece[part..];
        }
        Ok(true)
    })?;
    let is_whole = open.is_none_or(|(_, left)| left == 0) && files.all(|(_, size)| size == 0);
    ensure!(is_whole, "a file is not whole");
    // What is in a folder is there by now, so its time stays.
    for entry in all.iter().rev() {
        let path = root.join(&entry.path);
        if matches!(entry.what, What::Link(_) | What::Also(_)) {
            continue;
        }
        std::fs::set_permissions(&path, PermissionsExt::from_mode(entry.mode))?;
        if let What::File(_) | What::Folder = entry.what {
            let at = std::time::UNIX_EPOCH
                + std::time::Duration::new(entry.at.0.max(0) as u64, entry.at.1 as u32);
            File::open(&path)?.set_modified(at)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rooms_files_come_back_as_they_were() {
        let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let old = old.path();
        for dir in ["tmp/.wine-1/server", "dev/shm", LEFT_OUT] {
            std::fs::create_dir_all(old.join(dir)).unwrap();
        }
        let big = vec![3; 2 * PIECE + 9];
        for (name, content) in [
            ("tmp/.wine-1/server/lock", &b""[..]),
            ("tmp/a", b"one"),
            ("dev/shm/big", &big),
            ("dev/shm/end", b"end"),
            ("tmp/.ferestre-room/criu/log", b"left out"),
        ] {
            std::fs::write(old.join(name), content).unwrap();
        }
        std::fs::set_permissions(old.join("tmp/.wine-1"), PermissionsExt::from_mode(0o700))
            .unwrap();
        std::fs::hard_link(old.join("tmp/a"), old.join("tmp/b")).unwrap();
        symlink("nowhere", old.join("tmp/link")).unwrap();
        sys::fifo(&old.join("tmp/fifo"), 0o600).unwrap();

        let path = new.path().join("game");
        let mut to = Writer::new(&path, &[1; 32]).unwrap();
        save(old, &mut to).unwrap();
        to.finish().unwrap();
        let new = new.path();
        std::fs::create_dir_all(new.join("dev")).unwrap();
        restore(new, &Reader::open(&path, &[1; 32]).unwrap()).unwrap();

        assert_eq!(std::fs::read(new.join("tmp/a")).unwrap(), b"one");
        assert!(std::fs::read(new.join("dev/shm/big")).unwrap() == big);
        assert_eq!(std::fs::read(new.join("dev/shm/end")).unwrap(), b"end");
        let ino = |name: &str| new.join(name).metadata().unwrap().ino();
        assert_eq!(ino("tmp/a"), ino("tmp/b"));
        assert_eq!(
            new.join("tmp/.wine-1").metadata().unwrap().mode() & 0o777,
            0o700
        );
        assert!(new.join("tmp/link").is_symlink());
        assert!(!new.join(LEFT_OUT).exists());
        let times = |root: &Path| {
            root.join("tmp/.wine-1")
                .metadata()
                .unwrap()
                .modified()
                .unwrap()
        };
        assert_eq!(times(old), times(new));
    }
}
