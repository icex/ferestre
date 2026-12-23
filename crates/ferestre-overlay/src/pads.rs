//! Reads the controllers through SDL, only while the bar is open.
//!
//! SDL is loaded at run time and optional, as in Ferestre's window
//! (crates/ferestre-gui/src/controller.rs), and no device is grabbed: keeping
//! the input from the game is the runtime's part, see pause.rs.

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::time::{Duration, Instant};

type Handle = *mut c_void;
const GAMECONTROLLER: u32 = 0x2000;

/// SDL's button numbers.
const BUTTONS: [(u32, Press); 9] = [
    (0, Press::A),
    (1, Press::B),
    (2, Press::X),
    (3, Press::Y),
    (4, Press::View),
    (6, Press::Menu),
    (9, Press::Lb),
    (10, Press::Rb),
    (5, Press::Guide),
];
const UP: u32 = 11;
const DOWN: u32 = 12;
const LEFT: u32 = 13;
const RIGHT: u32 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    View,
    Menu,
    PageUp,
    PageDown,
    /// Not the bar's: whoever watches this button toggles the bar.
    Guide,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Family {
    #[default]
    Xbox,
    PlayStation,
    Nintendo,
}

impl Family {
    fn from_sdl_type(kind: c_int) -> Self {
        match kind {
            3 | 4 | 7 => Family::PlayStation,
            5 | 11..=13 => Family::Nintendo,
            _ => Family::Xbox,
        }
    }

    /// What is printed on the button. SDL is told to go by the print as well,
    /// so A is the one on the right on a Nintendo pad.
    pub fn label(self, press: Press) -> &'static str {
        use Press::*;
        match (self, press) {
            (Family::PlayStation, A) => "✕",
            (Family::PlayStation, B) => "○",
            (Family::PlayStation, X) => "□",
            (Family::PlayStation, Y) => "△",
            (Family::Xbox, Lb) => "LB",
            (Family::Xbox, Rb) => "RB",
            (Family::PlayStation, Lb) => "L1",
            (Family::PlayStation, Rb) => "R1",
            (Family::Nintendo, Lb) => "L",
            (Family::Nintendo, Rb) => "R",
            (Family::Nintendo, Menu) => "+",
            (Family::PlayStation, Menu) => "Options",
            (Family::Xbox, Menu) => "☰",
            (_, A) => "A",
            (_, B) => "B",
            (_, X) => "X",
            (_, Y) => "Y",
            _ => "",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Input {
    buttons: u32,
    x: i16,
    y: i16,
    left: i16,
    right: i16,
}

impl Input {
    /// What is held on either of two pads.
    fn or(self, other: Input) -> Input {
        let length = |input: Input| f64::from(input.x).hypot(f64::from(input.y));
        let further = if length(other) > length(self) {
            other
        } else {
            self
        };
        Input {
            buttons: self.buttons | other.buttons,
            x: further.x,
            y: further.y,
            left: self.left.max(other.left),
            right: self.right.max(other.right),
        }
    }
}

/// Steam Input shows a pad to other programs a second time, as a pad of its
/// own. Its copy can name the buttons in another way.
const STEAM: (u16, u16) = (0x28de, 0x11ff);
/// How far apart the same press can come from the two.
const COPY_DELAY: Duration = Duration::from_millis(60);

/// One pad's part of what is held.
#[derive(Clone, Copy)]
struct Held {
    family: Family,
    is_copy: bool,
    input: Input,
}

/// All pads as one, so that a press that two of them show counts once.
#[derive(Default)]
struct Joined {
    mapper: Mapper,
    /// When a button last went down, and whether on Steam's copy.
    last: Option<(bool, Instant)>,
}

impl Joined {
    /// What is down on a pad that was not there before is not a press.
    fn add(&mut self, input: Input) {
        let mapper = &mut self.mapper;
        mapper.before |= input.buttons;
        mapper.direction = mapper.direction.or(direction(input));
    }

    fn presses(&mut self, pads: &[Held], now: Instant) -> Vec<(Family, Press)> {
        let joined = pads
            .iter()
            .fold(Input::default(), |all, pad| all.or(pad.input));
        let before = self.mapper.before;
        let presses = self.mapper.presses(joined, now);
        presses
            .into_iter()
            .filter_map(|press| {
                let button = BUTTONS.iter().find(|(_, other)| *other == press);
                let shows = |pad: &&Held| match button {
                    Some((button, _)) => pad.input.buttons & !before & (1 << button) != 0,
                    None => direction(pad.input) == Some(press),
                };
                // The player holds the pad itself, not Steam's copy.
                let pad = pads
                    .iter()
                    .filter(shows)
                    .min_by_key(|pad| pad.is_copy)
                    .or(pads.first())?;
                if button.is_some() {
                    let again = self.last.is_some_and(|(was_copy, at)| {
                        was_copy != pad.is_copy && now.duration_since(at) < COPY_DELAY
                    });
                    if again {
                        return None;
                    }
                    self.last = Some((pad.is_copy, now));
                }
                Some((pad.family, press))
            })
            .collect()
    }
}

/// Turns what is held into presses, with a repeat for directions.
#[derive(Default)]
struct Mapper {
    before: u32,
    direction: Option<Press>,
    repeat: Option<Instant>,
    repeats: u32,
}

impl Mapper {
    fn presses(&mut self, input: Input, now: Instant) -> Vec<Press> {
        let new = input.buttons & !self.before;
        let mut presses: Vec<_> = BUTTONS
            .iter()
            .filter(|(button, _)| new & (1 << button) != 0)
            .map(|(_, press)| *press)
            .collect();
        let direction = direction(input);
        if direction != self.direction {
            presses.extend(direction);
            self.repeat = direction.map(|_| now + Duration::from_millis(400));
            self.repeats = 0;
        } else if self.repeat.is_some_and(|at| now >= at) {
            presses.extend(direction);
            self.repeats += 1;
            // Faster after a while: lists are long.
            let next = if self.repeats < 10 { 120 } else { 70 };
            self.repeat = Some(now + Duration::from_millis(next));
        }
        self.before = input.buttons;
        self.direction = direction;
        presses
    }
}

fn direction(input: Input) -> Option<Press> {
    let held = |button: u32| input.buttons & (1 << button) != 0;
    // The larger one, so that a diagonal does not flicker between the two.
    let (x, y) = (i32::from(input.x), i32::from(input.y));
    let (across, along) = (x.abs() > 18000 && x.abs() > y.abs(), y.abs() > 18000);
    if held(UP) {
        Some(Press::Up)
    } else if held(DOWN) {
        Some(Press::Down)
    } else if held(LEFT) || (across && x < 0) {
        Some(Press::Left)
    } else if held(RIGHT) || across {
        Some(Press::Right)
    } else if along {
        Some(if y < 0 { Press::Up } else { Press::Down })
    } else if input.left > 16000 {
        Some(Press::PageUp)
    } else if input.right > 16000 {
        Some(Press::PageDown)
    } else {
        None
    }
}

/// What a stick is pushed to, from -1 to 1, with nothing around the middle.
fn stick(input: Input) -> (f64, f64) {
    const REST: f64 = 0.2;
    let (x, y) = (f64::from(input.x) / 32767.0, f64::from(input.y) / 32767.0);
    let length = x.hypot(y);
    if length < REST {
        return (0.0, 0.0);
    }
    let speed = ((length.min(1.0) - REST) / (1.0 - REST)).powi(2) / length;
    (x * speed, y * speed)
}

/// What came from the pads since the last look.
#[derive(Default)]
pub struct Events {
    pub presses: Vec<(Family, Press)>,
    /// The left stick that is pushed the furthest.
    pub stick: (f64, f64),
}

macro_rules! sdl {
    ($($field:ident = $name:literal: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        #[derive(Clone, Copy)]
        struct Sdl { $($field: unsafe extern "C" fn($($argument),*) $(-> $result)?,)* }
        impl Sdl {
            unsafe fn load(library: Handle) -> Option<Self> {
                $(let $field = {
                    let address = libc::dlsym(library, $name.as_ptr());
                    if address.is_null() { return None; }
                    std::mem::transmute::<Handle, unsafe extern "C" fn($($argument),*) $(-> $result)?>(address)
                };)*
                Some(Sdl { $($field),* })
            }
        }
    };
}

sdl! {
    init = c"SDL_InitSubSystem": fn(u32) -> c_int;
    quit = c"SDL_QuitSubSystem": fn(u32);
    hint = c"SDL_SetHint": fn(*const c_char, *const c_char) -> c_int;
    pump = c"SDL_PumpEvents": fn();
    poll = c"SDL_PollEvent": fn(*mut c_void) -> c_int;
    count = c"SDL_NumJoysticks": fn() -> c_int;
    instance = c"SDL_JoystickGetDeviceInstanceID": fn(c_int) -> c_int;
    is_pad = c"SDL_IsGameController": fn(c_int) -> c_int;
    open = c"SDL_GameControllerOpen": fn(c_int) -> Handle;
    close = c"SDL_GameControllerClose": fn(Handle);
    attached = c"SDL_GameControllerGetAttached": fn(Handle) -> c_int;
    button = c"SDL_GameControllerGetButton": fn(Handle, c_int) -> u8;
    axis = c"SDL_GameControllerGetAxis": fn(Handle, c_int) -> i16;
    kind = c"SDL_GameControllerGetType": fn(Handle) -> c_int;
    vendor = c"SDL_GameControllerGetVendor": fn(Handle) -> u16;
    product = c"SDL_GameControllerGetProduct": fn(Handle) -> u16;
}

struct Pad {
    handle: Handle,
    family: Family,
    is_copy: bool,
}

/// The open pads. Dropping it lets go of them and stops SDL.
pub struct Pads {
    sdl: Sdl,
    pads: BTreeMap<c_int, Pad>,
    joined: Joined,
}

impl Pads {
    /// Nothing without SDL.
    pub fn open() -> Option<Self> {
        // The library stays loaded: unloading it does not survive its own
        // threads in every version.
        let sdl = unsafe {
            let library = libc::dlopen(
                c"libSDL2-2.0.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            if library.is_null() {
                return None;
            }
            let sdl = Sdl::load(library)?;
            let set = |name: &CStr| (sdl.hint)(name.as_ptr(), c"1".as_ptr());
            set(c"SDL_NO_SIGNAL_HANDLERS");
            set(c"SDL_GAMECONTROLLER_USE_BUTTON_LABELS");
            // SDL has no window here that could be in front.
            set(c"SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS");
            if (sdl.init)(GAMECONTROLLER) != 0 {
                return None;
            }
            sdl
        };
        let mut pads = Pads {
            sdl,
            pads: BTreeMap::new(),
            joined: Joined::default(),
        };
        pads.poll(false);
        Some(pads)
    }

    pub fn family(&self) -> Option<Family> {
        let pads = self.pads.values();
        pads.min_by_key(|pad| pad.is_copy).map(|pad| pad.family)
    }

    /// Reads every pad. While the stick is a pointer it is not a direction too.
    pub fn poll(&mut self, pointer: bool) -> Events {
        let sdl = self.sdl;
        let now = Instant::now();
        unsafe {
            (sdl.pump)();
            // The union of all events is 56 bytes.
            let mut event = [0u64; 16];
            for _ in 0..256 {
                if (sdl.poll)(event.as_mut_ptr().cast()) == 0 {
                    break;
                }
            }
            self.pads.retain(|_, pad| {
                let there = (sdl.attached)(pad.handle) != 0;
                if !there {
                    (sdl.close)(pad.handle);
                }
                there
            });
            for index in 0..(sdl.count)().clamp(0, 64) {
                let id = (sdl.instance)(index);
                if id < 0 || self.pads.contains_key(&id) || (sdl.is_pad)(index) == 0 {
                    continue;
                }
                let handle = (sdl.open)(index);
                if !handle.is_null() {
                    let pad = Pad {
                        handle,
                        family: Family::from_sdl_type((sdl.kind)(handle)),
                        is_copy: ((sdl.vendor)(handle), (sdl.product)(handle)) == STEAM,
                    };
                    self.joined.add(read(&sdl, handle));
                    self.pads.insert(id, pad);
                }
            }
        }
        let held: Vec<_> = self
            .pads
            .values()
            .map(|pad| Held {
                family: pad.family,
                is_copy: pad.is_copy,
                input: unsafe { read(&sdl, pad.handle) },
            })
            .collect();
        let pushed =
            held.iter()
                .map(|pad| stick(pad.input))
                .fold((0.0, 0.0), |most: (f64, f64), one| {
                    if one.0.hypot(one.1) > most.0.hypot(most.1) {
                        one
                    } else {
                        most
                    }
                });
        let mut steps = held;
        if pointer {
            for pad in &mut steps {
                (pad.input.x, pad.input.y) = (0, 0);
            }
        }
        Events {
            presses: self.joined.presses(&steps, now),
            stick: pushed,
        }
    }
}

unsafe fn read(sdl: &Sdl, handle: Handle) -> Input {
    let mut buttons = 0;
    for button in 0..=RIGHT {
        if (sdl.button)(handle, button as c_int) != 0 {
            buttons |= 1 << button;
        }
    }
    Input {
        buttons,
        x: (sdl.axis)(handle, 0),
        y: (sdl.axis)(handle, 1),
        left: (sdl.axis)(handle, 4),
        right: (sdl.axis)(handle, 5),
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        unsafe {
            for pad in self.pads.values() {
                (self.sdl.close)(pad.handle);
            }
            (self.sdl.quit)(GAMECONTROLLER);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(buttons: &[u32]) -> Input {
        Input {
            buttons: buttons.iter().map(|button| 1 << button).sum(),
            ..Input::default()
        }
    }

    #[test]
    fn a_button_held_while_opening_is_not_a_press() {
        let now = Instant::now();
        let mut joined = Joined::default();
        joined.add(held(&[0, DOWN]));
        let pad = |buttons: &[u32]| {
            [Held {
                family: Family::Xbox,
                is_copy: false,
                input: held(buttons),
            }]
        };
        assert_eq!(joined.presses(&pad(&[0, DOWN]), now), []);
        assert_eq!(
            joined.presses(&pad(&[0, DOWN]), now + Duration::from_secs(2)),
            [],
            "nor does it repeat"
        );
        assert_eq!(joined.presses(&pad(&[]), now), []);
        assert_eq!(joined.presses(&pad(&[0]), now), [(Family::Xbox, Press::A)]);
        assert_eq!(joined.presses(&pad(&[0]), now), []);
    }

    #[test]
    fn steams_copy_of_a_pad_does_not_press_twice() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let pads = |own: &[u32], copy: &[u32]| {
            [
                Held {
                    family: Family::Xbox,
                    is_copy: true,
                    input: held(copy),
                },
                Held {
                    family: Family::Nintendo,
                    is_copy: false,
                    input: held(own),
                },
            ]
        };
        let mut joined = Joined::default();
        let own = |press| vec![(Family::Nintendo, press)];
        assert_eq!(
            joined.presses(&pads(&[RIGHT], &[]), at(0)),
            own(Press::Right)
        );
        assert_eq!(joined.presses(&pads(&[RIGHT], &[RIGHT]), at(4)), []);
        assert_eq!(joined.presses(&pads(&[], &[RIGHT]), at(90)), []);
        assert_eq!(joined.presses(&pads(&[], &[]), at(94)), []);
        // The copy calls the same button B.
        assert_eq!(joined.presses(&pads(&[0], &[]), at(200)), own(Press::A));
        assert_eq!(joined.presses(&pads(&[0], &[1]), at(208)), []);
        assert_eq!(joined.presses(&pads(&[], &[]), at(300)), []);
        // Quick presses on the pad itself all count.
        assert_eq!(joined.presses(&pads(&[2], &[2]), at(310)), own(Press::X));
        assert_eq!(joined.presses(&pads(&[], &[]), at(330)), []);
        assert_eq!(joined.presses(&pads(&[3], &[3]), at(350)), own(Press::Y));
        assert_eq!(joined.presses(&pads(&[], &[]), at(500)), []);
        // Where only the copy says anything, it counts.
        let copy = vec![(Family::Xbox, Press::B)];
        assert_eq!(joined.presses(&pads(&[], &[1]), at(700)), copy);
    }

    #[test]
    fn a_direction_repeats_and_a_button_does_not() {
        let start = Instant::now();
        let mut mapper = Mapper::default();
        let at = |ms| start + Duration::from_millis(ms);
        let pushed = Input {
            y: 32000,
            x: 20000,
            buttons: 1 << 1,
            ..Input::default()
        };
        assert_eq!(mapper.presses(pushed, at(0)), [Press::B, Press::Down]);
        assert_eq!(mapper.presses(pushed, at(390)), []);
        assert_eq!(mapper.presses(pushed, at(401)), [Press::Down]);
        assert_eq!(mapper.presses(pushed, at(450)), []);
        assert_eq!(mapper.presses(pushed, at(522)), [Press::Down]);
        assert_eq!(mapper.presses(Input::default(), at(530)), []);
    }

    #[test]
    fn the_stick_moves_nothing_at_rest() {
        let at = |x, y| {
            stick(Input {
                x,
                y,
                ..Input::default()
            })
        };
        assert_eq!(at(4000, -4000), (0.0, 0.0));
        let (x, y) = at(32767, 0);
        assert!((x - 1.0).abs() < 1e-9 && y == 0.0);
        assert!(at(16000, 0).0 < 0.2, "slow near the middle");
    }

    #[test]
    fn buttons_are_named_as_they_are_printed() {
        let (nintendo, sony) = (Family::from_sdl_type(5), Family::from_sdl_type(7));
        assert_eq!(nintendo.label(Press::A), "A");
        assert_eq!(nintendo.label(Press::Menu), "+");
        assert_eq!(sony.label(Press::A), "✕");
        assert_eq!(Family::from_sdl_type(2).label(Press::Lb), "LB");
    }
}
