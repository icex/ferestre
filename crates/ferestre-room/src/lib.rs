//! Suspended games that are still there after a restart of the computer.
//!
//! A game is started in a room of its own ([`room`]): it sees only its own
//! processes, `/tmp`, shared memory and clock, so that all of these can be made
//! again as they were. When it is suspended, CRIU, a program of its own that
//! Ferestre brings, writes its processes to pipes, and [`store`] encrypts what
//! comes out of them into one file ([`save`]). Beside it lies a [`record`] of
//! everything outside the room that the game depends on, and [`kept`] copies of
//! the system's files that an update may replace. After a restart the record is
//! looked at first, and if nothing speaks against it the game goes on in a new
//! room ([`restore`]). A save is used once.
//!
//! See `docs/SUSPEND-GAMES.md`.

pub mod card;
mod criu;
pub mod kept;
pub mod key;
pub mod place;
pub mod record;
pub mod restore;
pub mod room;
pub mod save;
pub mod store;
mod streamer;
pub mod survey;
mod sys;
mod tmp;
pub mod window;

pub use criu::{hook, Tools};
pub use survey::{controllers, survey};
