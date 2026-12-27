//! The command line and environment a title is launched with.
//!
//! `scripts/launch-gdk.sh` is the specification this reproduces, and most of it
//! is undoing environment that Steam injects. That list is not derivable from
//! first principles -- each name on it cost a failed launch to find -- so it is
//! copied here verbatim rather than reasoned out again.
//!
//! Nothing here runs anything. `plan()` is a pure function from a recipe and a
//! set of resolved directories to a [`Plan`], which is a description of a
//! process: what to exec, with what arguments, and exactly which environment
//! variables to set and to remove. Keeping it pure is what lets the whole
//! launch surface be tested without an account, a GPU, or a 2 GB download; the
//! binary does the exec, the `mkdir`, the log tee, and the one side effect that
//! is deliberately not modelled here (see below).
//!
//! ## What the caller still has to do
//!
//! A [`Plan`] is not the whole of `launch-gdk.sh`. Before running one, a caller
//! must also:
//!
//!   * start `xodus-service` if it is not already up, removing a stale
//!     `$XDG_RUNTIME_DIR/xodus.sock` first -- the GDK runtime's Xbox-side calls
//!     (sign-in, tokens) go through it and a title will sit on its sign-in
//!     screen without it;
//!   * create the prefix directory and the log's parent directory;
//!   * run any `[[setup]]` actions the recipe asks for, such as
//!     `substitute-xcurl` after a download.
//!
//! These are actions, not environment, so they are the binary's business. They
//! are listed here because the shell script did them in the same 75 lines and
//! nothing else would remind you.
//!
//! ## Why the process shape is what it is
//!
//! For a Store title the program is always `xodus-cli run`, never the title's
//! executable. The
//! executable is encrypted on disk and only exists decrypted inside a memfd
//! that the client passes to Wine as an inherited file descriptor, so it has to
//! stay a child of the process that opened it. That also rules out running any
//! of this through umu-launcher or pressure-vessel: inherited fds do not
//! survive the container.

use crate::recipe::Recipe;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The environment Steam injects into a shortcut, which has to go before we
/// start a Proton instance of our own.
///
/// In the order `scripts/launch-gdk.sh` unsets them, so the two can be diffed.
/// Each group is here for a different reason:
///
///   * `LD_PRELOAD` / `LD_LIBRARY_PATH` -- the Steam overlay is injected this
///     way and the library path points into the Steam runtime, not ours.
///   * `STEAM_COMPAT_*` / `Steam*` -- these describe *Steam's* idea of the app,
///     including a prefix belonging to a different appid. The game identity in
///     [`STEAM_IDENTITY`] is the exception and is kept.
///   * `WINE*` -- an inherited prefix or loader would fight the one Proton sets
///     up from `STEAM_COMPAT_DATA_PATH`.
///   * the Vulkan layer variables -- Steam attaches its overlay and Fossilize
///     pipeline capture through the environment. Fossilize records pipelines
///     for an appid that does not really own this process, and its capture
///     layer sits in the same vkd3d-proton path the game renders through: the
///     log fills with "pipeline handle is not registered" and the run dies.
///
/// Two of these, `STEAM_COMPAT_DATA_PATH` and `STEAM_COMPAT_CLIENT_INSTALL_PATH`,
/// are set again with our own values. The shell script unsets then re-exports
/// them; a [`Plan`] states the end result, so they appear in
/// [`Plan::env_set`] and not in [`Plan::env_unset`].
pub const STEAM_ENVIRONMENT: &[&str] = &[
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "STEAM_COMPAT_DATA_PATH",
    "STEAM_COMPAT_CLIENT_INSTALL_PATH",
    "STEAM_COMPAT_TRANSCODED_MEDIA_PATH",
    "STEAM_COMPAT_MEDIA_PATH",
    "SteamAppUser",
    "SteamEnv",
    "WINEPREFIX",
    "WINEDLLPATH",
    "WINELOADER",
    "WINESERVER",
    "ENABLE_VK_LAYER_VALVE_steam_fossilize_1",
    "ENABLE_VK_LAYER_VALVE_steam_overlay_1",
    "VK_LAYER_PATH",
    "VK_INSTANCE_LAYERS",
    "VK_LOADER_LAYERS_ENABLE",
    "STEAM_COMPAT_SHADER_PATH",
    "STEAM_FOSSILIZE_DUMP_PATH",
];

/// What Steam needs to recognise the title as the shortcut it launched.
///
/// Steam applies a shortcut's controller configuration to the window whose
/// process carries its game id, and the desktop configuration to anything
/// else. Stripped, a DualShock under Steam Input drove the desktop layout and
/// Steam's virtual Xbox pad -- the only controller the title sees -- sent
/// nothing (issue 10). Kept, the pad delivers every press. Nothing here
/// selects a prefix, a library path or a layer; a shortcut's appid matches no
/// real Steam app, so Proton applies no per-app settings for it.
pub const STEAM_IDENTITY: &[&str] = &["SteamAppId", "SteamGameId", "SteamClientLaunch"];

/// The resolved locations a launch needs, as data.
///
/// Resolving these from `XODUS_*` with `$HOME`-relative defaults is `paths.rs`'s
/// job -- it is the part that touches the environment and the filesystem. This
/// module takes the answers so that building a plan stays a pure function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `XODUS_GAMES_DIR`: decrypted games, prefixes and logs.
    pub games_dir: PathBuf,
    /// `XODUS_CLI_DIR`: the directory holding `xodus-cli` and `xodus-service`.
    pub cli_dir: PathBuf,
    /// `XODUS_PROTON_DIR`: the installed patched Proton compat tool.
    pub proton_dir: PathBuf,
    /// `XODUS_STEAM_DIR`: a Steam install, only for
    /// `STEAM_COMPAT_CLIENT_INSTALL_PATH`. The games are not Steam games.
    pub steam_dir: PathBuf,
    /// Where the shell scripts live -- `scripts/` in a checkout,
    /// `usr/lib/ferestre/scripts` in a package. `proton-wine-shim.sh` is taken from
    /// here.
    pub scripts_dir: PathBuf,
}

impl Dirs {
    /// The client binary. The only thing that can start an encrypted title.
    pub fn xodus_cli(&self) -> PathBuf {
        self.cli_dir.join("xodus-cli")
    }

    /// The background service the GDK runtime's Xbox-side calls go through.
    /// Not part of a plan -- the caller starts it -- but it is found here.
    pub fn xodus_service(&self) -> PathBuf {
        self.cli_dir.join("xodus-service")
    }

    /// The wine stand-in handed to `xodus-cli run`.
    ///
    /// The client invokes its wine argument as `<wine> <exe>`; the shim turns
    /// that into `proton run <exe>` and sets up the compat environment Proton
    /// wants. It has to be a script rather than `proton` itself because of that
    /// argument shape, and it must `exec` so the inherited descriptors survive.
    pub fn shim(&self) -> PathBuf {
        self.scripts_dir.join("proton-wine-shim.sh")
    }
}

/// Everything about a launch that is the user's choice rather than the title's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Keep the environment Steam started us with.
    ///
    /// Off by default, which is what `launch-gdk.sh` does and what an isolated
    /// launch needs. The default still keeps [`STEAM_IDENTITY`], so a non-Steam
    /// shortcut's Steam Input layout applies without this. On is for a shortcut
    /// that also wants the overlay and Remote Play, which ride on what the
    /// default strips: the overlay library in `LD_PRELOAD` and Steam's Vulkan
    /// layers. This is a per-title toggle rather than a policy because both
    /// answers are legitimate and the launcher is not in a position to guess.
    ///
    /// Turning it on brings back Steam's Fossilize capture, which has been seen
    /// to kill a run. If a Steam-integrated launch dies with "pipeline handle
    /// is not registered", that is this.
    pub steam_integration: bool,

    /// `XGR_XUID`: the 16-hex-digit prefix the Windows install's save folders
    /// are named with.
    ///
    /// Existing folders are matched by their SCID suffix whatever prefix they
    /// carry, so this changes nothing about reading saves. It only names *new*
    /// folders the same way, so they can be copied back to Windows as-is.
    pub xuid: Option<String>,

    /// Overrides the install directory, from the recipe's `install.dir-env`
    /// (`BEDROCK_DIR`, `EXP33_DIR`, `FH5_DIR`). Reading it is the caller's job;
    /// this stays pure.
    pub game_dir: Option<PathBuf>,

    /// Overrides the prefix, from the recipe's `install.prefix-env`.
    pub prefix_dir: Option<PathBuf>,
}

/// A process to start: everything, and nothing more.
///
/// `env_set` and `env_unset` are disjoint by construction, so a caller can
/// apply them in either order without changing the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env_set: BTreeMap<String, String>,
    pub env_unset: Vec<String>,
    /// The directory to start in. `None` inherits the caller's.
    pub cwd: Option<PathBuf>,
}

impl Plan {
    /// The value a variable will have, for tests and for an `ferestre env`-style
    /// command that shows a launch before running it.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.env_set.get(key).map(String::as_str)
    }

    /// Whether the variable is removed from the inherited environment.
    pub fn is_unset(&self, key: &str) -> bool {
        self.env_unset.iter().any(|k| k == key)
    }

    /// A ready-to-spawn `Command`. Still does not run anything: spawning it is
    /// the caller's decision, and the caller is also the one that has to stay
    /// the parent of the process, because the decrypted image reaches Wine as
    /// an inherited file descriptor.
    pub fn to_command(&self) -> std::process::Command {
        self.to_command_with(None)
    }

    /// Keep a host session wrapper outside the launch graph shown by dry-runs.
    pub fn to_command_with(&self, session: Option<&Path>) -> std::process::Command {
        let mut command = if let Some(script) = session {
            let mut command = std::process::Command::new("python3");
            command
                .args(["-I"])
                .arg(script)
                .args(["--performance-only", "--"]);
            command.arg(&self.program);
            command
        } else {
            std::process::Command::new(&self.program)
        };
        command.args(&self.args);
        for (key, value) in &self.env_set {
            command.env(key, value);
        }
        for key in &self.env_unset {
            command.env_remove(key);
        }
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        command
    }
}

/// Where a title's package is installed.
///
/// `titles/SCHEMA.md`: the environment override if the caller found one, else
/// the games directory joined with `install.dir`, else with the slug.
pub fn game_dir(recipe: &Recipe, dirs: &Dirs, options: &Options) -> PathBuf {
    options
        .game_dir
        .clone()
        .unwrap_or_else(|| dirs.games_dir.join(recipe.install_dir()))
}

/// Where a title's Wine prefix lives. Same rule, defaulting to `<slug>-proton`.
///
/// One prefix per title on purpose: a shared prefix means one title's DLL
/// overrides and registry are another's problem.
pub fn prefix_dir(recipe: &Recipe, dirs: &Dirs, options: &Options) -> PathBuf {
    options
        .prefix_dir
        .clone()
        .unwrap_or_else(|| dirs.games_dir.join(recipe.prefix_dir()))
}

/// The log `launch-gdk.sh` tees to, `<games dir>/<slug>-launch.log`.
///
/// Named after the slug rather than the install directory so that a relocated
/// install still logs in a predictable place.
///
/// The slug comes from a recipe file, and a launch appends the title's whole
/// output to this path, so one that is not a slug -- `../../.config/x`, or
/// anything with a `/` -- is not joined to anything. [`Recipe::parse`] already
/// refuses such a recipe; this covers one built some other way. The lowercase
/// product id stands in, and failing that a fixed name.
pub fn log_path(recipe: &Recipe, dirs: &Dirs) -> PathBuf {
    let product = recipe.title.product_id.to_ascii_lowercase();
    let name = if crate::recipe::is_slug(&recipe.title.slug) {
        recipe.title.slug.as_str()
    } else if crate::recipe::is_slug(&product) {
        product.as_str()
    } else {
        "title"
    };
    dirs.games_dir.join(format!("{name}-launch.log"))
}

/// Build the plan for launching a title.
pub fn plan(recipe: &Recipe, dirs: &Dirs, options: &Options) -> Plan {
    if recipe.is_local() {
        return local_plan(recipe, dirs, options);
    }
    let game_dir = game_dir(recipe, dirs, options);
    let prefix_dir = prefix_dir(recipe, dirs, options);

    let mut env_set: BTreeMap<String, String> = BTreeMap::new();

    if !options.steam_integration {
        // Belt and braces with the unsets above them: Steam's layers can also
        // be enabled by an implicit layer manifest on the system, which no
        // amount of unsetting reaches. DISABLE_* wins over both.
        env_set.insert("DISABLE_VK_LAYER_VALVE_steam_overlay_1".into(), "1".into());
        env_set.insert(
            "DISABLE_VK_LAYER_VALVE_steam_fossilize_1".into(),
            "1".into(),
        );
    }

    // gameinput.dll is behind an allow-list, and a GDK title that cannot load
    // the GameInput runtime says so and stops: "Critical Failure: GameInput
    // Runtime could not be loaded".
    env_set.insert("WINE_GAMEINPUT".into(), "1".into());
    env_set.insert("FERESTRE_DESKTOP_INTEGRATION".into(), "1".into());

    // Proton derives the prefix from STEAM_COMPAT_DATA_PATH (pfx/ inside it),
    // so this is how a title gets its own prefix. Set in both modes: under
    // Steam integration the inherited value points at the shortcut's compatdata
    // directory, which is not where this title is installed.
    env_set.insert("STEAM_COMPAT_DATA_PATH".into(), string(&prefix_dir));
    env_set.insert(
        "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
        string(&dirs.steam_dir),
    );
    env_set.insert("PROTON_DIR".into(), string(&dirs.proton_dir));

    // The shim is a shell script that sources xodus-env.sh again, so it would
    // otherwise re-resolve these from scratch and could land somewhere else
    // than the launcher did -- $HOME/xbox-games by default, whatever the user
    // configured. Hand down what we resolved so the two cannot disagree.
    env_set.insert("XODUS_GAMES_DIR".into(), string(&dirs.games_dir));
    env_set.insert("XODUS_CLI_DIR".into(), string(&dirs.cli_dir));
    env_set.insert("XODUS_PROTON_DIR".into(), string(&dirs.proton_dir));
    env_set.insert("XODUS_STEAM_DIR".into(), string(&dirs.steam_dir));

    if let Some(xuid) = &options.xuid {
        env_set.insert("XGR_XUID".into(), xuid.clone());
    }

    // Last, so a recipe can override anything above it. That is deliberate: the
    // defaults are what every title needs, and a title that needs something
    // different is exactly what a recipe is for.
    for (key, value) in &recipe.launch.env {
        env_set.insert(key.clone(), value.clone());
    }

    let cwd = if recipe.launch.working_dir.as_deref() == Some("executable") {
        env_set.insert("FERESTRE_PACKAGE_ROOT".into(), string(&game_dir));
        game_dir
            .join(recipe.launch.executable.replace('\\', "/"))
            .parent()
            .unwrap_or(&game_dir)
            .to_path_buf()
    } else {
        game_dir.clone()
    };

    let env_unset = if options.steam_integration {
        Vec::new()
    } else {
        STEAM_ENVIRONMENT
            .iter()
            .filter(|name| !env_set.contains_key(**name))
            .map(|name| name.to_string())
            .collect()
    };

    Plan {
        program: dirs.xodus_cli(),
        // `xodus-cli run -e <exe in package> <game dir> <wine>`. The executable
        // is a backslash path relative to the package, as Windows writes it,
        // and is passed through untouched.
        args: vec![
            "run".into(),
            "-e".into(),
            recipe.launch.executable.clone(),
            string(&game_dir),
            string(&dirs.shim()),
        ],
        env_set,
        env_unset,
        // launch-gdk.sh inherits whatever directory it was started from, which
        // means a title that opens a file relative to the working directory
        // behaves differently depending on where you launched it. Pin it to the
        // install directory, which is what Steam does for its own games.
        cwd: Some(cwd),
    }
}

/// DLL overrides that a program needs and that Proton does not have yet:
/// the program, the DLL and the mode.
///
/// Proton turns `atiadlxx` off in its prefixes, except for the programs it
/// knows need it (`Spider-Man.exe` and `RiftApart.exe` among them). Miles
/// Morales reads the Radeon driver's version only once that DLL has loaded,
/// and without it warns that the driver is too old.
const DLL_OVERRIDES: &[(&str, &str, &str)] = &[("MilesMorales.exe", "atiadlxx", "b")];

/// Give `executable` the [`DLL_OVERRIDES`] that `current`, the launch's
/// `WINEDLLOVERRIDES` so far, does not set itself.
pub fn add_dll_overrides(
    plan: &mut Plan,
    executable: &str,
    proton_dir: &Path,
    current: Option<&str>,
) {
    let program = executable.rsplit(['/', '\\']).next().unwrap_or(executable);
    let ours: Vec<(&str, &str)> = DLL_OVERRIDES
        .iter()
        .filter(|(name, ..)| name.eq_ignore_ascii_case(program))
        .map(|(_, dll, mode)| (*dll, *mode))
        .collect();
    // Proton uses its user_settings.py only for a variable that is not set,
    // so setting this one would drop the player's own overrides there.
    let in_user_settings = || {
        std::fs::read_to_string(proton_dir.join("user_settings.py")).is_ok_and(|text| {
            text.lines().any(|line| {
                let code = line.split('#').next().unwrap_or("");
                code.contains("WINEDLLOVERRIDES")
            })
        })
    };
    if ours.is_empty() || (current.is_none() && in_user_settings()) {
        return;
    }
    let (merged, _) = crate::neural::apply::merge_dll_overrides(current, &ours);
    plan.env_unset.retain(|key| key != "WINEDLLOVERRIDES");
    plan.env_set.insert("WINEDLLOVERRIDES".into(), merged);
}

/// A path as Wine sees it on its `Z:` drive, which maps `/`:
/// `/games/Cyberpunk 2077/bin/x64/C.exe` is `Z:\games\Cyberpunk 2077\bin\x64\C.exe`.
pub fn windows_path(path: &Path) -> String {
    format!("Z:{}", string(path).replace('/', "\\"))
}

/// The plan for a game Ferestre did not install: an ordinary Windows program,
/// so the shim runs it with Proton directly and nothing Xbox is involved --
/// no client, no GameInput allow-list, no Xbox user id. Wrappers such as
/// `gamemoderun` come first, as Steam puts them before `%command%`.
fn local_plan(recipe: &Recipe, dirs: &Dirs, options: &Options) -> Plan {
    let game_dir = game_dir(recipe, dirs, options);
    let prefix_dir = prefix_dir(recipe, dirs, options);

    let mut env_set: BTreeMap<String, String> = BTreeMap::new();
    if !options.steam_integration {
        env_set.insert("DISABLE_VK_LAYER_VALVE_steam_overlay_1".into(), "1".into());
        env_set.insert(
            "DISABLE_VK_LAYER_VALVE_steam_fossilize_1".into(),
            "1".into(),
        );
    }
    env_set.insert("FERESTRE_DESKTOP_INTEGRATION".into(), "1".into());
    // Tells the shim this is not a GDK title, so it leaves GDK-only settings
    // out of a prefix that may be Steam's own.
    env_set.insert("FERESTRE_LOCAL_GAME".into(), "1".into());
    env_set.insert("STEAM_COMPAT_DATA_PATH".into(), string(&prefix_dir));
    env_set.insert(
        "STEAM_COMPAT_CLIENT_INSTALL_PATH".into(),
        string(&dirs.steam_dir),
    );
    env_set.insert("PROTON_DIR".into(), string(&dirs.proton_dir));
    env_set.insert("XODUS_GAMES_DIR".into(), string(&dirs.games_dir));
    env_set.insert("XODUS_PROTON_DIR".into(), string(&dirs.proton_dir));
    env_set.insert("XODUS_STEAM_DIR".into(), string(&dirs.steam_dir));
    for (key, value) in &recipe.launch.env {
        env_set.insert(key.clone(), value.clone());
    }

    let env_unset = if options.steam_integration {
        Vec::new()
    } else {
        STEAM_ENVIRONMENT
            .iter()
            .filter(|name| !env_set.contains_key(**name))
            .map(|name| name.to_string())
            .collect()
    };

    // Steam and Windows paths mix separators; either one names the same file.
    // An absolute executable replaces the folder in the join.
    let executable = game_dir.join(recipe.launch.executable.replace('\\', "/"));
    let shim = string(&dirs.shim());
    let (program, mut args) = match recipe.launch.wrapper.split_first() {
        Some((first, rest)) => {
            let mut args = rest.to_vec();
            args.push(shim);
            (PathBuf::from(first), args)
        }
        None => (dirs.shim(), Vec::new()),
    };
    args.push(windows_path(&executable));
    args.extend(recipe.launch.args.iter().cloned());
    // Started where Steam would start its shortcut: the game folder, which an
    // import takes from the shortcut's start folder (Call of Duty starts
    // sp26\sp26-cod.exe from its top folder and needs it). A recipe whose
    // executable skips a launcher names the folder that launcher used
    // (GOG's Witcher 3: bin\x64_dx12).
    let cwd = match recipe.launch.working_dir.as_deref() {
        Some(dir) => game_dir.join(dir.replace('\\', "/")),
        None => game_dir,
    };

    Plan {
        program,
        args,
        env_set,
        env_unset,
        cwd: Some(cwd),
    }
}

/// Paths reach the child as arguments and environment values, both of which are
/// `String` here. A non-UTF-8 games directory would be mangled rather than
/// refused; that is a trade for a `Plan` that is comparable and printable, and
/// every default path is derived from `$HOME`.
fn string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> Dirs {
        Dirs {
            games_dir: PathBuf::from("/games"),
            cli_dir: PathBuf::from("/opt/xodus"),
            proton_dir: PathBuf::from("/compat/xodus"),
            steam_dir: PathBuf::from("/steam"),
            scripts_dir: PathBuf::from("/usr/lib/ferestre/scripts"),
        }
    }

    fn recipe(extra: &str) -> Recipe {
        let text = format!(
            r#"
schema = 1
[title]
product-id = "9PPT8K6GQHRZ"
name = "Example"
slug = "example"
[launch]
executable = 'Sandfall\Binaries\WinGDK\SandFall-WinGDK-Shipping.exe'
[status]
state = "playable"
summary = "Runs."
{extra}
"#
        );
        Recipe::parse(&text).expect("fixture should parse")
    }

    #[test]
    fn the_program_is_the_client_and_never_the_title() {
        // The executable is encrypted on disk; only `xodus-cli run` can start
        // it. If this ever becomes the game's own path, nothing launches.
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        assert_eq!(plan.program, PathBuf::from("/opt/xodus/xodus-cli"));
        assert_eq!(
            plan.args,
            vec![
                "run",
                "-e",
                r"Sandfall\Binaries\WinGDK\SandFall-WinGDK-Shipping.exe",
                "/games/example",
                "/usr/lib/ferestre/scripts/proton-wine-shim.sh",
            ]
        );
    }

    #[test]
    fn the_default_plan_sets_what_every_title_needs() {
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        assert_eq!(plan.get("WINE_GAMEINPUT"), Some("1"));
        assert_eq!(
            plan.get("STEAM_COMPAT_DATA_PATH"),
            Some("/games/example-proton")
        );
        assert_eq!(plan.get("STEAM_COMPAT_CLIENT_INSTALL_PATH"), Some("/steam"));
        assert_eq!(plan.get("PROTON_DIR"), Some("/compat/xodus"));
        assert_eq!(
            plan.get("DISABLE_VK_LAYER_VALVE_steam_overlay_1"),
            Some("1")
        );
        assert_eq!(
            plan.get("DISABLE_VK_LAYER_VALVE_steam_fossilize_1"),
            Some("1")
        );
    }

    #[test]
    fn miles_morales_gets_the_dll_it_reads_the_driver_version_with() {
        let proton = std::env::temp_dir().join(format!("ferestre-adl-{}", std::process::id()));
        std::fs::create_dir_all(&proton).unwrap();
        let overrides = |executable: &str, current: Option<&str>| {
            let mut plan = plan(&recipe(""), &dirs(), &Options::default());
            add_dll_overrides(&mut plan, executable, &proton, current);
            assert!(!plan.is_unset("WINEDLLOVERRIDES"));
            plan.get("WINEDLLOVERRIDES").map(str::to_string)
        };
        let added = Some("atiadlxx=b".to_string());
        assert_eq!(overrides("MilesMorales.exe", None), added);
        assert_eq!(overrides(r"C:\Games\Miles\milesmorales.EXE", None), added);
        assert_eq!(overrides("/games/miles/MilesMorales.exe", None), added);
        assert_eq!(overrides("NotMilesMorales.exe", None), None);
        assert_eq!(overrides("MilesMorales.exe/Game.exe", None), None);

        // Beside the player's own overrides, and never over one for this DLL.
        assert_eq!(
            overrides("MilesMorales.exe", Some("dxgi=n,b")).as_deref(),
            Some("dxgi=n,b;atiadlxx=b")
        );
        for own in [
            "atiadlxx=d",
            "*atiadlxx=d",
            "dxgi,ATIADLXX.dll=n",
            "atiadlxx=",
        ] {
            assert_eq!(
                overrides("MilesMorales.exe", Some(own)).as_deref(),
                Some(own)
            );
        }

        let settings = proton.join("user_settings.py");
        std::fs::write(
            &settings,
            "user_settings = {\n  # \"WINEDLLOVERRIDES\": \"\",\n}\n",
        )
        .unwrap();
        assert_eq!(overrides("MilesMorales.exe", None), added);
        std::fs::write(
            &settings,
            "user_settings = {\"WINEDLLOVERRIDES\": \"dxgi=n\"}\n",
        )
        .unwrap();
        assert_eq!(overrides("MilesMorales.exe", None), None);
        assert_eq!(overrides("MilesMorales.exe", Some("")), added);
        std::fs::remove_dir_all(&proton).unwrap();
    }

    #[test]
    fn the_default_plan_strips_the_environment_steam_injects() {
        // Every name here cost a failed launch to find. Losing one is a
        // regression that only shows up when someone launches from Steam.
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        for name in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "STEAM_COMPAT_MEDIA_PATH",
            "STEAM_COMPAT_TRANSCODED_MEDIA_PATH",
            "SteamAppUser",
            "SteamEnv",
            "WINEPREFIX",
            "WINEDLLPATH",
            "WINELOADER",
            "WINESERVER",
            "ENABLE_VK_LAYER_VALVE_steam_overlay_1",
            "ENABLE_VK_LAYER_VALVE_steam_fossilize_1",
            "VK_LAYER_PATH",
            "VK_INSTANCE_LAYERS",
            "VK_LOADER_LAYERS_ENABLE",
            "STEAM_COMPAT_SHADER_PATH",
            "STEAM_FOSSILIZE_DUMP_PATH",
        ] {
            assert!(plan.is_unset(name), "{name} should be unset");
        }
    }

    /// Steam lists the physical pads it wraps in SDL_GAMECONTROLLER_IGNORE_DEVICES
    /// (every Sony pad among them). Wine's input bus honours that list, and its
    /// `_EXCEPT` counterpart, in both its SDL and evdev buses; stripped, a
    /// DualShock under Steam Input would reach the title twice -- once through
    /// Steam's virtual pad and once through SDL, which the proton shim now
    /// prefers for Sony pads. Steam's own 28de:11ff virtual pad needs no hint:
    /// winebus always skips it in SDL and takes it through evdev.
    ///
    /// SteamVirtualGamepadInfo is not one Wine uses -- winebus clears it before
    /// starting SDL -- and is checked only so that the launcher keeps passing
    /// Steam's controller variables through as one set.
    #[test]
    fn steams_controller_hints_reach_the_title() {
        let hints = [
            "SDL_GAMECONTROLLER_IGNORE_DEVICES",
            "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT",
            "SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD",
            "SteamVirtualGamepadInfo",
        ];
        for name in hints {
            assert!(!STEAM_ENVIRONMENT.contains(&name), "{name} is stripped");
        }
        // And nothing else in a plan touches them: not unset, not replaced.
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        for name in hints {
            assert!(!plan.is_unset(name), "{name} is unset");
            assert_eq!(plan.get(name), None, "{name} is overridden");
        }
    }

    #[test]
    fn the_shell_launcher_strips_the_same_names_in_the_same_order() {
        // STEAM_ENVIRONMENT promises to be launch-gdk.sh's unset list, in its
        // order, so the two can be diffed. Keep the promise checked.
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/launch-gdk.sh");
        let Ok(text) = std::fs::read_to_string(&script) else {
            return; // packaged crate without the repository around it
        };
        let unset: Vec<&str> = text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("unset "))
            .flat_map(str::split_whitespace)
            .collect();
        assert_eq!(unset, STEAM_ENVIRONMENT);
    }

    #[test]
    fn the_default_plan_keeps_the_game_identity_steam_input_needs() {
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        for name in STEAM_IDENTITY {
            assert!(!plan.is_unset(name), "{name} must reach the title");
            assert!(!STEAM_ENVIRONMENT.contains(name), "{name} is stripped");
        }
    }

    #[test]
    fn setting_and_unsetting_never_overlap() {
        // launch-gdk.sh unsets STEAM_COMPAT_DATA_PATH and re-exports it. A plan
        // states the end result, so it must not claim both, or applying it in
        // the wrong order would drop the prefix and Proton would invent one.
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        for name in ["STEAM_COMPAT_DATA_PATH", "STEAM_COMPAT_CLIENT_INSTALL_PATH"] {
            assert!(plan.get(name).is_some(), "{name} should be set");
            assert!(!plan.is_unset(name), "{name} should not also be unset");
        }
        for name in &plan.env_unset {
            assert!(
                !plan.env_set.contains_key(name),
                "{name} is both set and unset"
            );
        }
    }

    #[test]
    fn steam_integration_leaves_steams_environment_alone() {
        // A non-Steam shortcut that wants the overlay and Remote Play needs
        // the variables the default strips: LD_PRELOAD and Steam's Vulkan
        // layers. Its controller layout needs only STEAM_IDENTITY, which the
        // default already keeps.
        let options = Options {
            steam_integration: true,
            ..Options::default()
        };
        let plan = plan(&recipe(""), &dirs(), &options);

        assert!(
            plan.env_unset.is_empty(),
            "nothing should be stripped: {:?}",
            plan.env_unset
        );
        assert_eq!(plan.get("DISABLE_VK_LAYER_VALVE_steam_overlay_1"), None);
        assert_eq!(plan.get("DISABLE_VK_LAYER_VALVE_steam_fossilize_1"), None);

        // But the prefix is still ours: Steam's value points at the shortcut's
        // compatdata directory, which is not where the title is installed.
        assert_eq!(
            plan.get("STEAM_COMPAT_DATA_PATH"),
            Some("/games/example-proton")
        );
        assert_eq!(plan.get("WINE_GAMEINPUT"), Some("1"));
        assert_eq!(plan.get("PROTON_DIR"), Some("/compat/xodus"));
    }

    #[test]
    fn a_recipes_own_environment_is_merged_and_wins() {
        let r = recipe("[launch.env]\nPROTON_NO_MEDIACONV = \"1\"\nWINE_GAMEINPUT = \"0\"\n");
        let plan = plan(&r, &dirs(), &Options::default());
        assert_eq!(plan.get("PROTON_NO_MEDIACONV"), Some("1"));
        // A title that must not have GameInput has to be able to say so; the
        // defaults are a floor, not a policy.
        assert_eq!(plan.get("WINE_GAMEINPUT"), Some("0"));
    }

    #[test]
    fn a_recipe_can_keep_a_variable_the_default_would_strip() {
        // Overriding a stripped name has to remove it from the unset list too,
        // or the value would be set and then deleted.
        let r = recipe("[launch.env]\nLD_PRELOAD = \"/opt/thing.so\"\n");
        let plan = plan(&r, &dirs(), &Options::default());
        assert_eq!(plan.get("LD_PRELOAD"), Some("/opt/thing.so"));
        assert!(!plan.is_unset("LD_PRELOAD"));
    }

    #[test]
    fn the_shim_is_told_where_the_launcher_resolved_things() {
        // proton-wine-shim.sh sources xodus-env.sh again. Without these it
        // would fall back to ~/xbox-games and put the shader cache and the
        // fallback prefix somewhere the launcher never looked.
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        assert_eq!(plan.get("XODUS_GAMES_DIR"), Some("/games"));
        assert_eq!(plan.get("XODUS_CLI_DIR"), Some("/opt/xodus"));
        assert_eq!(plan.get("XODUS_PROTON_DIR"), Some("/compat/xodus"));
        assert_eq!(plan.get("XODUS_STEAM_DIR"), Some("/steam"));
    }

    #[test]
    fn the_xuid_is_passed_only_when_the_user_set_one() {
        let without = plan(&recipe(""), &dirs(), &Options::default());
        assert_eq!(without.get("XGR_XUID"), None);

        let options = Options {
            xuid: Some("0009abcd12345678".into()),
            ..Options::default()
        };
        let with = plan(&recipe(""), &dirs(), &options);
        assert_eq!(with.get("XGR_XUID"), Some("0009abcd12345678"));
    }

    #[test]
    fn the_game_dir_and_prefix_follow_the_documented_layout() {
        let d = dirs();

        // Default: <games>/<slug> and <games>/<slug>-proton.
        let r = recipe("");
        assert_eq!(
            game_dir(&r, &d, &Options::default()),
            PathBuf::from("/games/example")
        );
        assert_eq!(
            prefix_dir(&r, &d, &Options::default()),
            PathBuf::from("/games/example-proton")
        );
        assert_eq!(log_path(&r, &d), PathBuf::from("/games/example-launch.log"));

        // A slug that is not one never steers the log out of the games
        // directory, however the recipe was put together.
        let mut hostile = recipe("");
        for slug in ["../../.config/autostart/x", "a/b", "", "..", "/etc/x"] {
            hostile.title.slug = slug.into();
            assert_eq!(
                log_path(&hostile, &d),
                PathBuf::from("/games/9ppt8k6gqhrz-launch.log"),
                "{slug}"
            );
        }

        // A recipe may move both, which is how Bedrock keeps its package one
        // level down.
        let r = recipe("[install]\ndir = \"bedrock/game\"\nprefix = \"bedrock-proton\"\n");
        assert_eq!(
            game_dir(&r, &d, &Options::default()),
            PathBuf::from("/games/bedrock/game")
        );
        assert_eq!(
            prefix_dir(&r, &d, &Options::default()),
            PathBuf::from("/games/bedrock-proton")
        );
    }

    #[test]
    fn an_environment_override_beats_the_layout() {
        // BEDROCK_DIR and friends, which existing installs already use. The
        // caller reads them; a plan just has to honour them.
        let options = Options {
            game_dir: Some(PathBuf::from("/mnt/big/exp33")),
            prefix_dir: Some(PathBuf::from("/mnt/big/exp33-pfx")),
            ..Options::default()
        };
        let plan = plan(&recipe(""), &dirs(), &options);
        assert_eq!(plan.args[3], "/mnt/big/exp33");
        assert_eq!(
            plan.get("STEAM_COMPAT_DATA_PATH"),
            Some("/mnt/big/exp33-pfx")
        );
        assert_eq!(plan.cwd, Some(PathBuf::from("/mnt/big/exp33")));
    }

    #[test]
    fn the_command_carries_the_whole_plan() {
        let plan = plan(&recipe(""), &dirs(), &Options::default());
        let command = plan.to_command();
        assert_eq!(
            command.get_program(),
            std::ffi::OsStr::new("/opt/xodus/xodus-cli")
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("/games/example")));

        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect();
        assert!(removed.contains(&"LD_PRELOAD".to_string()));
    }

    #[test]
    fn every_recipe_in_the_repository_produces_a_launchable_plan() {
        // The recipes are the contract. This catches a title whose executable
        // or layout stops surviving the trip into a command line.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../titles");
        if !dir.exists() {
            return; // packaged crate without the repository around it
        }
        let d = dirs();
        for r in Recipe::load_dir(&dir).expect("repository recipes should parse") {
            let plan = plan(&r, &d, &Options::default());
            assert_eq!(plan.args[0], "run");
            assert_eq!(plan.args[2], r.launch.executable);
            assert!(
                plan.args[3].starts_with("/games/"),
                "{} installs outside the games directory: {}",
                r.title.slug,
                plan.args[3]
            );
            assert_eq!(plan.get("WINE_GAMEINPUT"), Some("1"));
        }
    }

    #[test]
    fn a_store_game_can_start_beside_its_nested_executable() {
        let mut r = recipe("");
        r.launch.executable = r"Spanish\Game.exe".into();
        r.launch.working_dir = Some("executable".into());
        let plan = plan(&r, &dirs(), &Options::default());
        assert_eq!(plan.args[2], r"Spanish\Game.exe");
        assert_eq!(plan.args[3], "/games/example");
        assert_eq!(
            plan.cwd.as_deref(),
            Some(Path::new("/games/example/Spanish"))
        );
        assert_eq!(plan.get("FERESTRE_PACKAGE_ROOT"), Some("/games/example"));
    }

    /// A local game in "/drive/My Game"; `extra` is more of `[launch]`, and
    /// may open `[launch.env]`, which `[status]` then follows.
    fn local_recipe(extra: &str) -> Recipe {
        let text = format!(
            r#"
schema = 1
[title]
product-id = "LOCAL-GAME"
name = "My Game"
slug = "local-game"
kind = "local"
[install]
dir = "/drive/My Game"
[launch]
executable = 'bin/Game.exe'
{extra}
[status]
state = "untested"
summary = "Added by hand"
"#
        );
        Recipe::parse(&text).expect("fixture should parse")
    }

    #[test]
    fn a_local_game_runs_through_the_shim_and_never_the_client() {
        let options = Options {
            game_dir: Some("/drive/My Game".into()),
            prefix_dir: Some("/pfx/game".into()),
            ..Options::default()
        };
        let plan = plan(&local_recipe("args = [\"-dx12\"]"), &dirs(), &options);
        assert_eq!(
            plan.program,
            PathBuf::from("/usr/lib/ferestre/scripts/proton-wine-shim.sh")
        );
        assert_eq!(plan.args, vec![r"Z:\drive\My Game\bin\Game.exe", "-dx12"]);
        assert_eq!(
            plan.cwd.as_deref(),
            Some(Path::new("/drive/My Game")),
            "started in the game folder, as Steam starts its shortcut"
        );
        assert_eq!(plan.get("STEAM_COMPAT_DATA_PATH"), Some("/pfx/game"));
        assert_eq!(plan.get("FERESTRE_LOCAL_GAME"), Some("1"));
        for absent in ["WINE_GAMEINPUT", "XODUS_CLI_DIR", "XGR_XUID"] {
            assert!(plan.get(absent).is_none(), "{absent}");
        }
        assert!(!plan.args.iter().any(|a| a.contains("xodus-cli")));
        assert!(plan.is_unset("LD_PRELOAD"));
    }

    #[test]
    fn wrappers_come_first_and_the_recipe_environment_wins() {
        let options = Options {
            game_dir: Some("/drive/G".into()),
            xuid: Some("2533274812345678".into()),
            ..Options::default()
        };
        let plan = plan(
            &local_recipe(
                "wrapper = [\"gamemoderun\", \"mangohud\"]\n[launch.env]\nPROTON_ENABLE_WAYLAND = \"0\"",
            ),
            &dirs(),
            &options,
        );
        assert_eq!(plan.program, PathBuf::from("gamemoderun"));
        assert_eq!(
            plan.args[..2],
            ["mangohud", "/usr/lib/ferestre/scripts/proton-wine-shim.sh"]
        );
        assert_eq!(plan.args[2], r"Z:\drive\G\bin\Game.exe");
        assert_eq!(plan.get("PROTON_ENABLE_WAYLAND"), Some("0"));
        assert!(plan.get("XGR_XUID").is_none());
    }

    #[test]
    fn an_absolute_executable_outside_the_folder_is_used_as_it_is() {
        let mut recipe = local_recipe("");
        recipe.launch.executable = "/other/Launcher.exe".into();
        let plan = plan(&recipe, &dirs(), &Options::default());
        assert_eq!(plan.args, vec![r"Z:\other\Launcher.exe"]);
        assert_eq!(plan.cwd.as_deref(), Some(Path::new("/drive/My Game")));
    }

    #[test]
    fn a_working_dir_names_the_folder_the_game_starts_in() {
        let options = Options {
            game_dir: Some("/drive/My Game".into()),
            ..Options::default()
        };
        let mut recipe = local_recipe("");
        recipe.launch.working_dir = Some(r"bin\x64_dx12".into());
        let started = plan(&recipe, &dirs(), &options);
        assert_eq!(
            started.cwd.as_deref(),
            Some(Path::new("/drive/My Game/bin/x64_dx12"))
        );
        recipe.launch.working_dir = Some("/elsewhere/run".into());
        let started = plan(&recipe, &dirs(), &options);
        assert_eq!(started.cwd.as_deref(), Some(Path::new("/elsewhere/run")));
    }

    #[test]
    fn a_backslash_executable_is_the_same_file() {
        let mut recipe = local_recipe("");
        recipe.launch.executable = r"bin\Game.exe".into();
        let backslash = plan(&recipe, &dirs(), &Options::default());
        let forward = plan(&local_recipe(""), &dirs(), &Options::default());
        assert_eq!(backslash.args, vec![r"Z:\drive\My Game\bin\Game.exe"]);
        assert_eq!(backslash.args, forward.args);
    }

    #[test]
    fn a_windows_path_is_the_unix_path_on_drive_z() {
        assert_eq!(
            windows_path(Path::new("/games/Cyberpunk 2077/bin/x64/C.exe")),
            r"Z:\games\Cyberpunk 2077\bin\x64\C.exe"
        );
    }
}
