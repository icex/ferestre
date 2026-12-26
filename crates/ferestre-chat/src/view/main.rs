//! The chat's window: WebKitGTK 4.1 in GTK 3, over the game.
//!
//! Started by `ferestre-chat`, never by hand. The first command has to be
//! `hello`, because GTK must be told which display to use before it starts.

mod app;
mod input;
mod lock;
mod notice;
mod page;
mod voice;
mod window;

use std::io::BufRead;
use std::sync::{mpsc, Arc};

use anyhow::{bail, Context, Result};
use ferestre_chat::capture::Streams;
use ferestre_chat::protocol::{self, send, Command, Display, Event};
use ferestre_chat::sandbox;
use ferestre_chat::sites::SITES;
use ferestre_chat::storage::{self, Storage};
use futures_channel::mpsc::unbounded;
use futures_util::StreamExt;
use gtk::{gdk, glib};

fn first_command(input: &mut impl BufRead) -> Result<Option<Command>> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    protocol::parse(&line)
        .map(Some)
        .map_err(anyhow::Error::msg)
        .context("the first command is not hello")
}

fn run() -> Result<()> {
    // Cookies and pages belong to nobody else.
    unsafe { libc::umask(0o077) };
    let mut input = std::io::BufReader::new(protocol::take_over()?);
    let (version, player, display, output) = match first_command(&mut input)? {
        Some(Command::Hello {
            version,
            player,
            display,
            output,
        }) => (version, player, display, output),
        None | Some(Command::Quit) => return Ok(()),
        Some(_) => bail!("the first command is not hello"),
    };
    if version != protocol::VERSION {
        bail!("this chat speaks version {}", protocol::VERSION);
    }
    let storage = Storage::open(&storage::root()?, player.as_deref())?;
    let method = window::Method::load(display)?;
    gdk::set_allowed_backends(match display {
        Display::Layer => "wayland",
        Display::X11 => "x11",
    });
    const SHARED_MEMORY: &str = "WEBKIT_DMABUF_RENDERER_FORCE_SHM";
    if display == Display::X11 && std::env::var_os(SHARED_MEMORY).is_none() {
        // On XWayland, WebKit's graphics card buffers came out with red and
        // blue swapped.
        std::env::set_var(SHARED_MEMORY, "1");
    }
    // The name on the notification and on the small window, and what the
    // desktop finds that window's icon by.
    glib::set_application_name("Ferestre");
    glib::set_prgname(Some("io.github.icex.ferestre"));
    // Before GTK's threads, and before the pages' processes.
    let streams = Arc::new(Streams::new(SITES.len()));
    let (streams_changed, changed) = mpsc::channel();
    let heard = streams_changed.clone();
    let sites: Vec<_> = SITES.iter().map(|site| site.id).collect();
    let gate = streams.gate.install(&sites, move || {
        let _ = heard.send(());
    });
    gtk::init().context("the display does not open")?;
    notice::tell_parent(sandbox::TRYING);
    if !page::try_sandbox() {
        bail!(sandbox::missing());
    }
    notice::tell_parent("0");
    let frame = window::Frame::new(method)?;

    let sound = app::Sound {
        works: gate.is_ok(),
        streams,
        changed: streams_changed,
    };
    let app = app::App::new(frame, storage, sound, changed)?;
    app.set_output(output);

    let (sender, mut receiver) = unbounded();
    std::thread::spawn(move || {
        for line in input.lines() {
            let Ok(line) = line else { break };
            if sender.unbounded_send(Some(line)).is_err() {
                return;
            }
        }
        // The bar is gone, and nobody could mute or hang up any more.
        let _ = sender.unbounded_send(None);
    });
    let taking = app.clone();
    glib::spawn_future_local(async move {
        while let Some(line) = receiver.next().await {
            match line.as_deref().map(protocol::parse) {
                Some(Ok(command)) => taking.command(command),
                Some(Err(detail)) => send(&Event::Error {
                    code: "bad-command",
                    detail: Some(detail),
                }),
                None => taking.command(Command::Quit),
            }
        }
    });
    let ending = app.clone();
    glib::unix_signal_add_local(libc::SIGTERM, move || {
        ending.command(Command::Quit);
        glib::ControlFlow::Continue
    });
    let voice = voice::check()
        .and_then(|()| gate.map_err(|error| format!("the sound server is out of reach: {error}")));
    app.set_voice(voice.as_ref().err().cloned());
    send(&Event::Ready {
        version: protocol::VERSION,
        voice: voice.is_ok(),
        voice_reason: voice.err(),
    });
    gtk::main();
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        send(&Event::Unavailable {
            reason: ferestre_chat::protocol::sentence(&error),
        });
        std::process::exit(ferestre_chat::EXPLAINED);
    }
}
