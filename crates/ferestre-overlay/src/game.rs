//! Finding the window of the game a panel belongs to.
//!
//! Wine's windows are X11 windows, unless it uses its Wayland driver or runs in
//! Gamescope: see [`crate::windows`] for those. So one lookup serves both
//! display methods. The active window is accepted only if the process behind it
//! carries this launch's directory in its environment. Anything less certain
//! means the panel does not open.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::res::{self, ConnectionExt as _};
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn intersect(self, other: Rect) -> Option<Rect> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let width = (self.x + self.width).min(other.x + other.width) - x;
        let height = (self.y + self.height).min(other.y + other.height) - y;
        (width > 0 && height > 0).then_some(Rect {
            x,
            y,
            width,
            height,
        })
    }

    pub fn area(self) -> i64 {
        i64::from(self.width) * i64::from(self.height)
    }

    /// `part`, a piece of `self`, in the units of `other`, which is the same
    /// output measured in another scale.
    pub fn convert(self, part: Rect, other: Rect) -> Rect {
        let along = |value: i32, from: i32, to: i32| {
            (f64::from(value) * f64::from(to) / f64::from(from.max(1))).round() as i32
        };
        Rect {
            x: other.x + along(part.x - self.x, self.width, other.width),
            y: other.y + along(part.y - self.y, self.height, other.height),
            width: along(part.width, self.width, other.width),
            height: along(part.height, self.height, other.height),
        }
    }
}

/// An output, as the side describes it that the window is from.
#[derive(Clone, Debug)]
pub struct Output {
    pub name: String,
    pub rect: Rect,
}

/// The output with the largest part of the window, and that part.
pub fn output_of(window: Rect, outputs: &[Output]) -> Option<(Output, Rect)> {
    outputs
        .iter()
        .filter_map(|output| Some((output.clone(), output.rect.intersect(window)?)))
        .max_by_key(|(_, part)| part.area())
}

/// Left, top, width and height of a part of a window.
pub type Part = (i16, i16, u16, u16);

/// A window, and who knows it by this number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowId {
    X11(Window),
    /// The number is this program's own: see [`crate::kwin`].
    Kwin(u32),
}

impl WindowId {
    pub fn x11(self) -> Option<Window> {
        match self {
            WindowId::X11(id) => Some(id),
            WindowId::Kwin(_) => None,
        }
    }
}

#[derive(Clone)]
pub struct GameWindow {
    pub id: WindowId,
    pub output: Output,
    /// The part of the window on that output, in the units of its place.
    pub visible: Rect,
    /// The folder of the launch it belongs to.
    pub folder: PathBuf,
}

pub struct Lookup {
    conn: RustConnection,
    root: Window,
    active_window: Atom,
    client_list: Atom,
    current_desktop: Atom,
    desktop: Atom,
    wm_pid: Atom,
    wm_state: Atom,
    protocols: Atom,
    take_focus: Atom,
    /// Whether this X server runs inside a Wayland compositor.
    pub nested: bool,
}

impl Lookup {
    pub fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let atom =
            |name: &[u8]| -> Result<Atom> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        let (active_window, wm_pid) = (atom(b"_NET_ACTIVE_WINDOW")?, atom(b"_NET_WM_PID")?);
        let (protocols, take_focus) = (atom(b"WM_PROTOCOLS")?, atom(b"WM_TAKE_FOCUS")?);
        let (wm_state, client_list) = (atom(b"WM_STATE")?, atom(b"_NET_CLIENT_LIST")?);
        let current_desktop = atom(b"_NET_CURRENT_DESKTOP")?;
        let desktop = atom(b"_NET_WM_DESKTOP")?;
        let nested = conn.query_extension(b"XWAYLAND")?.reply()?.present;
        Ok(Lookup {
            conn,
            root,
            active_window,
            client_list,
            current_desktop,
            desktop,
            wm_pid,
            wm_state,
            protocols,
            take_focus,
            nested,
        })
    }

    pub fn active(&self) -> Result<Option<Window>> {
        let reply = self
            .conn
            .get_property(false, self.root, self.active_window, AtomEnum::WINDOW, 0, 1)?
            .reply()?;
        let window = reply.value32().and_then(|mut values| values.next());
        Ok(window.filter(|id| *id != 0 && *id != self.root))
    }

    /// The active window, if it is a program's. KWin puts a window of its own
    /// there while a Wayland surface is active, such as the panel.
    pub fn active_client(&self) -> Option<Window> {
        let id = self.active().ok()??;
        self.clients().ok()?.contains(&id).then_some(id)
    }

    /// The programs' windows, also those that are not on screen.
    fn clients(&self) -> Result<Vec<Window>> {
        let (list, any) = (self.client_list, AtomEnum::WINDOW);
        let reply = self
            .conn
            .get_property(false, self.root, list, any, 0, u32::MAX)?
            .reply()?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    /// The largest window of the launch with this directory.
    pub fn window_of(&self, bar_dir: &Path) -> Option<Window> {
        let is_its = |window: &Window| {
            let pid = self.pid(*window).ok().flatten();
            pid.is_some_and(|pid| belongs_to(Path::new("/proc"), pid, bar_dir))
        };
        let own = self.clients().ok()?.into_iter().filter(is_its);
        own.max_by_key(|window| self.rect(*window).map_or(0, Rect::area))
    }

    fn number(&self, window: Window, name: Atom) -> Option<u32> {
        let cookie = self
            .conn
            .get_property(false, window, name, AtomEnum::CARDINAL, 0, 1);
        cookie.ok()?.reply().ok()?.value32()?.next()
    }

    /// The desktop on screen, if the window manager says.
    pub fn current_desktop(&self) -> Option<u32> {
        self.number(self.root, self.current_desktop)
    }

    /// Whether the window is on another desktop than this one. A window can be
    /// on all of them.
    pub fn is_on_another(&self, window: Window, desktop: u32) -> bool {
        const ALL: u32 = u32::MAX;
        self.number(window, self.desktop)
            .is_some_and(|own| own != desktop && own != ALL)
    }

    /// How long the keyboard and mouse have been left alone.
    pub fn idle(&self) -> Option<Duration> {
        let reply = self.conn.screensaver_query_info(self.root).ok()?.reply();
        let millis = reply.ok()?.ms_since_user_input;
        Some(Duration::from_millis(millis.into()))
    }

    /// The process of the active window, and the window.
    pub fn active_process(&self) -> Result<(Window, u32)> {
        let id = self.active()?.context("no X11 window is active")?;
        let pid = self.pid(id)?.context("the active window has no process")?;
        Ok((id, pid))
    }

    /// The active window, if it belongs to the launch with this directory.
    pub fn active_game(&self, bar_dir: &Path) -> Result<GameWindow> {
        let (id, pid) = self.active_process()?;
        if !belongs_to(Path::new("/proc"), pid, bar_dir) {
            bail!("the active window is not this game's");
        }
        let window = self.rect(id)?;
        let (output, visible) =
            output_of(window, &self.outputs()?).context("the game is on no output")?;
        Ok(GameWindow {
            id: WindowId::X11(id),
            output,
            visible,
            folder: bar_dir.into(),
        })
    }

    /// The server knows which process a window's connection came from. The
    /// property is only that process's word, so it comes second.
    fn pid(&self, window: Window) -> Result<Option<u32>> {
        let spec = res::ClientIdSpec {
            client: window,
            mask: res::ClientIdMask::LOCAL_CLIENT_PID,
        };
        self.conn.res_query_version(1, 2)?.reply().ok();
        if let Ok(reply) = self.conn.res_query_client_ids(&[spec])?.reply() {
            let pid = reply.ids.iter().find_map(|id| id.value.first().copied());
            if let Some(pid) = pid.filter(|pid| *pid != 0) {
                return Ok(Some(pid));
            }
        }
        let reply = self
            .conn
            .get_property(false, window, self.wm_pid, AtomEnum::CARDINAL, 0, 1)?
            .reply()?;
        let pid = reply.value32().and_then(|mut values| values.next());
        Ok(pid)
    }

    fn rect(&self, window: Window) -> Result<Rect> {
        let size = self.conn.get_geometry(window)?.reply()?;
        let place = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)?
            .reply()?;
        Ok(Rect {
            x: place.dst_x.into(),
            y: place.dst_y.into(),
            width: size.width.into(),
            height: size.height.into(),
        })
    }

    fn outputs(&self) -> Result<Vec<Output>> {
        let monitors = self.conn.randr_get_monitors(self.root, true)?.reply()?;
        monitors
            .monitors
            .iter()
            .map(|monitor| {
                let name = self.conn.get_atom_name(monitor.name)?.reply()?.name;
                Ok(Output {
                    name: String::from_utf8_lossy(&name).into_owned(),
                    rect: Rect {
                        x: monitor.x.into(),
                        y: monitor.y.into(),
                        width: monitor.width.into(),
                        height: monitor.height.into(),
                    },
                })
            })
            .collect()
    }

    fn map_state(&self, window: Window) -> Option<MapState> {
        let cookie = self.conn.get_window_attributes(window).ok()?;
        Some(cookie.reply().ok()?.map_state)
    }

    /// Cuts a window down to these parts, in its own pixels, or makes it whole
    /// again. Without a compositor nothing is translucent, and this is what
    /// keeps the game in sight between the widgets.
    pub fn cut(&self, window: Window, parts: Option<&[Part]>) -> Result<()> {
        use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
        match parts {
            Some(parts) => {
                let parts: Vec<_> = parts
                    .iter()
                    .map(|&(x, y, width, height)| Rectangle {
                        x,
                        y,
                        width,
                        height,
                    })
                    .collect();
                self.conn.shape_rectangles(
                    SO::SET,
                    SK::BOUNDING,
                    ClipOrdering::UNSORTED,
                    window,
                    0,
                    0,
                    &parts,
                )?
            }
            None => self
                .conn
                .shape_mask(SO::SET, SK::BOUNDING, window, 0, 0, x11rb::NONE)?,
        }
        .ignore_error();
        self.conn.flush()?;
        Ok(())
    }

    /// The window manager may have put a window in a frame.
    fn frame_of(&self, window: Window) -> Result<Window> {
        let mut top = window;
        loop {
            let parent = self.conn.query_tree(top)?.reply()?.parent;
            if parent == self.root || parent == x11rb::NONE {
                return Ok(top);
            }
            top = parent;
        }
    }

    /// Whether a screen locker is over the game: another program's unmanaged
    /// window hides all of it, and the keyboard is taken.
    pub fn is_locked_over(&self, game: Window, visible: Rect) -> bool {
        let covered = self
            .frame_of(game)
            .and_then(|top| self.is_covered(Some(top), &[visible]));
        covered.unwrap_or(false) && self.keyboard_is_taken().unwrap_or(false)
    }

    /// The same where the game is gone: the window then hides a whole output.
    pub fn is_locked_without(&self) -> bool {
        let outputs = self.outputs().unwrap_or_default();
        let outputs: Vec<_> = outputs.iter().map(|output| output.rect).collect();
        self.is_covered(None, &outputs).unwrap_or(false)
            && self.keyboard_is_taken().unwrap_or(false)
    }

    /// Whether another program's unmanaged window hides all of one of these
    /// places. Only those over `top` count, if there is one.
    fn is_covered(&self, top: Option<Window>, places: &[Rect]) -> Result<bool> {
        let order = self.conn.query_tree(self.root)?.reply()?.children;
        let over = order
            .iter()
            .rev()
            .take_while(|window| Some(**window) != top);
        for window in over.copied() {
            // It can close at any time.
            let Ok(about) = self.conn.get_window_attributes(window)?.reply() else {
                continue;
            };
            let solid = about.override_redirect
                && about.map_state == MapState::VIEWABLE
                && about.class == WindowClass::INPUT_OUTPUT;
            let hides = |rect: Rect| {
                let hides = |place: &Rect| rect.intersect(*place) == Some(*place);
                places.iter().any(hides)
            };
            if !solid || !self.rect(window).is_ok_and(hides) {
                continue;
            }
            // A compositor's own window belongs to the server.
            let pid = self.pid(window).ok().flatten();
            if pid.is_some_and(|pid| pid != std::process::id()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether somebody has the keyboard. The bar's own grab counts too, as it
    /// is made on another connection.
    pub fn keyboard_is_taken(&self) -> Result<bool> {
        let (now, mode) = (x11rb::CURRENT_TIME, GrabMode::ASYNC);
        let grab = self.conn.grab_keyboard(true, self.root, now, mode, mode)?;
        let status = grab.reply()?.status;
        if status == GrabStatus::SUCCESS {
            self.conn.ungrab_keyboard(now)?;
            self.conn.flush()?;
        }
        Ok(status == GrabStatus::ALREADY_GRABBED)
    }

    /// Keeps the next key from this window, until [`Self::release_keys`]. Other
    /// than a grab of the keyboard, it is in no screen locker's way.
    pub fn hold_keys(&self, window: Window) -> Result<()> {
        let (any, mode) = (ModMask::ANY, GrabMode::ASYNC);
        self.conn
            .grab_key(false, window, any, Grab::ANY, mode, mode)?
            .check()?;
        Ok(())
    }

    /// Also lets go of the keyboard, which a key that was held has taken.
    pub fn release_keys(&self, window: Window) -> Result<()> {
        self.conn
            .ungrab_key(Grab::ANY, window, ModMask::ANY)?
            .ignore_error();
        self.conn.ungrab_keyboard(x11rb::CURRENT_TIME)?.check()?;
        while self.conn.poll_for_event()?.is_some() {}
        Ok(())
    }

    /// Puts one of our windows just over the game's, and so never over a screen
    /// locker, which is over both. Done once the server knows.
    pub fn put_over(&self, window: Window, game: Window) -> Result<()> {
        let over = ConfigureWindowAux::new()
            .sibling(self.frame_of(game)?)
            .stack_mode(StackMode::ABOVE);
        self.conn.configure_window(window, &over)?.check()?;
        Ok(())
    }

    /// The same, if the game has come over it.
    pub fn keep_over(&self, window: Window, game: Window) -> Result<()> {
        let top = self.frame_of(game)?;
        let order = self.conn.query_tree(self.root)?.reply()?.children;
        let at = |window| order.iter().position(|other| *other == window);
        if at(window) < at(top) {
            self.put_over(window, game)?;
        }
        Ok(())
    }

    /// Puts one of our windows over everything, and another just under it.
    /// Nothing moves if they are there already.
    pub fn raise_both(&self, window: Window, under: Window) -> Result<()> {
        let first = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        let second = ConfigureWindowAux::new()
            .sibling(window)
            .stack_mode(StackMode::BELOW);
        self.conn.configure_window(window, &first)?.ignore_error();
        self.conn.configure_window(under, &second)?.ignore_error();
        self.conn.flush()?;
        Ok(())
    }

    /// Whether the window is still there to go back to.
    pub fn exists(&self, window: Window) -> bool {
        self.map_state(window).is_some()
    }

    /// Whether the window is on screen, and not minimized.
    pub fn is_shown(&self, window: Window) -> bool {
        const ICONIC: u32 = 3;
        // Some window managers keep a minimized window mapped.
        let state = self
            .conn
            .get_property(false, window, self.wm_state, self.wm_state, 0, 1)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32()?.next());
        self.map_state(window) == Some(MapState::VIEWABLE) && state != Some(ICONIC)
    }

    /// Tells the window that it may have the input focus, as a window manager
    /// does. Getting the focus back is not enough for Wine: it brings a game
    /// to the front only on this message.
    pub fn offer_focus(&self, window: Window) -> Result<()> {
        let data = [self.take_focus, x11rb::CURRENT_TIME, 0, 0, 0];
        let message = ClientMessageEvent::new(32, window, self.protocols, data);
        self.conn
            .send_event(false, window, EventMask::NO_EVENT, message)?;
        self.conn.flush()?;
        Ok(())
    }

    /// Asks the window manager to focus the window, as a taskbar would.
    pub fn activate(&self, window: Window) -> Result<()> {
        let message = ClientMessageEvent::new(32, window, self.active_window, [2, 0, 0, 0, 0]);
        self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            message,
        )?;
        self.conn.flush()?;
        Ok(())
    }
}

/// Whether a process was started with this launch's directory. Another user's
/// process cannot be read, and so never matches.
pub fn belongs_to(proc: &Path, pid: u32, bar_dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(environ) = std::fs::read(proc.join(pid.to_string()).join("environ")) else {
        return false;
    };
    environ.split(|byte| *byte == 0).any(|entry| {
        entry.strip_prefix(b"FERESTRE_BAR_DIR=") == Some(bar_dir.as_os_str().as_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn outputs() -> Vec<Output> {
        [
            ("left", rect(0, 0, 1280, 720)),
            ("right", rect(1280, 0, 1920, 1080)),
        ]
        .map(|(name, rect)| Output {
            name: name.into(),
            rect,
        })
        .to_vec()
    }

    #[test]
    fn the_output_with_most_of_the_window_wins() {
        let (output, part) = output_of(rect(1280, 0, 1920, 1080), &outputs()).unwrap();
        assert_eq!((output.name.as_str(), part), ("right", outputs()[1].rect));
        let (output, part) = output_of(rect(1000, 100, 400, 300), &outputs()).unwrap();
        assert_eq!(output.name, "left");
        assert_eq!(part, rect(1000, 100, 280, 300));
        assert!(output_of(rect(-500, 0, 400, 300), &outputs()).is_none());
    }

    #[test]
    fn converts_between_the_scales_of_one_output() {
        let pixels = rect(1280, 0, 1920, 1080);
        let logical = rect(640, 0, 960, 540);
        assert_eq!(pixels.convert(pixels, logical), logical);
        assert_eq!(
            pixels.convert(rect(1480, 100, 400, 300), logical),
            rect(740, 50, 200, 150)
        );
    }

    #[test]
    fn only_this_launch_matches() {
        let root = std::env::temp_dir().join(format!("overlay-proc-{}", std::process::id()));
        std::fs::create_dir_all(root.join("42")).unwrap();
        std::fs::write(
            root.join("42/environ"),
            b"HOME=/x\0FERESTRE_BAR_DIR=/run/bar/a\0",
        )
        .unwrap();
        assert!(belongs_to(&root, 42, Path::new("/run/bar/a")));
        assert!(!belongs_to(&root, 42, Path::new("/run/bar")));
        assert!(!belongs_to(&root, 42, Path::new("/run/bar/ab")));
        assert!(!belongs_to(&root, 43, Path::new("/run/bar/a")));
        std::fs::remove_dir_all(root).unwrap();
    }
}
