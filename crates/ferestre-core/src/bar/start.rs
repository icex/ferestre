//! Starting the overlay for a launch, and starting it again if it crashes.
//!
//! The overlay outlives the launch that started it, for as long as any game
//! has the bar, so it gets nothing from the launch that is not on the list
//! below: not Steam's preloads, not Wine's or the game's variables, no
//! account. Nothing here can hold up or end a game.

use super::launch::{Session, Watch};
use super::*;
use std::ffi::OsString;
use std::process::{Child, Command, Stdio};

/// What the overlay may take from the launch's environment: where the player's
/// folders, session and desktop are, and where Ferestre's own files are.
const ENVIRONMENT: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "LANGUAGE",
    "TZ",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_ID",
    "DESKTOP_SESSION",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    // Without it the overlay cannot see a change of workspace on Sway.
    "SWAYSOCK",
    "HYPRLAND_INSTANCE_SIGNATURE",
    "GAMESCOPE_WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "DBUS_SYSTEM_BUS_ADDRESS",
    "PIPEWIRE_REMOTE",
    "PIPEWIRE_RUNTIME_DIR",
    "PULSE_SERVER",
    "GDK_SCALE",
    "GDK_DPI_SCALE",
    "GSK_RENDERER",
    "GTK_THEME",
    "GTK_A11Y",
    "XCURSOR_THEME",
    "XCURSOR_SIZE",
    // The client, for friends and achievements, goes through the player's.
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "XODUS_CLI_DIR",
    "XODUS_REPO_DIR",
    "XODUS_GAMES_DIR",
    "FERESTRE_LAYER_SHELL_LIBRARY",
    "FERESTRE_PACKAGE_VERSION",
];

/// Starts of the overlay for one launch, the first included.
const MOST_STARTS: u32 = 3;
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// The overlay's exit code when this desktop cannot show it.
const UNAVAILABLE: i32 = 1;
/// The log is started afresh above this.
const LOG_SIZE: u64 = 1024 * 1024;

fn passed_on(name: &str) -> bool {
    ENVIRONMENT.contains(&name) || name.starts_with("LC_")
}

/// The overlay program, how to call it and where its output goes.
#[derive(Debug, Clone)]
pub struct Program {
    pub path: PathBuf,
    pub args: Vec<String>,
    pub log: PathBuf,
}

impl Program {
    fn command(&self, env: impl Iterator<Item = (OsString, OsString)>) -> Command {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(&self.path);
        command
            .args(&self.args)
            .env_clear()
            .envs(env.filter(|(name, _)| name.to_str().is_some_and(passed_on)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Its own group: stopping the launch must not take it along.
            .process_group(0);
        // Away from the game's folder, which may be on a drive to unmount.
        command.current_dir("/");
        if let Ok(log) = self.open_log() {
            if let Ok(copy) = log.try_clone() {
                command.stdout(copy).stderr(log);
            }
        }
        command
    }

    fn open_log(&self) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(dir) = self.log.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&self.log)?;
        if log.metadata()?.len() > LOG_SIZE {
            log.set_len(0)?;
        }
        Ok(log)
    }
}

/// See to it, from a thread of its own, that there is an overlay while
/// `session` lasts. An overlay that is already there is used; two started at
/// once settle it between them.
pub fn keep_overlay(session: &Session, program: Program) -> std::io::Result<()> {
    let watch = session.watch();
    std::thread::Builder::new()
        .name("bar-start".into())
        .spawn(move || {
            if let Err(why) = keep(&watch, &program) {
                eprintln!("-- the in-game bar is not there: {why}");
            }
        })
        .map(drop)
}

fn keep(watch: &Watch, program: &Program) -> Result<(), String> {
    let mut starts = 0;
    let mut child: Option<Child> = None;
    // Time for an overlay that is there to take the launch.
    let mut wait = LOOK_EVERY;
    while !watch.ends_within(wait) {
        wait = LOOK_EVERY;
        if let Some(started) = &mut child {
            match started.try_wait() {
                // Still coming up, or it has the launch.
                Ok(None) => continue,
                Ok(Some(status)) => {
                    child = None;
                    if status.code() == Some(UNAVAILABLE) && !watch.registered() {
                        return Err(format!(
                            "this desktop cannot show it; {} says why",
                            program.log.display()
                        ));
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        if watch.registered() {
            continue;
        }
        if starts == MOST_STARTS {
            return Err(format!("it stopped {starts} times"));
        }
        starts += 1;
        let started = program.command(std::env::vars_os()).spawn();
        child = Some(started.map_err(|e| format!("{}: {e}", program.path.display()))?);
        wait = LOOK_EVERY * starts;
    }
    Ok(())
}

/// Tells the overlay when to go: once nothing has needed it for a while. The
/// next game then starts another.
#[derive(Debug, Default)]
pub struct Idle {
    since: Option<Instant>,
}

impl Idle {
    /// Long enough to go from one game to the next, and for the launch that
    /// started the overlay to find it.
    pub const LIMIT: Duration = Duration::from_secs(10);

    /// Call now and then. `needed`: there is a launch, a call or something
    /// pinned.
    pub fn is_over(&mut self, needed: bool, now: Instant) -> bool {
        if needed {
            self.since = None;
            return false;
        }
        now.duration_since(*self.since.get_or_insert(now)) >= Self::LIMIT
    }
}

#[cfg(test)]
mod tests {
    use super::super::launch::{Folder, Game, Prefix};
    use super::super::overlay::Overlay;
    use super::*;

    fn session(run: &Path) -> Session {
        let game = Game {
            name: "Fixture".into(),
            product_id: "LOCAL-FIXTURE".into(),
            ..Game::default()
        };
        let prefix = Prefix {
            wineserver: run.join("bin/wineserver"),
            path: run.join("pfx"),
        };
        Folder::create(run).unwrap().register(game, prefix).unwrap()
    }

    /// A stand-in that writes a line per start and then does `then`.
    fn program(dir: &Path, then: &str) -> Program {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("overlay");
        std::fs::write(&path, format!("#!/bin/sh\necho started\n{then}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Program {
            path,
            args: Vec::new(),
            log: dir.join("state/overlay.log"),
        }
    }

    fn starts(program: &Program) -> usize {
        std::fs::read_to_string(&program.log)
            .unwrap_or_default()
            .matches("started")
            .count()
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn only_what_the_overlay_needs_is_passed_on() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "");
        let env = [
            ("SWAYSOCK", "/run/sway"),
            ("LC_TIME", "ro_RO"),
            ("LD_PRELOAD", "gameoverlayrenderer.so"),
            ("SDL_GAMECONTROLLER_IGNORE_DEVICES", "0x054c/0x0ce6"),
            ("XODUS_PLAYER_PROFILE", "0123"),
            ("FERESTRE_BAR_DIR", "/run/x"),
            ("WINEPREFIX", "/p"),
        ];
        let command = program.command(env.iter().map(|(k, v)| (k.into(), v.into())));
        let passed: Vec<_> = command.get_envs().map(|(name, _)| name).collect();
        assert_eq!(passed, ["LC_TIME", "SWAYSOCK"]);
        assert_eq!(command.get_args().count(), 0);
    }

    #[test]
    fn an_overlay_that_crashes_is_started_again_but_not_for_ever() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "kill -SEGV $$");
        let session = session(dir.path());
        keep(&session.watch(), &program).unwrap_err();
        assert_eq!(starts(&program), MOST_STARTS as usize);
    }

    #[test]
    fn one_that_cannot_be_shown_or_is_missing_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut program = program(dir.path(), "exit 1");
        let session = session(dir.path());
        assert!(keep(&session.watch(), &program)
            .unwrap_err()
            .contains("overlay.log"));
        assert_eq!(starts(&program), 1);
        program.path = dir.path().join("missing");
        assert!(keep(&session.watch(), &program)
            .unwrap_err()
            .contains("missing"));
    }

    #[test]
    fn a_running_overlay_is_used_and_replaced_when_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "exec sleep 5");
        let overlay = Overlay::start(dir.path(), || {}).unwrap().unwrap();
        let session = session(dir.path());
        keep_overlay(&session, program.clone()).unwrap();
        std::thread::sleep(LOOK_EVERY * 3);
        assert_eq!(starts(&program), 0, "there was one already");
        drop(overlay);
        wait_for("it was not started", || starts(&program) == 1);
        drop(session);
    }

    #[test]
    fn a_launch_that_ends_starts_nothing_more() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "");
        let session = session(dir.path());
        let watch = session.watch();
        drop(session);
        let asked = Instant::now();
        keep(&watch, &program).unwrap();
        assert!(asked.elapsed() < LOOK_EVERY);
        assert_eq!(starts(&program), 0);
    }

    #[test]
    fn the_overlay_goes_only_after_a_while_without_need() {
        let start = Instant::now();
        let mut idle = Idle::default();
        assert!(!idle.is_over(false, start));
        assert!(!idle.is_over(false, start + Idle::LIMIT / 2));
        assert!(!idle.is_over(true, start + Idle::LIMIT));
        assert!(!idle.is_over(false, start + Idle::LIMIT * 2));
        assert!(idle.is_over(false, start + Idle::LIMIT * 3));
    }
}
