//! Suspending games: what a launch does about it, and `ferestre suspend`,
//! `resume`, `end` and `suspended`. The work is `ferestre_core::suspend`'s.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Context, Result};
use ferestre_core::bar::launch::Session;
use ferestre_core::bar::next;
use ferestre_core::closing::Asking;
use ferestre_core::keep_awake::{self, KeepAwake};
use ferestre_core::launch;
use ferestre_core::notify;
use ferestre_core::paths::Paths;
use ferestre_core::recipe::Recipe;
use ferestre_core::settings;
use ferestre_core::shutdown_guard;
use ferestre_core::suspend::again::Told;
use ferestre_core::suspend::cover::Cover;
use ferestre_core::suspend::place::{Folder, Place, Places};
use ferestre_core::suspend::restart::{self, Back, NotBack, Wanted};
use ferestre_core::suspend::{
    self, Details, Ended, Game, Games, Gone, Launch, Lost, Record, Resumed, State, Suspended,
};
use serde_json::json;

use crate::presence::Presence;

/// Asks Proton for 32-bit programs without 32-bit libraries.
const WOW64_ENV: &str = "PROTON_USE_WOW64";

/// A suspended game outlasts the window that has started it, and with it all that serves
/// the game.
pub fn leave_the_window(paths: &Paths) {
    let from_the_window = std::env::var_os(crate::WINDOW_LAUNCH_TAG).is_some();
    let on = settings::suspend_games(paths.config_dir()).unwrap_or(false);
    if !on || !(from_the_window || is_again()) {
        return;
    }
    if let Err(error) = suspend::apart::leave_the_window() {
        eprintln!("-- this launch stays in the window's service: {error}");
    }
}

/// Record the launch, if games may be suspended, and have the game started in
/// a scope of its own. Stands in the way of a launch only if that is to bring `back` a
/// kept game and cannot: the game stays kept then, and the error says why.
#[allow(clippy::too_many_arguments)]
pub fn begin(
    plan: &mut launch::Plan,
    paths: &Paths,
    options: &launch::Options,
    recipe: &Recipe,
    prefix: &Path,
    game_dir: &Path,
    player: Option<String>,
    runtime: &Path,
    back: Option<Back>,
) -> Result<Option<Arc<Launch>>> {
    // Never another launch's.
    plan.env_set.remove(suspend::SCOPE_ENV);
    plan.env_unset.retain(|name| name != suspend::SCOPE_ENV);
    plan.env_set.remove(restart::WINDOWS_ENV);
    let on = settings::suspend_games(paths.config_dir()).unwrap_or_else(|e| {
        eprintln!("-- games cannot be suspended: {e:#}");
        false
    });
    let was = back.as_ref().map(|back| back.was.clone());
    // Whoever resumed a game that is started again waits for its record.
    if !(on || was.is_some() || is_again()) {
        plan.env_unset.push(suspend::SCOPE_ENV.into());
        return Ok(None);
    }
    let off = (!on).then(|| "Suspending games is turned off.".to_string());
    let refused = off.filter(|_| was.is_none()).or_else(|| {
        // As asked for, not as the plan has it: see `bar::count_frames`.
        let requested = |name: &str| {
            let own = || paths.var(name).map(str::to_string);
            recipe.launch.env.get(name).cloned().or_else(own)
        };
        suspend::refusal(
            game_dir,
            &recipe.launch.executable,
            options.steam_integration,
            recipe.launch.suspend_problem.as_deref(),
            requested,
        )
    });
    let mut not_kept = None;
    let mut room = None;
    let native = crate::bar::may_be_native(recipe, game_dir);
    // What a wrapper starts may still be Wine; a program that is none of Windows' is not.
    let is_linux = native
        && !recipe
            .launch
            .executable
            .to_ascii_lowercase()
            .ends_with(".exe");
    if is_linux && back.is_none() {
        if settings::suspend_over_restart(paths.config_dir()).unwrap_or(false) {
            not_kept = Some(restart::NOT_LINUX.to_string());
        }
    // Steam and Epic start theirs themselves.
    } else if refused.is_none() && recipe.launch.other_launcher().is_none() {
        let get = |name: &str| match plan.is_unset(name) {
            true => None,
            false => plan.get(name).or_else(|| paths.var(name)),
        };
        match Wanted::of(paths, game_dir, runtime, back, get) {
            Ok(wanted) => room = wanted,
            Err(error) => {
                eprintln!("-- this game will not outlast a restart: {error:#}");
                not_kept = Some(format!("{error:#}"));
            }
        }
    }
    let refused = refused.or_else(|| {
        let why = suspend::session_problem(paths, room.is_some())?;
        // On other desktops than Plasma that is the reason.
        Some(
            format!("{why} {}", not_kept.as_deref().unwrap_or_default())
                .trim_end()
                .to_string(),
        )
    });
    if let Some(was) = &was {
        // Never the game as always: it would have newer progress than what waits.
        let why = refused.as_ref().or(not_kept.as_ref());
        if why.is_some() || room.is_none() {
            let why = why.map_or("This launch cannot bring it back.", String::as_str);
            bail!(restart::not_yet_text(was, why));
        }
    }
    let begun = Launch::begin(
        Games::of(paths),
        Details {
            product_id: recipe.title.product_id.clone(),
            name: recipe.title.name.clone(),
            prefix: prefix.join("pfx"),
            player,
            native,
            refused: refused.clone(),
            room: room.filter(|_| refused.is_none()),
        },
    );
    if let Some(was) = &was {
        let why = match &begun {
            Ok(launch) if launch.can_outlast_a_restart() && launch.scope().is_some() => None,
            Ok(launch) => launch.record().and_then(|record| record.refused),
            Err(error) => Some(format!("{error:#}.")),
        };
        let has_begun = begun.as_ref().is_ok_and(Launch::can_outlast_a_restart);
        if why.is_some() || !has_begun {
            Games::of(paths).put_back(was)?;
            let why = why.unwrap_or_else(|| "Its private room could not be made.".into());
            bail!(restart::not_yet_text(was, &why));
        }
    }
    let launch = begun
        .map_err(|e| eprintln!("-- this game cannot be suspended: {e:#}"))
        .ok();
    match launch.as_ref().and_then(Launch::scope) {
        Some(scope) => {
            plan.env_set.insert(suspend::SCOPE_ENV.into(), scope);
        }
        None => plan.env_unset.push(suspend::SCOPE_ENV.into()),
    }
    if let Some(launch) = &launch {
        if launch.can_outlast_a_restart() {
            // Of a real 32-bit process nothing can be kept, and a 64-bit game may
            // start one too. Wine can run the same programs in 64-bit ones.
            for (name, value) in [(WOW64_ENV, "1"), restart::TIMES_ENV] {
                if plan.get(name).is_none() && paths.var(name).is_none() {
                    plan.env_set.insert(name.into(), value.into());
                }
            }
            plan.env_set.insert(restart::WINDOWS_ENV.into(), "1".into());
            for (name, value) in was.iter().flat_map(|_| restart::AS_IT_WAS) {
                plan.env_set.insert(name.into(), value.into());
            }
        } else if let Some(why) = not_kept {
            launch.is_not_kept(why);
        }
    }
    Ok(launch.map(Arc::new))
}

/// Have the player warned before a shutdown. Does not wait: the login's systemd may
/// take seconds to answer, and the game may be wanted back meanwhile.
fn guard() {
    std::thread::spawn(|| {
        if let Err(error) = shutdown_guard::start() {
            eprintln!("-- you are not warned before a shutdown: {error}");
        }
    });
}

/// What a launch holds only while its game runs, and lets go of while the game
/// is suspended.
pub struct Holds<'a> {
    pub awake: &'a Mutex<Option<KeepAwake>>,
    pub why: &'a str,
    pub presence: Option<&'a Presence>,
    pub bar: Option<&'a Session>,
    /// Asks the game to close.
    pub close: &'a (dyn Fn() -> Option<Asking> + Sync),
}

impl Holds<'_> {
    fn follow(&self, launch: &Launch, stop: UnixStream) {
        let full = |held: &[Game]| {
            notify::desktop("Memory is running out", &suspend::full_text(held));
        };
        let frames = || self.bar?.frames();
        // Whoever suspends it, and whether Ferestre's window is open or not. From when it
        // begins: what the game has may take a minute to be written.
        let is_guarded = Arc::new(AtomicBool::new(false));
        let guarded = is_guarded.clone();
        let begins = move || {
            guarded.store(true, Ordering::Relaxed);
            guard();
        };
        let followed = launch.follow(stop, begins, full, frames, self.close, |suspended| {
            let away = launch.record().map_or(0, |record| record.away);
            self.changed(suspended, away);
            if suspended && !is_guarded.swap(false, Ordering::Relaxed) {
                guard();
            }
        });
        if let Err(error) = followed {
            eprintln!("-- this game cannot be suspended: {error:#}");
        }
    }

    /// The game was suspended, or goes on after `away` seconds in all.
    fn changed(&self, suspended: bool, away: u64) {
        if let Some(presence) = self.presence {
            presence.pause(suspended);
        }
        if let Some(bar) = self.bar {
            if suspended {
                bar.suspended();
            } else {
                bar.resumed(away);
            }
        }
        let awake = (!suspended).then(|| keep_awake::hold(self.why));
        *self.awake.lock().unwrap_or_else(|e| e.into_inner()) = awake;
    }

    /// Run the title with `body`, and follow it while it is suspended and
    /// resumed.
    pub fn during<T>(&self, launch: Option<&Launch>, body: impl FnOnce() -> T) -> T {
        let Some((launch, (stop, theirs))) = launch.zip(UnixStream::pair().ok()) else {
            return body();
        };
        std::thread::scope(|scope| {
            scope.spawn(move || self.follow(launch, theirs));
            // Closed on the way out, whatever way that is.
            let _stop = stop;
            let done = body();
            launch.stay_for_its_graphics();
            done
        })
    }
}

/// What the bar's Suspend does.
pub fn from_bar(launch: &Launch) {
    match launch.games().suspend(launch.id(), None, || {}) {
        Ok(Suspended::Yes { .. }) => {
            // Ferestre's window asks about it before it starts another one.
            let is_changing = Paths::from_env().is_ok_and(|paths| next::is_changing(&paths));
            if let Some((held, free)) = launch.games().tight().filter(|_| !is_changing) {
                let text = suspend::tight_text(&held, free, "another game");
                notify::desktop("Not much memory is free", &text);
            }
        }
        Ok(Suspended::GoesOn) => {}
        Err(error) => {
            eprintln!("-- {error:#}");
            let name = launch.record().map_or_else(String::new, |r| r.name);
            notify::desktop(&format!("{name} is not suspended"), &format!("{error:#}."));
        }
    }
}

/// The game could not be resumed. This launch starts it again, once everything that is
/// held for it has been let go of.
#[derive(Debug)]
pub struct StartAgain {
    name: String,
    lost: Lost,
}

impl std::fmt::Display for StartAgain {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(to, "{} could not be resumed. {}", self.name, self.lost)
    }
}

impl std::error::Error for StartAgain {}

static TOLD: OnceLock<Told> = OnceLock::new();

/// Take note of what this launch was told of the one before it, if it starts a game again.
pub fn take_told() {
    if let Some(told) = Told::take() {
        TOLD.get_or_init(|| told);
    }
}

/// The game starts now: if it is started again, tell the player.
pub fn tell_of_start(launch: Option<&Launch>) {
    if let Some(told) = TOLD.get() {
        told.tell();
        // The picture of the one that could not go on waits for this one's window, which
        // it finds only in a scope.
        if launch.and_then(Launch::scope).is_none() {
            Cover::leave();
        }
    }
}

/// Whether this launch starts a game again.
pub fn is_again() -> bool {
    TOLD.get().is_some()
}

/// If that is what became of a launch, become the next one. Returns the error of a
/// launch that starts a game again, in the player's words.
pub fn start_again(error: anyhow::Error) -> Result<ExitCode> {
    if let Some(StartAgain { name, lost }) = error.downcast_ref() {
        // The player may have stopped it while everything was let go of.
        if let Some(signal) = crate::take_no_more_signals() {
            eprintln!("-- stopped before {name} started again");
            Cover::leave();
            return Ok(ExitCode::from(crate::exit_code_from(None, Some(signal))));
        }
        eprintln!(":: starting {name} again");
        let failed = suspend::again::take_our_place(name, lost);
        return Err(failed_again(&Told::new(name, lost), failed.into()));
    }
    match TOLD.get() {
        // Somebody else has just started it.
        Some(told) if error.is::<crate::AlreadyRunning>() => {
            told.tell();
            Ok(ExitCode::SUCCESS)
        }
        Some(told) => Err(failed_again(told, error)),
        None => Err(error),
    }
}

fn failed_again(told: &Told, error: anyhow::Error) -> anyhow::Error {
    let text = told.failed_text(&format!("{error:#}"));
    Cover::leave();
    if std::env::var_os("FERESTRE_LAUNCH_ID").is_none() {
        notify::desktop(&format!("{} did not start again", told.name()), &text);
    }
    error.context(text)
}

/// How the launch ended, if it could be suspended. An end the player asked for
/// is no failure, and one that nobody asked for is told.
pub fn told(how: Option<Ended>, name: &str, code: ExitCode) -> Result<ExitCode> {
    Ok(match how {
        None | Some(Ended::ByItself) => code,
        Some(Ended::Lost(lost)) => bail!(StartAgain {
            name: name.to_string(),
            lost,
        }),
        Some(Ended::ByThePlayer) => ExitCode::SUCCESS,
        Some(Ended::WhileSuspended) => {
            let text = suspend::lost_text(name);
            eprintln!("-- {text}");
            notify::desktop(&format!("{name} has ended"), &text);
            code
        }
        Some(Ended::AfterResume) => {
            let text = suspend::after_resume_text(name);
            eprintln!("-- {text}");
            notify::desktop(&format!("{name} has ended"), &text);
            code
        }
        Some(Ended::WithTheDesktop) => {
            eprintln!("-- {}", suspend::lost_text(name));
            code
        }
        Some(Ended::Kept) => {
            eprintln!("-- {name} is on the disk and goes on when you start it again");
            code
        }
        Some(Ended::NotYet) => {
            let text = suspend::unattended_text(name);
            eprintln!("-- {text}");
            notify::desktop(&format!("{name} is still suspended"), &text);
            code
        }
    })
}

/// The launches there are, once what no `ferestre run` attends has been put
/// right. Says which games were lost.
pub fn games(paths: &Paths) -> Games {
    let games = Games::of(paths);
    for Gone { name, again } in games.tend() {
        match again {
            Some(mut again) => {
                eprintln!("-- {}", again.text());
                if let Err(error) = again.start(paths) {
                    eprintln!("-- {name} was not started: {error}");
                }
            }
            None => eprintln!("-- {}", suspend::gone_text(&name)),
        }
    }
    games
}

/// What this title left on the disk before a restart, unless it is another player's.
fn kept(games: &Games, recipe: &Recipe, prefix: &Path) -> Option<Game> {
    let kept = games.find(&recipe.title.product_id);
    let game = kept.filter(|game| game.state == State::Kept)?;
    let was = game.record.prefix.parent().unwrap_or(&game.record.prefix);
    if was != prefix && was.exists() {
        eprintln!(
            "-- another player suspended {}, and it stays",
            game.record.name
        );
        return None;
    }
    Some(game)
}

/// Before a prefix is made: a kept game has one, on a drive that is not there perhaps. In a
/// new one it would start from nothing.
pub fn check_prefix(paths: &Paths, recipe: &Recipe, prefix: &Path) -> Result<()> {
    if prefix.join("pfx").is_dir() {
        return Ok(());
    }
    match kept(&Games::of(paths), recipe, prefix) {
        Some(game) => bail!(restart::not_yet_text(&game.record, restart::NO_PREFIX)),
        None => Ok(()),
    }
}

/// What this title left on the disk before a restart, if it can go on. If it never can,
/// that is deleted, and the title starts as always. An error says why it cannot yet.
pub fn back(
    paths: &Paths,
    recipe: &Recipe,
    prefix: &Path,
    game_dir: &Path,
    by_steam: bool,
) -> Result<Option<Back>> {
    let games = games(paths);
    let Some(game) = kept(&games, recipe, prefix) else {
        return Ok(None);
    };
    let Record { id, name, .. } = &game.record;
    let back = match restart::not_here(paths, by_steam) {
        Some(why) => Err(NotBack::Later(why.into())),
        None => restart::back(&game.record, prefix, game_dir),
    };
    match back {
        Ok(back) => {
            eprintln!(":: bringing {name} back from the disk…");
            Ok(Some(back))
        }
        Err(NotBack::Later(why)) => bail!(restart::not_yet_text(&game.record, &why)),
        Err(NotBack::Never(lost)) => {
            games.end(id)?;
            // Said as the game starts.
            TOLD.get_or_init(|| Told::new(name, &lost));
            Ok(None)
        }
    }
}

/// The launch was to bring its game back, and that is over. If it did not come back, this
/// launch starts it again, or says why it cannot come back yet: it is kept as it `was` then.
pub fn came_back(launch: &Launch, was: &Record, is_stopped: bool) -> Result<()> {
    let Some(record) = launch.record() else {
        return Ok(());
    };
    if is_stopped {
        // Before it had come back, perhaps.
        return match record.has_room() {
            true => Ok(()),
            false => launch.games().put_back(was),
        };
    }
    let back = restart::did_not_come_back(&record);
    if back.is_some() {
        // What was made for it may still be there, if whoever made it was killed.
        launch.end_rest(std::time::Duration::ZERO);
    }
    match back {
        None => Ok(()),
        Some(NotBack::Later(why)) => {
            launch.games().put_back(was)?;
            bail!(restart::not_yet_text(was, &why));
        }
        Some(NotBack::Never(lost)) => bail!(StartAgain {
            name: record.name,
            lost
        }),
    }
}

/// Say that little memory is left for a game about to start, because of the
/// suspended ones. The window asks about it before it starts one.
pub fn warn_of_little_room(games: &Games, name: &str) {
    if std::env::var_os("FERESTRE_LAUNCH_ID").is_some() {
        return;
    }
    let Some((held, free)) = games.tight() else {
        return;
    };
    let text = suspend::tight_text(&held, free, name);
    eprintln!("-- {text}");
    notify::desktop("Not much memory is free", &text);
}

/// The product ID of `title`, if it is not one already.
fn product_of(cli: &crate::Cli, paths: &Paths, title: &str) -> String {
    crate::recipes_from(cli, paths)
        .ok()
        .and_then(|(_, recipes)| {
            let recipe = recipes.into_iter().find(|r| r.matches(title))?;
            Some(recipe.title.product_id)
        })
        .unwrap_or_else(|| title.to_string())
}

/// The launch of `title`: a product ID, or a recipe's slug or name.
fn launch_of(cli: &crate::Cli, paths: &Paths, games: &Games, title: &str) -> Result<Game> {
    launch_by(paths, games, &product_of(cli, paths, title), title)
}

fn launch_by(paths: &Paths, games: &Games, id: &str, title: &str) -> Result<Game> {
    if let Some(game) = games.find(id) {
        return Ok(game);
    }
    if !settings::suspend_games(paths.config_dir())? {
        bail!(
            "Suspending games is off. Turn on \"Suspend games\" in Ferestre's settings, then \
             start the game again"
        );
    }
    bail!("{title} is not running, or was started before suspending games was turned on")
}

/// Where the memory of a suspended game is, and why it is not in a file.
fn memory_texts(record: &Record) -> Vec<String> {
    // With memory only there is one reason for all of it.
    let because = |why| record.in_memory.is_none().then_some(why?);
    let mut texts = record.memory_texts();
    if let Some(why) = because(record.memory_stays_because()) {
        texts.push(format!("none of its memory went to the folder: {why}"));
    }
    texts.extend(record.graphics_text().map(|text| {
        match because(record.graphics_stay_because()) {
            Some(why) => format!("{text}: {why}"),
            None => text,
        }
    }));
    texts
}

pub fn cmd_suspend(cli: &crate::Cli, title: &str) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let games = games(&paths);
    let game = launch_of(cli, &paths, &games, title)?;
    let name = &game.record.name;
    eprintln!(":: suspending {name}…");
    let done = games.suspend(&game.record.id, None, || {
        eprintln!(":: {name} is suspended. Moving its memory out of the way…");
    })?;
    suspend::cover::let_it_go();
    let record = games.get(&game.record.id).map(|game| game.record);
    for text in record.as_ref().map(memory_texts).unwrap_or_default() {
        eprintln!(":: {text}");
    }
    let in_memory = record.as_ref().and_then(|record| record.in_memory.clone());
    if let Some(why) = &in_memory {
        eprintln!(":: nothing of it was written to a disk: {why}");
    }
    // A second time little is freed: what it did not use stayed out.
    let memory = match done {
        Suspended::GoesOn => {
            eprintln!(":: {name} was resumed, and goes on");
            return Ok(ExitCode::SUCCESS);
        }
        Suspended::Yes { moved: 0, .. } if in_memory.is_some() => ": it stays in memory".into(),
        Suspended::Yes { moved: 0, .. } => {
            ": none of its memory could be moved, so it stays in use".to_string()
        }
        Suspended::Yes { freed, .. } if freed < 100 << 20 => String::new(),
        Suspended::Yes { freed, .. } => format!(": about {} MB more is free", freed >> 20),
    };
    let lasts = match record.as_ref().and_then(|record| record.kept.as_ref()) {
        Some(kept) => kept.text(),
        None => "The game is lost at a restart, shutdown or sign-out.".into(),
    };
    eprintln!(
        ":: done{memory}. {lasts} Ferestre's window can be closed meanwhile. To go on: \
         ferestre resume {}",
        game.record.product_id
    );
    if let Some((held, free)) = games.tight() {
        eprintln!("-- {}", suspend::tight_text(&held, free, "another game"));
    }
    Ok(ExitCode::SUCCESS)
}

pub fn cmd_resume(cli: &crate::Cli, title: &str, start_again: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    // Before the others are looked after: one that is lost is started again here.
    let id = product_of(cli, &paths, title);
    let lost = Games::of(&paths).lost(&id);
    let (games, game) = match lost {
        Some(game) => (Games::of(&paths), game),
        None => {
            let games = games(&paths);
            let game = launch_by(&paths, &games, &id, title)?;
            (games, game)
        }
    };
    // Somebody may have just begun to suspend it, which only the lock tells.
    if game.state == State::Kept {
        bail!(
            "{} waits on the disk since the last restart. Start it to go on: ferestre run {}",
            game.record.name,
            game.record.product_id
        );
    }
    let is_suspended = game.state == State::Suspended || game.is_moving();
    if !is_suspended && game.state != State::Gone && !games.finish_suspend(&game.record.id)? {
        bail!("{} is not suspended", game.record.name);
    }
    let done = if start_again {
        games.drop_and_start(&game.record, &paths)
    } else {
        eprintln!(":: bringing the memory of {} back…", game.record.name);
        games.resume_or_start(&game.record, &paths)
    };
    let done = done.with_context(|| {
        format!(
            "Try again later, or start it again without what was saved, which loses its \
             progress since its last save: ferestre resume --start-again {}",
            game.record.product_id
        )
    })?;
    match done {
        Resumed::GoesOn => eprintln!(":: {} goes on", game.record.name),
        Resumed::Again(again) if again.is_back => {
            eprintln!("-- {}", again.text());
        }
        Resumed::Again(again) => bail!(
            "{} could not be resumed, and did not start again",
            again.name
        ),
    }
    suspend::cover::let_it_go();
    Ok(ExitCode::SUCCESS)
}

pub fn cmd_end(cli: &crate::Cli, title: &str, without_saving: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let games = games(&paths);
    let game = launch_of(cli, &paths, &games, title)?;
    let record = &game.record;
    if game.state == State::Kept && !without_saving {
        bail!(
            "{} waits on the disk since the last restart. Start it to save and close it, or \
             delete it: ferestre end --without-saving {}",
            record.name,
            record.product_id
        );
    }
    if without_saving {
        games.end(&record.id)?;
        eprintln!(":: {} has ended", record.name);
        return Ok(ExitCode::SUCCESS);
    }
    if game.state == State::Suspended {
        games.resume_to_close(&record.id)?;
    }
    record.ask_to_close().with_context(|| {
        format!(
            "Close {} itself, or end it without saving: ferestre end --without-saving {}",
            record.name, record.product_id
        )
    })?;
    eprintln!(":: asked {} to close", record.name);
    Ok(ExitCode::SUCCESS)
}

pub fn cmd_suspended(cli: &crate::Cli) -> Result<ExitCode> {
    let games = games(&Paths::from_env()?);
    let mut all = games.suspended();
    all.extend(games.kept());
    // From here on it only prints, and ends as others do once nobody reads that: `| head`.
    // Safety: it only puts the default back.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    if cli.json {
        let rows: Vec<_> = all
            .iter()
            .map(|game| {
                json!({
                    "product_id": game.record.product_id,
                    "name": game.record.name,
                    "suspended_at": game.record.suspended_at,
                    "memory": game.record.memory,
                    "memory_stays": game.record.left().map(|left| left.stays),
                    "memory_swapped": game.record.left().map(|left| left.swapped),
                    "graphics_memory": game.record.graphics,
                    "on_disk_since_restart": game.state == State::Kept,
                    "kept": game.record.kept,
                    "in_memory": game.record.in_memory,
                })
            })
            .collect();
        crate::print_json(&json!({"schema": crate::JSON_SCHEMA, "suspended": rows}));
        return Ok(ExitCode::SUCCESS);
    }
    if all.is_empty() {
        println!("No game is suspended.");
    }
    for game in all {
        let since = game.record.suspended_at.map_or(0, suspend::seconds_since);
        // One that waits on the disk has no memory any more.
        let memory = match game.state {
            State::Kept => Vec::new(),
            _ => memory_texts(&game.record),
        };
        println!(
            "{}  {}  suspended for {}{}",
            game.record.product_id,
            game.record.name,
            suspend::time_text(since),
            memory
                .iter()
                .map(|text| format!(", {text}"))
                .collect::<String>()
        );
        if game.state == State::Kept {
            println!("    {}", restart::outlook(&game.record));
        } else if let Some(kept) = &game.record.kept {
            println!("    {}", kept.text());
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Show where suspended games go, or set it: `ram`, `disk`, `default` or a folder.
pub fn cmd_suspend_to(cli: &crate::Cli, to: Option<&str>) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let places = Places::of(&paths);
    match to {
        None => {}
        Some("ram") => places.allow_disk(false)?,
        Some("disk") => places.allow_disk(true)?,
        Some("default") => places.forget_choice(false)?,
        Some(folder) => drop(places.choose(Path::new(folder))?),
    }
    let place = places.find();
    let nvme = places.nvme();
    let own = settings::suspend_to(paths.config_dir()).unwrap_or_default();
    if cli.json {
        let folder = |it: &Folder| {
            json!({
                "folder": it.path, "drive": it.drive.name(), "free": it.free,
                "direct_io": it.direct,
            })
        };
        crate::print_json(&json!({
            "schema": crate::JSON_SCHEMA,
            "to": if place.folder().is_some() { "disk" } else { "ram" },
            "chosen": own.disk.is_some() || own.folder.is_some(),
            "place": match &place { Place::Disk(it) => Some(folder(it)), Place::Memory(_) => None },
            "in_memory_because": place.in_memory_because(),
            "warning": place.warning(),
            "nvme": nvme.iter().map(folder).collect::<Vec<_>>(),
        }));
        return Ok(ExitCode::SUCCESS);
    }
    match &place {
        Place::Disk(it) => println!(
            "Suspended games go to {}\n  {}",
            it.path.display(),
            it.text()
        ),
        Place::Memory(_) => println!(
            "Suspended games stay in memory: {}",
            place.in_memory_because().unwrap_or_default()
        ),
    }
    if let Some(warning) = place.warning().filter(|_| !place.is_fallback()) {
        println!("  {warning}");
    }
    println!("  Memory: {}", suspend::memory_goes_to(&paths, &place).0);
    println!(
        "  Graphics memory: {}",
        suspend::graphics_go_to(&paths, &place).0
    );
    for it in nvme
        .iter()
        .filter(|it| Some(it.path.as_path()) != place.folder())
    {
        println!("Also possible: {}\n  {}", it.path.display(), it.text());
    }
    Ok(ExitCode::SUCCESS)
}

/// `ferestre shutdown-guard`: become it. It is a part of the window's program,
/// for the window that it shows.
pub fn cmd_shutdown_guard() -> Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    if let Some((missing, hint)) = crate::desktop::window_problem() {
        bail!("{} missing. {hint}", missing.join(", "));
    }
    let window = std::env::current_exe()?.with_file_name("ferestre-gui");
    let error = std::process::Command::new(&window)
        .arg(shutdown_guard::ARGUMENT)
        .exec();
    Err(error).with_context(|| format!("starting {}", window.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_is_shown_as_playing_a_suspended_game() {
        let presence = Presence::inert();
        let awake = Mutex::new(None);
        let holds = Holds {
            awake: &awake,
            why: "Playing",
            presence: Some(&presence),
            bar: None,
            close: &|| None,
        };
        holds.changed(true, 0);
        assert!(presence.is_paused());
    }
}
