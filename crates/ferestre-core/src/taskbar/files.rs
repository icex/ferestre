//! The games' desktop entries and pictures, and what is known of the games.
//!
//! All of it is in `$XDG_DATA_HOME`: the entries where Plasma looks for them, the rest in a
//! folder of ours, `ferestre/taskbar`. That folder is locked while anything here is changed.
//! An entry is ours if it has our mark for that very game. Nothing else is replaced or removed.

use super::game_id;
use crate::bar::{self, start_time};
use crate::cache;
use crate::paths::Paths;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Marks an entry of ours, with the game's id.
const GAME: &str = "X-Ferestre-Game";
/// These run games of all launchers.
const SHARED: [&str; 2] = ["steam_proton", "gamescope"];
/// More than any desktop entry has, and than is noted of a thousand games.
const TEXT: u64 = 1 << 20;

/// In this `$XDG_DATA_HOME`.
#[derive(Clone)]
pub(super) struct Files(pub PathBuf);

type Games = BTreeMap<String, Game>;

/// What is known of a game that was started once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Game {
    pub name: String,
    pub exec: String,
    /// Whether its windows have an icon of their own. `None` until one was seen.
    #[serde(default)]
    pub has_icon: Option<bool>,
    #[serde(default)]
    pub has_picture: bool,
    /// Those that go on. There may be several, with a prefix each.
    #[serde(default)]
    pub runs: Vec<Run>,
}

/// One `ferestre run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Run {
    pub pid: u32,
    pub started: u64,
    pub windows: Vec<Seen>,
}

/// A window of the game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Seen {
    pub program: String,
    /// Whether Plasma finds no entry for it, neither by its environment nor by its name.
    pub is_hidden: bool,
}

impl Run {
    fn is(&self, other: &Run) -> bool {
        (self.pid, self.started) == (other.pid, other.started)
    }

    fn goes_on(&self) -> bool {
        start_time(Path::new("/proc"), self.pid) == Some(self.started)
    }
}

impl Files {
    pub fn of(paths: &Paths) -> Files {
        let data = paths.var("XDG_DATA_HOME").map(PathBuf::from);
        let data = data.filter(|dir| dir.is_absolute());
        Files(data.unwrap_or_else(|| paths.home().join(".local/share")))
    }

    fn applications(&self) -> PathBuf {
        self.0.join("applications")
    }

    fn folder(&self) -> PathBuf {
        self.0.join("ferestre/taskbar")
    }

    pub fn entry(&self, id: &str) -> PathBuf {
        let name = format!("{}.game.{id}.desktop", bar::APP_ID);
        self.applications().join(name)
    }

    pub fn picture(&self, id: &str) -> PathBuf {
        self.folder().join(format!("{id}.png"))
    }

    fn list(&self) -> PathBuf {
        self.folder().join("games.json")
    }

    /// A launch begins. Returns those that ended without a word.
    pub fn begins(&self, id: &str, game: Game, run: Run) -> Result<Vec<u32>> {
        std::fs::create_dir_all(self.folder())?;
        self.change(id, true, |games| {
            let known = games.entry(id.to_string()).or_default();
            known.name = game.name;
            known.exec = game.exec;
            known.runs.push(run);
        })
    }

    pub fn has_picture(&self, id: &str, picture: &[u8]) -> Result<()> {
        let mut written = Ok(());
        self.change(id, false, |games| {
            // The game may have been removed while the picture was made.
            if let Some(game) = games.get_mut(id) {
                written = self.save_picture(id, picture);
                game.has_picture |= written.is_ok();
            }
        })?;
        written
    }

    fn save_picture(&self, id: &str, picture: &[u8]) -> Result<()> {
        let file = self.picture(id);
        match std::fs::symlink_metadata(&file) {
            Ok(it) => ensure!(it.is_file(), "{} is not a file", file.display()),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if std::fs::read(&file).ok().as_deref() != Some(picture) {
            cache::write(&file, picture)?;
        }
        Ok(())
    }

    pub fn saw(&self, id: &str, has_icon: Option<bool>, run: &Run) -> Result<()> {
        self.change(id, false, |games| {
            let Some(game) = games.get_mut(id) else {
                return;
            };
            if let Some(it) = game.runs.iter_mut().find(|it| it.is(run)) {
                it.windows = run.windows.clone();
                game.has_icon = has_icon.or(game.has_icon);
            }
        })
        .map(drop)
    }

    pub fn ends(&self, id: &str, run: &Run) -> Result<()> {
        self.change(id, false, |games| {
            if let Some(game) = games.get_mut(id) {
                game.runs.retain(|it| !it.is(run));
            }
        })
        .map(drop)
    }

    /// Change what is known, for the game `id`, and then the entries that this makes different,
    /// that game's also if it `begins`. Launches that have ended are taken out, and returned.
    fn change(&self, id: &str, begins: bool, change: impl FnOnce(&mut Games)) -> Result<Vec<u32>> {
        let _lock = self.lock()?;
        let known = self.games()?;
        let (before, mut games) = (self.entries(&known), known.clone());
        let mut ended = Vec::new();
        for game in games.values_mut() {
            game.runs.retain(|run| {
                let goes_on = run.goes_on();
                ended.extend((!goes_on).then_some(run.pid));
                goes_on
            });
        }
        change(&mut games);
        if games != known {
            cache::write(&self.list(), &serde_json::to_vec_pretty(&games)?)?;
        }
        for (of, text) in self.entries(&games) {
            if before.get(&of) != Some(&text) || (begins && of == id) {
                let written = self.write(&of, &text);
                // Trouble with another game's is not this one's.
                if of == id {
                    written?;
                }
            }
        }
        Ok(ended)
    }

    /// Held while anything is changed here.
    fn lock(&self) -> Result<File> {
        let folder = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(self.folder())?;
        for _ in 0..100 {
            // Safety: a plain flock on a descriptor owned here.
            if unsafe { libc::flock(folder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(folder);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        bail!(
            "another launch has {} for too long",
            self.folder().display()
        )
    }

    fn games(&self) -> Result<Games> {
        let Some(text) = read(&self.list(), false)? else {
            return Ok(Games::new());
        };
        // One that is broken is begun again: a game that is started puts itself in.
        let mut games: Games = serde_json::from_str(&text).unwrap_or_default();
        games.retain(|id, _| game_id(id).as_ref() == Some(id));
        Ok(games)
    }

    /// The entry of each game, as it has to be.
    fn entries(&self, games: &Games) -> BTreeMap<String, String> {
        let text = |(id, game): (&String, &Game)| {
            let picture = self.picture(id).display().to_string();
            (id.clone(), game.entry(id, &picture, window(games, id)))
        };
        games.iter().map(text).collect()
    }

    fn write(&self, id: &str, text: &str) -> Result<()> {
        let file = self.entry(id);
        match read(&file, false)? {
            Some(old) if old == text => Ok(()),
            Some(old) => {
                ensure!(is_ours(&old, id), "{} is not Ferestre's", file.display());
                cache::write(&file, text.as_bytes())
            }
            None => create(&file, text),
        }
        .with_context(|| format!("writing {}", file.display()))
    }

    /// Whether a desktop entry that is not ours fits a program of this name.
    pub fn is_known(&self, name: &str) -> bool {
        let dirs = std::env::var_os("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty());
        let dirs = dirs.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let dirs = std::env::split_paths(&dirs).chain([self.0.clone()]);
        dirs.into_iter()
            .any(|dir| has_entry_for(&dir.join("applications"), name, 2))
    }

    pub fn forget(&self, id: &str) -> Result<()> {
        if !self.folder().is_dir() {
            return Ok(());
        }
        // From here on no launch writes them again.
        self.change(id, false, |games| drop(games.remove(id)))?;
        let _lock = self.lock()?;
        self.remove(id).map(drop)
    }

    pub fn forget_all(&self) -> Result<Vec<PathBuf>> {
        if !self.folder().is_dir() {
            return Ok(Vec::new());
        }
        // The folder stays: a launch may wait for it.
        let _lock = self.lock()?;
        let mut gone = Vec::new();
        let start = format!("{}.game.", bar::APP_ID);
        for (dir, start, end) in [
            (self.applications(), start.as_str(), ".desktop"),
            (self.folder(), "", ".png"),
        ] {
            for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = file.file_name();
                let id = name.to_str().and_then(|name| {
                    let id = name.strip_prefix(start)?.strip_suffix(end)?;
                    game_id(id).filter(|it| it == id)
                });
                if let Some(id) = id {
                    gone.extend(self.remove(&id)?);
                }
            }
        }
        if std::fs::remove_file(self.list()).is_ok() {
            gone.push(self.list());
        }
        Ok(gone)
    }

    /// Remove the entry of a game, if it is ours, and its picture.
    fn remove(&self, id: &str) -> Result<Vec<PathBuf>> {
        let (entry, picture) = (self.entry(id), self.picture(id));
        let mut gone = Vec::new();
        if matches!(read(&entry, false), Ok(Some(text)) if is_ours(&text, id)) {
            std::fs::remove_file(&entry)?;
            gone.push(entry);
        }
        if std::fs::symlink_metadata(&picture).is_ok_and(|it| it.is_file()) {
            std::fs::remove_file(&picture)?;
            gone.push(picture);
        }
        Ok(gone)
    }
}

/// The program by whose name Plasma has to find the game's windows, if there is one that no
/// other running game has.
fn window<'a>(games: &'a Games, id: &str) -> Option<&'a str> {
    let windows = |game: &'a Game| game.runs.iter().flat_map(|run| &run.windows);
    let is_free = |name: &str| {
        let others = games.iter().filter(|(other, _)| *other != id);
        let mut others = others.flat_map(|(_, game)| windows(game));
        // As Plasma compares them.
        !SHARED.iter().any(|it| it.eq_ignore_ascii_case(name))
            && !others.any(|it| it.program.to_lowercase() == name.to_lowercase())
    };
    let mut hidden = windows(games.get(id)?).filter(|it| it.is_hidden);
    hidden
        .find(|it| is_free(&it.program))
        .map(|it| it.program.as_str())
}

impl Game {
    /// With `picture` for windows without an icon, and for one that the player keeps in the
    /// taskbar while the game does not run.
    fn entry(&self, id: &str, picture: &str, window: Option<&str>) -> String {
        let is_shown = self.has_picture && (self.runs.is_empty() || self.has_icon == Some(false));
        // That one is quoted and escaped already.
        let mut text = format!("[Desktop Entry]\nType=Application\nExec={}\n", self.exec);
        for (key, value) in [
            ("Name", Some(self.name.as_str())),
            ("NoDisplay", Some("true")),
            ("SingleMainWindow", Some("true")),
            ("Icon", is_shown.then_some(picture)),
            ("StartupWMClass", window),
            (GAME, Some(id)),
        ] {
            if let Some(value) = value {
                text += &format!("{key}={}\n", escaped(value));
            }
        }
        text
    }
}

/// A value for a desktop entry: on its line, and read back as it is.
fn escaped(value: &str) -> String {
    let value: String = value.chars().filter(|c| !c.is_control()).collect();
    value.replace('\\', "\\\\")
}

fn is_ours(text: &str, id: &str) -> bool {
    value(text, GAME) == Some(id)
}

fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut lines = text.lines();
    lines
        .find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('='))
        .map(str::trim)
}

fn has_entry_for(dir: &Path, name: &str, depth: usize) -> bool {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files.map(|file| file.path()).any(|file| {
        if file.is_dir() {
            return depth > 0 && has_entry_for(&file, name, depth - 1);
        }
        let is_it = |it: Option<&str>| it.is_some_and(|it| it.eq_ignore_ascii_case(name));
        if file.extension() != Some(OsStr::new("desktop")) {
            return false;
        }
        let Ok(Some(text)) = read(&file, true) else {
            return false;
        };
        value(&text, GAME).is_none()
            && (is_it(file.file_stem().and_then(OsStr::to_str))
                || is_it(value(&text, "StartupWMClass"))
                || is_it(value(&text, "Name")))
    })
}

/// A file of no more than `most` bytes, by a link only with `links`. Never waits, as a pipe would
/// have it.
pub(super) fn open(file: &Path, links: bool, most: u64) -> Result<File> {
    let no_link = if links { 0 } else { libc::O_NOFOLLOW };
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | no_link)
        .open(file)?;
    let about = opened.metadata()?;
    ensure!(about.is_file(), "{} is not a file", file.display());
    ensure!(about.len() <= most, "{} is too large", file.display());
    Ok(opened)
}

/// The text of a file. `None` only if there is none.
fn read(file: &Path, links: bool) -> Result<Option<String>> {
    let opened = match open(file, links, TEXT) {
        Err(error) if is_absent(&error) => return Ok(None),
        opened => opened?,
    };
    let mut text = String::new();
    opened.take(TEXT).read_to_string(&mut text)?;
    Ok(Some(text))
}

fn is_absent(error: &anyhow::Error) -> bool {
    let error = error.downcast_ref::<std::io::Error>();
    error.is_some_and(|error| error.kind() == ErrorKind::NotFound)
}

/// Write a file that is not there, whole or not at all. One that comes meanwhile stays.
fn create(file: &Path, text: &str) -> Result<()> {
    std::fs::create_dir_all(file.parent().context("no folder")?)?;
    let part = cache::temporary_beside(file, "tmp");
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .and_then(|mut out| out.write_all(text.as_bytes()))
        .and_then(|()| std::fs::hard_link(&part, file));
    let _ = std::fs::remove_file(&part);
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "LOCAL-ONE";
    const TWO: &str = "9ZZTESTGAME1";
    const FARM: &str = "ferestre-test-farm";

    /// This very process, which runs for as long as the test. Each has another number, so
    /// `started` tells two launches apart only where they are not looked for.
    fn us() -> Run {
        let pid = std::process::id();
        Run {
            pid,
            started: start_time(Path::new("/proc"), pid).unwrap(),
            windows: Vec::new(),
        }
    }

    fn with(program: &str, is_hidden: bool) -> Run {
        let program = program.into();
        Run {
            windows: vec![Seen { program, is_hidden }],
            ..us()
        }
    }

    fn game(id: &str) -> Game {
        Game {
            name: format!("Game {id}"),
            exec: format!("/bin/ferestre run {id}"),
            ..Game::default()
        }
    }

    fn games(home: &Path) -> Files {
        let files = Files(home.to_path_buf());
        for id in [ONE, TWO] {
            files.begins(id, game(id), us()).unwrap();
            files.has_picture(id, b"a picture").unwrap();
        }
        files
    }

    fn line(files: &Files, id: &str, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(files.entry(id)).unwrap();
        value(&text, key).map(str::to_string)
    }

    fn window_of(files: &Files, id: &str) -> Option<String> {
        line(files, id, "StartupWMClass")
    }

    #[test]
    fn an_entry_is_hidden_and_every_value_stays_what_it_is() {
        let mut game = game(ONE);
        game.name = "A \\ game\nIcon=no".into();
        game.has_picture = true;
        let text = game.entry(ONE, "/a\\b.png", Some("a\\b\n[c]"));
        assert_eq!(value(&text, "NoDisplay"), Some("true"));
        assert_eq!(value(&text, "Name"), Some("A \\\\ gameIcon=no"));
        assert_eq!(value(&text, "Icon"), Some("/a\\\\b.png"));
        assert_eq!(value(&text, "StartupWMClass"), Some("a\\\\b[c]"));
        assert_eq!(text.lines().filter(|it| it.starts_with('[')).count(), 1);
        assert!(is_ours(&text, ONE) && !is_ours(&text, TWO));
    }

    #[test]
    fn the_picture_is_only_for_a_window_without_an_icon_and_at_rest() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        let picture = files.picture(ONE).display().to_string();
        let icon = || line(&files, ONE, "Icon");
        let run = with(FARM, false);
        assert_eq!(icon(), None, "not known yet");
        files.saw(ONE, Some(false), &run).unwrap();
        assert_eq!(icon(), Some(picture.clone()));
        files.saw(ONE, None, &run).unwrap();
        assert_eq!(icon(), Some(picture.clone()), "no answer is no news");
        files.saw(ONE, Some(true), &run).unwrap();
        assert_eq!(icon(), None);
        files.ends(ONE, &run).unwrap();
        assert_eq!(icon(), Some(picture), "one that is kept in the taskbar");
        files.begins(ONE, game(ONE), us()).unwrap();
        assert_eq!(icon(), None, "as it was the last time");
    }

    #[test]
    fn a_window_from_a_sandbox_is_found_by_the_program_it_has_now() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        files.saw(ONE, None, &with(FARM, false)).unwrap();
        assert_eq!(window_of(&files, ONE), None, "Plasma finds it itself");
        files.saw(ONE, None, &with("a-splash", true)).unwrap();
        assert_eq!(window_of(&files, ONE).as_deref(), Some("a-splash"));
        files.saw(ONE, None, &with(FARM, true)).unwrap();
        assert_eq!(window_of(&files, ONE).as_deref(), Some(FARM));
        files.ends(ONE, &us()).unwrap();
        assert_eq!(window_of(&files, ONE), None);
        // What has ended is not taken up again.
        files.saw(ONE, None, &with(FARM, true)).unwrap();
        assert_eq!(window_of(&files, ONE), None);
        for shared in ["steam_proton", "Gamescope"] {
            files.saw(TWO, None, &with(shared, true)).unwrap();
            assert_eq!(window_of(&files, TWO), None);
        }
    }

    #[test]
    fn games_with_the_same_program_do_not_get_each_others_icon() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        files.saw(ONE, None, &with(FARM, true)).unwrap();
        assert!(window_of(&files, ONE).is_some());
        let upper = with(&FARM.to_uppercase(), false);
        files.saw(TWO, None, &upper).unwrap();
        assert_eq!(window_of(&files, ONE), None);
        assert_eq!(window_of(&files, TWO), None);
        files.ends(TWO, &upper).unwrap();
        assert!(window_of(&files, ONE).is_some(), "the other has ended");
    }

    #[test]
    fn a_game_that_runs_twice_ends_with_the_last() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let pid = child.id();
        let other = Run {
            pid,
            started: start_time(Path::new("/proc"), pid).unwrap(),
            windows: Vec::new(),
        };
        files.begins(ONE, game(ONE), other.clone()).unwrap();
        files.saw(ONE, Some(true), &with(FARM, true)).unwrap();
        files.ends(ONE, &other).unwrap();
        assert_eq!(window_of(&files, ONE).as_deref(), Some(FARM));
        assert_eq!(line(&files, ONE, "Icon"), None, "it runs still");
        files.begins(ONE, game(ONE), other).unwrap();
        files.ends(ONE, &us()).unwrap();
        assert_eq!(window_of(&files, ONE), None);
        assert_eq!(line(&files, ONE, "Icon"), None, "the second does");
        // It is killed. The next launch, of any game, sees to it.
        child.kill().unwrap();
        child.wait().unwrap();
        let ended = files.begins(TWO, game(TWO), us()).unwrap();
        assert_eq!(ended, [pid]);
        assert!(line(&files, ONE, "Icon").is_some());
    }

    #[test]
    fn what_is_not_ours_is_neither_replaced_nor_removed() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        let applications = files.applications();
        let theirs = "[Desktop Entry]\nName=Mine\nExec=x\nStartupWMClass=Ferestre-Test-Farm\n";
        let mine = applications.join("mine.desktop");
        std::fs::write(&mine, theirs).unwrap();
        assert!(files.is_known(FARM) && files.is_known("MINE") && !files.is_known("other"));

        let entry = files.entry(ONE);
        let other_game = std::fs::read(files.entry(TWO)).unwrap();
        let not_ours: [&[u8]; 4] = [theirs.as_bytes(), b"\xff\xfe", b"", &other_game];
        for content in not_ours {
            std::fs::write(&entry, content).unwrap();
            assert!(files.begins(ONE, game(ONE), us()).is_err());
            assert!(files.begins(TWO, game(TWO), us()).is_ok(), "only that one");
            files.forget(ONE).unwrap();
            files.forget_all().unwrap();
            assert_eq!(std::fs::read(&entry).unwrap(), content);
        }
        // Nor what a link leads to, even if that has our mark.
        std::fs::remove_file(&entry).unwrap();
        let far = home.path().join("far");
        std::fs::write(&far, game(ONE).entry(ONE, "", None)).unwrap();
        let picture = files.picture(ONE);
        for link in [&entry, &picture] {
            std::os::unix::fs::symlink(&far, link).unwrap();
        }
        assert!(files.begins(ONE, game(ONE), us()).is_err());
        assert!(files.has_picture(ONE, b"a picture").is_err());
        files.forget(ONE).unwrap();
        files.forget_all().unwrap();
        assert!(far.is_file() && entry.is_symlink() && picture.is_symlink());
        assert_eq!(std::fs::read_to_string(mine).unwrap(), theirs);
    }

    #[test]
    fn a_pipe_in_the_way_is_an_error_and_no_wait() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        for file in [files.entry(ONE), files.picture(ONE), files.list()] {
            std::fs::remove_file(&file).unwrap();
            let name = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
            // Safety: makes a pipe of that name.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        }
        assert!(files.begins(ONE, game(ONE), us()).is_err());
        assert!(files.forget(ONE).is_err());
        assert!(!files.is_known("other"));
        std::fs::remove_file(files.list()).unwrap();
        assert!(files.begins(ONE, game(ONE), us()).is_err());
        assert!(files.has_picture(ONE, b"a picture").is_err());
    }

    #[test]
    fn a_removed_game_leaves_nothing_and_does_not_come_back() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        files.forget(ONE).unwrap();
        assert!(!files.entry(ONE).exists() && !files.picture(ONE).exists());
        assert!(files.entry(TWO).exists() && files.picture(TWO).exists());
        let still_told = |id: &str| {
            files.has_picture(id, b"a picture").unwrap();
            files.saw(id, Some(false), &with(FARM, true)).unwrap();
            files.ends(id, &us()).unwrap();
            !files.entry(id).exists() && !files.picture(id).exists()
        };
        assert!(still_told(ONE));
        // A picture whose entry is gone goes as well, and only what a game's is called.
        std::fs::write(files.picture(ONE), b"a picture").unwrap();
        std::fs::write(files.picture("holiday"), b"theirs").unwrap();
        assert_eq!(files.forget_all().unwrap().len(), 4);
        assert!(still_told(TWO) && !files.picture(ONE).exists());
        assert!(files.picture("holiday").exists());
    }

    #[test]
    fn only_one_changes_them_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        let files = games(home.path());
        let lock = files.lock().unwrap();
        assert!(files.forget_all().is_err() && files.forget(ONE).is_err());
        assert!(files.entry(ONE).exists());
        drop(lock);
        files.forget_all().unwrap();
        assert!(files.lock().is_ok(), "there is something to wait for");
    }
}
