//! A game's saves and Xbox's cloud: what a launch does about them, and
//! `ferestre saves`. What is decided is in `ferestre_core::cloud_saves`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use clap::Subcommand;
use ferestre_core::accounts::{self, Profiles, Selection};
use ferestre_core::cloud_saves::backup::{Backup, Side, Why};
use ferestre_core::cloud_saves::client::{self, Client, Cloud, Failure};
use ferestre_core::cloud_saves::events::{self, Asked, Event, Question};
use ferestre_core::cloud_saves::identity::{self, Config, LeftOut, Saves};
use ferestre_core::cloud_saves::state::{self, Mode, Settings};
use ferestre_core::cloud_saves::sync::{Answer, Before, How, Session, Site};
use ferestre_core::cloud_saves::wgs::{self, Placing};
use ferestre_core::keep_awake;
use ferestre_core::launch;
use ferestre_core::notify;
use ferestre_core::paths::Paths;
use ferestre_core::presence;
use ferestre_core::recipe::Recipe;
use ferestre_core::running;
use ferestre_core::suspend::{self, Ended, Games};
use ferestre_core::wine_tools;
use serde_json::json;

use crate::{
    install, prepare_launch, print_json, session_ended, unix_seconds, usage, Cli, LaunchRequest,
    LockMode, PreparedLaunch, TitleLock, JSON_SCHEMA, LEFTOVER_WAIT, WINDOW_LAUNCH_TAG,
};

/// Moves the saves of a prefix elsewhere, for the runtime's own tests. What is
/// there is not what this syncs.
const OTHER_ROOT: &str = "XGR_WGS_ROOT";

#[derive(Subcommand, Debug)]
pub enum SavesCmd {
    /// List a game's saves in Xbox's cloud. Changes nothing, there or here.
    Look { title: String },
    /// Download a game's saves from Xbox's cloud into a new folder. Changes
    /// nothing there, and nothing of the game's own saves.
    Copy {
        title: String,
        #[arg(long, value_name = "DIR")]
        into: PathBuf,
    },
    /// Whether a game's saves are synced, and when they last were.
    Status { title: String },
    /// Sync a game's saves now. If both sides have changed it asks, with exit
    /// status 6.
    Sync {
        title: String,
        #[command(flatten)]
        answer: Answered,
    },
    /// Turn syncing on or off for the Player account. `download` never uploads.
    Mode {
        #[arg(value_name = "off|download|sync")]
        mode: Option<String>,
        /// Only for this game: `off`, or `sync` to do as for the others.
        #[arg(long = "for", value_name = "TITLE")]
        game: Option<String>,
    },
    /// List the copies of a game's saves that were made before a change.
    Backups { title: String },
    /// Put one of them back. The saves that are there are copied first.
    Restore { title: String, number: u32 },
}

/// The answer to a question about the saves.
#[derive(clap::Args, Clone, Debug, Default)]
pub struct Answered {
    /// The answer to a question about the saves: use-pc, use-cloud, mine, or
    /// skip to play once without syncing.
    #[arg(long, value_name = "ANSWER")]
    saves: Option<String>,
    /// The token of that question. The answer counts only for those two saves.
    #[arg(long, value_name = "TOKEN")]
    saves_token: Option<String>,
}

impl Answered {
    pub fn parse(&self) -> Result<Option<(Answer, String)>> {
        let Some(text) = &self.saves else {
            return match self.saves_token {
                Some(_) => Err(usage("--saves-token goes with --saves")),
                None => Ok(None),
            };
        };
        let Some(answer) = Answer::parse(text) else {
            return Err(usage("--saves takes use-pc, use-cloud, mine or skip"));
        };
        let token = self.saves_token.clone().unwrap_or_default();
        if answer != Answer::Skip && !state::is_hash(&token) {
            return Err(usage(
                "this answer needs the --saves-token of the question, so that it cannot be taken \
                 for another one",
            ));
        }
        Ok(Some((answer, token)))
    }
}

/// Whether Ferestre's window started this, and shows what it says.
fn is_from_window() -> bool {
    std::env::var_os(WINDOW_LAUNCH_TAG).is_some()
}

/// Errors are ignored: whoever read this may have gone, and a game must not
/// stop because of it.
fn say(text: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{text}");
}

/// Says how a sync goes, to the window or to people.
struct Teller<'a> {
    name: &'a str,
    is_transfer_told: bool,
    /// No game starts after it.
    is_sync_only: bool,
}

impl<'a> Teller<'a> {
    fn new(name: &'a str) -> Self {
        Self {
            name,
            is_transfer_told: false,
            is_sync_only: false,
        }
    }

    fn tell(&mut self, event: Event) {
        if let Event::Ask(asked) = &event {
            // Nobody was there to answer, so the game starts.
            return self.notify(asked.question);
        }
        if is_from_window() {
            return say(&events::relay_line(&event));
        }
        let is_transfer = matches!(event, Event::Downloading { .. } | Event::Uploading { .. });
        if is_transfer && std::mem::replace(&mut self.is_transfer_told, true) {
            return;
        }
        match event {
            Event::Checking { .. } => say(":: comparing the saves with the Xbox cloud"),
            Event::Downloading { total, .. } => {
                say(&format!(
                    ":: downloading {} of saves",
                    events::size_text(total)
                ));
            }
            Event::Uploading { total, .. } => {
                say(&format!(
                    ":: uploading {} of saves",
                    events::size_text(total)
                ));
            }
            Event::Synced { .. } => say(":: the saves are the same here and in the Xbox cloud"),
            Event::Local { why } if self.is_sync_only => {
                say(&format!("-- {}", events::sync_text(why)));
            }
            Event::Local { why } => say(&format!("-- {}", events::text(why))),
            Event::Waiting { why } => say(&format!("-- {}", events::waiting_text(why))),
            Event::Ask(_) => {}
        }
    }

    fn notify(&self, question: Question) {
        let name = self.name;
        let (summary, text) = match question {
            Question::Choose => (
                format!("{name} has two different saves"),
                "Open Ferestre to choose one.",
            ),
            Question::Owner => (
                format!("The saves of {name} are not synced yet"),
                "Play it from Ferestre's window once to say whose they are.",
            ),
            Question::Elsewhere => (
                format!("{name} is open on another device"),
                "Its save was not compared with Xbox.",
            ),
            Question::NoLocal => (
                format!("The save of {name} could not be downloaded"),
                "There is none on this PC, so the game starts from the beginning.",
            ),
            Question::Damaged => (
                format!("The save of {name} on this PC is damaged"),
                "Open Ferestre to use the one from the Xbox cloud.",
            ),
        };
        say(&format!("-- {summary}. {text}"));
        if is_from_window() {
            say(&events::relay_line(&Event::Waiting { why: "question" }));
        } else {
            notify::desktop(&summary, text);
        }
    }
}

/// A time as the clock on the wall shows it.
fn time_text(seconds: u64) -> String {
    let Ok(seconds) = libc::time_t::try_from(seconds) else {
        return "time not known".into();
    };
    // Safety: it only fills in `time`, which is a plain struct.
    let time = unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&seconds, &mut time).is_null() {
            return "time not known".into();
        }
        time
    };
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min
    )
}

/// Ask, and say what to do in a terminal.
fn ask(asked: Asked, name: &str, command: &str) -> ExitCode {
    let question = asked.question;
    let token = asked.token.clone();
    let side = |side: Option<events::Side>| match side {
        None => "no save".to_string(),
        Some(side) => {
            let time = side.time.map_or("time not known".into(), time_text);
            format!("{time}, {}", events::size_text(side.size))
        }
    };
    let (here, there) = (side(asked.here), side(asked.there));
    if is_from_window() {
        say(&events::relay_line(&Event::Ask(asked)));
        return ExitCode::from(events::EXIT_ASKED);
    }
    let with =
        |answer: &str| format!("     ferestre {command} --saves {answer} --saves-token {token}");
    say(&match question {
        Question::Choose => format!(
            "?? {name} was saved on this PC and somewhere else.\n   This PC: {here}. Xbox cloud: \
             {there}\n   A copy of the one that is not used is kept. Choose with:\n{}\n{}",
            with("use-pc"),
            with("use-cloud")
        ),
        Question::Owner => format!(
            "?? Ferestre cannot tell which account the saves on this PC belong to. To upload them \
             for the Player account:\n{}",
            with("mine")
        ),
        Question::Elsewhere => format!(
            "?? {name} is open on another device and has not finished syncing. Close the game \
             there first"
        ),
        Question::NoLocal => format!(
            "?? There is no save of {name} on this PC, and the Xbox cloud could not be read"
        ),
        Question::Damaged => format!(
            "?? The save on this PC is damaged. To use the one from the Xbox cloud ({there}):\n{}",
            with("use-cloud")
        ),
    });
    ExitCode::from(events::EXIT_ASKED)
}

/// One game's saves, and who can sync them.
struct Game {
    name: String,
    site: Site,
    program: PathBuf,
    /// The Player's profile.
    player: String,
    game_dir: PathBuf,
}

/// Why there is nothing to sync.
enum Without {
    /// The player has not turned it on.
    Off,
    LeftOut(LeftOut),
    /// One of the reasons of `events`.
    Because(&'static str),
}

/// What a game's saves are found by.
struct Found<'a> {
    paths: &'a Paths,
    recipe: &'a Recipe,
    program: &'a Path,
    game_dir: &'a Path,
    prefix: &'a Path,
    /// The value that `XGR_XUID` has in a launch.
    xuid: Option<String>,
    has_other_root: bool,
    roles: Option<&'a Selection>,
    profiles: Option<&'a Profiles>,
    /// Not for what only looks.
    is_change: bool,
}

impl Found<'_> {
    /// `mode` overrules the settings, for what only looks.
    fn game(&self, mode: Option<Mode>) -> Result<Game, Without> {
        let because = Without::Because;
        let profiles = self.profiles.ok_or(because("signed-out"))?;
        let player = presence::player(profiles, self.roles).ok_or(because("signed-out"))?;
        let product = &self.recipe.title.product_id;
        let settings = Settings::load(self.paths.config_dir());
        let mode = mode.unwrap_or_else(|| settings.mode_for(&player.id, product));
        if mode == Mode::Off {
            return Err(Without::Off);
        }
        if !client::supported(profiles) {
            return Err(because("no-client"));
        }
        let unknown = Without::LeftOut(LeftOut::Unknown);
        let Some(config) = Config::read(self.game_dir).filter(|_| !self.has_other_root) else {
            return Err(unknown);
        };
        let saves = Saves::find(&config, self.recipe, self.game_dir, self.prefix)
            .map_err(Without::LeftOut)?;
        if !player.signed_in {
            return Err(because("signed-out"));
        }
        let namespace = &player.save_namespace;
        let state_dir = self.paths.state_dir();
        let (dir, backups) = Site::dirs(state_dir, product, namespace, &saves);
        let record = install::load(state_dir, product);
        Ok(Game {
            name: self.recipe.title.name.clone(),
            site: Site {
                product: product.clone(),
                game_version: record.and_then(|record| record.package_version),
                player: namespace.clone(),
                prefix: self.prefix.to_path_buf(),
                turn: state::turn(state_dir, self.prefix, namespace, self.is_change)
                    // No turn that was ever before.
                    .unwrap_or_else(|_| format!("unknown since {}", unix_seconds())),
                family: config.family,
                aumid: config.aumid,
                saves,
                xuid: self.xuid.as_deref().map(identity::parse_xuid),
                mode,
                dir,
                backups,
                now: unix_seconds(),
            },
            program: self.program.to_path_buf(),
            player: player.id.clone(),
            game_dir: self.game_dir.to_path_buf(),
        })
    }
}

impl Game {
    fn client<'a>(&self, cancelled: &'a dyn Fn() -> bool) -> Client<'a> {
        Client {
            program: self.program.clone(),
            player: self.player.clone(),
            game_dir: self.game_dir.clone(),
            scid: self.site.saves.scid,
            family: self.site.family.clone(),
            cancelled,
        }
    }

    fn before(&self, how: &How, can_ask: bool, cancelled: &dyn Fn() -> bool) -> Before {
        let mut teller = Teller::new(&self.name);
        teller.is_sync_only = how.by_hand;
        let client = self.client(cancelled);
        (self.site).before(&client, how, can_ask, &mut |event| teller.tell(event))
    }
}

/// The saves of a game that is launched.
pub struct Launch {
    game: Game,
    session: Option<Session>,
    had_desktop: bool,
}

/// Whether the login is about to end, looked up now and then.
struct LoginEnd {
    had_desktop: bool,
    last: std::cell::Cell<Option<(Instant, bool)>>,
}

impl LoginEnd {
    const EVERY: Duration = Duration::from_secs(1);

    fn new(had_desktop: bool) -> Self {
        Self {
            had_desktop,
            last: std::cell::Cell::new(None),
        }
    }

    fn is_near(&self) -> bool {
        match self.last.get() {
            Some((_, true)) => true,
            Some((at, false)) if at.elapsed() < Self::EVERY => false,
            _ => {
                let is_near = suspend::is_login_ending(self.had_desktop);
                self.last.set(Some((Instant::now(), is_near)));
                is_near
            }
        }
    }
}

/// What a launch goes by.
pub struct Launching<'a> {
    pub paths: &'a Paths,
    pub recipe: &'a Recipe,
    pub dirs: &'a launch::Dirs,
    pub plan: &'a launch::Plan,
    pub game_dir: &'a Path,
    pub prefix: &'a Path,
    pub roles: Option<&'a Selection>,
}

impl Launch {
    /// None if this game's saves are not synced. Where nobody ever turned that
    /// on, nothing is read, asked or written for it.
    pub fn of(launching: &Launching, profiles: &mut Option<Profiles>) -> Option<Self> {
        let paths = launching.paths;
        if !Settings::are_there(paths.config_dir()) {
            return None;
        }
        let program = launching.dirs.xodus_cli();
        if profiles.is_none() {
            *profiles = accounts::fetch(&program).ok();
        }
        let namespace = profiles.as_ref().and_then(|profiles| {
            presence::player(profiles, launching.roles).map(|it| it.save_namespace.clone())
        });
        // With roles each Player has a prefix of their own.
        let nobody = launching.roles.is_none().then(|| state::NOBODY.to_string());
        if let Some(namespace) = namespace.or(nobody) {
            // Also with syncing off: another Player's saves are in there now.
            if let Err(error) = state::turn(paths.state_dir(), launching.prefix, &namespace, true) {
                eprintln!("-- who plays in this prefix was not written down: {error:#}");
            }
        }
        let found = Found {
            paths,
            recipe: launching.recipe,
            program: &program,
            game_dir: launching.game_dir,
            prefix: launching.prefix,
            xuid: crate::value_at_launch(launching.plan, "XGR_XUID"),
            has_other_root: crate::value_at_launch(launching.plan, OTHER_ROOT).is_some(),
            roles: launching.roles,
            profiles: profiles.as_ref(),
            is_change: true,
        };
        let why = match found.game(None) {
            Ok(game) => {
                return Some(Self {
                    game,
                    session: None,
                    had_desktop: suspend::has_desktop_session(),
                })
            }
            Err(Without::Off) => return None,
            Err(Without::LeftOut(left_out)) => left_out.code(),
            Err(Without::Because(why)) => why,
        };
        Teller::new(&launching.recipe.title.name).tell(Event::Local { why });
        None
    }

    /// Before the start. `Some` ends the launch with this code: the player was
    /// asked something, or has pressed Stop.
    pub fn before(
        &mut self,
        answer: Option<(Answer, String)>,
        stopped: &dyn Fn() -> bool,
    ) -> Option<ExitCode> {
        let pfx = self.game.site.prefix.join("pfx");
        if !session_ended(&pfx, LEFTOVER_WAIT) {
            Teller::new(&self.game.name).tell(Event::Local { why: "in-use" });
            return None;
        }
        let how = How {
            answer,
            by_hand: false,
        };
        match self.game.before(&how, is_from_window(), stopped) {
            Before::Play(session) => {
                self.session = Some(session);
                None
            }
            Before::Ask(asked) => {
                let command = format!("run {}", self.game.site.product);
                Some(ask(asked, &self.game.name, &command))
            }
            // The launch says so itself.
            Before::Stopped => None,
        }
    }

    /// Nothing waits for an upload when the login or the computer ends: it is done
    /// at the next start.
    pub fn after(&self, stopped: &dyn Fn() -> bool) {
        let login = LoginEnd::new(self.had_desktop);
        let stopped = &|| stopped() || login.is_near();
        let mut teller = Teller::new(&self.game.name);
        let pfx = self.game.site.prefix.join("pfx");
        let patience = match login.is_near() {
            true => Duration::from_secs(1),
            false => crate::SESSION_WAIT,
        };
        if !session_ended(&pfx, patience) {
            self.game.site.is_waiting("in-use");
            return teller.tell(Event::Waiting { why: "in-use" });
        }
        // The one of the game went when it was suspended.
        let _awake = keep_awake::hold("Syncing saves");
        let site = Site {
            now: unix_seconds(),
            ..self.game.site.clone()
        };
        let client = self.game.client(stopped);
        site.after(&client, self.session, &mut |event| teller.tell(event));
    }
}

/// Whether a game has ended. One that is suspended, kept or about to be started
/// again has not.
pub fn is_over(how: Option<&Ended>) -> bool {
    match how {
        None => true,
        Some(Ended::ByItself | Ended::ByThePlayer | Ended::WhileSuspended | Ended::AfterResume) => {
            true
        }
        Some(Ended::Lost(_) | Ended::Kept | Ended::NotYet | Ended::WithTheDesktop) => false,
    }
}

/// A game for a command: as a launch would see it, without one.
fn prepared(cli: &Cli, paths: &Paths, title: &str) -> Result<PreparedLaunch> {
    // As a dry run: it only reads. What a runtime lacks for the game does not
    // matter here.
    let request = LaunchRequest {
        dry_run: true,
        force: true,
        steam: false,
    };
    let mut prepared = prepare_launch(cli, paths, title, request)?;
    if prepared.recipe.is_local() || prepared.recipe.launch.other_launcher().is_some() {
        bail!("{} has no Xbox saves", prepared.recipe.title.name);
    }
    if prepared.profiles.is_none() {
        prepared.profiles = Some(accounts::fetch(&prepared.dirs.xodus_cli())?);
    }
    Ok(prepared)
}

fn game_of(
    paths: &Paths,
    prepared: &PreparedLaunch,
    mode: Option<Mode>,
    is_change: bool,
) -> Result<Game, Without> {
    let PreparedLaunch {
        recipe,
        dirs,
        options,
        plan,
        ..
    } = prepared;
    let game_dir = launch::game_dir(recipe, dirs, options);
    Found {
        paths,
        recipe,
        program: &dirs.xodus_cli(),
        game_dir: &game_dir,
        prefix: &launch::prefix_dir(recipe, dirs, options),
        xuid: crate::value_at_launch(plan, "XGR_XUID"),
        has_other_root: crate::value_at_launch(plan, OTHER_ROOT).is_some(),
        roles: prepared.roles.as_ref(),
        profiles: prepared.profiles.as_ref(),
        is_change,
    }
    .game(mode)
}

/// The same, with the reason as an error.
fn game_for(
    paths: &Paths,
    prepared: &PreparedLaunch,
    mode: Option<Mode>,
    is_change: bool,
) -> Result<Game> {
    game_of(paths, prepared, mode, is_change).map_err(|without| match without {
        Without::Off => {
            anyhow::anyhow!("Syncing saves is off. Turn it on with: ferestre saves mode sync")
        }
        Without::LeftOut(left_out) => anyhow::anyhow!(events::text(left_out.code())),
        Without::Because(why) => anyhow::anyhow!(events::text(why)),
    })
}

/// Hold a game's prefix, so that nothing starts in it, and see that nothing
/// runs or is suspended there.
fn hold(paths: &Paths, game: &Game) -> Result<(Option<TitleLock>, std::fs::File)> {
    let prefix = &game.site.prefix;
    let refuse = || {
        let games = Games::of(paths).all();
        // One that waits on the disk since a restart must find every file as
        // it was.
        let is_kept = |it: &ferestre_core::suspend::Game| {
            it.state == ferestre_core::suspend::State::Kept
                && running::same_dir(&it.record.prefix, &prefix.join("pfx"))
        };
        if games.iter().any(is_kept) {
            bail!("{} is suspended. Resume it or end it first.", game.name);
        }
        match wine_tools::refusal(&games, prefix, &game.name) {
            Some(refusal) => bail!("{refusal}"),
            None => Ok(()),
        }
    };
    refuse()?;
    let lock = TitleLock::take(paths, &game.site.product, LockMode::Run)?;
    let claim = running::claim_prefix(prefix)?;
    let claim = claim.with_context(|| format!("{} is starting or running", game.name))?;
    refuse()?;
    ensure!(
        session_ended(&prefix.join("pfx"), LEFTOVER_WAIT),
        "Wine still runs in this game's Wine prefix. Try again in a moment."
    );
    Ok((lock, claim))
}

fn cloud_error(failure: Failure) -> anyhow::Error {
    let why = events::why(&failure.code);
    match why {
        // Its text is about a game that starts.
        "other" | "network" | "timeout" | "stopped" => {
            anyhow::anyhow!("The Xbox cloud could not be read ({})", failure.code)
        }
        why => anyhow::anyhow!("{}", events::text(why)),
    }
}

/// A time of the cloud, in 100 ns steps since 1601.
fn cloud_time(ticks: u64) -> String {
    let seconds = (ticks / 10_000_000).checked_sub(11_644_473_600);
    let seconds = seconds.filter(|it| *it > 0);
    seconds.map_or("time not known".into(), time_text)
}

fn cmd_look(cli: &Cli, paths: &Paths, title: &str) -> Result<()> {
    let prepared = prepared(cli, paths, title)?;
    let game = game_for(paths, &prepared, Some(Mode::Download), false)?;
    let listing = game.client(&|| false).list(false).map_err(cloud_error)?;
    if cli.json {
        let saves = listing.containers.iter().map(|it| {
            json!({"name": it.name, "display_name": it.display_name, "etag": it.etag,
                   "time": it.time, "size": it.size})
        });
        print_json(&json!({
            "schema": JSON_SCHEMA,
            "never_saved": listing.never_saved,
            "saves": saves.collect::<Vec<_>>(),
        }));
        return Ok(());
    }
    if listing.containers.is_empty() {
        println!("The Xbox cloud has no saves of {}", game.name);
    }
    for it in &listing.containers {
        let time = cloud_time(it.time.parse().unwrap_or(0));
        let size = events::size_text(it.size);
        println!("{}  {time}  {size}  {}", it.name, it.etag);
    }
    Ok(())
}

fn cmd_copy(cli: &Cli, paths: &Paths, title: &str, into: &Path) -> Result<()> {
    let prepared = prepared(cli, paths, title)?;
    let game = game_for(paths, &prepared, Some(Mode::Download), false)?;
    let is_new = std::fs::read_dir(into).map_or(true, |mut there| there.next().is_none());
    ensure!(
        is_new,
        "{} is not empty. Name a new folder.",
        into.display()
    );
    let into = std::path::absolute(into)?;
    wgs::make_dir(&into)?;
    let client = game.client(&|| false);
    let listing = client.list(false).map_err(cloud_error)?;
    let fetched = client.fetch(&into.join("snapshot"), None, &mut |_, _| {});
    let content = fetched.map_err(cloud_error)?;
    let xuid = identity::parse_xuid(&listing.owner);
    let leaf = into
        .join("wgs")
        .join(identity::leaf_name(xuid, game.site.saves.scid));
    let now = game.site.now.saturating_mul(10_000_000);
    let now = now.saturating_add(11_644_473_600 * 10_000_000);
    let placing = Placing::plan(&leaf, None, &content.state, &game.site.aumid, now)?;
    placing.write(&|hash| content.file(hash))?;
    placing.commit()?;
    let is_right = wgs::read(&leaf)?
        .whole()
        .is_some_and(|it| it.state.digest() == content.state.digest());
    ensure!(is_right, "The folder that was written is not right");
    let (count, size) = (content.state.containers.len(), content.state.size());
    if cli.json {
        print_json(&json!({"schema": JSON_SCHEMA, "saves": count, "size": size}));
    } else {
        println!(
            "{count} saves, {}, are in {}",
            events::size_text(size),
            into.display()
        );
    }
    Ok(())
}

fn cmd_status(cli: &Cli, paths: &Paths, title: &str) -> Result<()> {
    let prepared = prepared(cli, paths, title)?;
    let (mode, why, synced_at, others_stay) = match game_of(paths, &prepared, None, false) {
        Ok(game) => {
            let status = game.site.status();
            (
                status.mode,
                status.why,
                status.synced_at,
                status.others_stay,
            )
        }
        Err(Without::Off) => (Mode::Off, None, None, false),
        Err(Without::LeftOut(left_out)) => (Mode::Sync, Some(left_out.code()), None, false),
        Err(Without::Because(why)) => (Mode::Sync, Some(why), None, false),
    };
    if cli.json {
        print_json(&json!({
            "schema": JSON_SCHEMA,
            "mode": mode,
            "why": why,
            "synced_at": synced_at,
            "others_stay": others_stay,
        }));
        return Ok(());
    }
    let text = match (mode, why, synced_at) {
        (Mode::Off, ..) => "Saves are not synced with Xbox: that is turned off".to_string(),
        (_, Some(why), _) => events::waiting_text(why).to_string(),
        (_, None, Some(at)) => format!("Saves synced {}", time_text(at)),
        (_, None, None) => "Not synced yet. That happens when you play.".to_string(),
    };
    println!("{text}");
    if let (Some(_), Some(at)) = (why, synced_at) {
        println!("Last synced {}", time_text(at));
    }
    if others_stay {
        println!("Some of this game's saves stay on this PC.");
    }
    Ok(())
}

fn cmd_sync(cli: &Cli, paths: &Paths, title: &str, answer: &Answered) -> Result<ExitCode> {
    let how = How {
        answer: answer.parse()?,
        by_hand: true,
    };
    let prepared = prepared(cli, paths, title)?;
    let game = game_for(paths, &prepared, None, true)?;
    let _held = hold(paths, &game)?;
    let _awake = keep_awake::hold("Syncing saves");
    let forwarding = crate::Forwarding::install()?;
    let stopped = || forwarding.received().is_some();
    Ok(match game.before(&how, true, &stopped) {
        Before::Ask(asked) => {
            let command = format!("saves sync {}", game.site.product);
            ask(asked, &game.name, &command)
        }
        Before::Stopped => {
            say("-- stopped");
            ExitCode::FAILURE
        }
        Before::Play(session) if session.was_compared() => ExitCode::SUCCESS,
        Before::Play(_) => ExitCode::FAILURE,
    })
}

fn cmd_mode(cli: &Cli, paths: &Paths, mode: Option<&str>, game: Option<&str>) -> Result<()> {
    let program = paths.xodus_cli().context("The Xodus client is not there")?;
    let profiles = accounts::fetch(&program)?;
    let roles = accounts::launch_selection(paths.config_dir())?;
    let player = presence::player(&profiles, roles.as_ref());
    let player = player.context("Sign in the Player account first")?;
    let product = match game {
        Some(title) => {
            let (_, recipes) = crate::recipes_from(cli, paths)?;
            let recipe = recipes.into_iter().find(|it| it.matches(title));
            recipe.map_or_else(|| title.to_string(), |it| it.title.product_id)
        }
        None => String::new(),
    };
    if let Some(mode) = mode {
        let Some(mode) = Mode::parse(mode) else {
            return Err(usage("the mode is off, download or sync"));
        };
        ensure!(
            mode == Mode::Off || client::supported(&profiles),
            "{}",
            events::text("no-client")
        );
        match (game, mode) {
            (None, _) => Settings::set_mode(paths.config_dir(), &player.id, mode)?,
            (Some(_), Mode::Download) => return Err(usage("a single game takes off or sync")),
            (Some(_), _) => {
                let on = mode != Mode::Off;
                Settings::set_game(paths.config_dir(), &player.id, &product, on)?;
            }
        }
    }
    let settings = Settings::load(paths.config_dir());
    let mode = match game {
        Some(_) => settings.mode_for(&player.id, &product),
        None => settings.mode(&player.id),
    };
    if cli.json {
        print_json(&json!({"schema": JSON_SCHEMA, "mode": mode}));
    } else {
        println!("{}", mode.as_str());
    }
    Ok(())
}

fn why_text(backup: &Backup) -> &'static str {
    match (backup.why, backup.side) {
        (Why::Download, _) => "before a download",
        (Why::Upload, _) => "before an upload",
        (Why::Choice, Side::Pc) => "this PC, at a choice",
        (Why::Choice, Side::Cloud) => "Xbox cloud, at a choice",
        (Why::Played, _) => "before playing",
        (Why::Restore, _) => "before another one was put back",
    }
}

fn cmd_backups(cli: &Cli, paths: &Paths, title: &str) -> Result<()> {
    let prepared = prepared(cli, paths, title)?;
    let game = game_for(paths, &prepared, Some(Mode::Download), false)?;
    let all = game.site.backups.all();
    if cli.json {
        let rows = all.iter().map(|it| {
            json!({"number": it.number, "why": it.why, "side": it.side, "time": it.time,
                   "size": it.size(), "readable": it.digest.is_some()})
        });
        let rows: Vec<_> = rows.collect();
        print_json(&json!({"schema": JSON_SCHEMA, "backups": rows}));
        return Ok(());
    }
    if all.is_empty() {
        println!("There are no backups of the saves of {}", game.name);
    }
    for it in &all {
        let damaged = if it.digest.is_none() { ", damaged" } else { "" };
        println!(
            "{:>6}  {}  {}  {}{damaged}",
            it.number,
            time_text(it.time),
            events::size_text(it.size()),
            why_text(it)
        );
    }
    Ok(())
}

fn cmd_restore(cli: &Cli, paths: &Paths, title: &str, number: u32) -> Result<()> {
    let prepared = prepared(cli, paths, title)?;
    let game = game_for(paths, &prepared, Some(Mode::Download), true)?;
    let _held = hold(paths, &game)?;
    game.site.restore(number)?;
    say(&format!(
        ":: backup {number} is the save of {} on this PC now",
        game.name
    ));
    Ok(())
}

pub fn cmd(cli: &Cli, command: &SavesCmd) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    match command {
        SavesCmd::Look { title } => cmd_look(cli, &paths, title)?,
        SavesCmd::Copy { title, into } => cmd_copy(cli, &paths, title, into)?,
        SavesCmd::Status { title } => cmd_status(cli, &paths, title)?,
        SavesCmd::Sync { title, answer } => return cmd_sync(cli, &paths, title, answer),
        SavesCmd::Mode { mode, game } => cmd_mode(cli, &paths, mode.as_deref(), game.as_deref())?,
        SavesCmd::Backups { title } => cmd_backups(cli, &paths, title)?,
        SavesCmd::Restore { title, number } => cmd_restore(cli, &paths, title, *number)?,
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_needs_the_token_of_its_question() {
        let parse = |saves: Option<&str>, token: Option<&str>| {
            Answered {
                saves: saves.map(str::to_string),
                saves_token: token.map(str::to_string),
            }
            .parse()
        };
        let token = "a".repeat(64);
        assert_eq!(parse(None, None).unwrap(), None);
        assert_eq!(
            parse(Some("use-pc"), Some(&token)).unwrap(),
            Some((Answer::UsePc, token.clone()))
        );
        assert!(parse(Some("skip"), None).unwrap().is_some());
        for (saves, with) in [
            (Some("use-pc"), None),
            (Some("use-cloud"), Some("a")),
            (Some("mine"), None),
            (Some("yes"), Some(token.as_str())),
            (None, Some(token.as_str())),
        ] {
            assert!(parse(saves, with).is_err(), "{saves:?} {with:?}");
        }
    }

    #[test]
    fn a_game_that_goes_on_or_starts_again_is_not_over() {
        assert!(is_over(None));
        assert!(is_over(Some(&Ended::ByItself)));
        assert!(is_over(Some(&Ended::ByThePlayer)));
        assert!(!is_over(Some(&Ended::Kept)));
        assert!(!is_over(Some(&Ended::NotYet)));
        assert!(!is_over(Some(&Ended::WithTheDesktop)));
    }

    #[test]
    fn a_time_of_the_cloud_is_one_of_people() {
        assert_eq!(cloud_time(0), "time not known");
        assert!(cloud_time(133_700_000_000_000_000).starts_with("2024-"));
    }
}
