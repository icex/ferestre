//! What has Mute and Hang up while the bar is closed: a desktop notification,
//! and once the game is gone a small ordinary window. That window never comes
//! while a game runs: some desktops would give it the keyboard. The bar shows
//! then that the microphone is on.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::os::fd::FromRawFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib::variant::ToVariant;
use gtk::glib::VariantTy;
use gtk::prelude::*;
use gtk::{gio, glib};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// The icon the launcher installs.
const ICON: &str = "io.github.icex.ferestre";
/// A notification the player closes comes back this often. After that it is
/// taken as "not here".
const RETURNS: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Before each of the others, if somebody pressed it in the small window.
    /// A notification does not say where it was pressed.
    Pressed,
    Mute,
    Hangup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub site: &'static str,
    pub muted: bool,
    /// The screen is, or may be: then a notification cannot unmute.
    pub locked: bool,
}

impl Call {
    fn title(&self) -> String {
        if self.muted {
            format!("{}: your microphone is muted", self.site)
        } else {
            format!("{}: your microphone is on", self.site)
        }
    }
    fn text(&self) -> &'static str {
        if self.locked {
            "The screen may be locked. To unmute, open Discord in the bar."
        } else {
            "The call goes on while you play."
        }
    }
    fn mute_label(&self) -> &'static str {
        if self.muted {
            "Unmute"
        } else {
            "Mute"
        }
    }
}

struct Small {
    window: gtk::Window,
    title: gtk::Label,
    mute: gtk::Button,
}

pub struct Notice {
    bus: Option<gio::DBusConnection>,
    /// The parent's end is read only after a crash.
    parent: RefCell<Option<std::fs::File>>,
    call: RefCell<Option<Call>>,
    game_gone: Cell<bool>,
    /// The number of the notification that is up, or 0.
    id: Cell<u32>,
    /// A request is on its way, and what it says may be old by now.
    asking: Cell<bool>,
    outdated: Cell<bool>,
    unusable: Cell<bool>,
    returns: Cell<u32>,
    returned: Cell<Option<Instant>>,
    small: Small,
    act: Box<dyn Fn(Action)>,
}

impl Notice {
    pub fn new(act: impl Fn(Action) + 'static) -> Rc<Self> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Discord in Ferestre");
        window.set_icon_name(Some(ICON));
        // The look of the chat's other window.
        window.style_context().add_class("chat");
        window.set_resizable(false);
        window.set_keep_above(true);
        // Not into the middle of someone's typing.
        window.set_focus_on_map(false);
        let title = gtk::Label::new(None);
        let mute = gtk::Button::new();
        let hangup = gtk::Button::with_label("Hang up");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.set_homogeneous(true);
        row.add(&mute);
        row.add(&hangup);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.set_border_width(16);
        column.add(&title);
        column.add(&row);
        window.add(&column);
        column.show_all();

        let notice = Rc::new(Notice {
            bus: gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok(),
            parent: RefCell::new(parent_pipe()),
            call: RefCell::default(),
            game_gone: Cell::new(false),
            id: Cell::new(0),
            asking: Cell::new(false),
            outdated: Cell::new(false),
            unusable: Cell::new(false),
            returns: Cell::new(0),
            returned: Cell::new(None),
            small: Small {
                window: window.clone(),
                title,
                mute: mute.clone(),
            },
            act: Box::new(act),
        });
        for (button, action) in [(&mute, Action::Mute), (&hangup, Action::Hangup)] {
            let notice = Rc::downgrade(&notice);
            button.connect_clicked(move |_| {
                if let Some(notice) = notice.upgrade() {
                    (notice.act)(Action::Pressed);
                    (notice.act)(action);
                }
            });
        }
        // Closing it is hanging up: a call never goes on out of sight.
        let weak = Rc::downgrade(&notice);
        window.connect_delete_event(move |_, _| {
            if let Some(notice) = weak.upgrade() {
                (notice.act)(Action::Hangup);
            }
            glib::Propagation::Stop
        });
        notice.listen();
        notice
    }

    fn listen(self: &Rc<Self>) {
        let Some(bus) = &self.bus else {
            self.unusable.set(true);
            return;
        };
        bus.set_exit_on_close(false);
        for signal in ["ActionInvoked", "NotificationClosed"] {
            let weak = Rc::downgrade(self);
            bus.signal_subscribe(
                Some(NAME),
                Some(NAME),
                Some(signal),
                Some(PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |_, _, _, _, signal, body| {
                    let Some(notice) = weak.upgrade() else { return };
                    if signal == "ActionInvoked" {
                        if let Some((id, action)) = body.get::<(u32, String)>() {
                            notice.invoked(id, &action);
                        }
                    } else if let Some((id, _)) = body.get::<(u32, u32)>() {
                        notice.closed(id);
                    }
                },
            );
        }
        // The notification service went away, or a new one took its place.
        let weak = Rc::downgrade(self);
        bus.signal_subscribe(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(NAME),
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| {
                if let Some(notice) = weak.upgrade() {
                    notice.set_id(0);
                    notice.unusable.set(false);
                    notice.returns.set(0);
                    notice.update();
                }
            },
        );
    }

    /// What is going on now; nothing once the last call is over.
    pub fn set(self: &Rc<Self>, call: Option<Call>) {
        if *self.call.borrow() != call {
            if call.is_none() {
                self.returns.set(0);
            }
            self.call.replace(call);
            self.update();
        }
    }

    pub fn set_game_gone(self: &Rc<Self>, gone: bool) {
        if self.game_gone.replace(gone) != gone {
            self.update();
        }
    }

    fn update(self: &Rc<Self>) {
        let call = self.call.borrow().clone();
        let small = &self.small;
        let Some(call) = call else {
            small.window.hide();
            return self.withdraw();
        };
        small.title.set_text(&call.title());
        small.mute.set_label(call.mute_label());
        if self.game_gone.get() {
            small.window.show();
            self.withdraw();
        } else {
            small.window.hide();
            if !self.unusable.get() {
                self.notify(&call);
            }
        }
    }

    fn set_id(&self, id: u32) {
        if self.id.replace(id) != id {
            if let Some(parent) = &mut *self.parent.borrow_mut() {
                let _ = writeln!(parent, "{id}");
            }
        }
    }

    fn withdraw(&self) {
        // One still on its way is closed when its number is known.
        self.outdated.set(self.asking.get());
        let id = self.id.get();
        if let Some(bus) = self.bus.as_ref().filter(|_| id != 0) {
            self.set_id(0);
            bus.call(
                Some(NAME),
                PATH,
                NAME,
                "CloseNotification",
                Some(&(id,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
                gio::Cancellable::NONE,
                |_| {},
            );
            bus.flush(gio::Cancellable::NONE, |_| {});
        }
    }

    /// Waits until a closed notification has left, for the end of the process.
    pub fn end(&self) {
        self.call.replace(None);
        self.small.window.hide();
        self.withdraw();
        if let Some(bus) = &self.bus {
            let _ = bus.flush_sync(gio::Cancellable::NONE);
        }
    }

    fn notify(self: &Rc<Self>, call: &Call) {
        let Some(bus) = &self.bus else { return };
        if self.asking.replace(true) {
            self.outdated.set(true);
            return;
        }
        self.outdated.set(false);
        let capabilities = bus.clone();
        let weak = Rc::downgrade(self);
        let call = call.clone();
        bus.call(
            Some(NAME),
            PATH,
            NAME,
            "GetCapabilities",
            None,
            Some(VariantTy::new("(as)").expect("a type")),
            gio::DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
            move |answer| {
                let Some(notice) = weak.upgrade() else { return };
                let can = answer
                    .ok()
                    .and_then(|answer| answer.get::<(Vec<String>,)>());
                // Without buttons it is of no use here.
                if !can.is_some_and(|(can,)| can.iter().any(|can| can == "actions")) {
                    return notice.failed();
                }
                let hints = glib::VariantDict::new(None);
                // Stays after a button was pressed, and in the list.
                hints.insert("resident", true);
                hints.insert("urgency", 1u8);
                hints.insert("desktop-entry", ICON);
                hints.insert("suppress-sound", true);
                let mut buttons = vec!["hangup", "Hang up"];
                if !call.locked {
                    buttons.splice(..0, ["mute", call.mute_label()]);
                }
                let body = glib::Variant::tuple_from_iter([
                    "Ferestre".to_variant(),
                    notice.id.get().to_variant(),
                    ICON.to_variant(),
                    call.title().to_variant(),
                    call.text().to_variant(),
                    buttons.to_variant(),
                    hints.end(),
                    // Never expires.
                    0i32.to_variant(),
                ]);
                let weak = Rc::downgrade(&notice);
                capabilities.call(
                    Some(NAME),
                    PATH,
                    NAME,
                    "Notify",
                    Some(&body),
                    Some(VariantTy::new("(u)").expect("a type")),
                    gio::DBusCallFlags::NONE,
                    3000,
                    gio::Cancellable::NONE,
                    move |answer| {
                        let Some(notice) = weak.upgrade() else { return };
                        match answer.ok().and_then(|answer| answer.get::<(u32,)>()) {
                            Some((id,)) => notice.notified(id),
                            None => notice.failed(),
                        }
                    },
                );
            },
        );
    }

    fn notified(self: &Rc<Self>, id: u32) {
        self.asking.set(false);
        self.set_id(id);
        if self.outdated.take() {
            self.update();
        }
    }

    fn failed(self: &Rc<Self>) {
        self.asking.set(false);
        self.outdated.set(false);
        self.unusable.set(true);
        self.update();
    }

    fn invoked(&self, id: u32, action: &str) {
        if id != self.id.get() {
            return;
        }
        match action {
            "mute" => (self.act)(Action::Mute),
            "hangup" => (self.act)(Action::Hangup),
            _ => {}
        }
    }

    /// Closed by the player, or by a service that does not keep it.
    fn closed(self: &Rc<Self>, id: u32) {
        if id == 0 || id != self.id.get() {
            return;
        }
        self.set_id(0);
        let soon = self
            .returned
            .replace(Some(Instant::now()))
            .is_some_and(|last| last.elapsed() < Duration::from_secs(10));
        let returns = if soon { self.returns.get() + 1 } else { 1 };
        self.returns.set(returns);
        if returns > RETURNS {
            self.unusable.set(true);
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(1), move || {
            if let Some(notice) = weak.upgrade().filter(|notice| notice.id.get() == 0) {
                notice.update();
            }
        });
    }
}

/// A line for the parent before there are notices. No process started from
/// here gets the pipe.
pub fn tell_parent(line: &str) {
    let fd = std::env::var(ferestre_chat::NOTICE_FD_VAR);
    if let Some(fd) = fd.ok().and_then(|fd| fd.parse().ok()) {
        let line = format!("{line}\n");
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::write(fd, line.as_ptr().cast(), line.len());
        }
    }
}

fn parent_pipe() -> Option<std::fs::File> {
    let fd = std::env::var(ferestre_chat::NOTICE_FD_VAR)
        .ok()?
        .parse()
        .ok()?;
    std::env::remove_var(ferestre_chat::NOTICE_FD_VAR);
    unsafe {
        // Not for WebKit's processes.
        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
            return None;
        }
        Some(std::fs::File::from_raw_fd(fd))
    }
}
