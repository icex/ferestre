//! Starting the overlay for a launch, and starting it again if it crashes.
//!
//! The overlay outlives the launch that started it, for as long as any game
//! has the bar, so it gets nothing from the launch that is not on the list
//! below: not Steam's preloads, not Wine's or the game's variables, no
//! account. Nothing here can hold up or end a game.
//!
//! Steam shows a shortcut as running until every descendant of it has exited,
//! so an overlay that stays must not be one. The login's systemd starts it,
//! through `systemd-run`, as a service of its own. Without systemd it is a
//! child of the launch and ends with it; if another launch still has the bar,
//! that one starts the next overlay.

use super::launch::{Session, Watch};
use super::*;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};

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
    "FERESTRE_GTK3_LAYER_SHELL_LIBRARY",
    "FERESTRE_PACKAGE_VERSION",
    // Where an AppImage mounts itself, and with which helper.
    "TMPDIR",
    "FUSERMOUNT_PROG",
];

/// Starts of the overlay for one launch, the first included.
const MOST_STARTS: u32 = 3;
pub(super) const LOOK_EVERY: Duration = Duration::from_millis(500);
/// The overlay's exit code when this desktop cannot show it.
const UNAVAILABLE: i32 = 1;
/// The log is started afresh above this.
const LOG_SIZE: u64 = 1024 * 1024;

/// How long the service manager may take to answer.
const MANAGER_ANSWER: Duration = Duration::from_secs(5);
/// How long an overlay that has to end with its launch may take.
const OVERLAY_ENDS: Duration = Duration::from_secs(2);

/// Whether the overlay may have this variable.
pub fn passed_on(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| ENVIRONMENT.contains(&name) || name.starts_with("LC_"))
}

/// `value` without what lies in `mount`, entry by entry for a list like PATH.
/// `None` when nothing is left.
pub(super) fn outside(value: OsString, mount: &Path) -> Option<OsString> {
    let inside = |entry: &[u8]| Path::new(OsStr::from_bytes(entry)).starts_with(mount);
    if !value.as_bytes().split(|b| *b == b':').any(inside) {
        return Some(value);
    }
    let kept: Vec<_> = value
        .as_bytes()
        .split(|b| *b == b':')
        .filter(|entry| !inside(entry))
        .collect();
    (!kept.is_empty()).then(|| OsString::from_vec(kept.join(&b':')))
}

/// The overlay program, how to call it and where its output goes.
#[derive(Debug, Clone)]
pub struct Program {
    pub path: PathBuf,
    pub args: Vec<String>,
    pub log: PathBuf,
    /// The AppImage mount this launch runs from, when `path` is the image: the
    /// overlay gets a mount of its own, and nothing that points into this one.
    pub mount: Option<PathBuf>,
    /// Have the login's systemd start it, where there is one.
    pub as_service: bool,
}

impl Program {
    fn environment(
        &self,
        env: impl Iterator<Item = (OsString, OsString)>,
    ) -> Vec<(OsString, OsString)> {
        env.filter(|(name, _)| passed_on(name))
            // The image says itself which version it is.
            .filter(|(name, _)| self.mount.is_none() || name != "FERESTRE_PACKAGE_VERSION")
            .filter_map(|(name, value)| match &self.mount {
                Some(mount) => Some((name, outside(value, mount)?)),
                None => Some((name, value)),
            })
            .collect()
    }

    /// `program` with only that environment, away from the game's folder,
    /// which may be on a drive to unmount.
    fn plain(program: &OsStr, env: Vec<(OsString, OsString)>) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // Its own group: stopping the launch must not take it along.
            .process_group(0)
            .current_dir("/");
        command
    }

    /// The program as a child of this process.
    pub(super) fn command(&self, env: impl Iterator<Item = (OsString, OsString)>) -> Command {
        let mut command = Self::plain(self.path.as_os_str(), self.environment(env));
        command.args(&self.args);
        if let Ok(log) = self.open_log() {
            if let Ok(copy) = log.try_clone() {
                command.stdout(copy).stderr(log);
            }
        }
        command
    }

    /// The overlay as a service named `unit`. The command waits for its end
    /// and passes on its exit code. With `try_out`, a service that does
    /// nothing, to see whether the manager takes one like this.
    ///
    /// The manager adds its own environment, the desktop session's; `ferestre
    /// bar overlay`, which is what runs there, keeps only what is listed.
    fn service(
        &self,
        env: impl Iterator<Item = (OsString, OsString)>,
        unit: &str,
        try_out: bool,
    ) -> Command {
        let env = self.environment(env);
        let mut command = Self::plain(OsStr::new("systemd-run"), Vec::new());
        command.args([
            "--user",
            "--wait",
            "--quiet",
            "--no-ask-password",
            "--service-type=exec",
            "--slice=app.slice",
            "--property=TimeoutStopSec=3",
        ]);
        command.arg(format!("--unit={unit}"));
        if self.open_log().is_ok() {
            for stream in ["StandardOutput", "StandardError"] {
                let mut property = OsString::from(format!("--property={stream}=append:"));
                property.push(&self.log);
                command.arg(property);
            }
        }
        // By name only: a proxy's password must not be on a command line.
        for (name, _) in &env {
            let mut set = OsString::from("--setenv=");
            set.push(name);
            command.arg(set);
        }
        // Not the manager's, where this launch has none.
        let missing = ENVIRONMENT
            .iter()
            .filter(|name| !env.iter().any(|(has, _)| has == *name));
        let missing = missing.copied().collect::<Vec<_>>().join(" ");
        command.arg(format!("--property=UnsetEnvironment={missing}"));
        command.envs(env).arg("--");
        if try_out {
            command.arg("true");
        } else {
            command.arg(&self.path);
            // systemd puts variables in for `$`.
            command.args(self.args.iter().map(|arg| arg.replace('$', "$$")));
        }
        command
    }

    /// The program as a service named `unit` that nobody waits for, for as long
    /// as anything it started runs. It keeps the environment of the manager.
    pub(super) fn lasting_service(
        &self,
        manager: &OsStr,
        unit: &str,
        env: impl Iterator<Item = (OsString, OsString)>,
    ) -> Command {
        let env = self.environment(env);
        let mut command = Self::plain(manager, Vec::new());
        command.args([
            "--user",
            "--quiet",
            "--collect",
            "--no-ask-password",
            "--service-type=exec",
            "--slice=app.slice",
            // A game goes on when the window that started it is closed.
            "--property=ExitType=cgroup",
        ]);
        command.arg(format!("--unit={unit}"));
        // By name only: a proxy's password must not be on a command line.
        for (name, _) in &env {
            let mut set = OsString::from("--setenv=");
            set.push(name);
            command.arg(set);
        }
        command.envs(env).arg("--").arg(&self.path);
        // systemd puts variables in for `$`.
        command.args(self.args.iter().map(|arg| arg.replace('$', "$$")));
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
/// once settle it between them. When the session ends it waits for the thread,
/// which leaves no process behind.
///
/// `tell` is called at most once, with the reason, when a game with a Wayland
/// window does without the bar: it cannot be shown over that, or not at all.
pub fn keep_overlay(
    session: &mut Session,
    program: Program,
    tell: impl FnOnce(&str) + Send + 'static,
) -> std::io::Result<()> {
    let watch = session.watch();
    let thread = std::thread::Builder::new()
        .name("bar-start".into())
        .spawn(move || {
            let mut tell = Some(tell);
            let kept = keep(&watch, &program, |why| {
                if let Some(tell) = tell.take() {
                    tell(why);
                }
            });
            let Err(why) = kept else { return };
            eprintln!("-- the in-game bar is not there: {why}");
            // The overlay can have given up before the game's window is chosen.
            if let Some(tell) = tell.filter(|_| watch.comes_to_a_wayland_window()) {
                tell(&format!("The bar did not start: {why}."));
            }
        })?;
    session.wait_for(thread);
    Ok(())
}

/// An overlay this launch started.
enum Started {
    /// A service, and the `systemd-run` that waits for it. The service stays
    /// when the launch ends.
    Service { unit: String, waiter: Child },
    /// A child, which ends with the launch.
    Child(Child),
}

impl Started {
    /// How it ended, if it has: whether it said that it cannot be shown here.
    fn ended(&mut self, watch: &Watch) -> std::io::Result<Option<bool>> {
        let (Self::Service { waiter: child, .. } | Self::Child(child)) = self;
        let Some(status) = child.try_wait()? else {
            return Ok(None);
        };
        let mut unavailable = status.code() == Some(UNAVAILABLE);
        if let Self::Service { unit, .. } = self {
            if !status.success() {
                // systemd-run also says 1 for some crashes.
                let result = systemctl(watch, &["show", "--property=Result", unit]);
                unavailable &= result.contains("Result=exit-code");
                // Or the failed service stays listed until the logout.
                systemctl(watch, &["reset-failed", unit]);
            }
        }
        Ok(Some(unavailable))
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        match self {
            // Not SIGTERM, on which it could stop the service.
            Self::Service { waiter, .. } => {
                let _ = waiter.kill();
                let _ = waiter.wait();
            }
            Self::Child(child) => {
                // Not waited for yet, so the group is still its own.
                let Ok(None) = child.try_wait() else {
                    return;
                };
                let group = -(child.id() as i32);
                // Safety: signals to a group whose leader is our child.
                let signal = |signal| unsafe { libc::kill(group, signal) };
                signal(libc::SIGTERM);
                let deadline = Instant::now() + OVERLAY_ENDS;
                while matches!(child.try_wait(), Ok(None)) {
                    if Instant::now() >= deadline {
                        signal(libc::SIGKILL);
                        let _ = child.wait();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
}

/// Have the kernel end this child when the thread that started it is gone, so
/// that a killed launch leaves nothing either.
fn ends_with_us(command: &mut Command, signal: libc::c_int) {
    // Safety: one system call, which is fine between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, signal);
            Ok(())
        });
    }
}

/// The exit status, or `None` if the launch ended or it took too long.
fn finish(mut child: Child, watch: &Watch) -> Option<ExitStatus> {
    let deadline = Instant::now() + MANAGER_ANSWER;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline || watch.ends_within(Duration::from_millis(20)) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    }
}

/// What the login's service manager says to this; empty if nothing.
fn systemctl(watch: &Watch, args: &[&str]) -> String {
    let env = std::env::vars_os().filter(|(name, _)| passed_on(name));
    let mut command = Program::plain(OsStr::new("systemctl"), env.collect());
    command.arg("--user").args(args).stdout(Stdio::piped());
    ends_with_us(&mut command, libc::SIGKILL);
    let Ok(mut child) = command.spawn() else {
        return String::new();
    };
    // A line or two, which the pipe holds until the program has ended.
    let output = child.stdout.take();
    let done = finish(child, watch).is_some_and(|status| status.success());
    let mut said = String::new();
    if let Some(mut output) = output.filter(|_| done) {
        let _ = output.read_to_string(&mut said);
    }
    said
}

/// Whether the login's systemd can start the overlay.
fn has_manager(watch: &Watch, program: &Program) -> bool {
    let unit = format!("ferestre-bar-check-{}.service", watch.id());
    let mut command = program.service(std::env::vars_os(), &unit, true);
    ends_with_us(&mut command, libc::SIGKILL);
    command
        .spawn()
        .is_ok_and(|child| finish(child, watch).is_some_and(|status| status.success()))
}

fn keep(watch: &Watch, program: &Program, tell: impl FnOnce(&str)) -> Result<(), String> {
    let mut starts = 0;
    let mut manager = None;
    let mut running: Option<Started> = None;
    // Time for an overlay that is there to take the launch.
    let mut wait = LOOK_EVERY;
    while !watch.ends_within(wait) {
        wait = LOOK_EVERY;
        if let Some(why) = watch.out_of_reach() {
            watch.withdraw();
            tell(why);
            return Err(format!("{why} The Xbox button is the Library's"));
        }
        if let Some(started) = &mut running {
            match started.ended(watch) {
                // Still coming up, or it has the launch.
                Ok(None) => continue,
                Ok(Some(unavailable)) => {
                    running = None;
                    if unavailable && !watch.registered() {
                        return Err(format!(
                            "this desktop cannot show it; {} says why",
                            program.log.display()
                        ));
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        if watch.is_suspended() {
            // It may go for lack of games: the next one is not a crash.
            starts = 0;
            continue;
        }
        if watch.registered() {
            continue;
        }
        if starts == MOST_STARTS {
            return Err(format!("it stopped {starts} times"));
        }
        let manager =
            *manager.get_or_insert_with(|| program.as_service && has_manager(watch, program));
        if watch.ends_within(Duration::ZERO) {
            break;
        }
        starts += 1;
        let failed = |e| format!("{}: {e}", program.path.display());
        running = Some(if manager {
            // The desktop takes a program's name from its unit's.
            let unit = format!("app-{APP_ID}@{}{starts}.service", watch.id());
            let mut command = program.service(std::env::vars_os(), &unit, false);
            ends_with_us(&mut command, libc::SIGKILL);
            let waiter = command.spawn().map_err(failed)?;
            Started::Service { unit, waiter }
        } else {
            let mut command = program.command(std::env::vars_os());
            ends_with_us(&mut command, libc::SIGTERM);
            Started::Child(command.spawn().map_err(failed)?)
        });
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
            mount: None,
            // Never the service manager of whoever runs the tests.
            as_service: false,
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
    fn nothing_of_the_launchs_mount_goes_to_an_overlay_with_its_own() {
        let env = [
            ("PATH", "/tmp/.mount_a/usr/bin:/usr/bin:/bin"),
            ("XDG_DATA_DIRS", "/tmp/.mount_a/usr/share"),
            ("XODUS_CLI_DIR", "/tmp/.mount_a/usr/lib/ferestre/client"),
            ("XODUS_REPO_DIR", "/tmp/.mount_abc/tree"),
            ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus"),
            ("FERESTRE_PACKAGE_VERSION", "v1"),
        ];
        let passed = |mount: Option<&str>| {
            let program = Program {
                path: "/x".into(),
                args: Vec::new(),
                log: "/x.log".into(),
                mount: mount.map(PathBuf::from),
                as_service: false,
            };
            program.environment(env.iter().map(|(k, v)| (k.into(), v.into())))
        };
        assert_eq!(passed(None).len(), env.len());
        let expected: Vec<(OsString, OsString)> = [
            ("PATH", "/usr/bin:/bin"),
            // Another folder that only starts the same.
            env[3],
            env[4],
        ]
        .map(|(k, v)| (k.into(), v.into()))
        .into();
        assert_eq!(passed(Some("/tmp/.mount_a")), expected);
    }

    #[test]
    fn a_service_gets_values_by_name_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut program = program(dir.path(), "");
        program.args = vec!["a$b".into()];
        let env = [
            ("https_proxy", "http://me:secret@proxy"),
            ("WINEPREFIX", "/p"),
        ];
        let command = program.service(
            env.iter().map(|(k, v)| (k.into(), v.into())),
            "x.service",
            false,
        );
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(args.contains(&"--setenv=https_proxy"));
        assert!(!args
            .iter()
            .any(|arg| arg.contains("secret") || arg.contains("WINE")));
        let unset = args.iter().find(|arg| arg.contains("UnsetEnvironment="));
        assert!(unset.unwrap().contains(" SWAYSOCK "));
        assert!(!unset.unwrap().contains("https_proxy"));
        assert_eq!(
            args[args.len() - 3..],
            ["--", program.path.to_str().unwrap(), "a$$b"]
        );
    }

    #[test]
    fn an_overlay_that_is_a_child_ends_with_the_launch() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = session(dir.path());
        // One that does not go when asked, with a child of its own.
        let pid = dir.path().join("pid");
        let program = program(
            dir.path(),
            &format!(
                "trap '' TERM\necho $$ > {}\nsleep 60 & wait; wait",
                pid.display()
            ),
        );
        keep_overlay(&mut session, program, |_| {}).unwrap();
        wait_for("it was not started", || {
            std::fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'))
        });
        let pid = std::fs::read_to_string(&pid).unwrap();
        let there = || Path::new("/proc").join(pid.trim()).exists();
        assert!(there());
        drop(session);
        assert!(!there(), "it outlived the launch");
    }

    #[test]
    fn an_overlay_that_crashes_is_started_again_but_not_for_ever() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "kill -SEGV $$");
        let session = session(dir.path());
        keep(&session.watch(), &program, |_| {}).unwrap_err();
        assert_eq!(starts(&program), MOST_STARTS as usize);
    }

    #[test]
    fn one_that_cannot_be_shown_or_is_missing_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut program = program(dir.path(), "exit 1");
        let session = session(dir.path());
        assert!(keep(&session.watch(), &program, |_| {})
            .unwrap_err()
            .contains("overlay.log"));
        assert_eq!(starts(&program), 1);
        program.path = dir.path().join("missing");
        assert!(keep(&session.watch(), &program, |_| {})
            .unwrap_err()
            .contains("missing"));
    }

    #[test]
    fn a_running_overlay_is_used_and_replaced_when_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "exec sleep 5");
        let overlay = Overlay::start(dir.path(), false, || {}).unwrap().unwrap();
        let mut session = session(dir.path());
        keep_overlay(&mut session, program.clone(), |_| {}).unwrap();
        std::thread::sleep(LOOK_EVERY * 3);
        assert_eq!(starts(&program), 0, "there was one already");
        drop(overlay);
        wait_for("it was not started", || starts(&program) == 1);
        drop(session);
    }

    /// Has `scripts/game-session.py` say that the game's window is no X11 one.
    fn wayland(run: &Path, said: &str) -> PathBuf {
        let root = std::fs::read_dir(root(run)).unwrap().flatten();
        let folder = root.map(|entry| entry.path()).find(|path| path.is_dir());
        let folder = folder.unwrap();
        std::fs::write(folder.join(WAYLAND_FILE), said).unwrap();
        folder
    }

    #[test]
    fn a_game_with_a_wayland_window_gives_the_bar_up_for_good() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "");
        let overlay = Overlay::start(dir.path(), false, || {}).unwrap().unwrap();
        let session = session(dir.path());
        wait_for("the launch was not taken", || {
            !overlay.launches().is_empty()
        });
        let folder = wayland(dir.path(), "");
        let mut told = Vec::new();
        let said = keep(&session.watch(), &program, |why| told.push(why.to_string()));
        assert!(said.unwrap_err().contains("Wayland window"));
        assert!(told[0].contains("KDE Plasma 6.8"), "{told:?}");
        wait_for("the overlay still has it", || overlay.launches().is_empty());
        // It does not come back to an overlay that is there, nor start one.
        std::thread::sleep(LOOK_EVERY * 3);
        assert!(overlay.launches().is_empty());
        assert_eq!(starts(&program), 0);
        assert!(folder.is_dir(), "the game still has its folder");
    }

    /// What the player is told about an overlay that does not start.
    fn told_without_a_bar(script: &str, window: impl FnOnce(&Path)) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), script);
        let mut session = session(dir.path());
        let (tell, told) = std::sync::mpsc::channel();
        keep_overlay(&mut session, program, move |why| {
            tell.send(why.to_string()).unwrap();
        })
        .unwrap();
        window(dir.path());
        std::thread::sleep(LOOK_EVERY * 4);
        drop(session);
        told.iter().collect()
    }

    #[test]
    fn without_a_bar_a_game_with_a_wayland_window_says_so() {
        let told = told_without_a_bar("exit 1", |run| {
            wayland(run, "");
        });
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("overlay.log says why"), "{told:?}");
        // Setup steps can come first, and take their time.
        let late = |run: &Path| {
            std::thread::sleep(LOOK_EVERY * 3);
            wayland(run, "");
        };
        assert_eq!(told_without_a_bar("exit 1", late).len(), 1);
        // As before, the launch log alone has it.
        assert!(told_without_a_bar("exit 1", |_| {}).is_empty());
    }

    #[test]
    fn an_overlay_that_finds_wayland_windows_keeps_such_a_game() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "exec sleep 30");
        let mut session = session(dir.path());
        wayland(dir.path(), "");
        let (tell, told) = std::sync::mpsc::channel();
        keep_overlay(&mut session, program.clone(), move |why| {
            tell.send(why.to_string()).unwrap();
        })
        .unwrap();
        // Only an overlay can say that it does not.
        wait_for("none was started", || starts(&program) == 1);
        let overlay = Overlay::start(dir.path(), true, || {}).unwrap().unwrap();
        wait_for("the launch was not taken", || {
            !overlay.launches().is_empty()
        });
        std::thread::sleep(LOOK_EVERY * 3);
        assert_eq!(overlay.launches().len(), 1);
        assert!(told.try_recv().is_err());
        // Unless nobody can tell whose window it is.
        wayland(dir.path(), "hidden");
        wait_for("the overlay still has it", || overlay.launches().is_empty());
        assert!(told.recv().unwrap().contains("Gamescope"));
    }

    #[test]
    fn a_launch_that_ends_starts_nothing_more() {
        let dir = tempfile::tempdir().unwrap();
        let program = program(dir.path(), "");
        let session = session(dir.path());
        let watch = session.watch();
        drop(session);
        let asked = Instant::now();
        keep(&watch, &program, |_| {}).unwrap();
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
