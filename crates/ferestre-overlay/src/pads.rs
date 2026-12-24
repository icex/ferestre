//! Turns what the controllers hold into steps through the bar.
//!
//! SDL wants to be used from one thread. In the login's bar that is the one
//! that waits for the button which opens the bar (ferestre-trigger), so what
//! it reads comes here through a [`Feed`]. A test's bar has no such thread, and
//! reads the pads itself while it is open. Keeping the input from the game is
//! the runtime's part, see pause.rs. Where the runtime cannot, that thread does
//! it, see ferestre_core::bar::hold.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferestre_core::bar::hold::Hold;
use ferestre_core::bar::pads::{self, Input, Kept, Sample};

const BUTTONS: [(u16, Press); 8] = [
    (pads::A, Press::A),
    (pads::B, Press::B),
    (pads::X, Press::X),
    (pads::Y, Press::Y),
    (pads::VIEW, Press::View),
    (pads::MENU, Press::Menu),
    (pads::LB, Press::Lb),
    (pads::RB, Press::Rb),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    View,
    Menu,
    PageUp,
    PageDown,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Family {
    #[default]
    Xbox,
    PlayStation,
    Nintendo,
}

impl Family {
    fn from_sdl_type(kind: i32) -> Self {
        match kind {
            3 | 4 | 7 => Family::PlayStation,
            5 | 11..=13 => Family::Nintendo,
            _ => Family::Xbox,
        }
    }

    /// What is printed on the button. SDL goes by that as well, so A is the one
    /// on the right on a Nintendo pad.
    pub fn label(self, press: Press) -> &'static str {
        use Press::*;
        match (self, press) {
            (Family::PlayStation, A) => "✕",
            (Family::PlayStation, B) => "○",
            (Family::PlayStation, X) => "□",
            (Family::PlayStation, Y) => "△",
            (Family::Xbox, Lb) => "LB",
            (Family::Xbox, Rb) => "RB",
            (Family::PlayStation, Lb) => "L1",
            (Family::PlayStation, Rb) => "R1",
            (Family::Nintendo, Lb) => "L",
            (Family::Nintendo, Rb) => "R",
            (Family::Nintendo, Menu) => "+",
            (Family::PlayStation, Menu) => "Options",
            (Family::Xbox, Menu) => "☰",
            (_, A) => "A",
            (_, B) => "B",
            (_, X) => "X",
            (_, Y) => "Y",
            _ => "",
        }
    }
}

/// How far the left stick is pushed.
fn length(input: Input) -> f64 {
    f64::from(input.x).hypot(f64::from(input.y))
}

/// What is held on either of two pads.
fn join(one: Input, other: Input) -> Input {
    let further = if length(other) > length(one) {
        other
    } else {
        one
    };
    Input {
        buttons: one.buttons | other.buttons,
        x: further.x,
        y: further.y,
        left: one.left.max(other.left),
        right: one.right.max(other.right),
    }
}

/// Steam Input shows a pad to other programs a second time, as a pad of its
/// own that can name the buttons in another way. How far apart the same press
/// can come from the two.
const COPY_DELAY: Duration = Duration::from_millis(60);

/// The pads that only we get. What the game gets too must not steer the bar,
/// and the copy of such a pad does the same as the pad.
fn kept(pads: &[Sample]) -> Vec<Sample> {
    let is_refused = |pad: &Sample| !pad.copy && pad.kept == Kept::Refused;
    let refused = pads.iter().any(is_refused);
    let is_kept = |pad: &&Sample| pad.kept == Kept::Yes && !(pad.copy && refused);
    pads.iter().filter(is_kept).copied().collect()
}

/// All pads as one, so that a press that two of them show counts once.
#[derive(Default)]
struct Joined {
    known: BTreeSet<i32>,
    mapper: Mapper,
    /// When a button last went down, and whether on Steam's copy.
    last: Option<(bool, Instant)>,
}

impl Joined {
    /// What is down on a pad that was not there before is not a press.
    fn meet(&mut self, pads: &[Sample]) {
        self.known.retain(|id| pads.iter().any(|pad| pad.id == *id));
        for pad in pads {
            if self.known.insert(pad.id) {
                self.mapper.add(pad.input);
            }
        }
    }

    fn presses(&mut self, pads: &[Sample], now: Instant) -> Vec<(Family, Press)> {
        let joined = pads
            .iter()
            .fold(Input::default(), |all, pad| join(all, pad.input));
        let before = self.mapper.before;
        let presses = self.mapper.presses(joined, now);
        presses
            .into_iter()
            .filter_map(|press| {
                let button = BUTTONS.iter().find(|(_, other)| *other == press);
                let shows = |pad: &&Sample| match button {
                    Some((button, _)) => pad.input.buttons & !before & button != 0,
                    None => direction(pad.input) == Some(press),
                };
                // The player holds the pad itself, not Steam's copy.
                let pad = pads
                    .iter()
                    .filter(shows)
                    .min_by_key(|pad| pad.copy)
                    .or_else(|| pads.iter().min_by_key(|pad| pad.copy))?;
                if button.is_some() {
                    let again = self.last.is_some_and(|(was_copy, at)| {
                        was_copy != pad.copy && now.duration_since(at) < COPY_DELAY
                    });
                    if again {
                        return None;
                    }
                    self.last = Some((pad.copy, now));
                }
                Some((Family::from_sdl_type(pad.kind), press))
            })
            .collect()
    }
}

/// Turns what is held into presses, with a repeat for directions.
#[derive(Default)]
struct Mapper {
    /// The buttons that open and close the bar together, if it is two of its
    /// own. Pressing one alone counts once it is let go.
    pair: u16,
    /// They have been down together, or since before the bar opened.
    paired: bool,
    before: u16,
    direction: Option<Press>,
    repeat: Option<Instant>,
    repeats: u32,
}

impl Mapper {
    fn add(&mut self, input: Input) {
        self.before |= input.buttons;
        self.paired |= input.buttons & self.pair != 0;
        self.direction = self.direction.or(direction(input));
    }

    fn presses(&mut self, input: Input, now: Instant) -> Vec<Press> {
        let held = input.buttons;
        let mut new = held & !self.before & !self.pair;
        self.paired |= self.pair != 0 && held & self.pair == self.pair;
        if !self.paired {
            new |= self.before & !held & self.pair;
        } else if held & self.pair == 0 {
            self.paired = false;
        }
        let mut presses: Vec<_> = BUTTONS
            .iter()
            .filter(|(button, _)| new & button != 0)
            .map(|(_, press)| *press)
            .collect();
        let direction = direction(input);
        if direction != self.direction {
            presses.extend(direction);
            self.repeat = direction.map(|_| now + Duration::from_millis(400));
            self.repeats = 0;
        } else if self.repeat.is_some_and(|at| now >= at) {
            presses.extend(direction);
            self.repeats += 1;
            // Faster after a while: lists are long.
            let next = if self.repeats < 10 { 120 } else { 70 };
            self.repeat = Some(now + Duration::from_millis(next));
        }
        self.before = held;
        self.direction = direction;
        presses
    }
}

/// Tells use from a pad that only lies there: a button that goes down, or a
/// stick or trigger that is moved. Not one that drifts or is held down by
/// something, however far.
#[derive(Default)]
struct Use {
    before: u16,
    /// The sticks and triggers when they last moved clearly.
    axes: [f64; 4],
}

impl Use {
    fn seen(&mut self, input: Input) -> bool {
        const CLEAR: f64 = 0.25;
        let axes = [input.x, input.y, input.left, input.right].map(|n| f64::from(n) / 32767.0);
        let moved = self
            .axes
            .iter()
            .zip(axes)
            .any(|(from, to)| (from - to).abs() > CLEAR);
        if moved {
            self.axes = axes;
        }
        let pressed = input.buttons & !self.before != 0;
        self.before = input.buttons;
        moved || pressed
    }
}

fn direction(input: Input) -> Option<Press> {
    let held = |button: u16| input.buttons & button != 0;
    // The larger one, so that a diagonal does not flicker between the two.
    let (x, y) = (i32::from(input.x), i32::from(input.y));
    let (across, along) = (x.abs() > 18000 && x.abs() > y.abs(), y.abs() > 18000);
    if held(pads::UP) {
        Some(Press::Up)
    } else if held(pads::DOWN) {
        Some(Press::Down)
    } else if held(pads::LEFT) || (across && x < 0) {
        Some(Press::Left)
    } else if held(pads::RIGHT) || across {
        Some(Press::Right)
    } else if along {
        Some(if y < 0 { Press::Up } else { Press::Down })
    } else if input.left > 16000 {
        Some(Press::PageUp)
    } else if input.right > 16000 {
        Some(Press::PageDown)
    } else {
        None
    }
}

/// What a stick is pushed to, from -1 to 1, with nothing around the middle.
fn stick(input: Input) -> (f64, f64) {
    const REST: f64 = 0.2;
    let (x, y) = (f64::from(input.x) / 32767.0, f64::from(input.y) / 32767.0);
    let length = x.hypot(y);
    if length < REST {
        return (0.0, 0.0);
    }
    let speed = ((length.min(1.0) - REST) / (1.0 - REST)).powi(2) / length;
    (x * speed, y * speed)
}

/// What came from the pads since the last look.
#[derive(Default)]
pub struct Events {
    pub presses: Vec<(Family, Press)>,
    /// The left stick that is pushed the furthest.
    pub stick: (f64, f64),
    /// Somebody did something with a pad.
    pub used: bool,
}

type Look = (Instant, Vec<Sample>);

/// What the thread that reads the pads has seen of them.
#[derive(Default)]
pub struct Feed(Mutex<Seen>);

#[derive(Default)]
struct Seen {
    now: Vec<Sample>,
    /// What changed since the bar last looked, while it is open. A press must
    /// not get lost when the main loop is busy.
    changes: Option<Vec<Look>>,
    /// Nothing more comes: there is no SDL.
    ended: bool,
}

/// The thread's end of it.
pub struct Writer(Arc<Feed>);

impl Feed {
    /// More than any player does while the bar is busy.
    const MOST: usize = 2000;

    pub fn writer(self: &Arc<Self>) -> Writer {
        Writer(self.clone())
    }

    fn lock(&self) -> MutexGuard<'_, Seen> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps changes from now on. What is held now, unless there is no SDL.
    fn listen(&self) -> Option<Vec<Sample>> {
        let mut seen = self.lock();
        seen.changes = (!seen.ended).then(Vec::new);
        seen.changes.is_some().then(|| seen.now.clone())
    }

    /// Every change since the last time, or else what is held now.
    fn take(&self) -> Vec<Look> {
        let mut seen = self.lock();
        let changes = seen.changes.replace(Vec::new()).unwrap_or_default();
        if changes.is_empty() {
            return vec![(Instant::now(), seen.now.clone())];
        }
        changes
    }
}

impl Writer {
    pub fn add(&self, pads: &[Sample]) {
        let mut seen = self.0.lock();
        if seen.now == pads {
            return;
        }
        seen.now = pads.to_vec();
        if let Some(changes) = &mut seen.changes {
            if changes.len() < Feed::MOST {
                changes.push((Instant::now(), pads.to_vec()));
            }
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.0.lock().ended = true;
    }
}

/// Where the bar gets its pads from.
pub enum Source {
    Shared(Arc<Feed>),
    /// SDL, for as long as the bar is open.
    Own(Hold),
}

enum Reader {
    Shared(Arc<Feed>),
    Own(pads::Pads, Hold),
}

/// The pads while the bar is open.
pub struct Pads {
    reader: Reader,
    /// Only those that we keep from the game count.
    only_kept: bool,
    refused: bool,
    family: Option<Family>,
    joined: Joined,
    used: Use,
}

impl Source {
    /// Nothing without SDL. `pair`: see [`Mapper`]. `only_kept`: the game gets
    /// what a pad does unless we keep it from the game.
    pub fn open(&self, pair: u16, only_kept: bool) -> Option<Pads> {
        let (reader, held) = match self {
            Source::Shared(feed) => (Reader::Shared(feed.clone()), feed.listen()?),
            Source::Own(hold) => {
                let mut pads = pads::Pads::load()?;
                let held = pads.sample_for_bar(hold);
                (Reader::Own(pads, hold.clone()), held)
            }
        };
        let mut pads = Pads {
            reader,
            only_kept,
            refused: false,
            family: None,
            joined: Joined::default(),
            used: Use::default(),
        };
        pads.joined.mapper.pair = pair;
        pads.look(&held, Instant::now(), false);
        Some(pads)
    }
}

impl Pads {
    pub fn family(&self) -> Option<Family> {
        self.family
    }

    /// There are pads, but none that can be kept from the game.
    pub fn are_refused(&self) -> bool {
        self.refused
    }

    /// While the stick is a pointer it is not a direction too.
    pub fn poll(&mut self, pointer: bool) -> Events {
        let looks = match &mut self.reader {
            Reader::Shared(feed) => feed.take(),
            Reader::Own(pads, hold) => vec![(Instant::now(), pads.sample_for_bar(hold))],
        };
        let mut all = Events::default();
        for (at, held) in looks {
            let events = self.look(&held, at, pointer);
            all.presses.extend(events.presses);
            all.stick = events.stick;
            all.used |= events.used;
        }
        all
    }

    fn look(&mut self, all: &[Sample], now: Instant, pointer: bool) -> Events {
        let mut steps = if self.only_kept {
            kept(all)
        } else {
            all.to_vec()
        };
        let is_refused = |pad: &Sample| pad.kept == Kept::Refused;
        self.refused = self.only_kept && steps.is_empty() && all.iter().any(is_refused);
        self.joined.meet(&steps);
        // One that is about to be taken from the game counts here already.
        let usable = all.iter().filter(|pad| !self.refused && !is_refused(pad));
        let own = usable.min_by_key(|pad| pad.copy);
        self.family = own.map(|pad| Family::from_sdl_type(pad.kind));
        let joined = steps
            .iter()
            .fold(Input::default(), |all, pad| join(all, pad.input));
        if pointer {
            for pad in &mut steps {
                (pad.input.x, pad.input.y) = (0, 0);
            }
        }
        Events {
            presses: self.joined.presses(&steps, now),
            stick: stick(joined),
            used: self.used.seen(joined),
        }
    }
}

impl Drop for Pads {
    fn drop(&mut self) {
        if let Reader::Shared(feed) = &self.reader {
            feed.lock().changes = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(buttons: u16) -> Input {
        Input {
            buttons,
            ..Input::default()
        }
    }

    /// An Xbox pad.
    fn pad(buttons: u16) -> Sample {
        Sample {
            id: 1,
            kind: 2,
            copy: false,
            kept: Kept::No,
            input: held(buttons),
        }
    }

    const XBOX: Family = Family::Xbox;

    #[test]
    fn a_button_held_while_opening_is_not_a_press() {
        let now = Instant::now();
        let mut joined = Joined::default();
        let both = [pad(pads::A | pads::DOWN)];
        joined.meet(&both);
        assert_eq!(joined.presses(&both, now), []);
        assert_eq!(
            joined.presses(&both, now + Duration::from_secs(2)),
            [],
            "nor does it repeat"
        );
        assert_eq!(joined.presses(&[pad(0)], now), []);
        assert_eq!(joined.presses(&[pad(pads::A)], now), [(XBOX, Press::A)]);
        assert_eq!(joined.presses(&[pad(pads::A)], now), []);
        // The same for a pad that is connected later.
        let second = Sample {
            id: 2,
            ..pad(pads::B)
        };
        let pads = [pad(pads::A), second];
        joined.meet(&pads);
        assert_eq!(joined.presses(&pads, now), []);
    }

    #[test]
    fn steams_copy_of_a_pad_does_not_press_twice() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let pads = |own: u16, copy: u16| {
            [
                Sample {
                    id: 2,
                    copy: true,
                    ..pad(copy)
                },
                Sample {
                    kind: 5,
                    ..pad(own)
                },
            ]
        };
        let mut joined = Joined::default();
        let own = |press| vec![(Family::Nintendo, press)];
        let (right, a, b, x, y) = (pads::RIGHT, pads::A, pads::B, pads::X, pads::Y);
        assert_eq!(joined.presses(&pads(right, 0), at(0)), own(Press::Right));
        assert_eq!(joined.presses(&pads(right, right), at(4)), []);
        assert_eq!(joined.presses(&pads(0, right), at(90)), []);
        assert_eq!(joined.presses(&pads(0, 0), at(94)), []);
        // The copy calls the same button B.
        assert_eq!(joined.presses(&pads(a, 0), at(200)), own(Press::A));
        assert_eq!(joined.presses(&pads(a, b), at(208)), []);
        assert_eq!(joined.presses(&pads(0, 0), at(300)), []);
        // Quick presses on the pad itself all count.
        assert_eq!(joined.presses(&pads(x, x), at(310)), own(Press::X));
        assert_eq!(joined.presses(&pads(0, 0), at(330)), []);
        assert_eq!(joined.presses(&pads(y, y), at(350)), own(Press::Y));
        assert_eq!(joined.presses(&pads(0, 0), at(500)), []);
        // Where only the copy says anything, it counts.
        let copy = vec![(XBOX, Press::B)];
        assert_eq!(joined.presses(&pads(0, b), at(700)), copy);
    }

    #[test]
    fn a_direction_repeats_and_a_button_does_not() {
        let start = Instant::now();
        let mut mapper = Mapper::default();
        let at = |ms| start + Duration::from_millis(ms);
        let pushed = Input {
            y: 32000,
            x: 20000,
            ..held(pads::B)
        };
        assert_eq!(mapper.presses(pushed, at(0)), [Press::B, Press::Down]);
        assert_eq!(mapper.presses(pushed, at(390)), []);
        assert_eq!(mapper.presses(pushed, at(401)), [Press::Down]);
        assert_eq!(mapper.presses(pushed, at(450)), []);
        assert_eq!(mapper.presses(pushed, at(522)), [Press::Down]);
        assert_eq!(mapper.presses(Input::default(), at(530)), []);
    }

    #[test]
    fn half_of_the_pair_that_closes_the_bar_does_nothing_until_it_is_let_go() {
        let (now, view, menu) = (Instant::now(), pads::VIEW, pads::MENU);
        let mut mapper = Mapper {
            pair: view | menu,
            ..Mapper::default()
        };
        let mut hold = |buttons| mapper.presses(held(buttons), now);
        assert_eq!(hold(view), []);
        assert_eq!(hold(0), [Press::View]);
        assert_eq!(hold(menu | pads::A), [Press::A], "the others do not wait");
        assert_eq!(hold(0), [Press::Menu]);
        // Both, one after the other, and let go in the same way.
        for buttons in [view, view | menu, menu, 0] {
            assert_eq!(hold(buttons), [], "{buttons:x}");
        }
        assert_eq!(hold(view), []);
        assert_eq!(hold(0), [Press::View], "the next one counts again");

        // They opened the bar, and one is still down.
        let mut mapper = Mapper {
            pair: view | menu,
            ..Mapper::default()
        };
        mapper.add(held(menu));
        assert_eq!(mapper.presses(held(menu), now), []);
        assert_eq!(mapper.presses(held(0), now), []);
    }

    #[test]
    fn a_pad_that_lies_there_is_not_in_use() {
        let stick = |x: f64, y: f64| Input {
            x: (x * 32767.0) as i16,
            y: (y * 32767.0) as i16,
            ..Input::default()
        };
        for (x, y) in [(0.0, 0.0), (0.3, 0.0), (-0.1, 0.9)] {
            let mut used = Use::default();
            used.seen(stick(x, y));
            for step in 0..200 {
                let noise = f64::from(step % 7) / 100.0;
                assert!(!used.seen(stick(x + noise, y - noise)), "{x} {y}");
            }
            assert!(used.seen(stick(x, y - 0.5)), "moved from {x} {y}");
            assert!(!used.seen(stick(x, y - 0.5)));
        }
        let mut used = Use::default();
        assert!(used.seen(held(pads::A)));
        assert!(!used.seen(held(pads::A)), "held down by something");
        assert!(!used.seen(held(0)));
        assert!(used.seen(Input {
            right: 32000,
            ..Input::default()
        }));
    }

    #[test]
    fn no_press_is_lost_while_the_bar_is_busy() {
        let feed = Arc::new(Feed::default());
        let writer = feed.writer();
        // Before it is open nothing is kept but the last state.
        writer.add(&[pad(pads::B)]);
        writer.add(&[pad(pads::A)]);
        let source = Source::Shared(feed.clone());
        let mut bar = source.open(0, false).unwrap();
        assert_eq!(bar.family(), Some(XBOX));
        assert_eq!(bar.poll(false).presses, [], "it was down already");
        for buttons in [0, pads::A, 0, pads::A, 0, pads::X] {
            writer.add(&[pad(buttons)]);
        }
        let events = bar.poll(false);
        let presses: Vec<_> = events.presses.iter().map(|(_, press)| *press).collect();
        assert_eq!(presses, [Press::A, Press::A, Press::X]);
        assert!(events.used);
        let events = bar.poll(false);
        assert!(events.presses.is_empty() && !events.used);
        drop(bar);
        assert!(feed.lock().changes.is_none(), "kept for nobody");
        // Its thread ends at once without SDL.
        drop(writer);
        assert!(source.open(0, false).is_none());
    }

    #[test]
    fn only_a_pad_that_the_game_does_not_get_steers_the_bar() {
        let feed = Arc::new(Feed::default());
        let writer = feed.writer();
        let is = |kept, buttons| Sample {
            kept,
            ..pad(buttons)
        };
        let copy = |kept, buttons| Sample {
            id: 2,
            copy: true,
            ..is(kept, buttons)
        };
        let presses = |bar: &mut Pads| {
            let presses = bar.poll(false).presses.into_iter();
            presses.map(|(_, press)| press).collect::<Vec<_>>()
        };
        writer.add(&[is(Kept::No, pads::A)]);
        let mut bar = Source::Shared(feed).open(0, true).unwrap();
        assert_eq!(bar.family(), Some(XBOX), "it is taken in a moment");
        assert!(!bar.are_refused());
        writer.add(&[is(Kept::No, 0)]);
        writer.add(&[is(Kept::No, pads::B)]);
        writer.add(&[is(Kept::Yes, pads::B)]);
        assert_eq!(presses(&mut bar), [], "held before it was taken");
        writer.add(&[is(Kept::Yes, 0)]);
        writer.add(&[is(Kept::Yes, pads::B)]);
        assert_eq!(presses(&mut bar), [Press::B]);

        // The game gets what Steam's copy repeats from the pad itself.
        for (kept, buttons) in [(Kept::Yes, 0), (Kept::Yes, pads::X)] {
            writer.add(&[is(Kept::Refused, buttons), copy(kept, buttons)]);
        }
        assert_eq!(presses(&mut bar), []);
        assert!(bar.are_refused() && bar.family().is_none());
        // Another pad still does.
        let other = |buttons| Sample {
            id: 3,
            ..is(Kept::Yes, buttons)
        };
        writer.add(&[is(Kept::Refused, pads::X), other(0)]);
        writer.add(&[is(Kept::Refused, 0), other(pads::Y)]);
        assert_eq!(presses(&mut bar), [Press::Y]);
        assert!(!bar.are_refused());
        writer.add(&[]);
        assert_eq!(presses(&mut bar), []);
        assert!(!bar.are_refused(), "there is none");
    }

    #[test]
    fn a_pushed_stick_goes_on_without_news() {
        let feed = Arc::new(Feed::default());
        let writer = feed.writer();
        let mut bar = Source::Shared(feed).open(0, false).unwrap();
        let mut pushed = pad(0);
        pushed.input.x = 32767;
        writer.add(&[pushed]);
        for _ in 0..3 {
            let events = bar.poll(true);
            assert!(events.stick.0 > 0.99 && events.presses.is_empty());
        }
    }

    #[test]
    fn the_stick_moves_nothing_at_rest() {
        let at = |x, y| {
            stick(Input {
                x,
                y,
                ..Input::default()
            })
        };
        assert_eq!(at(4000, -4000), (0.0, 0.0));
        let (x, y) = at(32767, 0);
        assert!((x - 1.0).abs() < 1e-9 && y == 0.0);
        assert!(at(16000, 0).0 < 0.2, "slow near the middle");
    }

    #[test]
    fn buttons_are_named_as_they_are_printed() {
        let (nintendo, sony) = (Family::from_sdl_type(5), Family::from_sdl_type(7));
        assert_eq!(nintendo.label(Press::A), "A");
        assert_eq!(nintendo.label(Press::Menu), "+");
        assert_eq!(sony.label(Press::A), "✕");
        assert_eq!(Family::from_sdl_type(2).label(Press::Lb), "LB");
    }
}
