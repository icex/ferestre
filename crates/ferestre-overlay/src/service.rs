//! The login's one bar: the launches it is for, and the workers behind its
//! widgets.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result};
use ferestre_core::bar::overlay::{Overlay, StopError, STOP_ANSWER};
use ferestre_core::bar::Launch;
use futures_channel::mpsc::UnboundedSender;
use serde_json::json;

use crate::bar::Bar;
use crate::state::{
    AudioState, AudioStatus, FriendsState, Listing, Request, SocialStatus, Sources, Stop, Update,
};
use crate::{emit, Control};

/// Set while the bar runs on X11 for the sake of one game.
const FOR_FOCUS_VAR: &str = "FERESTRE_OVERLAY_FOR_FOCUS";

/// In a test the test is the workers: it is told what they would be.
pub struct Told;

impl Sources for Told {
    fn launch(&self, _: &Launch) {}

    fn request(&self, request: Request) {
        emit(json!({"event": "request", "request": request}));
    }
}

/// The workers of the login's bar.
///
/// The audio and social ones (ferestre_core::bar::audio and ::social) are
/// written beside this and join here: [`Sources::launch`] starts them for a
/// game, [`Sources::request`] passes on what the player does, and their
/// snapshots go to the bar as [`Control::State`]. Until then the widgets say
/// that there is nothing behind them.
pub struct Workers {
    overlay: Arc<Overlay>,
    send: UnboundedSender<Control>,
    launch: RefCell<Option<String>>,
}

pub fn start(send: &UnboundedSender<Control>) -> Result<Option<(Arc<Overlay>, Workers)>> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no runtime directory")?;
    let changed = send.clone();
    let overlay = Overlay::start(&PathBuf::from(runtime), move || {
        let _ = changed.unbounded_send(Control::Launches);
    })?;
    Ok(overlay.map(|overlay| {
        let overlay = Arc::new(overlay);
        let workers = Workers {
            overlay: overlay.clone(),
            send: send.clone(),
            launch: RefCell::default(),
        };
        (overlay, workers)
    }))
}

fn tell(send: &UnboundedSender<Control>, update: Update) {
    let _ = send.unbounded_send(Control::State(Box::new(update)));
}

impl Sources for Workers {
    fn launch(&self, launch: &Launch) {
        self.launch.replace(Some(launch.id.clone()));
        tell(
            &self.send,
            Update {
                audio: Some(AudioState {
                    status: AudioStatus::Unavailable(
                        "This build of the bar has no volume control yet.".into(),
                    ),
                    volume: 1.0,
                    muted: false,
                }),
                friends: Some(FriendsState {
                    status: SocialStatus::TooOld,
                    ..Listing::default()
                }),
                achievements: Some(Listing {
                    status: SocialStatus::TooOld,
                    ..Listing::default()
                }),
                ..Update::default()
            },
        );
    }

    fn request(&self, request: Request) {
        if request != Request::Stop {
            return;
        }
        let Some(id) = self.launch.borrow().clone() else {
            return;
        };
        let (overlay, send) = (self.overlay.clone(), self.send.clone());
        // It waits for the game's answer.
        std::thread::spawn(move || {
            let stop = match overlay.request_stop(&id, STOP_ANSWER) {
                Ok(result) => result.into(),
                Err(StopError::Ended) => Stop::Ended,
                Err(StopError::Busy) => Stop::Busy,
                Err(StopError::NoAnswer) => Stop::NoAnswer,
            };
            tell(
                &send,
                Update {
                    stop: Some(stop),
                    ..Update::default()
                },
            );
        });
    }
}

/// Where the widgets' places are kept.
pub fn layout_file() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local/state")))
        .map(|state| state.join("ferestre/bar.json"))
}

/// Starts this program again with another display method. The launches find
/// the new one by themselves, as after a crash.
pub fn restart(bar: &Rc<Bar>, backend: Option<&str>) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    emit(json!({"event": "restarting", "backend": backend.unwrap_or("auto")}));
    bar.shut_down();
    let mut command = std::process::Command::new(exe);
    match backend {
        Some(backend) => command.args(["--backend", backend]).env(FOR_FOCUS_VAR, "1"),
        None => command.env_remove(FOR_FOCUS_VAR),
    };
    let error = command.exec();
    emit(json!({"event": "unavailable", "reason": format!("starting again: {error}")}));
    std::process::exit(1);
}

/// The same as soon as the player said that a game does not need it after all.
pub fn restart_if_unneeded(bar: &Rc<Bar>) {
    if std::env::var_os(FOR_FOCUS_VAR).is_some() && !bar.has_use_for_x11() {
        restart(bar, None);
    }
}

/// Back to the usual display method once no game needs the other one.
pub fn restart_when_idle(bar: &Rc<Bar>) {
    if std::env::var_os(FOR_FOCUS_VAR).is_some() && bar.is_without_games() {
        restart(bar, None);
    }
}
