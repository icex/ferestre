//! From one game to the next: what the bar's Games does once the player has
//! said yes.
//!
//! [`Overlay::make_room`] asks the running game to close, as the window's Stop
//! does, and [`play`] then asks Ferestre's window for the other one, as its own
//! Play button would. The window asks whatever there is to ask first.

use super::overlay::Overlay;
use super::start::Program;
use super::*;
use crate::paths::Paths;
use crate::recipe::is_store_product_id;
use crate::suspend::{Games, State, MOVES_WITHIN};
use crate::{deadline, detached, local, running, steam};
use std::ffi::{OsStr, OsString};

/// How long a game gets to save and close before nothing is started.
pub const MAKE_ROOM: Duration = Duration::from_secs(30);
/// How long the running game may take to stand still, after its bar has closed.
pub const SET_ASIDE: Duration = Duration::from_secs(20);
/// How long the service manager may take to start the window.
const MANAGER_ANSWER: Duration = Duration::from_secs(5);

/// How long after the bar has begun to change the game the next one may take to
/// be asked for: until the first one stands still and its memory is out, and a
/// minute more for the window to open.
const CHANGES_WITHIN: Duration =
    Duration::from_secs(SET_ASIDE.as_secs() + MOVES_WITHIN.as_secs() + 60);

fn change_file(paths: &Paths) -> PathBuf {
    paths.state_dir().join("next-game")
}

/// Another game is about to take this one's place, so that Ferestre's window
/// does not come to the front between the two.
pub fn begin_change(paths: &Paths) {
    if let Err(error) = std::fs::write(change_file(paths), "") {
        eprintln!("ferestre: {}: {error}", change_file(paths).display());
    }
}

/// The next game was asked for, or will not be.
pub fn end_change(paths: &Paths) {
    let _ = std::fs::remove_file(change_file(paths));
}

pub fn is_changing(paths: &Paths) -> bool {
    let began = std::fs::metadata(change_file(paths)).and_then(|file| file.modified());
    // An error is a time that lies ahead.
    began.is_ok_and(|at| at.elapsed().is_ok_and(|ago| ago < CHANGES_WITHIN))
}

/// Why there is no room for another game. The running one goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRoom {
    /// There is no way to ask it.
    Unavailable,
    /// It did not take the request: it is still starting, has no window, or
    /// its launch is not connected.
    NotAsked,
    /// It was not suspended. Its launch tells the player why.
    NotSuspended,
    /// It was asked and is still there. It may be asking the player something,
    /// and may yet close.
    StillOpen,
}

impl Overlay {
    /// The same by suspending this launch's game, once the bar has closed.
    pub fn set_aside(&self, launch: &Launch, limit: Duration) -> Result<(), NoRoom> {
        let paths = Paths::from_env().map_err(|_| NoRoom::NotSuspended)?;
        self.request_suspend(&launch.id);
        wait_until_aside(&Games::of(&paths), &launch.product_id, limit)
    }

    /// Make room for the next game: ask launch `id`'s game to close, and wait
    /// up to `limit` ([`MAKE_ROOM`]) until it has. Blocking. It is never ended
    /// for staying open.
    pub fn make_room(&self, id: &str, limit: Duration) -> Result<(), NoRoom> {
        let by = Instant::now() + limit;
        let folder = self.folder_of(id);
        let is_connected = self.folder(id).is_some();
        let answer = self.request_stop(id, limit);
        // The launch hangs up a moment before it is gone, and so does one that
        // only connects anew. Its folder tells the two apart: the process of
        // one that is over may still wait for this one to end.
        loop {
            if is_over(&folder) {
                return Ok(());
            }
            match answer {
                Ok(StopResult::Unavailable) => return Err(NoRoom::Unavailable),
                Ok(StopResult::Nothing) => return Err(NoRoom::NotAsked),
                _ if !is_connected => return Err(NoRoom::NotAsked),
                _ if Instant::now() >= by => return Err(NoRoom::StillOpen),
                _ => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

/// Until the game is suspended for good, or has ended. It has to stand still
/// within `limit`.
fn wait_until_aside(games: &Games, product_id: &str, limit: Duration) -> Result<(), NoRoom> {
    let by = Instant::now() + limit;
    loop {
        let Some(game) = games.find(product_id) else {
            return Ok(());
        };
        if game.state == State::Suspended || game.is_moving() || Instant::now() >= by {
            return match games.finish_suspend(&game.record.id) {
                Ok(true) => Ok(()),
                _ if games.find(product_id).is_none() => Ok(()),
                // Its window came back, or it took too long.
                _ => Err(NoRoom::NotSuspended),
            };
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether the launch with this folder has ended, and its game too. A launch
/// that was killed leaves the folder, and its game may go on.
fn is_over(folder: &Path) -> bool {
    match super::launch::hold(folder) {
        Ok(Some(_)) => !running::runs_with(Path::new("/proc"), running::own_uid(), DIR_ENV, folder),
        Ok(None) => false,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Ask Ferestre's window to play a title, as its Play button does. The window
/// is started if there is none. Blocking, but not until the game starts.
pub fn play(paths: &Paths, product_id: &str) -> std::io::Result<()> {
    if !is_store_product_id(product_id) && !local::is_local_id(product_id) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    start_ferestre(paths, &["bar", "play", product_id])
}

/// Start `ferestre` with `args`, apart from this process and for as long as it
/// takes, with the desktop session's environment.
pub(crate) fn start_ferestre(paths: &Paths, args: &[&str]) -> std::io::Result<()> {
    let program = ferestre(paths, args)?;
    let unit = format!("app-{APP_ID}@{}.service", super::launch::new_id()?);
    let manager = OsStr::new("systemd-run");
    start(&program, manager, &unit, std::env::vars_os().collect())
}

/// `ferestre`, from the AppImage where this runs from one: this process, and
/// with it this mount, may go long before that one does.
fn ferestre(paths: &Paths, args: &[&str]) -> std::io::Result<Program> {
    let own = std::env::current_exe()?.with_file_name("ferestre");
    let var = |name| paths.var(name).map(OsStr::new);
    let path = steam::shortcut_program(var("APPIMAGE"), var("APPDIR"), &own);
    Ok(Program {
        mount: (path != own)
            .then(|| paths.var("APPDIR").map(PathBuf::from))
            .flatten(),
        path,
        args: args.iter().map(|arg| arg.to_string()).collect(),
        log: paths.state_dir().join("overlay.log"),
        as_service: true,
    })
}

/// The window must outlast the bar, which goes soon after its last game, and
/// systemd ends everything in a service that ends. So it gets one of its own,
/// with the session's environment, as from the desktop's menu. Without systemd
/// it is started from here.
fn start(
    program: &Program,
    manager: &OsStr,
    unit: &str,
    env: Vec<(OsString, OsString)>,
) -> std::io::Result<()> {
    let mut service = program.lasting_service(manager, unit, env.iter().cloned());
    match deadline::status(&mut service, MANAGER_ANSWER) {
        Ok(status) if status.success() => return Ok(()),
        // It may still start it, and a second one would ask for the game again.
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Err(e),
        _ => {}
    }
    let mut command = program.command(env.into_iter());
    let mut child = detached::without_our_files(&mut command).spawn()?;
    std::thread::Builder::new()
        .name("bar-play".into())
        .spawn(move || child.wait())
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;

    const ID: &str = "0123456789abcdef";

    /// A launch in a process of its own. It answers a stop with `result`, and
    /// ends `after` that many seconds.
    fn launch(run: &Path, can_stop: bool, result: &str, after: f32) -> Child {
        let script = r#"
import fcntl, json, os, shutil, socket, sys, time
held = os.open(sys.argv[6], os.O_RDONLY)
fcntl.flock(held, fcntl.LOCK_EX)
stat = open('/proc/self/stat').read().rsplit(')', 1)[1].split()
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
def send(message):
    s.sendall(json.dumps(message).encode() + b'\n')
send({'type': 'register', 'version': 1, 'launch': {
    'id': sys.argv[2], 'pid': os.getpid(), 'start_time': int(stat[19]),
    'name': 'Fixture', 'product_id': 'X', 'can_stop': sys.argv[3] == 'true'}})
s.recv(1000)
print('ready', flush=True)
stop = json.loads(s.recv(1000))
assert stop['type'] == 'stop', stop
if sys.argv[4] not in ('', 'over'):
    send({'type': 'stop-result', 'request': stop['request'], 'result': sys.argv[4]})
# As `ferestre run` does, a moment before it ends.
s.shutdown(socket.SHUT_RDWR)
if sys.argv[4] == 'over':
    shutil.rmtree(sys.argv[6])
time.sleep(float(sys.argv[5]))
"#;
        make_private(&root(run).join(ID)).unwrap();
        let mut child = Command::new("python3")
            .args(["-c", script])
            .arg(root(run).join(OVERLAY_SOCKET))
            .args([ID, &can_stop.to_string(), result, &after.to_string()])
            .arg(root(run).join(ID))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = [0; 6];
        let out = child.stdout.as_mut().unwrap();
        out.read_exact(&mut line).unwrap();
        child
    }

    /// What came of making room for the next game, and how long it took.
    fn room(can_stop: bool, result: &str, after: f32) -> (Result<(), NoRoom>, Duration, bool) {
        let run = tempfile::tempdir().unwrap();
        let overlay = Arc::new(Overlay::start(run.path(), false, || {}).unwrap().unwrap());
        let mut child = launch(run.path(), can_stop, result, after);
        let started = Instant::now();
        let made = overlay.make_room(ID, Duration::from_secs(3));
        let took = started.elapsed();
        let goes_on = matches!(child.try_wait(), Ok(None));
        let _ = child.kill();
        let _ = child.wait();
        (made, took, goes_on)
    }

    #[test]
    fn there_is_room_once_the_game_has_closed_and_not_before() {
        let (made, took, goes_on) = room(true, "asked", 0.6);
        assert_eq!(made, Ok(()));
        assert!(took >= Duration::from_millis(500), "too early: {took:?}");
        assert!(!goes_on);
        // One that closes at once may not come to answer.
        assert_eq!(room(true, "", 0.2).0, Ok(()));
    }

    /// Without systemd the bar is the launch's child, which it waits for.
    #[test]
    fn a_launch_that_waits_for_the_bar_to_end_is_over_too() {
        let (made, took, goes_on) = room(true, "over", 60.0);
        assert_eq!(made, Ok(()));
        assert!(took < Duration::from_secs(3), "waited for it: {took:?}");
        assert!(goes_on);
    }

    #[test]
    fn a_game_that_stays_open_makes_no_room_and_goes_on() {
        let (made, took, goes_on) = room(true, "asked", 60.0);
        assert_eq!(made, Err(NoRoom::StillOpen));
        assert!(took >= Duration::from_secs(3));
        assert!(goes_on, "it was ended");
        for (can_stop, result, why) in [
            (true, "nothing", NoRoom::NotAsked),
            (true, "unavailable", NoRoom::Unavailable),
            (false, "", NoRoom::Unavailable),
        ] {
            let (made, took, goes_on) = room(can_stop, result, 60.0);
            assert_eq!(made, Err(why));
            assert!(took < Duration::from_secs(3), "waited for nothing");
            assert!(goes_on, "it was ended");
        }
    }

    #[test]
    fn a_game_without_its_launch_is_in_the_way_until_it_closes() {
        use std::os::unix::process::CommandExt;
        let run = tempfile::tempdir().unwrap();
        let overlay = Overlay::start(run.path(), false, || {}).unwrap().unwrap();
        let mut child = launch(run.path(), true, "asked", 60.0);
        let mut game = Command::new("sleep")
            .arg0(r"C:\Game\Game.exe")
            .arg("60")
            .env(DIR_ENV, root(run.path()).join(ID))
            .spawn()
            .unwrap();
        // The launch does not connect again after this one.
        let limit = Duration::from_millis(500);
        assert_eq!(overlay.make_room(ID, limit), Err(NoRoom::StillOpen));
        let by = Instant::now() + Duration::from_secs(5);
        while overlay.folder(ID).is_some() && Instant::now() < by {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(overlay.make_room(ID, limit), Err(NoRoom::NotAsked));
        // As when it is killed.
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(overlay.make_room(ID, limit), Err(NoRoom::NotAsked));
        game.kill().unwrap();
        game.wait().unwrap();
        assert_eq!(overlay.make_room(ID, limit), Ok(()));
    }

    /// The launch would tell why, and nothing else is started.
    #[test]
    fn a_game_that_is_not_suspended_makes_no_room() {
        let run = tempfile::tempdir().unwrap();
        let env = crate::paths::Env::from_map([
            ("HOME", "/nonexistent"),
            ("XDG_STATE_HOME", run.path().to_str().unwrap()),
        ]);
        let games = Games::of(&Paths::resolve(&env).unwrap());
        let limit = Duration::from_millis(200);
        let id = "LOCAL-FIXTURE";
        assert_eq!(wait_until_aside(&games, id, limit), Ok(()));
        let details = crate::suspend::Details {
            product_id: id.into(),
            name: "Fixture".into(),
            prefix: run.path().join("pfx"),
            player: None,
            native: false,
            refused: Some("It runs.".into()),
            room: None,
        };
        let _running = crate::suspend::Launch::begin(games.clone(), details).unwrap();
        let waited = wait_until_aside(&games, id, limit);
        assert_eq!(waited, Err(NoRoom::NotSuspended));
    }

    #[test]
    fn a_change_of_games_that_was_left_behind_is_over_in_the_end() {
        let state = tempfile::tempdir().unwrap();
        let env = crate::paths::Env::from_map([
            ("HOME", "/nonexistent"),
            ("XDG_STATE_HOME", state.path().to_str().unwrap()),
        ]);
        let paths = Paths::resolve(&env).unwrap();
        std::fs::create_dir_all(paths.state_dir()).unwrap();
        assert!(!is_changing(&paths));
        begin_change(&paths);
        assert!(is_changing(&paths));
        let began = std::time::SystemTime::now() - CHANGES_WITHIN;
        let file = std::fs::File::options()
            .write(true)
            .open(change_file(&paths))
            .unwrap();
        file.set_modified(began).unwrap();
        assert!(!is_changing(&paths));
        begin_change(&paths);
        end_change(&paths);
        assert!(!is_changing(&paths));
    }

    #[test]
    fn there_is_room_where_nothing_runs() {
        let run = tempfile::tempdir().unwrap();
        let overlay = Overlay::start(run.path(), false, || {}).unwrap().unwrap();
        assert_eq!(overlay.make_room(ID, MAKE_ROOM), Ok(()));
    }

    fn script(path: &Path, text: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// What the window and the service manager were called with, the manager
    /// ending with `code`.
    fn asked(code: Option<u8>) -> (String, String) {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        script(
            &at("ferestre"),
            "echo \"$@\" $SECRET $https_proxy >window.part\nmv window.part window",
        );
        if let Some(code) = code {
            script(
                &at("systemd-run"),
                &format!("echo \"$@\" >manager\nexit {code}"),
            );
        }
        // Both write where they are.
        for name in ["ferestre", "systemd-run"] {
            if let Ok(text) = std::fs::read_to_string(at(name)) {
                let there = format!("#!/bin/sh\ncd '{}'\n", dir.path().display());
                std::fs::write(at(name), text.replacen("#!/bin/sh\n", &there, 1)).unwrap();
            }
        }
        let program = Program {
            path: at("ferestre"),
            args: vec!["bar".into(), "play".into(), "9ZZNEXTGAME1".into()],
            log: at("overlay.log"),
            mount: None,
            as_service: true,
        };
        let env = [
            ("PATH", "/usr/bin:/bin"),
            ("SECRET", "x"),
            ("https_proxy", "http://p"),
        ];
        let env = env.map(|(k, v)| (k.into(), v.into())).to_vec();
        start(
            &program,
            at("systemd-run").as_os_str(),
            "app-x@1.service",
            env,
        )
        .unwrap();
        let read = |name: &str| std::fs::read_to_string(at(name)).unwrap_or_default();
        if code != Some(0) {
            let by = Instant::now() + Duration::from_secs(10);
            while !at("window").exists() && Instant::now() < by {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        (read("manager"), read("window"))
    }

    #[test]
    fn the_window_gets_a_service_that_lasts_as_long_as_its_games() {
        let (manager, window) = asked(Some(0));
        assert!(manager.contains("--unit=app-x@1.service"), "{manager}");
        assert!(manager.contains("--property=ExitType=cgroup"), "{manager}");
        assert!(manager.contains("--setenv=https_proxy "), "{manager}");
        assert!(!manager.contains("http://p"), "{manager}");
        assert!(!manager.contains("SECRET"), "{manager}");
        assert!(manager
            .trim_end()
            .ends_with("ferestre bar play 9ZZNEXTGAME1"));
        assert_eq!(window, "", "started twice");
    }

    #[test]
    fn without_systemd_the_window_is_started_from_here() {
        for code in [None, Some(1)] {
            assert_eq!(
                asked(code).1,
                "bar play 9ZZNEXTGAME1 http://p\n",
                "{code:?}"
            );
        }
    }

    #[test]
    fn only_a_product_is_asked_for() {
        let env = crate::paths::Env::from_map([("HOME", "/nonexistent")]);
        let paths = Paths::resolve(&env).unwrap();
        for id in ["", "--force", "9ZZ NEXT", "../x", "LOCAL-a b"] {
            let refused = play(&paths, id).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput, "{id}");
        }
    }
}
