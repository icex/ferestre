//! Which pages have the microphone, and whether any of its sound may pass.
//!
//! Sound passes in one case only: the player is shown a call, has not muted
//! it, and the screen is not locked.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tab {
    /// The player is shown this tab's call.
    calling: bool,
    /// The page's process was given the microphone. It may take it again
    /// without asking, and nobody has to notice.
    given: bool,
}

#[derive(Debug)]
pub struct Calls {
    tabs: Vec<Tab>,
    /// Outlasts a call that the page ended. It goes with the processes of the
    /// pages that were given the microphone.
    muted: bool,
    locked: bool,
}

impl Calls {
    pub fn new(tabs: usize) -> Self {
        Calls {
            tabs: vec![Tab::default(); tabs],
            muted: false,
            locked: false,
        }
    }

    pub fn may_sound(&self) -> bool {
        self.calling().is_some() && !self.muted && !self.locked
    }

    /// The tab whose call is shown.
    pub fn calling(&self) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.calling)
    }

    pub fn is_calling(&self, tab: usize) -> bool {
        self.tabs[tab].calling
    }

    pub fn was_given(&self, tab: usize) -> bool {
        self.tabs[tab].given
    }

    pub fn any_given(&self) -> bool {
        self.tabs.iter().any(|tab| tab.given)
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub fn give(&mut self, tab: usize) {
        self.tabs[tab].given = true;
    }

    /// This tab records. Behind a lock its call starts muted, and stays so.
    pub fn begin(&mut self, tab: usize) {
        self.tabs[tab] = Tab {
            calling: true,
            given: true,
        };
        self.muted |= self.locked;
    }

    /// Something records, and no call is shown. WebKit names the tabs it knows
    /// of; if it knows of none, it can be any that was given the microphone.
    pub fn begin_unseen(&mut self, known: impl Fn(usize) -> bool) {
        let given: Vec<_> = (0..self.tabs.len())
            .filter(|tab| self.was_given(*tab))
            .collect();
        let named: Vec<_> = given.iter().copied().filter(|tab| known(*tab)).collect();
        for tab in if named.is_empty() { given } else { named } {
            self.begin(tab);
        }
    }

    /// The page let go of the microphone. A mute stays for its next call.
    pub fn lapse(&mut self, tab: usize) {
        self.tabs[tab].calling = false;
    }

    /// The tab's process is gone, and all it was given with it.
    pub fn ended(&mut self, tab: usize) {
        self.tabs[tab] = Tab::default();
    }

    /// Only once no process is left that was given the microphone.
    pub fn forget_mute(&mut self) {
        if !self.any_given() {
            self.muted = false;
        }
    }

    /// The player's word. Unmuting is also the word of somebody who is there.
    pub fn set_muted(&mut self, on: bool) {
        self.muted = on;
        if !on {
            self.locked = false;
        }
    }

    pub fn lock(&mut self) {
        self.locked = true;
        self.muted |= self.calling().is_some();
    }

    /// The mute stays.
    pub fn unlock(&mut self) {
        self.locked = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_passes_only_in_a_call_that_is_shown() {
        let mut calls = Calls::new(2);
        assert!(!calls.may_sound());
        calls.give(0);
        assert!(!calls.may_sound(), "a permission is not a call");
        calls.begin(0);
        assert!(calls.may_sound());
        calls.set_muted(true);
        assert!(!calls.may_sound());
        calls.set_muted(false);
        assert!(calls.may_sound());
        calls.lapse(0);
        assert!(!calls.may_sound());
    }

    #[test]
    fn a_page_cannot_end_a_mute() {
        let mut calls = Calls::new(1);
        calls.begin(0);
        calls.set_muted(true);
        calls.lapse(0);
        calls.forget_mute();
        calls.begin(0);
        assert!(calls.muted() && !calls.may_sound());
        calls.ended(0);
        calls.forget_mute();
        calls.begin(0);
        assert!(calls.may_sound());
    }

    #[test]
    fn a_call_behind_the_lock_starts_and_stays_muted() {
        let mut calls = Calls::new(1);
        calls.give(0);
        calls.lock();
        assert!(!calls.muted(), "there is no call to mute");
        calls.begin(0);
        assert!(calls.muted() && !calls.may_sound());
        calls.unlock();
        assert!(!calls.may_sound(), "the bar showing again does not unmute");
        calls.set_muted(false);
        assert!(calls.may_sound());
        calls.lock();
        assert!(!calls.may_sound());
    }

    #[test]
    fn the_tab_that_is_left_is_covered() {
        // The first tab was given the microphone last, and its process ends.
        let mut calls = Calls::new(2);
        calls.give(1);
        calls.begin(0);
        calls.set_muted(true);
        calls.ended(0);
        calls.forget_mute();
        assert!(calls.muted(), "the other tab may still record");
        assert_eq!(calls.calling(), None);
        assert!(!calls.may_sound());
        calls.begin_unseen(|_| false);
        assert_eq!(calls.calling(), Some(1));
        assert!(!calls.may_sound());
    }

    #[test]
    fn a_recording_nobody_saw_start_is_shown_for_the_right_tab() {
        let mut calls = Calls::new(3);
        calls.give(0);
        calls.give(1);
        calls.begin_unseen(|tab| tab > 0);
        assert!(!calls.is_calling(0) && calls.is_calling(1));
        assert!(!calls.is_calling(2), "it was never given the microphone");
        let mut calls = Calls::new(3);
        calls.give(0);
        calls.give(1);
        calls.begin_unseen(|_| false);
        assert!(calls.is_calling(0) && calls.is_calling(1) && !calls.is_calling(2));
    }
}
