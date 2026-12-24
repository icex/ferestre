//! The only way from the microphone to a page.
//!
//! The pages' processes are sandboxed, and each page's see one sound server
//! socket: that page's own, which is here. What they say goes to the real
//! server and back unchanged, but every sample recorded for a page is replaced
//! by silence, unless the gate is open for that one. So it holds from a
//! stream's first sample on, whatever the page does, and whether or not the
//! sound server answers or remembers a mute.
//!
//! PulseAudio's protocol is a sequence of frames: five numbers (length,
//! channel, two for an offset, flags) and that many bytes. Commands are on a
//! channel of their own. All other frames that come from the server are
//! recorded sound.

use std::io::{self, Error, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const COMMANDS: u32 = u32::MAX;
/// PulseAudio's own limit is the same.
const LONGEST: usize = 16 * 1024 * 1024;
/// Set for sound in shared memory, which could not be silenced here.
const SHARED: u32 = 0xff00_0000;
const AUTH: u32 = 8;
/// Sound that came this recently means that a stream is still recording.
const RECENT: Duration = Duration::from_millis(700);
/// How often the window says that it runs, and for how long the gate stays
/// open without that.
pub const BEAT: Duration = Duration::from_millis(250);
const LIFE: Duration = Duration::from_millis(1500);

/// What the pages' processes get in their environment, and what was there
/// before: a browser started from here must not get it.
static ENVIRONMENT: OnceLock<Vec<(&str, Option<String>)>> = OnceLock::new();
static SERVER: OnceLock<PathBuf> = OnceLock::new();
static MARK: OnceLock<String> = OnceLock::new();

/// On the entry of each of our clients in the sound server. A process in a
/// sandbox knows only the number it has there, so that cannot tell whose it is.
/// The mark is followed by a dash and the page's number.
pub const MARK_NAME: &str = "ferestre.chat";
/// In place of the number in what the pages are given, which is the same for
/// all of them.
const NO_NUMBER: char = 'x';

pub fn mark() -> Option<&'static str> {
    MARK.get().map(String::as_str)
}

/// The real server's socket, once there is a gate.
pub fn server() -> Option<&'static Path> {
    SERVER.get().map(PathBuf::as_path)
}

/// The variables that were changed for the pages, as they were before.
pub fn environment_before() -> &'static [(&'static str, Option<String>)] {
    ENVIRONMENT.get().map_or(&[], Vec::as_slice)
}

/// The socket of the page with this name, once there is a gate. The page's
/// sandbox has to have this one and none of the others.
pub fn socket(name: &str) -> Option<PathBuf> {
    server().and_then(|_| Some(directory(std::process::id())?.join(name)))
}

/// Where the window with this process number has its sockets. Its parent
/// removes them, so that a crash leaves nothing.
pub fn directory(process: u32) -> Option<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").filter(|base| !base.is_empty())?;
    Some(PathBuf::from(base).join(format!("ferestre-chat-{process}")))
}

/// As libpulse finds it, but for its configuration files.
fn find_server(variable: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let variable = |name| variable(name).filter(|value| !value.is_empty());
    if let Some(servers) = variable("PULSE_SERVER") {
        return servers.split_whitespace().find_map(|server| {
            // One can be meant for one machine only: `{id}unix:/path`.
            let server = server.rsplit_once('}').map_or(server, |(_, server)| server);
            let path = server.strip_prefix("unix:").unwrap_or(server);
            path.starts_with('/').then(|| path.into())
        });
    }
    if let Some(directory) = variable("PULSE_RUNTIME_PATH") {
        return Some(Path::new(&directory).join("native"));
    }
    Some(Path::new(&variable("XDG_RUNTIME_DIR")?).join("pulse/native"))
}

pub struct Gate {
    /// The page that may hear, counted from one, and 0 for none. As it is a
    /// single number, there are never two.
    open: AtomicUsize,
    /// When the window last said that it runs, in milliseconds.
    alive: AtomicU64,
    began: Instant,
    /// For each page, when sound recorded for it last came by, in
    /// milliseconds, and 0 for never.
    last: Vec<AtomicU64>,
}

impl Gate {
    pub fn new(pages: usize) -> Self {
        Gate {
            open: AtomicUsize::new(0),
            alive: AtomicU64::new(0),
            began: Instant::now(),
            last: (0..pages).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    pub fn pages(&self) -> usize {
        self.last.len()
    }

    /// Lets sound through to this page only, or to none.
    pub fn open_for(&self, page: Option<usize>) {
        self.beat();
        self.open
            .store(page.map_or(0, |page| page + 1), Ordering::SeqCst);
    }

    /// From the window's main loop, every [`BEAT`]. Mute, a lock and Hang up
    /// all need that loop, so nobody is heard while it hangs. True if it did.
    pub fn beat(&self) -> bool {
        let before = self.alive.swap(self.now(), Ordering::SeqCst);
        !self.is_recent(before, LIFE)
    }

    pub fn is_open(&self, page: usize) -> bool {
        self.open.load(Ordering::SeqCst) == page + 1
            && self.is_recent(self.alive.load(Ordering::SeqCst), LIFE)
    }

    fn is_recent(&self, at: u64, within: Duration) -> bool {
        self.now().saturating_sub(at) < within.as_millis() as u64
    }

    /// Whether this page is recording, silence included.
    pub fn is_recording(&self, page: usize) -> bool {
        let last = self.last[page].load(Ordering::SeqCst);
        last != 0 && self.is_recent(last, RECENT)
    }

    fn now(&self) -> u64 {
        self.began.elapsed().as_millis() as u64 + 1
    }

    /// Puts the gate between the sound server and every process started from
    /// here on, with a socket for each page. `heard` is called when a recording
    /// starts. Call it before there are other threads, as it changes the
    /// environment.
    pub fn install(
        self: &Arc<Self>,
        names: &[&str],
        heard: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<()> {
        assert!(names.len() == self.pages() && names.len() < 10);
        let variable = |name: &str| std::env::var(name).ok();
        let server = find_server(variable)
            .ok_or_else(|| Error::other("no PulseAudio socket is known to it"))?;
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let mark: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let given = format!("{MARK_NAME}={mark}-{NO_NUMBER}");
        let _ = MARK.set(mark);
        let directory =
            directory(std::process::id()).ok_or_else(|| Error::other("no XDG_RUNTIME_DIR"))?;
        // One with our own number is from a process that is long gone.
        let _ = std::fs::remove_dir_all(&directory);
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
            .create(&directory)?;
        let heard = Arc::new(heard);
        let mut servers = Vec::new();
        for (page, name) in names.iter().enumerate() {
            let socket = directory.join(name);
            let listener = UnixListener::bind(&socket)?;
            self.listen(page, listener, server.clone(), heard.clone());
            servers.push(format!("unix:{}", socket.display()));
        }

        let with = |name: &str, more: String, between: &str| match variable(name) {
            Some(before) if !before.is_empty() => format!("{before}{between}{more}"),
            _ => more,
        };
        let changed = [
            // The library takes the first one that is there, and in a page's
            // sandbox that is its own. WebKit itself puts a socket in every
            // sandbox if it is the only one here.
            ("PULSE_SERVER", servers.join(" ")),
            ("PULSE_PROP", with("PULSE_PROP", given, " ")),
            // The sandbox leaves the sound cards themselves open.
            (
                "GST_PLUGIN_FEATURE_RANK",
                with(
                    "GST_PLUGIN_FEATURE_RANK",
                    "alsasrc:NONE,alsadeviceprovider:NONE,pipewiresrc:NONE,\
                     pipewiredeviceprovider:NONE"
                        .into(),
                    ",",
                ),
            ),
        ];
        let _ = SERVER.set(server);
        let _ = ENVIRONMENT.set(
            changed
                .iter()
                .map(|(name, _)| (*name, variable(name)))
                .collect(),
        );
        for (name, value) in changed {
            std::env::set_var(name, value);
        }
        Ok(())
    }

    fn listen(
        self: &Arc<Self>,
        page: usize,
        socket: UnixListener,
        server: PathBuf,
        heard: Arc<impl Fn() + Send + Sync + 'static>,
    ) {
        let gate = self.clone();
        std::thread::spawn(move || {
            for client in socket.incoming() {
                let Ok(client) = client else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                // Without a server the page's end closes, as if there was none.
                let Ok(server) = UnixStream::connect(&server) else {
                    continue;
                };
                let _ = gate.connect(page, client, server, heard.clone());
            }
        });
    }

    fn connect(
        self: &Arc<Self>,
        page: usize,
        client: UnixStream,
        server: UnixStream,
        heard: Arc<impl Fn() + Send + Sync + 'static>,
    ) -> io::Result<()> {
        let (from_client, to_server) = (client.try_clone()?, server.try_clone()?);
        std::thread::spawn(move || {
            pass(&from_client, &to_server, |frame| {
                if frame.channel == COMMANDS {
                    without_shared_memory(frame.data);
                    if let Some(mark) = mark() {
                        number_mark(frame.data, mark, page);
                    }
                }
            });
        });
        let gate = self.clone();
        std::thread::spawn(move || {
            pass(&server, &client, |frame| {
                if frame.channel == COMMANDS {
                    return;
                }
                if !gate.is_recording(page) {
                    heard();
                }
                gate.last[page].store(gate.now(), Ordering::SeqCst);
                if !gate.is_open(page) {
                    frame.data.fill(0);
                }
            });
        });
        Ok(())
    }
}

struct Frame<'a> {
    channel: u32,
    data: &'a mut [u8],
}

/// Hands frames on until either end closes, or says something that cannot be
/// followed. Then both are closed.
fn pass(from: &UnixStream, to: &UnixStream, mind: impl Fn(Frame)) {
    let _ = pass_all(from, to, mind);
    let _ = from.shutdown(Shutdown::Both);
    let _ = to.shutdown(Shutdown::Both);
}

fn pass_all(mut from: impl Read, mut to: impl Write, mind: impl Fn(Frame)) -> io::Result<()> {
    let mut frame = vec![0; 20];
    loop {
        frame.resize(20, 0);
        from.read_exact(&mut frame)?;
        let number =
            |at: usize| u32::from_be_bytes(frame[at * 4..at * 4 + 4].try_into().expect("four"));
        let (length, channel, flags) = (number(0) as usize, number(1), number(4));
        if length > LONGEST || flags & SHARED != 0 {
            return Err(Error::other("a frame that cannot be followed"));
        }
        frame.resize(20 + length, 0);
        from.read_exact(&mut frame[20..])?;
        mind(Frame {
            channel,
            data: &mut frame[20..],
        });
        to.write_all(&frame)?;
    }
}

/// The page's first command has the version it speaks, and in its upper bits
/// whether it can share memory. The server only does that if both can.
fn without_shared_memory(command: &mut [u8]) {
    let number = |at: usize| {
        let bytes = command.get(at + 1..at + 5)?;
        (command[at] == b'L').then(|| u32::from_be_bytes(bytes.try_into().expect("four")))
    };
    // The command, its number, the version.
    if let (Some(AUTH), Some(_), Some(version)) = (number(0), number(5), number(10)) {
        command[11..15].copy_from_slice(&(version & 0xffff).to_be_bytes());
    }
}

/// Puts the page's number on our mark, wherever the command has it.
fn number_mark(command: &mut [u8], mark: &str, page: usize) {
    let given = format!("{mark}-{NO_NUMBER}");
    let mut from = 0;
    while let Some(at) = command[from..]
        .windows(given.len())
        .position(|part| part == given.as_bytes())
    {
        from += at + given.len();
        command[from - 1] = b'0' + page as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(channel: u32, flags: u32, data: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        for number in [data.len() as u32, channel, 0, 0, flags] {
            frame.extend(number.to_be_bytes());
        }
        frame.extend(data);
        frame
    }

    fn command(numbers: &[u32]) -> Vec<u8> {
        let tagged = |number: &u32| [&b"L"[..], &number.to_be_bytes()].concat();
        numbers.iter().flat_map(tagged).collect()
    }

    /// A page's end and a server's end with a gate between them.
    fn ends(
        gate: &Arc<Gate>,
        number: usize,
    ) -> (UnixStream, UnixStream, std::sync::mpsc::Receiver<()>) {
        let (page, inner_page) = UnixStream::pair().unwrap();
        let (server, inner_server) = UnixStream::pair().unwrap();
        for end in [&page, &server] {
            end.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        let (tell, heard) = std::sync::mpsc::channel();
        gate.connect(
            number,
            inner_page,
            inner_server,
            Arc::new(move || tell.send(()).unwrap()),
        )
        .unwrap();
        (page, server, heard)
    }

    fn read(mut end: &UnixStream, length: usize) -> Vec<u8> {
        let mut data = vec![0; length];
        end.read_exact(&mut data).unwrap();
        data
    }

    #[test]
    fn silences_what_was_recorded_from_the_first_sample_on() {
        let gate = Arc::new(Gate::new(1));
        let (page, mut server, heard) = ends(&gate, 0);
        let sound = frame(3, 0, &[7; 640]);
        let silence = frame(3, 0, &[0; 640]);
        assert!(!gate.is_recording(0));
        server.write_all(&sound).unwrap();
        assert_eq!(read(&page, sound.len()), silence, "shut to begin with");
        assert!(gate.is_recording(0) && heard.recv().is_ok());
        for (open, arrives) in [(Some(0), &sound), (None, &silence), (Some(0), &sound)] {
            gate.open_for(open);
            server.write_all(&sound).unwrap();
            assert_eq!(&read(&page, sound.len()), arrives);
        }
        assert!(heard.try_recv().is_err(), "said once per recording");
    }

    #[test]
    fn opens_for_one_page_at_a_time() {
        let gate = Arc::new(Gate::new(2));
        let pages = [ends(&gate, 0), ends(&gate, 1)];
        let sound = frame(3, 0, &[7; 640]);
        let silence = frame(3, 0, &[0; 640]);
        for open in [Some(0), Some(1), None, Some(1)] {
            gate.open_for(open);
            for (number, (page, server, _)) in pages.iter().enumerate() {
                let mut server = server;
                server.write_all(&sound).unwrap();
                let arrives = if open == Some(number) {
                    &sound
                } else {
                    &silence
                };
                assert_eq!(&read(page, sound.len()), arrives, "{number}, {open:?}");
            }
        }
        // Each is known to record, or not, by itself.
        let gate = Arc::new(Gate::new(2));
        let (_page, mut server, heard) = ends(&gate, 1);
        server.write_all(&sound).unwrap();
        heard.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(gate.is_recording(1) && !gate.is_recording(0));
    }

    #[test]
    fn a_page_gets_its_number_in_the_sound_server() {
        let mut command = b"a ab-x, ab-y, ab-x".to_vec();
        number_mark(&mut command, "ab", 1);
        assert_eq!(command, b"a ab-1, ab-y, ab-1");
        for short in [&b""[..], b"ab-"] {
            let mut command = short.to_vec();
            number_mark(&mut command, "ab", 1);
            assert_eq!(command, short);
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        let gate = Arc::new(Gate::new(1));
        let (mut page, mut server, _heard) = ends(&gate, 0);
        // The other direction is what the page plays.
        let played = frame(1, 0, &[7; 640]);
        page.write_all(&played).unwrap();
        assert_eq!(read(&server, played.len()), played);
        let answer = frame(COMMANDS, 0, &command(&[2, 1, 35]));
        server.write_all(&answer).unwrap();
        assert_eq!(read(&page, answer.len()), answer);
        assert!(!gate.is_recording(0));
    }

    #[test]
    fn lets_no_sound_by_in_shared_memory() {
        let gate = Arc::new(Gate::new(1));
        let (mut page, mut server, _heard) = ends(&gate, 0);
        let hello = frame(COMMANDS, 0, &command(&[AUTH, 0, 0xc000_0023]));
        page.write_all(&hello).unwrap();
        let plain = frame(COMMANDS, 0, &command(&[AUTH, 0, 0x23]));
        assert_eq!(read(&server, plain.len()), plain);
        // A server that does it all the same is not listened to.
        server.write_all(&frame(3, 0x8000_0000, &[1; 16])).unwrap();
        assert_eq!((&page).read(&mut [0; 64]).unwrap(), 0);
    }

    #[test]
    fn finds_the_server_as_the_library_does() {
        let find = |variables: &[(&str, &str)]| {
            find_server(|name| {
                let found = variables.iter().find(|(known, _)| *known == name)?;
                Some(found.1.to_owned())
            })
        };
        let run = ("XDG_RUNTIME_DIR", "/run/user/1000");
        assert_eq!(find(&[run]), Some("/run/user/1000/pulse/native".into()));
        assert_eq!(
            find(&[run, ("PULSE_RUNTIME_PATH", "/p")]),
            Some("/p/native".into())
        );
        for server in ["unix:/s", "/s", "{4a}unix:/s", "tcp:host unix:/s"] {
            assert_eq!(find(&[run, ("PULSE_SERVER", server)]), Some("/s".into()));
        }
        assert_eq!(find(&[run, ("PULSE_SERVER", "tcp:host")]), None);
        assert_eq!(find(&[]), None);
    }
}
