//! Plays one trailer, in a process of its own: `ferestre-gui --trailer-player`.
//!
//! GStreamer is loaded when it is needed and never linked, so the window opens
//! on a system without it. It is kept out of the window's process because it
//! leaves about 100 MB there once it has played something, and because a fault
//! in one of its many plugins would close the window with it.
//!
//! The pictures and the state go to the window through the standard output, as
//! messages of a kind, a length and that many bytes; the window's words come
//! through the standard input, and the end of it ends the player.
use ferestre_core::trailers;
use gtk::glib;
use gtk::glib::prelude::*;
use gtk::glib::translate::*;
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::io::{BufRead, Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const ARGUMENT: &str = "--trailer-player";
/// In the place of a height and an address: only say whether trailers can be
/// played, with the exit status.
pub const CHECK: &str = "check";

/// A decoder that uses the graphics card only where there is no other: a small
/// video costs a processor little, and the card may have a game to draw.
pub const DECODERS: (&str, &str) = (
    "GST_PLUGIN_FEATURE_RANK",
    "openh264dec:128,vah264dec:64,vah264lpdec:64,vaapih264dec:64,vaapidecodebin:64,\
     nvh264dec:64,nvh264sldec:64,v4l2h264dec:64,vulkanh264dec:64",
);

/// How long nothing may move before the window says that it is slow, and
/// before the player gives up.
const SLOW: Duration = Duration::from_secs(8);
const STUCK: Duration = Duration::from_secs(40);

/// Larger than any picture asked for.
const MAX_SIDE: u32 = 4096;

/// What the player says.
#[derive(Debug, PartialEq)]
pub enum Said {
    /// Width, height, and four bytes for each point: blue, green, red, full.
    Frame(u32, u32, Vec<u8>),
    /// Position and length in milliseconds, and how it goes on.
    At(u64, u64, Going),
    Ended,
    Failed(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Going {
    Playing,
    Paused,
    Loading,
    Slow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// This system has no decoder for it, or one that does not work.
    Undecoded,
    /// Something went wrong in the player.
    Unable,
    /// It could not be fetched.
    Unreachable,
}

const GOING: [(&str, Going); 4] = [
    ("playing", Going::Playing),
    ("paused", Going::Paused),
    ("loading", Going::Loading),
    ("slow", Going::Slow),
];

const FAILURES: [(&str, Failure); 3] = [
    ("undecoded", Failure::Undecoded),
    ("unable", Failure::Unable),
    ("unreachable", Failure::Unreachable),
];

impl Said {
    fn write(&self, to: &mut impl Write) -> std::io::Result<()> {
        let mut text = |kind: u8, text: String| {
            to.write_all(&[kind])?;
            to.write_all(&(text.len() as u32).to_le_bytes())?;
            to.write_all(text.as_bytes())
        };
        match self {
            Said::Frame(width, height, pixels) => {
                to.write_all(b"F")?;
                to.write_all(&(pixels.len() as u32 + 8).to_le_bytes())?;
                to.write_all(&width.to_le_bytes())?;
                to.write_all(&height.to_le_bytes())?;
                to.write_all(pixels)?;
            }
            Said::At(position, length, going) => {
                let going = GOING.iter().find(|(_, g)| g == going).unwrap().0;
                text(b'S', format!("{position} {length} {going}"))?;
            }
            Said::Ended => text(b'E', String::new())?,
            Said::Failed(failure) => {
                let why = FAILURES.iter().find(|(_, f)| f == failure).unwrap().0;
                text(b'X', why.into())?;
            }
        }
        to.flush()
    }

    /// The next message, or nothing once the player has gone or says what no
    /// player says.
    pub fn read(from: &mut impl Read) -> Option<Said> {
        let mut head = [0; 5];
        from.read_exact(&mut head).ok()?;
        let number = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let length = number(&head[1..]);
        if head[0] == b'F' {
            let mut size = [0; 8];
            from.read_exact(&mut size).ok()?;
            let (width, height) = (number(&size), number(&size[4..]));
            let sides = 1..=MAX_SIDE;
            if !sides.contains(&width)
                || !sides.contains(&height)
                || length != width * height * 4 + 8
            {
                return None;
            }
            let mut pixels = vec![0; (length - 8) as usize];
            from.read_exact(&mut pixels).ok()?;
            return Some(Said::Frame(width, height, pixels));
        }
        if length > 200 {
            return None;
        }
        let mut text = vec![0; length as usize];
        from.read_exact(&mut text).ok()?;
        let text = String::from_utf8(text).ok()?;
        match head[0] {
            b'E' => Some(Said::Ended),
            b'X' => {
                let why = FAILURES.iter().find(|(name, _)| *name == text)?.1;
                Some(Said::Failed(why))
            }
            b'S' => {
                let mut words = text.split(' ');
                let (position, length) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
                let going = words.next()?;
                let going = GOING.iter().find(|(name, _)| *name == going)?.1;
                Some(Said::At(position, length, going))
            }
            _ => None,
        }
    }
}

/// What the window asks for, a line each.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ask {
    Play,
    Pause,
    /// To this many milliseconds.
    Seek(u64),
    Mute(bool),
}

impl Ask {
    pub fn line(self) -> String {
        match self {
            Ask::Play => "play\n".into(),
            Ask::Pause => "pause\n".into(),
            Ask::Seek(to) => format!("seek {to}\n"),
            Ask::Mute(on) => format!("mute {on}\n"),
        }
    }

    fn read(line: &str) -> Option<Ask> {
        match line.trim().split_once(' ') {
            None if line.trim() == "play" => Some(Ask::Play),
            None if line.trim() == "pause" => Some(Ask::Pause),
            Some(("seek", to)) => to.parse().ok().map(Ask::Seek),
            Some(("mute", on)) => on.parse().ok().map(Ask::Mute),
            _ => None,
        }
    }
}

/// The process's whole work, if it was started for this.
pub fn run(args: &[String]) {
    if args.get(1).map(String::as_str) != Some(ARGUMENT) {
        return;
    }
    let done = match args.get(2..).unwrap_or_default() {
        [what] if what == CHECK => Gst::load().is_some_and(|gst| gst.can_play()),
        [height, url] => match height.parse() {
            Ok(height) => {
                let out = &mut std::io::stdout().lock();
                let last = match play(url, height, out) {
                    Ok(()) => Said::Ended,
                    Err(failure) => Said::Failed(failure),
                };
                last.write(out).is_ok()
            }
            Err(_) => false,
        },
        _ => false,
    };
    end(if done { 0 } else { 1 })
}

/// End the process at once: GStreamer's threads may still run, and the
/// libraries' own ends would pull the ground from under them.
fn end(status: c_int) -> ! {
    // Safety: it only ends the process.
    unsafe { libc::_exit(status) }
}

type Pointer = *mut c_void;

/// GStreamer's own functions, as far as they are used here.
struct Gst {
    init_check: unsafe extern "C" fn(Pointer, Pointer, Pointer) -> c_int,
    factory_find: unsafe extern "C" fn(*const c_char) -> Pointer,
    factory_make: unsafe extern "C" fn(*const c_char, *const c_char) -> Pointer,
    factories: unsafe extern "C" fn(u64, u32) -> *mut glib::ffi::GList,
    factories_filter:
        unsafe extern "C" fn(*mut glib::ffi::GList, Pointer, c_int, c_int) -> *mut glib::ffi::GList,
    factories_free: unsafe extern "C" fn(*mut glib::ffi::GList),
    caps_from_string: unsafe extern "C" fn(*const c_char) -> Pointer,
    parse_bin: unsafe extern "C" fn(*const c_char, c_int, Pointer) -> Pointer,
    bin_get: unsafe extern "C" fn(Pointer, *const c_char) -> Pointer,
    set_arg: unsafe extern "C" fn(Pointer, *const c_char, *const c_char),
    set_state: unsafe extern "C" fn(Pointer, c_int) -> c_int,
    get_bus: unsafe extern "C" fn(Pointer) -> Pointer,
    bus_pop: unsafe extern "C" fn(Pointer) -> *mut Message,
    parse_error: unsafe extern "C" fn(*mut Message, *mut *mut glib::ffi::GError, *mut *mut c_char),
    parse_warning:
        unsafe extern "C" fn(*mut Message, *mut *mut glib::ffi::GError, *mut *mut c_char),
    parse_buffering: unsafe extern "C" fn(*mut Message, *mut c_int),
    position: unsafe extern "C" fn(Pointer, c_int, *mut i64) -> c_int,
    duration: unsafe extern "C" fn(Pointer, c_int, *mut i64) -> c_int,
    seek: unsafe extern "C" fn(Pointer, c_int, c_int, i64) -> c_int,
    unref: unsafe extern "C" fn(Pointer),
    sample_buffer: unsafe extern "C" fn(Pointer) -> Pointer,
    sample_caps: unsafe extern "C" fn(Pointer) -> Pointer,
    caps_structure: unsafe extern "C" fn(Pointer, u32) -> Pointer,
    structure_int: unsafe extern "C" fn(Pointer, *const c_char, *mut c_int) -> c_int,
    buffer_size: unsafe extern "C" fn(Pointer) -> usize,
    buffer_extract: unsafe extern "C" fn(Pointer, usize, Pointer, usize) -> usize,
}

/// The start of a GstMessage: a GstMiniObject, whose layout is part of
/// GStreamer 1's ABI, and then the kind of message.
#[repr(C)]
struct Message {
    kind_of_object: usize,
    count: c_int,
    lock: c_int,
    flags: u32,
    functions: [Pointer; 3],
    private: u32,
    data: Pointer,
    kind: u32,
}

const EOS: u32 = 1;
const ERROR: u32 = 1 << 1;
const WARNING: u32 = 1 << 2;
const BUFFERING: u32 = 1 << 5;
/// Codes of GStreamer's core and stream errors.
const MISSING_PLUGIN: c_int = 12;
const CODEC_NOT_FOUND: c_int = 6;
const NULL: c_int = 1;
const PAUSED: c_int = 3;
const PLAYING: c_int = 4;
const TIME: c_int = 3;
/// FLUSH and ACCURATE: to the picture asked for, not the one before it that is
/// whole.
const SEEK: c_int = 1 | 2;
const MILLISECOND: i64 = 1_000_000;

const DECODER: u64 = 1;
const MARGINAL: u32 = 64;
const SINK: c_int = 2;

impl Gst {
    fn load() -> Option<Gst> {
        /// # Safety
        /// `F` is the type of the function of this name.
        unsafe fn function<F>(library: Pointer, name: &CStr) -> Option<F> {
            const { assert!(size_of::<F>() == size_of::<Pointer>()) };
            let address = libc::dlsym(library, name.as_ptr());
            (!address.is_null()).then(|| std::mem::transmute_copy(&address))
        }
        // Safety: the declarations above are those of GStreamer 1's headers,
        // and the library stays loaded.
        let gst = unsafe {
            let library = libc::dlopen(c"libgstreamer-1.0.so.0".as_ptr(), libc::RTLD_LAZY);
            if library.is_null() {
                return None;
            }
            Gst {
                init_check: function(library, c"gst_init_check")?,
                factory_find: function(library, c"gst_element_factory_find")?,
                factory_make: function(library, c"gst_element_factory_make")?,
                factories: function(library, c"gst_element_factory_list_get_elements")?,
                factories_filter: function(library, c"gst_element_factory_list_filter")?,
                factories_free: function(library, c"gst_plugin_feature_list_free")?,
                caps_from_string: function(library, c"gst_caps_from_string")?,
                parse_bin: function(library, c"gst_parse_bin_from_description")?,
                bin_get: function(library, c"gst_bin_get_by_name")?,
                set_arg: function(library, c"gst_util_set_object_arg")?,
                set_state: function(library, c"gst_element_set_state")?,
                get_bus: function(library, c"gst_element_get_bus")?,
                bus_pop: function(library, c"gst_bus_pop")?,
                parse_error: function(library, c"gst_message_parse_error")?,
                parse_warning: function(library, c"gst_message_parse_warning")?,
                parse_buffering: function(library, c"gst_message_parse_buffering")?,
                position: function(library, c"gst_element_query_position")?,
                duration: function(library, c"gst_element_query_duration")?,
                seek: function(library, c"gst_element_seek_simple")?,
                unref: function(library, c"gst_mini_object_unref")?,
                sample_buffer: function(library, c"gst_sample_get_buffer")?,
                sample_caps: function(library, c"gst_sample_get_caps")?,
                caps_structure: function(library, c"gst_caps_get_structure")?,
                structure_int: function(library, c"gst_structure_get_int")?,
                buffer_size: function(library, c"gst_buffer_get_size")?,
                buffer_extract: function(library, c"gst_buffer_extract")?,
            }
        };
        // Safety: it takes null for the arguments and the error.
        let ready =
            unsafe { (gst.init_check)(null_mut(), null_mut(), null_mut()) } != glib::ffi::GFALSE;
        ready.then_some(gst)
    }

    fn has(&self, element: &CStr) -> bool {
        // Safety: a factory that is found is a new reference to an object.
        unsafe {
            let factory = (self.factory_find)(element.as_ptr());
            if factory.is_null() {
                return false;
            }
            glib::gobject_ffi::g_object_unref(factory.cast());
            true
        }
    }

    fn decodes(&self, format: &CStr) -> bool {
        // Safety: both lists and the caps are ours to free.
        unsafe {
            let all = (self.factories)(DECODER, MARGINAL);
            let caps = (self.caps_from_string)(format.as_ptr());
            let some = (self.factories_filter)(all, caps, SINK, glib::ffi::GFALSE);
            let found = !some.is_null();
            (self.factories_free)(some);
            (self.factories_free)(all);
            (self.unref)(caps);
            found
        }
    }

    /// Whether what a trailer needs is installed. That a decoder then works is
    /// only seen when it plays.
    fn can_play(&self) -> bool {
        let video = self.decodes(c"video/x-h264, stream-format=(string)avc")
            || self.has(c"h264parse") && self.decodes(c"video/x-h264");
        let all = [
            c"playbin3",
            c"appsink",
            c"videoconvert",
            c"videoscale",
            c"autoaudiosink",
            c"souphttpsrc",
            c"qtdemux",
        ];
        video
            && self.decodes(c"audio/mpeg, mpegversion=(int)4")
            && all.into_iter().all(|element| self.has(element))
            && (self.has(c"dashdemux2") || self.has(c"dashdemux"))
    }
}

fn null_mut() -> Pointer {
    std::ptr::null_mut()
}

/// A trailer that plays, and stops with this.
struct Player {
    gst: Gst,
    pipeline: glib::Object,
    sink: glib::Object,
    bus: glib::Object,
    playing: Option<bool>,
    /// Since when a decoder is missed that was there to be found.
    missed: Cell<Option<Instant>>,
}

impl Drop for Player {
    fn drop(&mut self) {
        // Safety: the element is there.
        unsafe { (self.gst.set_state)(self.element(), NULL) };
    }
}

impl Player {
    fn new(uri: &str) -> Option<Player> {
        let gst = Gst::load()?;
        if !gst.can_play() {
            return None;
        }
        glib::set_application_name("Ferestre");
        stay_with_the_store();
        // Safety: each is checked for null; new elements are floating, which
        // `from_glib_none` takes over, and the other two are ours.
        let (pipeline, sink, bus) = unsafe {
            let object = |pointer: Pointer| -> Option<glib::Object> {
                (!pointer.is_null())
                    .then(|| from_glib_none(pointer.cast::<glib::gobject_ffi::GObject>()))
            };
            let owned = |pointer: Pointer| -> Option<glib::Object> {
                (!pointer.is_null())
                    .then(|| from_glib_full(pointer.cast::<glib::gobject_ffi::GObject>()))
            };
            let pipeline = object((gst.factory_make)(c"playbin3".as_ptr(), std::ptr::null()))?;
            let output = object((gst.parse_bin)(
                c"videoconvert ! videoscale \
                  ! video/x-raw,format=BGRA,pixel-aspect-ratio=1/1 \
                  ! appsink name=sink max-buffers=2 drop=true"
                    .as_ptr(),
                glib::ffi::GTRUE,
                null_mut(),
            ))?;
            let sink = owned((gst.bin_get)(output.as_ptr().cast(), c"sink".as_ptr()))?;
            pipeline.set_property("video-sink", &output);
            // Without the subtitles, which it would draw in all of them.
            (gst.set_arg)(
                pipeline.as_ptr().cast(),
                c"flags".as_ptr(),
                c"video+audio+soft-volume".as_ptr(),
            );
            let bus = owned((gst.get_bus)(pipeline.as_ptr().cast()))?;
            (pipeline, sink, bus)
        };
        pipeline.set_property("uri", uri);
        // Not from the smallest size up: the sizes too large are gone already.
        pipeline.connect("element-setup", false, |values| {
            let element: glib::Object = values.get(1)?.get().ok()?;
            let has = |name: &str, kind| {
                element
                    .find_property(name)
                    .is_some_and(|property| property.value_type() == kind)
            };
            if has("start-bitrate", u32::static_type()) {
                element.set_property("start-bitrate", 6_000_000_u32);
            }
            // Each thread of the decoder keeps a picture back, and memory.
            if has("max-threads", i32::static_type()) {
                element.set_property("max-threads", 4_i32);
            }
            None
        });
        Some(Player {
            gst,
            pipeline,
            sink,
            bus,
            playing: None,
            missed: Cell::new(None),
        })
    }

    fn element(&self) -> Pointer {
        self.pipeline.as_ptr().cast()
    }

    fn set_playing(&mut self, on: bool) {
        if self.playing != Some(on) {
            self.playing = Some(on);
            // Safety: the element is there. What goes wrong is on the bus.
            unsafe { (self.gst.set_state)(self.element(), if on { PLAYING } else { PAUSED }) };
        }
    }

    /// Position and length in milliseconds.
    fn at(&self) -> (Option<u64>, u64) {
        let ask = |query: unsafe extern "C" fn(Pointer, c_int, *mut i64) -> c_int| {
            let mut value = -1;
            // Safety: the element is there.
            let known = unsafe { query(self.element(), TIME, &mut value) } != glib::ffi::GFALSE;
            (known && value >= 0).then_some((value / MILLISECOND) as u64)
        };
        (
            ask(self.gst.position),
            ask(self.gst.duration).unwrap_or_default(),
        )
    }

    fn seek(&self, to: u64) {
        let to = i64::try_from(to).unwrap_or(0).saturating_mul(MILLISECOND);
        // Safety: the element is there.
        unsafe { (self.gst.seek)(self.element(), TIME, SEEK, to) };
    }

    /// The next picture, if one comes soon.
    fn frame(&self) -> Option<Said> {
        let signal = if self.playing == Some(true) {
            "try-pull-sample"
        } else {
            "try-pull-preroll"
        };
        let wait = 30 * MILLISECOND as u64;
        let sample = self
            .sink
            .emit_by_name_with_values(signal, &[wait.to_value()])?;
        // Safety: the value holds a GstSample or nothing, and lives until the
        // end; its caps have one structure once they are fixed.
        unsafe {
            let sample = glib::gobject_ffi::g_value_get_boxed(sample.to_glib_none().0);
            if sample.is_null() {
                return None;
            }
            let caps = (self.gst.sample_caps)(sample);
            let buffer = (self.gst.sample_buffer)(sample);
            if caps.is_null() || buffer.is_null() {
                return None;
            }
            let structure = (self.gst.caps_structure)(caps, 0);
            let side = |name: &CStr| {
                let mut value = 0;
                (self.gst.structure_int)(structure, name.as_ptr(), &mut value);
                u32::try_from(value)
                    .ok()
                    .filter(|v| (1..=MAX_SIDE).contains(v))
            };
            let (width, height) = (side(c"width")?, side(c"height")?);
            let mut pixels = vec![0_u8; (width * height * 4) as usize];
            if (self.gst.buffer_size)(buffer) != pixels.len() {
                return None;
            }
            let got =
                (self.gst.buffer_extract)(buffer, 0, pixels.as_mut_ptr().cast(), pixels.len());
            (got == pixels.len()).then_some(Said::Frame(width, height, pixels))
        }
    }

    /// Whether it has ended, and how full its buffer is if that is news.
    fn news(&self) -> Result<(bool, Option<i32>), Failure> {
        let (mut ended, mut full) = (false, None);
        loop {
            // Safety: a message is ours until it is unreferenced, and is read
            // for what its kind says it is.
            unsafe {
                let message = (self.gst.bus_pop)(self.bus.as_ptr().cast());
                if message.is_null() {
                    return Ok((ended, full));
                }
                let mut failure = None;
                match (*message).kind {
                    EOS => ended = true,
                    BUFFERING => {
                        let mut percent = 0;
                        (self.gst.parse_buffering)(message, &mut percent);
                        full = Some(percent);
                    }
                    WARNING => {
                        let mut error = std::ptr::null_mut();
                        (self.gst.parse_warning)(message, &mut error, std::ptr::null_mut());
                        let error: glib::Error = from_glib_full(error);
                        eprintln!("!! trailer: {error}");
                        if missing_plugin(&error) && self.missed.get().is_none() {
                            self.missed.set(Some(Instant::now()));
                        }
                    }
                    ERROR => {
                        let mut error = std::ptr::null_mut();
                        (self.gst.parse_error)(message, &mut error, std::ptr::null_mut());
                        let error: glib::Error = from_glib_full(error);
                        eprintln!("!! trailer: {error}");
                        // Of the four, the only one about files and servers.
                        failure = Some(if of_domain(&error, c"gst-resource-error-quark") {
                            Failure::Unreachable
                        } else if missing_plugin(&error) || self.missed.get().is_some() {
                            Failure::Undecoded
                        } else {
                            Failure::Unable
                        });
                    }
                    _ => {}
                }
                (self.gst.unref)(message.cast());
                if let Some(failure) = failure {
                    return Err(failure);
                }
            }
        }
    }
}

fn of_domain(error: &glib::Error, name: &CStr) -> bool {
    // Safety: it only looks the name up.
    error.domain().into_glib() == unsafe { glib::ffi::g_quark_try_string(name.as_ptr()) }
}

/// What GStreamer says when no decoder that it has does the work.
fn missing_plugin(error: &glib::Error) -> bool {
    // Safety: the error is there for the call.
    let code = unsafe { (*error.as_ptr()).code };
    of_domain(error, c"gst-core-error-quark") && code == MISSING_PLUGIN
        || of_domain(error, c"gst-stream-error-quark") && code == CODEC_NOT_FOUND
}

/// No server sends the player on to another one: libsoup, which fetches for
/// GStreamer, does not see where an answer points.
fn stay_with_the_store() {
    type Headers = unsafe extern "C" fn(Pointer) -> Pointer;
    type Remove = unsafe extern "C" fn(Pointer, *const c_char);
    unsafe extern "C" fn answered(
        _: *mut glib::gobject_ffi::GSignalInvocationHint,
        _: c_uint,
        values: *const glib::gobject_ffi::GValue,
        functions: glib::ffi::gpointer,
    ) -> glib::ffi::gboolean {
        let (headers, remove) = *functions.cast::<(Headers, Remove)>();
        let headers = headers(glib::gobject_ffi::g_value_get_object(values).cast());
        if !headers.is_null() {
            remove(headers, c"Location".as_ptr());
        }
        glib::ffi::GTRUE
    }
    // Safety: the functions are those of libsoup 3's headers, the library and
    // the two stay for as long as the process does, and the first value of a
    // signal is what sent it.
    unsafe {
        let library = libc::dlopen(c"libsoup-3.0.so.0".as_ptr(), libc::RTLD_LAZY);
        if library.is_null() {
            return;
        }
        let find = |name: &CStr| libc::dlsym(library, name.as_ptr());
        let (kind, headers, remove) = (
            find(c"soup_message_get_type"),
            find(c"soup_message_get_response_headers"),
            find(c"soup_message_headers_remove"),
        );
        if kind.is_null() || headers.is_null() || remove.is_null() {
            return;
        }
        type Kind = unsafe extern "C" fn() -> glib::ffi::GType;
        let kind = std::mem::transmute::<Pointer, Kind>(kind);
        let functions = (
            std::mem::transmute::<Pointer, Headers>(headers),
            std::mem::transmute::<Pointer, Remove>(remove),
        );
        glib::gobject_ffi::g_type_class_ref(kind());
        glib::gobject_ffi::g_signal_add_emission_hook(
            glib::gobject_ffi::g_signal_lookup(c"got-headers".as_ptr(), kind()),
            0,
            Some(answered),
            Box::into_raw(Box::new(functions)).cast(),
            None,
        );
    }
}

fn play(url: &str, height: u32, out: &mut impl Write) -> Result<(), Failure> {
    let (send, asked) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if Ask::read(&line).is_some_and(|ask| send.send(ask).is_err()) {
                break;
            }
        }
        // The window has let go, or is no more.
        end(0);
    });
    let uri = trailers::playable(url, height).map_err(|error| {
        eprintln!("!! trailer: {error:#}");
        Failure::Unreachable
    })?;
    let mut player = Player::new(&uri).ok_or(Failure::Undecoded)?;
    let mut wanted = true;
    let mut filling = true;
    let mut silent = true;
    let mut shown = None;
    // Where it was sent, until a picture from there comes.
    let mut sent = None;
    let mut told = None;
    let mut last = (Instant::now(), 0);
    player.set_playing(false);
    loop {
        for ask in asked.try_iter() {
            match ask {
                Ask::Play => wanted = true,
                Ask::Pause => wanted = false,
                Ask::Seek(to) => sent = Some((to, false)),
                Ask::Mute(on) => player.pipeline.set_property("mute", on),
            }
            last.0 = Instant::now();
        }
        // Only the last of several, once there is something to seek in.
        let (position, length) = player.at();
        if let Some((to, done @ false)) = &mut sent {
            if length > 0 {
                player.seek(*to);
                *done = true;
            }
        }
        let (ended, full) = player.news()?;
        // Without the sound alone it goes on.
        let missed = player.missed.get().is_some_and(|at| at.elapsed() > UNSEEN);
        if shown.is_none() && missed {
            return Err(Failure::Undecoded);
        }
        silent &= full.is_none();
        if ended {
            return Ok(());
        }
        match full {
            // One that has a picture and says nothing of a buffer has none.
            None if silent && shown.is_some_and(|at: Instant| at.elapsed() > UNSAID) => {
                filling = false
            }
            Some(percent) if percent >= FULL => filling = false,
            Some(percent) if percent <= EMPTY => filling = true,
            _ => {}
        }
        player.set_playing(wanted && !filling);
        if let Some(frame) = player.frame() {
            if sent.is_some_and(|(_, done)| done) {
                sent = None;
            }
            shown.get_or_insert_with(Instant::now);
            frame.write(out).map_err(|_| Failure::Unreachable)?;
        }
        // A decoder may keep the last pictures until it hears that no more come,
        // and playbin does not tell it while it waits for one: that is the end.
        if sent.is_some_and(|(to, done)| done && to + LAST >= length) && last.0.elapsed() > UNSEEN {
            return Ok(());
        }
        let position = sent.map(|(to, _)| to).or(position).unwrap_or(last.1);
        if !wanted || position != last.1 {
            last = (Instant::now(), position);
        }
        let going = match last.0.elapsed() {
            _ if !wanted => Going::Paused,
            long if long > STUCK => return Err(Failure::Unreachable),
            long if long > SLOW => Going::Slow,
            _ if filling || sent.is_some() => Going::Loading,
            _ => Going::Playing,
        };
        // Four times a second is enough for a clock.
        let now = (position / 250, length, going);
        if told != Some(now) {
            told = Some(now);
            Said::At(position, length, going)
                .write(out)
                .map_err(|_| Failure::Unreachable)?;
        }
    }
}

/// How full the buffer is, of a hundred, to go on, and to wait for more: a
/// start is not held up until all of it is there.
const FULL: i32 = 40;
const EMPTY: i32 = 5;
const UNSAID: Duration = Duration::from_secs(1);
/// The last milliseconds of a trailer, and how long a picture may take there or
/// once a decoder is missed.
const LAST: u64 = 3_000;
const UNSEEN: Duration = Duration::from_secs(3);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_player_says_is_read_back() {
        let all = [
            Said::Frame(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]),
            Said::At(1500, 72_000, Going::Slow),
            Said::Failed(Failure::Undecoded),
            Said::Failed(Failure::Unable),
            Said::Failed(Failure::Unreachable),
            Said::Ended,
        ];
        let mut bytes = Vec::new();
        for said in &all {
            said.write(&mut bytes).unwrap();
        }
        let mut from = bytes.as_slice();
        for said in all {
            assert_eq!(Said::read(&mut from), Some(said));
        }
        assert_eq!(Said::read(&mut from), None, "it has gone");
    }

    #[test]
    fn a_player_out_of_its_mind_is_not_followed() {
        let frame = |length: u32, width: u32, height: u32| {
            let mut bytes = vec![b'F'];
            for number in [length, width, height] {
                bytes.extend(number.to_le_bytes());
            }
            bytes.resize(100, 0);
            bytes
        };
        for bytes in [
            frame(16, 2, 2),
            frame(u32::MAX, 65_536, 65_536),
            frame(8, 0, 0),
            b"S\xff\xff\xff\xff".to_vec(),
            b"S\x03\0\0\0a b".to_vec(),
            b"X\x02\0\0\0no".to_vec(),
            b"?\0\0\0\0".to_vec(),
        ] {
            assert_eq!(Said::read(&mut bytes.as_slice()), None, "{bytes:?}");
        }
    }

    #[test]
    fn what_the_window_asks_is_read_back() {
        for ask in [Ask::Play, Ask::Pause, Ask::Seek(12_345), Ask::Mute(true)] {
            assert_eq!(Ask::read(&ask.line()), Some(ask));
        }
        assert_eq!(Ask::read("seek -1"), None);
        assert_eq!(Ask::read("exit"), None);
    }
}
