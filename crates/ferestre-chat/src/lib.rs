//! The parts of the chat that need neither GTK nor WebKit.

pub mod capture;
pub mod protocol;
pub mod sites;
pub mod storage;

/// The descriptor on which the window tells its parent which notification is
/// up, so that a crash does not leave it on screen.
pub const NOTICE_FD_VAR: &str = "FERESTRE_CHAT_NOTICE_FD";
