//! Xbox's own page, for what the client cannot do: write a message, and
//! everything about a party.
//!
//! It opens in a Chromium-type browser of the player's, as a window of its own,
//! because parties have voice and no other engine here can carry it. Each
//! Player has a private folder for it, `~/.local/state/ferestre/xbox-page/ID`,
//! so that it can never show the account of somebody else's sign-in. The page
//! gets nothing from Ferestre but its address, and Ferestre never reads what is
//! in the folder. It goes when the Player signs out of Ferestre.
//!
//! Browsers from Flatpak and Snap are left out: their sandboxes do not reach
//! that folder.

use super::start::{outside, passed_on};
use crate::accounts::valid_profile_id;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const START: &str = "https://play.xbox.com";
const SCHEME: &str = "x-scheme-handler/https";
/// The browsers that this is known to work with, by the start of their
/// program's or desktop entry's name, in the order they are taken when the
/// desktop's own choice is none of them.
const BROWSERS: [&str; 7] = [
    "google-chrome",
    "chromium",
    "brave",
    "microsoft-edge",
    "vivaldi",
    "ungoogled-chromium",
    "thorium",
];
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// How long a start is watched, and how long the service manager may take.
const BEGINS: Duration = Duration::from_millis(200);
const LOOKS: Duration = Duration::from_millis(1500);
const MANAGER_ANSWER: Duration = Duration::from_secs(5);
/// How long the browser may take to write what it has when its Player signs
/// out.
const ENDS_WITHIN: Duration = Duration::from_secs(5);

type Env = BTreeMap<OsString, OsString>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Browser {
    /// The desktop entry, without `.desktop`.
    id: String,
    name: String,
    /// Its program and the arguments the entry gives it.
    command: Vec<String>,
}

fn root(state: &Path) -> PathBuf {
    state.join("xbox-page")
}

/// Whether the page was opened for this Player before.
pub(super) fn is_known(state: &Path, player: &str) -> bool {
    root(state).join(player).is_dir()
}

/// Opens the page of `gamertag`, or without one the start page, for a Player.
/// If their window is open it brings that page. Returns the browser's name, or
/// a sentence for the player. It can take some seconds.
pub(super) fn open(state: &Path, player: &str, gamertag: Option<&str>) -> Result<String, String> {
    let env: Env = std::env::vars_os().collect();
    open_with(&env, state, player, gamertag)
}

fn open_with(
    env: &Env,
    state: &Path,
    player: &str,
    gamertag: Option<&str>,
) -> Result<String, String> {
    if !valid_profile_id(player) {
        return Err("There is no Player to open Xbox's page for.".into());
    }
    let env = environment(env);
    let browser = find(&env)?;
    let storage = |error: std::io::Error| {
        format!(
            "The folder for Xbox's page cannot be used: {}.",
            error.kind()
        )
    };
    let _lock = lock(state, player).map_err(storage)?;
    let folder = root(state).join(player);
    let is_first = !is_known(state, player);
    private_dir(&folder).map_err(storage)?;
    let mut command = browser.command.clone();
    command.extend([
        format!("--user-data-dir={}", folder.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        // The desktop's keyring would ask for its password over the game, and
        // the bar and the window could each find another one.
        "--password-store=basic".into(),
        format!("--app={}", address(gamertag)),
    ]);
    let started = start_as_service(&browser, &command, &env) || start(&command, &env);
    if started && stays(&folder) {
        return Ok(browser.name);
    }
    if is_first {
        // The next time is the first one still, and explains itself.
        let _ = remove(&folder);
    }
    let what = if started {
        "closed again right away"
    } else {
        "did not start"
    };
    Err(format!("{} {what}.", browser.name))
}

/// Whether a browser still has this folder after a moment. One that hands the
/// page to an open window ends at once, and well: then that window has it.
fn stays(folder: &Path) -> bool {
    std::thread::sleep(LOOKS);
    !users_of(folder).is_empty()
}

/// The only addresses there are.
fn address(gamertag: Option<&str>) -> String {
    let name = gamertag.map(str::trim).unwrap_or_default();
    // Dots alone would name another folder.
    if name.chars().all(|c| c == '.') || name.chars().count() > 64 {
        return START.into();
    }
    let mut address = format!("{START}/user/");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            address.push(byte.into());
        } else {
            address.push_str(&format!("%{byte:02X}"));
        }
    }
    address
}

/// What the browser gets of our environment: the player's folders, session and
/// desktop. Not what an AppImage, Steam, a game or the bar has set, nor what is
/// for our own toolkit.
fn environment(env: &Env) -> Env {
    const OURS: [&str; 5] = ["GTK_", "GDK_", "GSK_", "XODUS_", "FERESTRE_"];
    let mount = env.get(OsStr::new("APPDIR")).map(PathBuf::from);
    let mut clean: Env = env
        .iter()
        .filter(|(name, _)| passed_on(name) && *name != "FUSERMOUNT_PROG")
        .filter(|(name, _)| {
            let name = name.as_bytes();
            !OURS.iter().any(|start| name.starts_with(start.as_bytes()))
        })
        .filter_map(|(name, value)| {
            let value = match &mount {
                Some(mount) if !mount.as_os_str().is_empty() => outside(value.clone(), mount)?,
                _ => value.clone(),
            };
            Some((name.clone(), value))
        })
        .collect();
    // A browser's program is often a script that looks for others.
    clean.entry("PATH".into()).or_insert_with(|| PATH.into());
    clean
}

// Finding a browser.

fn var<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    let value = env.get(OsStr::new(name))?.to_str()?;
    (!value.is_empty()).then_some(value)
}

/// The folders of a pair like XDG_DATA_HOME and XDG_DATA_DIRS.
fn folders(env: &Env, own: (&str, &str), all: (&str, &str)) -> Vec<PathBuf> {
    let home = var(env, "HOME").map(|home| Path::new(home).join(own.1));
    let first = var(env, own.0).map(PathBuf::from).or(home);
    let others = var(env, all.0).unwrap_or(all.1).split(':');
    first
        .into_iter()
        .chain(others.map(PathBuf::from))
        .filter(|folder| folder.is_absolute())
        .collect()
}

fn find(env: &Env) -> Result<Browser, String> {
    let data = folders(
        env,
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
    );
    let data: Vec<PathBuf> = data.iter().map(|dir| dir.join("applications")).collect();
    let read = |id: &str| data.iter().find_map(|dir| Entry::read(dir, id));
    let mut sandboxed = false;
    let mut usable = |entry: Entry| match entry.browser(env) {
        Usable::Yes(browser) => Some(browser),
        Usable::Sandboxed => {
            sandboxed = true;
            None
        }
        Usable::No => None,
    };
    let chosen = defaults(env, &data).iter().find_map(|id| read(id));
    if let Some(browser) = chosen.and_then(&mut usable) {
        return Ok(browser);
    }
    let mut ids: Vec<String> = data
        .iter()
        .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter_map(|file| file.file_name().into_string().ok())
        .filter(|name| name.ends_with(".desktop"))
        .collect();
    ids.sort();
    ids.dedup();
    let entries = ids.iter().filter_map(|id| read(id));
    let https = entries.filter(|entry| entry.takes_https);
    let mut browsers: Vec<Browser> = https.filter_map(&mut usable).collect();
    browsers.sort_by_key(Browser::rank);
    browsers.into_iter().next().ok_or_else(|| {
        let mut why = "Xbox's page needs Chrome, Chromium, Brave, Edge or Vivaldi, and none is \
                       installed."
            .to_string();
        if sandboxed {
            why = "Xbox's page needs Chrome, Chromium, Brave, Edge or Vivaldi from your \
                   system's packages. The one from Flatpak or Snap cannot keep a sign-in for \
                   each Player."
                .into();
        }
        why
    })
}

/// The desktop's choice for https, the most wanted first.
fn defaults(env: &Env, data: &[PathBuf]) -> Vec<String> {
    let desktops = var(env, "XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut names: Vec<String> = desktops
        .split(':')
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .map(|name| format!("{}-mimeapps.list", name.to_lowercase()))
        .collect();
    names.push("mimeapps.list".into());
    let mut folders = folders(
        env,
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_CONFIG_DIRS", "/etc/xdg"),
    );
    folders.extend(data.iter().cloned());
    let mut found = Vec::new();
    for file in folders
        .iter()
        .flat_map(|dir| names.iter().map(|name| dir.join(name)))
    {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let chosen = values(&text, "Default Applications", SCHEME);
        found.extend(chosen.flat_map(|ids| ids.split(';')).map(str::to_string));
    }
    found.retain(|id| !id.is_empty());
    found
}

/// The values of a key in a file like a desktop entry.
fn values<'a>(text: &'a str, group: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    let mut inside = false;
    text.lines().filter_map(move |line| {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[') {
            inside = name.strip_suffix(']') == Some(group);
            return None;
        }
        let (name, value) = line.split_once('=').filter(|_| inside)?;
        (name.trim_end() == key).then(|| value.trim_start())
    })
}

struct Entry {
    id: String,
    name: String,
    exec: Vec<String>,
    try_exec: Option<String>,
    takes_https: bool,
    path: PathBuf,
}

enum Usable {
    Yes(Browser),
    /// From Flatpak or Snap.
    Sandboxed,
    No,
}

impl Entry {
    fn read(dir: &Path, id: &str) -> Option<Entry> {
        if id.contains('/') {
            return None;
        }
        let path = dir.join(id);
        let text = std::fs::read_to_string(&path).ok()?;
        let value = |key: &'static str| values(&text, "Desktop Entry", key).next();
        // An entry that is there and says so hides the ones after it.
        let gone = value("Hidden") == Some("true");
        let id = id.strip_suffix(".desktop")?.to_string();
        Some(Entry {
            name: value("Name").unwrap_or(&id).to_string(),
            exec: words(value("Exec").filter(|_| !gone).unwrap_or_default()),
            try_exec: value("TryExec").map(str::to_string),
            takes_https: value("MimeType").is_some_and(|m| m.split(';').any(|m| m == SCHEME)),
            id,
            path,
        })
    }

    fn browser(self, env: &Env) -> Usable {
        // `env NAME=value program` is common.
        let is_env = self.exec.first().is_some_and(|p| file_name(p) == "env");
        let skipped = usize::from(is_env);
        let sets = |word: &&String| is_env && word.contains('=');
        let before = self.exec.iter().skip(skipped).take_while(sets).count();
        let at = skipped + before;
        let Some(program) = self.exec.get(at) else {
            return Usable::No;
        };
        if ![file_name(program), &self.id].into_iter().any(is_chromium) {
            // Flatpak's entries are named after the application.
            let id = self.id.to_lowercase();
            let is_one = ["chrom", "brave", "edge", "vivaldi"]
                .iter()
                .any(|name| id.contains(name));
            let flatpak = file_name(program) == "flatpak" && self.takes_https && is_one;
            return if flatpak {
                Usable::Sandboxed
            } else {
                Usable::No
            };
        }
        let exported = self.path.to_string_lossy().contains("/flatpak/exports/");
        if exported || file_name(program) == "flatpak" {
            return Usable::Sandboxed;
        }
        let tried = self.try_exec.as_deref().map(|name| on_path(env, name));
        let Some(file) = on_path(env, program).filter(|_| tried != Some(None)) else {
            return Usable::No;
        };
        let real = std::fs::canonicalize(&file).unwrap_or(file.clone());
        if file.starts_with("/snap") || real.starts_with("/snap") || file_name_of(&real) == "snap" {
            return Usable::Sandboxed;
        }
        let mut command = self.exec[..=at].to_vec();
        command.extend(self.exec[at + 1..].iter().filter(|a| is_kept(a)).cloned());
        Usable::Yes(Browser {
            id: self.id,
            name: self.name,
            command,
        })
    }
}

impl Browser {
    fn rank(&self) -> (usize, String) {
        let program = self.command.iter().map(|word| file_name(word));
        let names: Vec<&str> = program.chain([self.id.as_str()]).collect();
        let rank = BROWSERS
            .iter()
            .position(|known| names.iter().any(|name| is_named(name, known)));
        (rank.unwrap_or(BROWSERS.len()), self.id.clone())
    }
}

fn file_name(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

fn file_name_of(path: &Path) -> &str {
    path.file_name().and_then(OsStr::to_str).unwrap_or_default()
}

/// `brave-browser` is a `brave`, and `bravery` is not.
fn is_named(name: &str, known: &str) -> bool {
    let rest = name.to_lowercase();
    let rest = rest.strip_prefix(known);
    rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
}

fn is_chromium(name: &str) -> bool {
    BROWSERS.iter().any(|known| is_named(name, known))
}

/// Whether an argument of the entry goes along: its own switches, but not the
/// address, and nothing that is about the profile or the kind of window.
fn is_kept(argument: &str) -> bool {
    const NOT: [&str; 6] = [
        "--user-data-dir",
        "--profile",
        "--app",
        "--incognito",
        "--guest",
        "--password-store",
    ];
    argument.starts_with("--")
        && !argument.contains('%')
        && !NOT.iter().any(|start| argument.starts_with(start))
}

fn on_path(env: &Env, program: &str) -> Option<PathBuf> {
    let runs = |file: &PathBuf| {
        std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.contains('/') {
        return Some(PathBuf::from(program)).filter(runs);
    }
    std::env::split_paths(env.get(OsStr::new("PATH"))?)
        .map(|dir| dir.join(program))
        .find(runs)
}

/// The words of an `Exec` line.
fn words(exec: &str) -> Vec<String> {
    // The file's own escapes come first, then those between quotes.
    let exec = exec.replace("\\s", " ").replace("\\\\", "\\");
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut letters = exec.chars();
    while let Some(c) = letters.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().extend(letters.next()),
            ' ' | '\t' if !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

// Starting it.

fn plain(program: &str, env: &Env) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Whatever ends us does not take it along.
        .process_group(0)
        .current_dir("/");
    command
}

/// As a service of the login's systemd: a call goes on when the bar ends after
/// the last game, and Steam does not count it as a part of a game.
fn start_as_service(browser: &Browser, words: &[String], env: &Env) -> bool {
    let mut command = plain("systemd-run", env);
    command.args([
        "--user",
        "--quiet",
        "--collect",
        "--no-ask-password",
        "--service-type=exec",
        "--slice=app.slice",
        // Else the address, with somebody's name, would be in the journal.
        "--description=Xbox's page, opened by Ferestre",
    ]);
    // The manager adds the desktop session's, which may have another display.
    let mut unset = vec![
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
    ];
    unset.retain(|name| !env.contains_key(OsStr::new(name)));
    command.arg(format!("--property=UnsetEnvironment={}", unset.join(" ")));
    let simple = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    if browser.id.chars().all(simple) {
        // The desktop takes a program's name from its unit's.
        let id = browser.id.replace('-', "\\x2d");
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_or(0, |now| now.as_nanos());
        command.arg(format!("--unit=app-{id}@{now:x}.service"));
    }
    // By name only: a proxy's password must not be on a command line.
    for name in env.keys() {
        let mut set = OsString::from("--setenv=");
        set.push(name);
        command.arg(set);
    }
    // systemd puts variables in for `$`.
    command
        .arg("--")
        .args(words.iter().map(|word| word.replace('$', "$$")));
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let status = wait(&mut child, MANAGER_ANSWER);
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    status == Some(true)
}

/// Without systemd, as a process that nobody waits for.
fn start(words: &[String], env: &Env) -> bool {
    let mut command = plain(&words[0], env);
    let Ok(mut child) = command.args(&words[1..]).spawn() else {
        return false;
    };
    // Only for one that cannot even begin: `stays` looks at the others.
    let status = wait(&mut child, BEGINS);
    if status.is_none() {
        std::thread::spawn(move || child.wait());
    }
    status != Some(false)
}

/// Whether it ended well. `None`: it still runs.
fn wait(child: &mut std::process::Child, limit: Duration) -> Option<bool> {
    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => return None,
            Err(_) => return Some(false),
        }
    }
}

// The folders.

/// Makes a directory only this user can open. One that is there already must
/// be a real directory of this user's.
fn private_dir(path: &Path) -> std::io::Result<()> {
    if let Err(error) = std::fs::DirBuilder::new().mode(0o700).create(path) {
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    let found = std::fs::symlink_metadata(path)?;
    // Safety: a system call without arguments.
    if !found.is_dir() || found.uid() != unsafe { libc::geteuid() } {
        return Err(ErrorKind::PermissionDenied.into());
    }
    if found.mode() & 0o777 != 0o700 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Held while the page of a Player is being opened or deleted.
fn lock(state: &Path, player: &str) -> std::io::Result<File> {
    std::fs::create_dir_all(state)?;
    let root = root(state);
    private_dir(&root)?;
    let file = lock_file(&root.join(format!("{player}.lock")))?;
    // Safety: a system call on a file that is open.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}

fn lock_file(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

fn remove(path: &Path) -> std::io::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        // Does not follow links inside it.
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) => Err(error),
    };
    match result {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// For a Player who signs out: closes their window of Xbox's page and deletes
/// its folder, with the sign-in. Without a Player, everybody's. It waits until
/// it is done, or says why it is not.
pub fn forget(state: &Path, player: Option<&str>) -> Result<(), String> {
    let players: Vec<String> = match player {
        Some(player) if valid_profile_id(player) => vec![player.into()],
        Some(_) => return Err("this is not a Player's ID".into()),
        None => std::fs::read_dir(root(state))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|file| file.file_name().into_string().ok())
            .filter(|name| valid_profile_id(name))
            .collect(),
    };
    for player in players {
        let folder = root(state).join(&player);
        if std::fs::symlink_metadata(&folder).is_err() {
            continue;
        }
        let failed = |error: std::io::Error| format!("the folder of Xbox's page: {error}");
        let _lock = lock(state, &player).map_err(failed)?;
        end_browser(&folder)?;
        // Its last helpers can still write for a moment.
        let mut tries = 0;
        while let Err(error) = remove(&folder) {
            tries += 1;
            if tries == 10 {
                return Err(failed(error));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_file(root(state).join(format!("{player}.lock")));
    }
    Ok(())
}

/// Ends the browser that has this folder, first by asking.
fn end_browser(folder: &Path) -> Result<(), String> {
    let deadline = Instant::now() + ENDS_WITHIN;
    let mut asked = Vec::new();
    loop {
        let found = users_of(folder);
        if found.is_empty() {
            return Ok(());
        }
        let late = Instant::now() >= deadline;
        for pid in found {
            // Safety: a signal to a process of this user's that has our folder.
            if late {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            } else if !asked.contains(&pid) {
                unsafe { libc::kill(pid, libc::SIGTERM) };
                asked.push(pid);
            }
        }
        if Instant::now() >= deadline + Duration::from_secs(2) {
            return Err("the window of Xbox's page did not close".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The processes that were started with this folder.
fn users_of(folder: &Path) -> Vec<libc::pid_t> {
    let mut wanted = b"--user-data-dir=".to_vec();
    wanted.extend_from_slice(folder.as_os_str().as_bytes());
    let has = |pid: &libc::pid_t| {
        let mut line = Vec::new();
        let read = File::open(format!("/proc/{pid}/cmdline"))
            .and_then(|file| file.take(1024 * 1024).read_to_end(&mut line));
        // Chromium's helpers have spaces between theirs. The folder's name ends
        // with an ID, so nothing can go on after it by chance.
        read.is_ok() && line.windows(wanted.len()).any(|part| part == wanted)
    };
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(has)
        .collect()
}

/// Deletes what the chat window kept for Xbox's page while it had one: a
/// sign-in that nothing uses any more. One whose chat is open is left for the
/// next time.
pub(super) fn clear_old_chats(state: &Path) {
    let root = state.join("chat");
    let players = std::fs::read_dir(&root).into_iter().flatten().flatten();
    for player in players {
        let old = player.path().join("xbox");
        if !player.file_type().is_ok_and(|kind| kind.is_dir())
            || std::fs::symlink_metadata(&old).is_err()
        {
            continue;
        }
        let mut name = player.file_name();
        name.push(".lock");
        // As the chat holds it while it is open.
        let Ok(lock) = lock_file(&root.join(name)) else {
            continue;
        };
        // Safety: a system call on a file that is open.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            let _ = remove(&old);
        }
    }
}

#[cfg(test)]
mod tests;
