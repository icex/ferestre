//! The desktop's GlobalShortcuts portal, as a client of its documented D-Bus
//! interface.
//!
//! A session has one shortcut, [`TOGGLE`]. The desktop decides which keys it
//! gets and tells us in words of its own. Calls that may ask the player answer
//! through a Request object, whose Response signal is listened for before the
//! call is made.

use ferestre_core::bar::trigger::Shortcut;
use futures_channel::oneshot;
use gio::prelude::*;
use glib::variant::{ObjectPath, Variant};
use glib::VariantDict;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";
const REGISTRY: &str = "org.freedesktop.host.portal.Registry";
/// The desktop entry's name, by which the desktop remembers the shortcut.
const APP_ID: &str = "io.github.icex.ferestre";
/// Our shortcut's name within the session.
const TOGGLE: &str = "in-game-bar";
/// For a call the portal answers by itself; it may have to be started first.
const ANSWER: Duration = Duration::from_secs(15);
/// For one that waits for the player.
const PLAYER: Duration = Duration::from_secs(300);

#[derive(Debug)]
pub enum Problem {
    /// No portal, or one without global shortcuts.
    NoService,
    /// The player, or the desktop, said no.
    Declined,
    Failed(String),
}

impl From<glib::Error> for Problem {
    fn from(error: glib::Error) -> Self {
        let missing = [
            gio::DBusError::ServiceUnknown,
            gio::DBusError::NameHasNoOwner,
            gio::DBusError::UnknownMethod,
            gio::DBusError::UnknownInterface,
            gio::DBusError::UnknownObject,
            gio::DBusError::SpawnServiceNotFound,
        ];
        if missing.into_iter().any(|kind| error.matches(kind)) {
            Problem::NoService
        } else {
            Problem::Failed(error.message().trim().to_string())
        }
    }
}

pub struct Session {
    bus: gio::DBusConnection,
    path: ObjectPath,
}

/// A token no other call of this connection has used.
fn token() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("ferestre{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Where the portal puts the request named `token` of the client `unique`.
fn request_path(unique: &str, token: &str) -> String {
    let sender = unique.trim_start_matches(':').replace('.', "_");
    format!("{DESKTOP}/request/{sender}/{token}")
}

/// The keys of our shortcut in an `a(sa{sv})`. `None` when it is not there or
/// has none.
fn keys_in(shortcuts: &Variant) -> Option<String> {
    shortcuts.iter().find_map(|shortcut| {
        (shortcut.n_children() == 2 && shortcut.child_value(0).str() == Some(TOGGLE))
            .then(|| VariantDict::new(Some(&shortcut.child_value(1))))
            .and_then(|about| about.lookup::<String>("trigger_description").ok()?)
            .map(|keys| keys.trim().to_string())
            .filter(|keys| !keys.is_empty())
    })
}

/// Drops the signal subscription with the value.
pub struct Listening {
    bus: gio::DBusConnection,
    ids: Vec<gio::SignalSubscriptionId>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            self.bus.signal_unsubscribe(id);
        }
    }
}

impl Session {
    pub async fn open() -> Result<Session, Problem> {
        let address =
            gio::dbus_address_get_for_bus_sync(gio::BusType::Session, gio::Cancellable::NONE)
                .map_err(|_| Problem::NoService)?;
        // A connection of its own: the portal takes the program's name only
        // before anything else is asked on a connection, and GTK asks early.
        let bus = gio::DBusConnection::for_address_future(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
        )
        .await?;
        bus.set_exit_on_close(false);
        // Without this, or with a portal that does not know it, the desktop
        // takes the name from how the process was started.
        let _ = call(
            &bus,
            REGISTRY,
            "Register",
            &(APP_ID, VariantDict::new(None)).to_variant(),
        )
        .await;
        let options = VariantDict::new(None);
        options.insert("session_handle_token", token());
        let made = request(&bus, "CreateSession", ANSWER, options, |options| {
            (options,).to_variant()
        })
        .await?;
        let path = made
            .lookup::<String>("session_handle")
            .ok()
            .flatten()
            .and_then(|path| ObjectPath::try_from(path).ok())
            .ok_or_else(|| Problem::Failed("it gave no session".into()))?;
        Ok(Session { bus, path })
    }

    /// The keys the desktop has for the bar already.
    pub async fn current(&self) -> Result<Option<String>, Problem> {
        let known = request(
            &self.bus,
            "ListShortcuts",
            ANSWER,
            VariantDict::new(None),
            |options| (&self.path, options).to_variant(),
        )
        .await?;
        Ok(known
            .lookup_value("shortcuts", None)
            .and_then(|shortcuts| keys_in(&shortcuts)))
    }

    /// Ask for the shortcut. The desktop may ask the player, and may give
    /// other keys than `wanted` or none.
    pub async fn bind(&self, wanted: &Shortcut, parent: &str) -> Result<Option<String>, Problem> {
        let about = VariantDict::new(None);
        about.insert("description", "Open or close the in-game bar");
        about.insert("preferred_trigger", wanted.for_portal());
        let shortcuts = vec![(TOGGLE, about)];
        let bound = request(
            &self.bus,
            "BindShortcuts",
            PLAYER,
            VariantDict::new(None),
            |options| (&self.path, shortcuts, parent, options).to_variant(),
        )
        .await?;
        match bound.lookup_value("shortcuts", None) {
            Some(shortcuts) => Ok(keys_in(&shortcuts)),
            None => self.current().await,
        }
    }

    /// Open the desktop's settings for the shortcut, where the portal can.
    pub async fn configure(&self, parent: &str) {
        let parameters = (&self.path, parent, VariantDict::new(None)).to_variant();
        let _ = call(&self.bus, SHORTCUTS, "ConfigureShortcuts", &parameters).await;
    }

    /// Call `press` for each press of the shortcut, and `changed` with the
    /// keys when the player changes them.
    pub fn listen(
        &self,
        press: impl Fn() + 'static,
        changed: impl Fn(Option<String>) + 'static,
    ) -> Listening {
        let ours = self.path.clone();
        let is_ours = move |parameters: &Variant| {
            parameters.n_children() > 1 && parameters.child_value(0).str() == Some(ours.as_str())
        };
        let same = is_ours.clone();
        // The match rules leave the first argument out: older GDBus cannot
        // match an object path there.
        let pressed = subscribe(&self.bus, SHORTCUTS, "Activated", DESKTOP, move |args| {
            if same(args) && args.child_value(1).str() == Some(TOGGLE) {
                press();
            }
        });
        let rebound = subscribe(
            &self.bus,
            SHORTCUTS,
            "ShortcutsChanged",
            DESKTOP,
            move |args| {
                if is_ours(args) {
                    changed(keys_in(&args.child_value(1)));
                }
            },
        );
        Listening {
            bus: self.bus.clone(),
            ids: vec![pressed, rebound],
        }
    }

    pub async fn close(self) {
        let _ = self
            .bus
            .call_future(
                Some(SERVICE),
                self.path.as_str(),
                SESSION,
                "Close",
                None,
                None,
                gio::DBusCallFlags::NONE,
                ANSWER.as_millis() as i32,
            )
            .await;
    }
}

fn subscribe(
    bus: &gio::DBusConnection,
    interface: &str,
    signal: &str,
    path: &str,
    act: impl Fn(&Variant) + 'static,
) -> gio::SignalSubscriptionId {
    bus.signal_subscribe(
        Some(SERVICE),
        Some(interface),
        Some(signal),
        Some(path),
        None,
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, parameters| act(parameters),
    )
}

async fn call(
    bus: &gio::DBusConnection,
    interface: &str,
    method: &str,
    parameters: &Variant,
) -> Result<Variant, glib::Error> {
    bus.call_future(
        Some(SERVICE),
        DESKTOP,
        interface,
        method,
        Some(parameters),
        None,
        gio::DBusCallFlags::NONE,
        ANSWER.as_millis() as i32,
    )
    .await
}

/// Make a call that is answered through a Request, and wait for the answer.
async fn request(
    bus: &gio::DBusConnection,
    method: &str,
    limit: Duration,
    options: VariantDict,
    parameters: impl FnOnce(VariantDict) -> Variant,
) -> Result<VariantDict, Problem> {
    let token = token();
    let unique = bus
        .unique_name()
        .ok_or_else(|| Problem::Failed("no session bus".into()))?;
    options.insert("handle_token", &token);
    let (sender, answer) = oneshot::channel();
    let sender = RefCell::new(Some(sender));
    let _listening = Listening {
        bus: bus.clone(),
        ids: vec![subscribe(
            bus,
            REQUEST,
            "Response",
            &request_path(&unique, &token),
            move |response| {
                if let Some(sender) = sender.take() {
                    let _ = sender.send(response.clone());
                }
            },
        )],
    };
    call(bus, SHORTCUTS, method, &parameters(options)).await?;
    let response = glib::future_with_timeout(limit, answer)
        .await
        .map_err(|_| Problem::Failed("it did not answer".into()))?
        .map_err(|_| Problem::Failed("it did not answer".into()))?;
    if response.n_children() != 2 {
        return Err(Problem::Failed("it gave an unknown answer".into()));
    }
    match response.child_value(0).get::<u32>() {
        Some(0) => Ok(VariantDict::new(Some(&response.child_value(1)))),
        Some(1) => Err(Problem::Declined),
        _ => Err(Problem::Failed(format!("it turned down {method}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_where_the_portal_says_it_will_be() {
        assert_eq!(
            request_path(":1.42", "ferestre7"),
            "/org/freedesktop/portal/desktop/request/1_42/ferestre7"
        );
    }

    #[test]
    fn our_keys_are_found_among_shortcuts() {
        let list = |entries: &[(&str, Option<&str>)]| {
            entries
                .iter()
                .map(|(id, keys)| {
                    let about = VariantDict::new(None);
                    about.insert("description", "x");
                    if let Some(keys) = keys {
                        about.insert("trigger_description", keys);
                    }
                    (*id, about)
                })
                .collect::<Vec<_>>()
                .to_variant()
        };
        let other = ("other", Some("F1"));
        assert_eq!(
            keys_in(&list(&[other, (TOGGLE, Some("Meta+Shift+G"))])).as_deref(),
            Some("Meta+Shift+G")
        );
        for none in [&[][..], &[other], &[(TOGGLE, None)], &[(TOGGLE, Some(" "))]] {
            assert_eq!(keys_in(&list(none)), None);
        }
    }
}
