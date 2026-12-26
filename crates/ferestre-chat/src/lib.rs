//! The parts of the chat that need neither GTK nor WebKit.

pub mod calls;
pub mod capture;
pub mod gate;
pub mod locked;
pub mod lockers;
pub mod protocol;
pub mod sandbox;
pub mod sites;
pub mod storage;

/// The descriptor on which the window tells its parent which notification is
/// up, so that a crash does not leave it on screen.
pub const NOTICE_FD_VAR: &str = "FERESTRE_CHAT_NOTICE_FD";

/// How the window's program ends when it has told the bar why itself. GTK ends
/// it with 1 when the display goes away.
pub const EXPLAINED: i32 = 69;
