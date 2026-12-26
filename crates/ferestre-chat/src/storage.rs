//! Where the sites keep a player's sign-in, apart for each Player and site,
//! and how all of it is deleted.
//!
//! `~/.local/state/ferestre/chat/<player>/<site>/` holds WebKit's own files,
//! cache and cookies included. `microphone.json` beside them lists the site
//! addresses this Player lets use the microphone. The directories are 0700.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

/// The name for a game that runs without a Player.
const NO_PLAYER: &str = "no-player";
const MICROPHONE: &str = "microphone.json";

/// `ferestre/chat` in the state directory, which is also where the launcher
/// keeps its own.
pub fn root() -> Result<PathBuf> {
    root_in(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

fn root_in(state: Option<OsString>, home: Option<OsString>) -> Result<PathBuf> {
    let state = state.map(PathBuf::from).filter(|path| path.is_absolute());
    let state = match state {
        Some(state) => state,
        None => PathBuf::from(home.context("HOME is not set")?).join(".local/state"),
    };
    Ok(state.join("ferestre/chat"))
}

/// A client profile ID, as in ferestre-core's `valid_profile_id`: safe as a
/// directory's name.
fn directory_name(player: Option<&str>) -> Result<&str> {
    let Some(id) = player else {
        return Ok(NO_PLAYER);
    };
    let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
    if id.len() != 32 || !id.bytes().all(hex) {
        bail!("this is not a Player's ID");
    }
    Ok(id)
}

/// Makes a directory only this user can open. One that is there already must
/// be a real directory of this user's.
fn private_dir(path: &Path) -> Result<()> {
    let made = DirBuilder::new().mode(0o700).create(path);
    if let Err(error) = made {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error).with_context(|| path.display().to_string());
        }
    }
    let found = fs::symlink_metadata(path)?;
    if !found.is_dir() || found.uid() != unsafe { libc::geteuid() } {
        bail!("{} is not this user's directory", path.display());
    }
    if found.mode() & 0o777 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Held for as long as a chat uses a Player's directory.
fn lock(root: &Path, name: &str) -> Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(root.join(format!("{name}.lock")))?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(file));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::WouldBlock {
        return Ok(None);
    }
    Err(error.into())
}

pub struct Storage {
    directory: PathBuf,
    _lock: File,
}

impl Storage {
    /// Fails if another chat has this Player open, as WebKit's files do not
    /// bear two programs.
    pub fn open(root: &Path, player: Option<&str>) -> Result<Self> {
        let name = directory_name(player)?;
        if let Some(above) = root.parent() {
            fs::create_dir_all(above)?;
        }
        private_dir(root)?;
        let lock = lock(root, name)?.context("Discord is already open for this Player")?;
        let directory = root.join(name);
        private_dir(&directory)?;
        Ok(Storage {
            directory,
            _lock: lock,
        })
    }

    pub fn site(&self, id: &str) -> Result<PathBuf> {
        let path = self.directory.join(id);
        private_dir(&path)?;
        Ok(path)
    }

    fn microphone_list(&self) -> Vec<String> {
        // Damaged or missing means that the player is asked again.
        fs::read(self.directory.join(MICROPHONE))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    /// Whether the player has said yes to this site address before.
    pub fn microphone_allowed(&self, origin: &str) -> bool {
        self.microphone_list().iter().any(|known| known == origin)
    }

    pub fn allow_microphone(&self, origin: &str) -> Result<()> {
        let mut list = self.microphone_list();
        if !list.iter().any(|known| known == origin) {
            list.push(origin.into());
        }
        let new = self.directory.join(format!("{MICROPHONE}.new"));
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(&serde_json::to_vec(&list)?)?;
        fs::rename(new, self.directory.join(MICROPHONE))?;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Forgotten {
    Deleted,
    NothingThere,
    /// The chat has it open. End that first.
    InUse,
}

/// Deletes everything the chat keeps for a Player: sign-ins, cache and the
/// microphone answers.
pub fn forget(root: &Path, player: Option<&str>) -> Result<Forgotten> {
    let name = directory_name(player)?;
    let directory = root.join(name);
    let found = match fs::symlink_metadata(&directory) {
        Ok(found) => found,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Forgotten::NothingThere);
        }
        Err(error) => return Err(error.into()),
    };
    let Some(_lock) = lock(root, name)? else {
        return Ok(Forgotten::InUse);
    };
    if found.is_dir() {
        // Does not follow links inside it.
        fs::remove_dir_all(&directory)?;
    } else {
        fs::remove_file(&directory)?;
    }
    let _ = fs::remove_file(root.join(format!("{name}.lock")));
    Ok(Forgotten::Deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANNA: &str = "0123456789abcdef0123456789abcdef";
    const BEN: &str = "fedcba9876543210fedcba9876543210";

    /// A directory of the test's own, removed afterwards.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("ferestre-chat-{name}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Scratch(path)
        }
        fn root(&self) -> PathBuf {
            self.0.join("state/ferestre/chat")
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn follows_the_state_directory() {
        let root = |state: Option<&str>| root_in(state.map(Into::into), Some("/home/a".into()));
        assert_eq!(
            root(None).unwrap(),
            Path::new("/home/a/.local/state/ferestre/chat")
        );
        assert_eq!(root(Some("/s")).unwrap(), Path::new("/s/ferestre/chat"));
        assert_eq!(
            root(Some("s")).unwrap(),
            Path::new("/home/a/.local/state/ferestre/chat")
        );
    }

    #[test]
    fn players_and_sites_are_apart_and_private() {
        let scratch = Scratch::new("apart");
        let root = scratch.root();
        let anna = Storage::open(&root, Some(ANNA)).unwrap();
        let ben = Storage::open(&root, Some(BEN)).unwrap();
        let nobody = Storage::open(&root, None).unwrap();
        let mut seen = std::collections::HashSet::new();
        for storage in [&anna, &ben, &nobody] {
            for site in ["other", "discord"] {
                let path = storage.site(site).unwrap();
                assert_eq!(mode(&path), 0o700);
                assert_eq!(mode(path.parent().unwrap()), 0o700);
                assert!(seen.insert(path));
            }
        }
        assert_eq!(mode(&root), 0o700);
        // One left open by something else is closed again.
        let path = anna.site("other").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(mode(&anna.site("other").unwrap()), 0o700);
    }

    #[test]
    fn the_microphone_answer_is_per_player_and_address() {
        let scratch = Scratch::new("microphone");
        let root = scratch.root();
        let anna = Storage::open(&root, Some(ANNA)).unwrap();
        assert!(!anna.microphone_allowed("https://discord.com"));
        anna.allow_microphone("https://discord.com").unwrap();
        anna.allow_microphone("https://other.example").unwrap();
        assert!(anna.microphone_allowed("https://discord.com"));
        assert!(!anna.microphone_allowed("https://discord.com.evil.example"));
        assert_eq!(mode(&root.join(ANNA).join(MICROPHONE)), 0o600);
        let ben = Storage::open(&root, Some(BEN)).unwrap();
        assert!(!ben.microphone_allowed("https://discord.com"));
        fs::write(root.join(ANNA).join(MICROPHONE), "{").unwrap();
        assert!(!anna.microphone_allowed("https://discord.com"));
    }

    #[test]
    fn forgetting_one_player_leaves_the_other() {
        let scratch = Scratch::new("forget");
        let root = scratch.root();
        assert_eq!(forget(&root, Some(ANNA)).unwrap(), Forgotten::NothingThere);
        let outside = scratch.0.join("outside");
        fs::write(&outside, "kept").unwrap();
        let anna = Storage::open(&root, Some(ANNA)).unwrap();
        let ben = Storage::open(&root, Some(BEN)).unwrap();
        fs::write(anna.site("discord").unwrap().join("cookies"), "a").unwrap();
        std::os::unix::fs::symlink(&outside, anna.site("other").unwrap().join("link")).unwrap();
        fs::write(ben.site("discord").unwrap().join("cookies"), "b").unwrap();
        assert_eq!(forget(&root, Some(ANNA)).unwrap(), Forgotten::InUse);
        assert!(root.join(ANNA).join("discord/cookies").exists());
        drop(anna);
        assert_eq!(forget(&root, Some(ANNA)).unwrap(), Forgotten::Deleted);
        assert!(!root.join(ANNA).exists());
        assert!(!root.join(format!("{ANNA}.lock")).exists());
        assert!(outside.exists());
        assert!(root.join(BEN).join("discord/cookies").exists());
    }

    #[test]
    fn a_link_in_place_of_a_directory_is_not_followed() {
        let scratch = Scratch::new("link");
        let root = scratch.root();
        let elsewhere = scratch.0.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("file"), "kept").unwrap();
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join(ANNA)).unwrap();
        assert!(Storage::open(&root, Some(ANNA)).is_err());
        assert_eq!(forget(&root, Some(ANNA)).unwrap(), Forgotten::Deleted);
        assert!(elsewhere.join("file").exists());
    }

    #[test]
    fn only_one_chat_for_a_player_and_only_real_ids() {
        let scratch = Scratch::new("ids");
        let root = scratch.root();
        let first = Storage::open(&root, Some(ANNA)).unwrap();
        let why = Storage::open(&root, Some(ANNA)).err().unwrap();
        assert_eq!(why.to_string(), "Discord is already open for this Player");
        drop(first);
        assert!(Storage::open(&root, Some(ANNA)).is_ok());
        for id in [
            "",
            "..",
            "../x",
            "ABCDEF0123456789abcdef0123456789",
            NO_PLAYER,
        ] {
            assert!(Storage::open(&root, Some(id)).is_err(), "{id}");
            assert!(forget(&root, Some(id)).is_err(), "{id}");
        }
    }
}
