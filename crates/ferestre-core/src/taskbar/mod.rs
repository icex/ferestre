//! A game's own name and icon in Plasma's taskbar.
//!
//! Plasma shows for a window the icon of the desktop entry it belongs to, or else the icon the
//! window has. A game has no desktop entry, and some have no icon either: many native games
//! under Wayland, and Windows programs without one, for which Wine sends an empty window. They
//! get a general sign, playing or suspended. And all games in Wine under X11 say they are the
//! same program, so that two of them become one, with the icon of the first.
//!
//! So every game that is started gets a desktop entry that no menu and no search shows. Plasma
//! finds it by a variable in the environment of the window's process, which it only looks at if
//! no other entry fits: one that the player made goes first, and two games with a program of the
//! same name are not mixed up. The entry has an icon only while the game's windows have none of
//! their own. A sandbox that empties the environment hides the variable. For a window from such
//! a one the entry takes the window's own name for its program, while the game runs and if that
//! name is nobody else's.
//!
//! The game does not wait for any of this: it gets the variable, and a thread writes the entry.
//! What is known of the games is in one file, with the launches that run, and an entry only ever
//! follows from that.
//!
//! GNOME knows no such variable, cannot be asked for a window's icon and suspends no games.
//! Nothing is done there.

mod art;
mod files;
mod look;

use crate::bar::{self, start_time};
use crate::game_watch::exec_quote;
use crate::launch::Plan;
use crate::paths::Paths;
use crate::recipe::{is_store_product_id, Recipe};
use crate::{local, steam, suspend, updater};
use anyhow::{ensure, Context, Result};
use files::{Files, Game, Run, Seen};
use look::Window;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Where Plasma looks for the desktop entry of a process.
const HINT: &str = "BAMF_DESKTOP_FILE_HINT";
/// How long the end of a game may wait for each of the two threads.
const ENDS_WITHIN: Duration = Duration::from_secs(3);

/// The entry of a running game. The game has ended when this is dropped.
pub struct Taskbar {
    over: Arc<AtomicBool>,
    /// The worker is done once nobody can tell it of windows any more.
    windows: Option<Sender<String>>,
    /// Has the script in KWin, and does nothing slow, so that it can always take it away.
    script: JoinHandle<()>,
    worker: JoinHandle<()>,
}

/// Give the game that `plan` starts its entry. `None` where that is of no use. No file is
/// touched here: whatever is wrong with one must not hold up the game.
pub fn begin(plan: &mut Plan, paths: &Paths, recipe: &Recipe) -> Option<Taskbar> {
    let desktop = paths.var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let is_plasma = desktop.split(':').any(|it| it == "KDE");
    if !is_plasma || Path::new("/.flatpak-info").exists() {
        return None;
    }
    // Plasma would take the game for Ferestre by this one.
    prepare(plan, updater::current_image().is_some());
    start(plan, paths, recipe)
        .map_err(|error| eprintln!("-- the taskbar may not show the game's icon: {error:#}"))
        .ok()?
}

/// Keep the AppImage's folder from the game, unless the recipe or the player set one.
fn prepare(plan: &mut Plan, is_ours: bool) {
    const FOLDER: &str = "APPDIR";
    if is_ours && plan.get(FOLDER).is_none() && !plan.is_unset(FOLDER) {
        plan.env_unset.push(FOLDER.to_string());
    }
}

fn start(plan: &mut Plan, paths: &Paths, recipe: &Recipe) -> Result<Option<Taskbar>> {
    if plan.get(HINT).is_some() || plan.is_unset(HINT) {
        return Ok(None);
    }
    let id = game_id(&recipe.title.product_id).context("the game has no proper id")?;
    let ours = std::process::id();
    let started = start_time(Path::new("/proc"), ours).context("/proc cannot be read")?;
    let cli = std::env::current_exe()?;
    let var = |name| paths.var(name).map(OsStr::new);
    let program = steam::shortcut_program(var("APPIMAGE"), var("APPDIR"), &cli);
    let files = Files::of(paths);
    let entry = files.entry(&id);
    let (program, hint) = (program.to_str(), entry.to_str());
    let (program, hint) = program.zip(hint).context("a path that is not UTF-8")?;
    let is_plain = |text: &str| !text.contains(char::is_control);
    ensure!(
        is_plain(program) && is_plain(hint),
        "a path of several lines"
    );
    let game = Game {
        name: recipe.title.name.clone(),
        exec: format!("{} run {id}", exec_quote(program)),
        ..Game::default()
    };
    let over = Arc::new(AtomicBool::new(false));
    let (windows, told) = channel();
    let worker = Worker {
        hint: [HINT, "=", hint].concat(),
        files,
        id,
        run: Run {
            pid: ours,
            started,
            windows: Vec::new(),
        },
        known: HashMap::new(),
    };
    let hint = hint.to_string();
    let named = |name: &str| std::thread::Builder::new().name(name.into());
    let paths = paths.clone();
    let worker = named("taskbar").spawn(move || {
        if let Err(error) = worker.work(game, &paths, &told) {
            eprintln!("-- the taskbar may not show the game's icon: {error:#}");
        }
    })?;
    let (is_over, tell) = (Arc::clone(&over), windows.clone());
    let script = named("taskbar script").spawn(move || {
        let end = suspend::follow(&script_of(ours), WINDOWS, &is_over, |text| {
            // The worker may have given up.
            let _ = tell.send(text.to_string());
            Ok(())
        });
        if let Err(error) = end {
            eprintln!("-- the taskbar may not show the game's icon: {error:#}");
        }
    })?;
    plan.env_set.insert(HINT.to_string(), hint);
    Ok(Some(Taskbar {
        over,
        windows: Some(windows),
        script,
        worker,
    }))
}

impl Drop for Taskbar {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
        // Whatever is not done by then, the next launch does: it finds that this one has ended.
        if ends(&self.script) {
            self.windows = None;
            ends(&self.worker);
        }
    }
}

fn ends(thread: &JoinHandle<()>) -> bool {
    let until = Instant::now() + ENDS_WITHIN;
    while !thread.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    thread.is_finished()
}

/// What the script in KWin of a launch is called.
fn script_of(pid: u32) -> String {
    format!("ferestre-taskbar-{pid}")
}

/// An id that a file can be named after.
fn game_id(id: &str) -> Option<String> {
    let is_one = is_store_product_id(id) || local::is_local_id(id);
    is_one.then(|| id.to_ascii_uppercase())
}

/// Take away what a game that is removed has here.
pub fn forget(paths: &Paths, product_id: &str) {
    let Some(id) = game_id(product_id) else {
        return;
    };
    if let Err(error) = Files::of(paths).forget(&id) {
        eprintln!("-- the game's entry for the taskbar was not removed: {error:#}");
    }
}

/// Take away what every game has here, and return the files that went. `data` is
/// `$XDG_DATA_HOME`.
pub fn forget_all(data: &Path) -> Vec<PathBuf> {
    Files(data.to_path_buf())
        .forget_all()
        .unwrap_or_else(|error| {
            eprintln!("-- the games' entries for the taskbar were not removed: {error:#}");
            Vec::new()
        })
}

/// What a process has to do with the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    None,
    Hinted,
    Hidden,
}

struct Worker {
    files: Files,
    id: String,
    run: Run,
    /// The variable, as it is in the environment of the game.
    hint: String,
    /// By pid and start. A suspended game's memory may be elsewhere, so it is asked only once.
    known: HashMap<(u32, u64), Part>,
}

impl Worker {
    /// Until nobody tells of windows any more, which is when the game has ended.
    fn work(mut self, game: Game, paths: &Paths, told: &Receiver<String>) -> Result<()> {
        for ended in self.files.begins(&self.id, game, self.run.clone())? {
            suspend::forget_script(&script_of(ended));
        }
        if let Some(picture) = art::icon(paths, &self.id) {
            self.files.has_picture(&self.id, &picture)?;
        }
        while let Ok(text) = told.recv() {
            // Only the last is still so.
            let text = told.try_iter().last().unwrap_or(text);
            self.look(&serde_json::from_str::<Vec<Window>>(&text)?)?;
        }
        self.files.ends(&self.id, &self.run)
    }

    fn look(&mut self, windows: &[Window]) -> Result<()> {
        let (mut seen, mut has_icon) = (Vec::new(), None);
        for window in windows {
            let program = match window.app.is_empty() {
                true => &window.class,
                false => &window.app,
            };
            let part = self.part(Path::new("/proc"), window.pid);
            if part == Part::None || program.starts_with(bar::APP_ID) {
                continue;
            }
            // It may have closed by now.
            if let Ok(is_plain) = look::is_plain(window) {
                has_icon = Some(has_icon == Some(true) || !is_plain);
            }
            if !program.is_empty() {
                seen.push(Seen {
                    program: program.clone(),
                    is_hidden: part == Part::Hidden && !self.files.is_known(program),
                });
            }
        }
        // Between two windows the one before still counts.
        if seen.is_empty() {
            return Ok(());
        }
        self.run.windows = seen;
        self.files.saw(&self.id, has_icon, &self.run)
    }

    /// Whether `pid` is of the game. A sandbox starts its processes below the launch, and Wine
    /// may start one beside it, which then has the hint.
    fn part(&mut self, proc: &Path, pid: u32) -> Part {
        let Some(start) = start_time(proc, pid) else {
            return Part::None;
        };
        if let Some(part) = self.known.get(&(pid, start)) {
            return *part;
        }
        let part = match self.has_hint(proc, pid) {
            true => Part::Hinted,
            false if self.is_below(proc, pid) => Part::Hidden,
            false => Part::None,
        };
        self.known.insert((pid, start), part);
        part
    }

    fn has_hint(&self, proc: &Path, pid: u32) -> bool {
        std::fs::read(proc.join(pid.to_string()).join("environ")).is_ok_and(|env| {
            let mut all = env.split(|b| *b == 0);
            all.any(|it| OsStr::from_bytes(it) == OsStr::new(&self.hint))
        })
    }

    fn is_below(&self, proc: &Path, pid: u32) -> bool {
        std::iter::successors(Some(pid), |pid| bar::audio::parent(proc, *pid))
            .take(64)
            .take_while(|pid| *pid > 1)
            .any(|pid| pid == self.run.pid)
    }
}

/// Tells all windows, now and a moment after one comes, goes or gets another icon: a program
/// often shows its window first and gives it an icon then.
const WINDOWS: &str = "\
const soon = new QTimer();
soon.singleShot = true;
soon.interval = 700;
soon.timeout.connect(() => tell(JSON.stringify(Array.from(workspace.stackingOrder)
    .filter(w => w.normalWindow)
    .map(w => ({
        id: String(w.internalId), pid: w.pid, app: String(w.desktopFileName || ''),
        class: String(w.resourceClass || ''), title: String(w.caption || '')
    })))));
const later = () => { if (!soon.active) soon.start(); };
const follow = w => {
    if (!w.normalWindow) return;
    w.iconChanged.connect(later);
    w.desktopFileNameChanged.connect(later);
    w.windowClassChanged.connect(later);
    later();
};
workspace.windowAdded.connect(follow);
workspace.windowRemoved.connect(later);
workspace.stackingOrder.forEach(follow);
later();
";

#[cfg(test)]
mod tests;
