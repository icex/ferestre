//! Suspending games: what a launch does about it, and `ferestre suspend`,
//! `resume`, `end` and `suspended`. The work is `ferestre_core::suspend`'s.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use ferestre_core::bar::launch::Session;
use ferestre_core::keep_awake::{self, KeepAwake};
use ferestre_core::launch;
use ferestre_core::notify;
use ferestre_core::paths::Paths;
use ferestre_core::recipe::Recipe;
use ferestre_core::settings;
use ferestre_core::suspend::{self, Details, Ended, Game, Games, Launch, State, Suspended};
use serde_json::json;

use crate::presence::Presence;

/// Record the launch, if games may be suspended, and have the game started in
/// a scope of its own. Never stands in the way of a launch.
pub fn begin(
    plan: &mut launch::Plan,
    paths: &Paths,
    options: &launch::Options,
    recipe: &Recipe,
    prefix: &Path,
    game_dir: &Path,
    player: Option<String>,
) -> Option<Arc<Launch>> {
    // Never another launch's.
    plan.env_set.remove(suspend::SCOPE_ENV);
    plan.env_unset.retain(|name| name != suspend::SCOPE_ENV);
    let on = settings::suspend_games(paths.config_dir()).unwrap_or_else(|e| {
        eprintln!("-- games cannot be suspended: {e:#}");
        false
    });
    let launch = on
        .then(|| {
            // As asked for, not as the plan has it: see `bar::count_frames`.
            let requested = |name: &str| {
                let own = || paths.var(name).map(str::to_string);
                recipe.launch.env.get(name).cloned().or_else(own)
            };
            let refused = suspend::desktop_problem(paths).map(str::to_string);
            let refused = refused.or_else(|| {
                suspend::refusal(
                    game_dir,
                    &recipe.launch.executable,
                    options.steam_integration,
                    recipe.launch.suspend_problem.as_deref(),
                    requested,
                )
            });
            Launch::begin(
                Games::of(paths),
                Details {
                    product_id: recipe.title.product_id.clone(),
                    name: recipe.title.name.clone(),
                    prefix: prefix.join("pfx"),
                    player,
                    refused,
                },
            )
            .map_err(|e| eprintln!("-- this game cannot be suspended: {e:#}"))
            .ok()
        })
        .flatten();
    match launch.as_ref().and_then(Launch::scope) {
        Some(scope) => {
            plan.env_set.insert(suspend::SCOPE_ENV.into(), scope);
        }
        None => plan.env_unset.push(suspend::SCOPE_ENV.into()),
    }
    launch.map(Arc::new)
}

/// What a launch holds only while its game runs, and lets go of while the game
/// is suspended.
pub struct Holds<'a> {
    pub awake: &'a Mutex<Option<KeepAwake>>,
    pub why: &'a str,
    pub presence: Option<&'a Presence>,
    pub bar: Option<&'a Session>,
}

impl Holds<'_> {
    fn follow(&self, launch: &Launch, stop: UnixStream) {
        let followed = launch.follow(stop, |suspended| {
            let away = launch.record().map_or(0, |record| record.away);
            self.changed(suspended, away);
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
            body()
        })
    }
}

/// What the bar's Suspend does.
pub fn from_bar(launch: &Launch) {
    if let Err(error) = launch.games().suspend(launch.id(), None, || {}) {
        eprintln!("-- {error:#}");
        let name = launch.record().map_or_else(String::new, |r| r.name);
        notify::desktop(&format!("{name} is not suspended"), &format!("{error:#}."));
    }
}

/// How the launch ended, if it could be suspended. An end the player asked for
/// is no failure, and one that nobody asked for is told.
pub fn told(how: Option<Ended>, name: &str, code: ExitCode) -> Result<ExitCode> {
    Ok(match how {
        None | Some(Ended::ByItself) => code,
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
    for name in games.tend() {
        eprintln!("-- {}", suspend::gone_text(&name));
    }
    games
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
    let held: Vec<_> = held.iter().map(|game| game.record.name.as_str()).collect();
    let text = format!(
        "{:.1} GB of memory is free for {name}, with {} suspended. A suspended game is lost if \
         memory runs out.",
        free as f64 / (1u64 << 30) as f64,
        held.join(" and ")
    );
    eprintln!("-- {text}");
    notify::desktop("Not much memory is free", &text);
}

/// The launch of `title`: a product ID, or a recipe's slug or name.
fn launch_of(cli: &crate::Cli, paths: &Paths, games: &Games, title: &str) -> Result<Game> {
    let id = crate::recipes_from(cli, paths)
        .ok()
        .and_then(|(_, recipes)| {
            let recipe = recipes.into_iter().find(|r| r.matches(title))?;
            Some(recipe.title.product_id)
        })
        .unwrap_or_else(|| title.to_string());
    if let Some(game) = games.find(&id) {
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

pub fn cmd_suspend(cli: &crate::Cli, title: &str) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let games = games(&paths);
    let game = launch_of(cli, &paths, &games, title)?;
    let name = &game.record.name;
    let done = games.suspend(&game.record.id, None, || {
        eprintln!(":: {name} is suspended. Moving its memory out of the way…");
    })?;
    // A second time little is freed: what it did not use stayed out.
    let memory = match done {
        Suspended::GoesOn => {
            eprintln!(":: {name} was resumed, and goes on");
            return Ok(ExitCode::SUCCESS);
        }
        Suspended::Yes { moved: 0, .. } => {
            ": none of its memory could be moved, so it stays in use".to_string()
        }
        Suspended::Yes { freed, .. } if freed < 100 << 20 => String::new(),
        Suspended::Yes { freed, .. } => format!(": about {} MB more is free", freed >> 20),
    };
    eprintln!(
        ":: done{memory}. The game is lost at a restart, shutdown or sign-out, and when \
         Ferestre's window is closed. To go on: ferestre resume {}",
        game.record.product_id
    );
    Ok(ExitCode::SUCCESS)
}

pub fn cmd_resume(cli: &crate::Cli, title: &str) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let games = games(&paths);
    let game = launch_of(cli, &paths, &games, title)?;
    if game.state != State::Suspended {
        bail!("{} is not suspended", game.record.name);
    }
    games.resume(&game.record.id)?;
    eprintln!(":: {} goes on", game.record.name);
    Ok(ExitCode::SUCCESS)
}

pub fn cmd_end(cli: &crate::Cli, title: &str, without_saving: bool) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let games = games(&paths);
    let game = launch_of(cli, &paths, &games, title)?;
    let record = &game.record;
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
    let all = games.suspended();
    if cli.json {
        let rows: Vec<_> = all
            .iter()
            .map(|game| {
                json!({
                    "product_id": game.record.product_id,
                    "name": game.record.name,
                    "suspended_at": game.record.suspended_at,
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
        println!(
            "{}  {}  suspended for {}",
            game.record.product_id,
            game.record.name,
            suspend::time_text(since)
        );
    }
    Ok(ExitCode::SUCCESS)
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
        };
        holds.changed(true, 0);
        assert!(presence.is_paused());
    }
}
