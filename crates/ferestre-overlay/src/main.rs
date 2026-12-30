//! Ferestre's in-game bar: one process outside the game that shows a bar and
//! its widgets over it.
//!
//! `ferestre-overlay` without arguments is the login's one bar. It listens for
//! the launches `ferestre run` registers (see ferestre_core::bar), and opens
//! over the one whose window is in front, when the player asks for it with the
//! controller, the shortcut or `ferestre bar toggle` (see ferestre_trigger). It
//! ends ten seconds after the last of them, or of a call. A second one ends at
//! once.
//!
//! `ferestre-overlay --bar-dir DIR [--title NAME] [--input take-focus|keep-focus]
//! [--capability NAME]... [--layout FILE]` is for tests: one game, whose
//! FERESTRE_BAR_DIR is DIR, and no registration. `--backend auto|layer-shell|x11`
//! works with both.
//! `keep-focus` is for a game that minimizes itself when it loses the focus, as
//! exclusive fullscreen Direct3D 9 does. It needs the x11 backend, where the
//! panel then only grabs the input. The game still thinks it is in front, so
//! one that reads the pointer's place sees it move. The login's bar notices such
//! a game by itself, and remembers it.
//!
//! `ferestre-overlay --cover` is something else, a game's picture while that is
//! suspended or comes back: see cover.rs.
//!
//! Commands come in on standard input, one per line: `open`, `close`,
//! `toggle`, `quit`, and `state JSON`, which is a [`state::Update`]. With
//! `--bar-dir`, closing standard input quits too. The login's bar has none, as
//! `ferestre run` starts it. What happened goes out
//! on standard output as one JSON object per line. Every `opened` is followed
//! by one `closed` with its reason, as soon as the panel is gone. `focus` then
//! says whether the game is in front again. It is left out if the player went to
//! another window (`switched`), the screen is being locked (`locked`), or the
//! panel was opened again first. `request` is what a widget asks of the audio
//! and social workers, in a test.

mod backend;
mod bar;
mod chat;
mod cover;
mod draw;
mod game;
mod games;
mod keyboard;
mod kwin;
mod layer;
mod layout;
mod lock;
mod nav;
mod news;
mod pads;
mod passive;
mod pause;
mod people;
mod pictures;
mod service;
mod state;
mod sway;
mod theme;
mod ui;
mod watchdog;
mod widgets;
mod windows;
mod x11;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use backend::{Backend, Offer};
use ferestre_core::bar::hold::Hold;
use ferestre_core::bar::start::Idle;
use ferestre_core::bar::trigger::{ChatEnd, Source};
use ferestre_core::bar::{Launch, StopResult};
use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_util::StreamExt;
use gtk::{gdk, glib};
use serde_json::json;

/// How long the main loop may take to ask a window to close.
const CLOSE_ANSWER: Duration = Duration::from_secs(5);

pub struct Options {
    /// One game, for a test. Without it this is the login's bar.
    bar_dir: Option<PathBuf>,
    title: String,
    /// Set by `--backend`.
    forced: Option<Backend>,
    keep_focus: bool,
    capabilities: Vec<String>,
    /// Where the widgets' places are remembered.
    layout: Option<PathBuf>,
}

fn options(args: impl Iterator<Item = String>) -> Result<Options> {
    let mut options = Options {
        bar_dir: None,
        title: "Game".into(),
        forced: None,
        keep_focus: false,
        capabilities: Vec::new(),
        layout: None,
    };
    let mut args = args;
    while let Some(name) = args.next() {
        let value = args
            .next()
            .with_context(|| format!("{name} needs a value"))?;
        match (name.as_str(), value.as_str()) {
            ("--bar-dir", _) => options.bar_dir = Some(PathBuf::from(value)),
            ("--title", _) => options.title = value,
            ("--backend", "auto") => options.forced = None,
            ("--backend", "layer-shell") => options.forced = Some(Backend::Layer),
            ("--backend", "x11") => options.forced = Some(Backend::X11),
            ("--input", "take-focus") => options.keep_focus = false,
            ("--input", "keep-focus") => options.keep_focus = true,
            ("--capability", _) => options.capabilities.push(value),
            ("--layout", _) => options.layout = Some(PathBuf::from(value)),
            _ => bail!("unknown option {name} {value}"),
        }
    }
    if options.keep_focus {
        // Layer-shell always takes the focus.
        options.forced = Some(Backend::X11);
    }
    Ok(options)
}

/// What the bar is told from outside.
pub enum Control {
    Open,
    Close,
    Toggle {
        source: Source,
    },
    /// The window wants the chat to end. If that is for a sign-out, the lists
    /// of that Player go as well.
    EndChat(ChatEnd),
    State(Box<state::Update>),
    /// From a worker of the login's bar.
    News(service::News),
    /// A launch was registered, or ended.
    Launches,
    /// Ask the game of a launch to close its window, if it is a Linux program.
    CloseNative(Launch, std::sync::mpsc::Sender<Option<StopResult>>),
    /// Now and then, in the login's bar.
    Look,
    Quit,
    Unknown(String),
}

impl Control {
    fn of_line(line: &str) -> Self {
        let line = line.trim();
        match line {
            "open" => Control::Open,
            "close" => Control::Close,
            "toggle" => Control::Toggle {
                source: Source::Command,
            },
            "quit" => Control::Quit,
            _ => match line.strip_prefix("state ").map(serde_json::from_str) {
                Some(Ok(update)) => Control::State(Box::new(update)),
                Some(Err(error)) => Control::Unknown(format!("bad state: {error}")),
                None => Control::Unknown(format!("unknown command {line:?}")),
            },
        }
    }
}

/// Reads commands until standard input closes.
fn read_commands(send: UnboundedSender<Control>, quit_at_the_end: bool) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if send.unbounded_send(Control::of_line(&line)).is_err() {
                return;
            }
        }
        if quit_at_the_end {
            let _ = send.unbounded_send(Control::Quit);
        }
    });
}

pub fn emit(event: serde_json::Value) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{event}").and_then(|()| out.flush());
}

fn pick_backend(forced: Option<Backend>) -> Result<Backend> {
    if let Some(backend) = forced {
        return Ok(backend);
    }
    let offer = Offer {
        layer_shell: backend::compositor_has_layer_shell().unwrap_or(false),
        layer_library: layer::library_loads(),
        // Sway leaves the pointer with the game under an unmanaged X11 window.
        x11: std::env::var_os("SWAYSOCK").is_none() && x11rb::connect(None).is_ok(),
    };
    backend::choose(offer).map_err(anyhow::Error::msg)
}

fn run() -> Result<()> {
    let mut options = options(std::env::args().skip(1))?;
    if options.bar_dir.is_none() && options.layout.is_none() {
        options.layout = service::layout_file();
    }
    // After the restart the choice is already made: only layer-shell needs it.
    let restarted = layer::take_restarted();
    let backend = if restarted {
        Backend::Layer
    } else {
        pick_backend(options.forced)?
    };
    // Not before the start with the layer-shell library, which hands it on.
    let ready = restarted || backend == Backend::X11;
    let handed = if ready { chat::Handed::take() } else { None };
    let shell = match backend {
        Backend::Layer if !restarted => {
            return Err(layer::restart_with_library()).context("restarting with layer-shell");
        }
        Backend::Layer => {
            gdk::set_allowed_backends("wayland");
            gtk::init()?;
            let library = layer::LayerShell::load().context("the layer-shell library is gone")?;
            if !library.is_supported() {
                bail!("the compositor refused layer-shell");
            }
            bar::Shell::Layer(library)
        }
        Backend::X11 => {
            gdk::set_allowed_backends("x11");
            gtk::init()?;
            let grabber = x11::Grabber::load().context("libX11 or libXi is missing")?;
            bar::Shell::X11(Box::new(grabber))
        }
    };
    // While it is an X11 window for one game's sake, it can become a
    // layer-shell one again for the next.
    let kwin = (backend == Backend::Layer || service::is_for_focus())
        .then(kwin::Kwin::connect)
        .flatten();
    let wayland_windows = kwin.is_some();
    let kwin = kwin.filter(|_| backend == Backend::Layer);
    let main_loop = glib::MainLoop::new(None, false);
    let (send, mut controls) = unbounded();
    let one = options.bar_dir.clone();
    let quit_at_the_end = one.is_some();
    let (feed, hold) = (Arc::new(pads::Feed::default()), Hold::default());
    let (links, workers) = match one {
        Some(dir) => (
            bar::Links {
                games: bar::Games::One(dir),
                sources: Rc::new(service::Told),
                pads: pads::Source::Own(hold.clone()),
                hold: hold.clone(),
                kwin,
                settings: None,
            },
            None,
        ),
        None => {
            let Some(workers) = service::start(&send, wayland_windows)? else {
                emit(json!({"event": "already-running"}));
                return Ok(());
            };
            let links = bar::Links {
                games: bar::Games::Registered(workers.overlay.clone()),
                sources: workers.clone(),
                pads: pads::Source::Shared(feed.clone()),
                hold: hold.clone(),
                kwin,
                settings: Some(workers.dirs.config.clone()),
            };
            (links, Some(workers))
        }
    };
    let bar = bar::Bar::new(&options, shell, links)?;
    if let Some(handed) = handed {
        bar.take_over_chat(handed);
    }
    if let Some(workers) = &workers {
        workers.listen(&feed, &hold);
        let closing = send.clone();
        workers.overlay.close_native_with(move |launch| {
            let (answer, result) = std::sync::mpsc::channel();
            let ask = Control::CloseNative(launch.clone(), answer);
            closing.unbounded_send(ask).ok()?;
            // The windows are the main loop's.
            result.recv_timeout(CLOSE_ANSWER).ok().flatten()
        });
        let (weak, workers) = (Rc::downgrade(&bar), workers.clone());
        let _ = bar.restart.set(Box::new(move |backend| {
            if let Some(bar) = weak.upgrade() {
                service::restart(&bar, &workers, backend);
            }
        }));
        let send = send.clone();
        glib::timeout_add_seconds_local(1, move || {
            let _ = send.unbounded_send(Control::Look);
            glib::ControlFlow::Continue
        });
    }
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let send = send.clone();
        glib::unix_signal_add_local(signal, move || {
            let _ = send.unbounded_send(Control::Quit);
            glib::ControlFlow::Continue
        });
    }
    read_commands(send, quit_at_the_end);
    let quit = main_loop.clone();
    let mut idle = Idle::default();
    glib::spawn_future_local(async move {
        while let Some(control) = controls.next().await {
            match control {
                Control::Open => bar.open(),
                Control::Close => bar.request_close("command"),
                Control::Toggle { source } => {
                    emit(json!({"event": "toggle", "source": source}));
                    bar.toggle();
                }
                Control::EndChat(why) => {
                    if let (Some(workers), ChatEnd::SignedOut { player }) = (&workers, &why) {
                        if let Some(update) = workers.signed_out(player.as_deref()) {
                            bar.update(update);
                        }
                    }
                    bar.end_chat_for(&why);
                }
                Control::State(update) => bar.update(*update),
                Control::News(news) => {
                    if let Some(update) = workers.as_ref().and_then(|all| all.hear(news)) {
                        bar.update(update);
                    }
                }
                Control::Launches => {
                    if let Some(workers) = &workers {
                        workers.follow();
                    }
                    bar.launches_changed();
                    bar.restart_when_idle();
                }
                Control::CloseNative(launch, answer) => {
                    let _ = answer.send(bar.close_native(&launch));
                }
                Control::Look => {
                    bar.restart_for_wayland();
                    for update in workers.iter().flat_map(|all| all.look_at_accounts()) {
                        bar.update(update);
                    }
                    let changes = workers.as_ref().is_some_and(|all| all.is_changing());
                    if idle.is_over(changes || !bar.is_without_games(), Instant::now()) {
                        emit(json!({"event": "idle"}));
                        break;
                    }
                }
                Control::Quit => break,
                Control::Unknown(reason) => emit(json!({"event": "error", "reason": reason})),
            }
        }
        service::end(&bar, workers.as_ref());
        quit.quit();
    });
    emit(json!({
        "event": "ready",
        "backend": backend.name(),
        "wayland_windows": wayland_windows,
    }));
    main_loop.run();
    Ok(())
}

fn main() {
    // Another program in the same file: see cover.rs.
    let is_cover = std::env::args().nth(1).is_some_and(|arg| arg == "--cover");
    if let Err(error) = if is_cover { cover::run() } else { run() } {
        emit(json!({"event": "unavailable", "reason": format!("{error:#}")}));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options> {
        options(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn reads_the_options() {
        let parsed = parse(&[
            "--bar-dir",
            "/run/a",
            "--title",
            "Hades",
            "--backend",
            "x11",
        ])
        .unwrap();
        assert_eq!(parsed.bar_dir, Some(PathBuf::from("/run/a")));
        assert_eq!(parsed.title, "Hades");
        assert_eq!(parsed.forced, Some(Backend::X11));
        assert!(!parsed.keep_focus);
        let keeping = parse(&["--bar-dir", "/a", "--input", "keep-focus"]).unwrap();
        assert!(keeping.keep_focus);
        assert_eq!(keeping.forced, Some(Backend::X11));
        let login = parse(&[]).unwrap();
        assert!(login.bar_dir.is_none() && login.forced.is_none());
        assert!(parse(&["--bar-dir"]).is_err());
        assert!(parse(&["--bar-dir", "/a", "--backend", "gnome"]).is_err());
    }

    #[test]
    fn reads_the_commands() {
        assert!(matches!(Control::of_line(" open "), Control::Open));
        assert!(matches!(
            Control::of_line(r#"state {"stop":"asked"}"#),
            Control::State(update) if update.stop == Some(state::Stop::Asked)
        ));
        assert!(matches!(
            Control::of_line(r#"state {"stop":"now"}"#),
            Control::Unknown(_)
        ));
        assert!(matches!(Control::of_line("jump"), Control::Unknown(_)));
    }
}
