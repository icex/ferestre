//! `settings.toml`: the person's own settings that are not per game.
//!
//! Today `[dlssnr] dll-url`, the one place a download URL for
//! `nvngx_dlssnr.dll` may come from besides [`DLL_URL_ENV`] (this repository
//! never holds such a URL), and `[dlssnr] menu-key`, the key that opens
//! DLSSNR-AMD's NR Control menu in every game. `[in-game-bar] enabled = false`
//! turns the in-game bar off; it is on until then. `[in-game-bar] shortcut`
//! and `button` say what opens it. `[suspend-games] enabled = true` lets games
//! be suspended, `most` says how many at a time, and `picture = false` leaves out
//! what is shown meanwhile. What suspended games write goes where `folder` says, or
//! nowhere with `to = "ram"`: see [`crate::suspend::place`].
//!
//! The file is edited as a plain TOML table, so tables and keys this build
//! does not know survive a write.

use crate::bar::trigger::{Button, Shortcut};
use crate::paths::Paths;
use anyhow::{anyhow, bail, Result};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

pub const FILE: &str = "settings.toml";
/// Overrides `[dlssnr] dll-url` for one run.
pub const DLL_URL_ENV: &str = "FERESTRE_DLSSNR_DLL_URL";

const TABLE: &str = "dlssnr";
const DLL_URL: &str = "dll-url";
const MENU_KEY: &str = "menu-key";
const BAR: &str = "in-game-bar";
const ENABLED: &str = "enabled";
const SUSPEND: &str = "suspend-games";
const PICTURE: &str = "picture";
const MOST: &str = "most";
const OVER_RESTART: &str = "over-restart";
const TO: &str = "to";
const FOLDER: &str = "folder";
const MOUNTED_AT: &str = "mounted-at";
/// How many games can be suspended at a time, and when nothing is set.
pub const SUSPENDED_GAMES: RangeInclusive<usize> = 1..=10;
pub const DEFAULT_SUSPENDED_GAMES: usize = 5;
const SHORTCUT: &str = "shortcut";
const BUTTON: &str = "button";
/// NR Control's key when none is set. Upstream's End is missing from many
/// compact keyboards (a Mac's, an iPad's); `menu-key = "End"` keeps it.
pub const DEFAULT_MENU_KEY: &str = "Ctrl+Y";

fn file(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

/// The file as a table. An empty table when there is none; an error naming
/// the file when there is one that cannot be read.
fn read(config_dir: &Path) -> Result<toml::Table> {
    let path = file(config_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(toml::Table::new()),
        Err(e) => bail!("{}: {e}", path.display()),
    };
    text.parse::<toml::Table>()
        .map_err(|e| anyhow!("{}: {e}", path.display()))
}

fn check_https(url: &str) -> Result<()> {
    if !url.starts_with("https://") || url.len() == "https://".len() {
        bail!("{url:?} is not an https:// URL");
    }
    Ok(())
}

/// The DLL URL: [`DLL_URL_ENV`] when set, else `[dlssnr] dll-url`.
pub fn dlssnr_dll_url(paths: &Paths) -> Result<Option<String>> {
    if let Some(url) = paths.var(DLL_URL_ENV) {
        check_https(url).map_err(|e| anyhow!("{DLL_URL_ENV}: {e}"))?;
        return Ok(Some(url.to_string()));
    }
    file_dlssnr_dll_url(paths.config_dir())
}

/// `[dlssnr] dll-url` from the file alone, ignoring the environment: what a
/// settings field shows and saves.
pub fn file_dlssnr_dll_url(config_dir: &Path) -> Result<Option<String>> {
    let table = read(config_dir)?;
    let Some(value) = table.get(TABLE).and_then(|t| t.get(DLL_URL)) else {
        return Ok(None);
    };
    let url = value.as_str().ok_or_else(|| {
        anyhow!(
            "{}: [{TABLE}] {DLL_URL} is not a string",
            file(config_dir).display()
        )
    })?;
    if url.is_empty() {
        return Ok(None);
    }
    check_https(url).map_err(|e| anyhow!("{}: {e}", file(config_dir).display()))?;
    Ok(Some(url.to_string()))
}

/// A menu key as DLSSNR-AMD's ini takes it: a key name, optionally after
/// modifiers, such as `End`, `F7` or `Ctrl+Y`.
fn check_menu_key(key: &str) -> Result<()> {
    let plain = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric());
    if key.len() > 40 || !key.split('+').all(plain) {
        bail!("{key:?} is not a key such as End, F7 or Ctrl+Y");
    }
    Ok(())
}

/// `[dlssnr] menu-key`: the key that opens NR Control, written into each
/// game's `dlssnr-amd.ini`; [`DEFAULT_MENU_KEY`] when unset.
pub fn dlssnr_menu_key(config_dir: &Path) -> Result<String> {
    let table = read(config_dir)?;
    let Some(value) = table.get(TABLE).and_then(|t| t.get(MENU_KEY)) else {
        return Ok(DEFAULT_MENU_KEY.to_string());
    };
    let path = file(config_dir);
    let key = value
        .as_str()
        .ok_or_else(|| anyhow!("{}: [{TABLE}] {MENU_KEY} is not a string", path.display()))?;
    if key.is_empty() {
        return Ok(DEFAULT_MENU_KEY.to_string());
    }
    check_menu_key(key).map_err(|e| anyhow!("{}: [{TABLE}] {MENU_KEY}: {e}", path.display()))?;
    Ok(key.to_string())
}

/// `[in-game-bar] enabled`: whether games are started with the in-game bar.
/// On unless the file says `false`.
pub fn in_game_bar(config_dir: &Path) -> Result<bool> {
    enabled(config_dir, BAR, true)
}

fn enabled(config_dir: &Path, table: &str, default: bool) -> Result<bool> {
    flag(config_dir, table, ENABLED, default)
}

fn flag(config_dir: &Path, table: &str, name: &str, default: bool) -> Result<bool> {
    match read(config_dir)?.get(table).and_then(|t| t.get(name)) {
        None => Ok(default),
        Some(value) => value.as_bool().ok_or_else(|| {
            anyhow!(
                "{}: [{table}] {name} is not true or false",
                file(config_dir).display()
            )
        }),
    }
}

/// `[suspend-games] enabled`: whether games are started so that they can be
/// suspended. Off unless the file says `true`.
pub fn suspend_games(config_dir: &Path) -> Result<bool> {
    enabled(config_dir, SUSPEND, false)
}

/// For the games started from now on. Off is the default, so it removes the
/// key.
pub fn set_suspend_games(config_dir: &Path, on: bool) -> Result<()> {
    set(config_dir, SUSPEND, ENABLED, on.then_some(true))
}

/// `[suspend-games] over-restart`: whether a suspended game is also kept on the
/// disk, for after a restart. Off unless the file says `true`.
pub fn suspend_over_restart(config_dir: &Path) -> Result<bool> {
    let table = read(config_dir)?;
    match table.get(SUSPEND).and_then(|t| t.get(OVER_RESTART)) {
        None => Ok(false),
        Some(value) => value.as_bool().ok_or_else(|| {
            let file = file(config_dir);
            anyhow!(
                "{}: [{SUSPEND}] {OVER_RESTART} is not true or false",
                file.display()
            )
        }),
    }
}

/// For the games started from now on.
pub fn set_suspend_over_restart(config_dir: &Path, on: bool) -> Result<()> {
    set(config_dir, SUSPEND, OVER_RESTART, on.then_some(true))
}

/// `[suspend-games] folder`: where the player wants suspended games to go.
pub fn suspend_folder(config_dir: &Path) -> Result<Option<PathBuf>> {
    let table = read(config_dir)?;
    let folder = table.get(SUSPEND).and_then(|t| t.get(FOLDER));
    let folder = folder.map(|value| value.as_str().map(PathBuf::from).unwrap_or_default());
    if folder.as_ref().is_some_and(|folder| !folder.is_absolute()) {
        bail!(
            "{}: [{SUSPEND}] {FOLDER} is not a full path",
            file(config_dir).display()
        );
    }
    Ok(folder)
}

/// `[suspend-games] picture`: whether a game's last picture stays on the screen
/// while it is put aside, and comes back before it. On unless the file says `false`.
pub fn suspend_picture(config_dir: &Path) -> Result<bool> {
    flag(config_dir, SUSPEND, PICTURE, true)
}

/// It counts at once. On is the default, so it removes the key.
pub fn set_suspend_picture(config_dir: &Path, on: bool) -> Result<()> {
    set(config_dir, SUSPEND, PICTURE, (!on).then_some(false))
}

/// `[suspend-games] most`: how many games can be suspended at a time.
pub fn most_suspended_games(config_dir: &Path) -> Result<usize> {
    let table = read(config_dir)?;
    let Some(value) = table.get(SUSPEND).and_then(|t| t.get(MOST)) else {
        return Ok(DEFAULT_SUSPENDED_GAMES);
    };
    let most = value.as_integer().and_then(|n| usize::try_from(n).ok());
    most.filter(|n| SUSPENDED_GAMES.contains(n)).ok_or_else(|| {
        anyhow!(
            "{}: [{SUSPEND}] {MOST} is not a number from {} to {}",
            file(config_dir).display(),
            SUSPENDED_GAMES.start(),
            SUSPENDED_GAMES.end()
        )
    })
}

/// It counts at once. The default removes the key.
pub fn set_most_suspended_games(config_dir: &Path, most: usize) -> Result<()> {
    let value = (most != DEFAULT_SUSPENDED_GAMES).then_some(most as i64);
    set(config_dir, SUSPEND, MOST, value)
}

/// Where the player wants suspended games to go. Nothing is set until they say
/// so, and then [`crate::suspend::place`] decides.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SuspendTo {
    /// `to`: whether anything may go to a disk.
    pub disk: Option<bool>,
    /// `folder`, kept while `to = "ram"`.
    pub folder: Option<PathBuf>,
    /// Where the drive with that folder was mounted when it was chosen. Without
    /// the drive the folder may be on another one.
    pub mounted_at: Option<PathBuf>,
}

/// `[suspend-games] to`, `folder` and `mounted-at`.
pub fn suspend_to(config_dir: &Path) -> Result<SuspendTo> {
    let table = read(config_dir)?;
    let get = |name: &str| table.get(SUSPEND).and_then(|t| t.get(name));
    let wrong = |name: &str, what: &str| {
        let file = file(config_dir);
        anyhow!("{}: [{SUSPEND}] {name} is not {what}", file.display())
    };
    let folder = |name: &str| match get(name) {
        None => Ok(None),
        Some(value) => match value.as_str().map(PathBuf::from) {
            Some(path) if path.is_absolute() => Ok(Some(path)),
            _ => Err(wrong(name, "a full path")),
        },
    };
    Ok(SuspendTo {
        disk: match get(TO).map(|value| value.as_str()) {
            None => None,
            Some(Some("disk")) => Some(true),
            Some(Some("ram")) => Some(false),
            Some(_) => return Err(wrong(TO, "\"disk\" or \"ram\"")),
        },
        folder: folder(FOLDER)?,
        mounted_at: folder(MOUNTED_AT)?,
    })
}

/// It counts for the games suspended from now on. What is `None` removes its key.
pub fn set_suspend_to(config_dir: &Path, to: &SuspendTo) -> Result<()> {
    let text = |path: &Option<PathBuf>| match path.as_deref().map(|path| (path, path.to_str())) {
        None => Ok(None),
        Some((_, Some(text))) => Ok(Some(text.to_string())),
        Some((path, None)) => bail!("{} has a name that cannot be kept", path.display()),
    };
    let (folder, mounted_at) = (text(&to.folder)?, text(&to.mounted_at)?);
    let disk = to.disk.map(|disk| if disk { "disk" } else { "ram" });
    // At once, so that nobody ever reads a half of it.
    let mut table = read(config_dir)?;
    put(config_dir, &mut table, SUSPEND, TO, disk)?;
    put(config_dir, &mut table, SUSPEND, FOLDER, folder)?;
    put(config_dir, &mut table, SUSPEND, MOUNTED_AT, mounted_at)?;
    write(config_dir, &table)
}

/// Turn the in-game bar on or off for the games started from now on. On is the
/// default, so it removes the key.
pub fn set_in_game_bar(config_dir: &Path, on: bool) -> Result<()> {
    set(config_dir, BAR, ENABLED, (!on).then_some(false))
}

/// One key of `[in-game-bar]` that is text, read by `parse`.
fn bar_text<T>(
    config_dir: &Path,
    name: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>> {
    let table = read(config_dir)?;
    let Some(value) = table.get(BAR).and_then(|t| t.get(name)) else {
        return Ok(None);
    };
    match value.as_str().and_then(parse) {
        Some(value) => Ok(Some(value)),
        None => bail!(
            "{}: [{BAR}] {name} is not one Ferestre knows",
            file(config_dir).display()
        ),
    }
}

/// `[in-game-bar] shortcut`: the keys that open the bar. On X11 they are the
/// shortcut; elsewhere they are what the desktop is asked for.
pub fn in_game_bar_shortcut(config_dir: &Path) -> Result<Shortcut> {
    Ok(bar_text(config_dir, SHORTCUT, Shortcut::parse)?.unwrap_or_else(default_shortcut))
}

fn default_shortcut() -> Shortcut {
    Shortcut::parse(Shortcut::DEFAULT).expect("the default is a shortcut")
}

/// Set `[in-game-bar] shortcut`. The default removes the key.
pub fn set_in_game_bar_shortcut(config_dir: &Path, shortcut: &Shortcut) -> Result<()> {
    let own = (*shortcut != default_shortcut()).then(|| shortcut.to_string());
    set(config_dir, BAR, SHORTCUT, own)
}

/// `[in-game-bar] button`: what opens the bar on a controller.
pub fn in_game_bar_button(config_dir: &Path) -> Result<Button> {
    Ok(bar_text(config_dir, BUTTON, Button::from_name)?.unwrap_or_default())
}

/// Set `[in-game-bar] button`. The default removes the key.
pub fn set_in_game_bar_button(config_dir: &Path, button: Button) -> Result<()> {
    let own = (button != Button::default()).then(|| button.name());
    set(config_dir, BAR, BUTTON, own)
}

/// Set or, with `None`, remove `[dlssnr] menu-key` (back to
/// [`DEFAULT_MENU_KEY`]).
pub fn set_dlssnr_menu_key(config_dir: &Path, key: Option<&str>) -> Result<()> {
    if let Some(key) = key {
        check_menu_key(key)?;
    }
    set(config_dir, TABLE, MENU_KEY, key)
}

/// Set or, with `None`, remove `[dlssnr] dll-url`. Only `https://` URLs.
pub fn set_dlssnr_dll_url(config_dir: &Path, url: Option<&str>) -> Result<()> {
    if let Some(url) = url {
        check_https(url)?;
    }
    set(config_dir, TABLE, DLL_URL, url)
}

/// Set or, with `None`, remove one key of `[in_table]`, keeping the rest.
fn set(
    config_dir: &Path,
    in_table: &str,
    name: &str,
    value: Option<impl Into<toml::Value>>,
) -> Result<()> {
    let mut table = read(config_dir)?;
    put(config_dir, &mut table, in_table, name, value)?;
    write(config_dir, &table)
}

fn put(
    config_dir: &Path,
    table: &mut toml::Table,
    in_table: &str,
    name: &str,
    value: Option<impl Into<toml::Value>>,
) -> Result<()> {
    match value {
        Some(value) => {
            let section = table
                .entry(in_table)
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            let Some(section) = section.as_table_mut() else {
                bail!("{}: {in_table} is not a table", file(config_dir).display());
            };
            section.insert(name.into(), value.into());
        }
        None => {
            let now_empty = match table.get_mut(in_table).and_then(toml::Value::as_table_mut) {
                Some(section) => {
                    section.remove(name);
                    section.is_empty()
                }
                None => false,
            };
            if now_empty {
                table.remove(in_table);
            }
        }
    }
    Ok(())
}

fn write(config_dir: &Path, table: &toml::Table) -> Result<()> {
    crate::cache::write(&file(config_dir), toml::to_string_pretty(table)?.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Env;

    fn paths(home: &Path, env_url: Option<&str>) -> Paths {
        let mut vars = vec![
            ("HOME".to_string(), home.to_str().unwrap().to_string()),
            (
                "XDG_CONFIG_HOME".to_string(),
                home.join("config").to_str().unwrap().to_string(),
            ),
        ];
        if let Some(url) = env_url {
            vars.push((DLL_URL_ENV.to_string(), url.to_string()));
        }
        Paths::resolve(&Env::from_map(vars)).unwrap()
    }

    #[test]
    fn the_environment_wins_over_the_file() {
        let home = tempfile::tempdir().unwrap();
        let p = paths(home.path(), None);
        set_dlssnr_dll_url(p.config_dir(), Some("https://example.invalid/from-file")).unwrap();
        assert_eq!(
            dlssnr_dll_url(&p).unwrap().as_deref(),
            Some("https://example.invalid/from-file")
        );
        let p = paths(home.path(), Some("https://example.invalid/from-env"));
        assert_eq!(
            dlssnr_dll_url(&p).unwrap().as_deref(),
            Some("https://example.invalid/from-env")
        );
    }

    #[test]
    fn the_file_value_is_read_without_the_environment() {
        let home = tempfile::tempdir().unwrap();
        let p = paths(home.path(), Some("https://example.invalid/from-env"));
        assert_eq!(file_dlssnr_dll_url(p.config_dir()).unwrap(), None);
        set_dlssnr_dll_url(p.config_dir(), Some("https://example.invalid/from-file")).unwrap();
        assert_eq!(
            file_dlssnr_dll_url(p.config_dir()).unwrap().as_deref(),
            Some("https://example.invalid/from-file")
        );
    }

    #[test]
    fn where_suspended_games_go_is_kept_and_taken_back() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        set_suspend_games(c, true).unwrap();
        assert_eq!(suspend_to(c).unwrap(), SuspendTo::default());
        let own = SuspendTo {
            disk: Some(false),
            folder: Some("/mnt/big drive/x".into()),
            mounted_at: Some("/mnt/big drive".into()),
        };
        set_suspend_to(c, &own).unwrap();
        assert_eq!(suspend_to(c).unwrap(), own);
        set_suspend_to(c, &SuspendTo::default()).unwrap();
        assert_eq!(suspend_to(c).unwrap(), SuspendTo::default());
        let left = std::fs::read_to_string(file(c)).unwrap();
        assert_eq!(left, "[suspend-games]\nenabled = true\n");
        for wrong in ["to = \"tape\"", "to = 1", "folder = \"x\"", "folder = 1"] {
            std::fs::write(file(c), format!("[suspend-games]\n{wrong}\n")).unwrap();
            assert!(suspend_to(c).is_err(), "{wrong}");
        }
    }

    #[test]
    fn setting_the_url_keeps_other_tables() {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            config.path().join(FILE),
            "[other]\nx = 1\n\n[dlssnr]\nfuture = true\n",
        )
        .unwrap();
        set_dlssnr_dll_url(config.path(), Some("https://example.invalid/a")).unwrap();
        let table = read(config.path()).unwrap();
        assert_eq!(table["other"]["x"].as_integer(), Some(1));
        assert_eq!(table["dlssnr"]["future"].as_bool(), Some(true));
        assert_eq!(
            table["dlssnr"][DLL_URL].as_str(),
            Some("https://example.invalid/a")
        );
        set_dlssnr_dll_url(config.path(), None).unwrap();
        let table = read(config.path()).unwrap();
        assert_eq!(table["other"]["x"].as_integer(), Some(1));
        assert!(table["dlssnr"].get(DLL_URL).is_none());
        assert_eq!(file_dlssnr_dll_url(config.path()).unwrap(), None);
    }

    #[test]
    fn the_menu_key_is_kept_beside_the_url_and_checked() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        assert_eq!(dlssnr_menu_key(c).unwrap(), "Ctrl+Y", "the default");
        set_dlssnr_dll_url(c, Some("https://example.invalid/x.zip")).unwrap();
        set_dlssnr_menu_key(c, Some("End")).unwrap();
        assert_eq!(dlssnr_menu_key(c).unwrap(), "End");
        assert!(file_dlssnr_dll_url(c).unwrap().is_some());
        for bad in ["", "Ctrl+", "End\nX", "a b", "../x"] {
            assert!(set_dlssnr_menu_key(c, Some(bad)).is_err(), "{bad:?}");
        }
        set_dlssnr_menu_key(c, None).unwrap();
        assert_eq!(dlssnr_menu_key(c).unwrap(), "Ctrl+Y");
        assert!(file_dlssnr_dll_url(c).unwrap().is_some());
    }

    #[test]
    fn what_opens_the_bar_is_kept_beside_the_switch() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        assert_eq!(in_game_bar_button(c).unwrap(), Button::Xbox);
        assert_eq!(
            in_game_bar_shortcut(c).unwrap().to_string(),
            Shortcut::DEFAULT
        );
        set_in_game_bar(c, false).unwrap();
        set_in_game_bar_button(c, Button::ViewMenu).unwrap();
        set_in_game_bar_shortcut(c, &Shortcut::parse("ctrl+f9").unwrap()).unwrap();
        assert!(!in_game_bar(c).unwrap());
        assert_eq!(in_game_bar_button(c).unwrap(), Button::ViewMenu);
        assert_eq!(in_game_bar_shortcut(c).unwrap().to_string(), "Ctrl+F9");
        set_in_game_bar_button(c, Button::Xbox).unwrap();
        set_in_game_bar_shortcut(c, &default_shortcut()).unwrap();
        assert_eq!(
            std::fs::read_to_string(c.join(FILE)).unwrap(),
            "[in-game-bar]\nenabled = false\n"
        );
        std::fs::write(
            c.join(FILE),
            "[in-game-bar]\nbutton = 3\nshortcut = \"G\"\n",
        )
        .unwrap();
        for error in [
            in_game_bar_button(c).unwrap_err(),
            in_game_bar_shortcut(c).unwrap_err(),
        ] {
            assert!(error.to_string().contains("[in-game-bar]"), "{error}");
        }
    }

    #[test]
    fn games_are_suspended_only_once_that_is_turned_on() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        assert!(!suspend_games(c).unwrap(), "off by default");
        set_in_game_bar(c, false).unwrap();
        set_suspend_games(c, true).unwrap();
        assert!(suspend_games(c).unwrap());
        assert!(!in_game_bar(c).unwrap());
        set_suspend_games(c, false).unwrap();
        assert!(!suspend_games(c).unwrap());
        std::fs::write(c.join(FILE), "[suspend-games]\nenabled = 1\n").unwrap();
        assert!(suspend_games(c).is_err());
    }

    #[test]
    fn games_are_kept_over_a_restart_only_once_that_is_turned_on() {
        let dir = tempfile::tempdir().unwrap();
        let c = dir.path();
        assert!(!suspend_over_restart(c).unwrap(), "off by default");
        set_suspend_games(c, true).unwrap();
        assert!(!suspend_over_restart(c).unwrap());
        set_suspend_over_restart(c, true).unwrap();
        assert!(suspend_over_restart(c).unwrap() && suspend_games(c).unwrap());
        assert_eq!(suspend_folder(c).unwrap(), None);
        std::fs::write(c.join(FILE), "[suspend-games]\nfolder = \"/mnt/x\"\n").unwrap();
        assert_eq!(suspend_folder(c).unwrap(), Some("/mnt/x".into()));
        std::fs::write(
            c.join(FILE),
            "[suspend-games]\nfolder = \"x\"\nover-restart = 1\n",
        )
        .unwrap();
        assert!(suspend_folder(c).is_err() && suspend_over_restart(c).is_err());
    }

    #[test]
    fn the_picture_of_a_suspended_game_is_shown_unless_that_is_turned_off() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        assert!(suspend_picture(c).unwrap());
        set_suspend_games(c, true).unwrap();
        set_suspend_picture(c, false).unwrap();
        assert!(!suspend_picture(c).unwrap() && suspend_games(c).unwrap());
        set_suspend_picture(c, true).unwrap();
        assert!(suspend_picture(c).unwrap() && suspend_games(c).unwrap());
    }

    #[test]
    fn the_player_says_how_many_games_can_be_suspended() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        assert_eq!(most_suspended_games(c).unwrap(), 5);
        set_suspend_games(c, true).unwrap();
        set_most_suspended_games(c, 8).unwrap();
        assert_eq!(most_suspended_games(c).unwrap(), 8);
        assert!(suspend_games(c).unwrap());
        set_most_suspended_games(c, 5).unwrap();
        assert_eq!(most_suspended_games(c).unwrap(), 5);
        assert!(!std::fs::read_to_string(c.join(FILE))
            .unwrap()
            .contains("most"));
        for wrong in ["0", "11", "-1", "\"3\""] {
            std::fs::write(c.join(FILE), format!("[suspend-games]\nmost = {wrong}\n")).unwrap();
            assert!(most_suspended_games(c).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_in_game_bar_is_on_until_turned_off() {
        let config = tempfile::tempdir().unwrap();
        let c = config.path();
        assert!(in_game_bar(c).unwrap(), "on by default");
        set_dlssnr_menu_key(c, Some("End")).unwrap();
        assert!(in_game_bar(c).unwrap());
        set_in_game_bar(c, false).unwrap();
        assert!(!in_game_bar(c).unwrap());
        let text = std::fs::read_to_string(c.join(FILE)).unwrap();
        assert!(text.contains("enabled = false"), "{text}");
        assert_eq!(dlssnr_menu_key(c).unwrap(), "End");
        set_in_game_bar(c, true).unwrap();
        assert!(in_game_bar(c).unwrap());
        assert_eq!(dlssnr_menu_key(c).unwrap(), "End");
        // As it was written while the bar was off by default.
        std::fs::write(c.join(FILE), "[in-game-bar]\nenabled = true\n").unwrap();
        assert!(in_game_bar(c).unwrap());
        std::fs::write(c.join(FILE), "[in-game-bar]\nenabled = \"yes\"\n").unwrap();
        let err = in_game_bar(c).unwrap_err().to_string();
        assert!(err.contains("enabled"), "{err}");
    }

    #[test]
    fn a_non_https_url_is_refused() {
        let config = tempfile::tempdir().unwrap();
        set_dlssnr_dll_url(config.path(), Some("https://example.invalid/a")).unwrap();
        let before = std::fs::read(config.path().join(FILE)).unwrap();
        for bad in ["http://example.invalid/a", "file:///tmp/a", "https://", ""] {
            assert!(
                set_dlssnr_dll_url(config.path(), Some(bad)).is_err(),
                "{bad}"
            );
        }
        assert_eq!(std::fs::read(config.path().join(FILE)).unwrap(), before);

        let home = tempfile::tempdir().unwrap();
        let p = paths(home.path(), Some("http://example.invalid/a"));
        let err = dlssnr_dll_url(&p).unwrap_err().to_string();
        assert!(err.contains(DLL_URL_ENV), "{err}");
    }
}
