//! A client of the X session management protocol, through the system's libSM.
//!
//! Plasma still ends a session with it, on Wayland too, and it is the only way
//! there to hold a shutdown up with a window of one's own: the session manager
//! asks each client before it closes anything, waits for one that wants to ask
//! the player, and gives the shutdown up if that one says so.
//!
//! libSM is loaded when it is needed and never linked. Plasma's own session
//! manager needs it, so it is there.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString};
use std::os::fd::RawFd;
use std::ptr::{null, null_mut};

type Pointer = *mut c_void;

/// What the session manager says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// Save. For a `shutdown`, the player may be asked first if it `may_ask`.
    /// [`Client::saved`] has to follow, after [`Client::ask`] or without it.
    Save { shutdown: bool, may_ask: bool },
    /// It is our turn to ask the player: until [`Client::answered`].
    Ask,
    /// The session goes on after all.
    Cancelled,
    /// The session ends, or the session manager has: this client is of no more
    /// use.
    Gone,
}

thread_local! {
    /// What came, until the call that read it has returned: libSM must not be
    /// closed from within one of its calls.
    static SAID: RefCell<Vec<Said>> = const { RefCell::new(Vec::new()) };
}

fn say(what: Said) {
    SAID.with_borrow_mut(|said| said.push(what));
}

// `SmDialogNormal` and the others are those of SMlib.h and SM.h.
const DIALOG_NORMAL: c_int = 1;
const INTERACT_ANY: c_int = 2;
const RESTART_NEVER: u8 = 3;
const EVERY_CALLBACK: c_ulong = 0b1111;

type OnSave = unsafe extern "C" fn(Pointer, Pointer, c_int, c_int, c_int, c_int);
type On = unsafe extern "C" fn(Pointer, Pointer);

#[repr(C)]
struct Callbacks {
    save: OnSave,
    save_data: Pointer,
    die: On,
    die_data: Pointer,
    save_complete: On,
    save_complete_data: Pointer,
    cancelled: On,
    cancelled_data: Pointer,
}

unsafe extern "C" fn on_save(
    _: Pointer,
    _: Pointer,
    _kind: c_int,
    shutdown: c_int,
    style: c_int,
    _fast: c_int,
) {
    say(Said::Save {
        shutdown: shutdown != 0,
        may_ask: style == INTERACT_ANY,
    });
}
unsafe extern "C" fn on_die(_: Pointer, _: Pointer) {
    say(Said::Gone);
}
unsafe extern "C" fn on_save_complete(_: Pointer, _: Pointer) {}
unsafe extern "C" fn on_cancelled(_: Pointer, _: Pointer) {
    say(Said::Cancelled);
}
unsafe extern "C" fn on_ask(_: Pointer, _: Pointer) {
    say(Said::Ask);
}
/// libICE ends the program if there is none.
unsafe extern "C" fn on_broken(_: Pointer) {}

#[repr(C)]
struct Value {
    length: c_int,
    value: *const c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    kind: *const c_char,
    count: c_int,
    values: *const Value,
}

type Open = unsafe extern "C" fn(
    *const c_char,
    Pointer,
    c_int,
    c_int,
    c_ulong,
    *const Callbacks,
    *const c_char,
    *mut *mut c_char,
    c_int,
    *mut c_char,
) -> Pointer;

struct Library {
    open: Open,
    close: unsafe extern "C" fn(Pointer, c_int, Pointer) -> c_int,
    set: unsafe extern "C" fn(Pointer, c_int, *const *const Property),
    ask: unsafe extern "C" fn(Pointer, c_int, On, Pointer) -> c_int,
    asked: unsafe extern "C" fn(Pointer, c_int),
    saved: unsafe extern "C" fn(Pointer, c_int),
    ice: unsafe extern "C" fn(Pointer) -> Pointer,
    number: unsafe extern "C" fn(Pointer) -> c_int,
    read: unsafe extern "C" fn(Pointer, Pointer, Pointer) -> c_int,
    negotiate_end: unsafe extern "C" fn(Pointer, c_int),
    on_broken: unsafe extern "C" fn(On1) -> Pointer,
}
type On1 = unsafe extern "C" fn(Pointer);

impl Library {
    fn load() -> Option<Library> {
        /// Safety: `F` has to be the type of what is called `name`.
        unsafe fn function<F>(library: Pointer, name: &CStr) -> Option<F> {
            const { assert!(size_of::<F>() == size_of::<Pointer>()) };
            let address = libc::dlsym(library, name.as_ptr());
            (!address.is_null()).then(|| std::mem::transmute_copy(&address))
        }
        // Safety: the declarations above are those of SMlib.h and ICElib.h, and
        // the libraries stay loaded.
        unsafe {
            let open = |name: &CStr| {
                let library = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY);
                (!library.is_null()).then_some(library)
            };
            let (sm, ice) = (open(c"libSM.so.6")?, open(c"libICE.so.6")?);
            Some(Library {
                open: function(sm, c"SmcOpenConnection")?,
                close: function(sm, c"SmcCloseConnection")?,
                set: function(sm, c"SmcSetProperties")?,
                ask: function(sm, c"SmcInteractRequest")?,
                asked: function(sm, c"SmcInteractDone")?,
                saved: function(sm, c"SmcSaveYourselfDone")?,
                ice: function(sm, c"SmcGetIceConnection")?,
                number: function(ice, c"IceConnectionNumber")?,
                read: function(ice, c"IceProcessMessages")?,
                negotiate_end: function(ice, c"IceSetShutdownNegotiation")?,
                on_broken: function(ice, c"IceSetIOErrorHandler")?,
            })
        }
    }
}

/// A connection to the session manager. It is closed with this.
pub struct Client {
    library: Library,
    connection: Pointer,
    ice: Pointer,
}

impl Client {
    /// Connect to the one that `SESSION_MANAGER` names, as `name`.
    pub fn connect(name: &str) -> Result<Client, String> {
        let library = Library::load().ok_or("libSM is not there")?;
        let callbacks = Callbacks {
            save: on_save,
            save_data: null_mut(),
            die: on_die,
            die_data: null_mut(),
            save_complete: on_save_complete,
            save_complete_data: null_mut(),
            cancelled: on_cancelled,
            cancelled_data: null_mut(),
        };
        let mut own_id = null_mut();
        let mut why = [0 as c_char; 256];
        // Safety: libSM copies the callbacks, and writes no more than it is
        // told that there is room for.
        let connection = unsafe {
            (library.on_broken)(on_broken);
            let version = (1, 0);
            let connection = (library.open)(
                null(),
                null_mut(),
                version.0,
                version.1,
                EVERY_CALLBACK,
                &callbacks,
                null(),
                &mut own_id,
                why.len() as c_int,
                why.as_mut_ptr(),
            );
            libc::free(own_id.cast());
            connection
        };
        if connection.is_null() {
            // Safety: it ends with a zero, if only the one it had before.
            let why = unsafe { CStr::from_ptr(why.as_ptr()) };
            return Err(why.to_string_lossy().into_owned());
        }
        // Safety: the connection is open.
        let ice = unsafe { (library.ice)(connection) };
        let client = Client {
            library,
            connection,
            ice,
        };
        client.introduce(name);
        Ok(client)
    }

    /// Its name, for "Logout canceled by", and that it is not to be started at
    /// the next login.
    fn introduce(&self, name: &str) {
        let name = CString::new(name).unwrap_or_default();
        let user = CString::new(ferestre_core::running::own_uid().to_string()).unwrap_or_default();
        let value = |bytes: &[u8]| Value {
            length: bytes.len() as c_int,
            value: bytes.as_ptr().cast(),
        };
        let values = [
            value(name.as_bytes()),
            value(user.as_bytes()),
            value(&[RESTART_NEVER]),
        ];
        let kinds = [
            (c"Program", c"ARRAY8"),
            (c"UserID", c"ARRAY8"),
            (c"RestartStyleHint", c"CARD8"),
        ];
        let properties: Vec<Property> = kinds
            .iter()
            .zip(&values)
            .map(|((name, kind), value)| Property {
                name: name.as_ptr(),
                kind: kind.as_ptr(),
                count: 1,
                values: value,
            })
            .collect();
        let list: Vec<*const Property> = properties.iter().map(|it| it as *const _).collect();
        // Safety: all of it lives until the call has sent it.
        unsafe { (self.library.set)(self.connection, list.len() as c_int, list.as_ptr()) };
    }

    /// Readable when there is something to [`read`](Client::read).
    pub fn fd(&self) -> RawFd {
        // Safety: the connection is open for as long as this lives.
        unsafe { (self.library.number)(self.ice) }
    }

    /// What the session manager has said. Blocks if it has said nothing.
    pub fn read(&self) -> Vec<Said> {
        // Safety: as above. The callbacks do not touch the connection.
        let failed = unsafe { (self.library.read)(self.ice, null_mut(), null_mut()) } != 0;
        let mut said = SAID.take();
        if failed && !said.contains(&Said::Gone) {
            said.push(Said::Gone);
        }
        said
    }

    /// Ask for leave to ask the player. False if there is none.
    pub fn ask(&self) -> bool {
        // Safety: as above.
        unsafe { (self.library.ask)(self.connection, DIALOG_NORMAL, on_ask, null_mut()) != 0 }
    }

    /// The player was asked, and wants the session to go on or not.
    pub fn answered(&self, stays: bool) {
        // Safety: as above.
        unsafe { (self.library.asked)(self.connection, stays.into()) };
    }

    pub fn saved(&self) {
        // Safety: as above.
        unsafe { (self.library.saved)(self.connection, 1) };
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Safety: the connection is open, and nothing uses it after this. The
        // other end may not answer any more, and is not waited for.
        unsafe {
            (self.library.negotiate_end)(self.ice, 0);
            (self.library.close)(self.connection, 0, null_mut());
        }
    }
}
