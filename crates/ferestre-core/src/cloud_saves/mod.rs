//! A game's Xbox saves, kept the same on this PC and in Xbox's cloud.
//!
//! The launcher does the files, the decisions and the questions. The client
//! signs in and talks to the service (see `client`). A sync happens only
//! before a game starts and after it and its Wine have ended.
//!
//! What it goes by, in docs/CLOUD-SAVES.md in full:
//! - Both sides are compared with the state they last had in common, never by
//!   time.
//! - Not known is not empty: an error, a damaged file or a new Wine prefix is
//!   no reason to delete or replace anything.
//! - Nothing is replaced unless what goes is in a backup that was read back.
//! - A sync that fails does not keep a game from starting.

use std::cell::Cell;

pub mod backup;
pub mod client;
pub mod decide;
pub mod events;
pub mod identity;
#[cfg(test)]
mod model;
pub mod state;
pub mod sync;
#[cfg(test)]
mod tests;
pub mod wgs;

thread_local! {
    /// Of a test: how many steps are left until this thread is "killed".
    static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
}

/// A place where a crash can leave something half done. Tests end the sync at
/// each of them; otherwise it does nothing.
fn step(_what: &str) {
    if cfg!(test) {
        let left = LEFT.get();
        LEFT.set(left.map(|left| left.saturating_sub(1)));
        if left == Some(0) {
            LEFT.set(None);
            std::panic::panic_any(Killed);
        }
    }
}

/// What a test ends a sync with.
struct Killed;
