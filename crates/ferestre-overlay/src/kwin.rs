//! The desktop's windows, as KWin tells its own taskbar about them.
//!
//! A game on Wine's Wayland driver, or one that is shown through Gamescope, has
//! a Wayland window, of which X11 knows nothing. KWin has a protocol with every
//! window and the process that is connected for it. Since Plasma 6.8 it is there
//! for every program outside of a sandbox, without a question to the player.
//! Nothing stays in KWin once the connection ends, however this process ends.
//!
//! KDE keeps the right to change the protocol. So only the version that was
//! tested is asked for, and without that one the bar cannot be shown over such a
//! window. Titles and classes are in there too, and are not read: they are only
//! a program's word.
//!
//! As in [`crate::backend`] the messages are written out here. There are few,
//! and none of them carries a file descriptor.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use anyhow::{bail, Context, Result};
use gtk::glib;
use serde_json::json;

use crate::backend::compositor;
use crate::emit;
use crate::game::Rect;

const WINDOWS: &str = "org_kde_plasma_window_management";
const WINDOWS_VERSION: u32 = 18;
const DESKTOPS: &str = "org_kde_plasma_virtual_desktop_management";
const DESKTOPS_VERSION: u32 = 2;

const DISPLAY: u32 = 1;
const REGISTRY: u32 = 2;

/// A window's request, which has nothing more to say.
const CLOSE: u32 = 4;

/// A window's state is made of these.
const ACTIVE: u32 = 0x1;
const MINIMIZED: u32 = 0x2;
const ON_ALL_DESKTOPS: u32 = 0x40;

#[derive(Default)]
struct Window {
    /// KWin has said everything about it once.
    known: bool,
    /// The process at the other end of the window's connection.
    pid: u32,
    state: u32,
    /// Without its frame, in the coordinates of the outputs.
    place: Rect,
    desktops: BTreeSet<String>,
}

struct Desktop {
    id: String,
    active: bool,
}

/// What KWin has said so far, and what is to be said to it. Every object has a
/// number of ours, which is never used twice.
struct Told {
    unread: Vec<u8>,
    unsent: Vec<u8>,
    last: u32,
    /// The names and versions of what the compositor offers.
    offers: BTreeMap<String, (u32, u32)>,
    window_list: Option<u32>,
    desktop_list: Option<u32>,
    /// A question that is not answered yet.
    asked: Option<u32>,
    windows: BTreeMap<u32, Window>,
    desktops: BTreeMap<u32, Desktop>,
}

impl Told {
    /// Asks for what there is to bind.
    fn new() -> Self {
        let mut told = Told {
            unread: Vec::new(),
            unsent: Vec::new(),
            last: REGISTRY,
            offers: BTreeMap::new(),
            window_list: None,
            desktop_list: None,
            asked: None,
            windows: BTreeMap::new(),
            desktops: BTreeMap::new(),
        };
        // wl_display.get_registry
        told.say(DISPLAY, 1, &[&word(REGISTRY)]);
        told
    }

    fn say(&mut self, object: u32, opcode: u32, parts: &[&[u8]]) {
        let body = parts.concat();
        self.unsent.extend(word(object));
        self.unsent
            .extend(word((body.len() as u32 + 8) << 16 | opcode));
        self.unsent.extend(body);
    }

    fn new_id(&mut self) -> u32 {
        self.last += 1;
        self.last
    }

    /// The answer comes after everything that was asked for before.
    fn ask(&mut self) {
        let id = self.new_id();
        self.asked = Some(id);
        // wl_display.sync
        self.say(DISPLAY, 0, &[&word(id)]);
    }

    fn bind(&mut self, interface: &str, version: u32) -> Option<u32> {
        let (name, offered) = *self.offers.get(interface)?;
        if offered < version {
            return None;
        }
        let id = self.new_id();
        let parts = [&word(name)[..], &text(interface), &word(version), &word(id)];
        self.say(REGISTRY, 0, &parts);
        Some(id)
    }

    /// Takes in what was read, up to the last whole message.
    fn hear(&mut self, bytes: &[u8]) -> Result<()> {
        self.unread.extend(bytes);
        let unread = std::mem::take(&mut self.unread);
        let mut rest = &unread[..];
        while rest.len() >= 8 {
            let (object, head) = (number(rest, 0)?, number(rest, 4)?);
            let size = (head >> 16) as usize;
            if size < 8 {
                bail!("malformed Wayland message");
            }
            let Some(body) = rest.get(8..size) else { break };
            self.event(object, head & 0xffff, body)?;
            rest = &rest[size..];
        }
        self.unread = rest.to_vec();
        Ok(())
    }

    fn event(&mut self, object: u32, opcode: u32, body: &[u8]) -> Result<()> {
        if let Some(window) = self.windows.get_mut(&object) {
            match opcode {
                // state_changed
                2 => window.state = number(body, 0)?,
                // unmapped
                5 => {
                    self.windows.remove(&object);
                    // destroy
                    self.say(object, 7, &[]);
                }
                // initial_state: it is complete
                6 => window.known = true,
                // pid_changed
                10 => window.pid = number(body, 0)?,
                // virtual_desktop_entered and virtual_desktop_left
                11 => {
                    window.desktops.insert(string(body, 0)?);
                }
                12 => {
                    window.desktops.remove(&string(body, 0)?);
                }
                // client_geometry
                17 => {
                    let at = |place| Ok::<_, anyhow::Error>(number(body, place)? as i32);
                    window.place = Rect {
                        x: at(0)?,
                        y: at(4)?,
                        width: at(8)?,
                        height: at(12)?,
                    };
                }
                _ => {}
            }
            return Ok(());
        }
        if let Some(desktop) = self.desktops.get_mut(&object) {
            // activated and deactivated
            if matches!(opcode, 2 | 3) {
                desktop.active = opcode == 2;
            }
            return Ok(());
        }
        match opcode {
            // wl_display.error
            0 if object == DISPLAY => bail!("KWin ended the connection: {}", string(body, 8)?),
            // wl_registry.global
            0 if object == REGISTRY => {
                let interface = string(body, 4)?;
                let version = number(body, body.len().saturating_sub(4))?;
                self.offers.insert(interface, (number(body, 0)?, version));
            }
            // wl_callback.done
            0 if self.asked == Some(object) => self.asked = None,
            // window_with_uuid
            4 if self.window_list == Some(object) => {
                let (id, uuid) = (self.new_id(), string(body, 4)?);
                self.windows.insert(id, Window::default());
                // get_window_by_uuid
                self.say(object, 2, &[&word(id), &text(&uuid)]);
            }
            // desktop_created
            0 if self.desktop_list == Some(object) => {
                let (number, id) = (self.new_id(), string(body, 0)?);
                // get_virtual_desktop
                self.say(object, 0, &[&word(number), &text(&id)]);
                let active = false;
                self.desktops.insert(number, Desktop { id, active });
            }
            // desktop_removed
            1 if self.desktop_list == Some(object) => {
                let id = string(body, 0)?;
                self.desktops.retain(|_, desktop| desktop.id != id);
            }
            _ => {}
        }
        Ok(())
    }

    fn active(&self) -> Option<(u32, &Window)> {
        let mut known = self.windows.iter().filter(|(_, window)| window.known);
        let (id, window) = known.find(|(_, window)| window.state & ACTIVE != 0)?;
        Some((*id, window))
    }

    fn is_on_another(&self, window: u32, desktop: u32) -> bool {
        let (Some(window), Some(desktop)) =
            (self.windows.get(&window), self.desktops.get(&desktop))
        else {
            return false;
        };
        // With no desktop named it is on all of them.
        window.state & ON_ALL_DESKTOPS == 0
            && !window.desktops.is_empty()
            && !window.desktops.contains(&desktop.id)
    }
}

fn word(value: u32) -> [u8; 4] {
    value.to_ne_bytes()
}

fn text(value: &str) -> Vec<u8> {
    let mut out = word(value.len() as u32 + 1).to_vec();
    out.extend(value.as_bytes());
    out.push(0);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

fn number(body: &[u8], at: usize) -> Result<u32> {
    let bytes = body.get(at..at + 4).context("short Wayland message")?;
    Ok(u32::from_ne_bytes(bytes.try_into()?))
}

fn string(body: &[u8], at: usize) -> Result<String> {
    let length = number(body, at)? as usize;
    let bytes = body
        .get(at + 4..)
        .and_then(|rest| rest.get(..length.saturating_sub(1)))
        .context("short Wayland message")?;
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

pub struct Kwin {
    stream: UnixStream,
    told: RefCell<Told>,
    gone: Cell<bool>,
}

impl Kwin {
    /// Nothing if the compositor is another one, or a KWin that keeps its
    /// windows to itself.
    pub fn connect() -> Option<Rc<Self>> {
        Self::over(compositor().ok()?).ok()
    }

    fn over(stream: UnixStream) -> Result<Rc<Self>> {
        let kwin = Kwin {
            stream,
            told: RefCell::new(Told::new()),
            gone: Cell::new(false),
        };
        kwin.wait_for_answer()?;
        {
            let mut told = kwin.told.borrow_mut();
            told.window_list = told.bind(WINDOWS, WINDOWS_VERSION);
            told.window_list.context("it does not tell its windows")?;
            told.desktop_list = told.bind(DESKTOPS, DESKTOPS_VERSION);
        }
        // Which windows there are, and then what each of them is like.
        kwin.wait_for_answer()?;
        kwin.wait_for_answer()?;
        kwin.stream.set_nonblocking(true)?;
        Ok(Rc::new(kwin))
    }

    fn wait_for_answer(&self) -> Result<()> {
        self.told.borrow_mut().ask();
        self.send()?;
        while self.told.borrow().asked.is_some() {
            if !self.read()? {
                bail!("no answer");
            }
        }
        Ok(())
    }

    fn send(&self) -> Result<()> {
        let unsent = std::mem::take(&mut self.told.borrow_mut().unsent);
        (&self.stream).write_all(&unsent)?;
        Ok(())
    }

    /// Reads once. False if there is nothing.
    fn read(&self) -> Result<bool> {
        let mut bytes = [0; 4096];
        match (&self.stream).read(&mut bytes) {
            Ok(0) => bail!("the connection has ended"),
            Ok(read) => self.told.borrow_mut().hear(&bytes[..read])?,
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
        Ok(true)
    }

    /// Takes in everything that KWin has said since. Without a connection there
    /// are no windows any more.
    fn look(&self) {
        if self.gone.get() {
            return;
        }
        let all = || -> Result<()> {
            while self.read()? {}
            self.send()
        };
        if let Err(error) = all() {
            self.gone.set(true);
            self.told.borrow_mut().windows.clear();
            emit(json!({"event": "kwin-gone", "reason": format!("{error:#}")}));
        }
    }

    /// Has the main loop read what comes, also while nobody asks: KWin ends the
    /// connection of a program that lets too much of it wait.
    pub fn listen(self: &Rc<Self>) {
        let kwin = Rc::downgrade(self);
        let any = glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR;
        glib::unix_fd_add_local(self.stream.as_raw_fd(), any, move |_, _| {
            match kwin.upgrade() {
                Some(kwin) if !kwin.gone.get() => {
                    kwin.look();
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            }
        });
    }

    fn of<T>(&self, window: u32, what: impl Fn(&Window) -> T) -> Option<T> {
        self.look();
        let told = self.told.borrow();
        told.windows.get(&window).map(what)
    }

    /// The active window, and its process. While the panel or the lock screen
    /// has the keyboard no window is.
    pub fn active(&self) -> Option<(u32, u32)> {
        self.look();
        let told = self.told.borrow();
        told.active().map(|(id, window)| (id, window.pid))
    }

    pub fn place(&self, window: u32) -> Option<Rect> {
        self.of(window, |window| window.place)
    }

    pub fn exists(&self, window: u32) -> bool {
        self.of(window, |_| ()).is_some()
    }

    pub fn is_shown(&self, window: u32) -> bool {
        self.of(window, |window| window.state & MINIMIZED == 0)
            .unwrap_or(false)
    }

    /// The virtual desktop on screen.
    pub fn current_desktop(&self) -> Option<u32> {
        self.look();
        let told = self.told.borrow();
        let mut all = told.desktops.iter();
        all.find(|(_, desktop)| desktop.active).map(|(id, _)| *id)
    }

    pub fn is_on_another(&self, window: u32, desktop: u32) -> bool {
        self.look();
        self.told.borrow().is_on_another(window, desktop)
    }

    /// Every window, each with its process.
    pub fn all(&self) -> Vec<(u32, u32)> {
        self.look();
        let told = self.told.borrow();
        let known = told.windows.iter().filter(|(_, window)| window.known);
        known.map(|(id, window)| (*id, window.pid)).collect()
    }

    /// Brings the window to the front, as the taskbar would.
    pub fn activate(&self, window: u32) {
        if self.exists(window) {
            // set_state
            let parts: [&[u8]; 2] = [&word(ACTIVE), &word(ACTIVE)];
            self.told.borrow_mut().say(window, 0, &parts);
            self.look();
        }
    }

    /// Asks the window to close, as its title bar does. False if it is gone.
    pub fn close(&self, window: u32) -> bool {
        let there = self.exists(window);
        if there {
            self.told.borrow_mut().say(window, CLOSE, &[]);
            self.look();
        }
        there && !self.gone.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(object: u32, opcode: u32, parts: &[&[u8]]) -> Vec<u8> {
        let mut told = Told::new();
        told.unsent.clear();
        told.say(object, opcode, parts);
        told.unsent
    }

    fn global(name: u32, interface: &str, version: u32) -> Vec<u8> {
        let parts = [&word(name)[..], &text(interface), &word(version)];
        message(REGISTRY, 0, &parts)
    }

    /// One that has bound both lists: 3 is the windows', 4 the desktops'.
    fn bound() -> Told {
        let mut told = Told::new();
        told.hear(&global(7, WINDOWS, 21)).unwrap();
        told.hear(&global(9, DESKTOPS, 4)).unwrap();
        told.window_list = told.bind(WINDOWS, WINDOWS_VERSION);
        told.desktop_list = told.bind(DESKTOPS, DESKTOPS_VERSION);
        assert_eq!((told.window_list, told.desktop_list), (Some(3), Some(4)));
        told.unsent.clear();
        told
    }

    /// KWin tells of a window, and then what it is like.
    fn add(told: &mut Told, uuid: &str, pid: u32, state: u32) -> u32 {
        told.hear(&message(3, 4, &[&word(0), &text(uuid)])).unwrap();
        let id = told.last;
        let place = [word(-1280i32 as u32), word(0), word(1280), word(720)].concat();
        for event in [
            message(id, 0, &[&text("a title")]),
            message(id, 2, &[&word(state)]),
            message(id, 10, &[&word(pid)]),
            message(id, 17, &[&place]),
        ] {
            told.hear(&event).unwrap();
        }
        assert!(told.active().is_none_or(|(active, _)| active != id));
        told.hear(&message(id, 6, &[])).unwrap();
        id
    }

    #[test]
    fn asks_for_what_it_was_tested_with() {
        let mut told = Told::new();
        assert_eq!(told.unsent, message(DISPLAY, 1, &[&word(REGISTRY)]));
        told.unsent.clear();
        assert_eq!(told.bind(WINDOWS, WINDOWS_VERSION), None);
        told.hear(&global(7, WINDOWS, 17)).unwrap();
        assert_eq!(told.bind(WINDOWS, WINDOWS_VERSION), None);
        assert!(told.unsent.is_empty());
        told.hear(&global(8, WINDOWS, 21)).unwrap();
        let id = told.bind(WINDOWS, WINDOWS_VERSION).unwrap();
        let parts = [&word(8)[..], &text(WINDOWS), &word(18), &word(id)];
        assert_eq!(told.unsent, message(REGISTRY, 0, &parts));
    }

    #[test]
    fn follows_a_window_from_its_start_to_its_end() {
        let mut told = bound();
        let game = add(&mut told, "{one}", 42, ACTIVE | 0x8);
        assert_eq!(
            told.unsent,
            message(3, 2, &[&word(game), &text("{one}")]),
            "it asks about the window"
        );
        let (id, window) = told.active().unwrap();
        assert_eq!((id, window.pid), (game, 42));
        assert_eq!((window.place.x, window.place.width), (-1280, 1280));
        let other = add(&mut told, "{two}", 43, 0);
        // The panel has the keyboard: no window is active.
        told.hear(&message(game, 2, &[&word(0x8)])).unwrap();
        assert!(told.active().is_none());
        told.hear(&message(other, 2, &[&word(ACTIVE)])).unwrap();
        assert_eq!(told.active().unwrap().0, other);
        told.unsent.clear();
        told.hear(&message(other, 5, &[])).unwrap();
        assert!(told.active().is_none() && !told.windows.contains_key(&other));
        assert_eq!(told.unsent, message(other, 7, &[]));
        // What was on its way for it is nobody's.
        told.hear(&message(other, 2, &[&word(ACTIVE)])).unwrap();
        assert!(told.active().is_none());
        assert_ne!(add(&mut told, "{two}", 43, 0), other, "a number comes back");
    }

    #[test]
    fn knows_when_the_game_is_on_another_desktop() {
        let mut told = bound();
        for id in ["first", "second"] {
            told.hear(&message(4, 0, &[&text(id), &word(0)])).unwrap();
        }
        let [first, second] = [5, 6];
        assert_eq!(
            told.unsent[..8],
            message(4, 0, &[&word(5), &text("first")])[..8]
        );
        told.hear(&message(first, 2, &[])).unwrap();
        assert!(told.desktops[&first].active);
        let game = add(&mut told, "{one}", 42, 0);
        assert!(!told.is_on_another(game, second), "it is on all of them");
        told.hear(&message(game, 11, &[&text("first")])).unwrap();
        assert!(!told.is_on_another(game, first));
        assert!(told.is_on_another(game, second));
        told.hear(&message(game, 2, &[&word(ON_ALL_DESKTOPS)]))
            .unwrap();
        assert!(!told.is_on_another(game, second));
        told.hear(&message(game, 2, &[&word(0)])).unwrap();
        told.hear(&message(game, 12, &[&text("first")])).unwrap();
        assert!(!told.is_on_another(game, second));
        told.hear(&message(4, 1, &[&text("second")])).unwrap();
        assert!(!told.desktops.contains_key(&second));
    }

    #[test]
    fn a_message_can_come_in_pieces_and_a_broken_one_is_an_error() {
        let mut told = bound();
        let whole = message(3, 4, &[&word(0), &text("{one}")]);
        for byte in &whole {
            assert!(told.windows.is_empty());
            told.hear(&[*byte]).unwrap();
        }
        assert_eq!(told.windows.len(), 1);
        for broken in [
            vec![0; 8],
            message(told.last, 2, &[]),
            message(3, 4, &[&word(0), &word(200)]),
            message(DISPLAY, 0, &[&word(3), &word(1), &text("no")]),
        ] {
            assert!(bound()
                .hear(&message(3, 4, &[&word(0), &text("x")]))
                .is_ok());
            let mut told = bound();
            add(&mut told, "{one}", 1, 0);
            assert!(told.hear(&broken).is_err(), "{broken:?}");
        }
    }

    #[test]
    fn a_compositor_without_the_list_is_none_and_one_that_ends_has_no_windows() {
        // Gives one answer for each time that it is asked something.
        let answers = |list: Vec<Vec<Vec<u8>>>| {
            let (ours, mut theirs) = UnixStream::pair().unwrap();
            let server = std::thread::spawn(move || {
                for answer in list {
                    assert!(theirs.read(&mut [0; 4096]).unwrap() > 0);
                    theirs.write_all(&answer.concat()).unwrap();
                }
                theirs
            });
            (Kwin::over(ours), server.join().unwrap())
        };
        let done = |id| message(id, 0, &[&word(0)]);
        let (without, _open) = answers(vec![vec![global(1, "wl_compositor", 6), done(3)]]);
        assert!(without.is_err());
        let (kwin, mut theirs) = answers(vec![
            vec![global(7, WINDOWS, 21), done(3)],
            vec![message(4, 4, &[&word(0), &text("{one}")]), done(5)],
            vec![
                message(6, 2, &[&word(ACTIVE)]),
                message(6, 10, &[&word(42)]),
                message(6, 6, &[]),
                done(7),
            ],
        ]);
        let kwin = kwin.unwrap();
        assert_eq!(kwin.active(), Some((6, 42)));
        assert!(kwin.exists(6) && kwin.is_shown(6) && !kwin.exists(8));
        theirs
            .write_all(&message(6, 2, &[&word(MINIMIZED)]))
            .unwrap();
        assert!(!kwin.is_shown(6) && kwin.active().is_none());
        drop(theirs);
        assert!(!kwin.exists(6));
    }
}
