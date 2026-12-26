//! The last lists on the disk: a widget shows them at once when a game has just
//! started, and also without a network.
//!
//! Each Player has a folder, with one file for their friends and one for each
//! game's achievements. With a list goes the wait Xbox asked for, as the
//! process that was given it ends with its last game.

use super::now_unix;
use crate::accounts::valid_profile_id;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const VERSION: u32 = 1;
/// A longer one is read from Xbox every time.
const MAX_LIST: u64 = 1024 * 1024;
/// The files of one Player. The oldest go first.
const MOST_LISTS: usize = 100;

#[derive(Serialize, Deserialize)]
struct Saved<T> {
    version: u32,
    /// When this was written, and when Xbox may be asked again, in seconds
    /// since 1970.
    at: u64,
    not_before: u64,
    what: T,
}

fn root(cache_dir: &Path) -> PathBuf {
    cache_dir.join("bar-lists")
}

/// A Player's folder. `player` is a valid profile ID.
pub(super) fn dir(cache_dir: &Path, player: &str) -> PathBuf {
    root(cache_dir).join(player)
}

fn file(dir: &Path, name: &str) -> PathBuf {
    dir.join(name).with_extension("json")
}

pub(super) fn is_there(dir: &Path, name: &str) -> bool {
    file(dir, name).exists()
}

/// Keep something, and that Xbox may be asked again in `wait` seconds. What
/// cannot be kept is read again the next time.
pub(super) fn write<T: Serialize>(dir: &Path, name: &str, wait: u64, what: &T) {
    use std::os::unix::fs::DirBuilderExt;
    let path = file(dir, name);
    let at = now_unix();
    let saved = Saved {
        version: VERSION,
        at,
        not_before: at.saturating_add(wait),
        what,
    };
    let Some(bytes) = serde_json::to_vec(&saved)
        .ok()
        .filter(|bytes| bytes.len() as u64 <= MAX_LIST)
    else {
        let _ = std::fs::remove_file(path);
        return;
    };
    let mut private = std::fs::DirBuilder::new();
    if private.recursive(true).mode(0o700).create(dir).is_ok()
        && crate::cache::write(&path, &bytes).is_ok()
    {
        thin_out(dir, MOST_LISTS);
    }
}

/// What was kept, and the seconds left of its wait.
pub(super) fn read<T: DeserializeOwned>(dir: &Path, name: &str) -> Option<(T, u64)> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(file(dir, name)).ok()?;
    file.take(MAX_LIST).read_to_end(&mut bytes).ok()?;
    let saved: Saved<T> = serde_json::from_slice(&bytes).ok()?;
    if saved.version != VERSION {
        return None;
    }
    let now = now_unix();
    // From the future: the clock was wrong then, or is now.
    let left = if saved.at > now {
        0
    } else {
        saved.not_before.saturating_sub(now)
    };
    Some((saved.what, left))
}

fn thin_out(dir: &Path, most: usize) {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort();
    let extra = files.len().saturating_sub(most);
    for (_, path) in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

/// The Players that something is kept for.
pub(super) fn players(cache_dir: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(root(cache_dir)).into_iter().flatten();
    let names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    names.filter(|name| valid_profile_id(name)).collect()
}

/// Remove a Player's, or everybody's.
pub(super) fn forget(cache_dir: &Path, player: Option<&str>) {
    let dir = match player {
        Some(player) if valid_profile_id(player) => dir(cache_dir, player),
        Some(_) => return,
        None => root(cache_dir),
    };
    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    const PLAYER: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn what_is_kept_is_private_and_comes_back_with_its_wait() {
        let cache = tempfile::tempdir().unwrap();
        let dir = dir(cache.path(), PLAYER);
        assert!(!is_there(&dir, "friends"));
        write(&dir, "friends", 600, &["one"]);
        assert!(is_there(&dir, "friends"));
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&root(cache.path())), 0o700);
        assert_eq!(mode(&file(&dir, "friends")), 0o600);
        let (what, left) = read::<Vec<String>>(&dir, "friends").unwrap();
        assert_eq!(what, ["one"]);
        // A slow machine takes seconds to write it.
        assert!((500..=600).contains(&left), "{left}");
        assert_eq!(read::<Vec<String>>(&dir, "7"), None);

        let change = |from: &str, to: &str| {
            let text = std::fs::read_to_string(file(&dir, "friends")).unwrap();
            assert!(text.contains(from), "{text}");
            std::fs::write(file(&dir, "friends"), text.replacen(from, to, 1)).unwrap();
        };
        // The clock was ahead when it was written.
        change("\"at\":1", "\"at\":9");
        assert_eq!(read::<Vec<String>>(&dir, "friends").unwrap().1, 0);
        change("\"version\":1", "\"version\":2");
        assert_eq!(read::<Vec<String>>(&dir, "friends"), None);
        std::fs::write(file(&dir, "friends"), "{").unwrap();
        assert_eq!(read::<Vec<String>>(&dir, "friends"), None);
    }

    #[test]
    fn it_is_bounded() {
        let cache = tempfile::tempdir().unwrap();
        let dir = dir(cache.path(), PLAYER);
        write(&dir, "1", 0, &"short");
        write(&dir, "1", 0, &"long".repeat(MAX_LIST as usize / 4));
        assert!(!is_there(&dir, "1"), "neither the old one nor the new one");
        for n in 1..=5_u64 {
            write(&dir, &n.to_string(), 0, &n);
            let used = SystemTime::now() - Duration::from_secs(n * 60);
            let opened = std::fs::File::options();
            let opened = opened.clone().append(true).open(file(&dir, &n.to_string()));
            opened.unwrap().set_modified(used).unwrap();
        }
        thin_out(&dir, 3);
        let left: Vec<u64> = (1..=5).filter(|n| is_there(&dir, &n.to_string())).collect();
        assert_eq!(left, [1, 2, 3]);
    }

    #[test]
    fn one_player_is_forgotten_or_all_of_them() {
        let cache = tempfile::tempdir().unwrap();
        let other = "f".repeat(32);
        let (one, two) = (dir(cache.path(), PLAYER), dir(cache.path(), &other));
        for dir in [&one, &two] {
            write(dir, "friends", 0, &1);
        }
        for odd in ["", "..", "../bar-lists"] {
            forget(cache.path(), Some(odd));
        }
        assert!(is_there(&one, "friends") && is_there(&two, "friends"));
        forget(cache.path(), Some(PLAYER));
        assert!(!one.exists() && is_there(&two, "friends"));
        forget(cache.path(), None);
        assert!(!two.exists() && cache.path().exists());
    }
}
