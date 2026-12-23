//! Input from the controller, made into the events a mouse and keyboard would
//! make. The real pointer stays where it is.

use gtk::gdk;
use gtk::gdk::ffi as gdk_ffi;
use gtk::glib::translate::{from_glib_none, IntoGlib, ToGlibPtr};
use gtk::prelude::*;

fn now() -> u32 {
    (gtk::glib::monotonic_time() / 1000) as u32
}

/// A button press or release, a motion or a step of the wheel at a place in
/// the widget.
fn at(
    widget: &gtk::Widget,
    x: f64,
    y: f64,
    kind: gdk::EventType,
    wheel: Option<gdk::ScrollDirection>,
) {
    let Some(window) = widget.window() else {
        return;
    };
    let Some(pointer) = window
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer())
    else {
        return;
    };
    let (_, left, top) = window.origin();
    let raw = unsafe { gdk_ffi::gdk_event_new(kind.into_glib()) };
    let window: *mut gdk_ffi::GdkWindow = window.to_glib_full();
    let (x_root, y_root) = (f64::from(left) + x, f64::from(top) + y);
    // The event owns the window, and frees it.
    unsafe {
        (*raw.cast::<gdk_ffi::GdkEventAny>()).window = window;
        match kind {
            gdk::EventType::MotionNotify => {
                let event = &mut *raw.cast::<gdk_ffi::GdkEventMotion>();
                (event.time, event.x, event.y) = (now(), x, y);
                (event.x_root, event.y_root) = (x_root, y_root);
            }
            gdk::EventType::Scroll => {
                let event = &mut *raw.cast::<gdk_ffi::GdkEventScroll>();
                (event.time, event.x, event.y) = (now(), x, y);
                (event.x_root, event.y_root) = (x_root, y_root);
                event.direction = wheel.unwrap_or(gdk::ScrollDirection::Down).into_glib();
            }
            _ => {
                let event = &mut *raw.cast::<gdk_ffi::GdkEventButton>();
                (event.time, event.x, event.y) = (now(), x, y);
                (event.x_root, event.y_root) = (x_root, y_root);
                event.button = 1;
                if kind == gdk::EventType::ButtonRelease {
                    event.state = gdk_ffi::GDK_BUTTON1_MASK;
                }
            }
        }
        gdk_ffi::gdk_event_set_device(raw, pointer.to_glib_none().0);
        gdk_ffi::gdk_event_set_source_device(raw, pointer.to_glib_none().0);
        let event: gdk::Event = from_glib_none(raw);
        gdk_ffi::gdk_event_free(raw);
        widget.event(&event);
    }
}

pub fn motion(widget: &gtk::Widget, x: f64, y: f64) {
    at(widget, x, y, gdk::EventType::MotionNotify, None);
}

pub fn click(widget: &gtk::Widget, x: f64, y: f64) {
    motion(widget, x, y);
    at(widget, x, y, gdk::EventType::ButtonPress, None);
    at(widget, x, y, gdk::EventType::ButtonRelease, None);
}

pub fn wheel(widget: &gtk::Widget, x: f64, y: f64, direction: gdk::ScrollDirection) {
    at(widget, x, y, gdk::EventType::Scroll, Some(direction));
}

/// Presses and lets go of a key such as Enter.
pub fn key(widget: &gtk::Widget, key: gdk::keys::Key) {
    send_key(
        widget,
        key,
        &[gdk::EventType::KeyPress, gdk::EventType::KeyRelease],
    );
}

/// Closes a list that a page has open, as Escape does. It is gone after the
/// press, and nothing is left to let go of the key.
pub fn close_list(list: &gtk::Widget) {
    let escape = gdk::keys::constants::Escape;
    send_key(list, escape, &[gdk::EventType::KeyPress]);
}

fn send_key(widget: &gtk::Widget, key: gdk::keys::Key, kinds: &[gdk::EventType]) {
    let Some(window) = widget.window() else {
        return;
    };
    let display = window.display();
    let Some(keyboard) = display.default_seat().and_then(|seat| seat.keyboard()) else {
        return;
    };
    let entry = gdk::Keymap::for_display(&display)
        .and_then(|keymap| keymap.entries_for_keyval(*key).into_iter().next());
    for kind in kinds {
        unsafe {
            let raw = gdk_ffi::gdk_event_new(kind.into_glib());
            let event = &mut *raw.cast::<gdk_ffi::GdkEventKey>();
            event.window = window.to_glib_full();
            event.time = now();
            event.keyval = *key;
            if let Some(entry) = &entry {
                event.hardware_keycode = entry.keycode() as u16;
                event.group = entry.group() as u8;
            }
            gdk_ffi::gdk_event_set_device(raw, keyboard.to_glib_none().0);
            gdk_ffi::gdk_event_set_source_device(raw, keyboard.to_glib_none().0);
            let event: gdk::Event = from_glib_none(raw);
            gdk_ffi::gdk_event_free(raw);
            widget.event(&event);
        }
    }
}
