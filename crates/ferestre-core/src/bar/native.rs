//! Games that are Linux programs: which processes are a launch's, and which of
//! them may be its game.
//!
//! A recipe can have a wrapper that runs something else than Wine. That may put
//! the game in a sandbox of its own, with an empty environment and process
//! numbers of its own, so the game cannot be told by the launch's folder in its
//! environment ([`super::DIR_ENV`]) as a program of Wine's can. But outside the
//! sandbox the kernel has it as a descendant of the wrapper, which was given
//! the folder. Nobody can make a parent of a process that did not start it.
//!
//! None of this is asked about a launch that cannot have such a game
//! ([`super::Launch::native`]), nor once Windows programs run in it: a program
//! beside those is a helper, as ever.

use super::{audio, start_time, DIR_ENV};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How far up a process is followed.
const GENERATIONS: usize = 64;
/// What `scripts/game-session.py` and the suspend side call the control group
/// of a game that can be suspended.
const SCOPE: (&str, &str) = ("ferestre-game-", ".scope");

/// Browsers, by the first word of their program's name. A game opens one for a
/// sign-in or its website.
const BROWSERS: &[&str] = &[
    "brave",
    "chrome",
    "chromium",
    "epiphany",
    "falkon",
    "firefox",
    "floorp",
    "google",
    "konqueror",
    "librewolf",
    "microsoft",
    "msedge",
    "opera",
    "qutebrowser",
    "steamwebhelper",
    "vivaldi",
    "waterfox",
    "zen",
];
/// What scripts show their messages with.
const DIALOGS: &[&str] = &["kdialog", "xmessage", "yad", "zenity"];
/// What a wrapper is made of, on the way from the launch to the game.
const TOOLS: &[&str] = &[
    "bash",
    "busybox",
    "bwrap",
    "dash",
    "dbus-run-session",
    "env",
    "flock",
    "gamemoderun",
    "nice",
    "setsid",
    "sh",
    "systemd-inhibit",
    "zsh",
];

/// The folder in the environment a process was started with.
fn own_folder(proc_root: &Path, pid: u32) -> Option<PathBuf> {
    let environ = std::fs::read(proc_root.join(format!("{pid}/environ"))).ok()?;
    environ.split(|b| *b == 0).find_map(|pair| {
        let dir = pair
            .strip_prefix(DIR_ENV.as_bytes())?
            .strip_prefix(b"=".as_slice())?;
        Some(PathBuf::from(OsStr::from_bytes(dir)))
    })
}

/// Whether a process was itself started with this launch's folder. Another
/// user's process cannot be read, and so never was.
pub fn is_marked(proc_root: &Path, pid: u32, folder: &Path) -> bool {
    own_folder(proc_root, pid).is_some_and(|own| own == folder)
}

/// Ferestre's own programs are no launch's, though a launch can have started
/// them.
fn is_ferestre(proc_root: &Path, pid: u32) -> bool {
    std::fs::read_to_string(proc_root.join(format!("{pid}/comm")))
        .is_ok_and(|name| name.starts_with("ferestre"))
}

/// The processes that this one descends from, the nearest first. A parent that
/// is younger than its child has the number of one that is gone.
fn ancestors(proc_root: &Path, pid: u32) -> impl Iterator<Item = u32> + '_ {
    let next = move |(pid, started): (u32, u64)| {
        let above = audio::parent(proc_root, pid).filter(|above| *above > 1 && *above != pid)?;
        let began = start_time(proc_root, above).filter(|began| *began <= started)?;
        Some((above, began))
    };
    let own = start_time(proc_root, pid).map(|started| (pid, started));
    std::iter::successors(own.and_then(next), move |last| next(*last))
        .map(|(pid, _)| pid)
        .take(GENERATIONS)
}

/// The folder of the launch that started a process, whatever it has done to its
/// environment since: that of the nearest process above it that was given one.
/// One that lost its parents is still in the launch's control group, where
/// there is one.
pub fn folder_of(proc_root: &Path, pid: u32) -> Option<PathBuf> {
    let started = start_time(proc_root, pid)?;
    let found = Folders::default().of(proc_root, pid);
    // All of that was about this process, and not one with the same number.
    found.filter(|_| start_time(proc_root, pid) == Some(started))
}

/// The folders of many processes at one moment. Most of them descend from the
/// same few, and each is read once.
#[derive(Default)]
pub struct Folders(RefCell<BTreeMap<u32, Option<Known>>>);

#[derive(Clone)]
struct Known {
    started: u64,
    parent: u32,
    is_ferestre: bool,
    folder: Option<PathBuf>,
}

impl Folders {
    pub fn of(&self, proc_root: &Path, pid: u32) -> Option<PathBuf> {
        let own = self.look(proc_root, pid)?;
        let mut last = own.clone();
        for _ in 0..=GENERATIONS {
            if last.folder.is_some() {
                return last.folder;
            }
            if last.is_ferestre {
                break;
            }
            // A parent that is younger than its child has the number of one
            // that is gone.
            let above = Some(last.parent).filter(|above| *above > 1);
            let above = above.and_then(|above| self.look(proc_root, above));
            match above.filter(|above| above.started <= last.started) {
                Some(above) => last = above,
                None => break,
            }
        }
        (!own.is_ferestre).then(|| folder_of_scope(proc_root, pid))?
    }

    fn look(&self, proc_root: &Path, pid: u32) -> Option<Known> {
        let mut all = self.0.borrow_mut();
        let known = all.entry(pid).or_insert_with(|| {
            let (parent, started) = parent_and_start(proc_root, pid)?;
            Some(Known {
                started,
                parent,
                is_ferestre: is_ferestre(proc_root, pid),
                folder: own_folder(proc_root, pid),
            })
        });
        known.clone()
    }
}

/// Both from one read, which is the slow part: the kernel sums up all threads.
fn parent_and_start(proc_root: &Path, pid: u32) -> Option<(u32, u64)> {
    let stat = std::fs::read(proc_root.join(format!("{pid}/stat"))).ok()?;
    // After the program's name, which may hold anything.
    let after = stat.iter().rposition(|b| *b == b')')?;
    let after = std::str::from_utf8(&stat[after + 1..]).ok()?;
    let mut fields = after.split_ascii_whitespace().skip(1);
    Some((fields.next()?.parse().ok()?, fields.nth(17)?.parse().ok()?))
}

fn folder_of_scope(proc_root: &Path, pid: u32) -> Option<PathBuf> {
    let own = scope(proc_root, pid)?;
    let same = |other: &u32| scope(proc_root, *other).as_ref() == Some(&own);
    processes(proc_root)
        .filter(same)
        .find_map(|other| own_folder(proc_root, other))
}

/// The game's control group that a process is in, or in a part of.
fn scope(proc_root: &Path, pid: u32) -> Option<String> {
    let groups = std::fs::read_to_string(proc_root.join(format!("{pid}/cgroup"))).ok()?;
    let path = groups.lines().find_map(|line| line.strip_prefix("0::"))?;
    let is_scope = |part: &str| part.starts_with(SCOPE.0) && part.ends_with(SCOPE.1);
    let parts: Vec<_> = path.split('/').collect();
    let at = parts.iter().position(|part| is_scope(part))?;
    Some(parts[..=at].join("/"))
}

fn processes(proc_root: &Path) -> impl Iterator<Item = u32> {
    let entries = std::fs::read_dir(proc_root).into_iter().flatten().flatten();
    entries.filter_map(|entry| entry.file_name().to_str()?.parse().ok())
}

pub fn belongs_to(proc_root: &Path, pid: u32, folder: &Path) -> bool {
    folder_of(proc_root, pid).is_some_and(|of| of == folder)
}

/// A process of Wine's in this launch.
fn windows_program(proc_root: &Path, folder: &Path) -> Option<u32> {
    processes(proc_root).find(|pid| is_windows_program_of(proc_root, *pid, folder))
}

fn is_windows_program_of(proc_root: &Path, pid: u32, folder: &Path) -> bool {
    audio::is_windows_program(proc_root, pid) && belongs_to(proc_root, pid, folder)
}

/// For how long it is good enough that there was none.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// Remembers which launches Wine runs in, for who asks often.
#[derive(Default)]
pub struct Wines(RefCell<BTreeMap<PathBuf, (Instant, Option<u32>)>>);

impl Wines {
    /// Whether Wine runs in this launch now. It also does for a moment before
    /// the game starts, to set up the prefix, and that says nothing of the game.
    pub fn runs_in(&self, proc_root: &Path, folder: &Path) -> bool {
        let mut known = self.0.borrow_mut();
        match known.get(folder) {
            Some((_, Some(pid))) if is_windows_program_of(proc_root, *pid, folder) => return true,
            Some((at, None)) if at.elapsed() < LOOK_AGAIN => return false,
            _ => {}
        }
        let found = windows_program(proc_root, folder);
        known.insert(folder.into(), (Instant::now(), found));
        found.is_some()
    }
}

/// The file name of a process's program.
pub(crate) fn program(proc_root: &Path, pid: u32) -> Option<String> {
    let exe = std::fs::read_link(proc_root.join(format!("{pid}/exe"))).ok()?;
    let name = exe.file_name()?.to_string_lossy().into_owned();
    // What an update of the program's files leaves of the link.
    Some(name.trim_end_matches(" (deleted)").to_string())
}

fn is_browser(program: &str) -> bool {
    let first = program.split(['-', '.', '_']).next().unwrap_or(program);
    BROWSERS.iter().any(|name| name.eq_ignore_ascii_case(first))
}

fn is_tool(program: &str) -> bool {
    TOOLS.contains(&program) || program.starts_with("python") || program.starts_with("perl")
}

/// Whether a process of the launch in `folder` may be its game, by what
/// program it is: not one that a game or its wrapper opens beside it. A browser
/// is the game where the wrapper itself runs it, for a game that is played in
/// one, and nothing else has started it. So is one with "crash" in its name,
/// which is a game's as well as a crash reporter's.
pub fn may_be_the_game(proc_root: &Path, pid: u32, folder: &Path) -> bool {
    may_be_a_game(proc_root, pid, |other| belongs_to(proc_root, other, folder))
}

/// The same where `is_ours` says which processes are the launch's.
pub(crate) fn may_be_a_game(proc_root: &Path, pid: u32, is_ours: impl Fn(u32) -> bool) -> bool {
    let Some(name) = program(proc_root, pid) else {
        return false;
    };
    if is_dialog(&name) {
        return false;
    }
    let may_be_beside_it = is_browser(&name) || name.to_ascii_lowercase().contains("crash");
    !may_be_beside_it
        || ancestors(proc_root, pid)
            .take_while(|above| !is_ferestre(proc_root, *above) && is_ours(*above))
            .all(|above| {
                program(proc_root, above).is_some_and(|above| above == name || is_tool(&above))
            })
}

/// What serves a game from beside it, by the first letters of the program's name.
const SERVERS: &[&str] = &[
    "ferestre",
    "game-performance",
    "gamescope",
    "gdbus",
    "powerprofilesctl",
    "sleep",
    "systemd",
    "xdg-dbus-proxy",
];
/// A program that is there for so long is not only a step on the way to the game.
const BEGINS_WITHIN: Duration = Duration::from_secs(5);

/// Whether a Linux program that may be the game has run for a while in the launch that
/// was started with `marker`, a `NAME=value`, in its environment. A sandbox takes that from
/// the game, and only a wrapper knows the game's name. False once Wine runs there.
pub fn has_begun(proc_root: &Path, marker: &str) -> bool {
    let is_marked = |pid: u32| {
        let environ = std::fs::read(proc_root.join(format!("{pid}/environ")));
        environ.is_ok_and(|all| all.split(|b| *b == 0).any(|it| it == marker.as_bytes()))
    };
    let marked: BTreeSet<u32> = processes(proc_root).filter(|pid| is_marked(*pid)).collect();
    let is_ours = |pid| {
        marked.contains(&pid) || ancestors(proc_root, pid).any(|above| marked.contains(&above))
    };
    let ours: Vec<u32> = match marked.is_empty() {
        true => return false,
        false => processes(proc_root).filter(|pid| is_ours(*pid)).collect(),
    };
    // The bar has helpers of its own, and a game may start the window. The launch itself is
    // "ferestre".
    let is_of_ferestre = |pid: u32| {
        let name = std::fs::read_to_string(proc_root.join(format!("{pid}/comm")));
        name.is_ok_and(|name| name.starts_with("ferestre-"))
    };
    let may_be_it = |pid: &&u32| {
        program(proc_root, **pid).is_some_and(|name| {
            !is_tool(&name) && !SERVERS.iter().any(|server| name.starts_with(server))
        }) && may_be_a_game(proc_root, **pid, is_ours)
            && !is_of_ferestre(**pid)
            && !ancestors(proc_root, **pid)
                .take_while(|above| is_ours(*above))
                .any(is_of_ferestre)
    };
    let has_wine = || {
        ours.iter().any(|pid| {
            let cmdline = std::fs::read(proc_root.join(format!("{pid}/cmdline")));
            cmdline.is_ok_and(|it| crate::running::is_of_wine(&it))
                || audio::is_windows_program(proc_root, *pid)
        })
    };
    !has_wine()
        && ours
            .iter()
            .filter(may_be_it)
            .any(|pid| crate::suspend::age(proc_root, &[*pid]) >= BEGINS_WITHIN)
}

/// Whether `pid` was started by `above`, or by what that started, and is
/// another program.
pub fn is_started_by(proc_root: &Path, pid: u32, above: u32) -> bool {
    program(proc_root, pid) != program(proc_root, above) && descends_from(proc_root, pid, above)
}

pub(crate) fn descends_from(proc_root: &Path, pid: u32, above: u32) -> bool {
    ancestors(proc_root, pid).any(|it| it == above)
}

/// Whether it is what scripts show their messages with.
pub(crate) fn is_dialog(program: &str) -> bool {
    DIALOGS.contains(&program)
}

/// The process of this launch that calls itself `pid` in a sandbox with process
/// numbers of its own, and runs `name`. None if another process may mean the
/// same: only one of them can.
pub(super) fn from_inside(proc_root: &Path, folder: &Path, pid: u32, name: &str) -> Option<u32> {
    let says = |other: &u32| {
        let status = std::fs::read_to_string(proc_root.join(format!("{other}/status")));
        status.is_ok_and(|status| {
            let numbers = status.lines().find_map(|line| line.strip_prefix("NSpid:"));
            numbers.and_then(|all| all.split_ascii_whitespace().last()?.parse().ok()) == Some(pid)
        }) && program(proc_root, *other).is_some_and(|program| program == name)
    };
    let mut all = processes(proc_root).filter(says);
    let found = all.next().filter(|_| all.next().is_none())?;
    belongs_to(proc_root, found, folder).then_some(found)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A `/proc` of made-up processes.
    pub(crate) struct Proc(pub tempfile::TempDir);

    impl Proc {
        pub fn new() -> Self {
            Proc(tempfile::tempdir().unwrap())
        }

        pub fn root(&self) -> &Path {
            self.0.path()
        }

        /// One that started at `pid * 10`, with this folder in its environment
        /// or nothing at all.
        pub fn add(&self, pid: u32, parent: u32, exe: &str, folder: Option<&str>) -> PathBuf {
            let dir = self.root().join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let zeros = "0 ".repeat(17);
            let name = exe.rsplit('/').next().unwrap();
            let stat = format!("{pid} ({name}) S {parent} {zeros}{} 0", pid * 10);
            std::fs::write(dir.join("stat"), stat).unwrap();
            std::fs::write(dir.join("comm"), format!("{name}\n")).unwrap();
            std::fs::write(dir.join("cmdline"), format!("{exe}\0")).unwrap();
            let environ = folder.map_or(String::new(), |dir| format!("A=1\0{DIR_ENV}={dir}\0"));
            std::fs::write(dir.join("environ"), environ).unwrap();
            std::fs::write(dir.join("status"), format!("Name:\ta\nNSpid:\t{pid}\n")).unwrap();
            let _ = std::fs::remove_file(dir.join("exe"));
            std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
            dir
        }
    }

    const ONE: &str = "/run/bar/0000000000000001";
    const TWO: &str = "/run/bar/0000000000000002";

    /// A launch with its wrapper, and a game in a sandbox.
    fn sandboxed() -> Proc {
        let proc = Proc::new();
        proc.add(10, 1, "/usr/bin/ferestre", None);
        proc.add(20, 10, "/usr/bin/python3.14", Some(ONE));
        proc.add(30, 20, "/usr/bin/bwrap", Some(ONE));
        proc.add(31, 30, "/usr/bin/bwrap", Some(ONE));
        proc.add(40, 31, "/games/native", None);
        proc.add(41, 40, "/games/native", None);
        proc
    }

    #[test]
    fn a_program_in_a_sandbox_belongs_to_the_launch_that_started_it() {
        let proc = sandboxed();
        let of = |pid| folder_of(proc.root(), pid);
        for pid in [20, 31, 40, 41] {
            assert_eq!(of(pid), Some(ONE.into()), "{pid}");
        }
        assert!(is_marked(proc.root(), 31, Path::new(ONE)));
        assert!(!is_marked(proc.root(), 41, Path::new(ONE)));
        assert!(!belongs_to(proc.root(), 41, Path::new(TWO)));
        assert!(!belongs_to(proc.root(), 41, Path::new("/run/bar")));
        // The launch itself, a stranger, and a number that nobody has.
        proc.add(50, 1, "/games/native", None);
        for pid in [10, 50, 60] {
            assert_eq!(of(pid), None, "{pid}");
        }
        // The nearest one counts: a launch that was started from a game.
        proc.add(42, 41, "/usr/bin/bwrap", Some(TWO));
        proc.add(43, 42, "/games/other", None);
        assert_eq!(of(43), Some(TWO.into()));
    }

    #[test]
    fn a_number_that_was_given_out_again_is_no_parent() {
        let proc = sandboxed();
        // The parent began after its child.
        proc.add(25, 31, "/games/native", None);
        assert_eq!(folder_of(proc.root(), 25), None);
        // Two that name each other end the walk too.
        for (pid, parent) in [(60, 61), (61, 60)] {
            proc.add(pid, parent, "/games/native", None);
        }
        assert_eq!(folder_of(proc.root(), 60), None);
    }

    #[test]
    fn many_at_one_time_are_the_same_as_each_on_its_own() {
        let proc = sandboxed();
        proc.add(50, 1, "/games/native", None);
        let all = Folders::default();
        for pid in [41, 40, 50, 20, 10, 60, 41] {
            let own = folder_of(proc.root(), pid);
            assert_eq!(all.of(proc.root(), pid), own, "{pid}");
        }
    }

    #[test]
    fn a_game_in_a_sandbox_has_begun_once_it_runs_for_a_while() {
        let proc = sandboxed();
        // The window has started the launch.
        proc.add(5, 1, "/usr/bin/ferestre-gui", None);
        proc.add(10, 5, "/usr/bin/ferestre", None);
        let marker = "FERESTRE_LAUNCH_ID=ours";
        // Processes start at ten times their number, in hundredths of a second.
        let at = |seconds: f64| {
            std::fs::write(proc.root().join("uptime"), format!("{seconds} 1.00\n")).unwrap();
            has_begun(proc.root(), marker)
        };
        assert!(!at(60.0), "nothing has the marker");
        let environ = |pid: u32| proc.root().join(format!("{pid}/environ"));
        std::fs::write(environ(10), format!("A=1\0{marker}\0")).unwrap();
        assert!(!at(8.0), "it has only just come");
        assert!(at(10.0));
        // Neither the wrapper nor what serves the game is one.
        for pid in [40, 41] {
            std::fs::remove_dir_all(proc.root().join(pid.to_string())).unwrap();
        }
        proc.add(42, 31, "/usr/bin/xdg-dbus-proxy", None);
        proc.add(43, 10, "/usr/bin/ferestre-overlay", None);
        proc.add(44, 43, "/usr/lib/WebKitWebProcess", None);
        assert!(!at(60.0));
        proc.add(45, 31, "/games/native", None);
        assert!(at(60.0));
        // Wine's games are known by their names.
        proc.add(46, 31, "/opt/files/bin/wineserver", None);
        assert!(!at(60.0));
    }

    #[test]
    fn nothing_that_ferestre_started_is_the_game() {
        let proc = sandboxed();
        // The bar can be the launch's child, and its chat is the bar's. A game
        // can start Ferestre's window.
        proc.add(44, 41, "/usr/bin/ferestre-gui", None);
        proc.add(45, 44, "/usr/bin/viewer", None);
        proc.add(46, 10, "/usr/bin/ferestre-overlay", None);
        proc.add(47, 46, "/usr/lib/WebKitWebProcess", None);
        for pid in 44..48 {
            assert_eq!(folder_of(proc.root(), pid), None, "{pid}");
        }
    }

    #[test]
    fn one_without_parents_is_known_by_its_control_group() {
        let proc = sandboxed();
        let group = |pid: u32, path: &str| {
            let file = proc.root().join(format!("{pid}/cgroup"));
            std::fs::write(file, format!("0::{path}\n")).unwrap();
        };
        let game = "/user.slice/app.slice/ferestre-game-1a2b.scope";
        proc.add(50, 1, "/games/native", None);
        proc.add(51, 1, "/games/native", None);
        group(30, game);
        group(50, &format!("{game}/part"));
        group(51, "/user.slice/app.slice/ferestre-game-9.scope");
        assert_eq!(folder_of(proc.root(), 50), Some(ONE.into()));
        assert_eq!(folder_of(proc.root(), 51), None);
    }

    #[test]
    fn a_browser_is_the_game_only_where_the_wrapper_runs_it() {
        let proc = sandboxed();
        let is = |pid| may_be_the_game(proc.root(), pid, Path::new(ONE));
        assert!(is(41));
        for (pid, exe) in [
            (70, "/usr/lib/firefox/firefox"),
            (71, "/opt/google/chrome/chrome"),
            (72, "/usr/bin/microsoft-edge"),
            (73, "/games/CrashReporter"),
            (74, "/usr/bin/zenity"),
        ] {
            proc.add(pid, 41, exe, None);
            assert!(!is(pid), "{exe}");
        }
        proc.add(75, 41, "/games/firefighter", None);
        assert!(is(75));
        // In place of the game, and a part of itself.
        proc.add(80, 31, "/usr/lib/firefox/firefox", None);
        proc.add(81, 80, "/usr/lib/firefox/firefox", None);
        assert!(is(80) && is(81));
        proc.add(82, 31, "/usr/bin/zenity", None);
        assert!(!is(82));
        proc.add(83, 31, "/games/CrashRacing", None);
        assert!(is(83));
    }

    #[test]
    fn windows_programs_make_it_a_launch_of_wines() {
        let proc = sandboxed();
        let wine = || Wines::default().runs_in(proc.root(), Path::new(ONE));
        proc.add(90, 1, "/wine/bin/wine64-preloader", Some(TWO));
        assert!(!wine());
        proc.add(91, 31, "/wine/bin/wine64-preloader", None);
        assert!(wine());
    }

    #[test]
    fn the_wine_that_sets_up_the_prefix_does_not_count_once_it_is_gone() {
        let proc = sandboxed();
        let wines = Wines::default();
        let wine = || wines.runs_in(proc.root(), Path::new(ONE));
        let setup = proc.add(15, 10, "/wine/bin/wine64-preloader", Some(ONE));
        assert!(wine() && wine());
        std::fs::remove_dir_all(setup).unwrap();
        assert!(!wine());
    }

    #[test]
    fn what_a_sandbox_calls_a_process_is_found_if_only_one_can_be_meant() {
        let proc = sandboxed();
        let calls = |pid: u32, inside: u32| {
            let file = proc.root().join(format!("{pid}/status"));
            std::fs::write(file, format!("Name:\ta\nNSpid:\t{pid}\t{inside}\n")).unwrap();
        };
        let find = |inside| from_inside(proc.root(), Path::new(ONE), inside, "native");
        calls(41, 3);
        assert_eq!(find(3), Some(41));
        assert_eq!(find(4), None);
        assert_eq!(from_inside(proc.root(), Path::new(ONE), 3, "other"), None);
        proc.add(95, 1, "/elsewhere/native", None);
        calls(95, 3);
        assert_eq!(find(3), None);
        calls(95, 5);
        assert_eq!(find(5), None, "it is not of this launch");
    }
}
