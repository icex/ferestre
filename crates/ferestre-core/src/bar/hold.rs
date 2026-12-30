//! Keeps the controllers from a game whose Wine cannot do that by itself.
//!
//! While the bar is open, each pad's event device is grabbed (EVIOCGRAB). The
//! kernel then gives what the pad does to one open file, and nothing to any
//! other program that reads it. That has to be the file our own SDL reads.
//!
//! The others are not told, and would go on with what was held at that moment.
//! So the pad is first brought to rest for everybody, by writing to its device,
//! and once it is grabbed back to what is held, which then only we see. For us
//! nothing has changed. When the pad goes back, a stick that is still pushed is
//! the game's again at once. A button that is still down is not: it counts for
//! the game from the next press on.
//!
//! The thread that reads the pads takes them, see [`super::pads`]. One that does
//! nothing else gives them back: once the bar has closed and the buttons are up,
//! and soon after the last sign of life from the bar or from the thread that
//! reads the pads. When this process ends, the kernel does it.
//!
//! A grab does not hold back what a program reads through hidraw. A pad that the
//! game reads there stays the game's, and the bar must not use it.

use super::DIR_ENV;
use crate::running::same_dir;
use anyhow::{bail, ensure, Context, Result};
use std::collections::BTreeMap;
use std::ffi::{c_int, c_void, OsStr};
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a sign of life counts, as with [`super::input_page`].
const LIFE: Duration = super::HEARTBEAT_LIFE;
/// How often the thread that gives the pads back looks.
const LOOK: Duration = Duration::from_millis(10);
/// A button can be stuck. After this the pad goes back all the same.
const RELEASE_LIMIT: Duration = Duration::from_secs(3);
/// When to try once more with a pad that could not be taken, and to look
/// whether the game has begun to read one through hidraw.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How long a game's Wine may take to show that the pads are at rest, and
/// how long the bar waits for them to be taken.
const NOTICE: Duration = Duration::from_millis(40);
const MOST_WAIT: Duration = Duration::from_millis(200);
/// The pad can report something in the middle of it, and then it starts anew.
const MOST_TRIES: u32 = 10;

/// Whether a pad is kept from the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Every program gets what it does.
    No,
    /// Only we do.
    Yes,
    /// It cannot be: the game would get what it does too.
    Refused,
}

/// The game that the pads are kept from.
#[derive(Clone, Debug)]
pub struct Game {
    /// Its launch's folder, FERESTRE_BAR_DIR.
    pub folder: PathBuf,
    /// Something else holds back what it reads through hidraw.
    pub hidraw_is_held: bool,
    /// It is a Linux program: see [`super::native`].
    pub is_native: bool,
}

impl Game {
    /// Whether it gets what a pad does although the pad's event device is
    /// grabbed.
    fn still_reads(&self, pad: Nodes) -> bool {
        !self.hidraw_is_held && reads_hidraw(Path::new("/proc"), &self.folder, self.is_native, pad)
    }
}

/// The numbers of a pad's devices.
#[derive(Clone, Copy, Default)]
struct Nodes {
    event: u64,
    /// Not every pad has one.
    hidraw: Option<u64>,
}

/// What the bar wants of the pads, and which are taken. Shared by the bar, the
/// thread that reads the pads and the one that gives them back.
#[derive(Clone, Default)]
pub struct Hold(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    wish: Wish,
    taken: Vec<Taken>,
    /// How many ever were.
    count: u64,
    /// The thread that gives them back is there.
    minded: bool,
}

#[derive(Default)]
enum Wish {
    #[default]
    Nothing,
    /// The bar is open. `bar` and `reader` are the last signs of life, and
    /// `taken` is when the reader had first been through all pads.
    Keep {
        game: Game,
        since: Instant,
        taken: Option<Instant>,
        bar: Instant,
        reader: Instant,
    },
    /// It closed then.
    Closed(Instant),
}

struct Taken {
    number: u64,
    /// Its event device.
    node: u64,
    /// It goes back, whatever the bar wants.
    back: bool,
    /// `None` while it is on its way.
    pad: Option<Grabbed>,
}

impl Wish {
    /// Whether all pads go back now, whatever is held on them.
    fn is_over(&self, now: Instant) -> bool {
        let age = |then: &Instant| now.saturating_duration_since(*then);
        match self {
            Wish::Nothing => true,
            Wish::Keep { bar, reader, .. } => age(bar).max(age(reader)) > LIFE,
            Wish::Closed(at) => age(at) > RELEASE_LIMIT,
        }
    }
}

impl State {
    /// The pads that go back now, for the caller to drop.
    fn due(&mut self, now: Instant) -> Vec<Grabbed> {
        let over = self.wish.is_over(now);
        let closed = matches!(self.wish, Wish::Closed(_));
        let mut due = Vec::new();
        for taken in &mut self.taken {
            let Some(pad) = &taken.pad else { continue };
            // An error says that it was unplugged.
            let goes = pad.is_let_go().map_or(true, |up| closed && up);
            taken.back |= over || goes;
            due.extend(taken.pad.take_if(|_| taken.back));
        }
        due
    }
}

impl Hold {
    /// The bar is open over this game, so keep the pads from it. To be called
    /// again and again: without that they soon go back.
    pub fn keep(&self, game: Game) {
        let bar = Instant::now();
        let mut state = self.lock();
        let (since, taken, reader) = match state.wish {
            Wish::Keep {
                since,
                taken,
                reader,
                ..
            } => (since, taken, reader),
            _ => (bar, None, bar),
        };
        state.wish = Wish::Keep {
            game,
            since,
            taken,
            bar,
            reader,
        };
    }

    /// Whether what was held when the bar asked for the pads no longer is for
    /// the game. Not before that is the bar open.
    pub fn is_at_rest(&self) -> bool {
        match self.lock().wish {
            Wish::Keep { since, taken, .. } => {
                taken.is_some_and(|at| at.elapsed() >= NOTICE) || since.elapsed() >= MOST_WAIT
            }
            _ => true,
        }
    }

    /// The bar has closed. What closed it may still be down and is not for the
    /// game, so each pad goes back once its buttons are up.
    pub fn let_go(&self) {
        let mut state = self.lock();
        if matches!(state.wish, Wish::Keep { .. }) {
            state.wish = Wish::Closed(Instant::now());
        }
    }

    /// All pads go back now.
    pub fn let_go_now(&self) {
        self.lock().wish = Wish::Nothing;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For the thread that reads the pads, each time it does, with all there
    /// are: takes those that the bar wants.
    pub(super) fn turn<'a>(&self, pads: impl Iterator<Item = &'a mut Pad>) {
        let game = self.wanted();
        for pad in pads {
            match &game {
                Some(game) => pad.kept = self.mind(pad, game),
                None => (pad.kept, pad.look_again) = (Kept::No, None),
            }
        }
        if let (Some(_), Wish::Keep { taken, .. }) = (game, &mut self.lock().wish) {
            taken.get_or_insert_with(Instant::now);
        }
    }

    /// The game to keep the pads from now. Asking is the reader's sign of life.
    fn wanted(&self) -> Option<Game> {
        let mut state = self.lock();
        let now = Instant::now();
        if let Wish::Keep { reader, .. } = &mut state.wish {
            *reader = now;
        }
        match &state.wish {
            Wish::Keep { game, .. } if !state.wish.is_over(now) => Some(game.clone()),
            _ => None,
        }
    }

    fn mind(&self, pad: &mut Pad, game: &Game) -> Kept {
        let refused = pad.kept == Kept::Refused;
        let own = |taken: &&Taken| taken.number == pad.number;
        let taken = self.lock().taken.iter().find(own).map(|taken| taken.back);
        let now = Instant::now();
        let early = pad.look_again.is_some_and(|at| now < at);
        match taken {
            Some(true) if !refused => return Kept::No,
            Some(false) if early => return Kept::Yes,
            _ if refused && (early || taken.is_some()) => return Kept::Refused,
            _ => pad.look_again = Some(now + LOOK_AGAIN),
        }
        let kept = match taken {
            Some(_) => self.look_again(pad, game),
            None => self.take(pad, game),
        };
        kept.unwrap_or_else(|why| {
            if !refused {
                let name = pad.path.as_deref().unwrap_or(Path::new("?"));
                eprintln!("{}: not for the in-game bar: {why:#}", name.display());
            }
            Kept::Refused
        })
    }

    /// Whether a pad that is taken still is kept from the game by that.
    fn look_again(&self, pad: &Pad, game: &Game) -> Result<Kept> {
        if !game.still_reads(pad.nodes) {
            return Ok(Kept::Yes);
        }
        for taken in &mut self.lock().taken {
            taken.back |= taken.number == pad.number;
        }
        bail!(HIDRAW)
    }

    fn take(&self, pad: &mut Pad, game: &Game) -> Result<Kept> {
        let event = Event::find(pad.path.as_deref())?;
        // SDL has opened it anew since: it would get nothing from its new file.
        let mut state = self.lock();
        let node = event.nodes.event;
        if let Some(old) = state.taken.iter_mut().find(|t| t.node == node) {
            (old.back, pad.look_again) = (true, None);
            return Ok(Kept::No);
        }
        drop(state);
        ensure!(!game.still_reads(event.nodes), HIDRAW);
        (pad.nodes, pad.number) = (event.nodes, 0);
        // If there will be nobody to give it back, it goes back here.
        let grabbed = Grabbed::new(event, pad.right)?;
        let mut state = self.lock();
        if !state.minded {
            let hold = self.clone();
            std::thread::Builder::new()
                .name("pads-back".into())
                .spawn(move || hold.give_back())?;
            state.minded = true;
        }
        state.count += 1;
        pad.number = state.count;
        state.taken.push(Taken {
            number: pad.number,
            node,
            back: false,
            pad: Some(grabbed),
        });
        Ok(Kept::Yes)
    }

    /// The thread that gives the pads back, for as long as any is taken.
    fn give_back(&self) {
        loop {
            std::thread::sleep(LOOK);
            let due = self.lock().due(Instant::now());
            // The kernel takes its time for this, and nobody is to wait for it.
            drop(due);
            let mut state = self.lock();
            state.taken.retain(|taken| taken.pad.is_some());
            if state.taken.is_empty() {
                state.minded = false;
                return;
            }
        }
    }
}

const HIDRAW: &str = "the game reads it through hidraw";

/// A pad that SDL has open, for the thread that reads it.
pub(super) struct Pad {
    /// What SDL says it reads.
    path: Option<PathBuf>,
    /// Which of its axes SDL has for the right stick, by SDL's numbers.
    right: Option<[usize; 2]>,
    /// Once it was taken.
    nodes: Nodes,
    /// Which [`Taken`] it was last.
    number: u64,
    look_again: Option<Instant>,
    pub(super) kept: Kept,
}

impl Pad {
    pub(super) fn new(path: Option<PathBuf>, right: Option<[usize; 2]>) -> Pad {
        Pad {
            path,
            right,
            nodes: Nodes::default(),
            number: 0,
            look_again: None,
            kept: Kept::No,
        }
    }
}

/// A pad's event device.
struct Event {
    path: PathBuf,
    nodes: Nodes,
    /// SDL's open file of it. `None` where SDL reads the pad through hidraw.
    file: Option<File>,
}

impl Event {
    /// `path` is the device that SDL reads.
    fn find(path: Option<&Path>) -> Result<Event> {
        let path = path.context("this SDL does not say which device it is")?;
        let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
        let class = Path::new("/sys/class");
        if name.starts_with("hidraw") {
            // A pad can have more, for its touchpad and its motion sensor.
            let inputs = list(&class.join("hidraw").join(name).join("device/input"));
            let path = inputs.iter().flat_map(|input| list(input)).find_map(|at| {
                let name = at.file_name()?.to_str()?;
                let path = Path::new("/dev/input").join(name);
                let file = name.starts_with("event").then(|| open(&path))?.ok()?;
                (Kind::of(&file).ok()? == Kind::Pad).then_some(path)
            });
            let path = path.context("it has no event device")?;
            let nodes = Nodes {
                event: fs::metadata(&path)?.rdev(),
                hidraw: Some(fs::metadata(Path::new("/dev").join(name))?.rdev()),
            };
            return Ok(Event {
                path,
                nodes,
                file: None,
            });
        }
        ensure!(name.starts_with("event"), "it has no event device");
        let node = fs::metadata(path)?.rdev();
        // None of the files in here is one of ours: the pad is not taken.
        let file = list(Path::new("/proc/self/fd")).into_iter().find_map(|at| {
            let same = fs::metadata(&at).is_ok_and(|file| file.rdev() == node);
            at.file_name()?.to_str()?.parse().ok().filter(|_| same)
        });
        // Safety: it is SDL's, which closes it only in this thread.
        let file = unsafe { BorrowedFd::borrow_raw(file.context("SDL does not read it")?) };
        let file = File::from(file.try_clone_to_owned()?);
        ensure!(
            Kind::of(&file)? != Kind::Desk,
            "it is a keyboard or a mouse"
        );
        let device = class.join("input").join(name).join("device/device/hidraw");
        let hidraw = list(&device).iter().find_map(|raw| device_number(raw));
        Ok(Event {
            path: path.into(),
            nodes: Nodes {
                event: node,
                hidraw,
            },
            file: Some(file),
        })
    }
}

/// What is in a folder; nothing if it is not there.
fn list(folder: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

/// The number of a device in /sys, from its file `dev`.
fn device_number(device: &Path) -> Option<u64> {
    let text = fs::read_to_string(device.join("dev")).ok()?;
    let (major, minor) = text.trim().split_once(':')?;
    Some(libc::makedev(major.parse().ok()?, minor.parse().ok()?))
}

fn open(device: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true);
    options.custom_flags(libc::O_NONBLOCK).open(device)
}

/// Whether a program of this launch reads a pad through hidraw. Wine opens that
/// device of every pad, and the event device too if that is the one it reads.
/// The program that does so belongs to the prefix, and can be there since an
/// earlier launch in it.
fn reads_hidraw(proc_root: &Path, folder: &Path, native: bool, pad: Nodes) -> bool {
    let Some(hidraw) = pad.hidraw else {
        return false;
    };
    struct Program {
        dir: PathBuf,
        folder: Option<PathBuf>,
        prefix: Option<PathBuf>,
    }
    let folders = super::native::Folders::default();
    let look = |dir: PathBuf| {
        let pid = dir.file_name()?.to_str()?.parse::<u32>().ok()?;
        // Another user's cannot be read, and is not of this launch.
        let environ = fs::read(dir.join("environ")).ok()?;
        let variable = |name: &str| {
            environ.split(|b| *b == 0).find_map(|pair| {
                let value = pair.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
                (!value.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(value)))
            })
        };
        Some(Program {
            folder: if native {
                folders.of(proc_root, pid)
            } else {
                variable(DIR_ENV)
            },
            prefix: variable("WINEPREFIX"),
            dir,
        })
    };
    let programs: Vec<_> = list(proc_root).into_iter().filter_map(look).collect();
    let is_started = |program: &&Program| program.folder.as_deref() == Some(folder);
    let started = programs.iter().filter(is_started);
    let mut prefixes: Vec<_> = started.filter_map(|p| p.prefix.as_deref()).collect();
    prefixes.sort();
    prefixes.dedup();
    let is_ours = |program: &&Program| {
        let same = |prefix: &Path| prefixes.iter().any(|ours| same_dir(ours, prefix));
        is_started(program) || program.prefix.as_deref().is_some_and(same)
    };
    programs.iter().filter(is_ours).any(|program| {
        let files = match fs::read_dir(program.dir.join("fd")) {
            Ok(files) => files,
            // One that has ended reads nothing. Of the others nobody knows.
            Err(error) => return error.kind() == io::ErrorKind::PermissionDenied,
        };
        let open = files
            .flatten()
            .filter_map(|file| fs::metadata(file.path()).ok());
        let open: Vec<_> = open.map(|file| file.rdev()).collect();
        open.contains(&hidraw) && !open.contains(&pad.event)
    })
}

/// A pad that only we get, until this is dropped.
struct Grabbed {
    /// The open file that gets what it does.
    reader: File,
    /// One of our own. The kernel drops what a file has yet to read when that
    /// file is used to ask for the buttons.
    own: File,
    axes: Vec<Axis>,
}

/// What is held on a pad: the buttons that are down, and where the axes are.
struct Pose {
    buttons: Vec<u16>,
    axes: Vec<i32>,
}

/// Type, code and value of an event.
type Move = (u16, u16, i32);

impl Grabbed {
    fn new(event: Event, right: Option<[usize; 2]>) -> Result<Grabbed> {
        let own = open(&event.path)?;
        ensure!(own.metadata()?.rdev() == event.nodes.event, "it is gone");
        // Of a pad that SDL reads through hidraw it has numbers of its own.
        let said = match right.filter(|_| event.file.is_some()) {
            Some(right) => is_swapped_for_sdl(&axes(&own)?, right),
            None => None,
        };
        let axes = Axis::all(&ranges(&own)?, said)?;
        let reader = match event.file {
            Some(file) => file,
            None => own.try_clone()?,
        };
        let pad = Grabbed { reader, own, axes };
        // Before anything is written: a program that has the pad for itself
        // would take that for the player's doing.
        grab(&pad.reader, true).context("another program has it for itself")?;
        let mut held = pad.pose()?;
        for _ in 0..MOST_TRIES {
            if pad.is_at_rest(&pad.pose()?) {
                pad.write(&pad.moves(&held, true))?;
                return Ok(pad);
            }
            // The others know of what is held. Or of what the pad reported just
            // after they were told that nothing is.
            grab(&pad.reader, false)?;
            held = pad.pose()?;
            pad.write(&pad.moves(&held, false))?;
            grab(&pad.reader, true)?;
        }
        bail!("it does not come to rest")
    }

    fn pose(&self) -> io::Result<Pose> {
        let down: [u8; KEYS] = query(&self.own, EVIOCGKEY)?;
        let value = |axis: &Axis| Ok(range(&self.own, axis.code)?.value);
        Ok(Pose {
            buttons: numbers(&down).collect(),
            axes: self.axes.iter().map(value).collect::<io::Result<_>>()?,
        })
    }

    fn is_at_rest(&self, pose: &Pose) -> bool {
        let mut axes = self.axes.iter().zip(&pose.axes);
        pose.buttons.is_empty() && axes.all(|(axis, value)| axis.is_at_rest(*value))
    }

    /// Whether the player has let go of everything but the sticks.
    fn is_let_go(&self) -> io::Result<bool> {
        let pose = self.pose()?;
        let mut axes = self.axes.iter().zip(&pose.axes);
        Ok(pose.buttons.is_empty() && axes.all(|(axis, value)| axis.is_let_go(*value)))
    }

    /// What the pad would report on the way from rest to this, or back.
    fn moves(&self, held: &Pose, there: bool) -> Vec<Move> {
        let buttons = held.buttons.iter();
        let buttons = buttons.map(|button| (EV_KEY, *button, i32::from(there)));
        let axes = self.axes.iter().zip(&held.axes);
        let axes = axes.filter(|(axis, value)| **value != axis.rest);
        let axes = axes.map(|(axis, value)| {
            let to = if there { *value } else { axis.rest };
            (EV_ABS, axis.code, to)
        });
        buttons.chain(axes).collect()
    }

    fn write(&self, moves: &[Move]) -> io::Result<()> {
        if moves.is_empty() {
            return Ok(());
        }
        let event = |(type_, code, value): &Move| libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: *type_,
            code: *code,
            value: *value,
        };
        let mut events: Vec<_> = moves.iter().map(event).collect();
        events.push(event(&(EV_SYN, SYN_REPORT, 0)));
        let size = std::mem::size_of_val(events.as_slice());
        // Safety: that many bytes of numbers, without gaps between them.
        match unsafe { libc::write(self.own.as_raw_fd(), events.as_ptr().cast(), size) } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

impl Drop for Grabbed {
    fn drop(&mut self) {
        // An error if it was unplugged, or was another program's all the time.
        if grab(&self.reader, false).is_err() {
            return;
        }
        // For the others the sticks are still at rest until they move.
        let Ok(mut pose) = self.pose() else { return };
        pose.buttons.clear();
        for (axis, value) in self.axes.iter().zip(&mut pose.axes) {
            if !axis.is_stick || axis.is_at_rest(*value) {
                *value = axis.rest;
            }
        }
        for there in [false, true] {
            let _ = self.write(&self.moves(&pose, there));
        }
    }
}

/// One direction of a stick or of the D-pad, or a trigger.
#[derive(Debug, PartialEq, Eq)]
struct Axis {
    code: u16,
    is_stick: bool,
    /// Where it is when nobody touches it, and how far from that it can be then.
    rest: i32,
    near: i32,
    /// How far it can be when a player has let go of it. A worn trigger does not
    /// come all the way back.
    let_go: i32,
}

#[derive(Clone, Copy, Debug)]
struct Range {
    value: i32,
    low: i32,
    high: i32,
}

impl Range {
    fn part(self, of: i32) -> i32 {
        self.high.saturating_sub(self.low) / of
    }

    /// In its lowest quarter, as a trigger that nobody touches.
    fn is_low(self) -> bool {
        i64::from(self.value) - i64::from(self.low) <= self.part(4).into()
    }

    /// In the middle quarter, as a stick that nobody touches.
    fn is_centred(self) -> bool {
        let twice = 2 * i64::from(self.value) - i64::from(self.low) - i64::from(self.high);
        twice.abs() <= self.part(4).into()
    }
}

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_GAS: u16 = 0x09;
const ABS_BRAKE: u16 = 0x0a;
/// The D-pad is a pair of these. A pad can have four pairs.
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT3Y: u16 = 0x17;

impl Axis {
    /// Those that count. What else a driver reports, such as a volume, is left
    /// alone. `said` is what SDL says of [`is_swapped`].
    fn all(ranges: &BTreeMap<u16, Range>, said: Option<bool>) -> Result<Vec<Axis>> {
        let swapped = is_swapped(ranges, said)
            .context("its sticks cannot be told from its triggers while they are used")?;
        let axis = |(code, range): (&u16, &Range)| {
            let is_stick = match *code {
                ABS_X | ABS_Y => true,
                ABS_Z | ABS_RZ => swapped,
                ABS_RX | ABS_RY => !swapped,
                _ => false,
            };
            let is_hat = *code >= ABS_HAT0X && range.low < 0;
            let half = (i64::from(range.high) - i64::from(range.low) + 1) / 2;
            let half = if is_stick || is_hat { half as i32 } else { 0 };
            Axis {
                code: *code,
                is_stick,
                rest: range.low.wrapping_add(half),
                near: range.part(16),
                let_go: range.part(if is_hat { 16 } else { 4 }),
            }
        };
        Ok(ranges.iter().map(axis).collect())
    }

    fn is_let_go(&self, value: i32) -> bool {
        self.is_stick || self.is_within(value, self.let_go)
    }

    fn is_at_rest(&self, value: i32) -> bool {
        self.is_within(value, self.near)
    }

    fn is_within(&self, value: i32, near: i32) -> bool {
        i64::from(value).abs_diff(self.rest.into()) <= near.unsigned_abs().into()
    }
}

/// X and Y are the left stick. The right one is RX and RY, with the triggers on Z
/// and RZ, or, from a driver that only knows what the pad says of itself, the
/// other way round. This says whether it is the other way round.
///
/// SDL knows many pads, but guesses with the others. Where they are does not say
/// it either while the player holds something. `None` where the two do not agree:
/// a wrong answer would leave the game with a stick that is pushed.
fn is_swapped(ranges: &BTreeMap<u16, Range>, said: Option<bool>) -> Option<bool> {
    const PAIRS: [[u16; 2]; 2] = [[ABS_Z, ABS_RZ], [ABS_RX, ABS_RY]];
    let [first, second] = PAIRS.map(|pair| {
        let there = pair.iter().filter_map(|code| ranges.get(code).copied());
        there.collect::<Vec<Range>>()
    });
    if second.is_empty() {
        return Some(true);
    }
    // No trigger goes below 0.
    if first.is_empty() || second.iter().any(|range| range.low < 0) {
        return Some(false);
    }
    let are_low = |pair: &[Range]| pair.iter().all(|range| range.is_low());
    let seen = match (are_low(&first), are_low(&second)) {
        (true, false) => Some(false),
        (false, true) => Some(true),
        _ => None,
    };
    // Two triggers are not both in the middle.
    let said = said.filter(|swapped| {
        let triggers = if *swapped { &second } else { &first };
        !triggers.iter().all(|range| range.is_centred())
    });
    match (said, seen) {
        (Some(said), Some(seen)) if said != seen => None,
        _ => said.or(seen),
    }
}

/// The same from SDL's numbers for the right stick, which count the axes that a
/// device has. `None` if it is on other ones.
fn is_swapped_for_sdl(axes: &[u16], right: [usize; 2]) -> Option<bool> {
    match right.map(|number| axes.get(number).copied()) {
        [Some(ABS_Z), Some(ABS_RZ)] => Some(true),
        [Some(ABS_RX), Some(ABS_RY)] => Some(false),
        _ => None,
    }
}

/// What an event device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// It has the buttons of a gamepad or a joystick.
    Pad,
    /// A mouse or a keyboard, whatever else it is.
    Desk,
    Other,
}

impl Kind {
    fn of(device: &File) -> io::Result<Kind> {
        let buttons: [u8; KEYS] = query(device, EVIOCGBIT + u32::from(EV_KEY))?;
        let moves: [u8; 2] = query(device, EVIOCGBIT + u32::from(EV_REL))?;
        Ok(Kind::from_bits(&buttons, &moves))
    }

    /// From the buttons and keys it has, and the directions it moves in.
    fn from_bits(buttons: &[u8], moves: &[u8]) -> Kind {
        let has = |any: std::ops::RangeInclusive<u16>| numbers(buttons).any(|n| any.contains(&n));
        // KEY_1 to KEY_SPACE, and BTN_LEFT to BTN_TASK.
        if has(2..=57) || has(0x110..=0x117) || numbers(moves).next().is_some() {
            Kind::Desk
        } else if has(0x120..=0x13e) {
            Kind::Pad
        } else {
            Kind::Other
        }
    }
}

/// The numbers of the bits that are set.
fn numbers(bits: &[u8]) -> impl Iterator<Item = u16> + '_ {
    let is_set = |n: &u16| bits[usize::from(n / 8)] >> (n % 8) & 1 == 1;
    (0..bits.len() as u16 * 8).filter(is_set)
}

// <linux/input.h>

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
/// Bytes with a bit for each button and key.
const KEYS: usize = 96;

/// Which buttons are down.
const EVIOCGKEY: u32 = 0x18;
/// Plus a type of event: which of them the device has.
const EVIOCGBIT: u32 = 0x20;
/// Plus an axis: where it is, and how far it goes.
const EVIOCGABS: u32 = 0x40;
const EVIOCGRAB: u32 = 0x90;

/// `_IOC(direction, 'E', number, size)`.
const fn request(direction: u32, number: u32, size: usize) -> u32 {
    direction << 30 | (size as u32) << 16 | (b'E' as u32) << 8 | number
}

/// What the device answers to a request that only asks.
fn query<T: Copy + Default, const N: usize>(device: &File, number: u32) -> io::Result<[T; N]> {
    let mut answer = [T::default(); N];
    let request = request(2, number, std::mem::size_of_val(&answer));
    let to: *mut c_void = answer.as_mut_ptr().cast();
    // Safety: the request names the size of `answer`, which is of numbers.
    match unsafe { libc::ioctl(device.as_raw_fd(), request as _, to) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(answer),
    }
}

fn range(device: &File, axis: u16) -> io::Result<Range> {
    let [value, low, high, _, _, _]: [i32; 6] = query(device, EVIOCGABS + u32::from(axis))?;
    Ok(Range { value, low, high })
}

/// Every axis it has.
fn axes(device: &File) -> io::Result<Vec<u16>> {
    let there: [u8; 8] = query(device, EVIOCGBIT + u32::from(EV_ABS))?;
    Ok(numbers(&there).collect())
}

fn ranges(device: &File) -> io::Result<BTreeMap<u16, Range>> {
    let counts =
        |code: &u16| matches!(*code, ABS_X..=ABS_RZ | ABS_GAS | ABS_BRAKE | ABS_HAT0X..=ABS_HAT3Y);
    let codes = axes(device)?.into_iter().filter(counts);
    codes.map(|code| Ok((code, range(device, code)?))).collect()
}

/// Makes this open file the only one that gets what the device reports, or no
/// longer.
fn grab(device: &File, on: bool) -> io::Result<()> {
    let request = request(1, EVIOCGRAB, std::mem::size_of::<c_int>());
    // Safety: this request takes a number.
    match unsafe { libc::ioctl(device.as_raw_fd(), request as _, c_int::from(on)) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_have_the_numbers_of_the_kernel() {
        assert_eq!(request(1, EVIOCGRAB, 4), 0x4004_4590);
        assert_eq!(request(2, EVIOCGKEY, KEYS), 0x8060_4518);
        assert_eq!(request(2, EVIOCGABS + u32::from(ABS_RX), 24), 0x8018_4543);
        assert_eq!(request(2, EVIOCGBIT + u32::from(EV_KEY), KEYS), 0x8060_4521);
    }

    /// Of a pad's axes, given as code, value, low and high: the sticks, and
    /// where all of them rest.
    fn axes(of: &[(u16, i32, i32, i32)]) -> (Vec<u16>, Vec<i32>) {
        let range = |(code, value, low, high): &(u16, i32, i32, i32)| {
            let (value, low, high) = (*value, *low, *high);
            (*code, Range { value, low, high })
        };
        let axes = Axis::all(&of.iter().map(range).collect(), None).unwrap();
        let sticks = axes.iter().filter(|axis| axis.is_stick);
        (
            sticks.map(|axis| axis.code).collect(),
            axes.iter().map(|axis| axis.rest).collect(),
        )
    }

    #[test]
    fn a_stick_rests_in_the_middle_and_a_trigger_at_its_lowest() {
        const RIGHT: [u16; 4] = [ABS_X, ABS_Y, ABS_RX, ABS_RY];
        // An Xbox 360 pad, with a stick pushed and a trigger held.
        let (low, high) = (-32768, 32767);
        let (sticks, rest) = axes(&[
            (ABS_X, high, low, high),
            (ABS_Y, 0, low, high),
            (ABS_Z, 255, 0, 255),
            (ABS_RX, 0, low, high),
            (ABS_RY, 0, low, high),
            (ABS_RZ, 0, 0, 255),
            (ABS_HAT0X, 1, -1, 1),
            (ABS_HAT0X + 1, 0, -1, 1),
        ]);
        assert_eq!((&sticks[..], &rest[..]), (&RIGHT[..], &[0; 8][..]));
        // A DualShock 4 with its own driver, and with the one for all pads,
        // which calls the triggers RX and RY.
        let four = |z, rx, ry| {
            axes(&[
                (ABS_X, 127, 0, 255),
                (ABS_Y, 130, 0, 255),
                (ABS_Z, z, 0, 255),
                (ABS_RX, rx, 0, 255),
                (ABS_RY, ry, 0, 255),
                (ABS_RZ, z, 0, 255),
            ])
        };
        let (sticks, rest) = four(0, 128, 255);
        assert_eq!(sticks, RIGHT);
        assert_eq!(rest, [128, 128, 0, 128, 128, 0]);
        let (sticks, rest) = four(128, 0, 0);
        assert_eq!(sticks, [ABS_X, ABS_Y, ABS_Z, ABS_RZ]);
        assert_eq!(rest, [128, 128, 128, 0, 0, 128]);
        // An Xbox pad over Bluetooth, and the second trackpad and the triggers
        // of a Steam Deck.
        let (sticks, rest) = axes(&[
            (ABS_Z, 32768, 0, 65535),
            (ABS_RZ, 0, 0, 65535),
            (ABS_GAS, 1023, 0, 1023),
            (ABS_BRAKE, 0, 0, 1023),
            (ABS_HAT0X + 2, 9, low, high),
            (ABS_HAT0X + 4, 9, 0, high),
        ]);
        assert_eq!(sticks, [ABS_Z, ABS_RZ]);
        assert_eq!(rest, [32768, 32768, 0, 0, 0, 0]);
        // Whatever a driver says.
        let (_, rest) = axes(&[(ABS_X, 0, i32::MIN, i32::MAX), (ABS_Y, 0, 0, 0)]);
        assert_eq!(rest, [0, 0]);
    }

    #[test]
    fn a_held_trigger_is_not_taken_for_a_stick() {
        // Z and RZ, then RX and RY.
        let swapped = |at: [i32; 4], said| {
            let codes = [ABS_Z, ABS_RZ, ABS_RX, ABS_RY];
            let range = |value| Range {
                value,
                low: 0,
                high: 255,
            };
            is_swapped(&codes.into_iter().zip(at.map(range)).collect(), said)
        };
        // A pad with its triggers on RX and RY. SDL knows it, does not say, or
        // is wrong. Then the bar does without the pad until it is let go.
        for (at, unsaid, wrong) in [
            ([128, 128, 0, 0], Some(true), Some(true)),
            // They do not come all the way back.
            ([128, 128, 35, 35], Some(true), Some(true)),
            ([128, 128, 255, 0], None, None),
            ([128, 128, 255, 255], None, None),
            ([255, 128, 0, 0], Some(true), None),
        ] {
            assert_eq!(swapped(at, Some(true)), Some(true), "{at:?}");
            assert_eq!(swapped(at, None), unsaid, "{at:?}");
            assert_eq!(swapped(at, Some(false)), wrong, "{at:?}");
            // And one that has them on Z and RZ.
            let at = [at[2], at[3], at[0], at[1]];
            let other = |answer: Option<bool>| answer.map(|swapped| !swapped);
            assert_eq!(swapped(at, Some(false)), Some(false), "{at:?}");
            assert_eq!(swapped(at, None), other(unsaid), "{at:?}");
            assert_eq!(swapped(at, Some(true)), other(wrong), "{at:?}");
        }
        assert_eq!(swapped([0, 0, 0, 0], None), None);

        // As SDL counts them: with whatever else the pad has.
        let axes = [ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_GAS];
        assert_eq!(is_swapped_for_sdl(&axes, [2, 5]), Some(true));
        assert_eq!(is_swapped_for_sdl(&axes, [3, 4]), Some(false));
        assert_eq!(is_swapped_for_sdl(&axes, [2, 3]), None);
        assert_eq!(is_swapped_for_sdl(&axes, [7, 8]), None);
    }

    #[test]
    fn a_worn_trigger_counts_as_let_go() {
        let axis = |code, low, high| {
            let value = 0;
            let ranges = BTreeMap::from([(code, Range { value, low, high })]);
            Axis::all(&ranges, None).unwrap().remove(0)
        };
        let trigger = axis(ABS_GAS, 0, 255);
        assert!(trigger.is_at_rest(15) && !trigger.is_at_rest(20));
        assert!(trigger.is_let_go(20) && trigger.is_let_go(63));
        assert!(!trigger.is_let_go(64) && !trigger.is_let_go(255));
        let across = axis(ABS_HAT0X, -1, 1);
        assert!(across.is_let_go(0) && !across.is_let_go(1) && !across.is_let_go(-1));
        assert!(axis(ABS_X, -32768, 32767).is_let_go(32767));
    }

    #[test]
    fn a_keyboard_or_a_mouse_is_never_a_pad() {
        let bits = |numbers: &[u16]| {
            let mut bits = [0; KEYS];
            for n in numbers {
                bits[usize::from(n / 8)] |= 1 << (n % 8);
            }
            bits
        };
        const BTN_LEFT: u16 = 0x110;
        const BTN_TRIGGER: u16 = 0x120;
        const BTN_SOUTH: u16 = 0x130;
        const KEY_A: u16 = 30;
        const KEY_RECORD: u16 = 167;
        let kind = |buttons: &[u16], moves| Kind::from_bits(&bits(buttons), &[moves, 0]);
        // An Xbox Series pad has a button for screenshots.
        assert_eq!(kind(&[BTN_SOUTH, KEY_RECORD], 0), Kind::Pad);
        assert_eq!(kind(&[BTN_TRIGGER], 0), Kind::Pad);
        assert_eq!(kind(&[], 0), Kind::Other);
        assert_eq!(kind(&[BTN_LEFT], 3), Kind::Desk);
        // Whatever else they claim to be, as some receivers do.
        assert_eq!(kind(&[BTN_SOUTH, KEY_A], 0), Kind::Desk);
        assert_eq!(kind(&[BTN_SOUTH, BTN_LEFT], 0), Kind::Desk);
        assert_eq!(kind(&[BTN_SOUTH], 1), Kind::Desk);
    }

    #[test]
    fn what_the_launch_and_its_prefix_have_open_counts() {
        let proc = tempfile::tempdir().unwrap();
        let number = |path| fs::metadata(path).unwrap().rdev();
        let pad = Nodes {
            event: number("/dev/full"),
            hidraw: Some(number("/dev/null")),
        };
        let folder = Path::new("/run/user/1000/ferestre/bar/one");
        let program = |pid: u32, environ: &str, opens: &str| {
            let dir = proc.path().join(pid.to_string());
            fs::create_dir_all(dir.join("fd")).unwrap();
            fs::write(dir.join("environ"), environ.replace(' ', "\0")).unwrap();
            for (number, path) in opens.split(' ').enumerate() {
                let file = dir.join("fd").join(number.to_string());
                let _ = fs::remove_file(&file);
                std::os::unix::fs::symlink(path, file).unwrap();
            }
        };
        let is_read = || reads_hidraw(proc.path(), folder, false, pad);
        let ours = "FERESTRE_BAR_DIR=/run/user/1000/ferestre/bar/one WINEPREFIX=/games/one/pfx/";
        program(100, ours, "/dev/zero");
        // Another game's, and one that has nothing to do with games.
        program(101, "WINEPREFIX=/games/two/pfx", "/dev/null");
        program(102, "HOME=/home/player", "/dev/null");
        assert!(!is_read());
        // Of an earlier launch in the same prefix.
        program(
            103,
            "FERESTRE_BAR_DIR=/gone WINEPREFIX=/games/one/pfx",
            "/dev/zero /dev/null",
        );
        assert!(is_read());
        program(
            103,
            "WINEPREFIX=/games/one/pfx",
            "/dev/zero /dev/null /dev/full",
        );
        assert!(!is_read(), "it reads the event device");
        program(100, ours, "/dev/null");
        assert!(is_read());

        let game = |hidraw_is_held| Game {
            folder: folder.into(),
            hidraw_is_held,
            is_native: false,
        };
        assert!(!game(false).still_reads(Nodes::default()), "it has none");
        assert!(!game(true).still_reads(pad));
    }

    #[test]
    fn a_game_in_a_sandbox_counts_too() {
        let proc = crate::bar::native::tests::Proc::new();
        let number = |path| fs::metadata(path).unwrap().rdev();
        let pad = Nodes {
            event: number("/dev/full"),
            hidraw: Some(number("/dev/null")),
        };
        let folder = "/run/user/1000/ferestre/bar/one";
        proc.add(100, 1, "/usr/bin/bwrap", Some(folder));
        let game = proc.add(101, 100, "/games/native", None);
        fs::create_dir(proc.root().join("100/fd")).unwrap();
        fs::create_dir(game.join("fd")).unwrap();
        let is_read = |native| reads_hidraw(proc.root(), Path::new(folder), native, pad);
        assert!(!is_read(true));
        std::os::unix::fs::symlink("/dev/null", game.join("fd/3")).unwrap();
        assert!(is_read(true) && !is_read(false));
    }

    #[test]
    fn a_sign_of_life_counts_for_a_second() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let keep = |bar, reader| Wish::Keep {
            game: Game {
                folder: PathBuf::new(),
                hidraw_is_held: false,
                is_native: false,
            },
            since: start,
            taken: None,
            bar: at(bar),
            reader: at(reader),
        };
        assert!(!keep(5000, 5000).is_over(at(5900)));
        assert!(keep(5000, 6500).is_over(at(6600)), "the bar hangs");
        assert!(keep(6500, 5000).is_over(at(6600)), "nobody reads the pads");
        assert!(!Wish::Closed(at(0)).is_over(at(2900)), "a button is down");
        assert!(Wish::Closed(at(0)).is_over(at(3100)), "it is stuck");
        assert!(Wish::Nothing.is_over(at(0)));

        // Only a bar that is open can close.
        let hold = Hold::default();
        hold.let_go();
        assert!(matches!(hold.lock().wish, Wish::Nothing));
        assert!(hold.wanted().is_none());
        hold.keep(Game {
            folder: "/a".into(),
            hidraw_is_held: false,
            is_native: false,
        });
        assert_eq!(hold.wanted().unwrap().folder, Path::new("/a"));
        assert!(!hold.is_at_rest(), "the pads were not taken yet");
        hold.turn(std::iter::empty());
        assert!(!hold.is_at_rest(), "the game may not have noticed");
        std::thread::sleep(NOTICE);
        assert!(hold.is_at_rest());
        hold.let_go();
        assert!(hold.is_at_rest());
        assert!(hold.wanted().is_none());
        assert!(matches!(hold.lock().wish, Wish::Closed(_)));
        hold.let_go_now();
        assert!(matches!(hold.lock().wish, Wish::Nothing));
    }
}
