//! Hears that the screen is about to be locked.
//!
//! On an X11 session a screen locker needs the keyboard and pointer grabs, and
//! gives up if the panel has them. Lockers are started by logind's signals or
//! by the X server's screen saver, so the panel listens to both.

use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_util::StreamExt;
use gtk::{gio, glib};
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::{self, ConnectionExt as _};
use x11rb::protocol::Event;

/// Calls back on the main loop. `screen_saver` is for a real X11 session:
/// XWayland's own screen saver means nothing.
pub fn watch(screen_saver: bool, locking: impl Fn() + 'static) {
    let (send, mut signals) = unbounded();
    if screen_saver {
        let send = send.clone();
        std::thread::spawn(move || watch_screen_saver(&send));
    }
    glib::spawn_future_local(async move {
        let bus = watch_logind(send).await;
        while signals.next().await.is_some() {
            locking();
        }
        drop(bus);
    });
}

async fn watch_logind(send: UnboundedSender<()>) -> Option<gio::DBusConnection> {
    let bus = gio::bus_get_future(gio::BusType::System).await.ok()?;
    bus.set_exit_on_close(false);
    // Lock comes from the session's own object. Any session's will do: closing
    // the panel once too often is harmless.
    for (interface, signal) in [
        ("org.freedesktop.login1.Session", "Lock"),
        ("org.freedesktop.login1.Manager", "PrepareForSleep"),
    ] {
        let send = send.clone();
        #[allow(deprecated)]
        bus.signal_subscribe(
            Some("org.freedesktop.login1"),
            Some(interface),
            Some(signal),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, body| {
                // PrepareForSleep(false) is the end of the sleep.
                if body.get::<(bool,)>() != Some((false,)) {
                    let _ = send.unbounded_send(());
                }
            },
        );
    }
    Some(bus)
}

/// On a connection of its own, to hear of it at once.
fn watch_screen_saver(send: &UnboundedSender<()>) -> Option<()> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    conn.screensaver_query_version(1, 1).ok()?.reply().ok()?;
    conn.screensaver_select_input(root, screensaver::Event::NOTIFY_MASK)
        .ok()?
        .check()
        .ok()?;
    loop {
        if let Event::ScreensaverNotify(event) = conn.wait_for_event().ok()? {
            if event.state != screensaver::State::OFF {
                send.unbounded_send(()).ok()?;
            }
        }
    }
}
