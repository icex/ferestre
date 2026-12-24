//! Every connected game controller, read through SDL 2.
//!
//! SDL is optional and loaded at run time, as it already is for Wine. The
//! Library and the overlay both read the pads from here. Only the overlay may
//! keep them from a game while it does, see [`super::hold`]. A process should
//! have one [`Pads`] and use it from one thread.

pub use super::hold::Kept;
use super::hold::{self, Hold};
use std::ffi::{c_char, c_int, c_void, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

type Handle = *mut c_void;
type Init = unsafe extern "C" fn(u32) -> c_int;
type Quit = unsafe extern "C" fn(u32);
type Count = unsafe extern "C" fn() -> c_int;
type ByIndex = unsafe extern "C" fn(c_int) -> c_int;
type Open = unsafe extern "C" fn(c_int) -> Handle;
type Close = unsafe extern "C" fn(Handle);
type Update = unsafe extern "C" fn();
type Poll = unsafe extern "C" fn(*mut c_void) -> c_int;
type ByHandle = unsafe extern "C" fn(Handle) -> c_int;
type Number = unsafe extern "C" fn(Handle) -> u16;
type Text = unsafe extern "C" fn(Handle) -> *const c_char;
type Button = unsafe extern "C" fn(Handle, c_int) -> u8;
type Axis = unsafe extern "C" fn(Handle, c_int) -> i16;
type Bind = unsafe extern "C" fn(Handle, c_int) -> Bound;
type Hint = unsafe extern "C" fn(*const c_char, *const c_char) -> c_int;

/// SDL_GameControllerButtonBind: what of the joystick a part of the controller
/// is.
#[repr(C)]
struct Bound {
    /// [`BOUND_TO_AXIS`], or something else.
    kind: c_int,
    number: c_int,
    _more: c_int,
}

const BOUND_TO_AXIS: c_int = 2;
/// The two directions of the right stick, as SDL numbers a controller's axes.
const RIGHT_STICK_AXES: [c_int; 2] = [2, 3];

const GAMECONTROLLER: u32 = 0x0000_2000;
/// The vendor and product of the pad that Steam Input makes.
const STEAM: (u16, u16) = (0x28de, 0x11ff);

/// SDL's button numbers, as bits of [`Input::buttons`]. By what is printed on
/// them, as SDL 2 does unless it is told otherwise: `A` is the lower face
/// button on most pads, and the right one on Nintendo's.
pub const A: u16 = 1 << 0;
pub const B: u16 = 1 << 1;
pub const X: u16 = 1 << 2;
pub const Y: u16 = 1 << 3;
/// View, Back, Select, Share or Create.
pub const VIEW: u16 = 1 << 4;
/// The Xbox or PS button.
pub const GUIDE: u16 = 1 << 5;
/// Menu, Start or Options.
pub const MENU: u16 = 1 << 6;
pub const LEFT_STICK: u16 = 1 << 7;
pub const RIGHT_STICK: u16 = 1 << 8;
pub const LB: u16 = 1 << 9;
pub const RB: u16 = 1 << 10;
pub const UP: u16 = 1 << 11;
pub const DOWN: u16 = 1 << 12;
pub const LEFT: u16 = 1 << 13;
pub const RIGHT: u16 = 1 << 14;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub buttons: u16,
    /// The left stick; down and right are positive.
    pub x: i16,
    pub y: i16,
    /// The triggers, 0 at rest.
    pub left: i16,
    pub right: i16,
}

/// One pad, as it is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    /// Its number while it stays connected; a pad that comes back has another.
    pub id: i32,
    /// SDL's controller type: 3, 4 and 7 are PlayStation 3, 4 and 5.
    pub kind: i32,
    /// Steam Input's pad. It repeats another one, a little later and maybe with
    /// other names for the buttons. The other one may be hidden or shown too.
    pub copy: bool,
    pub kept: Kept,
    pub input: Input,
}

struct Pad {
    id: i32,
    handle: Handle,
    copy: bool,
    device: hold::Pad,
}

pub struct Pads {
    library: Handle,
    open_pads: Vec<Pad>,
    quit: Quit,
    count: Count,
    is_controller: ByIndex,
    instance: ByIndex,
    open: Open,
    close: Close,
    pump: Update,
    poll: Poll,
    update: Update,
    attached: ByHandle,
    button: Button,
    axis: Axis,
    kind: Option<ByHandle>,
    vendor: Option<Number>,
    product: Option<Number>,
    path: Option<Text>,
    bind: Option<Bind>,
}

impl Pads {
    /// `None` without a usable SDL 2.
    pub fn load() -> Option<Self> {
        // Safety: every function is called as its SDL 2 declaration says.
        unsafe {
            // The soname is fixed; no arbitrary library path is accepted.
            let library = libc::dlopen(
                c"libSDL2-2.0.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            if library.is_null() {
                return None;
            }
            let loaded = (|| {
                let init: Init = symbol(library, c"SDL_InitSubSystem")?;
                let hint: Hint = symbol(library, c"SDL_SetHint")?;
                let mut pads = Self {
                    library,
                    open_pads: Vec::new(),
                    quit: symbol(library, c"SDL_QuitSubSystem")?,
                    count: symbol(library, c"SDL_NumJoysticks")?,
                    is_controller: symbol(library, c"SDL_IsGameController")?,
                    instance: symbol(library, c"SDL_JoystickGetDeviceInstanceID")?,
                    open: symbol(library, c"SDL_GameControllerOpen")?,
                    close: symbol(library, c"SDL_GameControllerClose")?,
                    pump: symbol(library, c"SDL_PumpEvents")?,
                    poll: symbol(library, c"SDL_PollEvent")?,
                    update: symbol(library, c"SDL_GameControllerUpdate")?,
                    attached: symbol(library, c"SDL_GameControllerGetAttached")?,
                    button: symbol(library, c"SDL_GameControllerGetButton")?,
                    axis: symbol(library, c"SDL_GameControllerGetAxis")?,
                    kind: symbol(library, c"SDL_GameControllerGetType"),
                    vendor: symbol(library, c"SDL_GameControllerGetVendor"),
                    product: symbol(library, c"SDL_GameControllerGetProduct"),
                    path: symbol(library, c"SDL_GameControllerPath"),
                    bind: symbol(library, c"SDL_GameControllerGetBindForAxis"),
                };
                // SDL has no window of its own by which to tell whether this
                // program is in front; whoever reads the pads decides that.
                hint(c"SDL_NO_SIGNAL_HANDLERS".as_ptr(), c"1".as_ptr());
                hint(
                    c"SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS".as_ptr(),
                    c"1".as_ptr(),
                );
                if init(GAMECONTROLLER) != 0 {
                    // Not started, so `Drop` must not stop it.
                    pads.library = std::ptr::null_mut();
                    return None;
                }
                Some(pads)
            })();
            if loaded.is_none() {
                libc::dlclose(library);
            }
            loaded
        }
    }

    /// Every pad now.
    pub fn sample(&mut self) -> Vec<Sample> {
        self.refresh();
        self.samples()
    }

    /// The same for the in-game bar, which wants them kept from its game while
    /// it is open.
    pub fn sample_for_bar(&mut self, hold: &Hold) -> Vec<Sample> {
        self.refresh();
        hold.turn(self.open_pads.iter_mut().map(|pad| &mut pad.device));
        self.samples()
    }

    /// Reads them, finds new ones and forgets those that have gone.
    fn refresh(&mut self) {
        // Safety: handles are SDL's own, opened here and closed once.
        unsafe {
            // Updating the buttons alone does not find new pads: that takes
            // SDL's event pump, which nothing else in the process runs.
            (self.pump)();
            // SDL2's event union is 56 bytes. Extra room and u64 alignment
            // also cover the compatibility library.
            let mut event = [0u64; 8];
            for _ in 0..256 {
                if (self.poll)(event.as_mut_ptr().cast()) == 0 {
                    break;
                }
            }
            (self.update)();
            let (attached, close) = (self.attached, self.close);
            self.open_pads.retain(|pad| {
                let there = attached(pad.handle) != 0;
                if !there {
                    close(pad.handle);
                }
                there
            });
            for index in 0..(self.count)().clamp(0, 64) {
                let id = (self.instance)(index);
                if id < 0
                    || self.open_pads.iter().any(|pad| pad.id == id)
                    || (self.is_controller)(index) == 0
                {
                    continue;
                }
                let handle = (self.open)(index);
                if !handle.is_null() {
                    let made_by = self.vendor.zip(self.product);
                    let copy = made_by.is_some_and(|(v, p)| (v(handle), p(handle)) == STEAM);
                    let path = self.path.map(|path| path(handle));
                    let path = path.filter(|path| !path.is_null()).map(|path| {
                        PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()))
                    });
                    self.open_pads.push(Pad {
                        id,
                        handle,
                        copy,
                        device: hold::Pad::new(path, self.right_stick(handle)),
                    });
                }
            }
        }
    }

    /// Which of the joystick's axes are the controller's right stick.
    fn right_stick(&self, handle: Handle) -> Option<[usize; 2]> {
        let bind = self.bind?;
        // Safety: as in `refresh`.
        let [x, y] = RIGHT_STICK_AXES.map(|axis| unsafe { bind(handle, axis) });
        let number = |to: Bound| match to.kind {
            BOUND_TO_AXIS => usize::try_from(to.number).ok(),
            _ => None,
        };
        Some([number(x)?, number(y)?])
    }

    fn samples(&self) -> Vec<Sample> {
        // Safety: as in `refresh`.
        unsafe {
            self.open_pads
                .iter()
                .map(|pad| Sample {
                    id: pad.id,
                    kind: self.kind.map_or(0, |kind| kind(pad.handle)),
                    copy: pad.copy,
                    kept: pad.device.kept,
                    input: Input {
                        buttons: (0..15)
                            .filter(|button| (self.button)(pad.handle, *button) != 0)
                            .fold(0, |held, button| held | 1 << button),
                        x: (self.axis)(pad.handle, 0),
                        y: (self.axis)(pad.handle, 1),
                        left: (self.axis)(pad.handle, 4),
                        right: (self.axis)(pad.handle, 5),
                    },
                })
                .collect()
        }
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        if self.library.is_null() {
            return;
        }
        // Safety: as in `refresh`; nothing uses the library after this.
        unsafe {
            for pad in self.open_pads.drain(..) {
                (self.close)(pad.handle);
            }
            (self.quit)(GAMECONTROLLER);
            libc::dlclose(self.library);
        }
    }
}

/// Safety: `T` must be a function pointer matching the named declaration.
unsafe fn symbol<T: Copy>(library: Handle, name: &CStr) -> Option<T> {
    let pointer = unsafe { libc::dlsym(library, name.as_ptr()) };
    if pointer.is_null() || std::mem::size_of::<T>() != std::mem::size_of::<Handle>() {
        return None;
    }
    Some(unsafe { std::mem::transmute_copy(&pointer) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mapped_virtual_pad_is_read_with_its_type_and_buttons() {
        let Some(mut pads) = Pads::load() else {
            eprintln!("SDL2 unavailable; virtual-device check skipped");
            return;
        };
        unsafe {
            type Attach = unsafe extern "C" fn(c_int, c_int, c_int, c_int) -> c_int;
            type SetButton = unsafe extern "C" fn(Handle, c_int, u8) -> c_int;
            let attach: Attach =
                symbol(pads.library, c"SDL_JoystickAttachVirtual").expect("SDL virtual API");
            let open: Open = symbol(pads.library, c"SDL_JoystickOpen").unwrap();
            let set: SetButton = symbol(pads.library, c"SDL_JoystickSetVirtualButton").unwrap();
            let close: Close = symbol(pads.library, c"SDL_JoystickClose").unwrap();
            let detach: ByIndex = symbol(pads.library, c"SDL_JoystickDetachVirtual").unwrap();
            let index = attach(1, 6, 15, 0);
            assert!(index >= 0);
            let joystick = open(index);
            assert!(!joystick.is_null());
            // This exact private virtual device, never a physical pad.
            let id = (pads.instance)(index);
            assert!(id >= 0);
            pads.sample();
            unsafe extern "C" fn ps5(_: Handle) -> c_int {
                7
            }
            pads.kind = Some(ps5);
            let ours = |pads: &mut Pads| pads.sample().into_iter().find(|s| s.id == id);
            assert_eq!(ours(&mut pads).unwrap().kind, 7);
            assert!(!ours(&mut pads).unwrap().copy);
            for button in [0, 5, 12] {
                assert_eq!(set(joystick, button, 1), 0);
            }
            assert_eq!(ours(&mut pads).unwrap().input.buttons, A | GUIDE | DOWN);
            close(joystick);
            assert_eq!(detach(index), 0);
            assert_eq!(ours(&mut pads), None);
        }
    }
}
