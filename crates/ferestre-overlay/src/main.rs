//! Ferestre's in-game bar: one process outside the game that shows a panel
//! over it.
//!
//! `ferestre-overlay --bar-dir DIR [--title NAME] [--backend auto|layer-shell|x11]
//! [--input take-focus|keep-focus]`
//!
//! DIR is the launch's directory, the one its game has in FERESTRE_BAR_DIR.
//! `keep-focus` is for a game that minimizes itself when it loses the focus, as
//! exclusive fullscreen Direct3D 9 does. It needs the x11 backend, where the
//! panel then only grabs the input. The game still thinks it is in front, so
//! one that reads the pointer's place sees it move.
//!
//! Commands come in on standard input, one per line: `open`, `close`,
//! `toggle`, `quit`. Closing standard input quits too. What happened goes out
//! on standard output as one JSON object per line. Launch registration will
//! drive this over its socket; until then these lines are the interface, and
//! what tests/overlay_session.py uses. Every `opened` is followed by one
//! `closed` with its reason, as soon as the panel is gone. `focus` then says
//! whether the game is in front again. It is left out if the player went to
//! another window (`switched`), the screen is being locked (`locked`), or the
//! panel was opened again first.

mod backend;
mod bar;
mod game;
mod layer;
mod lock;
mod pause;
mod sway;
mod x11;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use backend::{Backend, Offer};
use futures_util::StreamExt;
use gtk::{gdk, glib};
use serde_json::json;

pub struct Options {
    bar_dir: PathBuf,
    title: String,
    /// Set by `--backend`: tests and bug reports only.
    forced: Option<Backend>,
    keep_focus: bool,
}

fn options(args: impl Iterator<Item = String>) -> Result<Options> {
    let (mut bar_dir, mut title, mut forced, mut keep_focus) = (None, None, None, false);
    let mut args = args;
    while let Some(name) = args.next() {
        let value = args
            .next()
            .with_context(|| format!("{name} needs a value"))?;
        match (name.as_str(), value.as_str()) {
            ("--bar-dir", _) => bar_dir = Some(PathBuf::from(value)),
            ("--title", _) => title = Some(value),
            ("--backend", "auto") => forced = None,
            ("--backend", "layer-shell") => forced = Some(Backend::Layer),
            ("--backend", "x11") => forced = Some(Backend::X11),
            ("--input", "take-focus") => keep_focus = false,
            ("--input", "keep-focus") => keep_focus = true,
            _ => bail!("unknown option {name} {value}"),
        }
    }
    Ok(Options {
        bar_dir: bar_dir.context("--bar-dir is required")?,
        title: title.unwrap_or_else(|| "Game".into()),
        // Layer-shell always takes the focus.
        forced: if keep_focus {
            Some(Backend::X11)
        } else {
            forced
        },
        keep_focus,
    })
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
    let options = options(std::env::args().skip(1))?;
    // After the restart the choice is already made: only layer-shell needs it.
    let restarted = layer::take_restarted();
    let backend = if restarted {
        Backend::Layer
    } else {
        pick_backend(options.forced)?
    };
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
    let bar = bar::Bar::new(&options, shell)?;
    let main_loop = glib::MainLoop::new(None, false);

    let (send, mut commands) = futures_channel::mpsc::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if send.unbounded_send(line).is_err() {
                break;
            }
        }
    });
    let quit = main_loop.clone();
    glib::spawn_future_local(async move {
        while let Some(command) = commands.next().await {
            match command.trim() {
                "open" => bar.open(),
                "close" => bar.request_close("command"),
                "toggle" => bar.toggle(),
                "quit" => break,
                other => {
                    emit(json!({"event": "error", "reason": format!("unknown command {other:?}")}))
                }
            }
        }
        bar.shut_down();
        quit.quit();
    });
    emit(json!({"event": "ready", "backend": backend.name()}));
    main_loop.run();
    Ok(())
}

fn main() {
    if let Err(error) = run() {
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
        assert_eq!(parsed.bar_dir, PathBuf::from("/run/a"));
        assert_eq!(parsed.title, "Hades");
        assert_eq!(parsed.forced, Some(Backend::X11));
        assert!(!parsed.keep_focus);
        let keeping = parse(&["--bar-dir", "/a", "--input", "keep-focus"]).unwrap();
        assert!(keeping.keep_focus);
        assert_eq!(keeping.forced, Some(Backend::X11));
        assert!(parse(&[]).is_err());
        assert!(parse(&["--bar-dir"]).is_err());
        assert!(parse(&["--bar-dir", "/a", "--backend", "gnome"]).is_err());
    }
}
