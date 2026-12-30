//! The memory of a suspended game that goes to the disk, normal and graphics memory:
//! `ferestre run` moves it there and holds it, and whoever suspends or resumes the
//! game asks for that. It also reads what the system has swapped of it back in.
//!
//! `ferestre run` does it because the kernel lets only an ancestor of a game do
//! it on most systems, and because it is there for as long as the game: a game
//! must not run without its memory, whoever thaws it. If it has died, normal
//! memory comes back by itself, but with graphics memory out the game is ended, as
//! nobody else could bring that back. Only where any program may look into any other
//! does whoever resumes the game take over. See `ferestre-vram`.

use super::cgroup::Cgroup;
use super::place::Place;
use super::{readback, room, Process, Record};
use crate::neural::hardware::{self, Gpu};
use crate::paths::Paths;
use anyhow::{anyhow, bail, ensure, Context, Result};
use ferestre_vram::{memory, Broken, Found, Held, Outcome, Program, Returns};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub use ferestre_vram::Moved;

/// How long to wait for memory that another program is just giving back.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long an answer may take: gigabytes go to the disk or come from there.
pub(super) const ANSWERS_WITHIN: Duration = Duration::from_secs(150);
/// How long to wait for what comes back by itself.
pub(super) const RETURNS_WITHIN: Duration = Duration::from_secs(60);
/// How long until a launch that answers at all has begun to read memory back: it
/// may be busy with the graphics memory.
const BEGINS_WITHIN: Duration = Duration::from_secs(10);
/// How long whoever connects has to say what they want, and in how many bytes:
/// one thread serves them all.
const SAYS_WITHIN: Duration = Duration::from_secs(1);
/// With the name of a folder.
const SAYS_MOST: usize = 32 << 10;
/// The same for an answer, which can be a long error.
const ANSWERS_MOST: usize = 64 << 10;
const SILENT: &str = "its launch does not answer";
const OLDER: &str = "the game was started by an older Ferestre. Start it again to change that";
const NOT_WRITTEN: &str = "suspended games are kept in memory, and nothing is written to a disk";

/// What became of a suspended game's graphics memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GraphicsMemory {
    /// It is on the disk, but for what it shares with the desktop.
    Moved(Moved),
    /// It stays where it was. How much there is, if the driver says that.
    Stays { bytes: u64, why: String },
}

/// What became of its normal memory. What stays is left to the system, which may
/// swap it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NormalMemory {
    /// Most of it is on the disk.
    Moved(memory::Moved),
    Stays(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
enum Ask {
    /// To a file in this folder.
    Out(PathBuf),
    /// The same for a game that is a Linux program. An older launch does not know how
    /// to do that safely, and does not understand this either.
    OutOfLinux(PathBuf),
    /// It is suspended, and nothing of it is to be written to a disk. Not a kind of
    /// `Out`, which an older launch would take for its own.
    Stay,
    /// Whether any is out.
    Held,
    Fetch,
    GoOn,
    /// Read in what the system has swapped, until that is done or whoever asked has
    /// hung up.
    ReadBack,
}

/// What was moved, or why nothing was, if that was asked for or anything is held.
type Answer = std::result::Result<Option<Outcome>, String>;

/// The same with the reason why its memory can never come back, if that is so.
enum Refused {
    Now(String),
    Forever(Broken),
}

/// The lines that whoever asks gets.
#[derive(Serialize, Deserialize)]
enum Said {
    /// To [`Ask::Out`] and [`Ask::OutOfLinux`]: the game stands still, and the copying begins.
    Stands,
    /// To [`Ask::ReadBack`]: it has begun.
    Reads,
    Done(Answer),
    /// The game's memory cannot come back, now or later.
    Broken(Broken),
}

/// Do what is asked at `socket` for the game in `cgroup`, for as long as this
/// process lives. `begins` is called when the game is about to be suspended.
pub(super) fn serve(
    socket: &Path,
    cgroup: Cgroup,
    begins: impl Fn() + Send + 'static,
) -> Result<()> {
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket).context("nobody could be told about it")?;
    let mut game = OurGame::default();
    let work = move || {
        for asker in listener.incoming().flatten() {
            // One who has gone may have done something else about the game since.
            let Some(ask) = what_is_asked(&asker).filter(|_| !has_hung_up(&asker)) else {
                continue;
            };
            let Ok(to) = asker.try_clone() else {
                continue;
            };
            // They may go meanwhile. The next one finds things as they are.
            let say = |mut to: &UnixStream, what| {
                let _ = writeln!(to, "{}", serde_json::json!(what));
            };
            if matches!(ask, Ask::ReadBack) {
                say(&asker, Said::Reads);
                // Beside the rest: the game can be thawed or ended meanwhile.
                let pids = cgroup.processes();
                let read = move || {
                    let done = readback::read_back(&pids, || !has_hung_up(&asker));
                    let done = done.map(|_| None).map_err(|error| error.to_string());
                    say(&asker, Said::Done(done));
                };
                let thread = std::thread::Builder::new().name("memory-back".into());
                let _ = thread.spawn(read);
                continue;
            }
            let stands = move || say(&to, Said::Stands);
            if matches!(ask, Ask::Out(_) | Ask::OutOfLinux(_)) {
                begins();
            }
            let said = match game.answer(ask, cgroup.path(), stands) {
                Ok(outcome) => Said::Done(Ok(outcome)),
                Err(Refused::Now(why)) => Said::Done(Err(why)),
                Err(Refused::Forever(broken)) => Said::Broken(broken),
            };
            say(&asker, said);
        }
    };
    let thread = std::thread::Builder::new().name("graphics-asked".into());
    thread.spawn(work)?;
    Ok(())
}

fn what_is_asked(asker: &UnixStream) -> Option<Ask> {
    let by = Instant::now() + SAYS_WITHIN;
    let line = line(asker, &mut Vec::new(), by, SAYS_MOST).ok()?;
    serde_json::from_slice(&line).ok()
}

/// Whoever was asked has ended, or does not understand it.
#[derive(Debug)]
struct HungUp;

impl std::fmt::Display for HungUp {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str("its launch has ended")
    }
}

impl std::error::Error for HungUp {}

/// The next line of whoever is at the other end, all of which has to be there by
/// `by` and to have `most` bytes at most. What comes after it is left in `said`.
fn line(mut from: &UnixStream, said: &mut Vec<u8>, by: Instant, most: usize) -> Result<Vec<u8>> {
    loop {
        if let Some(end) = said.iter().position(|it| *it == b'\n') {
            return Ok(said.drain(..=end).collect());
        }
        ensure!(said.len() < most, "that is no answer");
        let left = by.saturating_duration_since(Instant::now());
        // Zero is an error here: the time is up.
        from.set_read_timeout(Some(left)).ok().context(SILENT)?;
        let mut piece = [0; 256];
        match from.read(&mut piece) {
            Ok(0) => return Err(HungUp.into()),
            Ok(size) => said.extend_from_slice(&piece[..size]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            // It has not read all that we said, as it was too long for it.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => return Err(HungUp.into()),
            Err(_) => bail!(SILENT),
        }
    }
}

/// Whether whoever asked waits for no answer any more. They say nothing after what
/// they ask for.
fn has_hung_up(mut asker: &UnixStream) -> bool {
    let _ = asker.set_nonblocking(true);
    let read = asker.read(&mut [0]);
    let _ = asker.set_nonblocking(false);
    !read.is_err_and(|error| error.kind() == ErrorKind::WouldBlock)
}

/// The game of a launch, for the one thread that answers.
#[derive(Default)]
struct OurGame {
    held: Option<Held>,
    /// It runs again, but not all of it may be on the card yet.
    back: Option<Held>,
}

impl OurGame {
    fn answer(
        &mut self,
        ask: Ask,
        cgroup: &Path,
        stands: impl FnOnce() + Send + 'static,
    ) -> std::result::Result<Option<Outcome>, Refused> {
        self.held.take_if(|it| it.is_over());
        let goes_on = matches!(ask, Ask::GoOn);
        let program = match ask {
            Ask::OutOfLinux(_) => Program::Linux,
            _ => Program::Windows,
        };
        let done = match (ask, &self.held) {
            (Ask::Out(_) | Ask::OutOfLinux(_) | Ask::Stay, Some(_)) => Ok(()),
            (Ask::Stay, None) => {
                self.leave();
                Err(anyhow!(NOT_WRITTEN))
            }
            (Ask::Out(dir) | Ask::OutOfLinux(dir), None) => {
                self.leave();
                let (held, outcome) = ferestre_vram::out(cgroup, &dir, program, stands);
                self.held = held;
                return Ok(Some(outcome));
            }
            (Ask::Fetch, Some(it)) => it.fetch(PATIENCE),
            (Ask::GoOn, Some(it)) => it.go_on(),
            (Ask::Fetch | Ask::GoOn, None) | (Ask::Held | Ask::ReadBack, _) => Ok(()),
        };
        let moved = self.held.as_ref().map(|it| it.outcome().clone());
        if goes_on && done.is_ok() && moved.is_some() {
            self.back = self.held.take();
        }
        done.map(|()| moved)
            .map_err(|error| match Broken::of(&error) {
                Some(broken) => {
                    eprintln!("-- {error:#}");
                    Refused::Forever(broken)
                }
                None => Refused::Now(format!("{error:#}")),
            })
    }

    /// It stands still again, and nothing is moved back to the card meanwhile.
    fn leave(&mut self) {
        if let Some(back) = self.back.take() {
            back.leave();
        }
    }
}

fn connect(socket: &Path) -> Result<UnixStream> {
    UnixStream::connect(socket).ok().context(SILENT)
}

/// An error where the launch did not answer. It may do what was asked all the same.
fn ask(mut stream: UnixStream, ask: Ask, stands: impl FnOnce()) -> Result<Answer> {
    // In one piece: an older launch hangs up as soon as it has read too much.
    let said = serde_json::to_string(&ask)? + "\n";
    stream
        .write_all(said.as_bytes())
        .map_err(|error| match error.kind() {
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => HungUp.into(),
            _ => anyhow::Error::from(error),
        })?;
    let mut rest = Vec::new();
    let mut said = || -> Result<Said> {
        let by = Instant::now() + ANSWERS_WITHIN;
        let line = line(&stream, &mut rest, by, ANSWERS_MOST)?;
        Ok(serde_json::from_slice(&line)?)
    };
    let mut answer = said()?;
    if matches!(answer, Said::Stands) {
        stands();
        answer = said()?;
    }
    match answer {
        Said::Done(answer) => Ok(answer),
        Said::Broken(broken) => bail!(broken),
        Said::Stands | Said::Reads => bail!("its launch said something else"),
    }
}

fn tell(socket: &Path, what: Ask) -> Result<()> {
    let answer = ask(connect(socket)?, what, || {})?;
    answer.map(drop).map_err(|why| anyhow!(why))
}

/// Have the launch at `socket` let its game run again, with all its memory.
pub(super) fn go_on(socket: &Path) -> Result<()> {
    tell(socket, Ask::Fetch)?;
    tell(socket, Ask::GoOn)
}

/// Whether the launch at `socket` has any of its game's memory out.
pub(super) fn holds(socket: &Path) -> bool {
    let held = connect(socket).and_then(|it| ask(it, Ask::Held, || {}));
    matches!(held, Ok(Ok(Some(_))))
}

/// Have the launch at `socket` read its game's memory back in, while `go_on` says
/// so. An error where that is not allowed, or the launch does not answer.
pub(super) fn read_back(socket: &Path, go_on: impl Fn() -> bool) -> Result<()> {
    let mut stream = connect(socket)?;
    writeln!(stream, "{}", serde_json::to_string(&Ask::ReadBack)?)?;
    stream.set_read_timeout(Some(Duration::from_millis(5)))?;
    let by = Instant::now() + BEGINS_WITHIN;
    let mut said = Vec::new();
    // Two lines: that it has begun, and what came of it.
    while said.iter().filter(|it| **it == b'\n').count() < 2 {
        ensure!(!said.is_empty() || Instant::now() < by, SILENT);
        ensure!(said.len() < ANSWERS_MOST, "that is no answer");
        if !go_on() {
            return Ok(());
        }
        let mut piece = [0; 256];
        match stream.read(&mut piece) {
            Ok(0) => return Err(HungUp.into()),
            Ok(size) => said.extend_from_slice(&piece[..size]),
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let done = said.split(|it| *it == b'\n').nth(1).unwrap_or_default();
    match serde_json::from_slice(done)? {
        Said::Done(answer) => answer.map(drop).map_err(|why| anyhow!(why)),
        Said::Broken(broken) => bail!(broken),
        Said::Stands | Said::Reads => bail!("its launch said something else"),
    }
}

/// Move the memory of a running game to `place`, which freezes it.
/// `stands` is called as soon as the game stands still. If the memory
/// cannot be moved, the game runs as before, or is frozen if that was called.
/// `None` if the launch was asked and does not say what it did. More is looked at
/// first if the game is a Linux program (`is_native`): see `ferestre_vram::Program`.
pub(super) fn out(
    record: &Record,
    cgroup: &Cgroup,
    place: &Place,
    is_native: bool,
    stands: impl FnOnce(),
) -> Option<(GraphicsMemory, NormalMemory)> {
    // Asked also if it is to stay: the launch may be busy with it from before.
    let out = match place.folder().map(Path::to_path_buf) {
        None => Ask::Stay,
        Some(dir) if is_native => Ask::OutOfLinux(dir),
        Some(dir) => Ask::Out(dir),
    };
    let stood = Cell::new(false);
    let stands = || {
        stood.set(true);
        stands();
    };
    let launch = match &record.socket {
        Some(socket) if record.is_attended() => connect(socket),
        Some(_) => Err(anyhow!("what Ferestre ran beside the game has ended")),
        None => Err(anyhow!("its launch could not be prepared for that")),
    };
    let moved = match launch.map(|it| ask(it, out, stands)) {
        Ok(Ok(answer)) => answer.map_err(|why| anyhow!(why)),
        // It has not begun anything, and is still there.
        Ok(Err(error)) if error.is::<HungUp>() && !stood.get() && record.is_attended() => {
            Err(anyhow!(OLDER))
        }
        Ok(Err(error)) => {
            let name = &record.name;
            eprintln!("-- where the memory of {name} is now is not known: {error:#}");
            return None;
        }
        Err(error) => Err(error),
    };
    let outcome = match moved {
        Ok(outcome) => outcome.unwrap_or_default(),
        Err(error) => {
            let why = Some(format!("{error:#}"));
            Outcome {
                graphics_stay: why.clone(),
                memory_stays: why,
                ..Outcome::default()
            }
        }
    };
    let graphics = match outcome.graphics_stay {
        None => GraphicsMemory::Moved(outcome.graphics),
        Some(why) => GraphicsMemory::Stays {
            bytes: room::graphics(Path::new("/proc"), &cgroup.processes()).video,
            why,
        },
    };
    let memory = match outcome.memory_stays {
        None => NormalMemory::Moved(outcome.memory),
        Some(why) => NormalMemory::Stays(why),
    };
    Some((graphics, memory))
}

/// Who has the memory of a suspended game that is on the disk.
pub(super) enum Holder<'a> {
    Launch(&'a Path),
    Us(Held),
    /// It is where it always was.
    Nobody,
}

impl<'a> Holder<'a> {
    /// `None` if it is lost, and the game with it.
    pub(super) fn of(record: &'a Record, cgroup: &Cgroup) -> Result<Option<Self>> {
        if record.has_it_all() {
            // Then whether its launch still answers does not matter.
            return Ok(Some(Holder::Nobody));
        }
        if record.is_attended() {
            // Even if its socket has gone: it may have the memory all the same.
            let socket = record.socket.as_deref();
            return Ok(Some(socket.map_or(Holder::Nobody, Holder::Launch)));
        }
        match ferestre_vram::adopt(cgroup.path())? {
            Found::Held(held) => return Ok(Some(Holder::Us(held))),
            Found::Shut => return Ok(None),
            Found::Nothing => {}
        }
        if record.has_moved() && !record.has_moved_graphics() {
            let by = Instant::now() + RETURNS_WITHIN;
            loop {
                match record.returns() {
                    Returns::Done => return Ok(Some(Holder::Nobody)),
                    Returns::Never => return Ok(None),
                    Returns::Soon => ensure!(
                        Instant::now() < by,
                        "its memory is still on the disk. That needs a drive that answers and \
                         enough free memory"
                    ),
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // One that runs has it back already, and only the record does not say so.
        let is_still = || {
            let mut pids = cgroup.processes().into_iter();
            cgroup.is_frozen() || pids.any(|pid| Process::state(pid) == Some('T'))
        };
        Ok((!record.has_moved() || !is_still()).then_some(Holder::Nobody))
    }

    /// Bring it back. The game still stands still after that.
    pub(super) fn fetch(&self) -> Result<()> {
        match self {
            Holder::Launch(socket) => tell(socket, Ask::Fetch),
            Holder::Us(held) => held.fetch(PATIENCE),
            Holder::Nobody => Ok(()),
        }
    }

    /// Let the game run with it, at once.
    pub(super) fn go_on(&self) -> Result<()> {
        match self {
            Holder::Launch(socket) => tell(socket, Ask::GoOn),
            Holder::Us(held) => held.go_on(),
            Holder::Nobody => Ok(()),
        }
    }
}

/// For tests: the version of Linux to go by.
const RELEASE_ENV: &str = "FERESTRE_KERNEL_RELEASE";
/// The first Linux that says which memory an AMD card is using.
const NEW_ENOUGH: (u32, u32) = (6, 18);

/// Where the graphics memory of suspended games goes on this computer, for the
/// player, and whether it leaves the card.
pub fn graphics_go_to(paths: &Paths, place: &Place) -> (String, bool) {
    let (text, moves) = goes_to(&gpus(paths), linux(paths), ferestre_vram::trace_scope());
    if moves && place.folder().is_none() {
        let text =
            "Stays on the graphics card, as nothing is written to a disk. The next game has \
                    less room there and may run slower";
        return (text.into(), false);
    }
    (text, moves)
}

/// Where the normal memory of suspended games goes on this computer, for the player,
/// and whether any of it leaves this computer's memory.
pub fn memory_goes_to(paths: &Paths, place: &Place) -> (String, bool) {
    let (rest, moves) = room::rest_goes_to(place);
    if place.folder().is_none() {
        return (format!("Goes {rest}"), moves);
    }
    let scope = ferestre_vram::trace_scope();
    match goes_to_folder(&gpus(paths), linux(paths), scope) {
        Ok(which) => (
            format!(
                "Goes to the folder, encrypted{which}. What cannot, such as all of a 32-bit \
                 game's, goes {rest}"
            ),
            true,
        ),
        Err(why) => (format!("Goes {rest}. {why}"), moves),
    }
}

/// Which games' normal memory can go to a file, or why none can: see
/// `ferestre_vram::memory::refusal`.
fn goes_to_folder(
    gpus: &[Gpu],
    linux: (u32, u32),
    trace_scope: u32,
) -> std::result::Result<&'static str, String> {
    let is_amd = |gpu: &Gpu| gpu.vendor == hardware::AMD;
    if !gpus.is_empty() && !gpus.iter().any(is_amd) {
        return Err("For now it can go to the folder only with an AMD graphics card".into());
    }
    if !gpus.is_empty() && linux < NEW_ENOUGH {
        let (major, minor) = linux;
        return Err(format!(
            "It can go to the folder with Linux 6.18 or newer, and this is {major}.{minor}"
        ));
    }
    if trace_scope > 1 {
        return Err(format!(
            "It cannot go to the folder, as this system lets no program hold another one \
             (kernel.yama.ptrace_scope is {trace_scope})"
        ));
    }
    Ok(if gpus.iter().all(is_amd) {
        ""
    } else {
        ", for games on the AMD card"
    })
}

fn gpus(paths: &Paths) -> Vec<Gpu> {
    let dir = paths.var(hardware::DRM_ENV).unwrap_or(hardware::SYS_DRM);
    hardware::gpus(Path::new(dir))
}

/// The version of Linux.
fn linux(paths: &Paths) -> (u32, u32) {
    let release = paths.var(RELEASE_ENV).map(str::to_string);
    let release = release.or_else(|| std::fs::read_to_string("/proc/sys/kernel/osrelease").ok());
    version(&release.unwrap_or_default())
}

fn version(release: &str) -> (u32, u32) {
    let mut numbers = release.split(|c: char| !c.is_ascii_digit());
    let mut number = || numbers.next()?.parse::<u32>().ok();
    (number().unwrap_or(0), number().unwrap_or(0))
}

fn goes_to(gpus: &[Gpu], linux: (u32, u32), trace_scope: u32) -> (String, bool) {
    let is_amd = |gpu: &&Gpu| gpu.vendor == hardware::AMD;
    // What an RX 5000 has. Older ones copy in another way: see `ferestre-vram`.
    let is_new = |gpu: &&Gpu| is_amd(gpu) && gpu.gfx_major >= Some(10);
    let stays = |why: &str| {
        let text = format!(
            "Stays on the graphics card. {why}. The next game has less room there \
             and may run slower"
        );
        (text, false)
    };
    if !gpus.iter().any(|gpu| is_amd(&gpu)) {
        return stays("Only AMD cards can free it for now");
    }
    if !gpus.iter().any(|gpu| is_new(&gpu)) {
        return stays("Of AMD's cards only an RX 5000 or newer can free it");
    }
    if linux < NEW_ENOUGH {
        let (major, minor) = linux;
        return stays(&format!(
            "Freeing it needs Linux 6.18 or newer, and this is {major}.{minor}"
        ));
    }
    if trace_scope > 1 {
        return stays(&format!(
            "This system lets no program hold another one, which freeing it needs \
             (kernel.yama.ptrace_scope is {trace_scope})"
        ));
    }
    let text = match gpus.iter().find(|gpu| !is_new(gpu)) {
        None => {
            "Goes to the disk, encrypted, which frees the card for the next game. Tried only on an RX 9070 \
             XT so far"
        }
        Some(other) if other.vendor == hardware::NVIDIA => {
            "Goes to the disk, encrypted, for games on the AMD card. For those on the NVIDIA card, or that \
             have opened both, it stays there: the next game has less room and may run slower"
        }
        Some(_) => {
            "Goes to the disk, encrypted, for games on the newer AMD card. For those on the other card it \
             stays there: the next game has less room and may run slower"
        }
    };
    (text.into(), true)
}

#[cfg(test)]
mod tests {
    use super::super::place::InMemory;
    use super::*;

    #[test]
    fn the_player_is_told_where_graphics_memory_goes() {
        let gpu = |vendor, gfx_major| Gpu {
            vendor,
            device: 1,
            gfx_major,
        };
        let new = gpu(hardware::AMD, Some(12));
        let first = gpu(hardware::AMD, Some(10));
        let old = gpu(hardware::AMD, None);
        let nvidia = gpu(hardware::NVIDIA, None);
        let intel = gpu(hardware::INTEL, None);
        for (gpus, release, moves, says) in [
            (&[new][..], "7.4.0-2-cachyos", true, "RX 9070 XT"),
            (&[first], "6.18.1", true, "the disk"),
            (&[new], "6.17.9-arch1", false, "this is 6.17"),
            (&[old], "7.0", false, "RX 5000 or newer"),
            (&[nvidia], "7.0", false, "Only AMD cards"),
            (&[intel], "7.0", false, "Only AMD cards"),
            (&[], "7.0", false, "Only AMD cards"),
            (&[nvidia, first], "7.0", true, "opened both"),
            (&[nvidia, old], "7.0", false, "RX 5000 or newer"),
            (&[intel, new], "7.0", true, "the other card"),
            (&[old, new], "7.0", true, "the other card"),
        ] {
            let (text, goes) = goes_to(gpus, version(release), 1);
            assert!(goes == moves && text.contains(says), "{gpus:?}: {text}");
            assert_eq!(text.contains("may run slower"), !moves || gpus.len() > 1);
        }
        assert!(goes_to(&[new], (7, 4), 0).1);
        for scope in [2, 3] {
            let (text, goes) = goes_to(&[new], (7, 4), scope);
            assert!(!goes && text.contains(&format!("ptrace_scope is {scope}")));
        }
    }

    #[test]
    fn the_player_is_told_whose_normal_memory_goes_to_the_folder() {
        let gpu = |vendor| Gpu {
            vendor,
            device: 1,
            gfx_major: None,
        };
        let [amd, nvidia, intel] = [hardware::AMD, hardware::NVIDIA, hardware::INTEL].map(gpu);
        let new = (6, 18);
        for (gpus, linux, scope, says) in [
            (&[amd][..], new, 1, Ok("")),
            (&[], (6, 8), 0, Ok("")),
            (&[nvidia, amd], new, 1, Ok("on the AMD card")),
            (&[nvidia], new, 1, Err("only with an AMD")),
            (&[intel], new, 1, Err("only with an AMD")),
            (&[amd], (6, 17), 1, Err("this is 6.17")),
            (&[amd], new, 2, Err("ptrace_scope is 2")),
        ] {
            match (goes_to_folder(gpus, linux, scope), says) {
                (Ok(text), Ok(says)) => assert!(text.ends_with(says), "{text}"),
                (Err(text), Err(says)) => assert!(text.contains(says), "{text}"),
                (is, _) => panic!("{gpus:?}: {is:?}"),
            }
        }
    }

    #[test]
    fn a_launch_says_why_graphics_memory_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("socket");
        let ask = |what| {
            let answer = ask(connect(&socket)?, what, || panic!("nothing stands still"))?;
            answer.map_err(|why| anyhow!(why))
        };
        // One that has gone is not one that holds nothing.
        assert_eq!(ask(Ask::Fetch).unwrap_err().to_string(), SILENT);
        let unit = "ferestre-game-0123456789abcdef.scope";
        let group = tmp.path().join(unit);
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.events"), "").unwrap();
        let group = Cgroup::open(tmp.path(), &group, unit).unwrap();
        assert!(read_back(&socket, || true).is_err());
        serve(&socket, group, || {}).unwrap();
        // Nothing is there that could be read.
        read_back(&socket, || true).unwrap();
        read_back(&socket, || false).unwrap();
        // A folder may have a long name.
        let folder = tmp.path().join("x".repeat(4000));
        let outcome = ask(Ask::Out(folder)).unwrap().unwrap();
        let why = outcome.graphics_stay.unwrap();
        assert!(why.contains("nothing on an AMD"), "{why}");
        let why = outcome.memory_stays.unwrap();
        assert!(why.contains("hardly any"), "{why}");
        assert_eq!(ask(Ask::Stay).unwrap_err().to_string(), NOT_WRITTEN);
        // It holds nothing, so there is nothing to bring back.
        assert!(!holds(&socket));
        assert_eq!(ask(Ask::Fetch).unwrap(), None);
        assert_eq!(ask(Ask::GoOn).unwrap(), None);

        // Nobody can keep the others waiting, by saying little or a lot.
        let mut slow = connect(&socket).unwrap();
        let slow = std::thread::spawn(move || {
            while slow.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let _ = connect(&socket).unwrap().write_all(&[b' '; 50000]);
        let began = Instant::now();
        assert_eq!(ask(Ask::Fetch).unwrap(), None);
        assert!(began.elapsed() < Duration::from_secs(3), "they wait");
        slow.join().unwrap();
    }

    #[test]
    fn what_says_that_it_is_a_launch_cannot_fill_the_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("socket");
        let launch = UnixListener::bind(&socket).unwrap();
        let talks = std::thread::spawn(move || {
            let mut most = 0;
            for asker in launch.incoming().take(2) {
                let mut said = 0;
                while asker.as_ref().unwrap().write_all(&[b' '; 1000]).is_ok() {
                    said += 1000;
                }
                most = said.max(most);
            }
            most
        });
        let why = tell(&socket, Ask::Fetch).unwrap_err().to_string();
        assert_eq!(why, "that is no answer");
        let why = read_back(&socket, || true).unwrap_err().to_string();
        assert_eq!(why, "that is no answer");
        // What the socket takes, and no more.
        assert!(talks.join().unwrap() < 10 << 20);
    }

    #[test]
    fn two_lines_that_come_at_once_are_both_heard() {
        let (here, mut there) = UnixStream::pair().unwrap();
        there.write_all(b"one\ntwo\nthr").unwrap();
        let mut rest = Vec::new();
        let by = Instant::now() + Duration::from_millis(50);
        let mut next = || line(&here, &mut rest, by, 64);
        assert_eq!(next().unwrap(), b"one\n");
        assert_eq!(next().unwrap(), b"two\n");
        assert_eq!(next().unwrap_err().to_string(), SILENT);
        there.write_all(b"ee\n").unwrap();
        assert_eq!(rest, b"thr");
    }

    /// Older and newer Ferestres understand each other: the window can be of another
    /// one than the launch.
    #[test]
    fn an_answer_of_another_version_is_understood() {
        let old = r#"{"Done":{"Ok":{"bytes":7,"shared":1,"buffers":2,"stay":3}}}"#;
        let Said::Done(Ok(Some(outcome))) = serde_json::from_str(old).unwrap() else {
            panic!("no answer");
        };
        assert_eq!((outcome.graphics.bytes, outcome.memory.bytes), (7, 0));
        let text = serde_json::to_string(&outcome).unwrap();
        assert_eq!(
            serde_json::from_str::<Moved>(&text).unwrap(),
            outcome.graphics
        );
    }

    /// Nor does an older launch take a request for another one: it would write to a
    /// disk where that is not wanted.
    #[test]
    fn a_launch_of_another_version_does_nothing_else_than_it_is_asked() {
        // What preview 17 understands.
        #[derive(Deserialize, Debug)]
        enum Older {
            Out,
            Fetch,
            GoOn,
            ReadBack,
        }
        let heard = |ask: &Ask| serde_json::from_str(&serde_json::to_string(ask).unwrap());
        let all = [
            Ask::Out("/x".into()),
            Ask::OutOfLinux("/x".into()),
            Ask::Stay,
            Ask::Held,
        ];
        for ask in all {
            let heard: Result<Older, _> = heard(&ask);
            assert!(heard.is_err(), "{ask:?} is {heard:?}");
        }
        assert!(matches!(heard(&Ask::Fetch), Ok(Older::Fetch)));
        assert!(matches!(heard(&Ask::GoOn), Ok(Older::GoOn)));
        assert!(matches!(heard(&Ask::ReadBack), Ok(Older::ReadBack)));
        // Preview 23, which moves only what Wine's programs have.
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        enum BeforeLinux {
            Out(PathBuf),
            Stay,
        }
        let linux = serde_json::to_string(&Ask::OutOfLinux("/x".into())).unwrap();
        assert!(serde_json::from_str::<BeforeLinux>(&linux).is_err());
        let windows = serde_json::to_string(&Ask::Out("/x".into())).unwrap();
        assert!(serde_json::from_str::<BeforeLinux>(&windows).is_ok());
        // Nor the other way round.
        let out = serde_json::to_string(&"Out").unwrap();
        assert!(
            serde_json::from_str::<Ask>(&out).is_err(),
            "{:?}",
            Older::Out
        );
    }

    /// Its launch is asked in another way, and the player hears its own reasons.
    #[test]
    fn a_linux_program_goes_where_others_go_and_is_asked_for_as_one() {
        let tmp = tempfile::tempdir().unwrap();
        let unit = "ferestre-game-0123456789abcdef.scope";
        let group = tmp.path().join(unit);
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.events"), "").unwrap();
        let group = Cgroup::open(tmp.path(), &group, unit).unwrap();
        let mut record = super::super::tests::record("0123456789abcdef");
        let socket = tmp.path().join("socket");
        record.socket = Some(socket.clone());
        let (begins, begun) = std::sync::mpsc::channel();
        serve(&socket, group.clone(), move || begins.send(()).unwrap()).unwrap();
        let to_disk = Place::Disk(crate::suspend::place::Folder {
            path: tmp.path().into(),
            drive: crate::suspend::drive::Drive::Nvme,
            free: 1 << 40,
            direct: true,
        });
        // It is tried, and there is nothing in this group.
        let (graphics, memory) = out(&record, &group, &to_disk, true, || {}).unwrap();
        let of_windows = out(&record, &group, &to_disk, false, || {}).unwrap();
        assert_eq!((graphics, memory), of_windows);
        assert_eq!(begun.try_iter().count(), 2);
        let only = Place::Memory(InMemory::Chosen);
        let (_, memory) = out(&record, &group, &only, true, || {}).unwrap();
        assert_eq!(memory, NormalMemory::Stays(NOT_WRITTEN.into()));
        assert_eq!(begun.try_iter().count(), 0);
    }

    /// Nor does a game that has all its memory need its launch to go on.
    #[test]
    fn only_a_game_whose_memory_may_be_elsewhere_needs_its_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let unit = "ferestre-game-0123456789abcdef.scope";
        let group = tmp.path().join(unit);
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("cgroup.events"), "").unwrap();
        let group = Cgroup::open(tmp.path(), &group, unit).unwrap();
        let mut record = super::super::tests::record("0123456789abcdef");
        record.suspended_at = Some(1);
        let socket = tmp.path().join("socket");
        record.socket = Some(socket.clone());
        // The launch cannot be reached: nothing was moved.
        let place = Place::Memory(InMemory::Chosen);
        let (stays, memory) = out(&record, &group, &place, false, || {}).unwrap();
        assert!(matches!(&stays, GraphicsMemory::Stays { why, .. } if why == SILENT));
        assert_eq!(memory, NormalMemory::Stays(SILENT.into()));

        // It does not understand it, or does not say what it did.
        let launch = UnixListener::bind(&socket).unwrap();
        let hangs_up = std::thread::spawn(move || {
            for (begins, asker) in [false, false, true].into_iter().zip(launch.incoming()) {
                let mut asker = asker.unwrap();
                // Each older one read no more than this.
                let _ = line(&asker, &mut Vec::new(), Instant::now() + SAYS_WITHIN, 64);
                if begins {
                    writeln!(asker, "{}", serde_json::json!(Said::Stands)).unwrap();
                }
            }
        });
        let to_disk = Place::Disk(crate::suspend::place::Folder {
            path: Path::new("/x").join("folder/".repeat(100)),
            drive: crate::suspend::drive::Drive::Nvme,
            free: 1 << 40,
            direct: true,
        });
        for place in [&place, &to_disk] {
            let (_, memory) = out(&record, &group, place, false, || panic!("it stands")).unwrap();
            assert_eq!(memory, NormalMemory::Stays(OLDER.into()));
        }
        assert_eq!(out(&record, &group, &place, false, || {}), None);
        hangs_up.join().unwrap();

        let moved = GraphicsMemory::Moved(Moved::default());
        let on_disk = NormalMemory::Moved(memory::Moved::default());
        for (graphics, memory, needs_it) in [
            (None, None, true),
            (Some(moved), Some(memory), true),
            (Some(stays.clone()), Some(on_disk), true),
            // As an older Ferestre has written it.
            (Some(stays), None, false),
        ] {
            (record.graphics, record.memory) = (graphics, memory);
            let holder = Holder::of(&record, &group).unwrap().unwrap();
            assert_eq!(matches!(holder, Holder::Launch(_)), needs_it);
            assert_eq!(holder.fetch().is_err(), needs_it);
            assert_eq!(record.is_held_by_its_launch(), needs_it);
        }
    }
}
