//! Titles that run in a room of their own (`ferestre-room`), seen from outside.
//! Their Wine server is in there: a program that is to reach the title has to be
//! started in the same room, or it would start a second server on the prefix.

use crate::paths::Paths;
use crate::running::{everything_in, own_uid};
use crate::suspend::Games;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const PROGRAM: &str = "ferestre-room";
/// For development and tests: where that program is.
const PROGRAM_ENV: &str = "FERESTRE_ROOM_BIN";

/// A program that comes with Ferestre: beside this one, or in `PATH`.
pub(crate) fn beside_us(name: &str, instead: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(instead) {
        return Some(path.into());
    }
    let own = std::env::current_exe().ok()?;
    let near = own.parent().map(|dir| dir.join(name));
    let near = near.filter(|path| path.is_file());
    near.or_else(|| {
        let path = std::env::var_os("PATH")?;
        let mut all = std::env::split_paths(&path).map(|dir| dir.join(name));
        all.find(|path| path.is_file())
    })
}

pub fn program() -> Option<PathBuf> {
    beside_us(PROGRAM, PROGRAM_ENV)
}

/// Whether the process at `dir` of `/proc` is in such a room, by the launches there are
/// records of: what is in it, any program can make.
pub(crate) fn is_room(dir: &Path) -> bool {
    let processes = |dir: &Path| std::fs::read_link(dir.join("ns/pid")).ok();
    let Some((own, paths)) = processes(dir).zip(Paths::from_env().ok()) else {
        return false;
    };
    let mut rooms = Games::of(&paths).rooms().into_iter();
    rooms.any(|first| processes(&Path::new("/proc").join(first.to_string())).as_ref() == Some(&own))
}

/// A process in the room of the title that runs in `prefix`, if it has one.
pub fn beside(prefix: &Path) -> Option<u32> {
    let all = everything_in(Path::new("/proc"), own_uid(), prefix);
    all.into_iter()
        .find(|pid| is_room(&Path::new("/proc").join(pid.to_string())))
}

/// `path` as process `pid` sees it.
pub fn seen(pid: u32, path: impl AsRef<Path>) -> PathBuf {
    ferestre_room::room::seen(pid as i32, path)
}

/// `program`, to be run where process `there` of a title is.
pub fn command(program: &Path, there: Option<u32>) -> Command {
    let there = there.filter(|pid| is_room(&Path::new("/proc").join(pid.to_string())));
    let Some((pid, room)) = there.zip(self::program()) else {
        return Command::new(program);
    };
    let mut command = Command::new(room);
    command.args(["enter", &pid.to_string(), "--"]).arg(program);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_that_is_in_no_room_is_reached_as_always() {
        let own = std::process::id();
        let command = command(Path::new("/opt/wine"), Some(own));
        assert_eq!(command.get_program(), "/opt/wine");
        assert!(!is_room(Path::new("/proc/self")));
        assert!(beside(Path::new("/nonexistent/prefix")).is_none());
        // Another program's folder of that name makes no room.
        let folder = Path::new(ferestre_room::room::OWN);
        let is_ours = std::fs::create_dir(folder).is_ok();
        let is_taken_for_one = is_room(Path::new("/proc/self"));
        if is_ours {
            std::fs::remove_dir(folder).unwrap();
        }
        assert!(!is_taken_for_one);
    }
}
