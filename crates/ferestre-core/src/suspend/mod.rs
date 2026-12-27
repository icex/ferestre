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

mod cgroup;
mod kwin;
mod room;

pub(crate) use cgroup::is_process_frozen;
pub use kwin::{ask_kwin, follow_focus, Focus};
pub use room::{swap, Swap, FREE_TO_PLAY, KEEP_FREE};

use crate::paths::Paths;
use crate::running::{self, own_uid};
use crate::settings;
use crate::{anticheat, bar};
use anyhow::{bail, ensure, Context, Result};
use cgroup::Cgroup;
use kwin::Kwin;
use room::Graphics;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;
/// What a launch puts in front of the game's command line, as a JSON list. Read
/// by `scripts/game-session.py`.
pub const SCOPE_ENV: &str = "FERESTRE_GAME_SCOPE";
/// For tests: what must stay free, in MiB, instead of [`KEEP_FREE`] and
/// [`FREE_TO_PLAY`].
const KEEP_FREE_ENV: &str = "FERESTRE_SUSPEND_KEEP_FREE_MB";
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
/// How long one suspend or resume may wait for another.
const LOCK_WAIT: Duration = Duration::from_secs(15);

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
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.pid)).unwrap_or_default();
        let state = stat
            .rsplit(") ")
            .next()
            .and_then(|rest| rest.chars().next());
        !matches!(state, None | Some('Z' | 'X')) && Process::of(self.pid) == Some(self)
    }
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
    /// Why this launch cannot be suspended. It has no scope then.
    #[serde(default)]
    pub refused: Option<String>,
    #[serde(default)]
    cgroup: Option<PathBuf>,
    /// The game's own process, and the desktop its windows are on, from when it
    /// was suspended. Without either it cannot go on.
    #[serde(default)]
    game: Option<Process>,
    #[serde(default)]
    desktop: Option<Process>,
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
    /// It stands still, but its memory is still being moved out, and it goes on
    /// if that does not leave enough free.
    #[serde(default)]
    moving: bool,
    /// It was asked to close, and is ended by force if it does not in time. It
    /// must not be suspended any more: it would be killed as it saves.
    #[serde(default)]
    closing: bool,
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
        self.is_this_boot()
            && bar::start_time(Path::new("/proc"), self.run) == Some(self.run_started)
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

    /// Whether the desktop it was suspended on is still there.
    fn has_desktop(&self) -> bool {
        self.is_this_boot() && self.desktop.is_none_or(Process::is_there)
    }

    /// Whether it is suspended but can never go on: its desktop has ended, or
    /// something killed the game and left the rest of its scope.
    fn is_lost(&self) -> bool {
        self.cgroup().is_some_and(|group| group.is_frozen())
            && !(self.has_desktop() && self.game.is_none_or(Process::is_there))
    }

    /// Whether it went on only a moment ago, and nobody asked it to close.
    fn has_just_gone_on(&self) -> bool {
        !self.closing
            && self
                .resumed_at
                .is_some_and(|at| seconds_since(at) < COPES_AFTER)
    }

    /// It runs again: add the time it stood still.
    fn settle(&mut self) {
        self.moving = false;
        if let Some(since) = self.suspended_at.take() {
            self.away += unix_seconds().saturating_sub(since);
        }
        self.left_for = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Its scope is not known yet.
    Starting,
    Running,
    Suspended,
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
        Game { record, state }
    }

    /// Whether it stands still, but is not put aside yet: it may go on.
    pub fn is_moving(&self) -> bool {
        self.state == State::Suspended && self.record.moving
    }

    /// Why it cannot be suspended now, as far as can be told without trying.
    pub fn refusal(&self) -> Option<&str> {
        match self.state {
            State::Running if self.record.closing => Some("The game is closing."),
            State::Running => self.record.refused.as_deref(),
            State::Starting => Some("The game is still starting."),
            State::Suspended => Some("The game is suspended already."),
            State::Gone => Some("The game has ended."),
        }
    }
}

/// The launches recorded in a state folder.
#[derive(Debug, Clone)]
pub struct Games {
    dir: PathBuf,
    /// Where KWin reads scripts from. Not on a disk that may be full.
    scripts: PathBuf,
    /// What must stay free with a game suspended.
    keep_free: u64,
    free_to_play: u64,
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
            keep_free: limit(KEEP_FREE_ENV, KEEP_FREE),
            free_to_play: limit(FREE_TO_PLAY_ENV, FREE_TO_PLAY),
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

    /// The launch of this product that is there now.
    pub fn find(&self, product_id: &str) -> Option<Game> {
        self.all().into_iter().find(|game| {
            game.state != State::Gone && game.record.product_id.eq_ignore_ascii_case(product_id)
        })
    }

    pub fn get(&self, id: &str) -> Option<Game> {
        self.read(id).map(Game::of)
    }

    /// Say no to a change of a suspended game's files.
    pub fn refuse_change(&self, product_id: &str) -> Result<()> {
        match self.find(product_id) {
            Some(game) if game.state == State::Suspended => {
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
    pub fn tend(&self) -> Vec<String> {
        let wants = |record: &Record| {
            record.is_lost()
                || !record.is_attended()
                    && match Game::of(record.clone()).state {
                        State::Gone => true,
                        // The desktop woke it.
                        State::Running => record.suspended_at.is_some(),
                        State::Starting | State::Suspended => false,
                    }
        };
        if !self.all().iter().any(|game| wants(&game.record)) {
            return Vec::new();
        }
        let Ok(Some(_lock)) = running::try_lock(&self.dir.join("lock")) else {
            return Vec::new();
        };
        let mut lost = Vec::new();
        for Game { record, .. } in self.all() {
            if !wants(&record) {
                continue;
            }
            self.bury(&record);
            // Its launch says it, and clears up, itself.
            if record.is_attended() {
                continue;
            }
            if Game::of(record.clone()).state != State::Gone {
                self.settle(record);
            } else if self.remove(&record.id) && record.suspended_at.is_some() && !record.ended {
                lost.push(record.name);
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
    /// still; its memory is moved out after that. If that does not leave enough
    /// room the game is resumed, and the error says so. For `leaving` see
    /// [`Games::are_full`].
    pub fn suspend(
        &self,
        id: &str,
        leaving: Option<&str>,
        frozen: impl FnOnce(),
    ) -> Result<Suspended> {
        let cgroup = self.freeze(id, leaving)?;
        frozen();
        let available = || room::available(Path::new("/proc")).unwrap_or(0);
        let before = available();
        let moved = cgroup.reclaim();
        let freed = available().saturating_sub(before);
        if !cgroup.is_frozen() {
            return Ok(Suspended::GoesOn);
        }
        if let Some(problem) = self.lack_of_room() {
            let resumed = self.go_on_behind(id);
            bail!(
                "{problem}. {}",
                match resumed {
                    Ok(()) => "The game goes on".to_string(),
                    Err(error) => format!("The game could not be resumed: {error:#}"),
                }
            );
        }
        match self.has_moved(id) {
            Ok(true) => {}
            Ok(false) => return Ok(Suspended::GoesOn),
            Err(error) => eprintln!("-- {error:#}"),
        }
        Ok(Suspended::Yes { moved, freed })
    }

    /// Record that a suspend is finished. False if the game goes on by now.
    fn has_moved(&self, id: &str) -> Result<bool> {
        let _lock = self.lock()?;
        let mut record = self.read(id).context("There is no such game")?;
        if !record.cgroup().is_some_and(|group| group.is_frozen()) {
            return Ok(false);
        }
        record.moving = false;
        self.write(&record)?;
        Ok(true)
    }

    /// Wait until a suspend that somebody has begun is over. The game goes on if
    /// that takes too long. Returns whether it is suspended for good.
    pub fn finish_suspend(&self, id: &str) -> Result<bool> {
        // A freeze that has begun is over then.
        drop(self.lock()?);
        let by = Instant::now() + MOVES_WITHIN;
        loop {
            match self.get(id) {
                Some(game) if game.is_moving() && Instant::now() < by => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Some(game) if game.is_moving() => {
                    return self.go_on_behind(id).map(|()| false);
                }
                game => return Ok(game.is_some_and(|game| game.state == State::Suspended)),
            }
        }
    }

    fn freeze(&self, id: &str, leaving: Option<&str>) -> Result<Cgroup> {
        let _lock = self.lock()?;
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
        let game = whole(&pids, &record.prefix)?;
        let unit = record.unit();
        let mut kwin = Kwin::connect(&self.scripts, &unit)?;
        kwin.owners(&pids)
            .and_then(|owners| own_windows(&owners, &record.prefix))
            .with_context(|| format!("{} was not suspended", record.name))?;
        let mut suspend = || -> Result<()> {
            let front = kwin.leave(&pids)?;
            let was_in_front =
                front.is_none_or(|pid| pids.contains(&pid) || bar::is_bar(Path::new("/proc"), pid));
            std::thread::sleep(SETTLES);
            record.game = Process::of(game);
            record.desktop = kwin.pid().and_then(Process::of);
            record.suspended_at = Some(unix_seconds());
            record.moving = true;
            self.write(&record)?;
            // First, so that a frozen game never stands there with nothing to
            // wake it, whatever becomes of us.
            kwin.watch(&cgroup.processes())?;
            cgroup
                .freeze(FREEZES_WITHIN)
                .context("a part of it did not stop in time")?;
            let pids = cgroup.processes();
            let next = kwin.hide(&pids)?;
            // The player may have brought a window back just now, or one the
            // game had asked for has come up.
            ensure!(
                kwin.are_hidden(&pids)? && cgroup.is_frozen(),
                "its window came back"
            );
            if was_in_front {
                record.left_for = Some(next);
                // Without it, only Ferestre's window does not come back.
                let _ = self.write(&record);
            }
            Ok(())
        };
        if let Err(error) = suspend() {
            kwin.forget();
            let _ = kwin.show(&pids, &self.beside(id));
            let _ = cgroup.thaw(FREEZES_WITHIN);
            let error = error.context(format!("{} was not suspended", record.name));
            self.settle(record);
            return Err(error);
        }
        Ok(cgroup)
    }

    /// Let the game of launch `id` go on, and bring its window to the front.
    pub fn resume(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        self.go_on(self.read(id).context("There is no such game")?, &[])
    }

    /// The same for one that could not stay suspended: the player may be in
    /// another game by now, which stays in front.
    fn go_on_behind(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let record = self.read(id).context("There is no such game")?;
        self.go_on(record, &self.beside(id))
    }

    /// The processes of the other games that run.
    fn beside(&self, id: &str) -> Vec<u32> {
        let mut others = self.all();
        others.retain(|game| game.record.id != id && game.state == State::Running);
        let groups = others.iter().filter_map(|game| game.record.cgroup());
        groups.flat_map(|group| group.processes()).collect()
    }

    /// A game is about to be asked to close, and ended if it does not: let it
    /// go on if it is suspended, and have nobody suspend it after that.
    pub fn resume_to_close(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self.read(id).context("There is no such game")?;
        record.closing = true;
        if record.cgroup().is_some_and(|group| group.is_frozen()) {
            self.go_on(record, &[])
        } else {
            self.write(&record)
        }
    }

    /// With the lock held. Its window comes to the front, unless one of the
    /// processes in `beside` has the focus.
    fn go_on(&self, mut record: Record, beside: &[u32]) -> Result<()> {
        let cgroup = record.cgroup().context("The game has ended")?;
        if record.is_lost() {
            self.bury(&record);
            bail!(
                "{} cannot go on. What it had not saved is lost",
                record.name
            );
        }
        // Its windows first: see `kwin`. A desktop that does not answer leaves
        // them minimised.
        let unit = record.unit();
        if let Ok(mut kwin) = Kwin::connect(&self.scripts, &unit) {
            kwin.forget();
            let _ = kwin.show(&cgroup.processes(), beside);
        }
        cgroup
            .thaw(FREEZES_WITHIN)
            .with_context(|| format!("{} did not go on", record.name))?;
        record.resumed_at = Some(unix_seconds());
        self.settle(record);
        Ok(())
    }

    /// Record that the game runs. It does, whether that can be written or not.
    fn settle(&self, mut record: Record) {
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
        let record = self.read(id).context("There is no such game")?;
        if record.suspended_at.is_none() || record.cgroup().is_some_and(|group| group.is_frozen()) {
            return Ok(());
        }
        if let Ok(mut kwin) = Kwin::connect(&self.scripts, &record.unit()) {
            kwin.forget();
        }
        self.settle(record);
        Ok(())
    }

    /// End the game of launch `id` at once. What it has not saved is lost.
    pub fn end(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self.read(id).context("There is no such game")?;
        let Some(cgroup) = record.cgroup() else {
            ensure!(
                !record.is_attended(),
                "This game can only be asked to close"
            );
            bail!("The game has ended");
        };
        // First, or its launch reports a crash. A full disk does not keep the
        // player from getting the memory back.
        record.ended = true;
        if let Err(error) = self.write(&record) {
            eprintln!("-- {error:#}");
        }
        let killed = cgroup.kill(ENDS_WITHIN);
        if let Ok(mut kwin) = Kwin::connect(&self.scripts, &record.unit()) {
            kwin.forget();
        }
        killed.with_context(|| format!("{} did not end", record.name))?;
        if !record.is_attended() {
            self.remove(id);
        }
        Ok(())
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

    /// What is free for another game with these suspended, in bytes.
    fn free(&self) -> Option<u64> {
        let available = room::available(Path::new("/proc"))?;
        Some(room::left(available, self.graphics()))
    }

    /// The suspended games, and what they leave free, if that is little for
    /// another game.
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

    fn lack_of_room(&self) -> Option<String> {
        let available = room::available(Path::new("/proc"))?;
        let held = self.graphics();
        if room::enough(available, held, room::shared_limit(), self.keep_free) {
            return None;
        }
        let gb = |bytes: u64| format!("{:.1} GB", bytes as f64 / GIB as f64);
        Some(format!(
            "There is not enough memory to keep it suspended: {} would be free with {} of \
             video memory to put aside",
            gb(room::left(available, held)),
            gb(held.video),
        ))
    }

    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn read(&self, id: &str) -> Option<Record> {
        if !is_id(id) {
            return None;
        }
        let record: Record = serde_json::from_slice(&std::fs::read(self.file(id)).ok()?).ok()?;
        (record.id == id).then_some(record)
    }

    fn write(&self, record: &Record) -> Result<()> {
        let file = self.file(&record.id);
        let new = file.with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(record)?)
            .and_then(|()| std::fs::rename(&new, &file))
            .with_context(|| format!("writing {}", file.display()))
    }

    fn remove(&self, id: &str) -> bool {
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

/// [`Games::wake_prefix`] for the games of this user's state folder.
pub fn wake(prefix: &Path) {
    if let Ok(paths) = Paths::from_env() {
        Games::of(&paths).wake_prefix(prefix);
    }
}

/// Whether everything that runs in `prefix` is among `pids`, the game itself
/// included, and we are not. Freezing less would leave half a game running, or
/// another program without its Wine server. Returns the game's own process.
fn whole(pids: &[u32], prefix: &Path) -> Result<u32> {
    let proc_root = Path::new("/proc");
    ensure!(
        !pids.is_empty() && !pids.contains(&std::process::id()),
        "The game's processes cannot be told apart from Ferestre's"
    );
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
    /// See [`refusal`].
    pub refused: Option<String>,
}

/// Why no game can be suspended in this session, in words for the player.
pub fn desktop_problem(paths: &Paths) -> Option<&'static str> {
    let kde = paths.var("XDG_CURRENT_DESKTOP").is_some_and(|names| {
        names
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
    });
    if paths.var("GAMESCOPE_WAYLAND_DISPLAY").is_some() {
        Some("Games cannot be suspended in a Gamescope session yet.")
    } else if !kde || paths.var("WAYLAND_DISPLAY").is_none() {
        Some("For now games can be suspended only on KDE Plasma with Wayland.")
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
}

impl Launch {
    /// Record a launch about to start. Where systemd does not start it in a
    /// scope it starts as always, and the record says why it cannot be
    /// suspended.
    pub fn begin(games: Games, details: Details) -> Result<Launch> {
        let mut record = Record {
            id: new_id()?,
            product_id: details.product_id,
            name: details.name,
            prefix: details.prefix,
            player: details.player,
            boot: boot_id().context("reading the boot ID")?,
            run: std::process::id(),
            run_started: bar::start_time(Path::new("/proc"), std::process::id())
                .context("reading /proc")?,
            refused: details.refused,
            cgroup: None,
            game: None,
            desktop: None,
            suspended_at: None,
            left_for: None,
            away: 0,
            resumed_at: None,
            moving: false,
            closing: false,
            ended: false,
        };
        let unit = record.unit();
        if record.refused.is_none() && !cgroup::can_scope(&unit.replace("-game-", "-check-")) {
            record.refused = Some("systemd does not start games separately here.".into());
        }
        let _lock = games.lock()?;
        games.write(&record)?;
        Ok(Launch {
            id: record.id,
            unit,
            scoped: record.refused.is_none(),
            games: games.clone(),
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
        self.scoped
            .then(|| serde_json::to_string(&cgroup::scope_command(&self.unit)).unwrap())
    }

    /// Find the scope once the game has started, then tell `changed` whenever
    /// the game is suspended or resumed, whoever does it. Returns when the game
    /// has ended or the other end of `stop` is closed.
    pub fn follow(&self, stop: UnixStream, mut changed: impl FnMut(bool)) -> Result<()> {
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
        {
            let _lock = self.games.lock()?;
            let mut record = self.record().context("the launch's record has gone")?;
            record.cgroup = Some(path);
            self.games.write(&record)?;
        }
        let lost = || {
            let Some(record) = self.record().filter(Record::is_lost) else {
                return;
            };
            if let Ok(_lock) = self.games.lock() {
                self.games.bury(&record);
            }
        };
        group.follow(&stop, lost, |frozen| {
            if !frozen {
                if let Err(error) = self.games.woken(&self.id) {
                    eprintln!("-- {error:#}");
                }
            }
            changed(frozen);
        })?;
        Ok(())
    }

    /// The game is about to be asked to close: see [`Games::resume_to_close`].
    pub fn wake(&self) {
        if self.record().is_some() {
            if let Err(error) = self.games.resume_to_close(&self.id) {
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

    /// The launch is over: clear the record away, and say how the game ended.
    pub fn finish(&self) -> Ended {
        let Some(record) = self.record() else {
            return Ended::ByItself;
        };
        if record.is_lost() {
            self.games.bury(&record);
        } else if record.cgroup().is_some_and(|group| group.is_frozen()) {
            return Ended::NotYet;
        }
        if record.suspended_at.is_some() && !record.ended && !record.has_desktop() {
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    ByItself,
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
    /// It is still suspended: only what served the launch has ended. The record
    /// is kept, so that the game can be resumed or ended.
    NotYet,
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
