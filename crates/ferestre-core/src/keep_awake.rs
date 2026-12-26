//! Keep the screen on and the machine awake while a game runs.
//!
//! Playing with a controller is not activity to a Wayland desktop: KDE and
//! GNOME see no keyboard or mouse, dim the screen, lock it, turn the monitor
//! off and in the end suspend, in the middle of a game. Many games ask for
//! the screen to stay on themselves; many do not.
//!
//! Two requests, held for as long as the returned [`KeepAwake`] lives:
//!
//! - `org.freedesktop.ScreenSaver.Inhibit` on the session bus: no dimming,
//!   no screen lock, no monitor power-off. The desktop drops it the moment
//!   the connection that asked closes, so it ends with this process, however
//!   it ends.
//! - A logind block on sleep and idle (`systemd-inhibit`), so the machine
//!   does not suspend. Its child also watches this process, and lets go
//!   when it is gone, if it was never told to.
//!
//! Neither is required: a desktop without either, or a sandbox without the
//! buses, gets no inhibition and an unchanged launch.

use crate::dbus::Bus;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};

const APP: &str = "Ferestre";

/// Held while a game runs; dropping it lets the desktop sleep again.
pub struct KeepAwake {
    screen: Option<UnixStream>,
    sleep: Option<Child>,
}

impl KeepAwake {
    /// Whether the screen request was granted.
    pub fn screen_held(&self) -> bool {
        self.screen.is_some()
    }

    /// Whether the sleep block is in place.
    pub fn sleep_held(&self) -> bool {
        self.sleep.is_some()
    }
}

impl KeepAwake {
    /// Ask for the screen again when the desktop has not granted it, as at
    /// login, before it answers.
    pub fn retry_screen(&mut self, why: &str) {
        if self.screen.is_none() && std::env::var_os("FERESTRE_NO_KEEP_AWAKE").is_none() {
            self.screen = inhibit_screensaver(why).ok();
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // Closing the connection is the release.
        self.screen.take();
        if let Some(mut child) = self.sleep.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Keep the screen on and the machine awake, saying `why` to the desktop.
pub fn hold(why: &str) -> KeepAwake {
    if std::env::var_os("FERESTRE_NO_KEEP_AWAKE").is_some() {
        return KeepAwake {
            screen: None,
            sleep: None,
        };
    }
    KeepAwake {
        screen: inhibit_screensaver(why).ok(),
        sleep: block_sleep(why),
    }
}

fn block_sleep(why: &str) -> Option<Child> {
    // The watcher's own loop: it ends when this process does, taking the
    // inhibitor with it, if `Drop` never ran.
    let watch = "while kill -0 \"$0\" 2>/dev/null; do sleep 5; done";
    Command::new("systemd-inhibit")
        .args([
            "--what=sleep:idle",
            &format!("--who={APP}"),
            &format!("--why={why}"),
            "--mode=block",
            "sh",
            "-c",
            watch,
            &std::process::id().to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

fn inhibit_screensaver(why: &str) -> std::io::Result<UnixStream> {
    let mut bus = Bus::session()?;
    // The reply to Inhibit, or an error if nothing owns the name.
    bus.call(
        "org.freedesktop.ScreenSaver",
        "/org/freedesktop/ScreenSaver",
        "org.freedesktop.ScreenSaver",
        "Inhibit",
        &[APP, why],
    )?;
    // Later traffic (signals, if any) is never read; it may not fill the
    // socket and block the bus, and the bus drops a reader that falls behind
    // anyway, which also ends the inhibition. Nothing is subscribed, so none
    // is sent.
    bus.into_stream()
}
