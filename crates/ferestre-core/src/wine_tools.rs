//! Wine's settings window and winetricks, for the Wine prefix of one game.
//!
//! `ferestre wine-config` and `ferestre winetricks` open them, and the window's
//! "Edit launch settings" does so through these. Both hold the same claim on the
//! prefix as a launch ([`running::claim_prefix`]), with their name in it, so that
//! a launch can say what it is that is in its way.

use crate::client_deps::Family;
use crate::launch::{STEAM_ENVIRONMENT, STEAM_IDENTITY};
use crate::{bar, running, suspend};
use anyhow::Result;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use x11rb::protocol::res::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, MapState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    WineConfiguration,
    Winetricks,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::WineConfiguration => "Wine configuration",
            Tool::Winetricks => "Winetricks",
        }
    }

    /// The `ferestre` command that opens it.
    pub fn command(self) -> &'static str {
        match self {
            Tool::WineConfiguration => "wine-config",
            Tool::Winetricks => "winetricks",
        }
    }

    /// Where its output goes, beside the game's launch log.
    pub fn log(self, launch_log: &Path) -> PathBuf {
        let name = launch_log.file_stem().unwrap_or_default().to_string_lossy();
        let game = name.strip_suffix("-launch").unwrap_or(&name);
        launch_log.with_file_name(format!("{game}-{}.log", self.command()))
    }
}

/// Write into a claimed prefix's lock file which tool holds it.
pub fn sign(claim: &mut std::fs::File, tool: Tool) -> std::io::Result<()> {
    let pid = std::process::id();
    let started = bar::start_time(Path::new("/proc"), pid).unwrap_or_default();
    claim.set_len(0)?;
    writeln!(claim, "{pid} {started} {}", tool.name())
}

/// The tool that is open in `prefix`, the folder that holds `pfx`. What a tool
/// or a launch has left in the lock file does not count.
pub fn open_in(prefix: &Path) -> Option<String> {
    let text = std::fs::read_to_string(prefix.join(running::RUN_LOCK)).ok()?;
    let mut parts = text.trim().splitn(3, ' ');
    let pid = parts.next()?.parse().ok()?;
    let started = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    (bar::start_time(Path::new("/proc"), pid) == Some(started)).then(|| name.to_string())
}

/// What a launch says when a tool is open in the game's prefix.
pub fn launch_refusal(tool: &str, name: &str) -> String {
    format!("{tool} is open for {name}. Close it, then start the game.")
}

/// Why no tool can be opened in `prefix` now: one is open, or something runs or
/// is suspended there. A game reads its settings when it starts, and a
/// suspended one stands still with the Wine server that a tool would need.
pub fn refusal(games: &[suspend::Game], prefix: &Path, name: &str) -> Option<String> {
    if let Some(tool) = open_in(prefix) {
        return Some(format!("{tool} is open for this game's Wine prefix."));
    }
    let pfx = prefix.join("pfx");
    let there: Vec<_> = (games.iter())
        .filter(|game| running::same_dir(&game.record.prefix, &pfx))
        .collect();
    let in_state = |state| there.iter().find(|game| game.state == state);
    if let Some(game) = in_state(suspend::State::Suspended) {
        let name = &game.record.name;
        return Some(format!("{name} is suspended. Resume it or end it first."));
    }
    let runs = |name: &str| Some(format!("{name} is running. Close it first."));
    if let Some(game) = in_state(suspend::State::Running) {
        return runs(&game.record.name);
    }
    let images = running::running_in(&pfx);
    if !images.is_empty() {
        let images = images.join(", ");
        return Some(format!(
            "{images} runs in this game's Wine prefix. Close it first."
        ));
    }
    // One in a container that cannot be looked into.
    if running::in_use(&pfx) {
        return runs(name);
    }
    None
}

/// The programs that winetricks and its window need and that `has` does not
/// find.
pub fn missing(has: impl Fn(&str) -> bool) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if !has("winetricks") {
        missing.push("winetricks");
    }
    if !has("zenity") && !has("kdialog") {
        missing.push("zenity");
    }
    if !has("cabextract") {
        missing.push("cabextract");
    }
    missing
}

/// Whether `name` is a program in one of the folders of `path`.
pub fn is_in(path: Option<&OsStr>, name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_some_and(|path| {
        std::env::split_paths(path)
            .map(|dir| dir.join(name))
            .filter_map(|file| std::fs::metadata(file).ok())
            .any(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    })
}

/// How to install what is [`missing`]. The packages have the programs' names on
/// every distribution that Ferestre knows.
pub fn how_to_install(missing: &[&str], family: Option<Family>) -> String {
    let what = match missing {
        ["winetricks", ..] => "Winetricks is not installed.".to_string(),
        _ => format!("Winetricks needs {}.", missing.join(" and ")),
    };
    let packages = missing.join(" ");
    let note = family.and_then(Family::note);
    let note = note.map(|note| format!(" {note}.")).unwrap_or_default();
    match family.and_then(|family| family.install_command(&packages)) {
        Some(command) => format!("{what} To install it, run in a terminal: {command}.{note}"),
        None => format!(
            "{what} Install {} with your distribution's package manager.{note}",
            missing.join(", ")
        ),
    }
}

/// Where Linux programs of 32 bits find the loader that starts them.
pub const LOADER_32_BIT: &str = "/lib/ld-linux.so.2";

/// What to do when winetricks cannot work with `runtime`, for want of the
/// system's 32-bit libraries. It has Wine start the 32-bit programs of a prefix,
/// which a game of 64 bits does without.
pub fn lacks_32_bit(runtime: &Path, loader: &Path, family: Option<Family>) -> Option<String> {
    // A Wine without this folder runs such programs by itself.
    let needs = (["files", "dist"].iter())
        .any(|files| runtime.join(files).join("lib/wine/i386-unix").is_dir());
    if !needs || loader.exists() {
        return None;
    }
    let what = "Winetricks needs the 32-bit libraries of your system, which are not installed.";
    // The C library, and what Wine needs to show a window with text.
    let (first, packages) = match family {
        Some(Family::Debian) => (
            "sudo dpkg --add-architecture i386 && sudo apt update && ",
            "libc6:i386 libx11-6:i386 libxext6:i386 libfreetype6:i386",
        ),
        Some(Family::Fedora | Family::FedoraAtomic) => {
            ("", "glibc.i686 libX11.i686 libXext.i686 freetype.i686")
        }
        Some(Family::Arch) => ("", "lib32-glibc lib32-libx11 lib32-libxext lib32-freetype2"),
        Some(Family::Suse) => (
            "",
            "glibc-32bit libX11-6-32bit libXext6-32bit libfreetype6-32bit",
        ),
        Some(Family::SteamOs) | None => ("", ""),
    };
    let note = match family {
        Some(Family::Arch) => Some("They are in pacman's multilib repository, which has to be on"),
        family => family.and_then(Family::note),
    };
    let note = note.map(|note| format!(" {note}.")).unwrap_or_default();
    Some(
        match family.and_then(|family| family.install_command(packages)) {
            Some(command) => {
                format!("{what} To install them, run in a terminal: {first}{command}.{note}")
            }
            None => format!("{what} Install them with your distribution's package manager.{note}"),
        },
    )
}

/// The path of `prefix` to give to winetricks, by which it is the same prefix.
/// winetricks writes it into a script and into marked up text, with nothing
/// escaped: "Baldur's Gate" ends its menu before it shows. One with such a
/// character is given through `link`, which stays, as a program that winetricks
/// started may have its name still.
pub fn plain_path(prefix: &Path, link: &Path) -> std::io::Result<PathBuf> {
    let odd = |c: char| "'\"&<>`$\\".contains(c) || c.is_control();
    if !prefix.to_string_lossy().contains(odd) {
        return Ok(prefix.to_path_buf());
    }
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::remove_file(link) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => std::os::unix::fs::symlink(prefix, link)?,
    }
    Ok(link.to_path_buf())
}

/// What the tools get of `env`, Ferestre's own environment: all but what Steam,
/// a game or another Wine has set, and nothing that lies in `mount`, the
/// AppImage. Its libraries, Python and GTK are not those of the system's.
pub fn environment(
    env: impl Iterator<Item = (OsString, OsString)>,
    mount: Option<&Path>,
) -> Vec<(OsString, OsString)> {
    const IMAGE: &[&str] = &["APPDIR", "APPIMAGE", "ARGV0", "OWD"];
    const OTHERS: &[&str] = &["WINE", "FERESTRE_", "XODUS_", "XGR_"];
    let mount = mount.filter(|mount| mount.is_absolute());
    env.filter(|(name, _)| {
        let name = name.to_string_lossy();
        let theirs = OTHERS.iter().any(|start| name.starts_with(start));
        // Its own settings, such as WINETRICKS_DOWNLOADER, are the player's.
        (!theirs || name.starts_with("WINETRICKS_"))
            && ![IMAGE, STEAM_ENVIRONMENT, STEAM_IDENTITY]
                .iter()
                .any(|names| names.contains(&&*name))
    })
    .filter_map(|(name, value)| match mount {
        Some(mount) => Some((name, bar::start::outside(value, mount)?)),
        None => Some((name, value)),
    })
    .collect()
}

/// Where a runtime has its Wine, and the libraries that go with it, in the
/// order Proton has them. Older ones call the folders otherwise.
pub fn wine_of(runtime: &Path) -> Option<(PathBuf, OsString)> {
    let files = ["files", "dist"]
        .map(|name| runtime.join(name))
        .into_iter()
        .find(|files| files.join("bin/wine").is_file())?;
    let libraries = ["lib/x86_64-linux-gnu", "lib/i386-linux-gnu", "lib64", "lib"]
        .map(|name| files.join(name))
        .into_iter()
        .filter(|dir| dir.is_dir());
    let libraries = std::env::join_paths(libraries).ok()?;
    Some((files.join("bin"), libraries))
}

/// Whether one of `pids` shows a window on the X11 desktop.
pub fn shows_window(pids: &[u32]) -> Result<bool> {
    use x11rb::connection::Connection;
    let (conn, screen) = x11rb::connect(None)?;
    conn.res_query_version(1, 2)?.reply()?;
    // A window manager puts a window into one of its own.
    let mut look_in = vec![conn.setup().roots[screen].root];
    for _ in 0..3 {
        let mut children = Vec::new();
        for window in look_in {
            // One that has gone meanwhile is no window.
            if let Ok(tree) = conn.query_tree(window)?.reply() {
                children.extend(tree.children);
            }
        }
        for window in &children {
            let of = res::ClientIdSpec {
                client: *window,
                mask: res::ClientIdMask::LOCAL_CLIENT_PID,
            };
            let owner = conn.res_query_client_ids(&[of])?.reply();
            let theirs = owner.is_ok_and(|owner| {
                (owner.ids.iter().flat_map(|id| &id.value)).any(|pid| pids.contains(pid))
            });
            if !theirs {
                continue;
            }
            let shown = (conn.get_window_attributes(*window)?.reply())
                .is_ok_and(|is| is.map_state == MapState::VIEWABLE);
            let size = conn.get_geometry(*window)?.reply();
            if shown && size.is_ok_and(|size| size.width > 50 && size.height > 50) {
                return Ok(true);
            }
        }
        look_in = children;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_of_the_appimage_steam_or_another_wine_is_passed_on() {
        let env = [
            ("HOME", "/home/a"),
            ("PATH", "/tmp/.mount_f/usr/bin:/usr/bin"),
            ("LD_LIBRARY_PATH", "/tmp/.mount_f/usr/lib:/other"),
            ("LD_PRELOAD", "gameoverlayrenderer.so"),
            ("PYTHONHOME", "/tmp/.mount_f/usr"),
            ("PYTHONPATH", "/tmp/.mount_f/usr/lib/python3"),
            ("GTK_PATH", "/tmp/.mount_f/usr/lib/gtk-4.0"),
            ("XDG_DATA_DIRS", "/tmp/.mount_f/usr/share:/usr/share"),
            ("APPDIR", "/tmp/.mount_f"),
            ("APPIMAGE", "/home/a/f.AppImage"),
            ("WINEPREFIX", "/home/a/.wine"),
            ("WINEARCH", "win32"),
            ("WINETRICKS_DOWNLOADER", "curl"),
            ("SteamGameId", "1"),
            ("STEAM_COMPAT_DATA_PATH", "/compatdata/1"),
            ("XODUS_PLAYER_PROFILE", "0123"),
            ("GTK_THEME", "Adwaita:dark"),
        ];
        let env = env.iter().map(|(k, v)| (k.into(), v.into()));
        let passed = environment(env, Some(Path::new("/tmp/.mount_f")));
        let expected = [
            ("HOME", "/home/a"),
            ("PATH", "/usr/bin"),
            ("XDG_DATA_DIRS", "/usr/share"),
            ("WINETRICKS_DOWNLOADER", "curl"),
            ("GTK_THEME", "Adwaita:dark"),
        ];
        assert_eq!(passed, expected.map(|(k, v)| (k.into(), v.into())));
    }

    #[test]
    fn what_winetricks_lacks_is_named_with_the_command_for_it() {
        assert_eq!(missing(|_| true), Vec::<&str>::new());
        assert_eq!(missing(|name| name != "zenity"), Vec::<&str>::new());
        let all = missing(|_| false);
        assert_eq!(all, ["winetricks", "zenity", "cabextract"]);
        assert_eq!(
            how_to_install(&all, Some(Family::Arch)),
            "Winetricks is not installed. To install it, run in a terminal: \
             sudo pacman -S winetricks zenity cabextract."
        );
        assert_eq!(
            how_to_install(&["cabextract"], Some(Family::Debian)),
            "Winetricks needs cabextract. To install it, run in a terminal: \
             sudo apt install cabextract."
        );
        let atomic = how_to_install(&all, Some(Family::FedoraAtomic));
        assert!(atomic.contains("rpm-ostree install") && atomic.contains("restart"));
        for family in [None, Some(Family::SteamOs)] {
            assert!(!how_to_install(&all, family).contains("terminal"));
        }
    }

    #[test]
    fn a_system_without_32_bit_libraries_is_told_what_to_install() {
        let dir = tempfile::tempdir().unwrap();
        let (runtime, loader) = (dir.path().join("runtime"), dir.path().join("loader"));
        std::fs::create_dir_all(runtime.join("files/lib/wine/x86_64-unix")).unwrap();
        let debian = Some(Family::Debian);
        assert_eq!(lacks_32_bit(&runtime, &loader, debian), None);
        std::fs::create_dir_all(runtime.join("files/lib/wine/i386-unix")).unwrap();
        let says = lacks_32_bit(&runtime, &loader, debian).unwrap();
        assert!(says.contains("add-architecture i386 && sudo apt update && sudo apt install libc6"));
        for family in [None, Some(Family::SteamOs)] {
            let says = lacks_32_bit(&runtime, &loader, family).unwrap();
            assert!(!says.contains("terminal"), "{says}");
        }
        std::fs::write(&loader, "").unwrap();
        assert_eq!(lacks_32_bit(&runtime, &loader, debian), None);
    }

    #[test]
    fn winetricks_gets_a_path_that_its_menus_can_show() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("state/winetricks/GAME");
        let plain = dir.path().join("My Games/Ștefan (1)");
        assert_eq!(plain_path(&plain, &link).unwrap(), plain);
        for name in ["Baldur's Gate", "Tom & Jerry"] {
            let prefix = dir.path().join(name);
            std::fs::create_dir(&prefix).unwrap();
            assert_eq!(plain_path(&prefix, &link).unwrap(), link);
            assert!(running::same_dir(&link, &prefix), "{name}");
        }
    }

    #[test]
    fn a_prefix_names_the_tool_only_as_long_as_it_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path();
        assert_eq!(open_in(prefix), None);
        let mut claim = running::claim_prefix(prefix).unwrap().unwrap();
        assert_eq!(open_in(prefix), None, "a launch has it");
        sign(&mut claim, Tool::WineConfiguration).unwrap();
        assert_eq!(open_in(prefix).as_deref(), Some("Wine configuration"));
        // Left by one that has ended: the number is another process's by now.
        std::fs::write(prefix.join(running::RUN_LOCK), "1 5 Winetricks\n").unwrap();
        assert_eq!(open_in(prefix), None);
    }

    #[test]
    fn a_tools_log_is_beside_the_launch_log() {
        let log = Tool::Winetricks.log(Path::new("/games/forza-launch.log"));
        assert_eq!(log, Path::new("/games/forza-winetricks.log"));
    }

    #[test]
    fn the_wine_of_new_and_old_runtimes_is_found() {
        let dir = tempfile::tempdir().unwrap();
        for (runtime, files, lib) in [
            ("new", "files", "lib/x86_64-linux-gnu"),
            ("old", "dist", "lib64"),
        ] {
            let runtime = dir.path().join(runtime);
            assert_eq!(wine_of(&runtime), None);
            let files = runtime.join(files);
            std::fs::create_dir_all(files.join("bin")).unwrap();
            std::fs::create_dir_all(files.join(lib)).unwrap();
            std::fs::write(files.join("bin/wine"), "").unwrap();
            let (bin, libraries) = wine_of(&runtime).unwrap();
            assert_eq!(bin, files.join("bin"));
            let first = std::env::split_paths(&libraries).next();
            assert_eq!(first, Some(files.join(lib)));
        }
    }
}
