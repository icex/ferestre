//! The only way from the microphone to a page.
//!
//! The pages' processes are sandboxed and see one sound server socket: the one
//! here. What they say goes to the real server and back unchanged, but while
//! the gate is shut every sample recorded for them is replaced by silence. So
//! it holds from a stream's first sample on, whatever the page does, and
//! whether or not the sound server answers or remembers a mute.
//!
//! PulseAudio's protocol is a sequence of frames: five numbers (length,
//! channel, two for an offset, flags) and that many bytes. Commands are on a
//! channel of their own. All other frames that come from the server are
//! recorded sound.

use std::io::{self, Error, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

/// What the pages' processes get in their environment, and what was there
/// before: a browser started from here must not get it.
static ENVIRONMENT: OnceLock<Vec<(&str, Option<String>)>> = OnceLock::new();
static SERVER: OnceLock<PathBuf> = OnceLock::new();
static MARK: OnceLock<String> = OnceLock::new();

/// On the entry of each of our clients in the sound server. A process in a
/// sandbox knows only the number it has there, so that cannot tell whose it is.
pub const MARK_NAME: &str = "ferestre.chat";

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

/// Where the window with this process number has its socket. Its parent
/// removes it, so that a crash leaves nothing.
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
    shut: AtomicBool,
    began: Instant,
    /// When recorded sound last came by, in milliseconds, and 0 for never.
    last: AtomicU64,
}

impl Default for Gate {
    fn default() -> Self {
        Gate {
            shut: AtomicBool::new(true),
            began: Instant::now(),
            last: AtomicU64::new(0),
        }
    }
}

impl Gate {
    pub fn set_open(&self, open: bool) {
        self.shut.store(!open, Ordering::SeqCst);
    }

    pub fn is_open(&self) -> bool {
        !self.shut.load(Ordering::SeqCst)
    }

    /// Whether a page is recording, silence included.
    pub fn is_recording(&self) -> bool {
        let last = self.last.load(Ordering::SeqCst);
        last != 0 && self.now().saturating_sub(last) < RECENT.as_millis() as u64
    }

    fn now(&self) -> u64 {
        self.began.elapsed().as_millis() as u64 + 1
    }

    /// Puts the gate between the sound server and every process started from
    /// here on. `heard` is called when a recording starts. Call it before
    /// there are other threads, as it changes the environment.
    pub fn install(self: &Arc<Self>, heard: impl Fn() + Send + Sync + 'static) -> io::Result<()> {
        let variable = |name: &str| std::env::var(name).ok();
        let server = find_server(variable)
            .ok_or_else(|| Error::other("no PulseAudio socket is known to it"))?;
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let mark: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let directory =
            directory(std::process::id()).ok_or_else(|| Error::other("no XDG_RUNTIME_DIR"))?;
        // One with our own number is from a process that is long gone.
        let _ = std::fs::remove_dir_all(&directory);
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
            .create(&directory)?;
        let socket = directory.join("pulse");
        self.listen(UnixListener::bind(&socket)?, server.clone(), heard);

        let with = |name: &str, more: String, between: &str| match variable(name) {
            Some(before) if !before.is_empty() => format!("{before}{between}{more}"),
            _ => more,
        };
        let changed = [
            ("PULSE_SERVER", format!("unix:{}", socket.display())),
            (
                "PULSE_PROP",
                with("PULSE_PROP", format!("{MARK_NAME}={mark}"), " "),
            ),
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
        let _ = MARK.set(mark);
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
        socket: UnixListener,
        server: PathBuf,
        heard: impl Fn() + Send + Sync + 'static,
    ) {
        let (gate, heard) = (self.clone(), Arc::new(heard));
        std::thread::spawn(move || {
            for page in socket.incoming() {
                let Ok(page) = page else {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                };
                // Without a server the page's end closes, as if there was none.
                let Ok(server) = UnixStream::connect(&server) else {
                    continue;
                };
                let _ = gate.connect(page, server, heard.clone());
            }
        });
    }

    fn connect(
        self: &Arc<Self>,
        page: UnixStream,
        server: UnixStream,
        heard: Arc<impl Fn() + Send + Sync + 'static>,
    ) -> io::Result<()> {
        let (from_page, to_server) = (page.try_clone()?, server.try_clone()?);
        std::thread::spawn(move || {
            pass(&from_page, &to_server, |frame| {
                if frame.channel == COMMANDS {
                    without_shared_memory(frame.data);
                }
            });
        });
        let gate = self.clone();
        std::thread::spawn(move || {
            pass(&server, &page, |frame| {
                if frame.channel == COMMANDS {
                    return;
                }
                if !gate.is_recording() {
                    heard();
                }
                gate.last.store(gate.now(), Ordering::SeqCst);
                if !gate.is_open() {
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
    fn ends(gate: &Arc<Gate>) -> (UnixStream, UnixStream, std::sync::mpsc::Receiver<()>) {
        let (page, inner_page) = UnixStream::pair().unwrap();
        let (server, inner_server) = UnixStream::pair().unwrap();
        for end in [&page, &server] {
            end.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        let (tell, heard) = std::sync::mpsc::channel();
        gate.connect(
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
        let gate = Arc::new(Gate::default());
        let (page, mut server, heard) = ends(&gate);
        let sound = frame(3, 0, &[7; 640]);
        let silence = frame(3, 0, &[0; 640]);
        assert!(!gate.is_recording());
        server.write_all(&sound).unwrap();
        assert_eq!(read(&page, sound.len()), silence, "shut to begin with");
        assert!(gate.is_recording() && heard.recv().is_ok());
        for (open, arrives) in [(true, &sound), (false, &silence), (true, &sound)] {
            gate.set_open(open);
            server.write_all(&sound).unwrap();
            assert_eq!(&read(&page, sound.len()), arrives);
        }
        assert!(heard.try_recv().is_err(), "said once per recording");
    }

    #[test]
    fn leaves_everything_else_alone() {
        let gate = Arc::new(Gate::default());
        let (mut page, mut server, _heard) = ends(&gate);
        // The other direction is what the page plays.
        let played = frame(1, 0, &[7; 640]);
        page.write_all(&played).unwrap();
        assert_eq!(read(&server, played.len()), played);
        let answer = frame(COMMANDS, 0, &command(&[2, 1, 35]));
        server.write_all(&answer).unwrap();
        assert_eq!(read(&page, answer.len()), answer);
        assert!(!gate.is_recording());
    }

    #[test]
    fn lets_no_sound_by_in_shared_memory() {
        let gate = Arc::new(Gate::default());
        let (mut page, mut server, _heard) = ends(&gate);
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
