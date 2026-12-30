//! The volume of one game: exactly the playback streams of one launch.
//!
//! The streams are found and changed through PipeWire's PulseAudio interface,
//! which every desktop with PipeWire has and Wine itself plays through. It
//! shows the streams of programs that use PipeWire directly as well, and the
//! same code works on a desktop that still runs PulseAudio. `libpulse.so.0` is
//! loaded when the worker starts, so nothing is linked or bundled: where it is
//! missing, the state is [`AudioStatus::Unavailable`]. PipeWire's own library
//! would add nothing here, and most of its interface is inline C that would
//! need a compiled shim.
//!
//! A stream belongs to the launch when the process behind it does. PipeWire
//! says which process that is, and the kernel says what the process is: a
//! Windows program that was given this launch's folder ([`super::DIR_ENV`]),
//! or, without one, that descends from the launch or shares its Wine prefix.
//! Whatever cannot be told for certain is never touched: a browser the game
//! opened, another game, a call, a program in a sandbox. Only where the game
//! itself is a Linux program ([`Launch::native`]) may it be one of those.
//!
//! Nothing is remembered or put back. A volume is set once, on the streams
//! there are when it is asked for. A stream that opens later starts as the
//! sound server decides, which usually restores what a program had last.

use super::{native, start_time, valid_id, Launch, DIR_ENV};
use crate::running::same_dir;
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, OsStr};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The loudest a game can be made. Above 1 the sound server amplifies.
pub const MAX_VOLUME: f64 = 1.5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioStatus {
    /// At least one stream is the game's.
    Ready,
    /// The game plays nothing right now.
    NoMatch,
    /// Something plays that may be the game's, but not for certain. It is
    /// left alone.
    Ambiguous,
    /// There is no sound server to ask, and why.
    Unavailable(String),
}

/// The game's sound. With several streams the volume is the loudest one's,
/// and the game is muted when all of them are.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioState {
    pub status: AudioStatus,
    /// 0 to [`MAX_VOLUME`], 1 being unchanged. Only meaningful when ready.
    pub volume: f64,
    pub muted: bool,
}

impl AudioState {
    fn without_streams(status: AudioStatus) -> Self {
        AudioState {
            status,
            volume: 1.0,
            muted: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum AudioCommand {
    /// Every stream of the game gets this volume, with its balance kept.
    SetVolume(f64),
    SetMuted(bool),
}

/// The worker of one launch. It ends when this is dropped.
pub struct Audio {
    commands: mpsc::Sender<AudioCommand>,
    wake: UnixStream,
}

impl Audio {
    /// Follow the sound of `launch`, whose private folder is `folder`.
    ///
    /// `updates` is called on the worker's thread with the first state and
    /// then with each one that differs. It should only pass the state on, for
    /// example into a channel.
    pub fn start(
        launch: &Launch,
        folder: &Path,
        updates: impl FnMut(AudioState) + Send + 'static,
    ) -> std::io::Result<Audio> {
        let game = Game {
            proc_root: "/proc".into(),
            folder: folder.to_path_buf(),
            pid: launch.pid,
            start_time: launch.start_time,
            native: launch.native,
            wines: native::Wines::default(),
        };
        let (commands, received) = mpsc::channel();
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        std::thread::Builder::new()
            .name("bar-audio".into())
            .spawn(move || work(game, &received, &woken, Box::new(updates)))?;
        Ok(Audio { commands, wake })
    }

    /// Never blocks. A command that finds no stream of the game does nothing,
    /// then or later.
    pub fn send(&self, command: AudioCommand) {
        let _ = self.commands.send(command);
        // A full pipe means the worker has a wake-up waiting already.
        let _ = (&self.wake).write(&[0]);
    }
}

// Which streams are the game's.

struct Game {
    proc_root: PathBuf,
    folder: PathBuf,
    pid: u32,
    start_time: u64,
    /// See [`Launch::native`].
    native: bool,
    wines: native::Wines,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Game,
    /// Some of what is known says it is the game's, but not enough.
    Unclear,
    Other,
}

/// The process a stream's client says it is, and how good its word is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Source {
    pid: u32,
    /// The program's file name as the client gives it. `None` when the pid is
    /// the kernel's word and needs no second opinion.
    program: Option<String>,
    /// From inside a sandbox, where process numbers may mean something else.
    sandboxed: bool,
}

impl Source {
    /// `stream` and `client` look up a property of each.
    fn read(
        stream: impl Fn(&CStr) -> Option<String>,
        client: impl Fn(&CStr) -> Option<String>,
    ) -> Option<Source> {
        let number = |text: Option<String>| text?.parse::<u32>().ok().filter(|pid| *pid != 0);
        // For a PulseAudio client this names the translating server, not the
        // program, and only the program's own word is left.
        let translated = client(c"client.api").is_some_and(|api| api == "pipewire-pulse");
        if !translated {
            if let Some(pid) = number(client(c"pipewire.sec.pid")) {
                return Some(Source {
                    pid,
                    ..Source::default()
                });
            }
        }
        let either = |key: &CStr| client(key).or_else(|| stream(key));
        Some(Source {
            pid: number(either(c"application.process.id"))?,
            program: Some(either(c"application.process.binary").unwrap_or_default()),
            sandboxed: client(c"pipewire.access.portal.app_id").is_some()
                || client(c"pipewire.access").is_some_and(|access| access == "flatpak"),
        })
    }
}

/// One look at a process. Nothing in it is worth anything once the process
/// number names another one, so its start time is read before and after.
struct Seen {
    started: u64,
    parent: u32,
    windows: bool,
    program: Option<String>,
    folder: Option<PathBuf>,
    prefix: Option<PathBuf>,
}

const LOADERS: [&str; 4] = ["wine", "wine64", "wine-preloader", "wine64-preloader"];

fn look(proc_root: &Path, pid: u32) -> Option<Seen> {
    let dir = proc_root.join(pid.to_string());
    let started = start_time(proc_root, pid)?;
    let parent = parent(proc_root, pid)?;
    let command = std::fs::read(dir.join("cmdline")).ok()?;
    let environ = std::fs::read(dir.join("environ")).ok()?;
    let variable = |name: &str| {
        environ.split(|b| *b == 0).find_map(|pair| {
            let value = pair.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
            (!value.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(value)))
        })
    };
    let program = std::fs::read_link(dir.join("exe")).ok().and_then(|exe| {
        let name = exe.file_name()?.to_string_lossy().into_owned();
        // What an update of the program's files leaves of the link.
        Some(name.trim_end_matches(" (deleted)").to_string())
    });
    // Wine's loader is what runs a Windows program. Under an emulator that is
    // another program, but the command line usually still starts with the
    // Windows one. It alone says little: whoever starts a program words it.
    let windows = program.as_deref().is_some_and(|p| LOADERS.contains(&p))
        || command.split(|b| *b == 0).next().is_some_and(|first| {
            let first = first.trim_ascii_end().to_ascii_lowercase();
            first.ends_with(b".exe")
        });
    let seen = Seen {
        started,
        parent,
        windows,
        program,
        folder: variable(DIR_ENV),
        prefix: variable("WINEPREFIX"),
    };
    (start_time(proc_root, pid) == Some(started)).then_some(seen)
}

/// Whether a process runs a Windows program.
pub fn is_windows_program(proc_root: &Path, pid: u32) -> bool {
    look(proc_root, pid).is_some_and(|seen| seen.windows)
}

pub(crate) fn parent(proc_root: &Path, pid: u32) -> Option<u32> {
    let stat = std::fs::read(proc_root.join(pid.to_string()).join("stat")).ok()?;
    let after = stat.iter().rposition(|b| *b == b')')?;
    let mut fields = std::str::from_utf8(&stat[after + 1..])
        .ok()?
        .split_ascii_whitespace();
    fields.nth(1)?.parse().ok()
}

impl Game {
    fn running(&self) -> bool {
        start_time(&self.proc_root, self.pid) == Some(self.start_time)
    }

    fn owner(&self, source: &Source) -> Owner {
        if let Some(name) = source.program.as_ref().filter(|_| self.is_native()) {
            // Its own number may be one that only its sandbox knows.
            let inside = native::from_inside(&self.proc_root, &self.folder, source.pid, name);
            if inside.is_some_and(|pid| !source.sandboxed && self.is_native_game(pid)) {
                return Owner::Game;
            }
        }
        let Some(seen) = look(&self.proc_root, source.pid) else {
            return Owner::Other;
        };
        let owner = self.owner_of(source.pid, &seen);
        let vouched = match &source.program {
            None => true,
            // The program's own word for its number: a second thing it says
            // about itself has to fit the process that number names here.
            Some(program) => !source.sandboxed && seen.program.as_ref() == Some(program),
        };
        if owner == Owner::Game && !vouched {
            return Owner::Unclear;
        }
        owner
    }

    fn owner_of(&self, pid: u32, seen: &Seen) -> Owner {
        // What a game starts outside Wine, such as a browser, inherits its
        // variables and descends from it, but is not the game.
        if !seen.windows {
            return if self.is_native() && self.is_native_game(pid) {
                Owner::Game
            } else {
                Owner::Other
            };
        }
        if let Some(folder) = &seen.folder {
            if *folder != self.folder {
                return Owner::Other;
            }
            // No program of this launch is older than the launch.
            return if seen.started >= self.start_time {
                Owner::Game
            } else {
                Owner::Unclear
            };
        }
        if self.is_ancestor_of(pid, seen) {
            return Owner::Game;
        }
        match &seen.prefix {
            Some(prefix) => self.owner_of_prefix(prefix),
            None => Owner::Other,
        }
    }

    /// Whether the game is a Linux program: it may be, and no Wine runs.
    fn is_native(&self) -> bool {
        self.native && !self.wines.runs_in(&self.proc_root, &self.folder)
    }

    /// Whether this one is, or a part of it.
    fn is_native_game(&self, pid: u32) -> bool {
        native::belongs_to(&self.proc_root, pid, &self.folder)
            && native::may_be_the_game(&self.proc_root, pid, &self.folder)
    }

    fn is_ancestor_of(&self, pid: u32, seen: &Seen) -> bool {
        let (mut pid, mut started, mut above) = (pid, seen.started, seen.parent);
        for _ in 0..64 {
            if above <= 1 || above == pid {
                return false;
            }
            let Some(now) = start_time(&self.proc_root, above) else {
                return false;
            };
            // A parent that is younger got the number of one that is gone.
            if now > started {
                return false;
            }
            if above == self.pid {
                return now == self.start_time;
            }
            let Some(next) = parent(&self.proc_root, above) else {
                return false;
            };
            (pid, started, above) = (above, now, next);
        }
        false
    }

    /// Whose a Wine prefix is, from the launches of the programs in it.
    fn owner_of_prefix(&self, prefix: &Path) -> Owner {
        let Ok(entries) = std::fs::read_dir(&self.proc_root) else {
            return Owner::Other;
        };
        let (mut ours, mut others) = (false, false);
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
                continue;
            };
            let Some(seen) = look(&self.proc_root, pid).filter(|seen| seen.windows) else {
                continue;
            };
            let in_prefix = seen.prefix.is_some_and(|p| same_dir(&p, prefix));
            let Some(folder) = seen.folder.filter(|_| in_prefix) else {
                continue;
            };
            let launch = folder.file_name().and_then(OsStr::to_str);
            if folder == self.folder {
                ours |= seen.started >= self.start_time;
            } else if launch.is_some_and(valid_id) && folder.is_dir() {
                // One that ended took its folder along; Wine's own programs
                // can outlive it by a moment.
                others = true;
            }
        }
        match (ours, others) {
            (true, false) => Owner::Game,
            (true, true) => Owner::Unclear,
            (false, _) => Owner::Other,
        }
    }
}

// What the sound server is told.

const NORMAL: f64 = 65536.0;

/// The same balance at another volume: the loudest channel gets `volume`.
fn scaled(now: &CVolume, volume: f64) -> CVolume {
    let mut new = *now;
    let used = usize::from(now.channels).min(MAX_CHANNELS);
    let target = (volume.clamp(0.0, MAX_VOLUME) * NORMAL).round();
    let loudest = now.values[..used].iter().copied().max().unwrap_or(0);
    for value in &mut new.values[..used] {
        *value = if loudest == 0 {
            // Silence has no balance to keep.
            target as u32
        } else {
            (f64::from(*value) / f64::from(loudest) * target).round() as u32
        };
    }
    new
}

fn loudest(volume: &CVolume) -> f64 {
    let used = usize::from(volume.channels).min(MAX_CHANNELS);
    let loudest = volume.values[..used].iter().copied().max().unwrap_or(0);
    // Steps finer than the server's are noise.
    let volume = f64::from(loudest) / NORMAL;
    ((volume * 1000.0).round() / 1000.0).clamp(0.0, MAX_VOLUME)
}

#[derive(Clone)]
struct Stream {
    index: u32,
    volume: CVolume,
    /// Whether the stream has a volume, and one that can be set.
    has_volume: bool,
    settable: bool,
    muted: bool,
    source: Option<Source>,
}

fn state_of(streams: &[Stream], unclear: bool) -> AudioState {
    if streams.is_empty() {
        return AudioState::without_streams(if unclear {
            AudioStatus::Ambiguous
        } else {
            AudioStatus::NoMatch
        });
    }
    AudioState {
        status: AudioStatus::Ready,
        volume: streams
            .iter()
            .filter(|s| s.has_volume)
            .map(|s| loudest(&s.volume))
            .reduce(f64::max)
            .unwrap_or(1.0),
        muted: streams.iter().all(|s| s.muted),
    }
}

// libpulse, as far as it is used here. See pulse/introspect.h.

const MAX_CHANNELS: usize = 32;
const CONTEXT_READY: c_int = 4;
const CONTEXT_FAILED: c_int = 5;
const NOAUTOSPAWN: c_int = 1;
const MASK_SINK_INPUT: c_int = 0x4;
const MASK_CLIENT: c_int = 0x20;

type Opaque = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CVolume {
    channels: u8,
    values: [u32; MAX_CHANNELS],
}

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct ChannelMap {
    channels: u8,
    map: [c_int; MAX_CHANNELS],
}

#[repr(C)]
struct SinkInputInfo {
    index: u32,
    name: *const c_char,
    owner_module: u32,
    client: u32,
    sink: u32,
    sample_spec: SampleSpec,
    channel_map: ChannelMap,
    volume: CVolume,
    buffer_usec: u64,
    sink_usec: u64,
    resample_method: *const c_char,
    driver: *const c_char,
    mute: c_int,
    proplist: Opaque,
    corked: c_int,
    has_volume: c_int,
    volume_writable: c_int,
    format: Opaque,
}

#[repr(C)]
struct ClientInfo {
    index: u32,
    name: *const c_char,
    owner_module: u32,
    driver: *const c_char,
    proplist: Opaque,
}

type PollFn = extern "C" fn(*mut libc::pollfd, c_ulong, c_int, *mut c_void) -> c_int;
type NotifyFn = extern "C" fn(Opaque, *mut c_void);
type EventFn = extern "C" fn(Opaque, c_int, u32, *mut c_void);
type SinkInputFn = extern "C" fn(Opaque, *const SinkInputInfo, c_int, *mut c_void);
type ClientFn = extern "C" fn(Opaque, *const ClientInfo, c_int, *mut c_void);
type SuccessFn = extern "C" fn(Opaque, c_int, *mut c_void);

macro_rules! library {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Pulse { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }

        impl Pulse {
            /// Loaded once and kept: it may leave threads and handlers behind.
            fn load() -> Option<Pulse> {
                // Safety: a fixed library name, and each symbol is given the
                // type its header declares.
                unsafe {
                    let library = libc::dlopen(
                        c"libpulse.so.0".as_ptr(),
                        libc::RTLD_NOW | libc::RTLD_LOCAL,
                    );
                    if library.is_null() {
                        return None;
                    }
                    Some(Pulse { $($name: {
                        let symbol = libc::dlsym(
                            library,
                            concat!("pa_", stringify!($name), "\0").as_ptr().cast(),
                        );
                        if symbol.is_null() {
                            return None;
                        }
                        std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn($($arg),*) $(-> $ret)?,
                        >(symbol)
                    },)* })
                }
            }
        }
    };
}

library! {
    mainloop_new: fn() -> Opaque;
    mainloop_free: fn(Opaque);
    mainloop_get_api: fn(Opaque) -> Opaque;
    mainloop_set_poll_func: fn(Opaque, PollFn, *mut c_void);
    mainloop_prepare: fn(Opaque, c_int) -> c_int;
    mainloop_poll: fn(Opaque) -> c_int;
    mainloop_dispatch: fn(Opaque) -> c_int;
    context_new: fn(Opaque, *const c_char) -> Opaque;
    context_unref: fn(Opaque);
    context_connect: fn(Opaque, *const c_char, c_int, *const c_void) -> c_int;
    context_disconnect: fn(Opaque);
    context_get_state: fn(Opaque) -> c_int;
    context_set_state_callback: fn(Opaque, Option<NotifyFn>, *mut c_void);
    context_set_subscribe_callback: fn(Opaque, Option<EventFn>, *mut c_void);
    context_subscribe: fn(Opaque, c_int, Option<SuccessFn>, *mut c_void) -> Opaque;
    context_get_client_info_list: fn(Opaque, ClientFn, *mut c_void) -> Opaque;
    context_get_sink_input_info_list: fn(Opaque, SinkInputFn, *mut c_void) -> Opaque;
    context_set_sink_input_volume:
        fn(Opaque, u32, *const CVolume, Option<SuccessFn>, *mut c_void) -> Opaque;
    context_set_sink_input_mute:
        fn(Opaque, u32, c_int, Option<SuccessFn>, *mut c_void) -> Opaque;
    operation_unref: fn(Opaque);
    proplist_gets: fn(Opaque, *const c_char) -> *const c_char;
}

impl Pulse {
    /// Safety: `list` is a property list of libpulse's, or null.
    unsafe fn property(&self, list: Opaque, key: &CStr) -> Option<String> {
        if list.is_null() {
            return None;
        }
        let value = (self.proplist_gets)(list, key.as_ptr());
        (!value.is_null()).then(|| CStr::from_ptr(value).to_string_lossy().into_owned())
    }

    /// Whether the request went out. Its answer, if any, is a callback.
    ///
    /// Safety: `operation` was just returned by libpulse.
    unsafe fn sent(&self, operation: Opaque) -> bool {
        if operation.is_null() {
            return false;
        }
        (self.operation_unref)(operation);
        true
    }
}

/// What the callbacks and the loop share. Everything runs on one thread, and
/// no borrow is held while libpulse is called.
struct Shared {
    pulse: Pulse,
    ready: Cell<bool>,
    failed: Cell<bool>,
    /// Something changed since the last list was asked for.
    dirty: Cell<bool>,
    /// A list is on its way.
    listing: Cell<bool>,
    /// A list arrived and was not looked at yet.
    listed: Cell<bool>,
    clients: RefCell<Vec<(u32, ClientProperties)>>,
    streams: RefCell<Vec<Stream>>,
}

type ClientProperties = Vec<(&'static CStr, String)>;

/// What is kept of a client.
const CLIENT_KEYS: [&CStr; 6] = [
    c"client.api",
    c"pipewire.sec.pid",
    c"pipewire.access",
    c"pipewire.access.portal.app_id",
    c"application.process.id",
    c"application.process.binary",
];

/// Safety: every callback below gets the [`Shared`] its context was set up
/// with, which outlives that context.
unsafe fn shared<'a>(data: *mut c_void) -> &'a Shared {
    &*data.cast::<Shared>()
}

extern "C" fn on_state(context: Opaque, data: *mut c_void) {
    let shared = unsafe { shared(data) };
    match unsafe { (shared.pulse.context_get_state)(context) } {
        CONTEXT_READY => shared.ready.set(true),
        state if state >= CONTEXT_FAILED => shared.failed.set(true),
        _ => {}
    }
}

extern "C" fn on_event(_: Opaque, _: c_int, _: u32, data: *mut c_void) {
    unsafe { shared(data) }.dirty.set(true);
}

extern "C" fn on_client(_: Opaque, info: *const ClientInfo, end: c_int, data: *mut c_void) {
    if end != 0 || info.is_null() {
        return;
    }
    let shared = unsafe { shared(data) };
    let info = unsafe { &*info };
    let properties = CLIENT_KEYS
        .into_iter()
        .filter_map(|key| {
            let value = unsafe { shared.pulse.property(info.proplist, key) }?;
            Some((key, value))
        })
        .collect();
    shared.clients.borrow_mut().push((info.index, properties));
}

extern "C" fn on_stream(_: Opaque, info: *const SinkInputInfo, end: c_int, data: *mut c_void) {
    let shared = unsafe { shared(data) };
    if end != 0 || info.is_null() {
        shared.listing.set(false);
        // An error leaves half a list, which says nothing.
        if end > 0 {
            shared.listed.set(true);
        } else {
            shared.dirty.set(true);
        }
        return;
    }
    let info = unsafe { &*info };
    let clients = shared.clients.borrow();
    let client = clients.iter().find(|(index, _)| *index == info.client);
    let source = Source::read(
        |key| unsafe { shared.pulse.property(info.proplist, key) },
        |key| {
            let (_, properties) = client?;
            let (_, value) = properties.iter().find(|(name, _)| *name == key)?;
            Some(value.clone())
        },
    );
    shared.streams.borrow_mut().push(Stream {
        index: info.index,
        volume: info.volume,
        has_volume: info.has_volume != 0,
        settable: info.has_volume != 0 && info.volume_writable != 0,
        muted: info.mute != 0,
        source,
    });
}

/// `poll` with the worker's own descriptor added, so that a command ends the
/// wait for the sound server.
extern "C" fn poll_with_wake(
    descriptors: *mut libc::pollfd,
    count: c_ulong,
    timeout: c_int,
    data: *mut c_void,
) -> c_int {
    // Safety: libpulse passes `count` entries, and `data` is the socket the
    // worker holds for as long as the main loop.
    let (theirs, woken) = unsafe {
        let theirs = if count == 0 {
            &mut []
        } else {
            std::slice::from_raw_parts_mut(descriptors, count as usize)
        };
        (theirs, &*data.cast::<UnixStream>())
    };
    let mut all = theirs.to_vec();
    all.push(libc::pollfd {
        fd: woken.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    // Safety: a slice of our own.
    let done = unsafe { libc::poll(all.as_mut_ptr(), all.len() as libc::nfds_t, timeout) };
    if done < 0 {
        return done;
    }
    theirs.copy_from_slice(&all[..theirs.len()]);
    theirs.iter().filter(|entry| entry.revents != 0).count() as c_int
}

/// One connection to the sound server.
struct Connection<'a> {
    shared: &'a Shared,
    main: Opaque,
    context: Opaque,
}

impl<'a> Connection<'a> {
    fn open(shared: &'a Shared, woken: &UnixStream) -> Option<Self> {
        shared.ready.set(false);
        shared.failed.set(false);
        shared.dirty.set(true);
        shared.listing.set(false);
        shared.listed.set(false);
        let pulse = &shared.pulse;
        // Safety: the calls follow libpulse's documentation; `shared` and
        // `woken` outlive the connection, which frees both objects.
        unsafe {
            let main = (pulse.mainloop_new)();
            if main.is_null() {
                return None;
            }
            let data = (woken as *const UnixStream).cast_mut().cast();
            (pulse.mainloop_set_poll_func)(main, poll_with_wake, data);
            let api = (pulse.mainloop_get_api)(main);
            let context = (pulse.context_new)(api, c"Ferestre".as_ptr());
            if context.is_null() {
                (pulse.mainloop_free)(main);
                return None;
            }
            let connection = Connection {
                shared,
                main,
                context,
            };
            let data = connection.data();
            (pulse.context_set_state_callback)(context, Some(on_state), data);
            (pulse.context_set_subscribe_callback)(context, Some(on_event), data);
            // Never start a sound server that is not there.
            let began = (pulse.context_connect)(context, null(), NOAUTOSPAWN, null());
            (began >= 0).then_some(connection)
        }
    }

    fn data(&self) -> *mut c_void {
        (self.shared as *const Shared).cast_mut().cast()
    }

    fn subscribe(&self) {
        let pulse = &self.shared.pulse;
        // Safety: the context is ready.
        unsafe {
            let mask = MASK_SINK_INPUT | MASK_CLIENT;
            let asked = (pulse.context_subscribe)(self.context, mask, None, null_mut());
            pulse.sent(asked);
        }
    }

    /// Ask for the clients and then the streams, which are answered in turn.
    fn list(&self) {
        let shared = self.shared;
        shared.dirty.set(false);
        shared.clients.borrow_mut().clear();
        shared.streams.borrow_mut().clear();
        let pulse = &shared.pulse;
        // Safety: the context is ready, and the callbacks fit their lists.
        let asked = unsafe {
            pulse.sent((pulse.context_get_client_info_list)(
                self.context,
                on_client,
                self.data(),
            )) && pulse.sent((pulse.context_get_sink_input_info_list)(
                self.context,
                on_stream,
                self.data(),
            ))
        };
        shared.listing.set(asked);
        if !asked {
            shared.failed.set(true);
        }
    }

    fn apply(&self, stream: &Stream, wanted: &Wanted) {
        let pulse = &self.shared.pulse;
        // Safety: the context is ready, and libpulse copies the volume.
        unsafe {
            if let Some(volume) = wanted.volume.filter(|_| stream.settable) {
                let volume = scaled(&stream.volume, volume);
                pulse.sent((pulse.context_set_sink_input_volume)(
                    self.context,
                    stream.index,
                    &volume,
                    None,
                    null_mut(),
                ));
            }
            if let Some(muted) = wanted.muted {
                pulse.sent((pulse.context_set_sink_input_mute)(
                    self.context,
                    stream.index,
                    muted.into(),
                    None,
                    null_mut(),
                ));
            }
        }
    }

    /// Handle what there is, waiting up to `limit` for it. False on an error.
    fn turn(&self, limit: Option<Duration>) -> bool {
        // Microseconds. A millisecond more, so a wait does not end early and
        // come straight back.
        let limit = limit.map_or(-1, |limit| {
            c_int::try_from(limit.as_micros() + 1000).unwrap_or(c_int::MAX)
        });
        let pulse = &self.shared.pulse;
        // Safety: the main loop is ours and used on this thread only.
        unsafe {
            (pulse.mainloop_prepare)(self.main, limit) >= 0
                && (pulse.mainloop_poll)(self.main) >= 0
                && (pulse.mainloop_dispatch)(self.main) >= 0
        }
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        let pulse = &self.shared.pulse;
        // Safety: both are ours; no callback runs once they are unset.
        unsafe {
            (pulse.context_set_state_callback)(self.context, None, null_mut());
            (pulse.context_set_subscribe_callback)(self.context, None, null_mut());
            (pulse.context_disconnect)(self.context);
            (pulse.context_unref)(self.context);
            (pulse.mainloop_free)(self.main);
        }
    }
}

/// The newest of each kind of command not carried out yet: of a slider being
/// dragged only the last place counts.
#[derive(Default)]
struct Wanted {
    volume: Option<f64>,
    muted: Option<bool>,
}

impl Wanted {
    fn is_empty(&self) -> bool {
        self.volume.is_none() && self.muted.is_none()
    }

    fn add(&mut self, command: AudioCommand) {
        match command {
            AudioCommand::SetVolume(volume) if volume.is_finite() => self.volume = Some(volume),
            AudioCommand::SetVolume(_) => {}
            AudioCommand::SetMuted(muted) => self.muted = Some(muted),
        }
    }

    /// Take in what was sent. False once the handle is gone.
    fn receive(&mut self, commands: &mpsc::Receiver<AudioCommand>, woken: &UnixStream) -> bool {
        let mut bytes = [0u8; 64];
        while (&mut &*woken).read(&mut bytes).is_ok_and(|n| n > 0) {}
        loop {
            match commands.try_recv() {
                Ok(command) => self.add(command),
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => return false,
            }
        }
    }
}

/// Passes a state on when it says something new.
struct Updates {
    send: Box<dyn FnMut(AudioState) + Send>,
    last: Option<AudioState>,
}

impl Updates {
    fn say(&mut self, state: AudioState) {
        if self.last.as_ref() != Some(&state) {
            self.last = Some(state.clone());
            (self.send)(state);
        }
    }

    fn unavailable(&mut self, why: &str) {
        self.say(AudioState::without_streams(AudioStatus::Unavailable(
            why.into(),
        )));
    }
}

/// Changes come in bursts, another program's included.
const LIST_EVERY: Duration = Duration::from_millis(40);
/// A new stream says 0 before it gets a volume, and Wine opens one, closes it
/// and opens another. Neither is worth telling or setting.
const SETTLE: Duration = Duration::from_millis(300);
/// For a game that opens a stream for every sound: do not wait forever.
const SETTLE_LIMIT: Duration = Duration::from_secs(1);
/// Whether an unclear stream has become clear is not the server's to say.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
const RECONNECT_FIRST: Duration = Duration::from_millis(500);
const RECONNECT_LAST: Duration = Duration::from_secs(5);
const CONNECT_WITHIN: Duration = Duration::from_secs(10);

fn work(
    game: Game,
    commands: &mpsc::Receiver<AudioCommand>,
    woken: &UnixStream,
    send: Box<dyn FnMut(AudioState) + Send>,
) {
    let mut updates = Updates { send, last: None };
    let Some(pulse) = Pulse::load() else {
        updates.unavailable("The PulseAudio client library (libpulse) is not installed");
        return;
    };
    let shared = Shared {
        pulse,
        ready: Cell::default(),
        failed: Cell::default(),
        dirty: Cell::default(),
        listing: Cell::default(),
        listed: Cell::default(),
        clients: RefCell::default(),
        streams: RefCell::default(),
    };
    let mut pause = RECONNECT_FIRST;
    loop {
        match serve(&game, &shared, commands, woken, &mut updates) {
            Ended::Stopped => return,
            Ended::Lost => pause = RECONNECT_FIRST,
            Ended::NotThere => {}
        }
        updates.unavailable("The sound server is not running");
        let until = Instant::now() + pause;
        pause = (pause * 2).min(RECONNECT_LAST);
        // What is asked of a server that is not there is not kept for it.
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            wait(woken, left);
            if !Wanted::default().receive(commands, woken) {
                return;
            }
        }
    }
}

fn wait(woken: &UnixStream, limit: Duration) {
    let mut entry = libc::pollfd {
        fd: woken.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // Safety: poll reads and writes one entry we own.
    unsafe { libc::poll(&mut entry, 1, limit.as_millis() as c_int + 1) };
}

/// Which of the game's streams are new, and how long that has held things up.
#[derive(Default)]
struct Settling {
    /// `None` for one that was there before the worker.
    seen: BTreeMap<u32, Option<Instant>>,
    listed: bool,
    since: Option<Instant>,
}

enum Settled {
    /// Wait a little and list again.
    NotYet,
    /// These can be told. `true`: every stream can be set.
    Yes(Vec<Stream>, bool),
}

impl Settling {
    fn sort(&mut self, ours: &[Stream], now: Instant) -> Settled {
        let first = !std::mem::replace(&mut self.listed, true);
        self.seen
            .retain(|index, _| ours.iter().any(|s| s.index == *index));
        let mut settled = Vec::new();
        for stream in ours {
            let new = (!first).then_some(now);
            let seen = *self.seen.entry(stream.index).or_insert(new);
            if seen.is_none_or(|at| now.duration_since(at) >= SETTLE) {
                settled.push(stream.clone());
            }
        }
        if settled.len() == ours.len() {
            self.since = None;
            return Settled::Yes(settled, true);
        }
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) >= SETTLE_LIMIT {
            return Settled::Yes(ours.to_vec(), true);
        }
        if settled.is_empty() {
            Settled::NotYet
        } else {
            Settled::Yes(settled, false)
        }
    }
}

enum Ended {
    /// The handle was dropped.
    Stopped,
    /// There was a connection, and it ended.
    Lost,
    NotThere,
}

fn serve(
    game: &Game,
    shared: &Shared,
    commands: &mpsc::Receiver<AudioCommand>,
    woken: &UnixStream,
    updates: &mut Updates,
) -> Ended {
    let Some(connection) = Connection::open(shared, woken) else {
        return Ended::NotThere;
    };
    let began = Instant::now();
    let mut wanted = Wanted::default();
    let mut subscribed = false;
    let mut listed_at: Option<Instant> = None;
    let mut settling = Settling::default();
    let mut again_at: Option<Instant> = None;
    loop {
        let mut limit = None;
        if again_at.take_if(|at| Instant::now() >= *at).is_some() {
            shared.dirty.set(true);
        }
        if !subscribed {
            let Some(left) = CONNECT_WITHIN.checked_sub(began.elapsed()) else {
                return Ended::NotThere;
            };
            limit = Some(left);
        } else if shared.dirty.get() && !shared.listing.get() {
            let since = listed_at.map_or(LIST_EVERY, |at| at.elapsed());
            match LIST_EVERY.checked_sub(since).filter(|d| !d.is_zero()) {
                // A person waits for this one.
                Some(left) if wanted.is_empty() => limit = Some(left),
                _ => {
                    listed_at = Some(Instant::now());
                    again_at = None;
                    connection.list();
                }
            }
        } else if let Some(at) = again_at {
            limit = Some(at.saturating_duration_since(Instant::now()));
        }
        if !connection.turn(limit) || shared.failed.get() {
            return if subscribed {
                Ended::Lost
            } else {
                Ended::NotThere
            };
        }
        let idle = wanted.is_empty();
        if !wanted.receive(commands, woken) {
            return Ended::Stopped;
        }
        if idle && !wanted.is_empty() {
            shared.dirty.set(true);
        }
        if shared.ready.get() && !subscribed {
            subscribed = true;
            connection.subscribe();
        }
        if !shared.listed.take() {
            continue;
        }
        let streams = shared.streams.take();
        let (mut ours, mut unclear) = (Vec::new(), false);
        if game.running() {
            for stream in streams {
                match stream.source.as_ref().map(|source| game.owner(source)) {
                    Some(Owner::Game) => ours.push(stream),
                    Some(Owner::Unclear) => unclear = true,
                    Some(Owner::Other) | None => {}
                }
            }
        }
        let now = Instant::now();
        let (told, settled) = match settling.sort(&ours, now) {
            Settled::NotYet => {
                again_at = Some(now + LIST_EVERY);
                continue;
            }
            Settled::Yes(told, settled) => (told, settled),
        };
        if !settled {
            again_at = Some(now + LIST_EVERY);
        }
        if wanted.is_empty() {
            let state = state_of(&told, unclear);
            if state.status == AudioStatus::Ambiguous {
                again_at = Some(now + LOOK_AGAIN);
            }
            updates.say(state);
            continue;
        }
        if !settled {
            continue;
        }
        let wanted = std::mem::take(&mut wanted);
        for stream in &ours {
            connection.apply(stream, &wanted);
        }
        // The next list is answered after the changes, and says what they did.
        shared.dirty.set(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    const OURS: &str = "0123456789abcdef";
    const THEIRS: &str = "fedcba9876543210";

    /// A `/proc` of made-up processes. The launch is process 100, started at
    /// 1000.
    struct Proc(tempfile::TempDir);

    struct Fake<'a> {
        pid: u32,
        parent: u32,
        started: u64,
        command: &'a str,
        environ: &'a [String],
    }

    const LOADER: &str = "/opt/wine/bin/wine64-preloader";

    fn prefix(name: &str) -> String {
        format!("WINEPREFIX=/games/{name}/pfx")
    }

    impl Proc {
        fn new() -> Proc {
            let proc = Proc(tempfile::tempdir().unwrap());
            proc.add(Fake {
                pid: 100,
                parent: 50,
                started: 1000,
                command: "ferestre",
                environ: &[],
            });
            proc
        }

        fn add(&self, fake: Fake) {
            self.add_running(LOADER, fake);
        }

        fn add_running(&self, program: &str, fake: Fake) {
            let dir = self.0.path().join(fake.pid.to_string());
            std::fs::create_dir(&dir).unwrap();
            // The start is the 22nd field, and the parent the 4th.
            let middle = "0 ".repeat(17);
            let stat = format!(
                "{} (a ) b) S {} {middle}{} 0 0\n",
                fake.pid, fake.parent, fake.started
            );
            std::fs::write(dir.join("stat"), stat).unwrap();
            std::fs::write(dir.join("cmdline"), format!("{}\0-x\0", fake.command)).unwrap();
            std::fs::write(dir.join("environ"), fake.environ.join("\0")).unwrap();
            std::os::unix::fs::symlink(program, dir.join("exe")).unwrap();
        }

        /// The variable that names a launch's folder.
        fn folder(&self, id: &str) -> String {
            format!("{DIR_ENV}={}/bar/{id}", self.0.path().display())
        }

        fn game(&self) -> Game {
            Game {
                proc_root: self.0.path().into(),
                folder: self.0.path().join("bar").join(OURS),
                pid: 100,
                start_time: 1000,
                native: false,
                wines: native::Wines::default(),
            }
        }

        fn owner(&self, pid: u32) -> Owner {
            self.game().owner(&claimed(pid))
        }
    }

    fn claimed(pid: u32) -> Source {
        Source {
            pid,
            program: Some("wine64-preloader".into()),
            sandboxed: false,
        }
    }

    const GAME: &str = "Z:\\games\\Game.exe";

    #[test]
    fn a_program_given_the_launchs_folder_is_the_games() {
        let proc = Proc::new();
        let env = |id| [proc.folder(id), prefix("a")];
        let one = |pid, started, environ: &[String], command| {
            proc.add(Fake {
                pid,
                parent: 1,
                started,
                command,
                environ,
            })
        };
        one(200, 1500, &env(OURS), GAME);
        one(201, 1500, &env(THEIRS), GAME);
        one(202, 900, &env(OURS), GAME);
        assert_eq!(proc.owner(200), Owner::Game);
        assert_eq!(proc.owner(201), Owner::Other, "another launch");
        assert_eq!(proc.owner(202), Owner::Unclear, "older than its launch");
        assert_eq!(proc.owner(999), Owner::Other, "no such process");
    }

    #[test]
    fn a_game_that_is_a_linux_program_is_known_by_what_started_it() {
        let proc = native::tests::Proc::new();
        let bar = proc.root().join("bar");
        let (ours, theirs) = (bar.join(OURS), bar.join(THEIRS));
        let of = |native| Game {
            proc_root: proc.root().into(),
            folder: ours.clone(),
            pid: 100,
            start_time: 1000,
            native,
            wines: native::Wines::default(),
        };
        let kernels_word = |pid| Source {
            pid,
            ..Source::default()
        };
        let owner = |pid| of(true).owner(&kernels_word(pid));
        proc.add(100, 1, "/usr/bin/ferestre", None);
        proc.add(200, 100, "/usr/bin/bwrap", ours.to_str());
        let game = proc.add(201, 200, "/games/native", None);
        proc.add(202, 201, "/usr/lib/firefox/firefox", None);
        proc.add(300, 1, "/usr/bin/bwrap", theirs.to_str());
        proc.add(301, 300, "/games/native", None);
        // The bar's own chat, which the launch may have started.
        proc.add(110, 100, "/usr/bin/ferestre-overlay", None);
        proc.add(111, 110, "/usr/lib/WebKitWebProcess", None);
        assert_eq!(owner(201), Owner::Game);
        for (pid, what) in [
            (202, "a browser"),
            (301, "another game"),
            (111, "the chat"),
            (999, "nobody"),
        ] {
            assert_eq!(owner(pid), Owner::Other, "{what}");
        }
        assert_eq!(of(false).owner(&kernels_word(201)), Owner::Other);

        // Through PulseAudio only what the game says itself is known, and that
        // is its number in the sandbox.
        let claims = |sandboxed| Source {
            pid: 2,
            program: Some("native".into()),
            sandboxed,
        };
        let inside = |dir: &Path, number: u32| {
            std::fs::write(dir.join("status"), format!("NSpid:\t201\t{number}\n")).unwrap();
        };
        assert_eq!(of(true).owner(&claims(false)), Owner::Other);
        inside(&game, 2);
        assert_eq!(of(true).owner(&claims(false)), Owner::Game);
        assert_eq!(of(true).owner(&claims(true)), Owner::Other, "of Flatpak");
        inside(&proc.root().join("301"), 2);
        assert_eq!(of(true).owner(&claims(false)), Owner::Other, "either one");

        // With Wine in the launch the old rules hold.
        proc.add(203, 200, "/wine/bin/wine64-preloader", ours.to_str());
        assert_eq!(owner(201), Owner::Other);
        assert_eq!(owner(203), Owner::Game);
    }

    #[test]
    fn a_windows_program_is_known_by_its_loader_or_its_name() {
        let proc = Proc::new();
        let environ = [proc.folder(OURS), prefix("a")];
        let mut pid = 200;
        let mut owner = |program: &str, command: &str| {
            pid += 1;
            let fake = Fake {
                pid,
                parent: 1,
                started: 1500,
                command,
                environ: &environ,
            };
            proc.add_running(program, fake);
            let kernels_word = Source {
                pid,
                ..Source::default()
            };
            proc.game().owner(&kernels_word)
        };
        // Whoever starts a program chooses what its command line says.
        for command in [GAME, "Game", "Z:\\games\\Game", "-windowed", ""] {
            for name in LOADERS {
                let loader = format!("/opt/wine/bin/{name}");
                assert_eq!(owner(&loader, command), Owner::Game, "{name} {command}");
            }
        }
        let updated = "/opt/wine/bin/wine (deleted)";
        assert_eq!(owner(updated, "Game"), Owner::Game);
        assert_eq!(owner("/usr/bin/emulator", GAME), Owner::Game);
        // Opened by the game, with its variables.
        for browser in ["/usr/lib/firefox/firefox", "/usr/bin/winetricks"] {
            assert_eq!(owner(browser, browser), Owner::Other, "{browser}");
        }
    }

    #[test]
    fn what_a_program_says_of_itself_must_fit_the_process() {
        let proc = Proc::new();
        proc.add(Fake {
            pid: 200,
            parent: 1,
            started: 1500,
            command: GAME,
            environ: &[proc.folder(OURS)],
        });
        let game = proc.game();
        let other = Source {
            program: Some("spotify".into()),
            ..claimed(200)
        };
        assert_eq!(game.owner(&other), Owner::Unclear);
        let sandboxed = Source {
            sandboxed: true,
            ..claimed(200)
        };
        assert_eq!(game.owner(&sandboxed), Owner::Unclear);
        let kernels_word = Source {
            pid: 200,
            ..Source::default()
        };
        assert_eq!(game.owner(&kernels_word), Owner::Game);
    }

    #[test]
    fn without_a_folder_ancestry_or_the_prefix_decides() {
        let proc = Proc::new();
        let one = |pid, parent, started, environ: &[String]| {
            proc.add(Fake {
                pid,
                parent,
                started,
                command: GAME,
                environ,
            })
        };
        // Through one process in between.
        one(110, 100, 1100, &[]);
        one(111, 110, 1200, &[]);
        assert_eq!(proc.owner(111), Owner::Game);
        // Its parent's number was given out again since.
        one(120, 121, 1100, &[]);
        one(121, 100, 1300, &[]);
        assert_eq!(proc.owner(120), Owner::Other);
        // A descendant that names another launch is that one's.
        one(130, 100, 1100, &[proc.folder(THEIRS)]);
        assert_eq!(proc.owner(130), Owner::Other);

        one(200, 1, 1500, &[prefix("a")]);
        assert_eq!(proc.owner(200), Owner::Other, "nobody's prefix");
        one(201, 1, 1500, &[proc.folder(OURS), prefix("a")]);
        assert_eq!(proc.owner(200), Owner::Game);
        one(202, 1, 1500, &[prefix("b")]);
        assert_eq!(proc.owner(202), Owner::Other, "another prefix");
        one(203, 1, 1500, &[proc.folder(THEIRS), prefix("a")]);
        assert_eq!(proc.owner(200), Owner::Game, "the other launch is over");
        std::fs::create_dir_all(proc.0.path().join("bar").join(THEIRS)).unwrap();
        assert_eq!(proc.owner(200), Owner::Unclear, "two launches share it");
    }

    #[test]
    fn a_launch_whose_number_was_given_out_again_is_over() {
        let proc = Proc::new();
        let mut game = proc.game();
        assert!(game.running());
        game.start_time = 999;
        assert!(!game.running());
        proc.add(Fake {
            pid: 110,
            parent: 100,
            started: 1100,
            command: GAME,
            environ: &[],
        });
        assert_eq!(game.owner(&claimed(110)), Owner::Other);
    }

    #[test]
    fn the_process_behind_a_stream_is_the_best_word_there_is() {
        let of = |stream: &[(&str, &str)], client: &[(&str, &str)]| {
            let find = |list: &[(&str, &str)], key: &CStr| {
                let found = list
                    .iter()
                    .find(|(k, _)| CString::new(*k).unwrap().as_c_str() == key);
                found.map(|(_, v)| v.to_string())
            };
            Source::read(|k| find(stream, k), |k| find(client, k))
        };
        // Straight to PipeWire: the kernel's word, whatever the program says.
        let native = of(
            &[("application.process.id", "7")],
            &[("pipewire.sec.pid", "42"), ("application.process.id", "7")],
        );
        assert_eq!(
            native,
            Some(Source {
                pid: 42,
                ..Source::default()
            })
        );
        // Through the PulseAudio interface that word names the translator.
        let translated = of(
            &[],
            &[
                ("client.api", "pipewire-pulse"),
                ("pipewire.sec.pid", "42"),
                ("application.process.id", "7"),
                ("application.process.binary", "wine64-preloader"),
            ],
        );
        assert_eq!(translated, Some(claimed(7)));
        let sandboxed = of(
            &[("application.process.id", "7")],
            &[
                ("client.api", "pipewire-pulse"),
                ("pipewire.access.portal.app_id", "org.example.App"),
            ],
        );
        assert!(sandboxed.unwrap().sandboxed);
        assert_eq!(of(&[], &[]), None);
        assert_eq!(of(&[("application.process.id", "0")], &[]), None);
    }

    fn volume(values: &[u32]) -> CVolume {
        let mut volume = CVolume {
            channels: values.len() as u8,
            values: [7; MAX_CHANNELS],
        };
        volume.values[..values.len()].copy_from_slice(values);
        volume
    }

    #[test]
    fn a_new_volume_keeps_the_balance() {
        assert_eq!(
            scaled(&volume(&[65536, 65536]), 0.5),
            volume(&[32768, 32768])
        );
        assert_eq!(
            scaled(&volume(&[65536, 32768]), 0.5),
            volume(&[32768, 16384])
        );
        assert_eq!(scaled(&volume(&[0, 0]), 1.0), volume(&[65536, 65536]));
        assert_eq!(scaled(&volume(&[65536]), 0.0), volume(&[0]));
        assert_eq!(scaled(&volume(&[65536]), 99.0), volume(&[98304]));
        assert_eq!(scaled(&volume(&[65536]), -1.0), volume(&[0]));
    }

    #[test]
    fn several_streams_make_one_state() {
        let stream = |level, muted| Stream {
            index: 0,
            volume: volume(&[level]),
            has_volume: true,
            settable: true,
            muted,
            source: None,
        };
        let state = state_of(&[stream(32768, true), stream(65536, false)], true);
        assert_eq!(state.status, AudioStatus::Ready);
        assert_eq!((state.volume, state.muted), (1.0, false));
        assert!(state_of(&[stream(1, true), stream(2, true)], false).muted);
        assert_eq!(state_of(&[], true).status, AudioStatus::Ambiguous);
        assert_eq!(state_of(&[], false).status, AudioStatus::NoMatch);
        assert_eq!(
            state_of(&[stream(200_000, false)], false).volume,
            MAX_VOLUME
        );
    }

    #[test]
    fn a_new_stream_is_given_a_moment_but_not_forever() {
        let stream = |index| Stream {
            index,
            volume: volume(&[65536]),
            has_volume: true,
            settable: true,
            muted: false,
            source: None,
        };
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let told = |settled| match settled {
            Settled::NotYet => None,
            Settled::Yes(told, all) => Some((told.len(), all)),
        };
        let mut settling = Settling::default();
        // There before the worker was.
        assert_eq!(told(settling.sort(&[stream(1)], at(0))), Some((1, true)));
        let two = [stream(1), stream(2)];
        assert_eq!(told(settling.sort(&two, at(100))), Some((1, false)));
        assert_eq!(told(settling.sort(&two, at(400))), Some((2, true)));
        assert_eq!(told(settling.sort(&[], at(500))), Some((0, true)));
        // One after the other, each new.
        for n in 0..10 {
            let now = settling.sort(&[stream(10 + n)], at(600 + u64::from(n) * 100));
            assert_eq!(told(now), None, "{n}");
        }
        let late = settling.sort(&[stream(20)], at(1600));
        assert_eq!(told(late), Some((1, true)));
    }

    #[test]
    fn only_the_last_place_of_a_slider_is_kept() {
        let mut wanted = Wanted::default();
        for volume in [0.1, 0.2, f64::NAN] {
            wanted.add(AudioCommand::SetVolume(volume));
        }
        assert_eq!((wanted.volume, wanted.muted), (Some(0.2), None));
        wanted.add(AudioCommand::SetMuted(true));
        assert_eq!((wanted.volume, wanted.muted), (Some(0.2), Some(true)));
    }

    /// The sizes `pulse/introspect.h` gives on 64-bit Linux.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_structures_are_laid_out_as_in_c() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<CVolume>(), 132);
        assert_eq!(size_of::<ClientInfo>(), 40);
        assert_eq!(offset_of!(SinkInputInfo, volume), 172);
        assert_eq!(offset_of!(SinkInputInfo, mute), 336);
        assert_eq!(offset_of!(SinkInputInfo, proplist), 344);
        assert_eq!(offset_of!(SinkInputInfo, volume_writable), 360);
        assert_eq!(size_of::<SinkInputInfo>(), 376);
    }
}
