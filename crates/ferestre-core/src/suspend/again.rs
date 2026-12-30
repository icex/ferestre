//! A suspended game that cannot go on. What is left of it is ended, what was saved
//! of it is dropped, and it is started again, once, as the player last started it.
//!
//! Whoever finds that out ([`Games::resume`], the launch itself or [`Games::tend`])
//! writes the reason into the launch's record and ends the game. Its `ferestre run`
//! sees it end, clears everything away as after any game, and then becomes a new
//! `ferestre run` with the same arguments and environment
//! ([`Again::take_our_place`]). So it is the same for every way to resume a game, and
//! a window that started the launch still has it. Only if the launch has died does
//! the one who resumed the game start it, from what the record says of the launch
//! ([`Again::start`]).
//!
//! What may pass, such as too little free memory, is no reason: the game stays
//! suspended, and the player is asked. Nor is a game that is slow: see [`judge`].

use super::cgroup::Cgroup;
use super::cover::Cover;
use super::{Game, Games, Process, Record, State};
use crate::notify;
use crate::paths::Paths;
use crate::running;
use crate::steam;
use crate::updater;
use anyhow::{Context, Result};
use ferestre_vram::Broken;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Tells a `ferestre run` that it starts a game again, and why: a [`Told`].
const AGAIN_ENV: &str = "FERESTRE_STARTED_AGAIN";
/// For tests: seconds instead of [`STILL`]. [`SLOW`] is twice that then.
const STILL_ENV: &str = "FERESTRE_SUSPEND_STILL_S";
/// How long the new launch of a game may take until the game is there. The picture that
/// covers a resume stays for as long.
pub(super) const STARTS_WITHIN: Duration = Duration::from_secs(120);

/// Why a suspended game can never go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lost {
    /// What was saved of it is not what was written.
    Damaged,
    /// What was saved of it is not there any more, or cannot be read.
    Missing,
    /// What was saved of it is of no use, as something has changed since: how, in
    /// words that end the sentence "It cannot be used, as ...".
    Outdated(String),
    /// The launch that held its memory has ended.
    LaunchEnded,
    /// The game, or something that belongs to it, was ended while it was suspended.
    PartEnded,
    /// The graphics card did not take its memory back.
    Card,
    /// It was resumed, but does nothing.
    Hangs,
    /// It was resumed, and crashed at once.
    Crashed,
    /// It might have gone on, but the player did not want to wait.
    Unwanted,
}

impl std::fmt::Display for Lost {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str(&self.why().unwrap_or_default())
    }
}

impl std::error::Error for Lost {}

impl From<Broken> for Lost {
    fn from(broken: Broken) -> Lost {
        match broken {
            Broken::Damaged => Lost::Damaged,
            Broken::Unreadable => Lost::Missing,
            Broken::Ended => Lost::PartEnded,
            Broken::Card => Lost::Card,
        }
    }
}

impl Lost {
    /// For the player, a sentence.
    pub fn why(&self) -> Option<String> {
        let why = match self {
            Lost::Damaged => "What was saved of it is damaged.",
            Lost::Missing => "What was saved of it can no longer be read.",
            Lost::Outdated(how) => {
                return Some(format!("What was saved of it cannot be used, as {how}."))
            }
            Lost::LaunchEnded => "The part of Ferestre that kept its memory was ended.",
            Lost::PartEnded => "A part of it was ended while it was suspended.",
            Lost::Card => "The graphics card did not take its memory back.",
            Lost::Hangs => "It did nothing any more.",
            Lost::Crashed => "It crashed as it went on.",
            Lost::Unwanted => return None,
        };
        Some(why.into())
    }
}

/// How the player last started a game.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Start {
    args: Vec<String>,
    /// Only what a launch goes by: the rest is that of whoever starts it again, and may
    /// have passwords, as that of a proxy has.
    env: BTreeMap<String, String>,
}

/// What a launch goes by begins like this.
const KEPT: [&str; 20] = [
    "FERESTRE_",
    "XODUS_",
    "XGR_",
    "PROTON_",
    "WINE",
    "DXVK_",
    "VKD3D_",
    "MESA_",
    "RADV_",
    "AMD_",
    "VK_",
    "__VK_",
    // Which card it runs on, where there are two.
    "DRI_PRIME",
    "__NV_PRIME_",
    "__GLX_",
    "__GL_",
    "SDL_",
    "MANGOHUD",
    "LANG",
    "LC_",
];
/// Of one launch only, and of no use to the next.
const DROPPED: [&str; 7] = [
    AGAIN_ENV,
    super::SCOPE_ENV,
    "FERESTRE_LAUNCH_ID",
    // The AppImage says itself which version it is.
    "FERESTRE_PACKAGE_VERSION",
    "FERESTRE_BAR_DIR",
    "FERESTRE_BAR_FRAMES",
    crate::running::CHANNEL_FD,
];

/// Whether this is a path in an AppImage's mount. The next launch has another one, and this
/// one may still look as if it was there when nobody serves it any more.
fn is_in_a_mount(value: &str) -> bool {
    value.contains("/.mount_") && Path::new(value).is_absolute()
}

fn is_kept(name: &str) -> bool {
    KEPT.iter().any(|start| name.starts_with(start))
}

impl Start {
    /// This very `ferestre run`.
    pub(super) fn ours() -> Start {
        // The next launch has another mount of the AppImage, and this one goes.
        let mount = std::env::var_os("APPDIR").filter(|_| updater::current_image().is_some());
        let is_ours = |value: &OsStr| {
            let mut mount = mount.iter();
            mount.any(|mount| Path::new(value).starts_with(mount))
        };
        let env = std::env::vars_os().filter(|(_, value)| !is_ours(value));
        Start::of(std::env::args_os().skip(1), env)
    }

    fn of<T: AsRef<OsStr>>(
        args: impl Iterator<Item = T>,
        env: impl Iterator<Item = (T, T)>,
    ) -> Start {
        let text = |it: T| it.as_ref().to_str().map(str::to_string);
        Start {
            args: args.filter_map(text).collect(),
            env: env
                .filter_map(|(name, value)| Some((text(name)?, text(value)?)))
                .filter(|(name, _)| is_kept(name) && !DROPPED.contains(&name.as_str()))
                .collect(),
        }
    }
}

/// A game that is started again because it could not be resumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Again {
    pub product_id: String,
    pub name: String,
    pub lost: Lost,
    /// The launch that is over.
    id: String,
    /// The game's `WINEPREFIX`.
    prefix: PathBuf,
    /// The `ferestre run` that starts it again.
    run: Process,
    /// If that has ended, whoever gets this is to do it.
    start: Option<Start>,
    /// This process did.
    is_ours: bool,
    /// Whether the game is there again, or still on its way.
    pub is_back: bool,
}

/// What the new launch is told of the old one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Told {
    name: String,
    lost: Lost,
}

impl Told {
    pub fn new(name: &str, lost: &Lost) -> Told {
        Told {
            name: name.into(),
            lost: lost.clone(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// If this `ferestre run` starts a game again. Asked once: the game must not get to
    /// know it, or it would be told to one that this one starts.
    pub fn take() -> Option<Told> {
        let told = std::env::var(AGAIN_ENV).ok()?;
        std::env::remove_var(AGAIN_ENV);
        // What helped the launch before us is still a child of ours. Safety: it only
        // says that children have ended, and we have started none yet.
        while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
        serde_json::from_str(&told).ok()
    }

    /// What to say as it starts.
    pub fn text(&self) -> String {
        again_text(&self.name, &self.lost)
    }

    /// Tell the player, who may be anywhere.
    pub fn tell(&self) {
        let text = self.text();
        eprintln!("-- {text}");
        notify::desktop(&format!("{} was started again", self.name), &text);
    }

    /// What to say if it cannot be started.
    pub fn failed_text(&self, error: &str) -> String {
        let end = if error.ends_with(['.', '?', '!']) {
            ""
        } else {
            "."
        };
        format!(
            "{} could not be resumed, and it cannot be started again. Progress since its last \
             save is lost. Why it does not start: {error}{end}",
            self.name
        )
    }
}

/// What to say of a game that is started again.
pub fn again_text(name: &str, lost: &Lost) -> String {
    let text = format!(
        "{name} could not be resumed, so it was started again. Progress since its last save is \
         lost."
    );
    match lost.why() {
        Some(why) => format!("{text} {why}"),
        None => text,
    }
}

impl Again {
    /// The command that starts it, if the launch that would do so has ended.
    fn command(&self, program: &Path) -> Option<Command> {
        let start = self.start.as_ref()?;
        let mut command = Command::new(program);
        command.args(&start.args);
        // Ours may have others, and the game would run as somebody else, or on another
        // card.
        for (name, _) in std::env::vars_os() {
            if name.to_str().is_some_and(is_kept) {
                command.env_remove(name);
            }
        }
        for name in DROPPED {
            command.env_remove(name);
        }
        // An older launch has noted where its mount was.
        let is_wanted = |(name, value): &(&String, &String)| {
            !(DROPPED.contains(&name.as_str()) || is_in_a_mount(value))
        };
        command.envs(start.env.iter().filter(is_wanted));
        command.env(AGAIN_ENV, told(&self.name, &self.lost));
        Some(command)
    }

    /// Start it, if that is to be done here, as a program that goes on without us and
    /// tells the player itself what came of it.
    pub fn start(&mut self, paths: &Paths) -> std::io::Result<()> {
        // All of ours are beside each other.
        let cli = std::env::current_exe()?.with_file_name("ferestre");
        let var = |name| paths.var(name).map(OsStr::new);
        // The mount that we run from may go before the game does.
        let program = steam::shortcut_program(var("APPIMAGE"), var("APPDIR"), &cli);
        let Some(mut command) = self.command(&program) else {
            return Ok(());
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = crate::detached::without_our_files(&mut command).spawn()?;
        self.start = None;
        self.is_ours = true;
        let pid = child.id();
        self.run = Process::of(pid).unwrap_or(Process { pid, started: 0 });
        // Where we stay, it must not stay in the list of processes as it ends.
        let wait = std::thread::Builder::new().name("again".into());
        wait.spawn(move || child.wait()).map(drop)
    }

    /// If this process started it, wait until it has ended. For one that systemd runs:
    /// what it has started ends with it.
    pub fn stay_with_it(&self) {
        while self.is_ours && self.run.is_there() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// Whether somebody still starts it. The player may have, and be first.
    fn is_on_its_way(&self) -> bool {
        let claim = self.prefix.with_file_name(running::RUN_LOCK);
        self.run.is_there() || super::is_locked(&claim)
    }

    pub fn text(&self) -> String {
        again_text(&self.name, &self.lost)
    }
}

fn told(name: &str, lost: &Lost) -> String {
    serde_json::to_string(&Told::new(name, lost)).expect("two texts")
}

/// Have this `ferestre run`, whose game was lost, become the one that starts it again,
/// with the same arguments and environment. Everything it held for the game has to be
/// let go of before. Returns only if that fails.
pub fn take_our_place(name: &str, lost: &Lost) -> std::io::Error {
    // Not by the link first: that would be the process's name then. An update may have
    // put another file in its place.
    let link = PathBuf::from("/proc/self/exe");
    let own = std::env::current_exe()
        .ok()
        .filter(|path| path.is_file())
        .unwrap_or(link);
    Command::new(own)
        .args(std::env::args_os().skip(1))
        .env(AGAIN_ENV, told(name, lost))
        .exec()
}

/// What came of a resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resumed {
    GoesOn,
    /// It could not go on. Its launch starts it again, or, if that has ended, whoever
    /// resumed it is to: see [`Again::start`]. The new launch tells the player.
    Again(Again),
}

/// A game that was suspended and has ended since, as [`Games::tend`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone {
    pub name: String,
    /// The player had just brought it back, from the taskbar: to be started.
    pub again: Option<Again>,
}

impl Record {
    /// Why the suspended game can never go on, other than that its desktop has ended.
    pub(super) fn lost_by(&self) -> Option<Lost> {
        let parts = self.game.iter().chain(&self.parts);
        if !self.cgroup().is_some_and(|group| group.is_populated())
            || parts.into_iter().any(|it| !it.is_there())
        {
            return Some(Lost::PartEnded);
        }
        (!self.has_all()).then_some(Lost::LaunchEnded)
    }

    /// It is started again for this reason, by its launch if that is there.
    pub(super) fn again(&self, lost: Lost) -> Again {
        Again {
            product_id: self.product_id.clone(),
            name: self.name.clone(),
            lost,
            id: self.id.clone(),
            prefix: self.prefix.clone(),
            run: Process {
                pid: self.run,
                started: self.run_started,
            },
            start: (!self.is_attended()).then(|| self.start.clone()),
            is_ours: false,
            is_back: false,
        }
    }
}

impl Games {
    /// Let the game of `record` go on, and if it never can, have it started again: the
    /// one way for whatever resumes a game. Returns when either is so, and a new launch
    /// that fails has told the player. An error is for what may pass: the game is
    /// suspended as before.
    pub fn resume_or_start(&self, record: &Record, paths: &Paths) -> Result<Resumed> {
        let done = self.resume(record)?;
        self.see_through(done, paths)
    }

    /// The same without trying, as the player does not want to wait for it.
    pub fn drop_and_start(&self, record: &Record, paths: &Paths) -> Result<Resumed> {
        let done = self.start_again(record)?;
        self.see_through(done, paths)
    }

    fn see_through(&self, mut done: Resumed, paths: &Paths) -> Result<Resumed> {
        if let Resumed::Again(again) = &mut done {
            let name = again.name.clone();
            let started = again.start(paths).with_context(|| {
                format!("{name} could not be resumed, and cannot be started again")
            });
            // Its last picture waits for the new launch.
            let is_there = started.is_ok() && self.has_started(again, STARTS_WITHIN);
            if !is_there {
                Cover::leave();
            }
            started?;
            again.is_back = is_there || again.is_on_its_way();
        }
        Ok(done)
    }

    /// Until the new launch of a game that is started again is there. False if nobody
    /// starts it any more, or that takes longer than `limit`.
    fn has_started(&self, again: &Again, limit: Duration) -> bool {
        let by = Instant::now() + limit;
        let is_new = |game: &Game| {
            matches!(game.state, State::Running | State::Suspended)
                && game.record.id != again.id
                && (game.record.product_id).eq_ignore_ascii_case(&again.product_id)
        };
        loop {
            if self.all().iter().any(is_new) {
                return true;
            }
            if !again.is_on_its_way() || Instant::now() >= by {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// So little work that nothing of a program does anything: a living one that only
/// waits for the player still wakes for its window, its sound and its clocks.
const NOTHING: f64 = 0.0005;
/// How long a game may do nothing at all after it was resumed.
const STILL: Duration = Duration::from_secs(30);
/// How long a game that is busy may go without a new picture before the player is
/// asked about it.
const SLOW: Duration = Duration::from_secs(60);

/// A game that draws fewer pictures a second may only do so when something changes.
const DRAWS: f64 = 5.0;
/// So many pictures may have been on their way as it was suspended: they say nothing
/// of how it is since.
const ON_THE_WAY: u64 = 3;

/// What a game has done until now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Work {
    /// Pictures, if somebody counts them.
    pub frames: Option<u64>,
    /// Processor time of its programs, without those of Wine itself.
    pub cpu: Duration,
    /// Times that it had to wait for a disk.
    pub reads: u64,
}

impl Work {
    pub(super) fn of(group: &Cgroup, frames: Option<u64>) -> Option<Work> {
        let faults = group.faults()?;
        let pids = group.processes();
        let read = |pid: &u32| {
            let text = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
            let line = text.lines().find_map(|it| it.strip_prefix("read_bytes: "));
            line?.parse::<u64>().ok()
        };
        let read: u64 = pids.iter().filter_map(read).sum();
        let is_its_own = |pid: &&u32| {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"));
            cmdline.is_ok_and(|it| !running::is_of_wine(&it))
        };
        let cpu = pids.iter().filter(is_its_own).filter_map(processor_time);
        let cpu = cpu.sum();
        Some(Work {
            frames,
            cpu,
            reads: read + faults,
        })
    }
}

fn processor_time(pid: &u32) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name: its state, and as the 12th and 13th its time.
    let mut fields = stat.rsplit(") ").next()?.split(' ').skip(11);
    let mut next = || fields.next()?.parse::<u64>().ok();
    let ticks = next()? + next()?;
    // SAFETY: only reads a constant of the system.
    let a_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1);
    Some(Duration::from_secs_f64(ticks as f64 / a_second as f64))
}

/// How a game was before it was suspended, by which it is judged after.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Habit {
    /// It drew pictures all the time, and somebody counted them.
    pub draws: bool,
    /// It did more than [`NOTHING`].
    pub works: bool,
}

impl Habit {
    pub(super) fn between(from: Work, to: Work, passed: Duration) -> Habit {
        Habit {
            draws: pictures(from, to) as f64 >= DRAWS * passed.as_secs_f64().max(0.001),
            works: is_work(from, to, passed),
        }
    }
}

/// How many were drawn in between. Another process that draws begins at none.
fn pictures(from: Work, to: Work) -> u64 {
    match (from.frames, to.frames) {
        (Some(from), Some(to)) if to < from => to,
        (from, Some(to)) => to - from.unwrap_or(0),
        (_, None) => 0,
    }
}

fn is_work(from: Work, to: Work, passed: Duration) -> bool {
    let share = to.cpu.saturating_sub(from.cpu).as_secs_f64() / passed.as_secs_f64().max(0.001);
    share > NOTHING || to.reads != from.reads
}

/// What is seen of a game some time after it was resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    habit: Habit,
    /// It has drawn a picture since.
    draws: bool,
    /// Since it was resumed.
    passed: Duration,
    /// How long it has done nothing at all.
    still: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    /// Nothing more to look for.
    GoesOn,
    Wait,
    /// It may hang, or be slow. Only the player can tell.
    Doubtful,
    /// Nothing of it does anything. It hangs, or waits for the player: its windows
    /// can tell.
    Stands,
}

/// Whether a game that was resumed goes on. One that has drawn a picture does.
/// One that drew all the time before may hang if it has not since, and for [`STILL`] none
/// of its programs has used the processor or read from a disk. One that loads, builds
/// shaders or gets its memory back from a slow disk does either. Anything else that
/// lasts is a doubt.
fn judge(seen: Seen, still: Duration, slow: Duration) -> Verdict {
    let Seen {
        habit,
        draws,
        passed,
        ..
    } = seen;
    let is_still = seen.still >= still;
    match habit {
        _ if draws => Verdict::GoesOn,
        Habit { draws: true, .. } if is_still => Verdict::Stands,
        Habit { draws: true, .. } if passed >= slow => Verdict::Doubtful,
        Habit { draws: true, .. } => Verdict::Wait,
        Habit { works: true, .. } if is_still => Verdict::Doubtful,
        _ if passed >= slow => Verdict::GoesOn,
        _ => Verdict::Wait,
    }
}

/// Looks after a game that has just been resumed, until it surely goes on.
pub(super) struct Watch {
    name: String,
    habit: Habit,
    since: Instant,
    /// What it had done then, and at the last look.
    first: Work,
    last: (Instant, Work),
    /// When it was last seen to do something.
    moved: Instant,
    still: Duration,
    slow: Duration,
    question: Option<Question>,
}

/// What [`Watch::look`] has found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Found {
    Nothing,
    GoesOn,
    Lost(Lost),
}

impl Watch {
    pub(super) fn new(name: &str, habit: Habit, work: Work) -> Watch {
        let now = Instant::now();
        let given = std::env::var(STILL_ENV).ok().and_then(|it| it.parse().ok());
        let still = given.map_or(STILL, Duration::from_secs);
        Watch {
            name: name.into(),
            habit,
            since: now,
            first: work,
            last: (now, work),
            moved: now,
            still,
            slow: given.map_or(SLOW, |_| still * 2),
            question: None,
        }
    }

    /// `is_shown`: whether the player sees its window. One that is not shown need not
    /// draw, and may stand still. `answers`: whether its windows do, if they can be
    /// asked. Only one that surely does not is ended without asking the player.
    pub(super) fn look(
        &mut self,
        work: Work,
        is_shown: impl Fn() -> bool,
        answers: impl Fn() -> Option<bool>,
    ) -> Found {
        let now = Instant::now();
        let (before, last) = self.last;
        self.last = (now, work);
        if is_work(last, work, now - before) {
            self.moved = now;
        }
        let seen = Seen {
            habit: self.habit,
            draws: pictures(self.first, work) > ON_THE_WAY,
            passed: now - self.since,
            still: now - self.moved,
        };
        if let Some(answer) = self.question.as_ref().and_then(Question::answer) {
            self.question = None;
            if answer {
                return Found::Lost(Lost::Unwanted);
            }
            self.wait_longer(now);
            return Found::Nothing;
        }
        match judge(seen, self.still, self.slow) {
            Verdict::GoesOn => return Found::GoesOn,
            Verdict::Wait => {}
            Verdict::Doubtful | Verdict::Stands if !is_shown() => {
                self.since = now;
                self.moved = now;
            }
            Verdict::Doubtful | Verdict::Stands if self.question.is_some() => {}
            Verdict::Stands if answers() == Some(false) => return Found::Lost(Lost::Hangs),
            Verdict::Doubtful | Verdict::Stands => {
                self.question = Some(Question::about(&self.name));
            }
        }
        Found::Nothing
    }

    /// As the player wants. Twice as long each time, and never without asking again.
    fn wait_longer(&mut self, now: Instant) {
        (self.since, self.moved) = (now, now);
        (self.still, self.slow) = (self.still * 2, self.slow * 2);
        self.habit = Habit {
            draws: false,
            works: true,
        };
    }
}

/// Asked in a notification, which stays until it is answered or this is dropped.
pub(super) struct Question {
    asks: Arc<Asks>,
    /// To start it again, or to wait.
    answer: Arc<Mutex<Option<bool>>>,
}

#[derive(Default)]
struct Asks {
    is_over: AtomicBool,
    /// The notification is on the desktop.
    is_there: AtomicBool,
}

impl Asks {
    fn ask<'a>(&self, title: &str, text: &str, choices: &[(&'a str, &str)]) -> Option<&'a str> {
        self.is_there.store(true, Ordering::SeqCst);
        let is_over = || self.is_over.load(Ordering::SeqCst);
        let ask = || notify::ask(title, text, choices, &self.is_over);
        let said = (!is_over()).then(ask).flatten();
        self.is_there.store(false, Ordering::SeqCst);
        said.filter(|_| !is_over())
    }
}

impl Question {
    /// `run` asks, on a thread of its own.
    fn begin(run: impl FnOnce(&Asks, &Mutex<Option<bool>>) + Send + 'static) -> Question {
        let question = Question {
            asks: Arc::default(),
            answer: Arc::default(),
        };
        let (asks, answer) = (question.asks.clone(), question.answer.clone());
        let thread = std::thread::Builder::new().name("asks".into());
        let _ = thread.spawn(move || run(&asks, &answer));
        question
    }

    fn about(name: &str) -> Question {
        let title = format!("Does {name} go on?");
        Question::begin(move |asks, answer| {
            let text = "It has shown nothing new since it was resumed. It may still be busy, or \
                        wait for you. If you start it again, it is closed first, and progress \
                        since its last save is lost.";
            let said = asks.ask(&title, text, &[("wait", "Wait"), ("again", "Start again")]);
            // One that was closed is no answer, but the player has seen it.
            *answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(said == Some("again"));
        })
    }

    /// Tell the player that a game stays suspended, for a reason that may pass, and ask
    /// whether to try again or to start it without what was saved. For its launch, where
    /// no window of ours can. The answer is seen to.
    pub(super) fn later(games: &Games, game: Game, error: &anyhow::Error) -> Question {
        let (games, mut text) = (games.clone(), later_text(error));
        Question::begin(move |asks, _| loop {
            let record = &game.record;
            let title = format!("{} cannot go on yet", record.name);
            let choices = [("retry", "Try again"), ("again", "Start again without it")];
            let said = asks.ask(&title, &text, &choices);
            // Not if it went on some other way, though it may be suspended anew by now.
            if !games.is_still_suspended(record) {
                return;
            }
            let done = match said {
                Some("retry") => games.resume(record),
                Some("again") => games.start_again(record),
                _ => return,
            };
            match done {
                Ok(_) => return,
                Err(error) => text = later_text(&error),
            }
        })
    }

    fn answer(&self) -> Option<bool> {
        *self.answer.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Question {
    /// Our process may be about to end, and the notification would stay.
    fn drop(&mut self) {
        self.asks.is_over.store(true, Ordering::SeqCst);
        let by = Instant::now() + GOES_WITHIN;
        while self.asks.is_there.load(Ordering::SeqCst) && Instant::now() < by {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

const GOES_WITHIN: Duration = Duration::from_secs(1);

impl Games {
    /// Whether the game has not gone on since `record` was read.
    pub(super) fn is_still_suspended(&self, record: &Record) -> bool {
        self.get(&record.id).is_some_and(|game| {
            game.state == State::Suspended && game.record.suspended_at == record.suspended_at
        })
    }
}

/// What to say when a game stays suspended because of what may pass.
pub fn later_text(error: &anyhow::Error) -> String {
    format!(
        "{error:#}. You can try again later, or start the game again without what was saved: \
         progress since its last save is lost then."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    fn seen(habit: (bool, bool), draws: bool, passed: u64, still: u64) -> Verdict {
        let (did_draw, works) = habit;
        let habit = Habit {
            draws: did_draw,
            works,
        };
        let seen = Seen {
            habit,
            draws,
            passed: seconds(passed),
            still: seconds(still),
        };
        judge(seen, STILL, SLOW)
    }

    #[test]
    fn a_game_that_has_drawn_goes_on() {
        for habit in [(true, true), (false, true), (false, false)] {
            assert_eq!(seen(habit, true, 1, 0), Verdict::GoesOn);
            assert_eq!(seen(habit, true, 500, 500), Verdict::GoesOn);
        }
    }

    #[test]
    fn only_one_that_drew_and_does_nothing_at_all_may_hang() {
        assert_eq!(seen((true, true), false, 30, 30), Verdict::Stands);
        assert_eq!(seen((true, true), false, 29, 29), Verdict::Wait);
        // Its pictures were never counted: it may be one that waits for the player.
        assert_eq!(seen((false, true), false, 30, 30), Verdict::Doubtful);
        // It did nothing before either.
        assert_eq!(seen((false, false), false, 59, 59), Verdict::Wait);
        assert_eq!(seen((false, false), false, 60, 60), Verdict::GoesOn);
    }

    #[test]
    fn a_slow_game_is_never_ended_unasked() {
        for passed in [1, 30, 59] {
            assert_eq!(seen((true, true), false, passed, 1), Verdict::Wait);
        }
        for passed in [60, 600, 6000] {
            assert_eq!(seen((true, true), false, passed, 1), Verdict::Doubtful);
            assert_eq!(seen((true, true), false, passed, 29), Verdict::Doubtful);
        }
        // Nobody counts, but it works.
        assert_eq!(seen((false, true), false, 60, 1), Verdict::GoesOn);
    }

    #[test]
    fn work_is_the_processor_a_disk_or_a_picture() {
        let from = Work {
            frames: Some(5),
            cpu: seconds(3),
            reads: 7,
        };
        let of = |frames, cpu, reads| {
            let to = Work {
                frames,
                cpu: seconds(3) + Duration::from_micros(cpu),
                reads,
            };
            let habit = Habit::between(from, to, seconds(1));
            (habit.draws, habit.works)
        };
        assert_eq!(of(Some(5), 0, 7), (false, false));
        assert_eq!(of(Some(10), 0, 7), (true, false));
        // One that draws when something changes, and another process.
        assert_eq!(of(Some(9), 0, 7), (false, false));
        assert_eq!(of(Some(4), 0, 7), (false, false));
        assert_eq!(pictures(from, Work::default()), 0);
        assert_eq!(of(Some(5), 400, 7), (false, false));
        assert_eq!(of(None, 600, 7), (false, true));
        assert_eq!(of(None, 0, 8), (false, true));
    }

    #[test]
    fn what_wine_does_by_itself_is_no_work_of_the_game() {
        for own in [
            "C:\\windows\\system32\\winedevice.exe\0",
            "/opt/files/bin/wineserver\0",
            "C:\\windows\\system32\\svchost.exe\0-k\0",
        ] {
            assert!(running::is_of_wine(own.as_bytes()), "{own}");
        }
        assert!(!running::is_of_wine(
            b"C:\\Game\\StandIn.exe\0winedevice.exe\0"
        ));
        let before = processor_time(&std::process::id()).unwrap();
        let until = Instant::now() + Duration::from_millis(100);
        while Instant::now() < until {}
        assert!(processor_time(&std::process::id()).unwrap() > before);
        assert_eq!(processor_time(&u32::MAX), None);
    }

    #[test]
    fn a_game_that_nobody_sees_is_not_judged() {
        let work = Work {
            frames: Some(5),
            ..Work::default()
        };
        let habit = Habit {
            draws: true,
            works: true,
        };
        let mut watch = Watch::new("Fixture", habit, work);
        (watch.still, watch.slow) = (Duration::ZERO, Duration::ZERO);
        let hangs = || Some(false);
        assert_eq!(watch.look(work, || false, hangs), Found::Nothing);
        assert_eq!(watch.look(work, || true, hangs), Found::Lost(Lost::Hangs));
        let drawn = Work {
            frames: Some(9),
            ..work
        };
        assert_eq!(watch.look(drawn, || true, hangs), Found::GoesOn);
        // Asked once, the player decides from then on.
        watch.wait_longer(Instant::now());
        watch.habit = Habit::default();
        assert_ne!(watch.look(work, || true, hangs), Found::Lost(Lost::Hangs));
    }

    #[test]
    fn one_that_stands_still_is_ended_only_if_its_windows_do_not_answer() {
        let habit = Habit {
            draws: true,
            works: true,
        };
        for (answers, ends) in [(Some(true), false), (None, false), (Some(false), true)] {
            let mut watch = Watch::new("Fixture", habit, Work::default());
            (watch.still, watch.slow) = (Duration::ZERO, Duration::ZERO);
            let found = watch.look(Work::default(), || true, || answers);
            assert_eq!(found == Found::Lost(Lost::Hangs), ends, "{answers:?}");
            assert_eq!(watch.question.is_some(), !ends, "{answers:?}");
        }
    }

    #[test]
    fn a_start_keeps_what_a_launch_goes_by_and_no_secret() {
        let env = [
            ("FERESTRE_ACCOUNT_ROLES", "{}"),
            ("XODUS_PROTON_DIR", "/runtime"),
            ("DXVK_HUD", "fps"),
            ("DRI_PRIME", "1"),
            ("FERESTRE_LAUNCH_ID", "1"),
            ("FERESTRE_BAR_DIR", "/x"),
            ("FERESTRE_STARTED_AGAIN", "{}"),
            ("https_proxy", "http://me:secret@proxy"),
            ("SOME_TOKEN", "secret"),
            ("FERESTRE_PACKAGE_VERSION", "v1"),
        ];
        let mut start = Start::of(["run", "X", "--", "-windowed"].into_iter(), env.into_iter());
        let kept: Vec<_> = start.env.keys().map(String::as_str).collect();
        let wanted = [
            "DRI_PRIME",
            "DXVK_HUD",
            "FERESTRE_ACCOUNT_ROLES",
            "XODUS_PROTON_DIR",
        ];
        assert_eq!(kept, wanted);

        // As an older launch has noted it.
        let mount = tempfile::Builder::new()
            .prefix(".mount_")
            .tempdir()
            .unwrap();
        let theirs = mount.path().to_str().unwrap();
        start.env.insert("XODUS_CLI_DIR".into(), theirs.into());
        let mut again = Again {
            product_id: "X".into(),
            name: "Fixture".into(),
            lost: Lost::Damaged,
            id: "0123456789abcdef".into(),
            prefix: "/prefix/pfx".into(),
            run: Process { pid: 1, started: 1 },
            start: Some(start),
            is_ours: false,
            is_back: false,
        };
        std::env::set_var("SDL_OF_THE_RESUMER", "1");
        let command = again.command(Path::new("/bin/ferestre")).unwrap();
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["run", "X", "--", "-windowed"]);
        let of_others = |(name, value): (&OsStr, Option<&OsStr>)| {
            name == "SDL_OF_THE_RESUMER" && value.is_none()
        };
        assert!(command.get_envs().any(of_others));
        let is_set = |of: &str| {
            command
                .get_envs()
                .any(|(name, it)| name == of && it.is_some())
        };
        assert!(is_set("XODUS_PROTON_DIR") && !is_set("XODUS_CLI_DIR"));
        let told = command.get_envs().find(|(name, _)| *name == AGAIN_ENV);
        let told: Told = serde_json::from_str(told.unwrap().1.unwrap().to_str().unwrap()).unwrap();
        assert_eq!(told.text(), again.text());
        // Its launch does it, or somebody has.
        again.start = None;
        assert!(again.command(Path::new("/x")).is_none());
    }

    #[test]
    fn the_player_is_told_what_happened_and_why() {
        let text = again_text("Fixture", &Lost::Damaged);
        assert_eq!(
            text,
            "Fixture could not be resumed, so it was started again. Progress since its last save \
             is lost. What was saved of it is damaged."
        );
        assert!(again_text("Fixture", &Lost::Unwanted).ends_with("is lost."));
        let lost = Lost::Outdated("the graphics driver was updated".into());
        let saved = serde_json::to_string(&lost).unwrap();
        assert_eq!(serde_json::from_str::<Lost>(&saved).unwrap(), lost);
        let text = again_text("Fixture", &lost);
        assert!(text.ends_with("cannot be used, as the graphics driver was updated."));
        let told = Told {
            name: "Fixture".into(),
            lost,
        };
        assert_eq!(
            told.failed_text("it is not installed"),
            "Fixture could not be resumed, and it cannot be started again. Progress since its \
             last save is lost. Why it does not start: it is not installed."
        );
    }
}
