//! What the cover shows, step by step, without a window: whose picture is there,
//! what is being done meanwhile, and when it goes.
//!
//! Whoever suspends or resumes a game has a connection, `by`. A picture whose game
//! is still being worked on goes with the last of them: the suspend or resume has
//! failed, or its process has died. Each step has a limit, so that the picture never
//! stays.

use std::time::{Duration, Instant};

use ferestre_core::suspend::cover::{LOADS_WITHIN, SAVES_WITHIN, STARTS_AGAIN_WITHIN};

/// Ferestre's window may have to start first.
const NEXT_WITHIN: Duration = Duration::from_secs(20);
/// Once nothing says any more that there is a next one.
const NONE_AFTER: Duration = Duration::from_secs(2);
/// A new game can show nothing for long.
const STARTS_WITHIN: Duration = Duration::from_secs(60);
/// A game that goes on draws at once, and how long it may stay black is in `look.rs`.
/// This is for a desktop that does not say what the game draws.
const DRAWS_WITHIN: Duration = Duration::from_secs(3);
/// How long until Escape and B take the picture away. The player may still be
/// pressing them for the game.
pub const HOLDS: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    Saving,
    /// It is saved, and another game is about to come.
    Next,
    Loading,
    Starting,
    /// It could not be resumed, and is started again.
    Again,
    /// The game runs, and is about to draw.
    Drawing,
}

/// A picture that is on the screen, or on its way there. Names it once.
pub type Ticket = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    ticket: Ticket,
    product_id: String,
    doing: Doing,
    /// Everybody who is at it: Ferestre's window has a connection from the press on,
    /// and the resume itself another. Either may be heard first.
    by: Vec<u64>,
    since: Instant,
    /// When there was still said to be a next one.
    wanted: Instant,
}

/// What is to be done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Nothing,
    /// The same picture, and other words with it.
    Say(Doing),
    /// The picture makes way for its game, which is behind it.
    GiveWay,
    /// It makes way for whatever is behind it.
    Leave,
}

#[derive(Default)]
pub struct Sequence {
    tickets: Ticket,
    shown: Option<Step>,
    /// When this one came up.
    at: Option<Instant>,
    /// Its picture is not there yet. What is shown stays until then.
    coming: Option<Step>,
}

impl Sequence {
    /// Somebody begins to suspend, resume or start a game. Returns a ticket for its
    /// picture, unless none is to be shown now.
    pub fn begin(
        &mut self,
        product_id: &str,
        doing: Doing,
        by: u64,
        now: Instant,
    ) -> Option<Ticket> {
        let is_same = |step: &&mut Step| step.product_id.eq_ignore_ascii_case(product_id);
        // Nobody sees a game that is put aside behind the next one's picture.
        let last = self.coming.as_ref().or(self.shown.as_ref());
        let is_behind = last.is_some_and(|step| {
            matches!(step.doing, Doing::Loading | Doing::Starting | Doing::Again)
        });
        if doing == Doing::Saving && is_behind {
            return None;
        }
        if doing == Doing::Starting && self.shown.is_none() {
            return None;
        }
        // Another one is at it too.
        let known = self.coming.as_mut().or(self.shown.as_mut());
        if let Some(step) = known.filter(is_same) {
            if step.doing == doing {
                step.by.push(by);
                step.since = now;
                return None;
            }
            // It runs by now, or never will: this one is only heard late.
            if matches!(step.doing, Doing::Drawing | Doing::Again) && doing == Doing::Loading {
                return None;
            }
        }
        self.tickets += 1;
        self.coming = Some(Step {
            ticket: self.tickets,
            product_id: product_id.into(),
            doing,
            by: vec![by],
            since: now,
            wanted: now,
        });
        Some(self.tickets)
    }

    /// The picture for this ticket is there, or there is none. Returns whether it is
    /// to be shown.
    pub fn come(&mut self, ticket: Ticket, is_there: bool, now: Instant) -> bool {
        let Some(step) = self.coming.take_if(|step| step.ticket == ticket) else {
            return false;
        };
        if is_there {
            self.at = Some(now);
            self.shown = Some(step);
        }
        is_there
    }

    /// The game of `by` is suspended. With `goes_on`, another one takes its place.
    pub fn saved(&mut self, by: u64, goes_on: bool, now: Instant) -> Act {
        self.coming
            .take_if(|step| step.by.contains(&by) && step.doing == Doing::Saving);
        match self.shown_by(by, Doing::Saving) {
            None => Act::Nothing,
            Some(step) if goes_on => {
                (step.doing, step.since, step.wanted) = (Doing::Next, now, now);
                Act::Say(Doing::Next)
            }
            Some(_) => self.leave(),
        }
    }

    /// The game of `by` runs again. Returns what to do, and the ticket of the picture
    /// that makes way once the game has drawn.
    pub fn runs(&mut self, by: u64, now: Instant) -> Option<Ticket> {
        if self
            .coming
            .take_if(|step| step.by.contains(&by) && step.doing == Doing::Loading)
            .is_some()
        {
            // It was quicker than its picture. An earlier one is in its way.
            let step = self.shown.as_mut()?;
            (step.doing, step.by, step.since) = (Doing::Drawing, vec![by], now);
            return Some(step.ticket);
        }
        let step = self.shown_by(by, Doing::Loading)?;
        (step.doing, step.since) = (Doing::Drawing, now);
        Some(step.ticket)
    }

    /// The game of `by` cannot go on, and is started again by somebody else. Returns the
    /// ticket of its picture, which waits for that, and whether it is shown already.
    pub fn again(&mut self, by: u64, now: Instant) -> Option<(Ticket, bool)> {
        let is_it = |step: &Step| step.by.contains(&by) && step.doing == Doing::Loading;
        let is_coming = self.coming.as_ref().is_some_and(is_it);
        let step = match is_coming {
            true => self.coming.as_mut()?,
            false => self.shown.as_mut().filter(|step| is_it(step))?,
        };
        (step.doing, step.since) = (Doing::Again, now);
        // Whoever tried to resume it is through with that.
        step.by.clear();
        Some((step.ticket, !is_coming))
    }

    /// The game behind the picture of this ticket has drawn.
    pub fn drawn(&mut self, ticket: Ticket) -> Act {
        let is_it = |step: &mut Step| {
            step.ticket == ticket && {
                matches!(step.doing, Doing::Drawing | Doing::Starting | Doing::Again)
            }
        };
        // One that is on its way comes over it.
        match self.shown.take_if(is_it) {
            Some(_) => Act::GiveWay,
            None => Act::Nothing,
        }
    }

    /// The connection `by` is over.
    pub fn hung_up(&mut self, by: u64) -> Act {
        // Whether it was the last one at it.
        let was_last = |step: &mut Step| {
            let before = step.by.len();
            step.by.retain(|other| *other != by);
            before > 0 && step.by.is_empty()
        };
        self.coming.take_if(was_last);
        let is_undone =
            |step: &mut Step| was_last(step) && !matches!(step.doing, Doing::Next | Doing::Drawing);
        match self.shown.as_mut().is_some_and(is_undone) {
            true => self.leave(),
            false => Act::Nothing,
        }
    }

    /// Escape, B or a click. Returns what was being done, if the picture is to go.
    pub fn dismiss(&mut self, now: Instant) -> Option<Doing> {
        let doing = self.shown.as_ref()?.doing;
        if self.at.is_none_or(|at| now < at + HOLDS) {
            return None;
        }
        self.leave();
        Some(doing)
    }

    /// Take it away.
    pub fn leave(&mut self) -> Act {
        self.coming = None;
        match self.shown.take() {
            Some(_) => Act::Leave,
            None => Act::Nothing,
        }
    }

    /// Now and then. `goes_on`: as for [`Sequence::saved`].
    pub fn look(&mut self, goes_on: bool, now: Instant) -> Act {
        let is_over = |step: &mut Step| {
            if goes_on {
                step.wanted = now;
            }
            if step.doing == Doing::Next && now >= step.wanted + NONE_AFTER {
                return true;
            }
            let limit = match step.doing {
                Doing::Saving => SAVES_WITHIN,
                Doing::Next => NEXT_WITHIN,
                Doing::Loading => LOADS_WITHIN,
                Doing::Starting => STARTS_WITHIN,
                Doing::Again => STARTS_AGAIN_WITHIN,
                Doing::Drawing => DRAWS_WITHIN,
            };
            now >= step.since + limit
        };
        self.coming.take_if(is_over);
        match self.shown.take_if(is_over) {
            Some(step) if step.doing == Doing::Drawing => Act::GiveWay,
            Some(_) => Act::Leave,
            None => Act::Nothing,
        }
    }

    pub fn is_shown(&self) -> bool {
        self.shown.is_some()
    }

    /// Whether the picture that is shown is there for the suspend of `by`.
    pub fn is_saving(&mut self, by: u64) -> bool {
        self.shown_by(by, Doing::Saving).is_some()
    }

    /// The one whose picture is on its way.
    pub fn is_coming(&self) -> Option<Ticket> {
        self.coming.as_ref().map(|step| step.ticket)
    }

    /// Nothing is there, or on its way.
    pub fn is_over(&self) -> bool {
        self.shown.is_none() && self.coming.is_none()
    }

    fn shown_by(&mut self, by: u64, doing: Doing) -> Option<&mut Step> {
        let step = self.shown.as_mut()?;
        (step.by.contains(&by) && step.doing == doing).then_some(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Doing::*;

    struct Player {
        all: Sequence,
        now: Instant,
    }

    impl Player {
        fn new() -> Self {
            let (all, now) = (Sequence::default(), Instant::now());
            Player { all, now }
        }

        fn after(&mut self, seconds: f32) -> Act {
            self.now += Duration::from_secs_f32(seconds);
            self.all.look(true, self.now)
        }

        /// A game whose picture is there at once.
        fn show(&mut self, game: &str, doing: Doing, by: u64) -> Option<Ticket> {
            let ticket = self.all.begin(game, doing, by, self.now)?;
            assert!(self.all.come(ticket, true, self.now));
            Some(ticket)
        }

        fn shown(&self) -> Option<(&str, Doing)> {
            let step = self.all.shown.as_ref()?;
            Some((&step.product_id, step.doing))
        }
    }

    #[test]
    fn a_suspend_shows_the_picture_until_the_game_is_saved() {
        let mut it = Player::new();
        assert!(it.show("a", Saving, 1).is_some());
        assert_eq!(it.after(60.0), Act::Nothing);
        assert_eq!(it.all.saved(1, false, it.now), Act::Leave);
        assert!(it.all.is_over());
        // The end of the connection means nothing then.
        assert_eq!(it.all.hung_up(1), Act::Nothing);
    }

    #[test]
    fn a_resume_makes_way_only_once_the_game_has_drawn() {
        let mut it = Player::new();
        let ticket = it.show("a", Loading, 1).unwrap();
        assert_eq!(it.all.drawn(ticket), Act::Nothing, "it stands still");
        assert_eq!(it.all.runs(1, it.now), Some(ticket));
        assert_eq!(it.all.hung_up(1), Act::Nothing);
        assert_eq!(it.shown(), Some(("a", Drawing)));
        assert_eq!(it.all.drawn(ticket), Act::GiveWay);
        assert!(it.all.is_over());
    }

    #[test]
    fn from_one_game_to_the_next_a_picture_is_always_there() {
        let mut it = Player::new();
        it.show("a", Saving, 1);
        assert_eq!(it.all.saved(1, true, it.now), Act::Say(Next));
        assert_eq!(it.all.hung_up(1), Act::Nothing);
        assert_eq!(it.after(5.0), Act::Nothing);
        let b = it.all.begin("b", Loading, 2, it.now).unwrap();
        assert_eq!(it.shown(), Some(("a", Next)), "until its own is there");
        assert!(it.all.come(b, true, it.now));
        assert_eq!(it.shown(), Some(("b", Loading)));
        assert_eq!(it.all.runs(2, it.now), Some(b));
        assert_eq!(it.all.drawn(b), Act::GiveWay);
    }

    #[test]
    fn the_next_one_has_a_moment_from_when_it_was_asked_for() {
        let mut it = Player::new();
        it.show("a", Saving, 1);
        it.all.saved(1, true, it.now);
        assert_eq!(it.after(10.0), Act::Nothing);
        // The window has taken it on.
        it.now += Duration::from_secs(1);
        assert_eq!(it.all.look(false, it.now), Act::Nothing);
        it.now += Duration::from_secs(1);
        assert_eq!(it.all.look(false, it.now), Act::Leave);
    }

    #[test]
    fn a_game_that_was_never_there_has_its_picture_until_its_window_draws() {
        let mut it = Player::new();
        assert!(it.show("b", Starting, 1).is_none(), "nothing to go on with");
        it.show("a", Saving, 1);
        it.all.saved(1, true, it.now);
        let b = it.show("b", Starting, 2).unwrap();
        assert_eq!(it.all.drawn(b), Act::GiveWay);
        it.show("a", Saving, 3);
        it.all.saved(3, true, it.now);
        it.show("b", Starting, 4);
        assert_eq!(it.all.hung_up(4), Act::Leave, "it did not start");
    }

    #[test]
    fn quick_changes_end_with_the_last_game() {
        let mut it = Player::new();
        it.show("a", Saving, 1);
        it.all.saved(1, true, it.now);
        let b = it.show("b", Loading, 2).unwrap();
        it.all.runs(2, it.now);
        // Back again before the second one was seen.
        let b2 = it.all.begin("b", Saving, 3, it.now).unwrap();
        assert_eq!(it.all.drawn(b), Act::GiveWay);
        assert!(it.all.come(b2, true, it.now));
        assert_eq!(it.all.saved(3, true, it.now), Act::Say(Next));
        let a = it.show("a", Loading, 4).unwrap();
        assert_eq!(it.all.drawn(b), Act::Nothing, "that was another picture");
        assert_eq!(it.all.runs(4, it.now), Some(a));
        assert_eq!(it.all.drawn(a), Act::GiveWay);
        assert!(it.all.is_over());
    }

    #[test]
    fn a_game_that_is_put_aside_behind_the_next_one_is_not_shown() {
        let mut it = Player::new();
        // Chosen in Ferestre's window, which then suspends the one that runs.
        let b = it.show("b", Loading, 1).unwrap();
        assert_eq!(it.all.begin("a", Saving, 2, it.now), None);
        assert_eq!(it.all.saved(2, true, it.now), Act::Nothing);
        assert_eq!(it.all.hung_up(2), Act::Nothing);
        // The resume itself goes on with the same picture.
        assert_eq!(it.all.begin("B", Loading, 3, it.now), None);
        assert_eq!(it.all.hung_up(1), Act::Nothing);
        assert_eq!(it.all.runs(3, it.now), Some(b));
    }

    #[test]
    fn two_who_resume_the_same_game_may_be_heard_in_any_order() {
        for (first, second) in [(1, 2), (2, 1)] {
            let mut it = Player::new();
            let b = it.show("b", Loading, first).unwrap();
            assert_eq!(it.all.begin("b", Loading, second, it.now), None);
            // 2 is the resume, and 1 the window that waits for it.
            assert_eq!(it.all.runs(2, it.now), Some(b));
            assert_eq!(it.all.hung_up(2), Act::Nothing);
            assert_eq!(it.all.hung_up(1), Act::Nothing);
            assert_eq!(it.shown(), Some(("b", Drawing)));
            assert_eq!(it.all.drawn(b), Act::GiveWay);
            // It fails: the picture goes with the last of them.
            let mut it = Player::new();
            it.show("b", Loading, first);
            it.all.begin("b", Loading, second, it.now);
            assert_eq!(it.all.hung_up(2), Act::Nothing);
            assert_eq!(it.all.hung_up(1), Act::Leave);
        }
        // Heard only once the game runs.
        let mut it = Player::new();
        let b = it.show("b", Loading, 2).unwrap();
        it.all.runs(2, it.now);
        assert_eq!(it.all.begin("b", Loading, 1, it.now), None);
        assert_eq!(it.all.hung_up(1), Act::Nothing);
        assert_eq!(it.all.drawn(b), Act::GiveWay);
    }

    #[test]
    fn a_game_that_is_started_again_keeps_its_picture_until_its_new_window_draws() {
        let mut it = Player::new();
        // The window's connection, and the resume's.
        let a = it.show("a", Loading, 1).unwrap();
        it.all.begin("a", Loading, 2, it.now);
        assert_eq!(it.all.again(3, it.now), None);
        assert_eq!(it.all.again(2, it.now), Some((a, true)));
        for by in [2, 1] {
            assert_eq!(it.all.hung_up(by), Act::Nothing);
        }
        // One that is heard late.
        assert_eq!(it.all.begin("a", Loading, 4, it.now), None);
        assert_eq!(it.after(100.0), Act::Nothing);
        assert_eq!(it.shown(), Some(("a", Again)));
        assert_eq!(it.all.drawn(a), Act::GiveWay);
        // Before its picture is there.
        let a = it.all.begin("a", Loading, 5, it.now).unwrap();
        assert_eq!(it.all.again(5, it.now), Some((a, false)));
        assert_eq!(it.all.hung_up(5), Act::Nothing);
        assert!(it.all.come(a, true, it.now));
        assert_eq!(it.after(200.0), Act::Leave, "it did not start");
        it.show("a", Loading, 6);
        it.all.again(6, it.now);
        assert_eq!(it.all.leave(), Act::Leave, "somebody says so");
    }

    #[test]
    fn what_fails_takes_its_picture_away() {
        for doing in [Saving, Loading] {
            let mut it = Player::new();
            it.show("a", doing, 1);
            assert_eq!(it.all.hung_up(2), Act::Nothing);
            assert_eq!(it.all.hung_up(1), Act::Leave);
            assert!(it.all.is_over());
        }
        // Before there is one.
        let mut it = Player::new();
        let ticket = it.all.begin("a", Loading, 1, it.now).unwrap();
        assert_eq!(it.all.hung_up(1), Act::Nothing);
        assert!(!it.all.come(ticket, true, it.now));
        // The next game does not come back: the first one's went with it.
        it.show("a", Saving, 2);
        it.all.saved(2, true, it.now);
        it.show("b", Loading, 3);
        assert_eq!(it.all.hung_up(3), Act::Leave);
        // The first one goes on.
        assert!(it.show("a", Loading, 4).is_some());
    }

    #[test]
    fn a_game_without_a_picture_shows_none() {
        let mut it = Player::new();
        let ticket = it.all.begin("a", Saving, 1, it.now).unwrap();
        assert!(!it.all.come(ticket, false, it.now));
        assert_eq!(it.all.saved(1, false, it.now), Act::Nothing);
        let ticket = it.all.begin("a", Loading, 2, it.now).unwrap();
        assert_eq!(it.all.runs(2, it.now), None, "quicker than its picture");
        assert!(!it.all.come(ticket, true, it.now));
        assert!(it.all.is_over());
        // An earlier game's then makes way for it.
        let a = it.show("a", Saving, 3);
        it.all.saved(3, true, it.now);
        it.all.begin("b", Loading, 4, it.now).unwrap();
        assert_eq!(it.all.runs(4, it.now), a);
        assert_eq!(it.all.drawn(a.unwrap()), Act::GiveWay);
    }

    #[test]
    fn no_step_lasts_for_ever() {
        for (doing, act) in [(Saving, Act::Leave), (Loading, Act::Leave)] {
            let mut it = Player::new();
            it.show("a", doing, 1);
            // A big game and a slow disk.
            assert_eq!(it.after(300.0), Act::Nothing);
            assert_eq!(it.after(600.0), act);
            assert!(it.all.is_over());
        }
        let mut it = Player::new();
        it.show("a", Saving, 1);
        it.all.saved(1, true, it.now);
        assert_eq!(it.after(21.0), Act::Leave);
        it.show("a", Saving, 1);
        it.all.saved(1, true, it.now);
        it.now += Duration::from_secs(3);
        assert_eq!(it.all.look(false, it.now), Act::Leave, "no next one");
        it.show("a", Loading, 1);
        it.all.runs(1, it.now);
        assert_eq!(it.after(4.0), Act::GiveWay);
        it.show("a", Saving, 1);
        it.all.saved(1, true, it.now);
        it.show("b", Starting, 2);
        assert_eq!(it.after(61.0), Act::Leave);
        it.all.begin("a", Loading, 1, it.now).unwrap();
        assert_eq!(it.after(1000.0), Act::Nothing);
        assert!(it.all.is_over());
    }

    #[test]
    fn escape_works_after_some_seconds() {
        let mut it = Player::new();
        assert_eq!(it.all.dismiss(it.now), None);
        it.show("a", Saving, 1);
        it.after(1.0);
        assert_eq!(it.all.dismiss(it.now), None);
        it.after(2.5);
        assert_eq!(it.all.dismiss(it.now), Some(Saving));
        assert!(it.all.is_over());
        // The suspend goes on without it.
        assert_eq!(it.all.saved(1, false, it.now), Act::Nothing);
    }
}
