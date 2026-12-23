//! The shortcut on an X11 session: a passive grab of one key on the root
//! window. The rest of the keyboard stays with the game. While another program
//! has grabbed the whole keyboard, the bar's own panel included, the X server
//! does not give the key to anyone else.

use ferestre_core::bar::trigger::Shortcut;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, Mapping, ModMask};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;

/// How soon a dropped grab is let go.
const LOOK_EVERY: Duration = Duration::from_millis(200);

pub fn is_x11_session() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    set("DISPLAY") && !set("WAYLAND_DISPLAY")
}

pub struct Grab {
    ended: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Grab {
    /// Grab `keys` and call `press`, from a thread, for each press of them.
    /// Holding them down is one press. The error is for the player.
    pub fn new(keys: &Shortcut, press: impl Fn() + Send + 'static) -> Result<Grab, String> {
        let failed = |e: &dyn std::fmt::Display| format!("The X server refused the shortcut: {e}");
        let (connection, screen) = x11rb::connect(None).map_err(|e| failed(&e))?;
        let mut key = Key {
            root: connection.setup().roots[screen].root,
            connection,
            keys: keys.clone(),
            codes: Vec::new(),
        };
        key.grab().map_err(|e| match e {
            ReplyError::X11Error(e) if e.error_kind == ErrorKind::Access => {
                format!("Another program has {keys} already. Choose another shortcut.")
            }
            e => failed(&e),
        })?;
        if key.codes.is_empty() {
            return Err(format!("This keyboard has no key for {keys}."));
        }
        let ended = Arc::new(AtomicBool::new(false));
        let until = Arc::clone(&ended);
        let thread = std::thread::Builder::new()
            .name("bar-shortcut".into())
            .spawn(move || {
                if let Err(e) = key.wait(&until, &press) {
                    eprintln!("the shortcut stopped working: {e}");
                }
            })
            .map_err(|e| failed(&e))?;
        Ok(Grab {
            ended,
            thread: Some(thread),
        })
    }
}

impl Drop for Grab {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::SeqCst);
        // The grab goes with the thread's connection.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Key {
    connection: RustConnection,
    root: u32,
    keys: Shortcut,
    codes: Vec<u8>,
}

/// The shortcut's modifiers with Caps Lock and Num Lock on or off, which X
/// tells apart.
fn modifiers(keys: &Shortcut) -> [ModMask; 4] {
    let mut held = ModMask::from(0u16);
    for (set, mask) in [
        (keys.ctrl, ModMask::CONTROL),
        (keys.shift, ModMask::SHIFT),
        (keys.alt, ModMask::M1),
        (keys.logo, ModMask::M4),
    ] {
        if set {
            held |= mask;
        }
    }
    [
        held,
        held | ModMask::LOCK,
        held | ModMask::M2,
        held | ModMask::LOCK | ModMask::M2,
    ]
}

impl Key {
    /// Grab every key that has the shortcut's symbol now, and let go of those
    /// that no longer have it. The rest stay held: a program that sends a key
    /// may well change the keyboard's mapping just before.
    fn grab(&mut self) -> Result<(), ReplyError> {
        let setup = self.connection.setup();
        let (first, last) = (setup.min_keycode, setup.max_keycode);
        let map = self
            .connection
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        let columns = usize::from(map.keysyms_per_keycode).max(1);
        let codes: Vec<u8> = (first..=last)
            .zip(map.keysyms.chunks(columns))
            // Unshifted, in each of the keyboard's layouts.
            .filter(|(_, symbols)| symbols.iter().step_by(2).any(|s| *s == self.keys.keysym))
            .map(|(code, _)| code)
            .collect();
        for code in std::mem::take(&mut self.codes) {
            if codes.contains(&code) {
                self.codes.push(code);
                continue;
            }
            for modifiers in modifiers(&self.keys) {
                self.connection.ungrab_key(code, self.root, modifiers)?;
            }
        }
        for code in codes {
            if self.codes.contains(&code) {
                continue;
            }
            for modifiers in modifiers(&self.keys) {
                self.connection
                    .grab_key(
                        false,
                        self.root,
                        modifiers,
                        code,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                    )?
                    .check()?;
            }
            self.codes.push(code);
        }
        self.connection.flush()?;
        Ok(())
    }

    fn wait(
        &mut self,
        ended: &AtomicBool,
        press: &impl Fn(),
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A held key repeats as a release and a press at the same instant.
        let mut released = None;
        while !ended.load(Ordering::SeqCst) {
            while let Some(event) = self.connection.poll_for_event()? {
                match event {
                    Event::KeyRelease(key) => released = Some(key.time),
                    Event::KeyPress(key) if released != Some(key.time) => press(),
                    Event::MappingNotify(map) if map.request == Mapping::KEYBOARD => self.grab()?,
                    _ => {}
                }
            }
            let mut readable = libc::pollfd {
                fd: self.connection.stream().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // Safety: poll reads and writes one entry we own.
            unsafe { libc::poll(&mut readable, 1, LOOK_EVERY.as_millis() as i32) };
        }
        Ok(())
    }
}
