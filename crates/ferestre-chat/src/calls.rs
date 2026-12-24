//! Which pages have the microphone, and which of them may hear anything.
//!
//! One page at most hears the microphone: the one whose call the player is
//! shown, if that is not muted and the screen is not locked.

use crate::locked::{Locked, Signal};

#[derive(Debug)]
pub struct Calls {
    /// By tab: whether the page's process was given the microphone. It may
    /// take it again without asking, and nobody has to notice.
    given: Vec<bool>,
    /// The tabs in a call. The player is shown the first, which is also the
    /// one that began first: a page cannot take the place of another's call.
    calling: Vec<usize>,
    /// Outlasts a call that the page ended. It goes with the processes of the
    /// pages that were given the microphone.
    muted: bool,
    locked: Locked,
}

impl Calls {
    pub fn new(tabs: usize) -> Self {
        Calls {
            given: vec![false; tabs],
            calling: Vec::new(),
            muted: false,
            locked: Locked::default(),
        }
    }

    /// The tab whose page may hear the microphone.
    pub fn heard_by(&self) -> Option<usize> {
        self.shown().filter(|_| !self.muted && !self.is_locked())
    }

    /// The tab whose call is shown.
    pub fn shown(&self) -> Option<usize> {
        self.calling.first().copied()
    }

    /// The tabs in a call that hear nothing, because another one is shown.
    pub fn waiting(&self) -> &[usize] {
        self.calling.get(1..).unwrap_or_default()
    }

    pub fn is_calling(&self, tab: usize) -> bool {
        self.calling.contains(&tab)
    }

    pub fn was_given(&self, tab: usize) -> bool {
        self.given[tab]
    }

    pub fn any_given(&self) -> bool {
        self.given.contains(&true)
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn is_locked(&self) -> bool {
        self.locked.is_locked()
    }

    pub fn give(&mut self, tab: usize) {
        self.given[tab] = true;
    }

    /// This tab records. Behind a lock its call starts muted, and stays so.
    pub fn begin(&mut self, tab: usize) {
        self.given[tab] = true;
        if !self.is_calling(tab) {
            self.calling.push(tab);
        }
        self.muted |= self.is_locked();
    }

    /// The page let go of the microphone. A mute stays for its next call.
    pub fn lapse(&mut self, tab: usize) {
        self.leave(&[tab]);
    }

    /// The processes of these tabs are gone, and all they were given.
    pub fn ended(&mut self, tabs: &[usize]) {
        for tab in tabs {
            self.given[*tab] = false;
        }
        self.leave(tabs);
    }

    fn leave(&mut self, tabs: &[usize]) {
        let before = self.shown();
        self.calling.retain(|tab| !tabs.contains(tab));
        // The next one was not heard until now, and nobody has said that it
        // should be.
        self.muted |= self.shown().is_some() && self.shown() != before;
    }

    /// Only once no process is left that was given the microphone.
    pub fn forget_mute(&mut self) {
        if !self.any_given() {
            self.muted = false;
        }
    }

    /// The player's word. False if it was refused: whoever unmutes behind a
    /// lock does not have to be the player.
    pub fn set_muted(&mut self, on: bool) -> bool {
        let taken = on || !self.is_locked();
        if taken {
            self.muted = on;
        }
        taken
    }

    /// A lock mutes, and its end does not unmute.
    pub fn hear(&mut self, signal: Signal) {
        self.locked.hear(signal);
        self.muted |= signal.begins() && self.shown().is_some();
    }

    /// Somebody pressed something in one of our own windows.
    pub fn pressed(&mut self) {
        self.locked.pressed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCK: Signal = Signal::Asked(true);
    const FREE: Signal = Signal::Asked(false);

    #[test]
    fn sound_passes_only_in_a_call_that_is_shown() {
        let mut calls = Calls::new(2);
        assert_eq!(calls.heard_by(), None);
        calls.give(0);
        assert_eq!(calls.heard_by(), None, "a permission is not a call");
        calls.begin(0);
        assert_eq!(calls.heard_by(), Some(0));
        assert!(calls.set_muted(true));
        assert_eq!(calls.heard_by(), None);
        assert!(calls.set_muted(false));
        assert_eq!(calls.heard_by(), Some(0));
        calls.lapse(0);
        assert_eq!(calls.heard_by(), None);
    }

    #[test]
    fn a_page_cannot_end_a_mute() {
        let mut calls = Calls::new(1);
        calls.begin(0);
        calls.set_muted(true);
        calls.lapse(0);
        calls.forget_mute();
        calls.begin(0);
        assert!(calls.muted() && calls.heard_by().is_none());
        calls.ended(&[0]);
        calls.forget_mute();
        calls.begin(0);
        assert_eq!(calls.heard_by(), Some(0));
    }

    #[test]
    fn a_call_behind_the_lock_starts_and_stays_muted() {
        let mut calls = Calls::new(1);
        calls.give(0);
        calls.hear(LOCK);
        assert!(!calls.muted(), "there is no call to mute");
        calls.begin(0);
        assert!(calls.muted() && calls.heard_by().is_none());
        calls.hear(FREE);
        assert_eq!(calls.heard_by(), None, "the lock's end does not unmute");
        assert!(calls.set_muted(false));
        assert_eq!(calls.heard_by(), Some(0));
        calls.hear(LOCK);
        assert_eq!(calls.heard_by(), None);
    }

    #[test]
    fn nobody_unmutes_behind_the_lock() {
        let mut calls = Calls::new(1);
        calls.begin(0);
        calls.hear(LOCK);
        assert!(!calls.set_muted(false));
        assert!(calls.muted() && calls.is_locked() && calls.heard_by().is_none());
        assert!(calls.set_muted(true), "muting is always taken");
        calls.hear(FREE);
        assert!(calls.set_muted(false));
        assert_eq!(calls.heard_by(), Some(0));
        calls.hear(Signal::Session(true));
        calls.pressed();
        assert!(calls.muted(), "a press alone does not unmute");
        assert!(calls.set_muted(false));
    }

    #[test]
    fn a_second_call_waits_and_is_not_heard() {
        // Whatever the order of the tabs.
        for (first, second) in [(0, 1), (1, 0)] {
            let mut calls = Calls::new(2);
            calls.begin(first);
            calls.begin(second);
            calls.begin(first);
            assert_eq!(calls.shown(), Some(first));
            assert_eq!(calls.waiting(), [second]);
            assert_eq!(calls.heard_by(), Some(first));
            // It ends without a word about the other.
            calls.lapse(second);
            assert_eq!(calls.heard_by(), Some(first));
            assert!(calls.waiting().is_empty() && !calls.muted());
        }
    }

    #[test]
    fn the_call_that_waited_starts_muted() {
        for crashed in [false, true] {
            let mut calls = Calls::new(2);
            calls.begin(0);
            calls.begin(1);
            if crashed {
                calls.ended(&[0]);
            } else {
                calls.lapse(0);
            }
            assert_eq!(calls.shown(), Some(1));
            assert!(calls.muted() && calls.heard_by().is_none());
            assert!(calls.set_muted(false));
            assert_eq!(calls.heard_by(), Some(1));
        }
        // Not if they end together: then nothing is left to be muted.
        let mut calls = Calls::new(2);
        calls.begin(0);
        calls.begin(1);
        calls.ended(&[0, 1]);
        assert!(calls.shown().is_none() && !calls.muted());
    }

    #[test]
    fn the_tab_that_is_left_is_covered() {
        // The first tab was given the microphone last, and its process ends.
        let mut calls = Calls::new(2);
        calls.give(1);
        calls.begin(0);
        calls.set_muted(true);
        calls.ended(&[0]);
        calls.forget_mute();
        assert!(calls.muted(), "the other tab may still record");
        assert_eq!(calls.shown(), None);
        calls.begin(1);
        assert_eq!(calls.shown(), Some(1));
        assert_eq!(calls.heard_by(), None);
    }
}
