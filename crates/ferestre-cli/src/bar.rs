//! The in-game bar's part in a launch: `ferestre_core::bar` with this
//! launch's own details. Nothing here can stop a game from starting: without
//! a folder, or an overlay, it starts as it would with the bar off.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use ferestre_core::accounts::{Profiles, Selection};
use ferestre_core::bar::desktop::{overlay_file, Desktop};
use ferestre_core::bar::launch::{Folder, Game, Prefix, Session};
use ferestre_core::bar::start::{self as overlay_start, keep_overlay, Program};
use ferestre_core::bar::{self, layer_shell, trigger, DIR_ENV};
use ferestre_core::frames;
use ferestre_core::launch;
use ferestre_core::paths::Paths;
use ferestre_core::recipe::Recipe;
use ferestre_core::runtime::InstalledRuntime;
use ferestre_core::suspend::restart::Back;
use ferestre_core::{install, settings};

/// What a launch has worked out by the time the bar needs it.
pub struct Launching<'a> {
    pub recipe: &'a Recipe,
    pub runtime: &'a InstalledRuntime,
    /// The Proton prefix: the folder holding `pfx`.
    pub prefix: &'a Path,
    pub game_dir: &'a Path,
    pub player: Option<String>,
    /// See `Launch::can_suspend` of `ferestre_core::bar`.
    pub can_suspend: bool,
    pub suspend_refusal: Option<String>,
}

/// The profile ID of the Player: the selected one, or the client's default
/// account when no roles are chosen.
pub fn player(roles: Option<&Selection>, profiles: Option<&Profiles>) -> Option<String> {
    roles
        .map(|roles| roles.player.clone())
        .or_else(|| profiles?.default_profile.clone())
}

/// The bar's share of a launch, from before the first Wine process of the
/// prefix. Wine's input driver belongs to the prefix, not to the game, and
/// reads [`DIR_ENV`] once, when it starts.
pub struct Prepared {
    folder: Folder,
    /// The game's Wine will watch this folder, and not an earlier launch's.
    pads: bool,
}

impl Prepared {
    pub fn path(&self) -> &Path {
        self.folder.path()
    }
}

/// Make the launch's folder, when the bar is on, the launch may have it and
/// this desktop can show it. Otherwise nothing is made, waited for or changed.
/// `wait_for_wine` waits a little for a Wine session an earlier launch left in
/// the prefix, and says whether there is none any more.
pub fn prepare(
    paths: &Paths,
    options: &launch::Options,
    runtime: &InstalledRuntime,
    back: Option<&Back>,
    wait_for_wine: impl FnOnce() -> bool,
) -> Option<Prepared> {
    // A game that comes back has the folder that it had, or none.
    let again = match back {
        Some(back) => Some(back.bar.as_deref()?),
        None => None,
    };
    let enabled = settings::in_game_bar(paths.config_dir()).unwrap_or_else(|e| {
        eprintln!("-- the in-game bar is off: {e:#}");
        false
    });
    if !bar::eligible(enabled || again.is_some(), options) {
        return None;
    }
    // Whether the compositor really has layer-shell is for the overlay to see.
    let wayland = paths.var("WAYLAND_DISPLAY").is_some();
    if let Some(problem) = Desktop::of_session(paths, wayland).problem() {
        eprintln!("-- the in-game bar is off for this launch. {problem}");
        return None;
    }
    let folder = runtime_dir(paths).and_then(|dir| match again {
        Some(was) => Folder::again(&dir, was),
        None => Folder::create(&dir),
    });
    let folder = folder
        .and_then(|folder| match folder.path().to_str() {
            Some(_) => Ok(folder),
            None => Err(std::io::Error::other("XDG_RUNTIME_DIR is not UTF-8")),
        })
        .map_err(|e| eprintln!("-- the in-game bar is off for this launch: {e}"))
        .ok()?;
    let capable = runtime.provides(bar::PAD_CAPABILITY);
    let pads = capable && wait_for_wine();
    if capable && !pads {
        eprintln!(
            "-- the in-game bar itself keeps the controller from the game this time: Wine from \
             an earlier launch still runs in this prefix"
        );
    }
    Some(Prepared { folder, pads })
}

/// Tell the game where its folder is and the overlay about the game, and see
/// to it that there is an overlay. Lasts as long as what is returned.
pub fn start(
    plan: &mut launch::Plan,
    paths: &Paths,
    of: &Launching,
    prepared: Option<Prepared>,
) -> Option<Session> {
    // Never another launch's: a game that started this launch had these too,
    // and a recipe may name anything.
    for name in [DIR_ENV, frames::LAYER_ENV] {
        plan.env_set.remove(name);
        plan.env_unset.retain(|unset| unset != name);
    }
    let mut session = prepared.and_then(|prepared| {
        register(plan, of, prepared)
            .map_err(|e| eprintln!("-- the in-game bar is off for this launch: {e}"))
            .ok()
    });
    if let Some(session) = &mut session {
        count_frames(plan, paths, of);
        let started = overlay_program(paths)
            .ok_or_else(|| std::io::Error::other("ferestre-overlay is not installed"))
            .and_then(|program| {
                let title = format!("No in-game bar in {}", of.recipe.title.name);
                keep_overlay(session, program, move |why| {
                    // Nobody reads the launch log during a game.
                    let body = format!("{why} The Xbox button opens Ferestre.");
                    ferestre_core::notify::desktop(&title, &body);
                })
            });
        if let Err(e) = started {
            eprintln!("-- the in-game bar is not there: {e}");
        }
    }
    for name in [DIR_ENV, frames::LAYER_ENV] {
        if !plan.env_set.contains_key(name) {
            plan.env_unset.push(name.into());
        }
    }
    session
}

pub fn runtime_dir(paths: &Paths) -> std::io::Result<PathBuf> {
    paths
        .var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| std::io::Error::other("XDG_RUNTIME_DIR is not set"))
}

fn register(
    plan: &mut launch::Plan,
    of: &Launching,
    prepared: Prepared,
) -> std::io::Result<Session> {
    let folder = prepared.folder;
    let path = folder.path().to_string_lossy().into_owned();
    let title = &of.recipe.title;
    let title_id = (!of.recipe.is_local())
        .then(|| install::title_identity(of.game_dir))
        .flatten()
        .map(|identity| identity.title_id);
    let session = folder.register(
        Game {
            name: title.name.clone(),
            product_id: title.product_id.clone(),
            title_id,
            player: of.player.clone(),
            can_suspend: of.can_suspend,
            suspend_refusal: of.suspend_refusal.clone(),
            native: may_be_native(of.recipe, of.game_dir),
            capabilities: of
                .runtime
                .provides
                .iter()
                .filter(|name| prepared.pads || name.as_str() != bar::PAD_CAPABILITY)
                .cloned()
                .collect(),
        },
        Prefix {
            wineserver: of.runtime.path.join("files/bin/wineserver"),
            path: of.prefix.join("pfx"),
        },
    )?;
    plan.env_set.insert(DIR_ENV.into(), path);
    Ok(session)
}

/// Whether a recipe may start a Linux program in place of a Windows one. Only a
/// local game's can: what its wrapper runs is the wrapper's own business. Many
/// wrappers, such as `gamemoderun`, go on to Wine, so this says no more than
/// that.
pub fn may_be_native(recipe: &Recipe, game_dir: &Path) -> bool {
    use std::io::Read;
    if !recipe.is_local() {
        return false;
    }
    let mut start = [0; 4];
    let program = std::fs::File::open(game_dir.join(&recipe.launch.executable));
    let read = program.and_then(|mut file| file.read(&mut start));
    !recipe.launch.wrapper.is_empty()
        || read.is_ok_and(|_| start == *b"\x7fELF" || start.starts_with(b"#!"))
}

/// Load the frame counter into the game, on top of the finished plan, where
/// [`frames::allowed`] says it may be.
fn count_frames(plan: &mut launch::Plan, paths: &Paths, of: &Launching) {
    let Some(layer) = layer_dir(paths) else {
        return;
    };
    let recipe = &of.recipe.launch;
    // A compositor the player wraps the game in presents pictures too, and
    // its rate would be shown for the game's.
    let wrapped = recipe.wrapper.iter().any(|word| {
        Path::new(word)
            .file_name()
            .is_some_and(|n| n == "gamescope")
    });
    // As asked for, not as the plan has it: a library that could not be
    // downloaded is gone from the plan, and the anti-cheat is still there.
    let requested = |name: &str| {
        let own = || paths.var(name).map(str::to_string);
        recipe.env.get(name).cloned().or_else(own)
    };
    // The bar's own widget says that there is no frame rate, and why.
    if wrapped || !frames::allowed(of.game_dir, &recipe.executable, requested) {
        return;
    }
    let ours = layer.to_string_lossy().into_owned();
    let current = |name: &str| {
        let inherited = || paths.var(name).filter(|_| !plan.is_unset(name));
        let value = plan.get(name).or_else(inherited)?;
        // Already there when a game with the counter started this launch.
        let others = value.split(':').filter(|dir| !dir.starts_with(&ours));
        Some(others.collect::<Vec<_>>().join(":"))
    };
    if let Some(environment) = frames::layer_environment(&layer, current) {
        for (name, value) in environment {
            plan.env_unset.retain(|unset| *unset != name);
            plan.env_set.insert(name, value);
        }
    }
}

/// Where the package has the counter: beside the scripts, or named by
/// `FERESTRE_BAR_LAYER`.
fn layer_dir(paths: &Paths) -> Option<PathBuf> {
    let dir = match paths.var("FERESTRE_BAR_LAYER") {
        Some(dir) => PathBuf::from(dir),
        None => paths.scripts_dir()?.parent()?.join("bar-layer"),
    };
    dir.join("share/vulkan/implicit_layer.d")
        .is_dir()
        .then_some(dir)
}

/// Whether an AppImage's folder is what `--appimage-extract-and-run` makes, by
/// the name the AppImage runtime gives it.
fn is_unpacked_image(dir: &Path) -> bool {
    dir.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with("appimage_extracted_"))
}

fn overlay_program(paths: &Paths) -> Option<Program> {
    let file = overlay_file(paths)?;
    let mut program = Program {
        path: std::env::current_exe().ok()?,
        args: vec!["bar".into(), "overlay".into(), file.to_str()?.into()],
        log: paths.state_dir().join("overlay.log"),
        mount: None,
        as_service: true,
    };
    // The overlay may outlive this launch, and the AppImage this runs from is
    // mounted only as long as the launch. It gets a mount of its own. Without
    // FUSE the image was unpacked for the launch, and could not be mounted for
    // the overlay either, which then uses the launch's files.
    let image = paths.var("APPIMAGE").map(PathBuf::from);
    let mount = paths.var("APPDIR").map(PathBuf::from);
    let mount = mount.filter(|dir| file.starts_with(dir) && !is_unpacked_image(dir));
    if let (Some(image), Some(mount)) = (image.filter(|image| image.is_file()), mount) {
        program.path = image;
        // The one in the new mount.
        program.args.pop();
        program.mount = Some(mount);
    }
    Some(program)
}

/// `ferestre bar toggle`, for a key the player binds by hand.
pub fn cmd_toggle() -> Result<ExitCode> {
    let paths = Paths::from_env()?;
    match trigger::request_toggle(&runtime_dir(&paths)?) {
        Ok(()) => {
            if std::io::stdout().is_terminal() {
                println!(
                    "The bar opens only while its game is in front. \
                     Bind this command to a key to use it there."
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("no game with the in-game bar is running")
        }
        Err(e) => Err(e).context("the in-game bar did not answer"),
    }
}

/// `ferestre bar overlay [FILE]`: become the overlay, with only the listed
/// environment, whatever started this. FILE defaults to the overlay beside
/// this program, which is how an AppImage finds the one in its own mount.
pub fn cmd_overlay(file: Option<PathBuf>) -> Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    let paths = Paths::from_env()?;
    let file = file
        .or_else(|| overlay_file(&paths))
        .context("ferestre-overlay is not installed")?;
    // What the AppImage set for this very mount.
    let own_mount = paths.var("APPDIR").is_some_and(|dir| file.starts_with(dir));
    let own = |name: &std::ffi::OsStr| {
        own_mount
            && ["APPDIR", "APPIMAGE", "FERESTRE_SCRIPTS_DIR"]
                .iter()
                .any(|n| name == *n)
    };
    let env = std::env::vars_os().filter(|(name, _)| overlay_start::passed_on(name) || own(name));
    let error = std::process::Command::new(&file)
        .env_clear()
        .envs(env)
        .envs(layer_shell::environment(&paths))
        // systemd starts a user's services in the home folder.
        .current_dir("/")
        .exec();
    Err(error).with_context(|| format!("starting {}", file.display()))
}

/// `ferestre bar play ID`: become the window, which passes this on to one that
/// is open already.
pub fn cmd_play(product_id: &str) -> Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    if let Some((missing, hint)) = crate::desktop::window_problem() {
        let problem = format!(
            "its window needs libraries this system does not have: {}. {hint}",
            missing.join(", ")
        );
        // Nobody sees the output of what the bar starts.
        ferestre_core::notify::desktop("Ferestre cannot open", &problem);
        bail!("{problem}");
    }
    let window = std::env::current_exe()?.with_file_name("ferestre-gui");
    let error = std::process::Command::new(&window)
        .args(["--play", product_id])
        .exec();
    Err(error).with_context(|| format!("starting {}", window.display()))
}
