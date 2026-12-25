//! Ends a bar that hangs with the X11 grabs.
//!
//! No other program gets a key or a click while it has them, and only the end
//! of the process takes them from one that hangs. It ends by a signal, as in a
//! crash, after which the launch starts the bar again. An exit would say that
//! this desktop cannot show it.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::Thread;
use std::time::Duration;

/// This many seconds without a sign of life from the main loop. Setting up the
/// graphics driver can block it for some.
const MOST: u32 = 10;
/// In place of a number of seconds: there is nothing to watch.
const OFF: u32 = u32::MAX;

pub struct Watchdog {
    silent: Arc<AtomicU32>,
    thread: Thread,
}

impl Watchdog {
    pub fn start() -> Self {
        Self::with(Duration::from_secs(1), || {
            // What hangs can have a lock that anything more would wait for.
            let why = "the in-game bar hangs with the keyboard and mouse: ending it\n";
            unsafe {
                libc::write(libc::STDERR_FILENO, why.as_ptr().cast(), why.len());
                libc::kill(libc::getpid(), libc::SIGKILL);
            }
        })
    }

    fn with(second: Duration, end: impl Fn() + Send + 'static) -> Self {
        let silent = Arc::new(AtomicU32::new(OFF));
        let watched = silent.clone();
        let thread = std::thread::spawn(move || loop {
            if watched.load(Ordering::Relaxed) == OFF {
                std::thread::park();
                continue;
            }
            // Counted here, as a program that was stopped does not hang.
            std::thread::sleep(second);
            let before = watched.load(Ordering::Relaxed);
            let is_silent = before != OFF
                && watched
                    .compare_exchange(before, before + 1, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok();
            if is_silent && before + 1 >= MOST {
                end();
            }
        });
        Watchdog {
            silent,
            thread: thread.thread().clone(),
        }
    }

    /// The main loop's sign of life, and whether the bar has a grab now. To be
    /// called again and again while it has one.
    pub fn mind(&self, has_grab: bool) {
        let now = if has_grab { 0 } else { OFF };
        if self.silent.swap(now, Ordering::Relaxed) == OFF && has_grab {
            self.thread.unpark();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_silence_with_a_grab_ends_the_bar() {
        const SECOND: Duration = Duration::from_millis(50);
        let (ended, end) = std::sync::mpsc::channel();
        let dog = Watchdog::with(SECOND, move || ended.send(()).unwrap_or_default());
        let goes_on = |seconds: u32| end.recv_timeout(SECOND * seconds).is_err();
        assert!(goes_on(MOST + 2));
        for _ in 0..MOST + 2 {
            dog.mind(true);
            assert!(goes_on(1));
        }
        dog.mind(false);
        assert!(goes_on(MOST + 2));
        dog.mind(true);
        assert!(end.recv_timeout(Duration::from_secs(20)).is_ok());
    }
}
