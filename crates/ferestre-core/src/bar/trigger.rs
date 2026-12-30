//! What opens the in-game bar: a controller button, a keyboard shortcut or
//! `ferestre bar toggle`. This is the part without a desktop in it; the
//! `ferestre-trigger` crate connects it to one.
//!
//! The Xbox button belongs to one process at a time, the bar's overlay or the
//! Library, so that one press is one action. [`XboxButton`] decides which,
//! with two locks beside the overlay's socket:
//!
//! ```text
//! button.lock     held by the process that acts on the button
//! button.bar      held by the overlay while it wants the button
//! trigger.sock    where the overlay takes `ferestre bar toggle`, and is told
//!                 that the shortcut in Settings has changed or that the chat
//!                 has to end
//! ```
//!
//! The Library holds the button whenever the overlay does not want it, and the
//! kernel gives it back if the overlay crashes.

use super::pads::{self, Sample};
use super::*;
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::net::UnixListener;

const TRIGGER_SOCKET: &str = "trigger.sock";
const BUTTON_LOCK: &str = "button.lock";
const BAR_WANTS: &str = "button.bar";
/// The longest the other end may take for the one message either sends.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

/// Steam Input shows a pad twice: itself, and a virtual one that repeats it a
/// little later. A press on another pad this soon after one ended is the same
/// press.
const ECHO: Duration = Duration::from_millis(250);
/// How long the button must have been left alone before it changes hands. Both
/// processes have then seen the last press, whoever acted on it.
const QUIET: Duration = Duration::from_millis(100);

/// What asked for the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// The Xbox button, or the combination chosen in its place.
    Controller,
    Shortcut,
    /// `ferestre bar toggle`.
    Command,
}

/// Open the bar, or close it if it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toggle {
    pub source: Source,
}

/// What opens the bar on a controller.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Button {
    /// The Xbox or PS button.
    #[default]
    Xbox,
    /// View and Menu together. Leaves the Xbox button to Steam.
    ViewMenu,
    /// Both sticks pressed in.
    Sticks,
    Off,
}

impl Button {
    pub const ALL: [Button; 4] = [Self::Xbox, Self::ViewMenu, Self::Sticks, Self::Off];

    /// Its name in `settings.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Xbox => "xbox",
            Self::ViewMenu => "view+menu",
            Self::Sticks => "sticks",
            Self::Off => "off",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|button| button.name() == name)
    }

    /// The buttons to hold together, as [`pads::Input::buttons`] has them.
    pub fn mask(self) -> Option<u16> {
        match self {
            Self::Xbox => Some(pads::GUIDE),
            Self::ViewMenu => Some(pads::VIEW | pads::MENU),
            Self::Sticks => Some(pads::LEFT_STICK | pads::RIGHT_STICK),
            Self::Off => None,
        }
    }
}

/// Finds presses of one button, or of several held together, over every pad.
#[derive(Debug)]
pub struct Presses {
    mask: u16,
    held: BTreeMap<i32, bool>,
    /// The pad whose press counted last, and when it was let go.
    last: Option<(i32, Option<Instant>)>,
    /// When the button last went down or up, on any pad.
    moved: Option<Instant>,
}

impl Presses {
    pub fn new(mask: u16) -> Self {
        Presses {
            mask,
            held: BTreeMap::new(),
            last: None,
            moved: None,
        }
    }

    /// The pad of a new press, if there is one. A button already held when its
    /// pad appears must be let go first.
    pub fn next(&mut self, samples: &[Sample], now: Instant) -> Option<i32> {
        let held = |sample: &Sample| sample.input.buttons & self.mask == self.mask;
        let mut up = Vec::new();
        self.held.retain(|id, was| {
            let there = samples.iter().any(|s| s.id == *id);
            if *was && !there {
                up.push(*id);
            }
            there
        });
        let mut down = Vec::new();
        for sample in samples {
            let held = held(sample);
            match self.held.insert(sample.id, held) {
                Some(false) if held => down.push(sample.id),
                Some(true) if !held => up.push(sample.id),
                None if held => self.moved = Some(now),
                _ => {}
            }
        }
        if !(up.is_empty() && down.is_empty()) {
            self.moved = Some(now);
        }
        if let Some((pad, released @ None)) = &mut self.last {
            if up.contains(pad) {
                *released = Some(now);
            }
        }
        let mut press = None;
        for id in down {
            let echo = self.last.is_some_and(|(pad, released)| {
                pad != id && released.is_none_or(|at| now.duration_since(at) < ECHO)
            });
            if !echo {
                self.last = Some((id, None));
                press = Some(id);
            }
        }
        press
    }

    /// Nobody holds the button, and nobody has for a moment.
    fn quiet(&self, now: Instant) -> bool {
        !self.held.values().any(|held| *held)
            && self.moved.is_none_or(|at| now.duration_since(at) >= QUIET)
    }
}

/// Which of the two an [`XboxButton`] is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Bar,
    Library,
}

/// One process's end of the Xbox button. Give it every sample of every pad,
/// also while the button is the other's: it has to know what is held when it
/// takes over.
pub struct XboxButton {
    owner: Owner,
    presses: Presses,
    /// `None` where there is no private runtime folder. There is no overlay
    /// then either, and the button is the Library's.
    claim: Option<Claim>,
}

struct Claim {
    button: Lock,
    bar: Lock,
}

impl XboxButton {
    pub fn new(runtime_dir: Option<&Path>, owner: Owner) -> Self {
        let claim = runtime_dir.and_then(|dir| {
            let root = private_root(dir).ok()?;
            Some(Claim {
                button: Lock::open(&root.join(BUTTON_LOCK)).ok()?,
                bar: Lock::open(&root.join(BAR_WANTS)).ok()?,
            })
        });
        XboxButton {
            owner,
            presses: Presses::new(pads::GUIDE),
            claim,
        }
    }

    /// The pad whose press this process is to act on now, if any. `wanted`
    /// says whether it has something to do with one: for the bar, while a game
    /// with the bar runs and the button is the one chosen for it.
    pub fn press(&mut self, samples: &[Sample], wanted: bool, now: Instant) -> Option<i32> {
        let press = self.presses.next(samples, now);
        let quiet = self.presses.quiet(now);
        let Some(claim) = &mut self.claim else {
            return press.filter(|_| wanted && self.owner == Owner::Library);
        };
        // The Library's own turn ends when the overlay asks for the button.
        let turn = match self.owner {
            Owner::Bar if wanted => {
                claim.bar.take();
                true
            }
            Owner::Bar => false,
            Owner::Library => wanted && !claim.bar.is_taken(),
        };
        if turn {
            claim.button.take();
        }
        let mine = claim.button.held;
        if !turn && quiet {
            claim.button.release();
            if self.owner == Owner::Bar {
                claim.bar.release();
            }
        }
        press.filter(|_| mine && wanted)
    }
}

/// A lock file kept open, so that trying it is one system call.
struct Lock {
    file: File,
    held: bool,
}

impl Lock {
    fn open(path: &Path) -> std::io::Result<Lock> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Lock { file, held: false })
    }

    fn flock(&self, operation: libc::c_int) -> bool {
        // Safety: a plain flock on a descriptor owned here.
        unsafe { libc::flock(self.file.as_raw_fd(), operation) == 0 }
    }

    fn take(&mut self) {
        self.held = self.held || self.flock(libc::LOCK_EX | libc::LOCK_NB);
    }

    fn release(&mut self) {
        if self.held {
            self.flock(libc::LOCK_UN);
            self.held = false;
        }
    }

    /// Whether another process holds it. Looking takes a shared lock for an
    /// instant; one who tries just then tries again at its next sample.
    fn is_taken(&self) -> bool {
        if self.flock(libc::LOCK_SH | libc::LOCK_NB) {
            self.flock(libc::LOCK_UN);
            return false;
        }
        true
    }
}

/// The overlay's end of `ferestre bar toggle` and of what the window tells it.
pub struct Commands {
    listener: UnixListener,
    socket: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Request {
    version: u32,
    #[serde(flatten)]
    ask: Ask,
}

/// What the overlay may be asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "kebab-case")]
enum Ask {
    Toggle(Toggle),
    /// Take the shortcut from Settings again.
    Shortcut,
    EndChat(ChatEnd),
}

/// Why the chat has to end, and a call in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "kebab-case")]
pub enum ChatEnd {
    /// The player turned the bar off, which a game that runs keeps.
    TurnedOff,
    /// This Player signs out. Without one it is the chat that games without a
    /// Player share, and as it may be anybody, no running game keeps lists.
    SignedOut { player: Option<String> },
}

#[derive(Serialize, Deserialize)]
struct Answer {
    version: u32,
    /// What became of the shortcut, when that was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut: Option<ShortcutState>,
}

impl Commands {
    /// Listen in this login's `XDG_RUNTIME_DIR`, and call, from a thread of
    /// this module's, `act` for each toggle, `end_chat` when the chat has to
    /// end, and `shortcut` when the setting has changed. Only for the process
    /// that is the login's overlay: it takes the place of whatever listened
    /// before.
    pub fn listen(
        runtime_dir: &Path,
        act: impl Fn(Toggle) + Send + 'static,
        end_chat: impl Fn(ChatEnd) + Send + 'static,
        shortcut: impl Fn() -> Option<ShortcutState> + Send + 'static,
    ) -> std::io::Result<Commands> {
        let socket = private_root(runtime_dir)?.join(TRIGGER_SOCKET);
        match std::fs::remove_file(&socket) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        let accepting = listener.try_clone()?;
        std::thread::Builder::new()
            .name("bar-commands".into())
            .spawn(move || {
                // Ends when `drop` shuts the socket down.
                while let Ok((stream, _)) = accepting.accept() {
                    if is_own(&stream) {
                        serve(&stream, &act, &end_chat, &shortcut);
                    }
                }
            })?;
        Ok(Commands { listener, socket })
    }
}

fn serve(
    stream: &UnixStream,
    act: &impl Fn(Toggle),
    end_chat: &impl Fn(ChatEnd),
    shortcut: &impl Fn() -> Option<ShortcutState>,
) {
    if stream.set_write_timeout(Some(ANSWER_WITHIN)).is_err() {
        return;
    }
    let line = Lines::new(stream).next(Some(Instant::now() + ANSWER_WITHIN));
    let request = line.and_then(|line| serde_json::from_slice::<Request>(&line).ok());
    if let Some(request) = request.filter(|request| request.version == VERSION) {
        let shortcut = match request.ask {
            Ask::Toggle(toggle) => {
                act(toggle);
                None
            }
            Ask::EndChat(why) => {
                end_chat(why);
                None
            }
            Ask::Shortcut => shortcut(),
        };
        let version = VERSION;
        let _ = send(stream, &Answer { version, shortcut });
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
        launch::shut_down(&self.listener);
    }
}

/// Ask the running overlay to open or close the bar. An error of kind
/// `NotFound` when there is none, which is so while no game has the bar.
pub fn request_toggle(runtime_dir: &Path) -> std::io::Result<()> {
    let source = Source::Command;
    request(runtime_dir, Ask::Toggle(Toggle { source })).map(drop)
}

/// Have the running overlay take the shortcut from Settings again. What came
/// of it, if the overlay is the one to say: on X11, where it holds the key.
/// An error of kind `NotFound` when there is no overlay.
pub fn request_shortcut(runtime_dir: &Path) -> std::io::Result<Option<ShortcutState>> {
    request(runtime_dir, Ask::Shortcut).map(|answer| answer.shortcut)
}

/// Have the running overlay end its chat. It answers before the chat's program
/// is gone. An error of kind `NotFound` when there is no overlay, and so no
/// chat.
pub fn request_end_chat(runtime_dir: &Path, why: ChatEnd) -> std::io::Result<()> {
    request(runtime_dir, Ask::EndChat(why)).map(drop)
}

fn request(runtime_dir: &Path, ask: Ask) -> std::io::Result<Answer> {
    use std::io::ErrorKind;
    let socket = root(runtime_dir).join(TRIGGER_SOCKET);
    let stream = UnixStream::connect(socket).map_err(|e| match e.kind() {
        // A socket nobody listens on is what a crashed overlay leaves.
        ErrorKind::ConnectionRefused => ErrorKind::NotFound.into(),
        _ => e,
    })?;
    if !is_own(&stream) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    stream.set_write_timeout(Some(ANSWER_WITHIN))?;
    let version = VERSION;
    send(&stream, &Request { version, ask })?;
    let answer = Lines::new(&stream)
        .next(Some(Instant::now() + ANSWER_WITHIN))
        .ok_or(ErrorKind::TimedOut)?;
    match version_of(&answer) {
        Some(VERSION) => Ok(serde_json::from_slice(&answer)?),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

/// A key with modifiers, such as `Super+Shift+G`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
    /// The key's X11 and xkb name: `g`, `F7`, `Page_Up`.
    key: String,
    /// Its keysym, unshifted.
    pub keysym: u32,
}

/// Keys that are not a letter, a digit or a function key: as written, xkb's
/// name and the keysym.
const NAMED_KEYS: &[(&str, &str, u32)] = &[
    ("Tab", "Tab", 0xff09),
    ("Space", "space", 0x20),
    ("Home", "Home", 0xff50),
    ("End", "End", 0xff57),
    ("Insert", "Insert", 0xff63),
    ("Delete", "Delete", 0xffff),
    ("PageUp", "Page_Up", 0xff55),
    ("PageDown", "Page_Down", 0xff56),
    ("Pause", "Pause", 0xff13),
];

impl Shortcut {
    /// Super+G, as on Windows, is taken on some desktops (KWin's grid view).
    pub const DEFAULT: &str = "Super+Shift+G";

    /// `None` for anything that is not a known key after its modifiers. A
    /// letter, a digit and the like need Ctrl, Alt or Super: without one the
    /// key would no longer reach the game.
    pub fn parse(text: &str) -> Option<Shortcut> {
        let mut parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let name = parts.pop()?;
        let mut shortcut = Shortcut {
            ctrl: false,
            alt: false,
            shift: false,
            logo: false,
            key: String::new(),
            keysym: 0,
        };
        for part in parts {
            let set = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut shortcut.ctrl,
                "alt" => &mut shortcut.alt,
                "shift" => &mut shortcut.shift,
                "super" | "meta" | "win" | "logo" => &mut shortcut.logo,
                _ => return None,
            };
            if std::mem::replace(set, true) {
                return None;
            }
        }
        let upper = name.to_ascii_uppercase();
        let function = upper
            .strip_prefix('F')
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (1..=24).contains(n));
        let (key, keysym) = if let Some(n) = function {
            (format!("F{n}"), 0xffbe + n - 1)
        } else if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() {
            let key = name.to_ascii_lowercase();
            let keysym = u32::from(key.as_bytes()[0]);
            (key, keysym)
        } else {
            let (_, xkb, keysym) = NAMED_KEYS
                .iter()
                .find(|(written, ..)| written.eq_ignore_ascii_case(name))?;
            (xkb.to_string(), *keysym)
        };
        shortcut.key = key;
        shortcut.keysym = keysym;
        let alone = function.is_some() || shortcut.key == "Pause";
        (alone || shortcut.ctrl || shortcut.alt || shortcut.logo).then_some(shortcut)
    }

    /// As the desktop portal wants it, `LOGO+SHIFT+g`.
    pub fn for_portal(&self) -> String {
        self.with_modifiers("CTRL", "ALT", "SHIFT", "LOGO", &self.key)
    }

    fn with_modifiers(&self, ctrl: &str, alt: &str, shift: &str, logo: &str, key: &str) -> String {
        [
            (self.ctrl, ctrl),
            (self.alt, alt),
            (self.logo, logo),
            (self.shift, shift),
        ]
        .into_iter()
        .filter_map(|(set, name)| set.then_some(name))
        .chain([key])
        .collect::<Vec<_>>()
        .join("+")
    }
}

impl std::fmt::Display for Shortcut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let named = NAMED_KEYS.iter().find(|(_, xkb, _)| *xkb == self.key);
        let key = named.map_or_else(
            || self.key.to_ascii_uppercase(),
            |(name, ..)| name.to_string(),
        );
        f.write_str(&self.with_modifiers("Ctrl", "Alt", "Shift", "Super", &key))
    }
}

const SHORTCUT_FILE: &str = "in-game-bar-shortcut.json";

/// What became of the keyboard shortcut the last time it was set up, for
/// Settings to show and for the overlay to know whether the player has agreed
/// to it. Kept apart for each giver, which names an X server or one desktop's
/// shortcut service: a yes to one is not a yes to another.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutState {
    /// The keys the desktop gave it, in the desktop's own words.
    pub keys: Option<String>,
    /// Why there are none.
    pub problem: Option<String>,
}

impl ShortcutState {
    /// `None` before the first time with this giver.
    pub fn load(state_dir: &Path, giver: &str) -> Option<ShortcutState> {
        Self::all(state_dir).remove(giver)
    }

    pub fn save(&self, state_dir: &Path, giver: &str) -> anyhow::Result<()> {
        let mut all = Self::all(state_dir);
        if all.get(giver) == Some(self) {
            return Ok(());
        }
        all.insert(giver.into(), self.clone());
        crate::cache::write(&state_dir.join(SHORTCUT_FILE), &serde_json::to_vec(&all)?)
    }

    fn all(state_dir: &Path) -> BTreeMap<String, ShortcutState> {
        std::fs::read(state_dir.join(SHORTCUT_FILE))
            .ok()
            .and_then(|file| serde_json::from_slice(&file).ok())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::pads::Input;
    use super::*;

    fn pad(id: i32, buttons: u16) -> Sample {
        Sample {
            id,
            kind: 0,
            copy: false,
            kept: pads::Kept::No,
            input: Input {
                buttons,
                ..Input::default()
            },
        }
    }

    /// A clock that starts now and only moves when told.
    struct Clock(Instant);
    impl Clock {
        fn after(&mut self, ms: u64) -> Instant {
            self.0 += Duration::from_millis(ms);
            self.0
        }
    }

    #[test]
    fn a_press_counts_once_and_not_when_the_pad_arrives_with_it() {
        let mut clock = Clock(Instant::now());
        let mut presses = Presses::new(pads::GUIDE);
        let mut next = |held: Option<bool>| {
            let samples: Vec<_> = held
                .map(|held| pad(1, if held { pads::GUIDE } else { pads::A }))
                .into_iter()
                .collect();
            presses.next(&samples, clock.after(20))
        };
        assert_eq!(next(Some(true)), None, "held when it was plugged in");
        assert_eq!(next(Some(false)), None);
        assert_eq!(next(Some(true)), Some(1));
        assert_eq!(next(Some(true)), None);
        assert_eq!(next(Some(false)), None);
        assert_eq!(next(Some(true)), Some(1), "a quick second press");
        assert_eq!(next(None), None);
        assert_eq!(next(Some(true)), None, "plugged in again, still held");
        assert_eq!(next(Some(false)), None);
        assert_eq!(next(Some(true)), Some(1));
    }

    #[test]
    fn steams_copy_of_a_press_is_not_another_one() {
        const G: u16 = pads::GUIDE;
        // The pad, Steam's virtual one, milliseconds since the last sample.
        for (name, steps) in [
            ("at once", vec![(G, G, 20), (0, 0, 60)]),
            (
                "later",
                vec![(G, 0, 20), (G, G, 20), (0, G, 60), (0, 0, 20)],
            ),
            (
                "first",
                vec![(0, G, 20), (G, G, 20), (G, 0, 60), (0, 0, 20)],
            ),
            (
                "after a tap",
                vec![(G, 0, 20), (0, 0, 40), (0, G, 40), (0, 0, 60)],
            ),
            ("on release", vec![(G, 0, 20), (0, G, 900), (0, 0, 60)]),
        ] {
            let mut clock = Clock(Instant::now());
            let mut presses = Presses::new(G);
            presses.next(&[pad(1, 0), pad(2, 0)], clock.after(0));
            for round in 0..3 {
                let count = steps
                    .iter()
                    .filter(|(real, copy, ms)| {
                        presses
                            .next(&[pad(1, *real), pad(2, *copy)], clock.after(*ms))
                            .is_some()
                    })
                    .count();
                assert_eq!(count, 1, "{name}, press {round}");
                clock.after(400);
            }
        }
        // Another player's press, on its own, is one.
        let mut clock = Clock(Instant::now());
        let mut presses = Presses::new(G);
        presses.next(&[pad(1, 0), pad(2, 0)], clock.after(0));
        assert_eq!(
            presses.next(&[pad(1, G), pad(2, 0)], clock.after(20)),
            Some(1)
        );
        presses.next(&[pad(1, 0), pad(2, 0)], clock.after(20));
        assert_eq!(
            presses.next(&[pad(1, 0), pad(2, G)], clock.after(400)),
            Some(2)
        );
    }

    #[test]
    fn a_combination_needs_all_of_it() {
        let mut clock = Clock(Instant::now());
        let mut presses = Presses::new(Button::ViewMenu.mask().unwrap());
        let mut next = |buttons| presses.next(&[pad(1, buttons)], clock.after(20));
        assert_eq!(next(0), None);
        assert_eq!(next(pads::VIEW), None);
        assert_eq!(next(pads::VIEW | pads::MENU | pads::A), Some(1));
        assert_eq!(next(pads::MENU), None);
        assert_eq!(next(pads::VIEW | pads::MENU), Some(1));
    }

    /// Both processes, each sampling in turn, as they do.
    struct Both {
        bar: XboxButton,
        library: XboxButton,
        clock: Clock,
    }

    impl Both {
        fn new(run: &Path) -> Both {
            Both {
                bar: XboxButton::new(Some(run), Owner::Bar),
                library: XboxButton::new(Some(run), Owner::Library),
                clock: Clock(Instant::now()),
            }
        }

        /// Who acted, over some time with the button so and a game or none.
        fn run(&mut self, held: bool, game: bool, ms: u64) -> Vec<Owner> {
            let samples = [pad(1, if held { pads::GUIDE } else { 0 })];
            let mut acted = Vec::new();
            for step in 0..ms.div_ceil(8) {
                let now = self.clock.after(8);
                if step % 2 == 0 && self.bar.press(&samples, game, now).is_some() {
                    acted.push(Owner::Bar);
                }
                if step % 3 == 0 && self.library.press(&samples, true, now).is_some() {
                    acted.push(Owner::Library);
                }
            }
            acted
        }
    }

    #[test]
    fn the_button_is_the_bars_while_a_game_runs_and_the_librarys_otherwise() {
        let run = tempfile::tempdir().unwrap();
        let mut both = Both::new(run.path());
        both.run(false, false, 200);
        assert_eq!(both.run(true, false, 80), [Owner::Library]);
        assert_eq!(both.run(false, false, 200), []);
        // A game starts.
        assert_eq!(both.run(false, true, 100), []);
        for _ in 0..3 {
            assert_eq!(both.run(true, true, 80), [Owner::Bar]);
            assert_eq!(both.run(false, true, 80), []);
        }
        // And ends.
        assert_eq!(both.run(false, false, 200), []);
        assert_eq!(both.run(true, false, 80), [Owner::Library]);
    }

    /// The game starts or ends at every point of a press, and still nobody
    /// acts twice.
    #[test]
    fn a_press_while_the_button_changes_hands_is_never_two_actions() {
        for starting in [true, false] {
            for at in (0..400).step_by(8) {
                let run = tempfile::tempdir().unwrap();
                let mut both = Both::new(run.path());
                both.run(false, !starting, 200);
                let mut acted = Vec::new();
                for ms in (0..600).step_by(8) {
                    let game = (ms >= at) == starting;
                    acted.extend(both.run((200..280).contains(&ms), game, 8));
                }
                assert!(acted.len() <= 1, "{starting} {at}: {acted:?}");
                // Lost only when the change falls on the press itself.
                if !(100..=300).contains(&at) {
                    assert_eq!(acted.len(), 1, "{starting} {at}");
                }
            }
        }
    }

    #[test]
    fn a_crashed_overlay_gives_the_button_back() {
        let run = tempfile::tempdir().unwrap();
        let mut both = Both::new(run.path());
        both.run(false, true, 200);
        assert_eq!(both.run(true, true, 80), [Owner::Bar]);
        // Its descriptors close, as they do when a process dies.
        both.bar = XboxButton::new(None, Owner::Bar);
        both.run(false, true, 200);
        assert_eq!(both.run(true, true, 80), [Owner::Library]);
    }

    #[test]
    fn a_command_reaches_the_overlay_and_is_refused_without_one() {
        let run = tempfile::tempdir().unwrap();
        let kind = |result: std::io::Result<()>| result.unwrap_err().kind();
        assert_eq!(
            kind(request_toggle(run.path())),
            std::io::ErrorKind::NotFound
        );
        let (sender, received) = std::sync::mpsc::channel();
        let state = ShortcutState {
            keys: Some("F9".into()),
            problem: None,
        };
        let answer = state.clone();
        let (ending, ended) = std::sync::mpsc::channel();
        let commands = Commands::listen(
            run.path(),
            move |toggle| {
                let _ = sender.send(toggle);
            },
            move |why| {
                let _ = ending.send(why);
            },
            move || Some(answer.clone()),
        )
        .unwrap();
        assert_eq!(request_shortcut(run.path()).unwrap(), Some(state));
        let signed_out = |player| ChatEnd::SignedOut { player };
        for why in [
            ChatEnd::TurnedOff,
            signed_out(None),
            signed_out(Some("ab12".into())),
        ] {
            request_end_chat(run.path(), why.clone()).unwrap();
            assert_eq!(ended.try_recv(), Ok(why));
        }
        assert!(received.try_recv().is_err(), "none of that is a toggle");
        request_toggle(run.path()).unwrap();
        let toggle = Toggle {
            source: Source::Command,
        };
        assert_eq!(received.try_recv(), Ok(toggle));
        // Not a request: no answer, and the next one still gets through.
        let stream = UnixStream::connect(root(run.path()).join(TRIGGER_SOCKET)).unwrap();
        (&stream)
            .write_all(b"{\"version\":9,\"ask\":\"toggle\",\"source\":\"command\"}\n")
            .unwrap();
        assert_eq!(Lines::new(&stream).next(None), None);
        assert!(received.try_recv().is_err());
        request_toggle(run.path()).unwrap();
        assert_eq!(received.try_recv(), Ok(toggle));
        drop(commands);
        assert_eq!(
            kind(request_toggle(run.path())),
            std::io::ErrorKind::NotFound
        );
        // What a crash leaves behind.
        drop(UnixListener::bind(root(run.path()).join(TRIGGER_SOCKET)).unwrap());
        assert_eq!(
            kind(request_toggle(run.path())),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn shortcuts_are_read_written_and_named_for_the_portal() {
        for (text, shown, portal, keysym) in [
            (Shortcut::DEFAULT, "Super+Shift+G", "LOGO+SHIFT+g", 0x67),
            ("shift + meta+g", "Super+Shift+G", "LOGO+SHIFT+g", 0x67),
            ("ctrl+Alt+f12", "Ctrl+Alt+F12", "CTRL+ALT+F12", 0xffc9),
            ("F7", "F7", "F7", 0xffc4),
            ("Alt+pageup", "Alt+PageUp", "ALT+Page_Up", 0xff55),
            ("Super+2", "Super+2", "LOGO+2", 0x32),
        ] {
            let shortcut = Shortcut::parse(text).unwrap();
            assert_eq!(shortcut.to_string(), shown);
            assert_eq!(shortcut.for_portal(), portal);
            assert_eq!(shortcut.keysym, keysym);
        }
        for bad in [
            "",
            "G",
            "Shift+G",
            "Super+",
            "Super+Super+G",
            "Hyper+G",
            "Super+F25",
            "Super+é",
        ] {
            assert_eq!(Shortcut::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn button_choices_keep_their_names() {
        for button in Button::ALL {
            assert_eq!(Button::from_name(button.name()), Some(button));
        }
        assert_eq!(Button::from_name("guide"), None);
        assert_eq!(Button::Off.mask(), None);
    }

    #[test]
    fn the_shortcuts_state_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ShortcutState::load(dir.path(), "x11"), None);
        let state = ShortcutState {
            keys: Some("Meta+Shift+G".into()),
            problem: None,
        };
        state.save(dir.path(), "x11").unwrap();
        assert_eq!(ShortcutState::load(dir.path(), "x11"), Some(state.clone()));
        assert_eq!(ShortcutState::load(dir.path(), "portal:KDE"), None);
        let refused = ShortcutState::default();
        refused.save(dir.path(), "portal:KDE").unwrap();
        assert_eq!(ShortcutState::load(dir.path(), "x11"), Some(state));
        assert_eq!(ShortcutState::load(dir.path(), "portal:KDE"), Some(refused));
    }
}
