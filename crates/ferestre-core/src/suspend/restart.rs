//! Suspended games that are still there after a restart of the computer.
//!
//! With `[suspend-games] over-restart = true` a game is started in a room of its
//! own, and each time it is suspended it is also written to the disk, as it stands
//! there. While the computer runs, it goes on from memory and that copy is deleted.
//! After a restart it is [`State::Kept`](super::State): the next `ferestre run`
//! starts it as always, but for the last step, which is the copy instead of the
//! game. If anything speaks against the copy, it is deleted, and the game is started
//! again like any that cannot be resumed: see [`again`](super::again).
//!
//! Such a game gets Wine's own Wayland windows, which it can let go of and make again. No
//! desktop has to put them away, so it can be suspended on others than KDE Plasma too.
//!
//! The work is `ferestre-room`'s, a program and a library of its own.

use super::{Lost, Process, Record};
use crate::paths::Paths;
use crate::runtime::InstalledRuntime;
use crate::{deadline, human_bytes, rooms, settings};
use anyhow::{bail, ensure, Context, Result};
use ferestre_room::card::{self, Amd, Card};
use ferestre_room::place::{self, Save};
use ferestre_room::record::{About, Computer, Why};
use ferestre_room::save::Stopped;
use ferestre_room::{controllers, record, save, window, Tools};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Its licence and where it comes from are beside it: see `packaging/criu`.
const CRIU: &str = "../lib/ferestre/criu/criu";
/// For development and tests: where that program is.
const CRIU_ENV: &str = "FERESTRE_CRIU_BIN";
/// In the folder of the player's choice, or of Ferestre's.
const PLACE: &str = "suspended-over-restart";
/// How long it may take to try whether the system can do it: a moment, but over six seconds
/// have been seen on a very busy computer.
const TRIES_WITHIN: Duration = Duration::from_secs(30);

/// A launch in a room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Room {
    /// Where `ferestre-room` says where the room is.
    state: PathBuf,
    /// Where the game is kept.
    place: PathBuf,
    game: PathBuf,
    runtime: PathBuf,
    /// The bar's folder, which the game was told: see [`Back::bar`].
    #[serde(default)]
    pub bar: Option<PathBuf>,
}

/// Whether a suspended game is there after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kept {
    /// It takes so much on the disk.
    Yes {
        bytes: u64,
    },
    No {
        why: String,
    },
}

/// What a launch says of itself, to be kept.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub place: PathBuf,
    pub game: PathBuf,
    pub runtime: PathBuf,
    pub back: Option<Back>,
}

/// A kept game that a launch brings back.
#[derive(Debug, Clone)]
pub struct Back {
    pub id: String,
    /// It has this folder open, so the launch gives it the same again.
    pub bar: Option<PathBuf>,
    /// What there was of it, which stays if it cannot come back yet.
    pub was: Box<Record>,
    save: PathBuf,
    /// Seconds that it stood still, to now.
    away: u64,
}

/// Where kept games are, whether that is switched on or not.
pub(super) fn place(paths: &Paths) -> PathBuf {
    let chosen = settings::suspend_folder(paths.config_dir()).ok().flatten();
    chosen
        .unwrap_or_else(|| paths.state_dir().to_path_buf())
        .join(PLACE)
}

fn tools() -> Option<Tools> {
    Some(Tools {
        room: rooms::program()?,
        criu: rooms::beside_us(CRIU, CRIU_ENV)?.canonicalize().ok()?,
    })
}

/// Why games cannot be kept over a restart here, for the player. Tries it.
pub fn problem() -> Option<String> {
    let Some(tools) = tools() else {
        return Some("This build of Ferestre comes without the programs for it.".into());
    };
    let mut check = Command::new(tools.room);
    let check = deadline::output(check.arg("check"), TRIES_WITHIN);
    match check {
        Ok(done) if done.status.success() => None,
        Ok(done) => {
            let said = String::from_utf8_lossy(&done.stderr);
            Some(format!(
                "This system cannot do it: {}.",
                said.trim().trim_start_matches("-- ")
            ))
        }
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => Some(
            "The computer was too busy to find out whether it can do it. Try again later.".into(),
        ),
        Err(error) => Some(format!(
            "Could not find out whether this system can do it: {error}."
        )),
    }
}

/// Have the game make its windows on the desktop's Wayland itself: with X11 it could not let
/// go of them. Read by `scripts/game-session.py`. Not the player's own choice, which also
/// turns HDR on.
pub const WINDOWS_ENV: &str = "FERESTRE_KEPT_WINDOW";
const NATIVE_ENV: &str = "FERESTRE_NATIVE_WAYLAND";
const GAMESCOPE_ENV: &str = "FERESTRE_GAMESCOPE";
/// For a game that comes back and has its windows already, whatever its settings say by now.
pub const AS_IT_WAS: [(&str, &str); 2] = [(NATIVE_ENV, "1"), (GAMESCOPE_ENV, "0")];

/// Have Mesa not tell the desktop when to show a picture. The game's clock is ahead of the
/// computer's after a restart, so the desktop would wait for minutes or days with it.
pub const TIMES_ENV: (&str, &str) = ("MESA_VK_WSI_DEBUG", "nowlts");

/// Why a game gets another window than one that it can let go of, by its settings, which come
/// first. `get` gives a variable as the game will have it.
fn has_other_window<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Option<&'static str> {
    let is = |name: &str, value: &str| get(name) == Some(value);
    let is_off = |name: &str| get(name).is_some_and(|it| matches!(it, "" | "0"));
    let is_wayland = is(NATIVE_ENV, "1");
    if get(NATIVE_ENV).is_some() && !is_wayland
        || ["PROTON_ENABLE_WAYLAND", "PROTON_USE_WAYLAND"]
            .iter()
            .any(|it| is_off(it))
        || get("WINE_GRAPHICS_DRIVER").is_some_and(|it| it != "wayland")
    {
        return Some("Its launch settings turn native Wayland off, which that needs.");
    }
    // As `scripts/game-session.py` chooses.
    let has_size = get("FERESTRE_GAMESCOPE_RESOLUTION").is_some_and(|it| !it.is_empty());
    let is_asked = is(GAMESCOPE_ENV, "1");
    let is_nested = match is_wayland {
        true => is_asked && has_size,
        false => is_asked || has_size && !is(GAMESCOPE_ENV, "0"),
    };
    is_nested.then_some("Its launch settings show it through Gamescope, which cannot be kept.")
}

/// Whether games of the runtime there can let go of their windows: see `ferestre_room::window`.
/// Without that a private room would be of no use.
fn lets_go(runtime: &Path) -> bool {
    let word = b"FERESTRE_AWAY_DIR";
    ["lib", "lib64"].iter().any(|lib| {
        let driver = format!("files/{lib}/wine/x86_64-unix/winewayland.so");
        std::fs::read(runtime.join(driver))
            .is_ok_and(|it| it.windows(word.len()).any(|part| part == word))
    })
}

/// Why games of the runtime that is used without another choice are not kept, for Settings.
pub fn runtime_problem(paths: &Paths) -> Option<String> {
    let runtime = InstalledRuntime::discover(paths).ok()?;
    let name = runtime.version.as_deref().unwrap_or("in use now");
    let why = format!(
        "The runtime {name} cannot do it yet, so its games are lost at a restart as always."
    );
    (!lets_go(&runtime.path)).then_some(why)
}

/// Why no kept game can go on where this launch was started, and where it can.
pub fn not_here(paths: &Paths, by_steam: bool) -> Option<&'static str> {
    if by_steam {
        Some("It cannot come back with Steam's overlay. Choose Resume in Ferestre's window.")
    } else if paths.var("GAMESCOPE_WAYLAND_DISPLAY").is_some() {
        Some("It cannot come back in a Gamescope session. Resume it on a desktop with Wayland.")
    } else if paths.var("WAYLAND_DISPLAY").is_none() {
        Some("It needs a desktop with Wayland. Resume it there, in Ferestre's window.")
    } else {
        None
    }
}

impl Wanted {
    /// For a launch, if it is switched on and can be done. For one that brings a game back
    /// nothing is tried first: that itself says what is wrong, and the game stays kept.
    pub fn of<'a>(
        paths: &Paths,
        game: &Path,
        runtime: &Path,
        back: Option<Back>,
        get: impl Fn(&str) -> Option<&'a str>,
    ) -> Result<Option<Wanted>> {
        if back.is_none() {
            if !settings::suspend_over_restart(paths.config_dir())? {
                return Ok(None);
            }
            if let Some(why) = has_other_window(get) {
                bail!("{why}");
            }
            ensure!(lets_go(runtime), "Its runtime cannot do that yet.");
            if let Some(why) = problem() {
                bail!("{why}");
            }
        }
        Ok(Some(Wanted {
            place: place(paths),
            game: game.canonicalize()?,
            runtime: runtime.canonicalize()?,
            back,
        }))
    }

    /// The room for the launch that `dir` has a record of.
    pub(super) fn room(&self, dir: &Path, id: &str) -> Room {
        Room {
            state: dir.join(format!("{id}.room")),
            place: self.place.clone(),
            game: self.game.clone(),
            runtime: self.runtime.clone(),
            bar: None,
        }
    }

    pub(super) fn away(&self) -> u64 {
        self.back.as_ref().map_or(0, |back| back.away)
    }

    /// What is put in front of the game's command, in its scope.
    pub(super) fn words(&self, record: &Record) -> Option<Vec<String>> {
        let room = record.room.as_ref()?;
        let tools = tools()?;
        let text = |path: &Path| path.to_str().map(str::to_string);
        let mut words = vec![text(&tools.room)?];
        match &self.back {
            None => words.extend(["start".into(), text(&room.state)?]),
            Some(back) => {
                let about = room.state.with_extension("about");
                let content = serde_json::to_vec(&about_of(record, room)).ok()?;
                std::fs::write(&about, content).ok()?;
                words.extend(["resume".into(), text(&room.state)?]);
                words.extend([text(&back.save)?, text(&tools.criu)?, text(&about)?]);
            }
        }
        words.push("--".into());
        Some(words)
    }
}

fn about_of(record: &Record, room: &Room) -> About {
    About {
        id: record.id.clone(),
        product_id: record.product_id.clone(),
        name: record.name.clone(),
        player: record.player.clone(),
        prefix: record.prefix.parent().unwrap_or(&record.prefix).into(),
        game: room.game.clone(),
        runtime: room.runtime.clone(),
        suspended_at: record.suspended_at.unwrap_or(0),
    }
}

impl Room {
    fn first(&self) -> Option<i32> {
        i32::try_from(self.process()?.pid).ok()
    }

    /// The room's first process, as `ferestre-room` has written it down.
    pub(super) fn process(&self) -> Option<Process> {
        let said = std::fs::read_to_string(&self.state).ok()?;
        let mut numbers = said.split_whitespace();
        Some(Process {
            pid: numbers.next()?.parse().ok()?,
            started: numbers.next()?.parse().ok()?,
        })
    }

    pub(super) fn is_there(&self) -> bool {
        self.first().is_some()
    }

    pub(super) fn files(&self) -> [PathBuf; 2] {
        [self.state.clone(), self.state.with_extension("about")]
    }

    /// Where the copy of this launch is, if there is one.
    fn copy(&self, id: &str) -> Option<PathBuf> {
        Some(self.place.join(id)).filter(|dir| dir.is_dir())
    }

    /// The folder for saves is made with the first one and stays. Where it was may be there
    /// without it: a drive that is not mounted often leaves an empty folder.
    fn has_drive(&self) -> bool {
        self.place.is_dir()
    }
}

/// Whether a launch has a copy, be it a damaged one, or one on a drive that is not there.
pub(super) fn is_kept(record: &Record) -> bool {
    let was_kept = matches!(record.kept, Some(Kept::Yes { .. }));
    let is_there = |room: &Room| room.copy(&record.id).is_some();
    let kept = |room: &Room| is_there(room) || was_kept && !room.has_drive();
    record.room.as_ref().is_some_and(kept)
}

/// What to say of a game that was started without a private room, if the launch gave no
/// other reason.
pub const NO_ROOM: &str = "It was started while keeping games over a restart was off.";

pub const NOT_LINUX: &str = "Linux games cannot be kept over a restart yet.";

/// The folder that a suspended game which is not on the disk could still be written to, or why
/// that is no use. It has to run for a moment again.
pub(super) fn can_be_written(record: &Record) -> std::result::Result<PathBuf, String> {
    let why = match &record.kept {
        Some(Kept::No { why }) => Some(why.clone()),
        _ => None,
    };
    // Whatever it was started with: a wrapper may start another program than its recipe says.
    let pids = record.cgroup().map(|group| group.processes());
    if pids.is_some_and(|pids| record.is_native(&pids)) {
        return Err(why.unwrap_or_else(|| NOT_LINUX.into()));
    }
    let Some(room) = &record.room else {
        return Err(why.unwrap_or_else(|| NO_ROOM.into()));
    };
    if let Some(why) = why.filter(|why| save::is_lasting(why)) {
        return Err(why);
    }
    if !record.has_all() || !room.is_there() || tools().is_none() {
        return Err("What Ferestre ran beside it has ended.".into());
    }
    match room.place.parent() {
        Some(chosen) if chosen.is_dir() => Ok(room.place.clone()),
        _ => Err(NO_DRIVE.into()),
    }
}

/// How many more bytes a save may have in `place`, which is made with the first one.
pub(super) fn room_in(place: &Path) -> u64 {
    let folder = place.ancestors().find(|it| it.is_dir());
    let free = folder.and_then(|it| place::free(it).ok()).unwrap_or(0);
    free.saturating_sub(save::KEEP_FREE)
}

/// About how much the files of the runtime and the system take there, which are kept once for
/// all games: what is still to come. Not more than it is, or a game would be given up that
/// could be saved. If it is not enough, the save says so.
pub(super) fn files_to_come(place: &Path) -> u64 {
    const FILES: u64 = 1_400_000_000;
    let there = std::fs::read_dir(place.join("kept")).into_iter().flatten();
    let sizes = there
        .flatten()
        .filter_map(|it| Some(it.metadata().ok()?.len()));
    FILES.saturating_sub(sizes.sum())
}

/// How much of a game that is just being kept is on the disk.
pub(super) fn written(record: &Record) -> u64 {
    let room = record.room.as_ref();
    room.map_or(0, |room| place::written(&room.place, &record.id))
}

/// Which copy of the launch it is: another one if the game went on and was suspended again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Copy(u64, u64);

impl Copy {
    pub(super) fn of(record: &Record) -> Option<Copy> {
        use std::os::unix::fs::MetadataExt;
        let dir = record.room.as_ref()?.copy(&record.id)?;
        let it = dir.metadata().ok()?;
        Some(Copy(it.dev(), it.ino()))
    }
}

/// Read what was kept of the game, all of it: whether it could come back from there. `read` is
/// told how many bytes are. It ends early if the copy goes, as when the game is resumed.
pub(super) fn verify(record: &Record, read: impl Fn(u64) + Sync) -> Result<()> {
    let room = record.room.as_ref().context("it has no private room")?;
    let copy = Copy::of(record);
    let dir = room.copy(&record.id).context("it is not on the disk")?;
    Save::open(&dir)?.verify(|bytes| {
        read(bytes);
        Copy::of(record) == copy
    })
}

/// Delete a copy that is of no use, while the game is still in memory.
pub(super) fn drop_bad(record: &Record) {
    if let Some(room) = &record.room {
        delete(room, &record.id);
    }
}

/// Whoever held the game's processes for that has died, and they still stand.
pub(super) fn let_run(record: &Record) {
    let first = record.room.as_ref().and_then(Room::first);
    if let Some((first, tools)) = first.zip(tools()) {
        let _ = save::go_on(first, &tools);
    }
}

/// Write the game to the disk. `stands` is called as soon as it stands still,
/// which it does for as long as the second of what this returns is there. Nothing
/// that goes wrong here keeps the game from being suspended as always.
pub(super) fn keep(record: &Record, stands: impl FnOnce()) -> Option<(Kept, Option<Stopped>)> {
    // It would be the same again, and takes its time.
    if let Some(kept) = record.kept.clone().filter(|_| record.is_never_kept()) {
        return Some((kept, None));
    }
    let room = record.room.as_ref()?;
    let done = || -> Result<Stopped> {
        let first = room
            .first()
            .context("The game's private room is not there.")?;
        let tools = tools().context("The programs for it are not there.")?;
        if let Some(chosen) = room.place.parent() {
            anyhow::ensure!(chosen.is_dir(), NO_DRIVE);
        }
        let about = about_of(record, room);
        save::save(first, &tools, &room.place, about, &Amd, stands)
    };
    Some(match done() {
        Ok(stopped) => {
            let bytes = stopped.bytes;
            (Kept::Yes { bytes }, Some(stopped))
        }
        Err(error) => {
            eprintln!("-- {} is not kept over a restart: {error:#}", record.name);
            // What CRIU says is for the log.
            let cause = error.root_cause().to_string();
            let why = match cause.starts_with("CRIU") {
                true => error.to_string(),
                false => cause,
            };
            (Kept::No { why }, None)
        }
    })
}

impl Record {
    /// Whether what [`Record::kept`] says is the same each time that it is suspended.
    pub(super) fn is_never_kept(&self) -> bool {
        let is_final = |kept: &Kept| self.room.is_none() || kept.is_final();
        self.kept.as_ref().is_some_and(is_final)
    }

    /// Have it say what is there: the copy may be gone, as the game was about to go on.
    pub(super) fn look_for_its_copy(&mut self) {
        if matches!(self.kept, Some(Kept::Yes { .. })) && !is_kept(self) {
            let why = "What was on the disk was deleted as it was to go on.".into();
            self.kept = Some(Kept::No { why });
        }
    }
}

/// The game goes on from memory, so its copy is of the past.
pub(super) fn drop_copy(record: &Record) {
    drop_copy_with(record, window::take_again);
}

fn drop_copy_with(record: &Record, take_again: impl FnOnce(i32)) {
    let Some(room) = &record.room else {
        return;
    };
    delete(room, &record.id);
    // Its launcher may have died while the game was frozen. Check the
    // identity of the room itself before asking it to return the windows.
    if let Some(first) = room
        .process()
        .filter(|it| record.is_this_boot() && it.is_there())
    {
        take_again(first.pid as i32);
    }
}

fn delete(room: &Room, id: &str) {
    let Some(dir) = room.copy(id) else { return };
    let done = match Save::open(&dir) {
        Ok(save) => save.delete(),
        Err(_) => std::fs::remove_dir_all(&dir).map_err(Into::into),
    };
    if let Err(error) = done {
        // It has lost its key by then.
        eprintln!("-- {error:#}");
    }
}

/// The game is over: delete its copy, and the files that only this one needed.
pub(super) fn forget(record: &Record) {
    if let Some(room) = &record.room {
        delete(room, &record.id);
        place::clean(&room.place);
    }
}

const NO_DRIVE: &str = "The folder for suspended games is not there. Is its drive connected?";
pub const NO_PREFIX: &str =
    "Its Windows folders (the Wine prefix) are not there. Is their drive connected?";

const COMMAND: &str = ": ferestre end --without-saving ";

/// What a launch says of a kept game that cannot go on just then.
pub fn not_yet_text(record: &Record, why: &str) -> String {
    format!(
        "{} cannot go on yet. {why} To start it from its last save, end it without saving \
         first{COMMAND}{}",
        record.name, record.product_id
    )
}

/// The same in the window, which has a button for it. None if `said` is something else.
pub fn not_yet(said: &str) -> Option<String> {
    let (text, _) = said.split_once(COMMAND)?;
    Some(format!("{text}."))
}

/// Why a kept game does not come back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotBack {
    /// It may another time. In words for the player.
    Later(String),
    /// It never can, and is to be started again.
    Never(Lost),
}

impl NotBack {
    fn of(save: &Save, why: &Why) -> NotBack {
        if !save.is_worth_keeping(why) {
            return NotBack::Never(lost_as(why));
        }
        let last = save.last_try().filter(|_| !why.may_pass());
        let text = format!("{} {}", why.text(), last.unwrap_or_default());
        NotBack::Later(text.trim_end().into())
    }
}

/// For a launch of this title: its kept game, or why that does not come back.
pub fn back(kept: &Record, prefix: &Path, game: &Path) -> Result<Back, NotBack> {
    let damaged = NotBack::Never(Lost::Damaged);
    let room = kept.room.as_ref().ok_or(damaged.clone())?;
    if !room.has_drive() {
        return Err(NotBack::Later(NO_DRIVE.into()));
    }
    let dir = room.copy(&kept.id).ok_or(damaged.clone())?;
    if !prefix.join("pfx").is_dir() {
        return Err(NotBack::Later(NO_PREFIX.into()));
    }
    let save = Save::open(&dir).map_err(|error| {
        eprintln!("-- {error:#}");
        damaged
    })?;
    if let Some(why) = save.is_over() {
        // Whoever tried has died before it could delete this.
        return Err(NotBack::Never(lost_as(&why)));
    }
    let mut about = save.record.about.clone();
    about.prefix = prefix.canonicalize().unwrap_or_else(|_| prefix.into());
    about.game = game.canonicalize().unwrap_or_else(|_| game.into());
    if let Err(why) = ferestre_room::restore::check(&save, &about, &Amd) {
        if let Some(detail) = why.detail() {
            eprintln!("-- {detail}");
        }
        return Err(NotBack::of(&save, &why));
    }
    let free = super::room::available(Path::new("/proc")).unwrap_or(u64::MAX);
    let needed = save.bytes.saturating_sub(save.record.on_card);
    if free < needed {
        return Err(NotBack::Later(format!(
            "It needs {} of memory to go on, and {} is free. Close something and try again.",
            human_bytes(needed),
            human_bytes(free)
        )));
    }
    Ok(Back {
        id: kept.id.clone(),
        bar: room.bar.clone(),
        was: Box::new(kept.clone()),
        away: kept.away + super::seconds_since(save.record.about.suspended_at),
        save: save.dir,
    })
}

fn lost_as(why: &Why) -> Lost {
    match why {
        Why::Damaged(_) => Lost::Damaged,
        why => Lost::Outdated(why.how().into()),
    }
}

/// The launch of `record` was to bring its game back, and that is over: why it did not
/// come back, if so. What was kept of it is deleted then, unless it may another time. Where
/// nobody can say why, that is once: whoever brought it back may just have been killed.
pub fn did_not_come_back(record: &Record) -> Option<NotBack> {
    let room = record.room.as_ref().filter(|room| !room.is_there())?;
    let save = room.copy(&record.id).and_then(|dir| Save::open(&dir).ok());
    let why = match save {
        Some(save) => NotBack::of(&save, &save.why_not()),
        None => NotBack::Never(lost_as(&Why::Failed(String::new()))),
    };
    if matches!(why, NotBack::Never(_)) {
        forget(record);
    }
    Some(why)
}

const STARTS_ANEW: &str = "The game starts from its last save.";

/// Whether these may write to files. A game that is kept on the disk must not: the
/// end of the session lets every program run once more, and Wine would write its
/// registry then, which is newer than the save.
pub(super) fn may_write(pids: &[u32], may: bool) {
    for pid in pids {
        // Safety: the calls only read and write `limit`.
        unsafe {
            let mut limit: libc::rlimit = std::mem::zeroed();
            let pid = *pid as i32;
            if libc::prlimit(pid, libc::RLIMIT_FSIZE, std::ptr::null(), &mut limit) == 0
                && (limit.rlim_cur == 0) == may
            {
                limit.rlim_cur = if may { limit.rlim_max } else { 0 };
                libc::prlimit(pid, libc::RLIMIT_FSIZE, &limit, std::ptr::null_mut());
            }
        }
    }
}

/// What a kept game can do now, for the player: what is asked before the files are
/// looked at.
pub fn outlook(record: &Record) -> String {
    let Some(room) = &record.room else {
        return String::new();
    };
    if !room.has_drive() {
        return NO_DRIVE.into();
    }
    let save = room.copy(&record.id).and_then(|dir| Save::open(&dir).ok());
    let Some(save) = save else {
        return format!("{} {STARTS_ANEW}", Why::Damaged(String::new()).text());
    };
    // Asked of the card only where it counts: this is for a list on the screen.
    let card = save.record.card.as_ref().map(|_| Amd.versions());
    if let Err(why) = (save.record).check(&Computer::this(), &card.unwrap_or_default()) {
        return match why.may_pass() {
            true => why.text(),
            false => format!("{} {STARTS_ANEW}", why.text()),
        };
    }
    if let Some(why) = save.is_over() {
        return format!("{} {STARTS_ANEW}", why.text());
    }
    if let Some(text) = save.last_try() {
        return text.into();
    }
    if !save.record.missing_controllers(&controllers()).is_empty() {
        return record::CONTROLLER.into();
    }
    "It goes on where you were.".into()
}

/// What the switch does, for Settings.
pub const SWITCH: &str = "Also write a suspended game to the disk, encrypted, so that it is still there after a restart \
     or a shutdown. It takes some seconds and as much room as the game's memory. An update of the \
     game, newer progress or another graphics card or processor makes it start from its last save \
     instead. For games started from now on, but not all can do it yet. Such a game gets a Wayland \
     window, over which the in-game bar shows only on KDE Plasma 6.8 or newer. If a game has \
     trouble with that, add FERESTRE_NATIVE_WAYLAND=0 to its launch settings. Games shown \
     through Gamescope stay as they are, and are not kept.";

impl Kept {
    /// Whether it is the same each time that this launch is suspended.
    pub(super) fn is_final(&self) -> bool {
        matches!(self, Kept::No { why } if [window::NOT_YET, card::NOT_YET].contains(&why.as_str()))
    }

    /// Why it is not, for the player.
    pub(super) fn why(&self) -> String {
        match self {
            Kept::Yes { .. } => String::new(),
            Kept::No { why } => why.clone(),
        }
    }

    /// For the player, after "NAME is suspended".
    pub fn text(&self) -> String {
        match self {
            Kept::Yes { bytes } => format!(
                "It is still there after a restart ({} on the disk).",
                human_bytes(*bytes)
            ),
            Kept::No { why } => format!("It is lost at a restart. {why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::record;
    use super::super::{Ended, Games, Launch, State};
    use super::*;
    use crate::paths::Env;
    use ferestre_room::survey::Survey;
    use std::sync::Arc;

    const ID: &str = "0123456789abcdef";

    /// Games whose state and settings are in `home`, one of which was suspended and
    /// kept before a restart.
    fn after_restart(home: &Path) -> (Paths, Games, Record) {
        let dirs = ["config", "state"].map(|dir| home.join(dir).display().to_string());
        let env = Env::from_map([
            ("HOME", home.to_str().unwrap()),
            ("XDG_CONFIG_HOME", &dirs[0]),
            ("XDG_STATE_HOME", &dirs[1]),
        ]);
        let paths = Paths::resolve(&env).unwrap();
        let games = Games::of(&paths);
        let mut kept = record(ID);
        kept.boot = "another".into();
        kept.suspended_at = Some(super::super::unix_seconds());
        for dir in ["pfx/pfx", "game", "runtime"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        kept.prefix = home.join("pfx");
        let wanted = Wanted {
            place: place(&paths),
            game: home.join("game"),
            runtime: home.join("runtime"),
            back: None,
        };
        kept.room = Some(wanted.room(&games.dir, ID));
        kept.kept = Some(Kept::Yes { bytes: 1 });
        drop(games.lock().unwrap());
        games.write(&kept).unwrap();
        let mut about = about_of(&kept, kept.room.as_ref().unwrap());
        about.prefix = home.join("pfx");
        let save = wanted.place.join(ID);
        std::fs::create_dir_all(&save).unwrap();
        let of = record::Record::new(about, &Survey::default(), None);
        std::fs::write(save.join("record.json"), serde_json::to_vec(&of).unwrap()).unwrap();
        for (file, content) in [("files.json", "{}"), ("game", "x"), ("key", "k")] {
            std::fs::write(save.join(file), content).unwrap();
        }
        (paths, games, kept)
    }

    #[test]
    fn a_live_room_gets_its_window_back_even_if_the_launcher_was_killed() {
        let home = tempfile::tempdir().unwrap();
        let (_, _, mut kept) = after_restart(home.path());
        let state = &kept.room.as_ref().unwrap().state;
        let first = Process::of(std::process::id()).unwrap();
        let write = |started| {
            std::fs::write(state, format!("{} {started}", first.pid)).unwrap();
        };
        write(first.started);
        drop_copy_with(&kept, |_| panic!("another boot"));
        kept.boot = super::super::boot_id().unwrap();
        kept.run_started += 1;
        assert!(!kept.is_attended());
        let mut asked = None;
        drop_copy_with(&kept, |pid| asked = Some(pid));
        assert_eq!(asked, Some(first.pid as i32));
        write(first.started + 1);
        drop_copy_with(&kept, |_| panic!("reused room pid"));
    }

    #[test]
    fn the_files_for_all_games_are_counted_once() {
        let place = tempfile::tempdir().unwrap();
        let none = files_to_come(place.path());
        assert!(none > 1 << 30);
        let kept = place.path().join("kept");
        std::fs::create_dir(&kept).unwrap();
        let file = |name: &str, size| {
            let file = std::fs::File::create(kept.join(name)).unwrap();
            file.set_len(size).unwrap();
        };
        file("a", 1 << 20);
        assert_eq!(files_to_come(place.path()), none - (1 << 20));
        file("b", 2 << 30);
        assert_eq!(files_to_come(place.path()), 0);
    }

    #[test]
    fn the_window_says_why_a_game_cannot_go_on_yet_without_the_command() {
        let record = serde_json::json!({
            "id": "0123456789abcdef", "product-id": "LOCAL-1", "name": "Fixture",
            "prefix": "/games/fixture/pfx", "boot": "", "run": 1, "run-started": 1,
        });
        let said = not_yet_text(&serde_json::from_value(record).unwrap(), NO_DRIVE);
        assert!(said.ends_with(": ferestre end --without-saving LOCAL-1"));
        assert_eq!(
            not_yet(&said).unwrap(),
            format!(
                "Fixture cannot go on yet. {NO_DRIVE} To start it from its last save, end it \
                 without saving first."
            )
        );
        assert_eq!(not_yet("no such title"), None);
    }

    #[test]
    fn a_kept_game_waits_after_a_restart_until_it_is_ended() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, kept) = after_restart(home.path());
        assert!(games.tend().is_empty(), "it is not lost");
        let game = games.find(&kept.product_id).unwrap();
        assert_eq!(game.state, State::Kept);
        assert!(games.suspended().is_empty(), "it takes no memory");
        assert_eq!(games.kept().len(), 1);
        assert!(games.refuse_change(&kept.product_id).is_err());
        assert!(outlook(&kept).starts_with("It goes on"));
        // One that has something on the graphics card, now and after an update.
        let written = copy(&kept).unwrap().dir.join("record.json");
        let as_it_was = std::fs::read(&written).unwrap();
        for (card, says) in [(Amd.versions(), "It goes on"), ("x".into(), "This Linux")] {
            let mut save: serde_json::Value = serde_json::from_slice(&as_it_was).unwrap();
            save["card"] = card.into();
            std::fs::write(&written, save.to_string()).unwrap();
            assert!(outlook(&kept).starts_with(says), "{}", outlook(&kept));
        }
        std::fs::write(&written, as_it_was).unwrap();
        assert!(games.resume(&kept).is_err(), "its launch does that");
        assert!(copy(&kept).is_some());
        games.put_down(ID).unwrap();
        assert_eq!(games.kept().len(), 1, "closing Ferestre changes nothing");
        games.end(ID).unwrap();
        assert!(games.all().is_empty() && copy(&kept).is_none());
        assert!(!place_of(&kept).join(ID).exists());
    }

    fn copy(record: &Record) -> Option<Save> {
        let dir = record.room.as_ref()?.copy(&record.id)?;
        Save::open(&dir).ok()
    }

    fn place_of(record: &Record) -> PathBuf {
        record.room.as_ref().unwrap().place.clone()
    }

    #[test]
    fn what_cannot_go_on_says_why_and_goes_once_it_was_tried() {
        let home = tempfile::tempdir().unwrap();
        let (_, _, kept) = after_restart(home.path());
        let game = home.path().join("game");
        // Its first progress since: a file that was not there.
        let prefix = home.path().join("pfx");
        std::fs::write(prefix.join("save.dat"), "newer").unwrap();
        let NotBack::Never(lost) = back(&kept, &prefix, &game).unwrap_err() else {
            panic!("that does not pass");
        };
        let why = lost.why().unwrap();
        assert!(why.contains("as your saved progress is newer."), "{why}");
        // What `ferestre-room` found once it had begun.
        copy(&kept).unwrap().note(&Why::Damaged("x".into()));
        let again = back(&kept, &prefix, &game).unwrap_err();
        assert_eq!(again, NotBack::Never(Lost::Damaged), "not tried again");
        let why = did_not_come_back(&kept);
        assert_eq!(why, Some(NotBack::Never(Lost::Damaged)));
        assert!(!place_of(&kept).join(ID).exists());
    }

    #[test]
    fn a_room_is_known_by_the_record_and_the_scope_of_its_first_process() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, mut kept) = after_restart(home.path());
        kept.boot = super::super::boot_id().unwrap();
        games.write(&kept).unwrap();
        assert!(games.rooms().is_empty());
        let room = kept.room.as_ref().unwrap();
        let me = Process::of(std::process::id()).unwrap();
        std::fs::write(&room.state, format!("{} {}\n", me.pid, me.started)).unwrap();
        assert_eq!(room.process(), Some(me));
        assert_eq!(room.first(), Some(me.pid as i32));
        assert!(games.rooms().is_empty(), "this is not in the game's scope");
    }

    #[test]
    fn what_passes_leaves_everything_as_it_was() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, kept) = after_restart(home.path());
        let (prefix, game) = (home.path().join("pfx"), home.path().join("game"));
        // The launch has a record of its own by then.
        let mut now = kept.clone();
        (now.suspended_at, now.away) = (None, 77);
        games.write(&now).unwrap();
        // The card did not take it back: nobody else has it, so it is never thrown away.
        copy(&kept)
            .unwrap()
            .note(&Why::Card("Invalid argument".into()));
        let why = did_not_come_back(&now);
        assert!(matches!(&why, Some(NotBack::Later(text)) if text.contains("did not take back")));
        assert!(back(&kept, &prefix, &game).is_ok());
        copy(&kept).unwrap().note(&Why::NotNow("Try again.".into()));
        let why = did_not_come_back(&now);
        assert_eq!(why, Some(NotBack::Later("Try again.".into())));
        games.put_back(&kept).unwrap();
        assert_eq!(games.find(&kept.product_id).unwrap().record, kept);
        assert!(back(&kept, &prefix, &game).is_ok(), "and it is tried again");
        // The drive of the prefix is not there.
        std::fs::remove_dir_all(prefix.join("pfx")).unwrap();
        let why = back(&kept, &prefix, &game).unwrap_err();
        assert_eq!(why, NotBack::Later(NO_PREFIX.into()));
        assert!(copy(&kept).is_some());
        // It went on, so there is nothing to put back.
        drop_copy(&kept);
        games.write(&now).unwrap();
        games.put_back(&kept).unwrap();
        assert_eq!(games.read(ID).unwrap().away, 77);
    }

    /// Whoever brings it back is killed, or runs out of memory, before the graphics card has
    /// anything of it: nothing speaks against the copy.
    #[test]
    fn a_try_that_was_cut_short_leaves_the_copy_once() {
        let home = tempfile::tempdir().unwrap();
        let (_, _, kept) = after_restart(home.path());
        let (prefix, game) = (home.path().join("pfx"), home.path().join("game"));
        let dir = place_of(&kept).join(ID);
        let tried = |times| {
            let one = r#"{"stage":"programs","boot":"x"}"#;
            std::fs::write(
                dir.join("tries"),
                format!("[{}]", vec![one; times].join(",")),
            )
            .unwrap();
        };
        tried(1);
        let why = did_not_come_back(&kept);
        assert!(
            matches!(&why, Some(NotBack::Later(text)) if text.contains("Try once more.")),
            "{why:?}"
        );
        assert!(outlook(&kept).contains("Try once more."));
        assert!(back(&kept, &prefix, &game).is_ok());
        // The launch may have been killed with it: then nobody has deleted it yet.
        tried(2);
        assert!(outlook(&kept).ends_with(STARTS_ANEW));
        let why = back(&kept, &prefix, &game).unwrap_err();
        assert!(matches!(why, NotBack::Never(Lost::Outdated(_))), "{why:?}");
        let why = did_not_come_back(&kept);
        assert!(matches!(why, Some(NotBack::Never(_))), "{why:?}");
        assert!(!dir.exists());
        // It was used up, and then something went wrong.
        let why = did_not_come_back(&kept);
        assert!(matches!(why, Some(NotBack::Never(_))), "{why:?}");
    }

    #[test]
    fn a_game_whose_copy_is_gone_is_not_said_to_be_there_after_a_restart() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, kept) = after_restart(home.path());
        assert_eq!(games.read(ID).unwrap().kept, kept.kept);
        drop_copy(&kept);
        let kept = games.read(ID).unwrap().kept.unwrap();
        assert!(
            kept.text().starts_with("It is lost at a restart."),
            "{kept:?}"
        );
    }

    #[test]
    fn the_players_own_choice_of_a_window_comes_first() {
        let size = ("FERESTRE_GAMESCOPE_RESOLUTION", "800x600");
        let (yes, no) = (("FERESTRE_GAMESCOPE", "1"), ("FERESTRE_GAMESCOPE", "0"));
        let native = |value| ("FERESTRE_NATIVE_WAYLAND", value);
        for (settings, says) in [
            (&[][..], None),
            (&[size], Some("Gamescope")),
            (&[yes], Some("Gamescope")),
            (&[yes, size], Some("Gamescope")),
            (&[no, size], None),
            (&[native("1"), size], None),
            (&[native("1"), yes], None),
            (&[native("1"), yes, size], Some("Gamescope")),
            (&[native("0")], Some("Wayland")),
            (&[("PROTON_ENABLE_WAYLAND", "0")], Some("Wayland")),
        ] {
            let get = |name: &str| {
                let mut all = settings.iter();
                all.find(|(it, _)| *it == name).map(|(_, value)| *value)
            };
            let why = has_other_window(get);
            assert_eq!(why.is_some(), says.is_some(), "{settings:?}");
            assert!(why.is_none_or(|why| why.contains(says.unwrap())));
        }
    }

    #[test]
    fn only_a_runtime_that_says_so_gets_a_room() {
        let home = tempfile::tempdir().unwrap();
        let (paths, _, _) = after_restart(home.path());
        settings::set_suspend_over_restart(paths.config_dir(), true).unwrap();
        let (game, runtime) = (home.path().join("game"), home.path().join("runtime"));
        let of = || Wanted::of(&paths, &game, &runtime, None, |_| None);
        let driver = runtime.join("files/lib/wine/x86_64-unix/winewayland.so");
        std::fs::create_dir_all(driver.parent().unwrap()).unwrap();
        std::fs::write(&driver, "\0WAYLAND_DISPLAY\0").unwrap();
        assert!(!lets_go(&runtime));
        let error = of().unwrap_err().to_string();
        assert_eq!(error, "Its runtime cannot do that yet.");
        std::fs::write(&driver, "\0FERESTRE_AWAY_DIR\0").unwrap();
        assert!(lets_go(&runtime));
    }

    #[test]
    fn a_launch_from_steam_or_without_a_desktop_leaves_a_kept_game_alone() {
        let of = |vars: &[(&str, &str)], by_steam| {
            let all = vars.iter().copied().chain([("HOME", "/nonexistent")]);
            let paths = Paths::resolve(&Env::from_map(all)).unwrap();
            not_here(&paths, by_steam)
        };
        let desktop = ("WAYLAND_DISPLAY", "wayland-0");
        assert_eq!(of(&[desktop], false), None);
        assert!(of(&[desktop], true).unwrap().contains("Steam"));
        assert!(of(&[("WAYLAND_DISPLAY", "")], false).is_some());
        let nested = ("GAMESCOPE_WAYLAND_DISPLAY", "gamescope-0");
        assert!(of(&[desktop, nested], false).unwrap().contains("Gamescope"));
    }

    #[test]
    fn a_damaged_copy_is_told_of_and_one_whose_drive_is_away_waits() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, mut kept) = after_restart(home.path());
        let (prefix, game) = (home.path().join("pfx"), home.path().join("game"));
        std::fs::write(place_of(&kept).join(ID).join("record.json"), "{").unwrap();
        assert_eq!(games.find(&kept.product_id).unwrap().state, State::Kept);
        assert!(outlook(&kept).contains(STARTS_ANEW));
        let why = back(&kept, &prefix, &game).unwrap_err();
        assert_eq!(why, NotBack::Never(Lost::Damaged));
        kept.kept = Some(Kept::Yes { bytes: 1 });
        kept.room.as_mut().unwrap().place = home.path().join("drive/place");
        let why = back(&kept, &prefix, &game).unwrap_err();
        assert_eq!(why, NotBack::Later(NO_DRIVE.into()));
        assert_eq!(outlook(&kept), NO_DRIVE);
        games.write(&kept).unwrap();
        assert!(games.tend().is_empty());
        assert_eq!(games.find(&kept.product_id).unwrap().state, State::Kept);
    }

    #[test]
    fn a_game_waits_for_the_linux_that_it_was_suspended_with() {
        let home = tempfile::tempdir().unwrap();
        let (_, _, kept) = after_restart(home.path());
        let written = copy(&kept).unwrap().dir.join("record.json");
        let mut save: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&written).unwrap()).unwrap();
        save["card"] = "x".into();
        std::fs::write(&written, save.to_string()).unwrap();
        let (prefix, game) = (home.path().join("pfx"), home.path().join("game"));
        let why = back(&kept, &prefix, &game).unwrap_err();
        assert!(matches!(why, NotBack::Later(_)), "{why:?}");
        assert!(copy(&kept).is_some());
        assert!(!outlook(&kept).contains(STARTS_ANEW));
    }

    #[test]
    fn a_launch_brings_back_the_same_game_and_one_that_runs_comes_first() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, kept) = after_restart(home.path());
        let (prefix, game) = (home.path().join("pfx"), home.path().join("game"));
        let found = back(&kept, &prefix, &game).unwrap();
        assert_eq!(found.id, ID);
        let mut other = record("fedcba9876543210");
        other.product_id.clone_from(&kept.product_id);
        games.write(&other).unwrap();
        let first = games.find(&kept.product_id).unwrap();
        assert_ne!(first.state, State::Kept);
    }

    #[test]
    fn a_game_that_ends_with_the_session_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let (_, games, mut kept) = after_restart(home.path());
        kept.boot = super::super::boot_id().unwrap();
        games.write(&kept).unwrap();
        let launch = Launch {
            id: ID.into(),
            unit: String::new(),
            scoped: true,
            room: Vec::new(),
            games: games.clone(),
            has_closed: Arc::default(),
            had_session: true,
            has_session: || true,
        };
        launch.wake();
        games.woken(ID).unwrap();
        assert!(
            games.put_aside().is_empty(),
            "no shutdown is held up for it"
        );
        assert_eq!(launch.finish(true, false), Ended::Kept);
        assert!(copy(&kept).is_some());
        // The player ended it, or it went on from memory: that is another thing.
        drop_copy(&kept);
        assert_ne!(launch.finish(false, false), Ended::Kept);
    }

    #[test]
    fn a_kept_game_cannot_write_to_files_until_it_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("registry");
        let mut game = Command::new("sh")
            .args(["-c", "read x; echo $x >> \"$0\"; read x; echo $x >> \"$0\""])
            .arg(&file)
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut say = game.stdin.take().unwrap();
        let mut write = |what: &str| {
            use std::io::Write;
            let _ = writeln!(say, "{what}");
            std::thread::sleep(Duration::from_millis(300));
            std::fs::read_to_string(&file).unwrap_or_default()
        };
        may_write(&[game.id()], false);
        may_write(&[game.id()], true);
        assert_eq!(write("goes on"), "goes on\n");
        may_write(&[game.id()], false);
        assert_eq!(write("newer"), "goes on\n");
        let _ = game.wait();
    }
}
