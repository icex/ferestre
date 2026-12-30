//! What keeps memory that is out from ever coming back, told apart from what may pass:
//! too little room now, or a card that is busy.

use serde::{Deserialize, Serialize};
use std::io::{Error, ErrorKind};

/// Somewhere in the error where a game can never go on. Without one it may be of use
/// to try again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Broken {
    /// What is in the file is not what was written to it.
    Damaged,
    /// The file cannot be read any more: its drive has gone, for example.
    Unreadable,
    /// The game has ended.
    Ended,
    /// The graphics card, or its driver, does not take the memory back.
    Card,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, to: &mut std::fmt::Formatter) -> std::fmt::Result {
        to.write_str(match self {
            Broken::Damaged => "the game's memory on the disk is damaged",
            Broken::Unreadable => "cannot read the game's memory from the disk",
            Broken::Ended => "the game has ended",
            Broken::Card => "the graphics card does not take the game's memory back",
        })
    }
}

impl std::error::Error for Broken {}

impl Broken {
    pub fn of(error: &anyhow::Error) -> Option<Broken> {
        error.downcast_ref::<Broken>().copied()
    }
}

/// An error of reading the file.
pub(crate) fn by_the_disk(error: Error) -> anyhow::Error {
    let passes = matches!(error.raw_os_error(), Some(libc::ENOMEM | libc::EAGAIN))
        || error.kind() == ErrorKind::Interrupted;
    let error = anyhow::Error::new(error);
    match passes {
        true => error.context("the game's memory cannot be read from the disk now"),
        false => error.context(Broken::Unreadable),
    }
}

/// An error of making a game's buffers again. A card that has been reset or has gone
/// says so, and so does a driver that does not know what it is asked for. Anything
/// else, such as no room, may pass.
pub(crate) fn by_the_card(error: anyhow::Error) -> anyhow::Error {
    if Broken::of(&error).is_some() {
        return error;
    }
    let number = error
        .chain()
        .find_map(|it| it.downcast_ref::<Error>()?.raw_os_error());
    match number {
        Some(libc::ENODEV | libc::ECANCELED | libc::EINVAL | libc::ENOENT) => {
            error.context(Broken::Card)
        }
        _ => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn only_what_does_not_pass_is_broken() {
        let error = Error::from_raw_os_error;
        let disk = |number| Broken::of(&by_the_disk(error(number)));
        assert_eq!(disk(libc::EIO), Some(Broken::Unreadable));
        assert_eq!(disk(libc::ENODEV), Some(Broken::Unreadable));
        assert_eq!(disk(libc::ENOMEM), None);
        let short = Error::from(ErrorKind::UnexpectedEof);
        assert_eq!(Broken::of(&by_the_disk(short)), Some(Broken::Unreadable));

        let card = |number| {
            let failed = Err::<(), _>(error(number)).context("cannot make a buffer");
            Broken::of(&by_the_card(failed.unwrap_err()))
        };
        assert_eq!(card(libc::ECANCELED), Some(Broken::Card));
        for passes in [libc::ENOMEM, libc::ENOSPC, libc::EBUSY] {
            assert_eq!(card(passes), None);
        }
        // Found as the buffers are filled, and no fault of the card's.
        let damaged = anyhow::Error::new(Broken::Damaged).context("buffer 7");
        assert_eq!(Broken::of(&by_the_card(damaged)), Some(Broken::Damaged));
    }
}
