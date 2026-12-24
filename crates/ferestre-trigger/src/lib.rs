//! Connects what opens the in-game bar to this desktop.
//!
//! The overlay calls [`start`] on its GLib main loop and gets one [`Toggle`]
//! for each press of the controller button, of the keyboard shortcut, and for
//! each `ferestre bar toggle`, and is told when the window wants its chat to
//! end. The window uses [`set_up`] to agree on the shortcut with the desktop
//! while the player is there to answer.
//!
//! The shortcut comes from the desktop's GlobalShortcuts portal, or on an X11
//! session from a passive key grab. Where there is neither, the player binds
//! the command by hand.

mod grab;
mod portal;

use ferestre_core::bar::hold::Hold;
use ferestre_core::bar::pads::{Pads, Sample};
use ferestre_core::bar::trigger::{
    request_shortcut, Button, ChatEnd, Commands, Owner, Presses, Shortcut, ShortcutState, Source,
    Toggle, XboxButton,
};
use ferestre_core::settings;
use futures_channel::mpsc;
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the pads are read. Often enough for a pointer moved by a stick.
const SAMPLE_EVERY: Duration = Duration::from_millis(10);

const NO_SERVICE: &str = "This desktop has no shortcut service for programs. Bind the command \
                          below to a key in the desktop's own settings.";

/// Ferestre's folders, as [`ferestre_core::paths::Paths`] has them.
#[derive(Debug, Clone)]
pub struct Dirs {
    /// `XDG_RUNTIME_DIR`; empty when there is none, for the window.
    pub runtime: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
}

/// What [`start`] set up. Dropping it lets go of all of it.
pub struct Triggers {
    shared: Arc<Shared>,
    pads: Option<std::thread::JoinHandle<()>>,
    keys: Arc<Keys>,
    shortcut: Option<glib::JoinHandle<()>>,
    deliver: glib::JoinHandle<()>,
    _commands: Option<Commands>,
}

/// The overlay's hold on the keyboard shortcut.
struct Keys {
    dirs: Dirs,
    to: mpsc::UnboundedSender<Toggle>,
    /// On X11, the keys that are grabbed.
    held: Mutex<Option<(Shortcut, grab::Grab)>>,
    /// Elsewhere, wakes the task that has the desktop's service.
    again: Option<mpsc::UnboundedSender<()>>,
}

impl Keys {
    /// Take the shortcut from Settings again: when a game starts, and when
    /// the window says that it changed. What came of it, on X11.
    fn refresh(&self) -> Option<ShortcutState> {
        if let Some(again) = &self.again {
            let _ = again.unbounded_send(());
            return None;
        }
        // Held until the state is saved too: the window and a new game may
        // both ask at once.
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let state = self.grab(&mut held);
        save(&state, &self.dirs.state);
        Some(state)
    }

    fn grab(&self, held: &mut Option<(Shortcut, grab::Grab)>) -> ShortcutState {
        let wanted = match settings::in_game_bar_shortcut(&self.dirs.config) {
            Ok(wanted) => wanted,
            Err(e) => return none(format!("{e:#}")),
        };
        if !held.as_ref().is_some_and(|(keys, _)| *keys == wanted) {
            let to = self.to.clone();
            let grabbed = grab::Grab::new(&wanted, move || press(&to));
            // The old keys go also when the new ones are not free: what works
            // is what Settings shows.
            *held = None;
            match grabbed {
                Ok(grab) => *held = Some((wanted.clone(), grab)),
                Err(why) => return none(why),
            }
        }
        has(wanted.to_string())
    }
}

fn press(to: &mpsc::UnboundedSender<Toggle>) {
    let source = Source::Shortcut;
    let _ = to.unbounded_send(Toggle { source });
}

#[derive(Default)]
struct Shared {
    game: AtomicBool,
    ended: AtomicBool,
}

/// Start listening. Only for the process that is the login's one overlay, and
/// on the thread that runs GLib's main loop, where `act` is called.
///
/// `end_chat` is called from another thread. `pads` gets every sample of every
/// controller, from a thread of its own, which also takes them for the bar when
/// `hold` asks for that. SDL is meant to be used from one thread, so the overlay
/// should move through the bar with these rather than read the pads again.
pub fn start(
    dirs: &Dirs,
    hold: &Hold,
    act: impl Fn(Toggle) + 'static,
    end_chat: impl Fn(ChatEnd) + Send + 'static,
    pads: impl Fn(&[Sample]) + Send + 'static,
) -> Triggers {
    let shared = Arc::new(Shared::default());
    let (sender, mut toggles) = mpsc::unbounded();
    let deliver = glib::spawn_future_local(async move {
        while let Some(toggle) = toggles.next().await {
            act(toggle);
        }
    });

    let (again, asked) = mpsc::unbounded();
    let x11 = grab::is_x11_session();
    let keys = Arc::new(Keys {
        dirs: dirs.clone(),
        to: sender.clone(),
        held: Mutex::default(),
        again: (!x11).then_some(again),
    });
    let (to, changed) = (sender.clone(), Arc::clone(&keys));
    let commands = Commands::listen(
        &dirs.runtime,
        move |toggle| {
            let _ = to.unbounded_send(toggle);
        },
        end_chat,
        move || changed.refresh(),
    )
    .map_err(|e| eprintln!("ferestre bar toggle will not work: {e}"))
    .ok();

    // After the socket is there: a window that does not find it has saved the
    // setting before this reads it.
    let shortcut = if x11 {
        keys.refresh();
        None
    } else {
        let (dirs, to) = (dirs.clone(), sender.clone());
        Some(glib::spawn_future_local(async move {
            keep_shortcut(&dirs, &to, asked).await;
        }))
    };

    let (to, reading, places) = (sender, Arc::clone(&shared), dirs.clone());
    let hold = hold.clone();
    let pads = std::thread::Builder::new()
        .name("bar-pads".into())
        .spawn(move || read_pads(&places, &hold, &reading, &to, &pads))
        .map_err(|e| eprintln!("the controller will not open the bar: {e}"))
        .ok();

    Triggers {
        shared,
        pads,
        keys,
        shortcut,
        deliver,
        _commands: commands,
    }
}

impl Triggers {
    /// Say whether a game with the bar runs. While one does, the Xbox button
    /// is the bar's; otherwise it is the Library's.
    pub fn set_game_running(&self, running: bool) {
        if !self.shared.game.swap(running, Ordering::SeqCst) && running {
            self.keys.refresh();
        }
    }
}

impl Drop for Triggers {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::SeqCst);
        if let Some(task) = self.shortcut.take() {
            task.abort();
        }
        self.deliver.abort();
        // The button is the Library's again once this thread has gone.
        if let Some(pads) = self.pads.take() {
            let _ = pads.join();
        }
    }
}

fn read_pads(
    dirs: &Dirs,
    hold: &Hold,
    shared: &Shared,
    to: &mpsc::UnboundedSender<Toggle>,
    tell: &impl Fn(&[Sample]),
) {
    let Some(mut pads) = Pads::load() else {
        eprintln!("no controller in the bar: SDL 2 is not installed");
        return;
    };
    let mut xbox = XboxButton::new(Some(&dirs.runtime), Owner::Bar);
    let mut chosen = Button::Off;
    let mut other: Option<Presses> = None;
    let mut before = false;
    while !shared.ended.load(Ordering::SeqCst) {
        let game = shared.game.load(Ordering::SeqCst);
        if game && !before {
            // Read for each game, so that a change needs no new login.
            chosen = settings::in_game_bar_button(&dirs.config).unwrap_or_else(|e| {
                eprintln!("{e:#}");
                Button::default()
            });
            other = (chosen != Button::Xbox)
                .then(|| chosen.mask().map(Presses::new))
                .flatten();
        }
        before = game;
        let samples = pads.sample_for_bar(hold);
        let now = Instant::now();
        let pressed = xbox.press(&samples, game && chosen == Button::Xbox, now);
        let combined = other.as_mut().and_then(|p| p.next(&samples, now));
        if pressed.or(combined.filter(|_| game)).is_some() {
            let source = Source::Controller;
            let _ = to.unbounded_send(Toggle { source });
        }
        tell(&samples);
        std::thread::sleep(SAMPLE_EVERY);
    }
}

fn has(keys: String) -> ShortcutState {
    ShortcutState {
        keys: Some(keys),
        problem: None,
    }
}

fn none(why: impl Into<String>) -> ShortcutState {
    ShortcutState {
        keys: None,
        problem: Some(why.into()),
    }
}

/// Who gives out the shortcut in this session, for [`ShortcutState`].
fn giver() -> String {
    if grab::is_x11_session() {
        return "x11".into();
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    format!("portal:{desktop}")
}

/// What became of the shortcut the last time it was set up in a session like
/// this one.
pub fn state(state_dir: &Path) -> Option<ShortcutState> {
    ShortcutState::load(state_dir, &giver())
}

fn save(state: &ShortcutState, state_dir: &Path) {
    if let Err(e) = state.save(state_dir, &giver()) {
        eprintln!("the shortcut's state was not saved: {e:#}");
    }
}

/// Hold the shortcut the desktop has for the bar, until the task is dropped
/// with its `Triggers`. Without one, `again` says when to look once more.
async fn keep_shortcut(
    dirs: &Dirs,
    to: &mpsc::UnboundedSender<Toggle>,
    mut again: mpsc::UnboundedReceiver<()>,
) {
    let _held = loop {
        if let Some(held) = hold_shortcut(dirs, to).await {
            break held;
        }
        if again.next().await.is_none() {
            return;
        }
    };
    std::future::pending::<()>().await;
}

/// The desktop may ask the player before it gives a shortcut out, and a game
/// runs now: so nothing is asked for here that the player has not agreed to in
/// Settings, on this desktop, before. A refusal ends that agreement.
async fn hold_shortcut(
    dirs: &Dirs,
    to: &mpsc::UnboundedSender<Toggle>,
) -> Option<(portal::Session, portal::Listening)> {
    let session = match portal::Session::open().await {
        Ok(session) => session,
        Err(portal::Problem::NoService) => {
            save(&none(NO_SERVICE), &dirs.state);
            return None;
        }
        // It may only be slow to start: what was agreed to stays.
        Err(e) => {
            eprintln!("no shortcut: {}", explain(e));
            return None;
        }
    };
    let (to, changed_dir) = (to.clone(), dirs.state.clone());
    let listening = session.listen(
        move || press(&to),
        move |keys| save(&keys.map_or_else(not_set, has), &changed_dir),
    );
    let result = match session.current().await {
        Ok(known) if matches!(known, portal::Known::Keys(_)) || has_agreed(dirs) => {
            let bound = match settings::in_game_bar_shortcut(&dirs.config) {
                Ok(wanted) => session.bind(&wanted, "").await.map_err(explain),
                Err(e) => Err(format!("{e:#}")),
            };
            match (bound, known) {
                (Ok(keys), _) => keys.map_or_else(not_set, has),
                // GNOME sends the presses also without this.
                (Err(why), portal::Known::Keys(keys)) => {
                    eprintln!("the desktop's shortcut may not open the bar: {why}");
                    has(keys)
                }
                (Err(why), _) => none(why),
            }
        }
        // Not a refusal: there may be no answer now and one next time.
        Ok(_) => {
            session.close().await;
            return None;
        }
        Err(e) => {
            eprintln!("no shortcut: {}", explain(e));
            session.close().await;
            return None;
        }
    };
    save(&result, &dirs.state);
    if result.keys.is_none() {
        // A session can be asked for shortcuts only once.
        session.close().await;
        return None;
    }
    Some((session, listening))
}

/// Whether the player has agreed to a shortcut on this desktop before.
fn has_agreed(dirs: &Dirs) -> bool {
    state(&dirs.state).is_some_and(|state| state.keys.is_some())
}

fn not_set() -> ShortcutState {
    none("The desktop has no keys for the bar. Set them in its settings, under Shortcuts.")
}

fn explain(problem: portal::Problem) -> String {
    match problem {
        portal::Problem::NoService => NO_SERVICE.into(),
        portal::Problem::NotInMenu => "The desktop gives shortcuts only to programs in its \
             application menu. Run the AppImage once with --install to add Ferestre."
            .into(),
        portal::Problem::Declined => {
            "No keys were set: the desktop's question was cancelled or turned down.".into()
        }
        portal::Problem::Failed(why) => format!("The desktop's shortcut service failed: {why}"),
    }
}

/// Agree on the shortcut with the desktop, which may ask the player, and keep
/// what came of it. For the window, when the bar is turned on and when the
/// shortcut is changed; the setting has been saved. An overlay that is there
/// takes the new shortcut at once. `parent` is the portal's name for the
/// window, or empty.
pub async fn set_up(wanted: &Shortcut, dirs: &Dirs, parent: &str) -> ShortcutState {
    if grab::is_x11_session() {
        let (wanted, runtime) = (wanted.clone(), dirs.runtime.clone());
        let tried = gio::spawn_blocking(move || {
            // The overlay may hold these very keys, so it is the one to ask.
            if let Some(state) = tell_overlay(&runtime) {
                return state;
            }
            // Only tried: the overlay takes it when a game runs.
            match grab::Grab::new(&wanted, || {}) {
                Ok(_) => has(wanted.to_string()),
                Err(why) => none(why),
            }
        });
        let state = tried
            .await
            .unwrap_or_else(|_| none("The shortcut could not be tried."));
        save(&state, &dirs.state);
        return state;
    }
    let state = match agree(wanted, parent).await {
        Ok(Some(keys)) => has(keys),
        Ok(None) => not_set(),
        Err(e) => none(explain(e)),
    };
    save(&state, &dirs.state);
    let runtime = dirs.runtime.clone();
    let _ = gio::spawn_blocking(move || tell_overlay(&runtime)).await;
    state
}

/// Take note of what the player has set in the desktop's own settings since
/// [`set_up`]. For the window, when the player is back in it.
pub async fn look_again(dirs: &Dirs) {
    if grab::is_x11_session() {
        return;
    }
    let Ok(session) = portal::Session::open().await else {
        return;
    };
    let now = match session.current().await {
        Ok(portal::Known::Keys(keys)) => Some(has(keys)),
        Ok(portal::Known::WithoutKeys) => Some(not_set()),
        // GNOME: it gives what was agreed to at once.
        Ok(portal::Known::Nothing) if has_agreed(dirs) => {
            match settings::in_game_bar_shortcut(&dirs.config) {
                Ok(wanted) => session.bind(&wanted, "").await.ok(),
                Err(_) => None,
            }
            .map(|keys| keys.map_or_else(not_set, has))
        }
        _ => None,
    };
    session.close().await;
    if let Some(now) = now {
        save(&now, &dirs.state);
    }
}

fn tell_overlay(runtime: &Path) -> Option<ShortcutState> {
    if !runtime.is_absolute() {
        return None;
    }
    request_shortcut(runtime).ok().flatten()
}

async fn agree(wanted: &Shortcut, parent: &str) -> Result<Option<String>, portal::Problem> {
    let session = portal::Session::open().await?;
    let mut keys = None;
    let known = session.current().await?;
    let mut asked = false;
    if known == portal::Known::Nothing {
        let begun = Instant::now();
        keys = session.bind(wanted, parent).await?;
        // Nobody answers a question in less. GNOME gives keys that it has at
        // once.
        asked = begun.elapsed() > Duration::from_secs(1);
    }
    if !asked {
        // The desktop has the shortcut already, with or without keys, and only
        // its own settings change them. A version 1 service cannot open those.
        session.configure(parent).await;
        keys = session.current().await?.keys().or(known.keys()).or(keys);
    }
    session.close().await;
    Ok(keys)
}

/// Whether the shortcut is this program's to choose: on X11. Elsewhere the
/// desktop gives it out.
pub fn chooses_keys() -> bool {
    grab::is_x11_session()
}
