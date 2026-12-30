//! Whether the screen is locked, as far as anybody says.
//!
//! A desktop says when its own lock begins and ends. But a request to lock and
//! the start of a sleep do not say whether a locker came, and many lockers
//! never say that they are done. After those the screen counts as locked until
//! somebody says that it is free: a wrong "locked" costs the player a look at
//! the chat, and a wrong "free" can cost them their privacy.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// Somebody asks for a lock, or for its end. The bar's word is the same.
    Asked(bool),
    /// logind says that this session is locked, or is not.
    Session(bool),
    /// The desktop says so.
    ScreenSaver(bool),
    /// A locker's program runs, or has ended. See `lockers.rs`.
    Locker(bool),
    Sleep(bool),
}

impl Signal {
    pub fn begins(self) -> bool {
        matches!(
            self,
            Signal::Asked(true)
                | Signal::Session(true)
                | Signal::ScreenSaver(true)
                | Signal::Locker(true)
                | Signal::Sleep(true)
        )
    }
}

#[derive(Debug, Default)]
pub struct Locked {
    session: bool,
    screen_saver: bool,
    locker: bool,
    sleep: bool,
    /// Since the last beginning nobody has said that the screen is free.
    perhaps: bool,
}

impl Locked {
    pub fn hear(&mut self, signal: Signal) {
        match signal {
            Signal::Asked(_) => {}
            Signal::Session(on) => self.session = on,
            Signal::ScreenSaver(on) => self.screen_saver = on,
            Signal::Locker(on) => self.locker = on,
            Signal::Sleep(on) => self.sleep = on,
        }
        if signal.begins() {
            self.perhaps = true;
        } else if signal != Signal::Sleep(false) {
            // After a sleep a locker may be there that says nothing.
            self.perhaps = false;
        }
    }

    /// A locker keeps every press to itself. So one that gets to a window of
    /// this program is from somebody in front of a free screen.
    pub fn pressed(&mut self) {
        *self = Locked::default();
    }

    pub fn is_locked(&self) -> bool {
        self.perhaps || self.session || self.screen_saver || self.locker || self.sleep
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(signals: &[Signal]) -> bool {
        let mut locked = Locked::default();
        for signal in signals {
            locked.hear(*signal);
        }
        locked.is_locked()
    }

    #[test]
    fn every_beginning_locks_until_its_end() {
        assert!(!after(&[]));
        for (on, off) in [
            (Signal::Asked(true), Signal::Asked(false)),
            (Signal::Session(true), Signal::Session(false)),
            (Signal::ScreenSaver(true), Signal::ScreenSaver(false)),
            (Signal::Locker(true), Signal::Locker(false)),
        ] {
            assert!(after(&[on]), "{on:?}");
            assert!(!after(&[on, off]), "{off:?}");
        }
    }

    #[test]
    fn waking_up_does_not_say_that_the_screen_is_free() {
        let (sleep, wake) = (Signal::Sleep(true), Signal::Sleep(false));
        assert!(after(&[sleep]) && after(&[sleep, wake]));
        for free in [
            Signal::Asked(false),
            Signal::Session(false),
            Signal::ScreenSaver(false),
            Signal::Locker(false),
        ] {
            assert!(!after(&[sleep, wake, free]), "{free:?}");
            assert!(after(&[sleep, free]), "still asleep, whatever {free:?}");
        }
        assert!(!after(&[wake]), "a sleep that nobody announced");
    }

    #[test]
    fn a_lock_the_desktop_is_sure_of_ends_only_with_its_word() {
        // The bar can be opened with a controller behind a lock that only the
        // chat heard of.
        for sure in [Signal::Session, Signal::ScreenSaver, Signal::Locker] {
            assert!(after(&[sure(true), Signal::Asked(false)]));
            assert!(!after(&[sure(true), Signal::Asked(true), sure(false)]));
        }
        let both = [Signal::Session(true), Signal::ScreenSaver(true)];
        assert!(after(&[both[0], both[1], Signal::Session(false)]));
        assert!(after(&[both[0], both[1], Signal::ScreenSaver(false)]));
    }

    #[test]
    fn a_press_in_a_window_of_ours_ends_every_lock() {
        let mut locked = Locked::default();
        for signal in [
            Signal::Asked(true),
            Signal::Session(true),
            Signal::ScreenSaver(true),
            Signal::Locker(true),
            Signal::Sleep(true),
        ] {
            locked.hear(signal);
            locked.pressed();
            assert!(!locked.is_locked(), "{signal:?}");
        }
    }
}
