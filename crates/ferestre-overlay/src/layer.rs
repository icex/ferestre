//! gtk4-layer-shell, without linking to it.
//!
//! The library replaces a few libwayland functions, so it has to be loaded
//! before libwayland. A `dlopen` from a running GTK program is too late for
//! that. The process therefore checks that the library loads, then starts
//! itself again with it in `LD_PRELOAD`. A missing library only means that
//! this method is not offered.

use std::ffi::{c_char, c_int, c_void, CStr, CString, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;

use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk::{ffi, gdk};

const LIBRARY: &str = "libgtk4-layer-shell.so.0";
/// Names another file to load, for a package that carries its own.
const LIBRARY_VAR: &str = "FERESTRE_LAYER_SHELL_LIBRARY";
/// Set across the restart. Holds the LD_PRELOAD there was before it.
const PRELOADED_VAR: &str = "FERESTRE_OVERLAY_PRELOADED";

fn library() -> OsString {
    std::env::var_os(LIBRARY_VAR).unwrap_or_else(|| LIBRARY.into())
}

pub fn library_loads() -> bool {
    let library = library();
    // LD_PRELOAD cannot name such a file.
    if library.as_bytes().iter().any(|byte| b": ".contains(byte)) {
        return false;
    }
    let Ok(name) = CString::new(library.as_bytes()) else {
        return false;
    };
    unsafe { !libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL).is_null() }
}

/// Starts this program again with the library in front of libwayland. Returns
/// only if that failed.
pub fn restart_with_library() -> std::io::Error {
    let before = std::env::var_os("LD_PRELOAD").unwrap_or_default();
    let mut preload = library();
    if !before.is_empty() {
        preload.push(":");
        preload.push(&before);
    }
    match std::env::current_exe() {
        Ok(exe) => std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .env("LD_PRELOAD", preload)
            .env(PRELOADED_VAR, before)
            .exec(),
        Err(error) => error,
    }
}

/// Whether this is the process `restart_with_library` started. Takes the
/// preload out of the environment again, so no child inherits it.
pub fn take_restarted() -> bool {
    let Some(before) = std::env::var_os(PRELOADED_VAR) else {
        return false;
    };
    std::env::remove_var(PRELOADED_VAR);
    if before.is_empty() {
        std::env::remove_var("LD_PRELOAD");
    } else {
        std::env::set_var("LD_PRELOAD", before);
    }
    true
}

type Window = *mut ffi::GtkWindow;

/// The functions used, from the header's stable API.
pub struct LayerShell {
    is_supported: unsafe extern "C" fn() -> c_int,
    init_for_window: unsafe extern "C" fn(Window),
    set_layer: unsafe extern "C" fn(Window, c_int),
    set_namespace: unsafe extern "C" fn(Window, *const c_char),
    set_anchor: unsafe extern "C" fn(Window, c_int, c_int),
    set_exclusive_zone: unsafe extern "C" fn(Window, c_int),
    set_keyboard_mode: unsafe extern "C" fn(Window, c_int),
    set_monitor: unsafe extern "C" fn(Window, *mut gdk::ffi::GdkMonitor),
    set_margin: unsafe extern "C" fn(Window, c_int, c_int),
}

const LAYER_TOP: c_int = 2;
const LAYER_OVERLAY: c_int = 3;
const EDGE_LEFT: c_int = 0;
const EDGE_TOP: c_int = 2;
const KEYBOARD_NONE: c_int = 0;
const KEYBOARD_EXCLUSIVE: c_int = 1;

impl LayerShell {
    pub fn load() -> Option<Self> {
        unsafe fn symbol<T: Copy>(name: &CStr) -> Option<T> {
            assert_eq!(size_of::<T>(), size_of::<*mut c_void>());
            let address = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
            (!address.is_null()).then(|| std::mem::transmute_copy(&address))
        }
        unsafe {
            Some(LayerShell {
                is_supported: symbol(c"gtk_layer_is_supported")?,
                init_for_window: symbol(c"gtk_layer_init_for_window")?,
                set_layer: symbol(c"gtk_layer_set_layer")?,
                set_namespace: symbol(c"gtk_layer_set_namespace")?,
                set_anchor: symbol(c"gtk_layer_set_anchor")?,
                set_exclusive_zone: symbol(c"gtk_layer_set_exclusive_zone")?,
                set_keyboard_mode: symbol(c"gtk_layer_set_keyboard_mode")?,
                set_monitor: symbol(c"gtk_layer_set_monitor")?,
                set_margin: symbol(c"gtk_layer_set_margin")?,
            })
        }
    }

    /// Needs GTK to be running.
    pub fn is_supported(&self) -> bool {
        unsafe { (self.is_supported)() != 0 }
    }

    /// Makes the window cover a whole output. The part around the panel is what
    /// catches a click outside it.
    ///
    /// The chat's window is on the overlay layer, and has to be over this one.
    /// KWin would put whichever has the keyboard in front, so there this one is
    /// a layer below. Elsewhere that one is under a fullscreen game.
    pub fn prepare(&self, window: &gtk::Window, on_kwin: bool) {
        let window: Window = window.to_glib_none().0;
        unsafe {
            (self.init_for_window)(window);
            (self.set_namespace)(window, c"ferestre-bar".as_ptr());
            let layer = if on_kwin { LAYER_TOP } else { LAYER_OVERLAY };
            (self.set_layer)(window, layer);
            for edge in 0..4 {
                (self.set_anchor)(window, edge, 1);
            }
            (self.set_exclusive_zone)(window, -1);
            (self.set_keyboard_mode)(window, KEYBOARD_EXCLUSIVE);
        }
    }

    /// Makes the window a small one at a place on its output, that never gets
    /// the keyboard.
    pub fn prepare_passive(&self, window: &gtk::Window, (x, y): (i32, i32)) {
        let window: Window = window.to_glib_none().0;
        unsafe {
            (self.init_for_window)(window);
            (self.set_namespace)(window, c"ferestre-bar-pin".as_ptr());
            (self.set_layer)(window, LAYER_OVERLAY);
            for (edge, margin) in [(EDGE_LEFT, x), (EDGE_TOP, y)] {
                (self.set_anchor)(window, edge, 1);
                (self.set_margin)(window, edge, margin);
            }
            (self.set_exclusive_zone)(window, -1);
            (self.set_keyboard_mode)(window, KEYBOARD_NONE);
        }
    }

    /// Makes the window cover this monitor, over everything, with the keyboard if it
    /// `holds` that.
    pub fn prepare_cover(&self, window: &gtk::Window, monitor: &gdk::Monitor, holds: bool) {
        let of: Window = window.to_glib_none().0;
        unsafe {
            (self.init_for_window)(of);
            // By this name KWin takes it for a window that comes up without an effect.
            (self.set_namespace)(of, c"on-screen-display".as_ptr());
            (self.set_layer)(of, LAYER_OVERLAY);
            for edge in 0..4 {
                (self.set_anchor)(of, edge, 1);
            }
            (self.set_exclusive_zone)(of, -1);
        }
        self.hold_keyboard(window, holds);
        self.set_monitor(window, monitor);
    }

    /// Leaves the keyboard and the mouse to what is behind the window.
    pub fn let_through(&self, window: &gtk::Window) {
        self.hold_keyboard(window, false);
        if let Some(surface) = window.surface() {
            surface.set_input_region(&gtk::cairo::Region::create());
        }
    }

    /// Whether the open bar has the keyboard for itself, or leaves it to the
    /// chat's window.
    pub fn hold_keyboard(&self, window: &gtk::Window, on: bool) {
        let mode = if on {
            KEYBOARD_EXCLUSIVE
        } else {
            KEYBOARD_NONE
        };
        unsafe { (self.set_keyboard_mode)(window.to_glib_none().0, mode) }
    }

    pub fn set_monitor(&self, window: &gtk::Window, monitor: &gdk::Monitor) {
        unsafe { (self.set_monitor)(window.to_glib_none().0, monitor.to_glib_none().0) }
    }
}
