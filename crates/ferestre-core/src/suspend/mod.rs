//! Suspending a game: it stands still, its memory is moved out of the way as
//! far as the system allows, and it goes on where it was when it is resumed.
//!
//! With `[suspend-games] enabled = true`, `ferestre run` starts the game in a
//! systemd scope of its own, `ferestre-game-<id>.scope`, with everything that
//! belongs to it: Wine's server and services, Gamescope and the client that
//! holds a Store game's images. What serves the launch stays outside. A record
//! of the launch in the state folder names the scope, so that the window, the
//! bar, `ferestre suspend` and a later Ferestre all find it.
//!
//! What counts is whether the scope is frozen, not what the record says: the
//! desktop thaws a game whose window the player brings back, and whoever holds
//! something for the game follows the scope ([`Launch::follow`]).
//!
//! A suspended game lasts as long as the desktop session. Its windows end with
//! that, so it can never go on in the next one, even where the login's systemd
//! and with it the scope stay ("lingering"). What is left of it is ended then,
//! by its launch or by the next Ferestre that looks ([`Games::tend`]).

pub mod again;
pub mod apart;
pub mod at_end;
mod cgroup;
pub mod cover;
mod drive;
mod graphics;
mod kwin;
mod native;
mod pings;
pub mod place;
mod pointer;
mod readback;
pub mod restart;
mod room;

pub use again::{Again, Gone, Lost, Resumed, Start};
use again::{Found, Habit, Question, Watch, Work};
pub(crate) use cgroup::is_process_frozen;
pub use drive::Drive;
use ferestre_vram::{Broken, Returns};
pub use graphics::{graphics_go_to, memory_goes_to, GraphicsMemory, Moved, NormalMemory};
pub use kwin::{ask_kwin, follow, follow_focus, forget_script, Focus};
pub(crate) use native::age;
pub use room::FREE_TO_PLAY;

use crate::closing::{Asking, CLOSES_WITHIN};
use crate::paths::Paths;
use crate::running::{self, is_locked, own_uid};
use crate::settings;
use crate::{anticheat, bar, notify, shutdown_guard};
use anyhow::{bail, ensure, Context, Result};
use cgroup::Cgroup;
pub use cgroup::Left;
use cover::Cover;
use graphics::Holder;
use kwin::Kwin;
use place::{Place, Places};
use room::Graphics;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;
/// What a launch puts in front of the game's command line, as a JSON list. Read
/// by `scripts/game-session.py`.
pub const SCOPE_ENV: &str = "FERESTRE_GAME_SCOPE";
/// For tests: MiB instead of [`FREE_TO_PLAY`].
const FREE_TO_PLAY_ENV: &str = "FERESTRE_SUSPEND_FREE_TO_PLAY_MB";

const FREEZES_WITHIN: Duration = Duration::from_secs(5);
const ENDS_WITHIN: Duration = Duration::from_secs(5);
/// For the game to see that it lost the focus.
const SETTLES: Duration = Duration::from_millis(300);
/// A game that ends this soon after it went on may not cope with the pause.
const COPES_AFTER: u64 = 15;
/// How long a game's memory may take to be moved out: gigabytes, to a slow disk
/// perhaps.
pub const MOVES_WITHIN: Duration = Duration::from_secs(120);
/// How long a game's memory may take to be read back in before it goes on, and
/// how long if it is only to close: a stop waits for that.
const READS_WITHIN: Duration = Duration::from_secs(60);
const READS_TO_CLOSE: Duration = Duration::from_secs(10);
/// How often a launch looks whether its suspended game can still go on, whether one
/// that was just resumed does, and whether memory runs out while it runs.
const CHECK: Duration = Duration::from_secs(1);
const CHECK_RUNNING: Duration = Duration::from_secs(5);
/// How often it is seen to that a suspended game without its launch has a guard.
const LOOKS_FOR_A_GUARD: Duration = Duration::from_secs(30);
/// How long one that was killed may take to be gone from the list of processes.
const GOES_WITHIN: Duration = Duration::from_secs(1);
/// How long one suspend or resume may wait for another, which may be moving
/// gigabytes to the disk.
const LOCK_WAIT: Duration = Duration::from_secs(90);

/// A process that is still the same one when its pid is looked at again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Process {
    pid: u32,
    started: u64,
}

impl Process {
    fn of(pid: u32) -> Option<Process> {
        let started = bar::start_time(Path::new("/proc"), pid)?;
        Some(Process { pid, started })
    }

    /// Whether it still runs. One that was killed in a frozen group stays as a
    /// zombie: nobody there can take note of its end.
    fn is_there(self) -> bool {
        is_process_there(self.pid) && Process::of(self.pid) == Some(self)
    }

    /// Whether it has begun to end, or has.
    fn is_ending(self) -> bool {
        // From linux/sched.h: it is on its way out, and what it had is being closed.
        const PF_EXITING: u32 = 4;
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.pid));
        let flags = stat.ok().and_then(|stat| {
            // After the name, the seventh.
            stat.rsplit(") ").next()?.split(' ').nth(6)?.parse().ok()
        });
        !self.is_there() || flags.is_none_or(|flags: u32| flags & PF_EXITING != 0)
    }

    /// The letter that `/proc` has for what process `pid` is doing.
    fn state(pid: u32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        stat.rsplit(") ").next()?.chars().next()
    }
}

/// Whether process `pid` runs. One that has ended can stay in the list of
/// processes for some seconds: see [`clear_orphans`].
pub(crate) fn is_process_there(pid: u32) -> bool {
    !matches!(Process::state(pid), None | Some('Z' | 'X'))
}

/// What is kept of a launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Record {
    /// Names the launch and its scope: 16 hex digits.
    pub id: String,
    pub product_id: String,
    pub name: String,
    /// The `WINEPREFIX`.
    pub prefix: PathBuf,
    /// The client's profile ID of the Player, for a Store game.
    #[serde(default)]
    pub player: Option<String>,
    boot: String,
    /// The `ferestre run` process, and when it started.
    run: u32,
    run_started: u64,
    /// Whether the game may be a Linux program: see [`crate::bar::Launch::native`].
    #[serde(default)]
    native: bool,
    /// Why this launch cannot be suspended. It has no scope then.
    #[serde(default)]
    pub refused: Option<String>,
    #[serde(default)]
    cgroup: Option<PathBuf>,
    /// Where the launch is asked for the game's memory, if it can be.
    #[serde(default)]
    socket: Option<PathBuf>,
    /// The game's own process, and the desktop its windows are on, from when it
    /// was suspended. Without either it cannot go on.
    #[serde(default)]
    game: Option<Process>,
    #[serde(default)]
    desktop: Option<Process>,
    /// All of its processes then: it may not get on without any of them.
    #[serde(default)]
    parts: Vec<Process>,
    /// How to start it again if its launch has ended.
    #[serde(default)]
    start: Start,
    /// It can never go on, for this reason, and is to be started again.
    #[serde(default)]
    lost: Option<Lost>,
    /// In Unix seconds.
    #[serde(default)]
    pub suspended_at: Option<u64>,
    /// If the player was in it then, the window that got the focus instead, by
    /// KWin's id. Empty if none did.
    #[serde(default)]
    pub left_for: Option<String>,
    /// Seconds it was suspended before that.
    #[serde(default)]
    pub away: u64,
    /// When it was last resumed.
    #[serde(default)]
    resumed_at: Option<u64>,
    /// What became of its graphics memory, while it is suspended. `None` if that
    /// is not known (yet).
    #[serde(default)]
    pub graphics: Option<GraphicsMemory>,
    /// The same of its normal memory.
    #[serde(default)]
    pub memory: Option<NormalMemory>,
    /// Why nothing of it was written to a disk, if that is so, while it is
    /// suspended.
    #[serde(default)]
    pub in_memory: Option<String>,
    /// The file with its last picture, while it is suspended: see [`cover`].
    #[serde(default)]
    picture: Option<PathBuf>,
    /// Its memory is still being moved out. It may not even be frozen yet.
    #[serde(default)]
    moving: bool,
    /// It runs for a moment, out of sight, to be written to the disk whole: see [`at_end`].
    #[serde(default)]
    saving: bool,
    /// It was written to the disk before a shutdown, and that is not read back yet: until then
    /// it is as if it were only in memory.
    #[serde(default)]
    unchecked: bool,
    /// If it runs in a room of its own, and so may be kept over a restart.
    #[serde(default)]
    pub room: Option<restart::Room>,
    /// Whether it is, while it is suspended.
    #[serde(default)]
    pub kept: Option<restart::Kept>,
    /// It was asked to close, and is ended by force if it does not in time. It
    /// must not be suspended any more: it would be killed as it saves.
    #[serde(default)]
    pub closing: bool,
    /// The player ended it without letting it close.
    #[serde(default)]
    pub ended: bool,
}

impl Record {
    fn unit(&self) -> String {
        format!("ferestre-game-{}.scope", self.id)
    }

    fn is_this_boot(&self) -> bool {
        boot_id().is_some_and(|boot| boot == self.boot)
    }

    /// Whether its `ferestre run` is still there.
    pub fn is_attended(&self) -> bool {
        let run = Process {
            pid: self.run,
            started: self.run_started,
        };
        // One that was killed can stay as a zombie for as long as a drive does not
        // answer it, and does nothing any more.
        self.is_this_boot() && run.is_there()
    }

    /// Its `ferestre run`, while that is there.
    pub fn run(&self) -> Option<u32> {
        self.is_attended().then_some(self.run)
    }

    /// Have its `ferestre run` close the game, which asks it first.
    pub fn ask_to_close(&self) -> Result<()> {
        ensure!(
            self.is_attended(),
            "Nothing is left that could ask {} to close",
            self.name
        );
        // Safety: a signal to the process that was just seen to be the launch.
        let sent = unsafe { libc::kill(self.run as i32, libc::SIGTERM) };
        ensure!(sent == 0, std::io::Error::last_os_error());
        Ok(())
    }

    fn cgroup(&self) -> Option<Cgroup> {
        let path = self.cgroup.as_deref().filter(|_| self.is_this_boot())?;
        Cgroup::open(Path::new(cgroup::ROOT), path, &self.unit())
    }

    /// Whether it is in a room that is there.
    pub fn has_room(&self) -> bool {
        self.room.as_ref().is_some_and(restart::Room::is_there)
    }

    /// Whether its game is a Linux program, going by what is there now.
    fn is_native(&self, pids: &[u32]) -> bool {
        self.native && native::is_it(Path::new("/proc"), pids)
    }

    /// Whether the desktop it was suspended on is still there.
    fn has_desktop(&self) -> bool {
        self.is_this_boot() && self.desktop.is_none_or(Process::is_there)
    }

    /// Whether its memory is there, or can come back.
    fn has_all(&self) -> bool {
        !self.has_moved()
            || self.is_attended()
            || ferestre_vram::can_adopt()
            || self.returns() != Returns::Never
    }

    /// Whether it is suspended but can never go on: its desktop has ended,
    /// something killed the game or a part of it and left the rest of its scope, or
    /// memory of it that was on the disk has gone with its launch.
    fn is_lost(&self) -> bool {
        self.cgroup().is_some_and(|group| group.is_frozen())
            && !(self.has_desktop() && self.lost_by().is_none())
    }

    /// Whether something kills the suspended game. It stops being frozen then, as when it
    /// goes on, but nobody told it to.
    fn is_being_killed(&self) -> bool {
        let is_let_go = || self.cgroup().is_some_and(|group| group.is_let_go());
        !is_let_go()
            && (self.lost_by().is_some()
                || self
                    .cgroup()
                    .is_none_or(|group| group.wait("populated", false, FREEZES_WITHIN))
                    && !is_let_go())
    }

    /// Whether it went on only a moment ago, and nobody asked it to close.
    fn has_just_gone_on(&self) -> bool {
        !self.closing
            && self
                .resumed_at
                .is_some_and(|at| seconds_since(at) < COPES_AFTER)
    }

    /// Whether it is still there after a restart, for all that is known.
    pub fn is_safe(&self) -> bool {
        restart::is_kept(self) && self.is_checked()
    }

    /// Whether what may be on the disk is not still to be read back.
    pub fn is_checked(&self) -> bool {
        !self.unchecked
    }

    /// It runs again: add the time it stood still.
    fn settle(&mut self) {
        self.moving = false;
        self.saving = false;
        self.unchecked = false;
        if let Some(since) = self.suspended_at.take() {
            self.away += unix_seconds().saturating_sub(since);
        }
        self.left_for = None;
        self.graphics = None;
        if !self.is_never_kept() {
            self.kept = None;
        }
        self.memory = None;
        self.in_memory = None;
        self.parts.clear();
    }

    fn has_moved_graphics(&self) -> bool {
        matches!(&self.graphics, Some(GraphicsMemory::Moved(it)) if it.bytes > 0)
    }

    /// What becomes of what is on the disk, now that its launch has died.
    fn returns(&self) -> Returns {
        match self.cgroup() {
            Some(group) if !self.has_moved_graphics() => ferestre_vram::returns(group.path()),
            _ => Returns::Never,
        }
    }

    /// Whether any of its memory is on the disk, for all that is known.
    fn has_moved(&self) -> bool {
        self.has_moved_graphics()
            || matches!(&self.memory, Some(NormalMemory::Moved(it)) if it.bytes > 0)
    }

    /// Whether it is known that none is.
    fn has_it_all(&self) -> bool {
        matches!(self.graphics, Some(GraphicsMemory::Stays { .. }))
            && !matches!(self.memory, Some(NormalMemory::Moved(_)))
    }

    /// Whether its launch may hold it, and the game cannot go on without that.
    fn is_held_by_its_launch(&self) -> bool {
        self.suspended_at.is_some() && !self.has_it_all()
    }

    /// Where its normal memory is while it is suspended, and how much of it, for the
    /// player.
    pub fn memory_texts(&self) -> Vec<String> {
        let only = self.in_memory.is_some().then(|| "in memory only".into());
        let mut texts: Vec<String> = only.into_iter().chain(self.on_disk_text()).collect();
        let Some(Left { stays, swapped }) = self.left() else {
            return texts;
        };
        texts.push(format!("{} stays in memory", crate::human_bytes(stays)));
        // Next to nothing is not worth a word.
        if swapped >= 1 << 20 {
            let to = if ferestre_vram::memory::is_swap_in_memory(&room::swaps()) {
                "compressed in memory (zram), where it takes less"
            } else {
                "in the system's swap"
            };
            texts.push(format!("{} {to}", crate::human_bytes(swapped)));
        }
        texts
    }

    /// What the system still has of its normal memory now.
    pub fn left(&self) -> Option<Left> {
        self.cgroup().map(|group| group.left())
    }

    fn on_disk_text(&self) -> Option<String> {
        if !self.is_attended() && !ferestre_vram::can_adopt() {
            // It has come back by itself, or is about to.
            return None;
        }
        match self.memory.as_ref()? {
            NormalMemory::Moved(moved) => {
                // Nobody writes what is empty.
                let [gone, written] = [moved.bytes, moved.written].map(crate::human_bytes);
                Some(if moved.written >= moved.bytes / 10 * 9 {
                    format!("{gone} of memory on the disk")
                } else {
                    format!("{gone} of memory freed, {written} on the disk")
                })
            }
            NormalMemory::Stays(_) => None,
        }
    }

    /// Why none is. It is left to the system then, which may swap it.
    pub fn memory_stays_because(&self) -> Option<&str> {
        match self.memory.as_ref()? {
            NormalMemory::Stays(why) => Some(why),
            NormalMemory::Moved(_) => None,
        }
    }

    /// Where its graphics memory is while it is suspended, for the player.
    pub fn graphics_text(&self) -> Option<String> {
        Some(match self.graphics.as_ref()? {
            GraphicsMemory::Moved(moved) => {
                let size = crate::human_bytes(moved.bytes);
                format!("{size} of graphics memory on the disk")
            }
            GraphicsMemory::Stays { bytes: 0, .. } => "graphics memory stays on the card".into(),
            GraphicsMemory::Stays { bytes, .. } => {
                let size = crate::human_bytes(*bytes);
                format!("{size} of graphics memory stays on the card")
            }
        })
    }

    /// Why it stays on the card.
    pub fn graphics_stay_because(&self) -> Option<&str> {
        match self.graphics.as_ref()? {
            GraphicsMemory::Stays { why, .. } => Some(why),
            GraphicsMemory::Moved(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Its scope is not known yet.
    Starting,
    Running,
    Suspended,
    /// Nothing of it runs, but it is on the disk, from before a restart mostly. It
    /// goes on when it is started. See [`restart`].
    Kept,
    /// Nothing of it is left but the record, or nothing that could go on.
    Gone,
}

/// A launch, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub record: Record,
    pub state: State,
}

impl Game {
    fn of(record: Record) -> Game {
        let state = match (record.cgroup(), record.is_attended()) {
            _ if record.is_lost() => State::Gone,
            (Some(group), _) if group.is_frozen() => State::Suspended,
            (Some(group), _) if group.is_populated() => State::Running,
            (None, true) if record.refused.is_some() => State::Running,
            (None, true) if record.cgroup.is_none() => State::Starting,
            _ => State::Gone,
        };
        let is_kept = || !record.ended && restart::is_kept(&record);
        let state = match state {
            State::Gone if is_kept() => State::Kept,
            state => state,
        };
        Game { record, state }
    }

    /// Whether it is being suspended, but is not put aside yet: it may go on.
    pub fn is_moving(&self) -> bool {
        matches!(self.state, State::Running | State::Suspended) && self.record.moving
    }

    /// Why it cannot be suspended now, as far as can be told without trying.
    pub fn refusal(&self) -> Option<&str> {
        match self.state {
            State::Running if self.record.closing || self.record.lost.is_some() => {
                Some("The game is closing.")
            }
            State::Running if self.record.moving => Some("The game is being suspended."),
            State::Running => self.record.refused.as_deref(),
            State::Starting => Some("The game is still starting."),
            State::Suspended | State::Kept => Some("The game is suspended already."),
            State::Gone => Some("The game has ended."),
        }
    }
}

/// The launches recorded in a state folder.
#[derive(Debug, Clone)]
pub struct Games {
    dir: PathBuf,
    /// Where KWin reads scripts from, and launches are asked for a game's memory.
    /// Not on a disk that may be full.
    scripts: PathBuf,
    free_to_play: u64,
    places: Places,
    /// Games suspended at one time.
    most: usize,
}

/// What came of [`Games::suspend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suspended {
    /// It is suspended. This many bytes of its memory were moved out, and that
    /// left so many more to use: less, as what is compressed takes room too.
    Yes { moved: u64, freed: u64 },
    /// Somebody resumed it while its memory was being moved.
    GoesOn,
}

/// How a game stands still.
enum Stood {
    /// It has let go of its windows.
    Away,
    /// They are minimised. The window that got the focus then: see [`Record::left_for`].
    Hidden(String),
}

impl Games {
    pub fn of(paths: &Paths) -> Games {
        let limit = |name: &str, usual: u64| {
            paths
                .var(name)
                .and_then(|mb| mb.parse::<u64>().ok())
                .map_or(usual, |mb| mb.saturating_mul(1 << 20))
        };
        let dir = paths.state_dir().join("game-scopes");
        Games {
            scripts: paths
                .var("XDG_RUNTIME_DIR")
                .map_or(dir.clone(), PathBuf::from),
            dir,
            free_to_play: limit(FREE_TO_PLAY_ENV, FREE_TO_PLAY),
            places: Places::of(paths),
            most: settings::most_suspended_games(paths.config_dir())
                .unwrap_or(settings::DEFAULT_SUSPENDED_GAMES),
        }
    }

    /// Every launch there is a record of.
    pub fn all(&self) -> Vec<Game> {
        let entries = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut all: Vec<Game> = entries
            .filter_map(|entry| {
                let name = entry.file_name();
                self.read(name.to_str()?.strip_suffix(".json")?)
            })
            .map(Game::of)
            .collect();
        all.sort_by(|a, b| a.record.id.cmp(&b.record.id));
        all
    }

    pub fn suspended(&self) -> Vec<Game> {
        let mut all = self.all();
        all.retain(|game| game.state == State::Suspended);
        all
    }

    /// The games that wait on the disk.
    pub fn kept(&self) -> Vec<Game> {
        let mut all = self.all();
        all.retain(|game| game.state == State::Kept);
        all
    }

    /// The games that stand still, wherever their memory is, and those that are being
    /// suspended just now, but for those that [are safe](Record::is_safe). All of them are
    /// lost if the session ends.
    pub fn put_aside(&self) -> Vec<Game> {
        let mut all = self.all();
        // One whose suspend has died before it stood still runs on.
        let is_busy = is_locked(&self.dir.join("lock"));
        all.retain(|game| game.state == State::Suspended || is_busy && game.is_moving());
        all.retain(|game| !game.record.is_safe());
        all
    }

    /// Why no more games can be suspended beside those that are. The launch
    /// `leaving` is about to be resumed.
    pub fn are_full(&self, leaving: Option<&str>) -> Option<String> {
        let mut held = self.suspended();
        held.retain(|game| Some(game.record.id.as_str()) != leaving);
        let are = match held.len() {
            1 => "1 game is".to_string(),
            many => format!("{many} games are"),
        };
        (held.len() >= self.most).then(|| format!("{are} suspended already. End one of them first"))
    }

    /// The game of this product that was suspended but can never go on, before anybody
    /// has cleared it away.
    pub fn lost(&self, product_id: &str) -> Option<Game> {
        self.all().into_iter().find(|game| {
            let record = &game.record;
            record.is_lost()
                && record.has_desktop()
                && record.product_id.eq_ignore_ascii_case(product_id)
        })
    }

    /// The launch of this product that is there now.
    pub fn find(&self, product_id: &str) -> Option<Game> {
        let all = self.all().into_iter().filter(|game| {
            game.state != State::Gone && game.record.product_id.eq_ignore_ascii_case(product_id)
        });
        // One that runs before one that waits on the disk.
        all.min_by_key(|game| game.state == State::Kept)
    }

    pub fn get(&self, id: &str) -> Option<Game> {
        self.read(id).map(Game::of)
    }

    /// A launch was to bring this kept game back and could not yet: the record is again what
    /// it was, if the game still is on the disk.
    pub fn put_back(&self, was: &Record) -> Result<()> {
        let _lock = self.lock()?;
        match restart::is_kept(was) {
            true => self.write(was),
            false => Ok(()),
        }
    }

    /// The first processes of the rooms that Ferestre has made for games and that are there.
    pub(crate) fn rooms(&self) -> Vec<u32> {
        let entries = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let rooms = entries.filter_map(|entry| {
            let name = entry.file_name();
            let record = self.read(name.to_str()?.strip_suffix(".json")?)?;
            let first = record.room.as_ref()?.process()?;
            let group = std::fs::read_to_string(format!("/proc/{}/cgroup", first.pid)).ok()?;
            let is_its_own = group.trim_end().ends_with(&format!("/{}", record.unit()));
            (record.is_this_boot() && first.is_there() && is_its_own).then_some(first.pid)
        });
        rooms.collect()
    }

    /// Say no to a change of a suspended game's files.
    pub fn refuse_change(&self, product_id: &str) -> Result<()> {
        match self.find(product_id) {
            Some(game) if matches!(game.state, State::Suspended | State::Kept) => {
                bail!(
                    "{} is suspended. Resume it or end it first",
                    game.record.name
                )
            }
            _ => Ok(()),
        }
    }

    /// Look after the launches that no `ferestre run` attends any more, and
    /// end what is left of games that cannot go on. Returns the games that
    /// were suspended and have ended, other than by the player's wish, each
    /// once. Does nothing while another game is being suspended or resumed.
    pub fn tend(&self) -> Vec<Gone> {
        let wants = |record: &Record| {
            record.is_lost()
                || !record.is_attended()
                    && match Game::of(record.clone()).state {
                        State::Gone => true,
                        // The desktop woke it.
                        State::Running => record.suspended_at.is_some(),
                        State::Starting | State::Suspended | State::Kept => false,
                    }
        };
        let all = self.all();
        // Its launch and whoever suspended it may have been killed together.
        let is_alone = |game: &Game| game.state == State::Suspended && !game.record.is_attended();
        if all
            .iter()
            .any(|game| is_alone(game) && !game.record.is_safe())
        {
            self.have_a_guard_at_times();
        }
        let is_wanted = all.iter().any(|game| wants(&game.record));
        if !is_wanted && !self.has_left_pictures() {
            return Vec::new();
        }
        let Ok(Some(_lock)) = running::try_lock(&self.dir.join("lock")) else {
            return Vec::new();
        };
        self.clear_pictures();
        let mut lost = Vec::new();
        for Game { record, .. } in self.all() {
            if !wants(&record) {
                continue;
            }
            // Whoever resumes it now has to know why it does not go on.
            if self.is_coming_back(&record.id) {
                continue;
            }
            self.bury(&record);
            // Its launch says it, and clears up, itself.
            if record.is_attended() {
                continue;
            }
            let name = record.name.clone();
            let state = Game::of(record.clone()).state;
            if state == State::Kept {
                continue;
            }
            if state != State::Gone {
                // It is told to be lost once it has ended. One that is kept is not lost, and
                // must not run until systemd has ended it: `wake` sees to that.
                let is_ending = || cgroup::is_ending(&record.unit());
                if record.is_being_killed() || !restart::is_kept(&record) && is_ending() {
                    continue;
                }
                match self.wake(record) {
                    Ok(Resumed::GoesOn) => {}
                    Ok(Resumed::Again(again)) => lost.push(Gone {
                        name,
                        again: Some(again),
                    }),
                    Err(error) => {
                        let text = again::later_text(&error);
                        notify::desktop(&format!("{name} cannot go on yet"), &text);
                    }
                }
            } else if self.remove(&record.id) && record.suspended_at.is_some() && !record.ended {
                lost.push(Gone { name, again: None });
            }
        }
        lost
    }

    /// End what is left of a game that cannot go on. With the lock held.
    fn bury(&self, record: &Record) {
        if let Some(group) = record.cgroup().filter(|_| record.is_lost()) {
            if let Err(error) = group.kill(ENDS_WITHIN) {
                eprintln!("-- {} is lost, and did not end: {error}", record.name);
            }
        }
    }

    /// Suspend the game of launch `id`. `frozen` is called as soon as it stands
    /// still; its memory is moved out after that, to the [`Place`] that Settings
    /// has now. It stays suspended however little that leaves free: it needed more
    /// while it ran. For `leaving` see [`Games::are_full`].
    pub fn suspend(
        &self,
        id: &str,
        leaving: Option<&str>,
        frozen: impl FnOnce(),
    ) -> Result<Suspended> {
        let available = || room::available(Path::new("/proc")).unwrap_or(0);
        let before = available();
        // While the game still runs: a drive may take a while to answer.
        let place = self.places.find();
        let mut cover = None;
        let cgroup = self.freeze(id, leaving, &place, &mut cover)?;
        frozen();
        let stays = || cgroup.is_frozen() && !self.is_coming_back(id);
        // What has not gone to a file, to wherever the system swaps to.
        let mut moved = match self.read(id).and_then(|record| record.memory) {
            Some(NormalMemory::Moved(it)) => it.bytes,
            _ => 0,
        };
        if room::may_swap(&place) {
            moved += cgroup.reclaim(stays);
        }
        let freed = available().saturating_sub(before);
        if !stays() {
            return Ok(Suspended::GoesOn);
        }
        match self.has_moved(id, cover.map(Cover::saved)) {
            Ok(true) => {}
            Ok(false) => return Ok(Suspended::GoesOn),
            Err(error) => eprintln!("-- {error:#}"),
        }
        if let Some(why) = place.warning().filter(|_| place.is_fallback()) {
            notify::desktop("The suspended game stays in memory", &why);
        }
        self.have_a_guard();
        Ok(Suspended::Yes { moved, freed })
    }

    /// Record that a suspend is finished, and the window that its picture made way
    /// for. False if the game goes on by now.
    fn has_moved(&self, id: &str, left_for: Option<String>) -> Result<bool> {
        let _lock = self.lock()?;
        let mut record = self.read(id).context("There is no such game")?;
        if !record.cgroup().is_some_and(|group| group.is_frozen()) {
            return Ok(false);
        }
        record.moving = false;
        record.left_for = left_for.or(record.left_for);
        self.write(&record)?;
        Ok(true)
    }

    /// Wait until a suspend or a resume that somebody has begun is over. The game
    /// goes on if that takes too long. Returns whether it is suspended for good.
    pub fn finish_suspend(&self, id: &str) -> Result<bool> {
        // A freeze that has begun is over then. If the game still runs, whoever
        // began it has died.
        let lock = self.lock()?;
        let died = |game: &Game| game.is_moving() && game.state == State::Running;
        if let Some(game) = self.get(id).filter(died) {
            goes_on(self.wake(game.record)?)?;
        }
        drop(lock);
        let by = Instant::now() + MOVES_WITHIN;
        let changes = |game: &Game| {
            game.is_moving() || game.state == State::Suspended && self.is_coming_back(id)
        };
        loop {
            match self.get(id) {
                Some(game) if changes(&game) && Instant::now() < by => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Some(game) if changes(&game) => {
                    return self.go_on_behind(id).map(|()| false);
                }
                game => return Ok(game.is_some_and(|game| game.state == State::Suspended)),
            }
        }
    }

    /// `cover` gets the picture that is over the game from here on, if there is one.
    fn freeze(
        &self,
        id: &str,
        leaving: Option<&str>,
        place: &Place,
        cover: &mut Option<Cover>,
    ) -> Result<Cgroup> {
        let _lock = self.lock()?;
        goes_on(self.wake(self.read(id).context("There is no such game")?)?)?;
        let game = self.get(id).context("There is no such game")?;
        if let Some(why) = game.refusal() {
            bail!("{why}");
        }
        if let Some(why) = self.are_full(leaving) {
            bail!("{why}");
        }
        let mut record = game.record;
        let cgroup = record.cgroup().context("The game has ended")?;
        let pids = cgroup.processes();
        let is_native = record.is_native(&pids);
        let (unit, not_done) = (record.unit(), format!("{} was not suspended", record.name));
        are_told_apart(&pids)?;
        let windows_game = match is_native {
            true => None,
            false => Some(whole(&pids, &record.prefix)?),
        };
        let mut kwin = Kwin::connect(&self.scripts, &unit)?;
        let desktop = kwin.pid().and_then(Process::of);
        // Another desktop does not put its windows away. In a room it may do that itself.
        let is_kwin = desktop.is_some() || !record.has_room();
        let game = match windows_game {
            Some(game) => {
                if is_kwin {
                    kwin.owners(&pids)
                        .and_then(|owners| own_windows(&owners, &record.prefix))
                        .context(not_done)?;
                }
                game
            }
            None => {
                let owners = match is_kwin {
                    true => kwin.owners_if_any(&pids).context(not_done)?,
                    false => Vec::new(),
                };
                let proc_root = Path::new("/proc");
                native::game(proc_root, &pids, &owners, native::age(proc_root, &pids))?
            }
        };
        if let Some(folder) = place.folder() {
            self.clear_pictures_in(folder);
        }
        let picture = self.picture_in(id, place);
        *cover = Cover::leaves(&record, picture.clone());
        record.picture = picture.filter(|_| cover.is_some());
        let mut suspend = || -> Result<()> {
            // Before the game loses the focus, or the desktop's panels come up. One
            // that takes longer would come up over what is there by then.
            cover.take_if(|cover| !cover.is_shown());
            let front = match is_kwin {
                true => kwin.leave(&pids)?,
                false => None,
            };
            let was_in_front =
                front.is_none_or(|pid| pids.contains(&pid) || bar::is_bar(Path::new("/proc"), pid));
            std::thread::sleep(SETTLES);
            record.game = Process::of(game);
            record.desktop = desktop;
            record.suspended_at = Some(unix_seconds());
            record.moving = true;
            record.graphics = None;
            record.memory = None;
            record.in_memory = place.in_memory_because();
            self.write(&record)?;
            self.have_a_guard_soon();
            let to = |_| place.clone();
            match self.stand_still(&mut record, &mut kwin, &pids, is_kwin, is_native, to)? {
                Stood::Away => {
                    record.left_for = was_in_front.then(String::new);
                    return self.write(&record);
                }
                // Under its picture nothing is in front yet: see `has_moved`.
                Stood::Hidden(next) if was_in_front && cover.is_none() => {
                    record.left_for = Some(next);
                }
                Stood::Hidden(_) => {}
            }
            // Without it, only Ferestre's window does not come back, and nobody
            // is told of the memory.
            let _ = self.write(&record);
            Ok(())
        };
        if let Err(error) = suspend() {
            let error = error.context(format!("{} was not suspended", record.name));
            if let Err(stays) = self.thaw(&record, Some(&self.beside(id))) {
                record.moving = false;
                let _ = self.write(&record);
                return Err(error.context(format!("{stays:#}")));
            }
            self.settle(record);
            return Err(error);
        }
        Ok(cgroup)
    }

    /// Have the game of `pids`, which runs, stand still with its windows out of the way: first
    /// it is kept on the disk if it can be, then its memory is moved `to` a place, which may
    /// depend on whether it was kept. `record` says what became of both, and is not written
    /// here. On an error the game may run or stand still.
    fn stand_still(
        &self,
        record: &mut Record,
        kwin: &mut Kwin,
        pids: &[u32],
        is_kwin: bool,
        is_native: bool,
        to: impl FnOnce(bool) -> Place,
    ) -> Result<Stood> {
        let cgroup = record.cgroup().context("The game has ended")?;
        // First, so that a frozen game never stands there with nothing to
        // wake it, whatever becomes of us.
        if is_kwin {
            kwin.watch(&cgroup.processes())?;
        }
        // While it still runs: some of it takes calls that it makes itself.
        // That can take seconds, so what stands still is hidden at once.
        let mut hidden = Vec::new();
        let mut next = String::new();
        let mut hide = || {
            if is_kwin && hidden.is_empty() {
                let still = held_still(&cgroup.processes());
                // Only a window that was hidden can have come back. If this
                // failed, all of them get another chance below, once every
                // process has stopped.
                match kwin.hide(&still, pids) {
                    Ok(front) => {
                        hidden = still;
                        next = front;
                    }
                    Err(error) => eprintln!("-- could not hide the window early: {error:#}"),
                }
            }
        };
        // Before any of it is moved. It stands still from then on.
        let (kept, stopped) = restart::keep(record, &mut hide).unzip();
        let stopped = stopped.flatten();
        let is_away = stopped.as_ref().is_some_and(|it| it.is_away);
        record.kept = kept;
        if !is_kwin && !is_away {
            let why = record.kept.as_ref().map(restart::Kept::why);
            let why = why.unwrap_or_default();
            bail!("on this desktop only a game that can be kept over a restart can. {why}");
        }
        let place = to(stopped.is_some());
        record.in_memory = place.in_memory_because();
        let moved = graphics::out(record, &cgroup, &place, is_native, &mut hide);
        cgroup
            .freeze(FREEZES_WITHIN)
            .context("a part of it did not stop in time")?;
        if stopped.is_some() {
            // The end of the session lets it run once more, only to end it.
            restart::may_write(&cgroup.processes(), false);
        }
        drop(stopped);
        let parts = cgroup.processes().into_iter().filter_map(Process::of);
        record.parts = parts.filter(|it| it.is_there()).collect();
        if is_away {
            // It has no window that could come back.
            (record.graphics, record.memory) = moved.unzip();
            return Ok(Stood::Away);
        }
        if !hidden.is_empty() {
            ensure!(kwin.are_hidden(&hidden)?, "its window came back");
        }
        ensure!(
            cgroup.is_frozen(),
            "the game was woken while it was being suspended"
        );
        let pids = cgroup.processes();
        let last = kwin.hide(&pids, &pids)?;
        if !last.is_empty() {
            next = last;
        }
        // The player may have brought a window back just now, or one the
        // game had asked for has come up.
        ensure!(
            kwin.are_hidden(&pids)? && cgroup.is_frozen(),
            "its window came back"
        );
        if let Err(error) = pointer::release(&pids) {
            eprintln!("-- {} may keep the mouse: {error:#}", record.name);
        }
        (record.graphics, record.memory) = moved.unzip();
        Ok(Stood::Hidden(next))
    }

    /// Have the player warned before a shutdown while a game is suspended. Its launch sees to
    /// that too, unless something kills it just then.
    fn have_a_guard(&self) {
        let state = self.dir.parent().unwrap_or(&self.dir);
        if shutdown_guard::is_there(state) {
            return;
        }
        if let Err(error) = shutdown_guard::start() {
            eprintln!("-- you are not warned before a shutdown: {error}");
        }
    }

    /// The same without waiting for the login's systemd, which may take seconds.
    fn have_a_guard_soon(&self) {
        let games = self.clone();
        let thread = std::thread::Builder::new().name("guard".into());
        let _ = thread.spawn(move || games.have_a_guard());
    }

    /// The same for whoever looks once a second, as a guard that cannot start would not the
    /// next time either.
    fn have_a_guard_at_times(&self) {
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_none_or(|last| last.elapsed() > LOOKS_FOR_A_GUARD) {
            *last = Some(Instant::now());
            self.have_a_guard_soon();
        }
    }

    /// Read the memory of a suspended game back in, so that it does not stutter
    /// as it goes on. That can take a while and needs no lock: until it is over
    /// the game is as suspended as before, and stays so if we die. It is over
    /// early once the game is thawed or ended, by anybody, or memory runs out.
    /// While somebody else does it, this waits for them, and takes their place
    /// if they die.
    ///
    /// The game [is coming back](Games::is_coming_back) for as long as what this
    /// returns is kept. That is so for one that is lost too.
    fn read_back(&self, id: &str, limit: Duration) -> Option<std::fs::File> {
        let by = Instant::now() + limit;
        let record = self.read(id)?;
        let group = record.cgroup()?;
        let waits = || Instant::now() < by && group.is_frozen();
        let mark = loop {
            match running::try_lock(&self.mark(id)) {
                Ok(None) if waits() => std::thread::sleep(Duration::from_millis(20)),
                mark => break mark.ok().flatten(),
            }
        };
        let waits = || waits() && !record.is_lost();
        if !waits() {
            return mark;
        }
        let go_on = || waits() && !self.is_nearly_full();
        // Only its launch may on most systems.
        let read = match record.socket.as_deref().filter(|_| record.is_attended()) {
            Some(socket) => graphics::read_back(socket, go_on).is_ok(),
            None => readback::read_back(&group.processes(), go_on).is_ok(),
        };
        if !read {
            eprintln!(
                "-- the system does not let Ferestre read {}'s memory back first",
                record.name
            );
        }
        mark
    }

    /// Whether somebody has begun to resume a game that still stands still. The
    /// kernel lets go of the lock if they die.
    fn is_coming_back(&self, id: &str) -> bool {
        is_locked(&self.mark(id))
    }

    /// Let the game of `record` go on, and bring its window to the front. If it never
    /// can, what is left of it is dropped, and it is to be started again.
    fn resume(&self, record: &Record) -> Result<Resumed> {
        let id = &record.id;
        let cover = Cover::comes(record);
        let _mark = self.read_back(id, READS_WITHIN);
        let _lock = self.lock()?;
        let done = match self.read(id) {
            Some(mut now) => {
                now.closing = false;
                self.go_on(now, &[])?
            }
            // Its launch has seen it end before us, and starts it again.
            None => {
                ensure!(record.is_attended(), "{} has ended", record.name);
                Resumed::Again(record.again(Lost::PartEnded))
            }
        };
        if let Some(cover) = cover {
            cover.done(&done);
        }
        Ok(done)
    }

    /// End the suspended game of `record`, drop what was saved of it, and have it
    /// started again.
    fn start_again(&self, record: &Record) -> Result<Resumed> {
        let _lock = self.lock()?;
        // It may have gone on since the player was asked, and have been suspended anew.
        ensure!(
            self.is_still_suspended(record),
            "{} is not suspended as it was",
            record.name
        );
        let now = self.get(&record.id).context("The game has ended")?;
        self.give_up(now.record, Lost::Unwanted)
    }

    /// With the lock held: end the game, and have it started again.
    fn give_up(&self, mut record: Record, lost: Lost) -> Result<Resumed> {
        eprintln!("-- {} cannot go on: {lost:?}", record.name);
        // First, for its launch, which sees it end. If this fails, that it is being
        // resumed says it too.
        record.lost = Some(lost.clone());
        if let Err(error) = self.write(&record) {
            eprintln!("-- {error:#}");
        }
        if let Some(group) = record.cgroup() {
            let killed = group.kill(ENDS_WITHIN);
            killed.with_context(|| format!("{} did not end", record.name))?;
        }
        if let Ok(mut kwin) = Kwin::connect(&self.scripts, &record.unit()) {
            kwin.forget();
        }
        let again = record.again(lost);
        if !record.is_attended() {
            self.remove(&record.id);
        }
        Ok(Resumed::Again(again))
    }

    /// The same for one that could not stay suspended: the player may be in
    /// another game by now, which stays in front.
    fn go_on_behind(&self, id: &str) -> Result<()> {
        let _mark = self.read_back(id, READS_WITHIN);
        let _lock = self.lock()?;
        let record = self.read(id).context("There is no such game")?;
        goes_on(self.go_on(record, &self.beside(id))?)
    }

    /// The processes of the other games that run.
    fn beside(&self, id: &str) -> Vec<u32> {
        let mut others = self.all();
        others.retain(|game| game.record.id != id && game.state == State::Running);
        let groups = others.iter().filter_map(|game| game.record.cgroup());
        groups.flat_map(|group| group.processes()).collect()
    }

    /// A game is about to be asked to close, and ended if it does not: let it
    /// go on if it is suspended, and have nobody suspend it after that. The time
    /// it has to save begins when this returns.
    pub fn resume_to_close(&self, id: &str) -> Result<()> {
        // Before anything: one that cannot go on is not to be started again.
        let close = || -> Result<Record> {
            let mut record = self.read(id).context("There is no such game")?;
            record.closing = true;
            self.write(&record).map(|()| record)
        };
        {
            let _lock = self.lock()?;
            close()?;
        }
        let _mark = self.read_back(id, READS_TO_CLOSE);
        let _lock = self.lock()?;
        let record = close()?;
        if record.cgroup().is_some_and(|group| group.is_frozen()) {
            goes_on(self.go_on(record, &[])?)?;
        }
        Ok(())
    }

    /// With the lock held. Its window comes to the front, unless one of the
    /// processes in `beside` has the focus.
    fn go_on(&self, mut record: Record, beside: &[u32]) -> Result<Resumed> {
        if Game::of(record.clone()).state == State::Kept {
            bail!("{} waits on the disk. Start it to go on", record.name);
        }
        // Resumed already, by the desktop or somebody else.
        if record.suspended_at.is_none() && record.cgroup().is_some_and(|it| !it.is_frozen()) {
            return Ok(Resumed::GoesOn);
        }
        if let Err(error) = self.thaw(&record, Some(beside)) {
            return self.not_yet(record, error);
        }
        record.resumed_at = Some(unix_seconds());
        self.settle(record);
        Ok(Resumed::GoesOn)
    }

    /// The suspended game did not go on. If it never can, it is ended, and started
    /// again if the player still wants it. Or else `error` says why.
    fn not_yet(&self, record: Record, error: anyhow::Error) -> Result<Resumed> {
        // By the player, who does not wait for the lock.
        if record.ended || self.is_ended(&record.id) {
            bail!("{} was ended", record.name);
        }
        let has_desktop = record.has_desktop();
        let lost = why_lost(&record, &error);
        if has_desktop && lost.is_none() {
            return Err(error);
        }
        eprintln!("-- {error:#}");
        if let Some(lost) = lost.filter(|_| has_desktop && !record.closing) {
            return self.give_up(record, lost);
        }
        if let Some(group) = record.cgroup() {
            let _ = group.kill(ENDS_WITHIN);
        }
        bail!(cannot_go_on(&record.name));
    }

    /// Bring a game's memory back from the disk, if it was moved, and let the game
    /// run. Its windows come back in between, in front unless one of the processes
    /// in `beside` has the focus. With `None` they are there already, and go away
    /// for as long as its memory takes: see `kwin`. A game must not
    /// run without its memory, so if that cannot come back the game
    /// stays suspended, whoever has thawed it.
    fn thaw(&self, record: &Record, beside: Option<&[u32]>) -> Result<()> {
        let was_attended = record.is_attended();
        let done = self.thaw_once(record, beside);
        // Its launch died as it did this. What it held may come back without it.
        let deadline = Instant::now() + GOES_WITHIN;
        let may_help = |error: &anyhow::Error| {
            was_attended
                && record.cgroup().is_some()
                && Broken::of(error).is_none()
                && error.downcast_ref::<Lost>().is_none()
        };
        while done.as_ref().is_err_and(may_help) && Instant::now() < deadline {
            if !record.is_attended() {
                return self.thaw_once(record, beside);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        done
    }

    fn thaw_once(&self, record: &Record, beside: Option<&[u32]>) -> Result<()> {
        let cgroup = &record.cgroup().context(Broken::Ended)?;
        // One that the desktop has woken may have ended something of its own by now.
        if let Some(lost) = record.lost_by().filter(|_| beside.is_some()) {
            bail!(lost);
        }
        ensure!(record.has_desktop(), cannot_go_on(&record.name));
        let Some(holder) = Holder::of(record, cgroup)? else {
            bail!(Lost::LaunchEnded);
        };
        let unit = record.unit();
        // A desktop that does not answer leaves them minimised.
        let mut kwin = Kwin::connect(&self.scripts, &unit).ok();
        let mut beside = beside;
        if beside.is_none() && record.is_held_by_its_launch() {
            let pids = cgroup.processes();
            // Until it has its memory, it is to stand still even if its launch dies.
            let _ = cgroup.freeze(FREEZES_WITHIN);
            if let Some(kwin) = &mut kwin {
                let _ = kwin.hide(&held_still(&pids), &pids);
            }
            beside = Some(&[]);
        }
        restart::may_write(&cgroup.processes(), true);
        let done = holder.fetch().and_then(|()| {
            // From here on it changes, and what is on the disk does not. Not before: without
            // room for its memory it stays suspended, and must be there after a restart.
            restart::drop_copy(record);
            if let Some(kwin) = &mut kwin {
                // Its windows first: see `kwin`.
                kwin.forget();
                if let Some(beside) = beside {
                    let _ = kwin.show(&cgroup.processes(), beside);
                }
            }
            holder.go_on()?;
            cgroup.thaw(FREEZES_WITHIN).context("it does not run")
        });
        if done.is_err() && !cgroup.is_populated() {
            // Ended meanwhile: nothing is left to hold still.
            if let Some(kwin) = &mut kwin {
                kwin.forget();
            }
        } else if let Err(error) = &done {
            let _ = cgroup.freeze(FREEZES_WITHIN);
            if restart::is_kept(record) {
                restart::may_write(&cgroup.processes(), false);
            }
            if Broken::of(error).is_some() {
                return done;
            }
            if let Some(kwin) = &mut kwin {
                let pids = cgroup.processes();
                let _ = kwin.watch(&pids);
                let _ = kwin.hide(&pids, &pids);
                let _ = pointer::release(&pids);
            }
        }
        done.with_context(|| format!("{} stays suspended", record.name))
    }

    /// Record that the game runs. It does, whether that can be written or not.
    fn settle(&self, mut record: Record) {
        self.forget_picture(&mut record);
        record.settle();
        if let Err(error) = self.write(&record) {
            eprintln!(
                "-- {} runs, but that was not recorded: {error:#}",
                record.name
            );
        }
    }

    /// The scope was thawed, by the desktop perhaps: put the record right.
    fn woken(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self.read(id).context("There is no such game")?;
        // An older Ferestre knows nothing of what is on the disk. It lets the game go on
        // without that, and records that it runs.
        let runs = |it: Cgroup| it.is_populated() && !it.is_frozen();
        if record.suspended_at.is_none()
            && record.cgroup().is_some_and(runs)
            && record.socket.as_deref().is_some_and(graphics::holds)
        {
            record.suspended_at = Some(unix_seconds());
            let _ = self.write(&record);
        }
        self.wake(record).map(drop)
    }

    /// The same with the lock held. Does nothing for a game that stands still, or
    /// whose record says already that it runs.
    fn wake(&self, mut record: Record) -> Result<Resumed> {
        let group = record.cgroup();
        if record.suspended_at.is_none() || group.as_ref().is_some_and(Cgroup::is_frozen) {
            return Ok(Resumed::GoesOn);
        }
        let group = group.filter(Cgroup::is_populated);
        if restart::is_kept(&record) {
            // At the end of the session systemd lets it run, to end it. What is on
            // the disk is all there, and it must not go on beside that.
            match &group {
                Some(group) if !cgroup::is_wanted(&record.unit()) => {
                    group.kill(ENDS_WITHIN)?;
                    return Ok(Resumed::GoesOn);
                }
                None => return Ok(Resumed::GoesOn),
                Some(_) => {}
            }
        }
        if let Some(group) = group {
            if record.moving {
                restart::let_run(&record);
            }
            // Whoever saved it out of sight has died, so its windows are not back.
            let beside = record.saving.then(|| self.beside(&record.id));
            // Its window goes away again for as long as its memory takes.
            let is_away = record.is_held_by_its_launch();
            let cover = is_away.then(|| Cover::comes(&record)).flatten();
            // Closed from the taskbar, it is not to be started again.
            let unit = record.unit();
            let kwin = Kwin::connect(&self.scripts, &unit);
            let asked = kwin.and_then(|mut kwin| kwin.are_to_close(&group.processes()));
            record.closing |= asked.unwrap_or(false);
            let done = match self.thaw(&record, beside.as_deref()) {
                Ok(()) => Resumed::GoesOn,
                // It had all it needs, ran, and has ended by itself: closed from the
                // taskbar, a small Linux program is that fast. Wine takes longer.
                Err(_) if record.native && !is_away && !group.is_populated() => Resumed::GoesOn,
                Err(error) => self.not_yet(record.clone(), error)?,
            };
            if let Some(cover) = cover {
                cover.done(&done);
            }
            if matches!(done, Resumed::Again(_)) {
                return Ok(done);
            }
            // It may stay, and be suspended again.
            record.closing &= record.native && !group.is_populated();
        }
        self.settle(record);
        Ok(Resumed::GoesOn)
    }

    /// End the game of launch `id` at once. What it has not saved is lost.
    pub fn end(&self, id: &str) -> Result<()> {
        self.end_and(id, false)
    }

    /// End a suspended game, but not what is kept of it on the disk.
    pub fn put_down(&self, id: &str) -> Result<()> {
        self.end_and(id, true)
    }

    fn end_and(&self, id: &str, stays_kept: bool) -> Result<()> {
        let was_there = !stays_kept && self.end_as_it_comes_back(id);
        let _lock = self.lock()?;
        let Some(mut record) = self.read(id) else {
            ensure!(was_there, "There is no such game");
            return Ok(());
        };
        let is_kept = Game::of(record.clone()).state == State::Kept;
        let stays_kept = stays_kept && restart::is_kept(&record);
        if !stays_kept {
            restart::forget(&record);
        }
        if is_kept {
            if !stays_kept {
                self.remove(id);
            }
            return Ok(());
        }
        let Some(cgroup) = record.cgroup() else {
            if was_there {
                if !record.is_attended() {
                    self.remove(id);
                }
                return Ok(());
            }
            ensure!(
                !record.is_attended(),
                "This game can only be asked to close"
            );
            bail!("The game has ended");
        };
        // First, or its launch reports a crash. A full disk does not keep the
        // player from getting the memory back.
        record.ended = !stays_kept;
        if let Err(error) = self.write(&record) {
            eprintln!("-- {error:#}");
        }
        let killed = cgroup.kill(ENDS_WITHIN);
        if let Ok(mut kwin) = Kwin::connect(&self.scripts, &record.unit()) {
            kwin.forget();
        }
        killed.with_context(|| format!("{} did not end", record.name))?;
        if !record.is_attended() && !stays_kept {
            self.remove(id);
        }
        Ok(())
    }

    /// Whoever resumes a game has the lock while its memory comes from the disk,
    /// which can take most of a minute. That is over at once when the game has
    /// gone, so [`Games::end`] does not wait for it. Whether it did end the game.
    fn end_as_it_comes_back(&self, id: &str) -> bool {
        let Some(mut record) = self.read(id).filter(|_| self.is_coming_back(id)) else {
            return false;
        };
        let Some(cgroup) = record.cgroup() else {
            return false;
        };
        // First, or its launch reports a crash.
        record.ended = true;
        let _ = self.write(&record);
        cgroup.kill(ENDS_WITHIN).is_ok()
    }

    /// Resume whatever is suspended in `prefix`, and let nothing there be
    /// suspended from now on. Before anything asks or signals a game there: a
    /// frozen one cannot answer, and a signal would end it without a save.
    pub fn wake_prefix(&self, prefix: &Path) {
        for game in self.all() {
            if game.state != State::Gone && running::same_dir(&game.record.prefix, prefix) {
                if let Err(error) = self.resume_to_close(&game.record.id) {
                    eprintln!("-- {error:#}");
                }
            }
        }
    }

    /// Have the windows of the game in `prefix` close, where that is a Linux program that
    /// Wine cannot be asked for. Whether any was asked.
    pub fn close_native(&self, prefix: &Path) -> bool {
        let is_it = |game: &Game| {
            let record = &game.record;
            record.native
                && game.state == State::Running
                && running::same_dir(&record.prefix, prefix)
        };
        let all = self.all();
        all.into_iter()
            .filter(is_it)
            .filter(|game| self.close_windows(&game.record).0)
            .count()
            > 0
    }

    /// Whether any was asked, and which other programs have windows: [`native::beside`].
    fn close_windows(&self, record: &Record) -> (bool, Vec<u32>) {
        let pids = record.cgroup().map(|group| group.processes());
        let Some(pids) = pids.filter(|pids| record.is_native(pids)) else {
            return (false, Vec::new());
        };
        let (unit, proc_root) = (record.unit(), Path::new("/proc"));
        let close = || -> Result<(bool, Vec<u32>)> {
            let mut kwin = Kwin::connect(&self.scripts, &unit)?;
            let owners = kwin.owners_if_any(&pids)?;
            let beside = native::beside(proc_root, &pids, &owners);
            let is_asked = kwin.close(&native::windows(proc_root, &pids, &owners))?;
            Ok((is_asked, beside))
        };
        close().unwrap_or_else(|error| {
            eprintln!("-- {} was not asked to close: {error:#}", record.name);
            (false, Vec::new())
        })
    }

    /// What is free for another game with these suspended, in bytes. Graphics
    /// memory that is on the disk is on no card any more, and so not counted.
    fn free(&self) -> Option<u64> {
        let available = room::available(Path::new("/proc"))?;
        Some(room::left(available, self.graphics()))
    }

    /// The suspended games, and what they leave free, if that is too little for
    /// a big game.
    pub fn tight(&self) -> Option<(Vec<Game>, u64)> {
        let held = self.suspended();
        let free = self.free().filter(|_| !held.is_empty())?;
        (free < self.free_to_play).then_some((held, free))
    }

    fn graphics(&self) -> Graphics {
        let pids: Vec<u32> = self
            .suspended()
            .iter()
            .filter_map(|game| game.record.cgroup())
            .flat_map(|group| group.processes())
            .collect();
        room::graphics(Path::new("/proc"), &pids)
    }

    /// Whether hardly any memory is left: a tenth of what a big game takes.
    fn is_nearly_full(&self) -> bool {
        let available = room::available(Path::new("/proc"));
        available.is_some_and(|available| available < self.free_to_play / 10)
    }

    /// Locked by whoever resumes the game.
    fn mark(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.resume"))
    }

    /// Where a launch is asked for its game's memory.
    fn socket(&self, id: &str) -> PathBuf {
        self.scripts.join(format!("ferestre-game-{id}.graphics"))
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn read(&self, id: &str) -> Option<Record> {
        if !is_id(id) {
            return None;
        }
        let mut record: Record =
            serde_json::from_slice(&std::fs::read(self.file(id)).ok()?).ok()?;
        record.look_for_its_copy();
        (record.id == id).then_some(record)
    }

    fn write(&self, record: &Record) -> Result<()> {
        let mut record = record.clone();
        // See `end_as_it_comes_back`: whoever writes now may not know it yet.
        record.ended |= self.is_ended(&record.id);
        let file = self.file(&record.id);
        // Two can write at a time: the player ends a game that somebody resumes.
        // Safety: it only says the number of this thread, which no other one has.
        let thread = unsafe { libc::gettid() };
        let new = file.with_extension(format!("{thread}.new"));
        std::fs::write(&new, serde_json::to_vec_pretty(&record)?)
            .and_then(|()| std::fs::rename(&new, &file))
            .with_context(|| format!("writing {}", file.display()))
    }

    /// Whether the player has ended the game.
    fn is_ended(&self, id: &str) -> bool {
        self.read(id).is_some_and(|record| record.ended)
    }

    fn remove(&self, id: &str) -> bool {
        let _ = std::fs::remove_file(self.mark(id));
        let _ = std::fs::remove_file(self.socket(id));
        if let Some(mut record) = self.read(id) {
            self.forget_picture(&mut record);
            for file in record.room.iter().flat_map(|it| it.files()) {
                let _ = std::fs::remove_file(file);
            }
        }
        std::fs::remove_file(self.file(id)).is_ok()
    }

    /// Held while something is done with a game. Readers do not need it.
    fn lock(&self) -> Result<std::fs::File> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            if let Some(lock) = running::try_lock(&self.dir.join("lock"))? {
                return Ok(lock);
            }
            ensure!(
                Instant::now() < deadline,
                "Another game is being suspended or resumed"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Why the game of `record` can never go on, as `error` came of it. `None` if it may
/// still: what is wrong now can pass.
fn why_lost(record: &Record, error: &anyhow::Error) -> Option<Lost> {
    let said = error.downcast_ref::<Lost>().cloned();
    said.or_else(|| Broken::of(error).map(Lost::from))
        .or_else(|| record.lost_by())
}

/// For whoever only wants the game to go on, or to close.
fn goes_on(done: Resumed) -> Result<()> {
    match done {
        Resumed::GoesOn => Ok(()),
        Resumed::Again(again) => bail!(cannot_go_on(&again.name)),
    }
}

fn cannot_go_on(name: &str) -> String {
    format!("{name} cannot go on. What it had not saved is lost")
}

/// Those of `pids` that are held by whoever moves their memory.
fn held_still(pids: &[u32]) -> Vec<u32> {
    let is_held = |pid: &u32| Process::state(*pid) == Some('t');
    pids.iter().copied().filter(is_held).collect()
}

/// [`Games::wake_prefix`] for the games of this user's state folder.
pub fn wake(prefix: &Path) {
    if let Ok(paths) = Paths::from_env() {
        Games::of(&paths).wake_prefix(prefix);
    }
}

/// [`Games::close_native`] for the games of this user's state folder.
pub fn close_native(prefix: &Path) -> bool {
    Paths::from_env().is_ok_and(|paths| Games::of(&paths).close_native(prefix))
}

/// Take note of the processes of a game that have ended and whose parent has too.
/// They are our children then, see [`ferestre_vram::stay_above`], and would stay in
/// the list of processes until we end. Those that we started ourselves are not in
/// the scope.
fn clear_orphans(unit: &str) {
    let own = std::process::id();
    let list = std::fs::read_to_string(format!("/proc/self/task/{own}/children"));
    for pid in list.unwrap_or_default().split_whitespace() {
        let group = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        if let (true, Ok(pid)) = (group.contains(unit), pid.parse()) {
            take_note_of_end(pid);
        }
    }
}

/// Only one that has ended is waited for. Of one that is traced, `waitpid` would
/// take the news that the thread that traces it waits for.
fn take_note_of_end(pid: u32) {
    if !is_process_there(pid) {
        // Safety: it only says that a child of ours has ended.
        unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) };
    }
}

fn are_told_apart(pids: &[u32]) -> Result<()> {
    ensure!(
        !pids.is_empty() && !pids.contains(&std::process::id()),
        "The game's processes cannot be told apart from Ferestre's"
    );
    Ok(())
}

/// What runs in a scope but the programs `beside` the game.
fn rest_of(group: &Cgroup, beside: &[u32]) -> Vec<u32> {
    let mut rest = native::without(Path::new("/proc"), &group.processes(), beside);
    rest.retain(|pid| is_process_there(*pid));
    rest
}

/// Whether everything that runs in `prefix` is among `pids`, the game itself
/// included, and we are not. Freezing less would leave half a game running, or
/// another program without its Wine server. Returns the game's own process.
fn whole(pids: &[u32], prefix: &Path) -> Result<u32> {
    let proc_root = Path::new("/proc");
    are_told_apart(pids)?;
    let there = running::processes_in(proc_root, own_uid(), prefix);
    // The biggest, which is also what the kernel ends first without memory.
    let game = there
        .into_iter()
        .filter(|p| pids.contains(&p.pid))
        .filter(|p| !running::title_images(std::slice::from_ref(p)).is_empty())
        .map(|p| p.pid)
        .max_by_key(|pid| room::held(proc_root, *pid))
        .context("The game is still starting")?;
    let others = running::everything_in(proc_root, own_uid(), prefix);
    ensure!(
        others.iter().all(|pid| pids.contains(pid)),
        "Another program runs in the game's Wine prefix, or one from an earlier start. Close \
         the game and start it again"
    );
    Ok(game)
}

/// Whether the windows of a scope are all the game's. A browser it opened may
/// be in there too, with work of the player's in it.
fn own_windows(owners: &[u32], prefix: &Path) -> Result<()> {
    let wine = running::everything_in(Path::new("/proc"), own_uid(), prefix);
    for pid in owners.iter().filter(|pid| !wine.contains(pid)) {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        let name = name.trim();
        ensure!(
            name.starts_with("gamescope"),
            "{name}, which the game started, would stop with it. Close {name} first"
        );
    }
    Ok(())
}

/// What a launch says of its game.
#[derive(Debug, Clone)]
pub struct Details {
    pub product_id: String,
    pub name: String,
    pub prefix: PathBuf,
    pub player: Option<String>,
    /// See [`crate::bar::Launch::native`].
    pub native: bool,
    /// See [`refusal`].
    pub refused: Option<String>,
    /// To keep it over a restart, or to bring back one that was.
    pub room: Option<restart::Wanted>,
}

/// Why no game can be suspended in this session, in words for the player.
pub fn desktop_problem(paths: &Paths) -> Option<&'static str> {
    session_problem(paths, false)
}

/// The same for one that `lets_go` of its windows itself: see [`restart`].
pub fn session_problem(paths: &Paths, lets_go: bool) -> Option<&'static str> {
    let kde = paths.var("XDG_CURRENT_DESKTOP").is_some_and(|names| {
        names
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
    });
    if paths.var("GAMESCOPE_WAYLAND_DISPLAY").is_some() {
        Some("Games cannot be suspended in a Gamescope session yet.")
    } else if paths.var("WAYLAND_DISPLAY").is_none() {
        Some("For now games can be suspended only on KDE Plasma with Wayland.")
    } else if !(kde || lets_go) {
        Some(
            "For now games can be suspended only on KDE Plasma with Wayland. On other desktops \
             with Wayland some can that are kept over a restart, which is a setting of its own.",
        )
    } else {
        None
    }
}

/// Folders below the game's that are looked through for anti-cheat.
const LEVELS: u32 = 8;

/// Why the game in `game_dir`, started through `executable`, must not be
/// suspended. `requested` gives a variable as the game will have it.
pub fn refusal(
    game_dir: &Path,
    executable: &str,
    keeps_steam_overlay: bool,
    known_problem: Option<&str>,
    requested: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    // Not being able to look counts as found.
    let protected = !anticheat::detect(game_dir, executable).is_empty()
        || anticheat::is_within(game_dir, LEVELS).unwrap_or(true)
        || anticheat::ALL
            .iter()
            .any(|runtime| anticheat::needed(runtime, game_dir, executable))
        || requested(anticheat::LIBRARY_ENV).is_some_and(|value| !value.is_empty());
    let why = if protected {
        Some("This game uses anti-cheat, which may take the pause for cheating.")
    } else if requested("FERESTRE_IMAGE_VIEW").is_some_and(|view| view == "real-path") {
        Some("This game runs in a separate view of its files and cannot be suspended.")
    } else if keeps_steam_overlay {
        Some("A game started with Steam's overlay cannot be suspended.")
    } else {
        known_problem
    };
    why.map(str::to_string)
}

/// The launch's own end: the record, for as long as `ferestre run` lives.
pub struct Launch {
    games: Games,
    id: String,
    unit: String,
    scoped: bool,
    /// What starts the game's room, if it gets one.
    room: Vec<String>,
    /// The game's windows have closed since it was resumed, and it still ran then.
    has_closed: Arc<AtomicBool>,
    /// Whether there was a desktop session as it began, for all that systemd knew, and
    /// how to find out whether it is still there.
    had_session: bool,
    has_session: fn() -> bool,
}

/// Exit statuses that a program which crashed ends with, of which Linux keeps the last
/// byte. Only these are taken for a crash after a resume: many games end with others,
/// such as 1 and 255, when the player closes them.
pub const CRASHES: [u8; 23] = [
    // Windows' own: an access violation (0xC0000005), a failed check (0xC0000409), an
    // illegal instruction (0xC000001D), a division by zero (0xC0000094), a broken heap
    // (0xC0000374), a wrong argument (0xC0000417), no stack left (0xC00000FD), an
    // exception of C++ (0xE06D7363), and what abort() gives.
    0x05, 0x09, 0x1d, 0x94, 0x74, 0x17, 0xfd, 0x63, 0x03, //
    // SIGILL, SIGTRAP, SIGABRT, SIGBUS, SIGFPE, SIGKILL and SIGSEGV, as a shell says it.
    132, 133, 134, 135, 136, 137, 139, //
    // The same as Python does, which Proton is written in.
    252, 251, 250, 249, 248, 247, 245,
];

/// Looks for a while whether the windows of a game close that was just resumed.
struct Closes {
    is_over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Closes {
    /// `has_closed` is set if they do while the game still runs. One that crashes loses
    /// them only as it ends.
    fn follow(launch: &Launch, game: Process, pids: Vec<u32>) -> Closes {
        let (dir, unit) = (launch.games.scripts.clone(), launch.unit.clone());
        let has_closed = launch.has_closed.clone();
        has_closed.store(false, Ordering::SeqCst);
        let is_over = Arc::<AtomicBool>::default();
        let given_up = is_over.clone();
        let by = Instant::now() + Duration::from_secs(COPES_AFTER);
        let follow = move || {
            let over = || given_up.load(Ordering::SeqCst) || Instant::now() >= by;
            match kwin::wait_for_close(&dir, &unit, &pids, over) {
                Ok(true) if !game.is_ending() => has_closed.store(true, Ordering::SeqCst),
                Ok(_) => {}
                Err(error) => eprintln!("-- the game's windows are not followed: {error:#}"),
            }
        };
        let thread = std::thread::Builder::new().name("closes".into());
        Closes {
            is_over,
            thread: thread.spawn(follow).ok(),
        }
    }
}

impl Drop for Closes {
    /// What it has in KWin goes too, which it would not if our process ended first.
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::SeqCst);
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

impl Launch {
    /// Record a launch about to start. Where systemd does not start it in a
    /// scope it starts as always, and the record says why it cannot be
    /// suspended.
    pub fn begin(games: Games, details: Details) -> Result<Launch> {
        let mut record = Record {
            id: match details.room.as_ref().and_then(|it| it.back.as_ref()) {
                // Whatever it had before, it is the same game.
                Some(back) => back.id.clone(),
                None => new_id()?,
            },
            product_id: details.product_id,
            name: details.name,
            prefix: details.prefix,
            player: details.player,
            native: details.native,
            boot: boot_id().context("reading the boot ID")?,
            run: std::process::id(),
            run_started: bar::start_time(Path::new("/proc"), std::process::id())
                .context("reading /proc")?,
            refused: details.refused,
            cgroup: None,
            socket: None,
            game: None,
            desktop: None,
            parts: Vec::new(),
            start: Start::ours(),
            lost: None,
            suspended_at: None,
            left_for: None,
            away: details.room.as_ref().map_or(0, |room| room.away()),
            resumed_at: None,
            graphics: None,
            room: None,
            kept: None,
            memory: None,
            in_memory: None,
            picture: None,
            moving: false,
            saving: false,
            unchecked: false,
            closing: false,
            ended: false,
        };
        let unit = record.unit();
        if record.refused.is_none() && !cgroup::can_scope(&unit.replace("-game-", "-check-")) {
            record.refused = Some("systemd does not start games separately here.".into());
        }
        if record.refused.is_none() {
            if let Err(error) = ferestre_vram::stay_above() {
                eprintln!("-- the game's memory will not go to the disk: {error:#}");
            }
        }
        let _lock = games.lock()?;
        let wanted = details.room.filter(|_| record.refused.is_none());
        record.room = wanted.as_ref().map(|it| it.room(&games.dir, &record.id));
        let room = wanted.and_then(|it| it.words(&record)).unwrap_or_default();
        if room.is_empty() {
            record.room = None;
        }
        games.write(&record)?;
        Ok(Launch {
            id: record.id,
            unit,
            room,
            scoped: record.refused.is_none(),
            games: games.clone(),
            has_closed: Arc::default(),
            had_session: cgroup::has_session(),
            has_session: cgroup::has_session,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn games(&self) -> &Games {
        &self.games
    }

    pub fn record(&self) -> Option<Record> {
        self.games.read(&self.id)
    }

    /// The value of [`SCOPE_ENV`] for the game's command, if it gets a scope.
    pub fn scope(&self) -> Option<String> {
        let mut words = cgroup::scope_command(&self.unit);
        words.extend(self.room.iter().cloned());
        self.scoped.then(|| serde_json::to_string(&words).unwrap())
    }

    /// Whether it gets a room of its own.
    pub fn can_outlast_a_restart(&self) -> bool {
        !self.room.is_empty()
    }

    /// Why this game is lost at a restart, though the player wants games to be kept.
    pub fn is_not_kept(&self, why: String) {
        let Ok(_lock) = self.games.lock() else {
            return;
        };
        if let Some(mut record) = self.record() {
            record.kept = Some(restart::Kept::No { why });
            let _ = self.games.write(&record);
        }
    }

    /// The game was told of this folder of the bar's.
    pub fn has_bar(&self, folder: &Path) {
        let Ok(_lock) = self.games.lock() else {
            return;
        };
        if let Some(mut record) = self.record() {
            if let Some(room) = &mut record.room {
                room.bar = Some(folder.into());
                let _ = self.games.write(&record);
            }
        }
    }

    /// Find the scope once the game has started, then tell `changed` whenever
    /// the game is suspended or resumed, whoever does it, `begins` as soon as somebody
    /// is about to suspend it, and `full`, once, that
    /// memory runs out while it runs beside suspended ones. `frames` counts its
    /// pictures, if it can, and `close` asks it to close: one that was resumed and hangs
    /// is ended. Returns when the game has ended or the other end of `stop` is closed.
    pub fn follow(
        &self,
        stop: UnixStream,
        begins: impl Fn() + Send + 'static,
        full: impl Fn(&[Game]),
        frames: impl Fn() -> Option<u64>,
        close: impl Fn() -> Option<Asking>,
        mut changed: impl FnMut(bool),
    ) -> Result<()> {
        if !self.scoped {
            return Ok(());
        }
        stop.set_read_timeout(Some(Duration::from_millis(200)))?;
        let path = loop {
            if let Some(path) = cgroup::path_of(&self.unit) {
                break path;
            }
            // Zero bytes: the launch is over.
            if (&stop).read(&mut [0]).is_ok() {
                return Ok(());
            }
        };
        let group = Cgroup::open(Path::new(cgroup::ROOT), &path, &self.unit)
            .context("the game's scope has gone")?;
        // Before the record names the scope: from then on it can be suspended.
        let socket = self.games.socket(&self.id);
        let served = graphics::serve(&socket, group.clone(), begins);
        if let Err(error) = &served {
            eprintln!("-- the game's memory will not go to the disk: {error:#}");
        }
        {
            let _lock = self.games.lock()?;
            let mut record = self.record().context("the launch's record has gone")?;
            record.cgroup = Some(path);
            record.socket = served.ok().map(|()| socket.clone());
            self.games.write(&record)?;
        }
        let lost = || {
            let Some(record) = self.record().filter(Record::is_lost) else {
                return;
            };
            // Whoever resumes it now says why it does not go on.
            if self.games.is_coming_back(&self.id) {
                return;
            }
            if let Ok(_lock) = self.games.lock() {
                self.games.bury(&record);
            }
        };
        let is_told = Cell::new(false);
        let work = || Work::of(&group, frames());
        // How it was before, and what it does since it was resumed.
        let habit = Cell::new(Habit::default());
        let last = Cell::new(None::<(Instant, Work)>);
        let watch = RefCell::new(None::<Watch>);
        // Asked while it cannot go on.
        let mut later = None::<Question>;
        let mut closes = None::<Closes>;
        let is_in_front = || {
            let kwin = Kwin::connect(&self.games.scripts, &self.unit);
            let front = kwin.and_then(|mut kwin| kwin.are_in_front(&group.processes()));
            front.unwrap_or(false)
        };
        let answers = || pings::answer(&group.processes());
        let check = |frozen| {
            clear_orphans(&self.unit);
            if frozen {
                lost();
                return CHECK;
            }
            if let Some((now, watched)) = work().zip(watch.borrow_mut().as_mut()) {
                match watched.look(now, is_in_front, answers) {
                    Found::Nothing => return CHECK,
                    Found::GoesOn => {}
                    Found::Lost(why) => self.end_lost(&group, why, &close),
                }
            } else if let Some(now) = work() {
                if let Some((at, before)) = last.replace(Some((Instant::now(), now))) {
                    habit.set(Habit::between(before, now, at.elapsed()));
                }
            }
            watch.take();
            if !is_told.get() && self.games.is_nearly_full() {
                let held = self.games.suspended();
                if !held.is_empty() {
                    is_told.set(true);
                    full(&held);
                }
            }
            CHECK_RUNNING
        };
        // Out of sight for a moment, to be saved. If whoever does that dies, it runs.
        let is_put_aside = || {
            self.record().is_some_and(|record| record.saving)
                && is_locked(&self.games.dir.join("lock"))
        };
        group.follow(&stop, is_put_aside, check, |frozen| {
            if !frozen {
                let done = match self.record() {
                    Some(_) => self.games.woken(&self.id),
                    // It is not lost with its record: what it has on the disk is ours.
                    None => graphics::go_on(&socket),
                };
                match done {
                    Ok(()) => {
                        later = None;
                        // One that the desktop woke may be about to close.
                        let record = self.record().filter(Record::has_just_gone_on);
                        let game = record.as_ref().and_then(|record| record.game);
                        closes = game.map(|game| Closes::follow(self, game, group.processes()));
                        let since = record.zip(work());
                        watch.replace(
                            since.map(|(record, now)| Watch::new(&record.name, habit.get(), now)),
                        );
                    }
                    Err(error) => {
                        eprintln!("-- {error:#}");
                        let game = self.games.get(&self.id);
                        let game = game.filter(|game| game.state == State::Suspended);
                        // There is never more than one.
                        drop(later.take());
                        later = game.map(|game| Question::later(&self.games, game, &error));
                    }
                }
                last.set(None);
            } else {
                watch.take();
            }
            changed(frozen);
        })?;
        drop((later, closes));
        clear_orphans(&self.unit);
        Ok(())
    }

    /// End a game that was resumed and does not go on, for it to be started again. It is
    /// asked to close first, and has as long to save as when the player stops it.
    fn end_lost(&self, group: &Cgroup, why: Lost, close: impl Fn() -> Option<Asking>) {
        let is_wanted = || self.record().filter(|it| !it.closing && !it.ended);
        {
            let Ok(_lock) = self.games.lock() else {
                return;
            };
            let Some(mut record) = is_wanted() else {
                return;
            };
            eprintln!("-- {} does not go on: {why:?}", record.name);
            // Nobody suspends it from now on.
            record.lost = Some(why);
            if let Err(error) = self.games.write(&record) {
                return eprintln!("-- {error:#}");
            }
        }
        let by = Instant::now() + CLOSES_WITHIN;
        let (is_asked, _) = self.close_native();
        let mut asking = if is_asked { None } else { close() };
        while (is_asked || asking.is_some()) && group.is_populated() && Instant::now() < by {
            asking.as_mut().map(Asking::is_done);
            std::thread::sleep(Duration::from_millis(50));
        }
        // If the player stops it meanwhile, that sees to it.
        let _lock = self.games.lock();
        if group.is_populated() && is_wanted().is_some() {
            let _ = group.kill(ENDS_WITHIN);
        }
    }

    /// Whether what runs now is a game that is a Linux program. Wine has nothing to do with
    /// it then: neither can it ask it to close, nor end it.
    pub fn runs_native(&self) -> bool {
        let group = |record: &Record| record.cgroup().map(|group| group.processes());
        self.record().is_some_and(|record| {
            group(&record).is_some_and(|pids| !pids.is_empty() && record.is_native(&pids))
        })
    }

    /// Whether anything of the launch runs but the programs `beside` the game.
    pub fn is_there(&self, beside: &[u32]) -> bool {
        let group = self.record().and_then(|record| record.cgroup());
        group.is_some_and(|group| !rest_of(&group, beside).is_empty())
    }

    /// The Windows programs of the launch.
    fn windows_programs(&self) -> Vec<u32> {
        let group = self.record().and_then(|record| record.cgroup());
        let mut pids = group.map(|group| group.processes()).unwrap_or_default();
        pids.retain(|pid| bar::is_windows_program(Path::new("/proc"), *pid));
        pids
    }

    /// Have the windows of those programs close, where Wine cannot be asked for it: a wrapper
    /// can hide its server in a `/tmp` of its own. Whether there are any.
    pub fn close_windows_programs(&self) -> bool {
        let pids = self.windows_programs();
        let ask = || Kwin::connect(&self.games.scripts, &self.unit)?.close(&pids);
        !pids.is_empty()
            && ask().unwrap_or_else(|error| {
                eprintln!("-- the game was not asked to close: {error:#}");
                false
            })
    }

    /// Have the windows of such a game close. Whether there are any, and which programs
    /// have others: a browser that the game opened is not to end with it.
    pub fn close_native(&self) -> (bool, Vec<u32>) {
        let record = self.record();
        record.map_or_else(Default::default, |record| self.games.close_windows(&record))
    }

    /// The last step of a stop of such a game: end what is left of the launch, but for the
    /// programs beside the game that have windows now, and those that were `beside` it.
    pub fn end_native(&self, mut beside: Vec<u32>) {
        let Some((record, group)) = self.record().and_then(|it| it.cgroup().map(|g| (it, g)))
        else {
            return;
        };
        let pids = group.processes();
        if !pids.is_empty() && record.is_native(&pids) {
            let kwin = Kwin::connect(&self.games.scripts, &self.unit);
            let owners = kwin.and_then(|mut kwin| kwin.owners_if_any(&pids));
            let owners = owners.unwrap_or_default();
            beside.extend(native::beside(Path::new("/proc"), &pids, &owners));
        }
        beside.retain(|pid| pids.contains(pid));
        if beside.is_empty() {
            return self.end_rest(Duration::ZERO);
        }
        let by = Instant::now() + ENDS_WITHIN;
        loop {
            let rest = rest_of(&group, &beside);
            if rest.is_empty() || Instant::now() >= by {
                return;
            }
            for pid in rest {
                // Safety: a signal to a process that was just seen in the game's scope.
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// What served the launch has ended. Go on for as long as the game stands still
    /// and only this process can bring its memory back.
    pub fn stay_for_its_graphics(&self) {
        let is_needed = |record: Record| {
            record.is_held_by_its_launch() && record.cgroup().is_some_and(|it| it.is_populated())
        };
        while self.record().is_some_and(is_needed) {
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The launch was told to end, and with it the game: see
    /// [`Games::resume_to_close`]. One that is on the disk goes on another time: the
    /// player's own wish to close it has brought it back before.
    pub fn wake(&self) {
        if let Some(record) = self.record() {
            let done = if restart::is_kept(&record) {
                self.games.put_down(&self.id)
            } else {
                self.games.resume_to_close(&self.id)
            };
            if let Err(error) = done {
                eprintln!("-- {error:#}");
            }
        }
    }

    /// The last step of a stop: what of the game is still there after `limit`
    /// is ended.
    pub fn end_rest(&self, limit: Duration) {
        if let Some(group) = self.record().and_then(|record| record.cgroup()) {
            if !group.wait("populated", false, limit) {
                let _ = group.kill(ENDS_WITHIN);
            }
        }
    }

    /// The launch is over: clear the record away, and say how the game ended. It
    /// `has_crashed` if it ended with one of [`CRASHES`], and `is_stopped` if the player
    /// wanted it to end.
    pub fn finish(&self, has_crashed: bool, is_stopped: bool) -> Ended {
        // Whoever resumes or ends it writes the record too.
        let _lock = self.games.lock();
        let Some(record) = self.record() else {
            return Ended::ByItself;
        };
        // Whatever became of it in memory.
        let was_there = record.suspended_at.is_some() || !record.has_room();
        let is_kept = was_there && !record.ended && restart::is_kept(&record);
        if !is_stopped && !is_kept {
            if let Some(lost) = self.is_to_start_again(&record, has_crashed) {
                // Its server and helpers: the next one needs the prefix.
                if let Some(group) = record.cgroup() {
                    let _ = group.kill(ENDS_WITHIN);
                }
                if let Ok(mut kwin) = Kwin::connect(&self.games.scripts, &self.unit) {
                    kwin.forget();
                }
                self.games.remove(&self.id);
                return Ended::Lost(lost);
            }
        }
        if record.is_lost() {
            self.games.bury(&record);
        } else if record.cgroup().is_some_and(|group| group.is_frozen()) {
            return Ended::NotYet;
        }
        if is_kept {
            return Ended::Kept;
        }
        if record.lost.is_some() {
            // It waited for the next launch.
            Cover::leave();
        }
        if record.suspended_at.is_some() && !record.ended && !record.has_desktop() {
            // The record waits for the next Ferestre, but not what is of the game.
            let mut record = record;
            self.games.forget_picture(&mut record);
            let _ = self.games.write(&record);
            return Ended::WithTheDesktop;
        }
        self.games.remove(&self.id);
        if record.ended {
            Ended::ByThePlayer
        } else if record.suspended_at.is_some() {
            Ended::WhileSuspended
        } else if record.has_just_gone_on() {
            Ended::AfterResume
        } else {
            Ended::ByItself
        }
    }

    fn is_to_start_again(&self, record: &Record, has_crashed: bool) -> Option<Lost> {
        if record.closing || record.ended || !record.has_desktop() {
            return None;
        }
        let lost = self.why_ended(record, has_crashed)?;
        // A sign-out ends games too, before KWin.
        (!self.had_session || (self.has_session)()).then_some(lost)
    }

    fn why_ended(&self, record: &Record, has_crashed: bool) -> Option<Lost> {
        if record.lost.is_some() {
            return record.lost.clone();
        }
        if record.suspended_at.is_some() {
            // It ended while somebody resumed it.
            let lost = record.lost_by()?;
            return self.games.is_coming_back(&self.id).then_some(lost);
        }
        // What started it can have ended without it.
        let has_ended = record.game.is_none_or(|game| !game.is_there());
        let is_closed = self.has_closed.load(Ordering::SeqCst);
        (has_crashed && has_ended && !is_closed && record.has_just_gone_on())
            .then_some(Lost::Crashed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    ByItself,
    /// It could not go on, and is to be started again.
    Lost(Lost),
    /// Without letting it close, as the player asked.
    ByThePlayer,
    /// Something else ended it: the system out of memory, say.
    WhileSuspended,
    /// A moment after it was resumed: some games end themselves when they find
    /// that time has passed.
    AfterResume,
    /// So did a sign-out. Nobody can be told now: the record is kept for the
    /// next Ferestre to say it.
    WithTheDesktop,
    /// With the desktop too, but it is on the disk and goes on another time.
    Kept,
    /// It is still suspended: only what served the launch has ended. The record
    /// is kept, so that the game can be resumed or ended.
    NotYet,
}

/// Whether the login's systemd has a desktop session now.
pub fn has_desktop_session() -> bool {
    cgroup::has_session()
}

/// Whether the login or the computer is about to end. What only saves time later
/// is not to hold that up. `had_desktop` is what [`has_desktop_session`] said
/// earlier: some desktops never begin one there.
pub fn is_login_ending(had_desktop: bool) -> bool {
    had_desktop && !cgroup::has_session() || cgroup::is_stopping()
}

/// What to say when the suspended games `held` leave only `free` bytes for
/// `next`.
pub fn tight_text(held: &[Game], free: u64, next: &str) -> String {
    let is_chosen = |why: &str| why != place::SAVED;
    let hint = if held
        .iter()
        .any(|game| game.record.in_memory.as_deref().is_some_and(is_chosen))
    {
        " Suspended games stay in memory now. They leave more free if they go to a disk: choose \
         that in Settings, under Suspend games."
    } else {
        ""
    };
    format!(
        "{:.1} GB of memory is free for {next}, with {} suspended. That is too little for a big \
         game: it may stutter, and it or a suspended one may be ended and lose what is not saved.\
         {hint}",
        free as f64 / GIB as f64,
        names(held)
    )
}

/// What to say when memory runs out in a game, with `held` suspended.
pub fn full_text(held: &[Game]) -> String {
    format!(
        "Save your game now. If memory runs out, it may be ended, or {}, and lose what is not \
         saved.",
        names(held)
    )
}

fn names(games: &[Game]) -> String {
    let names: Vec<_> = games.iter().map(|game| game.record.name.as_str()).collect();
    names.join(" and ")
}

/// What to say about a game that ended while it was suspended.
pub fn lost_text(name: &str) -> String {
    format!("{name} was ended while suspended. Progress since its last save is lost.")
}

/// What to say about a game that ended just after it was resumed.
pub fn after_resume_text(name: &str) -> String {
    format!(
        "{name} ended just after it was resumed. If you did not close it, it does not cope with \
         being suspended, and what it had not saved is lost."
    )
}

/// What `ferestre run` said last of a game that ended while it was suspended or
/// just after, if that is among the lines of its output. For the window, which
/// would take the exit code for a crash.
pub fn ended_text(output: &[String]) -> Option<&str> {
    let ends = [lost_text(""), after_resume_text("")];
    let mut lines = output.iter().rev();
    let line = lines.find(|line| ends.iter().any(|end| line.ends_with(end)))?;
    Some(line.strip_prefix("-- ").unwrap_or(line))
}

/// The same where nobody saw it end: the player may have brought it back from
/// the taskbar, and closed it.
pub fn gone_text(name: &str) -> String {
    format!("{name} was suspended and has ended since. What it had not saved is lost.")
}

/// What to say when a game's launch has ended, but the game is suspended.
pub fn unattended_text(name: &str) -> String {
    format!(
        "{name} is still suspended, but what Ferestre ran beside it has ended. You can resume it \
         or end it. Xbox features may not work until you start it again."
    )
}

/// "20 min", for how long a game has been suspended.
pub fn time_text(seconds: u64) -> String {
    match seconds / 60 {
        0 => "less than a minute".into(),
        minutes @ 1..=59 => format!("{minutes} min"),
        minutes => match (minutes / 60, minutes % 60) {
            (hours, 0) => format!("{hours} h"),
            (hours, minutes) => format!("{hours} h {minutes} min"),
        },
    }
}

/// How long ago `since` was, in seconds.
pub fn seconds_since(since: u64) -> u64 {
    unix_seconds().saturating_sub(since)
}

fn is_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn new_id() -> Result<String> {
    let mut bytes = [0u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn boot_id() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().to_string())
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_secs())
}

#[cfg(test)]
mod tests;
