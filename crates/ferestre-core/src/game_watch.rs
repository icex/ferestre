//! Keep the screen on for every game, with Ferestre's window closed too.
//!
//! `ferestre run` holds the screen for the games it starts. A game started
//! from the Epic Games Launcher or Steam never passes through it, so
//! something else has to notice that game: a small background process,
//! `ferestre keep-awake-watch`, which the desktop starts at login. It looks
//! for games every few seconds and holds one [`KeepAwake`] while any runs.
//!
//! It watches the games imported from another launcher, every game the Epic
//! Games Launcher runs, imported or not, and the prefixes in Ferestre's own
//! games directory.
//!
//! [`enable`] writes the autostart entry and starts the process. It does so
//! only for an installed Ferestre: a build directory or a download that is
//! about to be deleted must not be started at every login. The window then
//! watches by itself, for as long as it is open.

use crate::keep_awake::{self, KeepAwake};
use crate::paths::Paths;
use crate::recipe::Recipe;
use crate::{detached, epic_games, running};
use anyhow::{Context, Result};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The hidden subcommand the autostart entry runs.
pub const COMMAND: &str = "keep-awake-watch";
const ENTRY: &str = "io.github.icex.ferestre.keep-awake.desktop";
/// Marks an autostart entry Ferestre wrote.
const MARKER: &str = "X-Ferestre-Keep-Awake=1";
const EVERY: Duration = Duration::from_secs(5);
/// A game that restarts itself, or a launcher between a patch and the game,
/// is gone for a moment.
const GONE_FOR: Duration = Duration::from_secs(20);

/// What counts as a game's prefix.
#[derive(Debug, Default)]
struct Watched {
    /// Name and `pfx` folder of each game another launcher runs.
    games: Vec<(String, PathBuf)>,
    /// Folders whose every prefix is a game's.
    roots: Vec<PathBuf>,
}

impl Watched {
    /// Read again at each look, so a game imported meanwhile counts.
    fn load() -> Watched {
        let mut watched = Watched::default();
        if let Ok(paths) = Paths::from_env() {
            let (recipes, _) = Recipe::load_layered_report(&paths.title_dirs());
            watched.games = recipes
                .iter()
                .filter(|r| r.launch.other_launcher().is_some())
                .filter_map(|r| {
                    let pfx = paths.prefix_dir(r).ok()?.join("pfx");
                    Some((r.title.name.clone(), pfx))
                })
                .collect();
            watched.roots.push(paths.games_dir().to_path_buf());
        }
        if let Some(epic) = epic_games::data_dir() {
            watched.roots.push(epic.join("compat/compatdata"));
        }
        watched
    }

    /// The name of the game running in `pfx`, if it is one to stay awake for.
    fn name(&self, pfx: &Path) -> Option<String> {
        if let Some((name, _)) = self.games.iter().find(|(_, p)| running::same_dir(p, pfx)) {
            return Some(name.clone());
        }
        let real = pfx.canonicalize().unwrap_or_else(|_| pfx.to_path_buf());
        let inside = |root: &PathBuf| {
            pfx.starts_with(root) || root.canonicalize().is_ok_and(|r| real.starts_with(r))
        };
        self.roots.iter().any(inside).then(|| {
            // `<root>/<game>/pfx`
            pfx.parent()
                .and_then(Path::file_name)
                .map_or_else(|| "a game".into(), |n| n.to_string_lossy().into_owned())
        })
    }
}

/// The name of a game that is running now.
fn playing() -> Option<String> {
    // The scan is the cheap part: recipes are read only when some Windows
    // program is running.
    let in_use = running::prefixes_in_use(Path::new("/proc"), running::own_uid());
    if in_use.is_empty() {
        return None;
    }
    let watched = Watched::load();
    in_use.iter().find_map(|pfx| watched.name(pfx))
}

/// Watch for as long as this process lives. With `program`, the installed
/// file this was started from: start again from it once it is replaced by an
/// update, and return once it is removed. Neither interrupts a game.
pub fn watch(program: Option<&Path>) {
    let identity = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let started_as = program.and_then(identity);
    let mut held: Option<(KeepAwake, String, Instant)> = None;
    loop {
        match (playing(), &mut held) {
            (Some(_), Some((awake, why, seen))) => {
                *seen = Instant::now();
                awake.retry_screen(why);
            }
            (Some(name), None) => {
                let why = format!("Playing {name}");
                held = Some((keep_awake::hold(&why), why, Instant::now()));
            }
            (None, Some((_, _, seen))) if seen.elapsed() >= GONE_FOR => held = None,
            (None, _) => {}
        }
        if let (None, Some(program)) = (&held, program) {
            match identity(program) {
                None => return,
                now if now != started_as => {
                    // Only returns when it failed; the old code goes on.
                    let error = background_command(program).exec();
                    eprintln!("-- could not restart the updated {COMMAND}: {error}");
                }
                _ => {}
            }
        }
        std::thread::sleep(EVERY);
    }
}

/// `keep-awake-watch`: [`watch`], once per user.
pub fn run_in_background() -> Result<()> {
    if disabled() {
        return Ok(());
    }
    let lock = Paths::from_env()?.state_dir().join("keep-awake.lock");
    std::fs::create_dir_all(lock.parent().context("no state directory")?)?;
    let Some(_only_one) = running::try_lock(&lock)? else {
        return Ok(());
    };
    watch(installed_program().as_deref());
    Ok(())
}

fn disabled() -> bool {
    std::env::var_os("FERESTRE_NO_KEEP_AWAKE").is_some()
}

/// The command line program of an installed Ferestre: the AppImage in
/// `~/.local/bin`, or a `ferestre` installed there or by a package.
fn installed_program() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
    let program = crate::updater::current_image()
        .or_else(|| Some(std::env::current_exe().ok()?.with_file_name("ferestre")))?;
    is_installed(&program, &home).then_some(program)
}

fn is_installed(program: &Path, home: &Path) -> bool {
    let dir = program.parent();
    program.is_file()
        && [
            home.join(".local/bin"),
            "/usr/bin".into(),
            "/usr/local/bin".into(),
        ]
        .iter()
        .any(|d| dir == Some(d))
}

/// Start at login and now, from the installed Ferestre this process belongs
/// to. False when there is none, or the user switched the entry off.
pub fn enable_installed() -> bool {
    if disabled() {
        return false;
    }
    installed_program().is_some_and(|program| match enable(&program) {
        Ok(on) => on,
        Err(e) => {
            eprintln!("-- could not set up the background keep-awake: {e:#}");
            false
        }
    })
}

/// Write the autostart entry for `program` and start it now. False when the
/// user switched the entry off in the desktop's settings.
pub fn enable(program: &Path) -> Result<bool> {
    if disabled() || !write_entry(&entry_path()?, program)? {
        return Ok(false);
    }
    background_command(program)
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {}", program.display()))
        .map(|mut child| {
            // One that finds another already watching exits at once.
            std::thread::spawn(move || child.wait());
            true
        })
}

/// Remove the autostart entry, if Ferestre wrote it. The running process
/// ends by itself when its program is removed.
pub fn remove_entry(config_dir: &Path) -> Result<Option<PathBuf>> {
    let path = config_dir.join("autostart").join(ENTRY);
    match std::fs::read_to_string(&path) {
        Ok(text) if text.lines().any(|l| l == MARKER) => {
            std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
            Ok(Some(path))
        }
        _ => Ok(None),
    }
}

fn background_command(program: &Path) -> Command {
    // Without the variables of the AppImage mount this process runs from, and
    // without what would keep that mounted.
    let mut command = crate::updater::image_command(program);
    detached::without_our_files(&mut command)
        .arg(COMMAND)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// `$XDG_CONFIG_HOME`, default `~/.config`.
pub fn config_home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(dir);
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".config"))
}

fn entry_path() -> Result<PathBuf> {
    Ok(config_home()?.join("autostart").join(ENTRY))
}

fn write_entry(path: &Path, program: &Path) -> Result<bool> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    // How desktops record "off" for an autostart entry.
    let off = |l: &str| {
        let l = l.replace(' ', "").to_ascii_lowercase();
        l == "hidden=true" || l == "x-gnome-autostart-enabled=false"
    };
    if old.lines().any(off) {
        return Ok(false);
    }
    let program = program
        .to_str()
        .filter(|p| !p.contains(['\n', '\r']))
        .context("the install path cannot be named in a desktop entry")?;
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Ferestre keep awake\n\
         Comment=Keeps the screen on while a game runs\nIcon=io.github.icex.ferestre\n\
         Exec={} {COMMAND}\nNoDisplay=true\n{MARKER}\n",
        exec_quote(program)
    );
    if old != text {
        let dir = path.parent().context("no autostart directory")?;
        std::fs::create_dir_all(dir)?;
        let part = path.with_extension(format!("{}.part", std::process::id()));
        std::fs::write(&part, text)
            .and_then(|()| std::fs::rename(&part, path))
            .inspect_err(|_| drop(std::fs::remove_file(&part)))
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(true)
}

/// One `Exec=` argument, quoted the way the Desktop Entry spec requires when
/// it has to be: inside double quotes, `"`, `` ` ``, `$` and `\` take a
/// backslash, and then the string-value escaping doubles every backslash.
pub fn exec_quote(arg: &str) -> String {
    let plain = arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@".contains(c));
    if plain {
        return arg.to_string();
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    #[test]
    fn imported_epic_and_own_games_count_and_other_prefixes_do_not() {
        let watched = Watched {
            games: vec![("Cyberpunk 2077".into(), "/steam/compatdata/9/pfx".into())],
            roots: vec!["/epic/compat/compatdata".into(), "/games".into()],
        };
        let name = |p: &str| watched.name(Path::new(p));
        assert_eq!(
            name("/steam/compatdata/9/pfx/").as_deref(),
            Some("Cyberpunk 2077")
        );
        assert_eq!(
            name("/epic/compat/compatdata/Fortnite/pfx/").as_deref(),
            Some("Fortnite")
        );
        assert_eq!(
            name("/games/halo-proton/pfx").as_deref(),
            Some("halo-proton")
        );
        assert_eq!(name("/steam/compatdata/10/pfx"), None);
        assert_eq!(name("/home/u/.wine"), None);
        assert_eq!(name("/games-old/x/pfx"), None);
    }

    #[test]
    fn the_autostart_entry_is_written_once_and_stays_off_when_switched_off() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("autostart").join(ENTRY);
        assert!(write_entry(&path, Path::new("/home/a b/.local/bin/ferestre.AppImage")).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\nExec=\"/home/a b/.local/bin/ferestre.AppImage\" keep-awake-watch\n"),
            "{text}"
        );
        // A moved install is followed.
        assert!(write_entry(&path, Path::new("/usr/bin/ferestre")).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\nExec=/usr/bin/ferestre keep-awake-watch\n"));

        let off = format!("{text}Hidden=true\n");
        std::fs::write(&path, &off).unwrap();
        assert!(!write_entry(&path, Path::new("/usr/bin/ferestre")).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), off);

        assert_eq!(remove_entry(tmp.path()).unwrap(), Some(path.clone()));
        std::fs::write(&path, "[Desktop Entry]\nName=mine\n").unwrap();
        assert_eq!(remove_entry(tmp.path()).unwrap(), None);
        assert!(path.is_file());
    }

    /// The AppImage runtime leaves one open that keeps the image mounted.
    #[test]
    fn the_watcher_gets_none_of_our_open_files() {
        let tmp = tempfile::tempdir().unwrap();
        let ours = std::fs::File::create(tmp.path().join("ours")).unwrap();
        // Safety: it changes a flag of a file that is open here.
        assert_eq!(
            unsafe { libc::fcntl(ours.as_raw_fd(), libc::F_SETFD, 0) },
            0
        );
        let look = "for open in /proc/$$/fd/*; do [ $open -ef ours ] && exit 1; done; exit 0";
        std::fs::write(tmp.path().join(COMMAND), look).unwrap();
        let has_none = |command: &mut Command| {
            let status = command.current_dir(tmp.path()).status();
            status.unwrap().success()
        };
        let sh = Path::new("/bin/sh");
        assert!(!has_none(Command::new(sh).arg(COMMAND)));
        assert!(has_none(&mut background_command(sh)));
    }

    #[test]
    fn only_an_installed_program_is_started_at_login() {
        let home = tempfile::tempdir().unwrap();
        let make = |dir: &str| {
            let dir = home.path().join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("ferestre.AppImage");
            std::fs::write(&file, b"x").unwrap();
            file
        };
        assert!(is_installed(&make(".local/bin"), home.path()));
        assert!(!is_installed(&make("Downloads"), home.path()));
        assert!(!is_installed(&make("src/target/debug"), home.path()));
        assert!(!is_installed(
            &home.path().join(".local/bin/gone"),
            home.path()
        ));
    }
}
