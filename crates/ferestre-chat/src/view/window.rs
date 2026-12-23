//! The window over the game: a surface on the compositor's overlay layer, or
//! an X11 window the window manager does not manage. It has no frame; the bar
//! draws one around it.

use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use ferestre_chat::protocol::{Display, Output};
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use gtk::{gdk, glib};
use x11_dl::xlib;

use crate::input;

type RawWindow = *mut gtk::ffi::GtkWindow;

/// gtk-layer-shell, without linking to it. Unlike the GTK 4 one it can be
/// loaded at any time.
pub struct LayerShell {
    is_supported: unsafe extern "C" fn() -> c_int,
    init_for_window: unsafe extern "C" fn(RawWindow),
    set_layer: unsafe extern "C" fn(RawWindow, c_int),
    set_namespace: unsafe extern "C" fn(RawWindow, *const c_char),
    set_anchor: unsafe extern "C" fn(RawWindow, c_int, c_int),
    set_margin: unsafe extern "C" fn(RawWindow, c_int, c_int),
    set_exclusive_zone: unsafe extern "C" fn(RawWindow, c_int),
    set_keyboard_mode: unsafe extern "C" fn(RawWindow, c_int),
    set_monitor: unsafe extern "C" fn(RawWindow, *mut gdk::ffi::GdkMonitor),
}

/// Names another file to load, for a package that carries its own.
const LIBRARY_VAR: &str = "FERESTRE_GTK3_LAYER_SHELL_LIBRARY";
const LAYER_OVERLAY: c_int = 3;
const EDGE_LEFT: c_int = 0;
const EDGE_TOP: c_int = 2;
const KEYBOARD_NONE: c_int = 0;
const KEYBOARD_EXCLUSIVE: c_int = 1;

impl LayerShell {
    fn load() -> Option<Self> {
        unsafe fn symbol<T: Copy>(library: *mut c_void, name: &CStr) -> Option<T> {
            assert_eq!(size_of::<T>(), size_of::<*mut c_void>());
            let address = libc::dlsym(library, name.as_ptr());
            (!address.is_null()).then(|| std::mem::transmute_copy(&address))
        }
        let name = std::env::var(LIBRARY_VAR).unwrap_or("libgtk-layer-shell.so.0".into());
        let name = std::ffi::CString::new(name).ok()?;
        unsafe {
            let library = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY);
            if library.is_null() {
                return None;
            }
            Some(LayerShell {
                is_supported: symbol(library, c"gtk_layer_is_supported")?,
                init_for_window: symbol(library, c"gtk_layer_init_for_window")?,
                set_layer: symbol(library, c"gtk_layer_set_layer")?,
                set_namespace: symbol(library, c"gtk_layer_set_namespace")?,
                set_anchor: symbol(library, c"gtk_layer_set_anchor")?,
                set_margin: symbol(library, c"gtk_layer_set_margin")?,
                set_exclusive_zone: symbol(library, c"gtk_layer_set_exclusive_zone")?,
                set_keyboard_mode: symbol(library, c"gtk_layer_set_keyboard_mode")?,
                set_monitor: symbol(library, c"gtk_layer_set_monitor")?,
            })
        }
    }
}

/// How the window gets over the game.
pub enum Method {
    Layer(LayerShell),
    X11(Box<xlib::Xlib>),
}

impl Method {
    /// Loads what it needs, before anything opens.
    pub fn load(display: Display) -> Result<Self> {
        Ok(match display {
            Display::Layer => {
                Method::Layer(LayerShell::load().context(
                    "the GTK 3 layer-shell library is missing, and this desktop needs it",
                )?)
            }
            Display::X11 => Method::X11(Box::new(
                xlib::Xlib::open().ok().context("libX11 is missing")?,
            )),
        })
    }
}

pub struct Frame {
    pub window: gtk::Window,
    method: Method,
    monitor: RefCell<Option<gdk::Monitor>>,
    /// x, y, width and height on the output.
    place: Cell<(i32, i32, i32, i32)>,
    focus: Cell<bool>,
    /// When it was asked for, and whether it came since.
    asked: Cell<Instant>,
    came: Rc<Cell<bool>>,
    /// It was gone at the last look.
    away: Cell<bool>,
    /// When it last let go of the keyboard, and whether the bar said that it
    /// takes that.
    released: Cell<Option<Instant>>,
    to_bar: Rc<Cell<bool>>,
    /// Whether it should be there, for a hiding that waits.
    wanted: Rc<Cell<bool>>,
}

/// How long the window stays for the bar to take the keyboard, if the bar has
/// not said that it does, and if it has.
const HAND_BACK: Duration = Duration::from_millis(150);
const HAND_TO_BAR: Duration = Duration::from_secs(1);
/// How long the desktop may take to hand the keyboard over.
const HAND_OVER: Duration = Duration::from_secs(5);

impl Frame {
    /// Needs GTK to be running.
    pub fn new(method: Method) -> Result<Self> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Ferestre chat");
        window.set_decorated(false);
        match &method {
            Method::Layer(library) => {
                if unsafe { (library.is_supported)() } == 0 {
                    anyhow::bail!("the desktop does not offer layer-shell");
                }
                let raw: RawWindow = window.to_glib_none().0;
                unsafe {
                    (library.init_for_window)(raw);
                    (library.set_namespace)(raw, c"ferestre-chat".as_ptr());
                    (library.set_layer)(raw, LAYER_OVERLAY);
                    (library.set_anchor)(raw, EDGE_LEFT, 1);
                    (library.set_anchor)(raw, EDGE_TOP, 1);
                    // From the output's own corner, not from beside a panel.
                    (library.set_exclusive_zone)(raw, -1);
                    (library.set_keyboard_mode)(raw, KEYBOARD_NONE);
                }
            }
            Method::X11(_) => {
                window.realize();
                let own = window.window().context("the window was not made")?;
                own.set_override_redirect(true);
            }
        }
        let came = Rc::new(Cell::new(false));
        let coming = came.clone();
        window.connect_has_toplevel_focus_notify(move |window| {
            if window.has_toplevel_focus() {
                coming.set(true);
            }
        });
        Ok(Frame {
            window,
            method,
            monitor: RefCell::default(),
            place: Cell::new((0, 0, 440, 600)),
            focus: Cell::new(false),
            asked: Cell::new(Instant::now()),
            came,
            away: Cell::new(false),
            released: Cell::new(None),
            to_bar: Rc::default(),
            wanted: Rc::default(),
        })
    }

    pub fn set_output(&self, output: &Output) {
        let Some(monitor) = find(output) else { return };
        if let Method::Layer(library) = &self.method {
            unsafe { (library.set_monitor)(self.window.to_glib_none().0, monitor.to_glib_none().0) }
        }
        self.monitor.replace(Some(monitor));
        self.apply();
    }

    pub fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        self.place.set((x, y, width.max(1), height.max(1)));
        self.apply();
    }

    fn apply(&self) {
        let (x, y, width, height) = self.place.get();
        // The window takes its size from this and not from the page, which
        // would otherwise not let it shrink.
        self.window.set_size_request(width, height);
        self.window.resize(width, height);
        match &self.method {
            Method::Layer(library) => unsafe {
                let raw: RawWindow = self.window.to_glib_none().0;
                (library.set_margin)(raw, EDGE_LEFT, x);
                (library.set_margin)(raw, EDGE_TOP, y);
            },
            Method::X11(_) => {
                let monitor = self.monitor.borrow().clone();
                let monitor = monitor.or_else(|| {
                    let display = gdk::Display::default()?;
                    display.primary_monitor().or_else(|| display.monitor(0))
                });
                let area = monitor.map(|monitor| monitor.geometry());
                let (left, top) = area.map_or((0, 0), |area| (area.x(), area.y()));
                self.window.move_(left + x, top + y);
            }
        }
    }

    pub fn show(&self) {
        self.wanted.set(true);
        self.apply();
        self.window.show();
        if let (Method::X11(_), Some(window)) = (&self.method, self.window.window()) {
            // XWayland keeps the pointer locked for a game that hid it until
            // some other cursor shows.
            window.set_cursor(gdk::Cursor::from_name(&window.display(), "default").as_ref());
        }
        self.raise();
    }

    /// Whether the player can see it, or is about to.
    pub fn is_shown(&self) -> bool {
        self.wanted.get()
    }

    pub fn hide(&self) {
        self.wanted.set(false);
        self.set_focus(false);
        // KWin gives the keyboard of a window that goes away to the game, if
        // the bar has not taken it by then. On a busy machine that takes a
        // while.
        let (window, to_bar) = (self.window.clone(), self.to_bar.clone());
        let released = self.released.get();
        let has_it = move || {
            let limit = if to_bar.get() { HAND_TO_BAR } else { HAND_BACK };
            window.has_toplevel_focus() && released.is_some_and(|at| at.elapsed() < limit)
        };
        if matches!(self.method, Method::X11(_)) || !has_it() {
            return self.window.hide();
        }
        let (window, wanted) = (self.window.clone(), self.wanted.clone());
        glib::timeout_add_local(Duration::from_millis(20), move || {
            if !wanted.get() && has_it() {
                return glib::ControlFlow::Continue;
            }
            if !wanted.get() {
                window.hide();
            }
            glib::ControlFlow::Break
        });
    }

    /// The bar takes the keyboard from here on.
    pub fn leave_to_bar(&self) {
        self.to_bar.set(true);
        self.set_focus(false);
    }

    fn raise(&self) {
        if let (Method::X11(_), Some(window)) = (&self.method, self.window.window()) {
            window.raise();
        }
    }

    /// Closes a list the page opened. False if there is none. It is a window of
    /// its own that holds the keyboard, whatever becomes of this one.
    pub fn close_list(&self) -> bool {
        let list = gtk::grab_get_current();
        if let Some(list) = &list {
            input::close_list(list);
        }
        list.is_some()
    }

    /// Takes the keyboard, or lets go of it. On X11 only the input focus is
    /// taken. The bar must have let go of its grabs, or nothing gets here.
    pub fn set_focus(&self, on: bool) {
        if !on {
            // A game or a screen locker could not have the keyboard either.
            self.close_list();
        }
        if self.focus.replace(on) && !on {
            self.released.set(Some(Instant::now()));
        }
        if on {
            self.to_bar.set(false);
            self.asked.set(Instant::now());
            self.came.set(self.window.has_toplevel_focus());
        }
        match &self.method {
            Method::Layer(library) => unsafe {
                let mode = if on {
                    KEYBOARD_EXCLUSIVE
                } else {
                    KEYBOARD_NONE
                };
                (library.set_keyboard_mode)(self.window.to_glib_none().0, mode);
            },
            Method::X11(xlib) if on => {
                self.raise();
                self.take_x11_focus(xlib);
            }
            // The bar takes it back itself.
            Method::X11(_) => {}
        }
    }

    /// Whether it should have the keyboard.
    pub fn wants_focus(&self) -> bool {
        self.focus.get()
    }

    fn take_x11_focus(&self, xlib: &xlib::Xlib) {
        let Some(window) = self
            .window
            .window()
            .and_then(|window| window.downcast::<gdkx11::X11Window>().ok())
        else {
            return;
        };
        let display = self.window.display();
        let raw: *mut gdk::ffi::GdkDisplay = display.to_glib_none().0;
        unsafe {
            // The window may not be on screen yet, which is an X11 error.
            gdkx11::ffi::gdk_x11_display_error_trap_push(raw.cast());
            let x11 = gdkx11::ffi::gdk_x11_display_get_xdisplay(raw.cast());
            (xlib.XSetInputFocus)(
                x11.cast(),
                window.xid(),
                xlib::RevertToParent,
                xlib::CurrentTime,
            );
            gdkx11::ffi::gdk_x11_display_error_trap_pop_ignored(raw.cast());
        }
        display.flush();
    }

    /// To be called now and then. True once, when something else took the
    /// keyboard, which it then keeps. Until the window had it for the first
    /// time it is asked for again, as before the window was on screen.
    pub fn lost_focus(&self) -> bool {
        // A list the page opened has it for as long as it is there.
        let here = self.window.has_toplevel_focus() || gtk::grab_get_current().is_some();
        if !self.focus.get() || here {
            self.away.set(false);
            return false;
        }
        if !self.came.get() && self.asked.get().elapsed() < HAND_OVER {
            if let Method::X11(xlib) = &self.method {
                self.take_x11_focus(xlib);
            }
            return false;
        }
        // It can be away for a moment, so that takes two looks.
        let lost = self.away.replace(true);
        if lost {
            self.away.set(false);
            self.set_focus(false);
        }
        lost
    }
}

fn find(output: &Output) -> Option<gdk::Monitor> {
    let display = gdk::Display::default()?;
    let monitors: Vec<_> = (0..display.n_monitors())
        .filter_map(|number| display.monitor(number))
        .collect();
    if let [only] = monitors.as_slice() {
        return Some(only.clone());
    }
    let (name, corner) = match output {
        Output::Name(name) => (Some(name.as_str()), None),
        Output::Place { name, x, y } => (name.as_deref(), Some((*x, *y))),
    };
    let there = |monitor: &&gdk::Monitor| {
        let area = monitor.geometry();
        Some((area.x(), area.y())) == corner
    };
    let called = |monitor: &&gdk::Monitor| name.is_some() && monitor.model().as_deref() == name;
    monitors
        .iter()
        .find(there)
        .or_else(|| monitors.iter().find(called))
        .cloned()
}
