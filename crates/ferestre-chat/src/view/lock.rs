//! Hears that the screen is being locked, whatever does it, and that it is free
//! again: logind's signals, and the desktop's own screen saver interface. The
//! bar's `lock` command comes on top of this, and covers the X server's screen
//! saver.

use ferestre_chat::locked::Signal;
use gtk::gio;
use gtk::glib::variant::{ObjectPath, ToVariant};
use gtk::glib::{self, VariantTy};

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";

/// Calls back on the main loop. The connections have to be kept.
pub fn watch(heard: impl Fn(Signal) + Clone + 'static) -> Vec<gio::DBusConnection> {
    let bus = |kind| {
        let bus = gio::bus_get_sync(kind, gio::Cancellable::NONE).ok()?;
        bus.set_exit_on_close(false);
        Some(bus)
    };
    let (system, desktop) = (bus(gio::BusType::System), bus(gio::BusType::Session));
    if let Some(bus) = &system {
        // Any session's will do: a mute too many is harmless.
        let tell = heard.clone();
        listen(bus, None, Some(SESSION), "Lock", move |_, _| {
            tell(Signal::Asked(true))
        });
        let tell = heard.clone();
        listen(
            bus,
            None,
            Some(MANAGER),
            "PrepareForSleep",
            move |_, body| tell(Signal::Sleep(is_on(body))),
        );
        listen_to_own_session(bus, heard.clone());
    }
    if let Some(bus) = &desktop {
        // Each desktop has its own name in front of it, and some have two.
        listen(bus, None, None, "ActiveChanged", move |interface, body| {
            if interface.ends_with(".ScreenSaver") {
                heard(Signal::ScreenSaver(is_on(body)));
            }
        });
    }
    system.into_iter().chain(desktop).collect()
}

/// With `false` it is the end of the sleep or the lock.
fn is_on(body: &glib::Variant) -> bool {
    body.get::<(bool,)>() != Some((false,))
}

/// Anybody's signal, or logind's own about this session. Every program may send
/// one, and what says that the screen is free must not be made up.
fn listen(
    bus: &gio::DBusConnection,
    session: Option<&str>,
    interface: Option<&str>,
    signal: &str,
    heard: impl Fn(&str, &glib::Variant) + 'static,
) {
    bus.signal_subscribe(
        session.map(|_| LOGIND),
        interface,
        Some(signal),
        session,
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, interface, _, body| heard(interface, body),
    );
}

/// The end of a lock counts only if it is this session's own.
fn listen_to_own_session(bus: &gio::DBusConnection, heard: impl Fn(Signal) + Clone + 'static) {
    let system = bus.clone();
    bus.call(
        Some(LOGIND),
        "/org/freedesktop/login1",
        MANAGER,
        "GetSession",
        Some(&("auto",).to_variant()),
        Some(VariantTy::new("(o)").expect("a type")),
        gio::DBusCallFlags::NONE,
        3000,
        gio::Cancellable::NONE,
        move |answer| {
            let Some((session,)) = answer.ok().and_then(|it| it.get::<(ObjectPath,)>()) else {
                return;
            };
            let (own, tell) = (Some(session.as_str()), heard.clone());
            listen(&system, own, Some(SESSION), "Unlock", move |_, _| {
                tell(Signal::Asked(false))
            });
            let properties = Some("org.freedesktop.DBus.Properties");
            listen(
                &system,
                own,
                properties,
                "PropertiesChanged",
                move |_, body| {
                    let changed = glib::VariantDict::new(Some(&body.child_value(1)));
                    if let Ok(Some(on)) = changed.lookup("LockedHint") {
                        heard(Signal::Session(on));
                    }
                },
            );
        },
    );
}
