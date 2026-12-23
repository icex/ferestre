//! Hears that the screen is being locked, whatever does it: logind's signals,
//! or the desktop's own screen saver interface. The bar's `lock` command comes
//! on top of this, and covers the X server's screen saver.

use gtk::gio;

/// Calls back on the main loop. The connections have to be kept.
pub fn watch(locked: impl Fn() + Clone + 'static) -> Vec<gio::DBusConnection> {
    let mut buses = Vec::new();
    let mut listen = |bus: gio::BusType, signals: &[(&str, &str)]| {
        let Ok(bus) = gio::bus_get_sync(bus, gio::Cancellable::NONE) else {
            return;
        };
        bus.set_exit_on_close(false);
        for (interface, signal) in signals {
            let locked = locked.clone();
            bus.signal_subscribe(
                None,
                Some(interface),
                Some(signal),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                move |_, _, _, _, _, body| {
                    // With `false` it is the end of the sleep or the lock.
                    if body.get::<(bool,)>() != Some((false,)) {
                        locked();
                    }
                },
            );
        }
        buses.push(bus);
    };
    listen(
        gio::BusType::System,
        &[
            ("org.freedesktop.login1.Session", "Lock"),
            ("org.freedesktop.login1.Manager", "PrepareForSleep"),
        ],
    );
    listen(
        gio::BusType::Session,
        &[
            ("org.freedesktop.ScreenSaver", "ActiveChanged"),
            ("org.gnome.ScreenSaver", "ActiveChanged"),
        ],
    );
    buses
}
