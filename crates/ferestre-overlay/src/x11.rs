//! The X11 window: outside the window manager's control, with the keyboard and
//! pointer grabbed while it is open.
//!
//! The order matters: the keyboard first, then the input focus, and the
//! pointer last. Wine gives a confined pointer back when somebody grabs the
//! keyboard. On a plain change of the focus the runtime's Wine keeps it, for as
//! long as the bar is open, and Ubuntu's gives it back. The focus is taken as
//! well, as a game that still has it can keep putting the pointer in the
//! middle, under the player's hand.
//!
//! The pointer is put back where it was as well. Wine otherwise reports the
//! way it travelled in the panel to the game as one large motion. XWayland
//! does not let a client move the pointer, so there the motion remains.

use std::cell::Cell;
use std::ffi::{c_int, c_uchar};

use gdk4_x11::prelude::*;
use gtk::gdk;
use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use x11_dl::{xinput2, xlib};

use crate::watchdog::Watchdog;

/// Who had the input focus: a window, and what X11 does when it goes away.
pub type Focus = (xlib::Window, c_int);

pub struct Grabber {
    xlib: xlib::Xlib,
    xi: xinput2::XInput2,
    /// The arrow, once made. GTK sets a cursor of its own only when the pointer
    /// moves in the window, and XWayland keeps the pointer locked for a game
    /// that hid it until some cursor shows.
    arrow: Cell<xlib::Cursor>,
    pub watchdog: Watchdog,
}

/// The arrow in the standard cursor font.
const XC_LEFT_PTR: u32 = 68;

struct Target {
    gdk: gdk4_x11::X11Display,
    display: *mut xlib::Display,
    window: xlib::Window,
    pointer: c_int,
    keyboard: c_int,
}

fn target(window: &gtk::Window) -> Option<Target> {
    let surface = window.surface()?.downcast::<gdk4_x11::X11Surface>().ok()?;
    let display = surface.display().downcast::<gdk4_x11::X11Display>().ok()?;
    let seat = display.default_seat()?;
    let id = |device: Option<gdk::Device>| {
        let device = device?.downcast::<gdk4_x11::X11DeviceXI2>().ok()?;
        Some(unsafe {
            gdk4_x11::ffi::gdk_x11_device_get_id(
                ToGlibPtr::<*mut gdk4_x11::ffi::GdkX11DeviceXI2>::to_glib_none(&device)
                    .0
                    .cast(),
            )
        })
    };
    Some(Target {
        display: unsafe { display.xdisplay() }.cast(),
        window: surface.xid(),
        pointer: id(seat.pointer())?,
        keyboard: id(seat.keyboard())?,
        gdk: display,
    })
}

impl Grabber {
    pub fn load() -> Option<Self> {
        Some(Grabber {
            xlib: xlib::Xlib::open().ok()?,
            xi: xinput2::XInput2::open().ok()?,
            arrow: Cell::new(0),
            watchdog: Watchdog::start(),
        })
    }

    /// Takes a realized, unmapped window away from the window manager and puts
    /// it at a place in X11 pixels.
    pub fn prepare(&self, window: &gtk::Window, x: i32, y: i32) -> bool {
        let Some(target) = target(window) else {
            return false;
        };
        // GTK waits after each frame until the compositor says that it is on
        // screen. GNOME does not always say so of a window it does not manage,
        // and then this one would never be painted again.
        if let Some(surface) = window.surface().and_downcast::<gdk4_x11::X11Surface>() {
            surface.set_frame_sync_enabled(false);
        }
        unsafe {
            if self.arrow.get() == 0 {
                let arrow = (self.xlib.XCreateFontCursor)(target.display, XC_LEFT_PTR);
                self.arrow.set(arrow);
            }
            let mut attributes: xlib::XSetWindowAttributes = std::mem::zeroed();
            attributes.override_redirect = 1;
            attributes.cursor = self.arrow.get();
            (self.xlib.XChangeWindowAttributes)(
                target.display,
                target.window,
                xlib::CWOverrideRedirect | xlib::CWCursor,
                &mut attributes,
            );
            (self.xlib.XMoveWindow)(target.display, target.window, x, y);
        }
        true
    }

    /// The window's number, for another connection.
    pub fn id(&self, window: &gtk::Window) -> Option<u32> {
        target(window).and_then(|target| target.window.try_into().ok())
    }

    pub fn raise(&self, window: &gtk::Window) {
        if let Some(target) = target(window) {
            unsafe {
                (self.xlib.XRaiseWindow)(target.display, target.window);
                (self.xlib.XFlush)(target.display);
            }
        }
    }

    fn focus(&self, target: &Target) -> Focus {
        let (mut window, mut revert) = (0, 0);
        unsafe { (self.xlib.XGetInputFocus)(target.display, &mut window, &mut revert) };
        (window, revert)
    }

    pub fn has_focus(&self, window: &gtk::Window) -> bool {
        target(window).is_some_and(|target| self.focus(&target).0 == target.window)
    }

    /// Focuses the window. Returns the focus there was before, or nothing if it
    /// did not work, as before the window is on screen.
    pub fn take_focus(&self, window: &gtk::Window) -> Option<Focus> {
        let target = target(window)?;
        let before = self.focus(&target);
        self.set_focus(&target, (target.window, xlib::RevertToParent));
        (self.focus(&target).0 == target.window).then_some(before)
    }

    /// Lets go of the focus and takes it again, for a desktop that did not see
    /// it coming.
    pub fn renew_focus(&self, window: &gtk::Window) {
        if let Some(target) = target(window) {
            let nowhere = xlib::PointerRoot as xlib::Window;
            self.set_focus(&target, (nowhere, xlib::RevertToPointerRoot));
            self.set_focus(&target, (target.window, xlib::RevertToParent));
        }
    }

    pub fn return_focus(&self, window: &gtk::Window, focus: Focus) {
        if let Some(target) = target(window) {
            self.set_focus(&target, focus);
        }
    }

    /// The window may be gone or hidden by now. GTK would end the program on
    /// that error.
    fn set_focus(&self, target: &Target, (window, revert): Focus) {
        target.gdk.error_trap_push();
        unsafe {
            (self.xlib.XSetInputFocus)(target.display, window, revert, xlib::CurrentTime);
        }
        target.gdk.error_trap_pop_ignored();
    }

    /// Asking again for a grab already held is allowed, so this can be repeated
    /// until it returns true. It stays false while a screen locker has it.
    pub fn grab_pointer(&self, window: &gtk::Window) -> bool {
        let events = [
            xinput2::XI_ButtonPress,
            xinput2::XI_ButtonRelease,
            xinput2::XI_Motion,
            xinput2::XI_Enter,
            xinput2::XI_Leave,
            xinput2::XI_TouchBegin,
            xinput2::XI_TouchUpdate,
            xinput2::XI_TouchEnd,
        ];
        target(window).is_some_and(|target| self.grab_device(&target, target.pointer, &events))
    }

    /// See [`Self::grab_pointer`].
    pub fn grab_keyboard(&self, window: &gtk::Window) -> bool {
        let events = [
            xinput2::XI_KeyPress,
            xinput2::XI_KeyRelease,
            xinput2::XI_FocusIn,
            xinput2::XI_FocusOut,
        ];
        target(window).is_some_and(|target| self.grab_device(&target, target.keyboard, &events))
    }

    /// Lets the pointer into another program's window.
    pub fn free_pointer(&self, window: &gtk::Window) {
        if let Some(target) = target(window) {
            unsafe {
                (self.xi.XIUngrabDevice)(target.display, target.pointer, xlib::CurrentTime);
                (self.xlib.XFlush)(target.display);
            }
        }
    }

    fn grab_device(&self, target: &Target, device: c_int, events: &[c_int]) -> bool {
        let mut bits = [0 as c_uchar; 4];
        for event in events {
            bits[(event >> 3) as usize] |= 1 << (event & 7);
        }
        let mut mask = xinput2::XIEventMask {
            deviceid: device,
            mask_len: bits.len() as c_int,
            mask: bits.as_mut_ptr(),
        };
        let status = unsafe {
            (self.xi.XIGrabDevice)(
                target.display,
                device,
                target.window,
                xlib::CurrentTime,
                0,
                xlib::GrabModeAsync,
                xlib::GrabModeAsync,
                1,
                &mut mask,
            )
        };
        status == xlib::GrabSuccess
    }

    /// Where the pointer is, in X11 pixels.
    pub fn pointer(&self, window: &gtk::Window) -> Option<(f64, f64)> {
        let target = target(window)?;
        let (mut root, mut child) = (0, 0);
        let (mut root_x, mut root_y, mut x, mut y) = (0.0, 0.0, 0.0, 0.0);
        let mut buttons = xinput2::XIButtonState {
            mask_len: 0,
            mask: std::ptr::null_mut(),
        };
        unsafe {
            let (mut modifiers, mut group) = (std::mem::zeroed(), std::mem::zeroed());
            let known = (self.xi.XIQueryPointer)(
                target.display,
                target.pointer,
                target.window,
                &mut root,
                &mut child,
                &mut root_x,
                &mut root_y,
                &mut x,
                &mut y,
                &mut buttons,
                &mut modifiers,
                &mut group,
            );
            if !buttons.mask.is_null() {
                (self.xlib.XFree)(buttons.mask.cast());
            }
            (known != 0).then_some((root_x, root_y))
        }
    }

    pub fn move_pointer(&self, window: &gtk::Window, (x, y): (f64, f64)) {
        if let Some(target) = target(window) {
            unsafe {
                let root = (self.xlib.XDefaultRootWindow)(target.display);
                (self.xi.XIWarpPointer)(
                    target.display,
                    target.pointer,
                    0,
                    root,
                    0.0,
                    0.0,
                    0,
                    0,
                    x,
                    y,
                );
            }
        }
    }

    pub fn ungrab(&self, window: &gtk::Window) {
        if let Some(target) = target(window) {
            unsafe {
                (self.xi.XIUngrabDevice)(target.display, target.pointer, xlib::CurrentTime);
                (self.xi.XIUngrabDevice)(target.display, target.keyboard, xlib::CurrentTime);
                (self.xlib.XFlush)(target.display);
            }
        }
    }
}
