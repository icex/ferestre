//! What is on the screen while a game is put aside or comes back: its last
//! picture, with its name, instead of the desktop.
//!
//! A process of its own draws it (`ferestre-overlay --cover`, `cover.rs` there),
//! so that one picture can follow another, whoever suspends or resumes the games.
//! Here is what that process is told. Whoever suspends or resumes a game keeps a
//! [`Cover`] meanwhile: once that is dropped, or its process ends, the picture goes
//! away. Nothing here fails: without the picture all goes on as it would.

use super::place::{self, Place};
use super::{again, Game, Games, Process, Record, Resumed, State};
use crate::bar::start::Program;
use crate::bar::{desktop, layer_shell};
use crate::paths::Paths;
use crate::{catalog, local, settings};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// By how much a suspend may be later for the picture, while the game still runs. It
/// takes a tenth of a second, and more on a busy computer.
const PATIENCE: Duration = Duration::from_millis(500);
/// The same if what draws it has to start first.
const STARTS_WITHIN: Duration = Duration::from_millis(1500);
/// How long until the window that is next is in front, under the picture.
const TURNS_WITHIN: Duration = Duration::from_secs(1);

/// How long the picture stays at most while a game is suspended or resumed, from when
/// it was asked for. Whoever does it holds the connection, which says at once that it
/// has failed or that its process has died, so these are only for one that hangs. All
/// that a big game on a slow disk may take has to fit: they are the limits of the steps.
pub const SAVES_WITHIN: Duration = sum(&[
    super::graphics::ANSWERS_WITHIN,
    super::MOVES_WITHIN,
    super::LOCK_WAIT,
]);
/// The one that runs may have to be put aside first.
pub const LOADS_WITHIN: Duration = sum(&[
    SAVES_WITHIN,
    super::READS_WITHIN,
    super::LOCK_WAIT,
    super::graphics::RETURNS_WITHIN,
    super::graphics::ANSWERS_WITHIN,
]);
/// A game that is started again: its launch, and then its window.
pub const STARTS_AGAIN_WITHIN: Duration = sum(&[again::STARTS_WITHIN, Duration::from_secs(60)]);

const fn sum(all: &[Duration]) -> Duration {
    let (mut sum, mut at) = (Duration::ZERO, 0);
    while at < all.len() {
        sum = sum.saturating_add(all[at]);
        at += 1;
    }
    sum
}

/// What the cover is told, as a line of JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ask {
    /// This game is about to stand still. Take its picture, and show that if the
    /// player is in it. Answered with [`Said::Shown`]. It is kept in this file for when
    /// the game comes back, if there is one.
    Leaves(Whose, Option<PathBuf>),
    /// The picture was there in time, and the suspend goes on under it. Only now it
    /// takes the keyboard: KWin gives that back to the game when a picture goes that
    /// had it, and one that was too late goes just as the game is put aside.
    InTime,
    /// It is suspended. Answered with [`Said::Front`].
    Saved,
    /// This one is about to come back.
    Comes(Whose),
    /// It runs again.
    Runs,
    /// It cannot, and is started again. The picture stays until that one's window is
    /// there, whoever is connected.
    Again,
    /// This one starts. Counts only while a picture is there.
    Starts(Whose),
    /// Go away: the player has something to read.
    Leave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Whose {
    /// The launch, if there is one yet.
    pub id: Option<String>,
    pub product_id: String,
    pub name: String,
    /// When the launch wakes its own game it also handles any restart.
    /// Its process survives exec, even when neither record exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launcher: Option<Process>,
}

impl Whose {
    pub fn of(record: &Record) -> Whose {
        Whose {
            id: Some(record.id.clone()),
            product_id: record.product_id.clone(),
            name: record.name.clone(),
            launcher: (record.run == std::process::id()).then_some(Process {
                pid: record.run,
                started: record.run_started,
            }),
        }
    }

    pub fn launcher_ended(&self) -> bool {
        self.launcher.is_some_and(|run| !run.is_there())
    }
}

/// What the cover answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Said {
    /// Whether the picture is over the game now.
    Shown(bool),
    /// The window that is in front now, by KWin's id. The picture is about to go.
    Front(String),
}

/// Where the cover listens, in a login's `XDG_RUNTIME_DIR`.
pub fn socket(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("ferestre/cover.sock")
}

/// The process we started last, if we did.
static STARTED: Mutex<Option<Child>> = Mutex::new(None);

pub struct Cover {
    stream: BufReader<UnixStream>,
    /// Its process has only just been started.
    is_new: bool,
}

impl Cover {
    /// A cover that is ready to be asked. It takes a third of a second to start.
    pub fn ready() -> Option<Cover> {
        let paths = Paths::from_env().ok()?;
        let is_on = settings::suspend_picture(paths.config_dir()).unwrap_or(false);
        if !is_on || super::desktop_problem(&paths).is_some() {
            return None;
        }
        let there = paths
            .var("XDG_RUNTIME_DIR")
            .and_then(|dir| UnixStream::connect(socket(Path::new(dir))).ok());
        let is_new = there.is_none();
        let stream = there.or_else(|| start(&paths))?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        Some(Cover {
            stream: BufReader::new(stream),
            is_new,
        })
    }

    fn asked(ask: &Ask) -> Option<Cover> {
        let mut cover = Cover::ready()?;
        cover.tell(ask).then_some(cover)
    }

    pub(super) fn leaves(record: &Record, file: Option<PathBuf>) -> Option<Cover> {
        Cover::asked(&Ask::Leaves(Whose::of(record), file))
    }

    pub fn comes(record: &Record) -> Option<Cover> {
        Cover::asked(&Ask::Comes(Whose::of(record)))
    }

    /// The game of this title was started, if a picture is there to go on with. To
    /// be kept until it runs.
    pub fn starts(product_id: &str, name: &str) -> Option<Cover> {
        Cover::there(&Ask::Starts(Whose {
            id: None,
            product_id: product_id.into(),
            name: name.into(),
            launcher: None,
        }))
    }

    /// Take away whatever picture is there.
    pub fn leave() {
        Cover::there(&Ask::Leave);
    }

    /// Ask one that is there already.
    fn there(ask: &Ask) -> Option<Cover> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
        let stream = UnixStream::connect(socket(Path::new(&dir))).ok()?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        let mut cover = Cover {
            stream: BufReader::new(stream),
            is_new: false,
        };
        cover.tell(ask).then_some(cover)
    }

    fn tell(&mut self, ask: &Ask) -> bool {
        let line = serde_json::json!(ask);
        writeln!(self.stream.get_ref(), "{line}").is_ok()
    }

    /// What it says next, if that is before `by`.
    fn said(&mut self, by: Instant) -> Option<Said> {
        let left = by.saturating_duration_since(Instant::now());
        let stream = self.stream.get_ref();
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        let mut line = String::new();
        self.stream.read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }

    /// Whether the game's picture is over it now. Waits a moment for that.
    pub(super) fn is_shown(&mut self) -> bool {
        // For the tests: they draw without a graphics card.
        let given = std::env::var("FERESTRE_COVER_PATIENCE_MS").ok();
        let patience = match given.and_then(|it| it.parse().ok()) {
            Some(milliseconds) => Duration::from_millis(milliseconds),
            None if self.is_new => STARTS_WITHIN,
            None => PATIENCE,
        };
        self.said(Instant::now() + patience) == Some(Said::Shown(true)) && self.tell(&Ask::InTime)
    }

    /// The game is suspended. Returns the window that is in front now.
    pub(super) fn saved(mut self) -> String {
        self.tell(&Ask::Saved);
        match self.said(Instant::now() + TURNS_WITHIN) {
            Some(Said::Front(id)) => id,
            _ => String::new(),
        }
    }

    /// The game runs again, and its picture gives way to it. Or it stays for the new
    /// launch, whose own process says so if nothing comes of that.
    pub(super) fn done(mut self, done: &Resumed) {
        self.tell(match done {
            Resumed::GoesOn => &Ask::Runs,
            Resumed::Again(_) => &Ask::Again,
        });
    }
}

/// How long after the bar has closed its suspend may take to begin.
const STAYS_READY: Duration = Duration::from_secs(5);

/// See [`keep_ready`].
pub struct Ready(#[allow(dead_code)] Arc<()>);

/// Have a cover ready for as long as this is kept, and a little longer.
pub fn keep_ready() -> Ready {
    let wanted = Arc::new(());
    let is_wanted = Arc::downgrade(&wanted);
    std::thread::spawn(move || {
        let cover = Cover::ready();
        while cover.is_some() && is_wanted.strong_count() > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        if cover.is_some() {
            std::thread::sleep(STAYS_READY);
        }
    });
    Ready(wanted)
}

/// Start the process. It is told everything else over this connection, which it has
/// as its standard input, or one of the next.
fn start(paths: &Paths) -> Option<UnixStream> {
    let program = Program {
        path: desktop::overlay_file(paths)?,
        args: vec!["--cover".into()],
        log: paths.state_dir().join("overlay.log"),
        mount: None,
        as_service: false,
    };
    let (ours, theirs) = UnixStream::pair().ok()?;
    let mut command = program.command(std::env::vars_os());
    command
        .envs(layer_shell::environment(paths))
        .stdin(Stdio::from(OwnedFd::from(theirs)));
    let child = command.spawn().ok()?;
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut earlier) = started.replace(child) {
        // It has ended, or is about to.
        std::thread::spawn(move || earlier.wait());
    }
    Some(ours)
}

/// Wait until the picture has gone, if this process started what draws it. It may
/// run from an AppImage that goes with us.
pub fn let_it_go() {
    let by = Instant::now() + Duration::from_secs(5);
    let started = STARTED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(mut child) = started else { return };
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < by {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A picture of the game's own that fills a screen, for one that has no last picture.
pub fn artwork(paths: &Paths, product_id: &str) -> Option<PathBuf> {
    if local::is_local_id(product_id) {
        let files = local::artwork(paths, product_id);
        let wide = files.hero.clone().or_else(|| files.landscape.clone());
        return wide.or_else(|| files.cover().cloned());
    }
    let cache = catalog::Cache::new(paths.cache_dir().join("catalog"));
    let files = [cache.hero_path(product_id), cache.cover_path(product_id)];
    files.into_iter().flatten().find(|file| file.is_file())
}

/// A launch's picture is called this, and then its id.
const PICTURE: &str = "ferestre-game-";
/// How long a drive may take to let go of a picture.
const GOES_WITHIN: Duration = Duration::from_secs(5);

/// What a picture is called while it is being written.
pub fn unfinished(picture: &Path) -> PathBuf {
    picture.with_extension("picture-new")
}

fn forget(picture: PathBuf) {
    // A network drive may be gone, and nobody is to wait for that.
    place::within(GOES_WITHIN, move || {
        for file in [unfinished(&picture), picture] {
            let _ = std::fs::remove_file(file);
        }
    });
}

impl Games {
    /// Where the last picture of a game that goes to `place` is kept, until the game
    /// goes on or ends. It goes where the rest of the game goes, and into the login's
    /// own folder in memory where nothing may be written to a disk. Without either it
    /// is not kept.
    pub(super) fn picture_in(&self, id: &str, place: &Place) -> Option<PathBuf> {
        let in_memory = || Some(&*self.scripts).filter(|dir| self.places.is_in_memory(dir));
        let dir = place.folder().or_else(in_memory)?;
        Some(dir.join(format!("{PICTURE}{id}.picture")))
    }

    /// The last picture of a suspended game, if one is kept.
    pub fn picture(&self, id: &str) -> Option<PathBuf> {
        self.read(id)?.picture
    }

    /// Whoever suspended this game is through with that, or has died: remove its
    /// picture unless it is suspended.
    pub fn tidy_picture(&self, id: &str, picture: &Path) {
        // Or it may be about to be.
        let Ok(_lock) = self.lock() else { return };
        if !self.is_suspended(id) {
            forget(picture.into());
        }
    }

    fn is_suspended(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|game| game.state == State::Suspended)
    }

    /// The pictures in `dir` whose game is not suspended.
    fn left_pictures(&self, dir: &Path) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        let left = entries.filter(|entry| {
            let name = entry.file_name();
            let parts = name.to_str().and_then(|name| name.rsplit_once('.'));
            parts.is_some_and(|(id, kind)| {
                kind.starts_with("picture")
                    && id
                        .strip_prefix(PICTURE)
                        .is_some_and(|id| super::is_id(id) && !self.is_suspended(id))
            })
        });
        left.map(|entry| entry.path()).collect()
    }

    /// Whether [`Games::clear_pictures`] has anything to do. Asks no other drive than
    /// Ferestre's own.
    pub(super) fn has_left_pictures(&self) -> bool {
        [&self.dir, &self.scripts]
            .into_iter()
            .any(|dir| !self.left_pictures(dir).is_empty())
            || self.all().iter().any(has_left)
    }

    /// With the lock held, so nobody is suspending one of them now: remove the pictures
    /// of games that are not suspended. What wrote them has died.
    pub(super) fn clear_pictures(&self) {
        for dir in [&self.dir, &self.scripts] {
            self.clear_pictures_in(dir);
        }
        for mut game in self.all().into_iter().filter(has_left) {
            self.forget_picture(&mut game.record);
            let _ = self.write(&game.record);
        }
    }

    pub(super) fn clear_pictures_in(&self, dir: &Path) {
        for picture in self.left_pictures(dir) {
            let _ = std::fs::remove_file(picture);
        }
    }

    pub(super) fn forget_picture(&self, record: &mut Record) {
        if let Some(picture) = record.picture.take() {
            forget(picture);
        }
    }

    /// The processes of a launch's game.
    pub fn processes(&self, id: &str) -> Vec<u32> {
        let group = self.read(id).and_then(|record| record.cgroup());
        group.map(|group| group.processes()).unwrap_or_default()
    }
}

fn has_left(game: &Game) -> bool {
    game.record.picture.is_some() && game.state != State::Suspended
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Cover, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let stream = BufReader::new(ours);
        (
            Cover {
                stream,
                is_new: false,
            },
            theirs,
        )
    }

    #[test]
    fn a_restart_by_the_launch_can_be_followed_between_records() {
        let mut record = super::super::tests::record("first");
        let whose = Whose::of(&record);
        assert!(whose.launcher.is_some());
        assert!(!whose.launcher_ended());
        record.run_started += 1;
        let sent = serde_json::to_string(&Whose::of(&record)).unwrap();
        assert!(serde_json::from_str::<Whose>(&sent)
            .unwrap()
            .launcher_ended());
        record.run = 0;
        // A separate resumer can start another process instead.
        assert!(!Whose::of(&record).launcher_ended());
    }

    #[test]
    fn a_suspend_waits_only_a_moment_for_the_picture() {
        let (mut cover, theirs) = pair();
        let began = Instant::now();
        assert!(!cover.is_shown());
        assert!(began.elapsed() < PATIENCE * 5);
        for shown in [true, false] {
            writeln!(&theirs, "{}", serde_json::json!(Said::Shown(shown))).unwrap();
            assert_eq!(cover.is_shown(), shown);
        }
        // Told of the one that was there, and of that alone.
        let mut line = String::new();
        BufReader::new(&theirs).read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<Ask>(&line).unwrap(), Ask::InTime);
        // It has crashed.
        drop(theirs);
        assert!(!cover.is_shown());
        assert_eq!(cover.saved(), "");
    }

    #[test]
    fn once_the_game_is_saved_the_window_in_front_is_told() {
        let (cover, theirs) = pair();
        writeln!(&theirs, "{}", serde_json::json!(Said::Front("{7}".into()))).unwrap();
        assert_eq!(cover.saved(), "{7}");
        let mut line = String::new();
        BufReader::new(theirs).read_line(&mut line).unwrap();
        assert_eq!(serde_json::from_str::<Ask>(&line).unwrap(), Ask::Saved);
    }
}
