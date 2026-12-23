//! Connects what opens the in-game bar to this desktop.
//!
//! The overlay calls [`start`] on its GLib main loop and gets one [`Toggle`]
//! for each press of the controller button, of the keyboard shortcut, and for
//! each `ferestre bar toggle`. The window uses [`set_up`] to agree on the
//! shortcut with the desktop while the player is there to answer.
//!
//! The shortcut comes from the desktop's GlobalShortcuts portal, or on an X11
//! session from a passive key grab. Where there is neither, the player binds
//! the command by hand.

mod grab;
mod portal;

use ferestre_core::bar::pads::{Pads, Sample};
use ferestre_core::bar::trigger::{
    Button, Commands, Owner, Presses, Shortcut, ShortcutState, Source, Toggle, XboxButton,
};
use ferestre_core::settings;
use futures_channel::mpsc;
use futures_util::StreamExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the pads are read. Often enough for a pointer moved by a stick.
const SAMPLE_EVERY: Duration = Duration::from_millis(10);

const NO_SERVICE: &str = "This desktop has no shortcut service for programs. Bind the command \
                          below to a key in the desktop's own settings.";

/// Ferestre's folders, as [`ferestre_core::paths::Paths`] has them.
#[derive(Debug, Clone)]
pub struct Dirs {
    /// `XDG_RUNTIME_DIR`.
    pub runtime: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
}

/// What [`start`] set up. Dropping it lets go of all of it.
pub struct Triggers {
    shared: Arc<Shared>,
    pads: Option<std::thread::JoinHandle<()>>,
    shortcut: Option<glib::JoinHandle<()>>,
    deliver: glib::JoinHandle<()>,
    _grab: Option<grab::Grab>,
    _commands: Option<Commands>,
}

#[derive(Default)]
struct Shared {
    game: AtomicBool,
    ended: AtomicBool,
}

/// Start listening. Only for the process that is the login's one overlay, and
/// on the thread that runs GLib's main loop, where `act` is called.
///
/// `pads` gets every sample of every controller, from a thread of its own.
/// SDL is meant to be used from one thread, so the overlay should move through
/// the bar with these rather than read the pads again.
pub fn start(
    dirs: &Dirs,
    act: impl Fn(Toggle) + 'static,
    pads: impl Fn(&[Sample]) + Send + 'static,
) -> Triggers {
    let shared = Arc::new(Shared::default());
    let (sender, mut toggles) = mpsc::unbounded();
    let deliver = glib::spawn_future_local(async move {
        while let Some(toggle) = toggles.next().await {
            act(toggle);
        }
    });

    let to = sender.clone();
    let commands = Commands::listen(&dirs.runtime, move |toggle| {
        let _ = to.unbounded_send(toggle);
    })
    .map_err(|e| eprintln!("ferestre bar toggle will not work: {e}"))
    .ok();

    let (to, reading, places) = (sender.clone(), Arc::clone(&shared), dirs.clone());
    let pads = std::thread::Builder::new()
        .name("bar-pads".into())
        .spawn(move || read_pads(&places, &reading, &to, &pads))
        .map_err(|e| eprintln!("the controller will not open the bar: {e}"))
        .ok();

    let press = move || {
        let _ = sender.unbounded_send(Toggle {
            source: Source::Shortcut,
        });
    };
    let mut grabbed = None;
    let mut asked = None;
    match settings::in_game_bar_shortcut(&dirs.config) {
        Err(e) => eprintln!("no shortcut: {e:#}"),
        Ok(keys) if grab::is_x11_session() => {
            let state = match grab::Grab::new(&keys, press) {
                Ok(grab) => {
                    grabbed = Some(grab);
                    has(keys.to_string())
                }
                Err(why) => none(why),
            };
            save(&state, &dirs.state);
        }
        Ok(keys) => {
            let state_dir = dirs.state.clone();
            asked = Some(glib::spawn_future_local(async move {
                keep_shortcut(&keys, state_dir, press).await;
            }));
        }
    }
    Triggers {
        shared,
        pads,
        shortcut: asked,
        deliver,
        _grab: grabbed,
        _commands: commands,
    }
}

impl Triggers {
    /// Say whether a game with the bar runs. While one does, the Xbox button
    /// is the bar's; otherwise it is the Library's.
    pub fn set_game_running(&self, running: bool) {
        self.shared.game.store(running, Ordering::SeqCst);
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
        let samples = pads.sample();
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

fn save(state: &ShortcutState, state_dir: &std::path::Path) {
    if let Err(e) = state.save(state_dir) {
        eprintln!("the shortcut's state was not saved: {e:#}");
    }
}

/// Hold the shortcut the desktop has for the bar. The desktop may ask the
/// player before it gives one out, and a game has just started: so nothing is
/// asked for here that the player has not agreed to in Settings before.
async fn keep_shortcut(wanted: &Shortcut, state_dir: PathBuf, press: impl Fn() + 'static) {
    let session = match portal::Session::open().await {
        Ok(session) => session,
        Err(e) => return save(&none(explain(e)), &state_dir),
    };
    let changed_dir = state_dir.clone();
    let _listening = session.listen(press, move |keys| {
        save(&keys.map_or_else(not_set, has), &changed_dir)
    });
    let agreed = ShortcutState::load(&state_dir).is_some_and(|state| state.keys.is_some());
    let keys = match session.current().await {
        Ok(None) if agreed => session.bind(wanted, "").await,
        keys => keys,
    };
    match keys {
        Ok(Some(keys)) => save(&has(keys), &state_dir),
        // Not a refusal: there may be no answer now and one next time.
        Ok(None) => {}
        Err(e) => eprintln!("no shortcut: {}", explain(e)),
    }
    // Until the task is dropped with its `Triggers`.
    std::future::pending::<()>().await;
}

fn not_set() -> ShortcutState {
    none("No key is set in the desktop's shortcut settings.")
}

fn explain(problem: portal::Problem) -> String {
    match problem {
        portal::Problem::NoService => NO_SERVICE.into(),
        portal::Problem::Declined => "The shortcut was not allowed.".into(),
        portal::Problem::Failed(why) => format!("The desktop's shortcut service failed: {why}"),
    }
}

/// Agree on the shortcut with the desktop, which may ask the player, and keep
/// what came of it. For the window, when the bar is turned on and when the
/// shortcut is changed. `parent` is the portal's name for the window, or empty.
pub async fn set_up(wanted: &Shortcut, state_dir: &std::path::Path, parent: &str) -> ShortcutState {
    let state = if grab::is_x11_session() {
        // Only tried: the overlay holds it while a game runs.
        match grab::Grab::new(wanted, || {}) {
            Ok(_) => has(wanted.to_string()),
            Err(why) => none(why),
        }
    } else {
        match agree(wanted, parent).await {
            Ok(Some(keys)) => has(keys),
            Ok(None) => not_set(),
            Err(e) => none(explain(e)),
        }
    };
    save(&state, state_dir);
    state
}

async fn agree(wanted: &Shortcut, parent: &str) -> Result<Option<String>, portal::Problem> {
    let session = portal::Session::open().await?;
    let keys = match session.current().await? {
        Some(keys) => {
            // The desktop has one already, and only its own settings change
            // it. A version 1 service cannot open them.
            session.configure(parent).await;
            session.current().await?.or(Some(keys))
        }
        None => session.bind(wanted, parent).await?,
    };
    session.close().await;
    Ok(keys)
}

/// Whether the shortcut is this program's to choose: on X11. Elsewhere the
/// desktop gives it out.
pub fn chooses_keys() -> bool {
    grab::is_x11_session()
}
