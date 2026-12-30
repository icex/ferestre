//! `ferestre wine-config` and `ferestre winetricks`: Wine's settings window and
//! winetricks for the Wine prefix that a game runs in, with the runtime that it
//! runs with. What is decided is in `ferestre_core::wine_tools`.

use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use ferestre_core::client_deps;
use ferestre_core::launch;
use ferestre_core::paths::Paths;
use ferestre_core::recipe::Recipe;
use ferestre_core::running;
use ferestre_core::suspend::Games;
use ferestre_core::wine_tools::{self, Tool};

use crate::*;

/// How long Wine may take to end after a tool has, or before one starts. Its
/// services follow the last program within some seconds.
const WINE_ENDS: Duration = Duration::from_secs(20);
/// How long a window may take that cannot be seen from here: on a desktop with
/// only Wayland there is no asking.
const UNSEEN: Duration = Duration::from_secs(4);
/// How long after `proton run` its program may take to be there.
const COMES: Duration = Duration::from_secs(10);

/// What the window shows on its page. The window may have been closed, which
/// must not end a tool that is open.
fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), ":: {text}");
}

pub fn cmd(cli: &Cli, title: &str, tool: Tool, verbs: &[String]) -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    let (_, recipes) = recipes_from(cli, &paths)?;
    let recipe = recipes.iter().find(|r| r.matches(title));
    if let Some(launcher) = recipe.and_then(|r| r.launch.other_launcher()) {
        bail!(
            "{} starts this game with a Proton and a Wine prefix of its own, which Ferestre \
             leaves alone",
            launcher.name()
        );
    }
    let family = || {
        client_deps::family(
            &client_deps::os_release_path(),
            &client_deps::ostree_marker_path(),
        )
    };
    if tool == Tool::Winetricks {
        let path = std::env::var_os("PATH");
        let mut missing = wine_tools::missing(|name| wine_tools::is_in(path.as_deref(), name));
        if !verbs.is_empty() {
            // It asks nothing then.
            missing.retain(|name| *name != "zenity");
        }
        if !missing.is_empty() {
            bail!("{}", wine_tools::how_to_install(&missing, family()));
        }
    }
    // As a dry run: it only reads. What a runtime lacks for the game does not
    // matter to these.
    let request = LaunchRequest {
        dry_run: true,
        force: true,
        steam: false,
    };
    let prepared = prepare_launch(cli, &paths, title, request)?;
    let (recipe, dirs) = (&prepared.recipe, &prepared.dirs);
    if tool == Tool::Winetricks {
        let loader = Path::new(wine_tools::LOADER_32_BIT);
        if let Some(lacks) = wine_tools::lacks_32_bit(&prepared.runtime.path, loader, family()) {
            bail!("{lacks}");
        }
    }
    let name = &recipe.title.name;
    let prefix = launch::prefix_dir(recipe, dirs, &prepared.options);
    let pfx = prefix.join("pfx");
    let refuse = || match wine_tools::refusal(&Games::of(&paths).all(), &prefix, name) {
        Some(refusal) => bail!("{refusal}"),
        None => Ok(()),
    };
    refuse()?;
    let _lock = TitleLock::take(&paths, &recipe.title.product_id, LockMode::Run)?;
    let is_new = !pfx.join("system.reg").is_file();
    if is_new {
        is_installed(&prepared)?;
    }
    std::fs::create_dir_all(&prefix)
        .with_context(|| format!("making the Wine prefix {}", prefix.display()))?;
    // As a launch does: held until the tool has ended, and looked again.
    let mut claim = running::claim_prefix(&prefix)
        .with_context(|| format!("locking the Wine prefix {}", prefix.display()))?;
    let Some(claim) = &mut claim else {
        refuse()?;
        bail!("{name} is starting or running. Close it first.");
    };
    refuse()?;
    ensure!(
        ends_within(&pfx, LEFTOVER_WAIT),
        "Wine still runs in this game's Wine prefix, from a program that is closing. Try again \
         in a moment."
    );
    wine_tools::sign(claim, tool).context("writing in the Wine prefix")?;

    let log = tool.log(&paths.log_file(recipe)?);
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let output =
        std::fs::File::create(&log).with_context(|| format!("writing {}", log.display()))?;
    let see = || format!("What it said is in {}", log.display());
    say(&if is_new {
        format!(
            "Making the Wine prefix for {} first. This takes a moment…",
            tool.name()
        )
    } else {
        format!("Opening {}…", tool.name())
    });
    let env = wine_tools::environment(
        std::env::vars_os(),
        std::env::var_os("APPDIR").map(PathBuf::from).as_deref(),
    );
    let start = |mut command: Command| -> Result<Child> {
        command.stdin(Stdio::null());
        command
            .stdout(output.try_clone()?)
            .stderr(output.try_clone()?);
        command
            .spawn()
            .with_context(|| format!("running {:?}", command.get_program()))
    };
    let proton = |args: &[&str]| {
        let mut plan = proton_plan(&prepared, &prefix, args);
        // As for the game: what this machine's Wine cannot do.
        let _ = keep_off_fsync(&mut plan);
        let _ = dense_cpu_layout(&mut plan);
        let mut command = Command::new(&plan.program);
        command.args(&plan.args).env_clear();
        command.envs(env.iter().map(|(k, v)| (k, v)));
        command.envs(&plan.env_set).current_dir(&prefix);
        start(command)
    };

    if tool == Tool::WineConfiguration {
        let child = proton(&["run", running::WINE_CONFIGURATION])?;
        let is_it =
            |p: &running::WineProcess| p.image.eq_ignore_ascii_case(running::WINE_CONFIGURATION);
        let windows = || {
            let there = running::processes_in(Path::new("/proc"), running::own_uid(), &pfx);
            there.iter().filter(|p| is_it(p)).map(|p| p.pid).collect()
        };
        let (_, was_there) = attend(child, tool, windows)?;
        ensure!(was_there, "Wine configuration did not open. {}", see());
        ends_within(&pfx, WINE_ENDS);
        return Ok(ExitCode::SUCCESS);
    }

    // Proton itself makes the prefix, or brings it to this runtime, as it does
    // at each start of the game. winetricks then finds nothing to upgrade.
    let made = proton(&["run", "cmd.exe", "/c", "exit"])?.wait()?;
    ensure!(
        pfx.join("system.reg").is_file() && ends_within(&pfx, 3 * WINE_ENDS),
        "The Wine prefix could not be made ready (Proton ended with {made}). {}",
        see()
    );
    if is_new {
        say("Opening Winetricks…");
    }
    let (bin, libraries) = wine_tools::wine_of(&prepared.runtime.path)
        .with_context(|| format!("{} has no Wine", prepared.runtime.label()))?;
    let wrappers = dirs.scripts_dir.join("wine");
    let link = (paths.state_dir().join("winetricks")).join(&recipe.title.product_id);
    let plain = wine_tools::plain_path(&prefix, &link)
        .with_context(|| format!("making {}", link.display()))?;
    let mut command = Command::new("winetricks");
    command.env_clear().envs(env.iter().map(|(k, v)| (k, v)));
    command
        .env("WINEPREFIX", plain.join("pfx"))
        .env("WINE", wrappers.join("wine"))
        .env("WINESERVER", wrappers.join("wineserver"))
        // Which it looks at to tell what kind of Wine this is. Older ones, as
        // Ubuntu 24.04 has, only look in the folder, and stop at the scripts.
        .env("WINE_BIN", bin.join("wine"))
        .env("WINESERVER_BIN", bin.join("wineserver"))
        .env("WINE_BINDIR", &bin)
        .env("FERESTRE_WINE_BIN", &bin)
        .env("FERESTRE_WINE_LIBRARIES", libraries)
        // Else it advises a 32-bit prefix at each start. Proton has none.
        .env("W_NO_WIN64_WARNINGS", "1")
        .current_dir(&prefix);
    if bin.join("wine64").is_file() {
        command.env("WINE64", wrappers.join("wine64"));
    }
    let status = if verbs.is_empty() {
        command.arg("--gui");
        let child = start(command)?;
        let winetricks = child.id();
        attend(child, tool, || dialogs_of(winetricks))?.0
    } else {
        let status = command.args(verbs).status();
        status.context("running winetricks")?
    };
    // What it installs may leave a program open, which is the player's then.
    ends_within(&pfx, WINE_ENDS);
    if !status.success() {
        let said = if verbs.is_empty() {
            format!(". {}", see())
        } else {
            String::new()
        };
        bail!("Winetricks ended with an error ({status}){said}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Proton's own start of a program, with what the game's settings say to it.
fn proton_plan(prepared: &PreparedLaunch, prefix: &Path, args: &[&str]) -> launch::Plan {
    let dirs = &prepared.dirs;
    let mut env_set = prepared.recipe.launch.env.clone();
    // Those are for the game, and would hide what is set for all programs.
    env_set.remove("WINEDLLOVERRIDES");
    for (key, value) in [
        ("STEAM_COMPAT_DATA_PATH", prefix),
        ("STEAM_COMPAT_CLIENT_INSTALL_PATH", &dirs.steam_dir),
    ] {
        env_set.insert(key.into(), value.to_string_lossy().into_owned());
    }
    launch::Plan {
        program: dirs.proton_dir.join("proton"),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        env_set,
        env_unset: Vec::new(),
        cwd: None,
    }
}

/// A game on a drive that is not there gets no new prefix.
fn is_installed(prepared: &PreparedLaunch) -> Result<()> {
    let recipe: &Recipe = &prepared.recipe;
    let dir = launch::game_dir(recipe, &prepared.dirs, &prepared.options);
    let place = match recipe.is_local() {
        true => ferestre_core::local::executable_path(recipe)
            .unwrap_or_else(|| dir.join(&recipe.launch.executable)),
        false => dir,
    };
    ensure!(
        place.exists(),
        "{} has no Wine prefix yet, and is not at {}. Install it first, or connect its drive.",
        recipe.title.name,
        place.display()
    );
    Ok(())
}

/// Wait for a tool to end, and say when its window is there. `windows` are the
/// processes that show it. They may stay when `child` has ended: Proton does not
/// wait for every program. Returns whether there were any.
fn attend(
    mut child: Child,
    tool: Tool,
    windows: impl Fn() -> Vec<u32>,
) -> Result<(std::process::ExitStatus, bool)> {
    let (mut seen, mut ended) = (None::<Instant>, None::<(Instant, _)>);
    let mut is_open = false;
    loop {
        if ended.is_none() {
            ended = child.try_wait()?.map(|status| (Instant::now(), status));
        }
        let pids = windows();
        if !pids.is_empty() {
            let since = seen.get_or_insert_with(Instant::now).elapsed();
            let shows = || wine_tools::shows_window(&pids).unwrap_or(false);
            if !is_open && (since > UNSEEN || shows()) {
                is_open = true;
                say(&format!("{} is open", tool.name()));
            }
        } else if let Some((at, status)) = ended {
            let waits = tool == Tool::WineConfiguration && seen.is_none();
            if !waits || at.elapsed() > COMES {
                return Ok((status, seen.is_some()));
            }
        }
        std::thread::sleep(Duration::from_millis(if is_open { 500 } else { 200 }));
    }
}

/// The windows that winetricks shows are other programs, which it starts.
fn dialogs_of(winetricks: u32) -> Vec<u32> {
    let mut all = vec![winetricks];
    let mut at = 0;
    while let Some(pid) = all.get(at) {
        let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"));
        let children = children.unwrap_or_default();
        all.extend(
            children
                .split_whitespace()
                .filter_map(|pid| pid.parse::<u32>().ok()),
        );
        at += 1;
    }
    all.retain(|pid| {
        let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        // Some distributions start it through another, `.zenity-wrapped`.
        name.contains("zenity") || name.contains("kdialog")
    });
    all
}

/// Whether Wine has ended in `pfx`, or does within `limit`. It is only waited
/// for: another program there may have work of the player's.
fn ends_within(pfx: &Path, limit: Duration) -> bool {
    let start = Instant::now();
    while pfx.exists() && wineserver_running(pfx) == Some(true) {
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_is_found_below_the_script_that_shows_it() {
        let dir = std::env::temp_dir().join(format!("ferestre-dialogs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zenity = dir.join("zenity");
        let _ = std::fs::remove_file(&zenity);
        std::os::unix::fs::symlink("/bin/sleep", &zenity).unwrap();
        // The dialog's program is a child of a child.
        let script = format!("(\"{}\" 60; true); true", zenity.display());
        let mut shell = Command::new("sh").args(["-c", &script]).spawn().unwrap();
        let start = Instant::now();
        while dialogs_of(shell.id()).is_empty() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let found = dialogs_of(shell.id());
        for pid in &found {
            // Safety: a signal to the program started above.
            unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
        }
        assert_eq!(found.len(), 1);
        assert!(shell.wait().unwrap().success());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
