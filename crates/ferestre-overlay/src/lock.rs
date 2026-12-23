//! Hears that the screen is about to be locked, and when it is free again.
//!
//! On an X11 session a screen locker needs the keyboard and pointer grabs, and
//! gives up if the panel has them. Lockers are started by logind's signals or
//! by the X server's screen saver, so the panel listens to both.
//!
//! Not every locker says when it is done. What is certain is kept until its
//! opposite is heard, and a mere request to lock counts for a moment only. A
//! locker on X11 that says nothing is seen by its window, see game.rs.

use std::time::{Duration, Instant};

use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_util::StreamExt;
use gtk::prelude::*;
use gtk::{gio, glib};
use x11rb::connection::Connection;
use x11rb::protocol::screensaver::{self, ConnectionExt as _};
use x11rb::protocol::Event;

/// How long a locker may take to show up after it was asked to.
const LOCKER_STARTS: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// Somebody asked for a lock, or for its end.
    Lock,
    Unlock,
    /// The desktop says that its own session is locked, or is not.
    Session(bool),
    Sleep(bool),
    ScreenSaver(bool),
}

#[derive(Default)]
pub struct Locked {
    session: bool,
    sleep: bool,
    screen_saver: bool,
    asked: Option<Instant>,
}

impl Locked {
    /// Takes a signal in. True if the panel has to make room now.
    pub fn hear(&mut self, signal: Signal, now: Instant) -> bool {
        match signal {
            Signal::Lock => self.asked = Some(now),
            Signal::Unlock => self.asked = None,
            Signal::Session(on) => {
                self.session = on;
                self.asked = self.asked.filter(|_| on);
            }
            Signal::Sleep(on) => self.sleep = on,
            Signal::ScreenSaver(on) => self.screen_saver = on,
        }
        matches!(
            signal,
            Signal::Lock | Signal::Session(true) | Signal::Sleep(true) | Signal::ScreenSaver(true)
        )
    }

    pub fn is_locked(&self, now: Instant) -> bool {
        let starting = self
            .asked
            .is_some_and(|at| now.duration_since(at) < LOCKER_STARTS);
        self.session || self.sleep || self.screen_saver || starting
    }
}

/// Calls back on the main loop. `screen_saver` is for a real X11 session:
/// XWayland's own screen saver means nothing.
pub fn watch(screen_saver: bool, heard: impl Fn(Signal) + 'static) {
    let (send, mut signals) = unbounded();
    if screen_saver {
        let send = send.clone();
        std::thread::spawn(move || watch_screen_saver(&send));
    }
    glib::spawn_future_local(async move {
        let bus = watch_logind(send).await;
        while let Some(signal) = signals.next().await {
            heard(signal);
        }
        drop(bus);
    });
}

const LOGIND: &str = "org.freedesktop.login1";
const SESSION: &str = "org.freedesktop.login1.Session";

async fn watch_logind(send: UnboundedSender<Signal>) -> Option<gio::DBusConnection> {
    let bus = gio::bus_get_future(gio::BusType::System).await.ok()?;
    bus.set_exit_on_close(false);
    // Lock comes from the session's own object. Any session's will do: closing
    // the panel once too often is harmless.
    for (interface, name) in [
        (SESSION, "Lock"),
        (SESSION, "Unlock"),
        ("org.freedesktop.login1.Manager", "PrepareForSleep"),
    ] {
        let send = send.clone();
        #[allow(deprecated)]
        bus.signal_subscribe(
            Some(LOGIND),
            Some(interface),
            Some(name),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, body| {
                let signal = match name {
                    "Lock" => Signal::Lock,
                    "Unlock" => Signal::Unlock,
                    // PrepareForSleep(false) is the end of the sleep.
                    _ => Signal::Sleep(body.get::<(bool,)>() != Some((false,))),
                };
                let _ = send.unbounded_send(signal);
            },
        );
    }
    // This one lasts until the desktop takes it back, so it has to be this
    // session's own.
    let session = bus
        .call_future(
            Some(LOGIND),
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "GetSession",
            Some(&("auto",).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            3000,
        )
        .await;
    if let Some(path) = session.ok().filter(|answer| answer.n_children() == 1) {
        #[allow(deprecated)]
        bus.signal_subscribe(
            Some(LOGIND),
            Some("org.freedesktop.DBus.Properties"),
            Some("PropertiesChanged"),
            path.child_value(0).str(),
            Some(SESSION),
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, body| {
                let changed = glib::VariantDict::new(Some(&body.child_value(1)));
                if let Ok(Some(on)) = changed.lookup("LockedHint") {
                    let _ = send.unbounded_send(Signal::Session(on));
                }
            },
        );
    }
    Some(bus)
}

/// On a connection of its own, to hear of it at once.
fn watch_screen_saver(send: &UnboundedSender<Signal>) -> Option<()> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    conn.screensaver_query_version(1, 1).ok()?.reply().ok()?;
    conn.screensaver_select_input(root, screensaver::Event::NOTIFY_MASK)
        .ok()?
        .check()
        .ok()?;
    loop {
        if let Event::ScreensaverNotify(event) = conn.wait_for_event().ok()? {
            let on = event.state != screensaver::State::OFF;
            send.unbounded_send(Signal::ScreenSaver(on)).ok()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_to_lock_is_forgotten_and_a_lock_is_not() {
        let start = Instant::now();
        let later = start + LOCKER_STARTS;
        let mut locked = Locked::default();
        assert!(!locked.is_locked(start));
        assert!(locked.hear(Signal::Lock, start));
        assert!(locked.is_locked(start));
        // Lockers that never say Unlock must not keep the bar away for good.
        assert!(!locked.is_locked(later));
        for (on, off) in [
            (Signal::Session(true), Signal::Session(false)),
            (Signal::Sleep(true), Signal::Sleep(false)),
            (Signal::ScreenSaver(true), Signal::ScreenSaver(false)),
        ] {
            assert!(locked.hear(on, start));
            assert!(locked.is_locked(later), "{on:?}");
            assert!(!locked.hear(off, later), "{off:?} is no reason to close");
            assert!(!locked.is_locked(later), "{off:?}");
        }
        locked.hear(Signal::Lock, start);
        assert!(!locked.hear(Signal::Unlock, start));
        assert!(!locked.is_locked(start));
    }
}
