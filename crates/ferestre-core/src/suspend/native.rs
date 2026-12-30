//! Which process is the game where that is a Linux program, and whether what has a
//! window beside it may stand still too.
//!
//! What belongs to the launch is what its control group has: there nothing can get in
//! or out unseen, whatever a wrapper does with the environment and the process
//! numbers of the game. What of it may be a game, [`crate::bar::native`] knows. Of
//! those with a window the biggest is the game. Helpers have none: what a sandbox is
//! made with, and what brings it the desktop, the controllers or the sound.
//!
//! Its memory goes where that of others goes, if it does nothing with it that is not
//! known: see `ferestre_vram::Program`.

use super::room;
use crate::bar::{self, native};
use crate::running;
use anyhow::{ensure, Context, Result};
use std::path::Path;
use std::time::Duration;

/// For so long a launch without a window is one that starts. A first start can take
/// longer, but then there is no window to put away either.
const STARTS: Duration = Duration::from_secs(120);

/// Whether the game of a scope with the processes `pids` is a Linux program, if it may
/// be: a wrapper can also go on to Wine.
pub(super) fn is_it(proc_root: &Path, pids: &[u32]) -> bool {
    !pids.iter().any(|pid| {
        let cmdline = std::fs::read(proc_root.join(format!("{pid}/cmdline")));
        cmdline.is_ok_and(|it| running::is_of_wine(&it)) || bar::is_windows_program(proc_root, *pid)
    })
}

/// For how long the oldest of `pids` runs.
pub(crate) fn age(proc_root: &Path, pids: &[u32]) -> Duration {
    let started = pids
        .iter()
        .filter_map(|pid| bar::start_time(proc_root, *pid));
    let uptime = std::fs::read_to_string(proc_root.join("uptime")).unwrap_or_default();
    let uptime: f64 = uptime
        .split(' ')
        .next()
        .and_then(|it| it.parse().ok())
        .unwrap_or(0.0);
    // SAFETY: only reads a constant of the system.
    let a_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1);
    let began = started
        .min()
        .map_or(uptime, |it| it as f64 / a_second as f64);
    Duration::from_secs_f64((uptime - began).max(0.0))
}

/// The game among `pids`, whose windows are `owners`'. An error if it cannot be told, or if
/// one of the windows is another program's: it may have work of the player's in it.
pub(super) fn game(proc_root: &Path, pids: &[u32], owners: &[u32], age: Duration) -> Result<u32> {
    let Some(game) = find(proc_root, pids, owners) else {
        ensure!(age >= STARTS, "The game is still starting");
        let what = if owners.is_empty() {
            "finds no window of this game"
        } else {
            "cannot tell which program is the game"
        };
        anyhow::bail!("Ferestre {what}, so it cannot suspend it");
    };
    for pid in owners.iter().filter(|pid| !is_part(proc_root, **pid, game)) {
        let name = native::program(proc_root, *pid).context("A part of the game has ended")?;
        ensure!(
            name.starts_with("gamescope"),
            "{name}, which the game started, would stop with it. Close {name} first"
        );
    }
    Ok(game)
}

/// Those of `owners` whose windows are the game's.
pub(super) fn windows(proc_root: &Path, pids: &[u32], owners: &[u32]) -> Vec<u32> {
    let Some(game) = find(proc_root, pids, owners) else {
        return Vec::new();
    };
    let mut own = owners.to_vec();
    own.retain(|pid| is_part(proc_root, *pid, game));
    own
}

/// Those of `owners` that are other programs, a browser for example: a stop of the game is
/// not to end them, as there may be work of the player's in them.
pub(super) fn beside(proc_root: &Path, pids: &[u32], owners: &[u32]) -> Vec<u32> {
    let own = windows(proc_root, pids, owners);
    let is_other = |pid: &u32| {
        !own.contains(pid)
            && native::program(proc_root, *pid)
                .is_some_and(|name| !native::is_dialog(&name) && !name.starts_with("gamescope"))
    };
    owners.iter().copied().filter(is_other).collect()
}

/// `pids` without the programs `beside` the game and what they have started.
pub(super) fn without(proc_root: &Path, pids: &[u32], beside: &[u32]) -> Vec<u32> {
    let is_theirs = |pid: u32| {
        let mut beside = beside.iter();
        beside.any(|it| *it == pid || native::descends_from(proc_root, pid, *it))
    };
    let mut rest = pids.to_vec();
    rest.retain(|pid| !is_theirs(*pid));
    rest
}

fn find(proc_root: &Path, pids: &[u32], owners: &[u32]) -> Option<u32> {
    let is_ours = |pid| pids.contains(&pid);
    let may = |pid: &u32| is_ours(*pid) && native::may_be_a_game(proc_root, *pid, is_ours);
    let all = owners.iter().copied().filter(may);
    all.max_by_key(|pid| room::held(proc_root, *pid))
}

/// Whether it is the same program, or a launcher that started the game.
fn is_part(proc_root: &Path, pid: u32, game: u32) -> bool {
    let program = |pid| native::program(proc_root, pid);
    pid == game
        || program(pid).is_some_and(|name| Some(name) == program(game))
        || native::is_started_by(proc_root, game, pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::native::tests::Proc;

    const HOUR: Duration = Duration::from_secs(3600);

    /// A wrapper, a sandbox, the game in it and what serves it. The game is 40.
    fn scope() -> (Proc, Vec<u32>) {
        let proc = Proc::new();
        for (pid, parent, exe, size) in [
            (20, 1, "/usr/bin/bash", 4),
            (21, 20, "/games/context", 900),
            (22, 21, "/usr/bin/python3.14", 800),
            (30, 21, "/usr/bin/bwrap", 2),
            (31, 30, "/usr/bin/bwrap", 2),
            (40, 31, "/games/native", 500),
        ] {
            add(&proc, pid, parent, exe, size);
        }
        (proc, vec![20, 21, 22, 30, 31, 40])
    }

    fn add(proc: &Proc, pid: u32, parent: u32, exe: &str, size: u32) {
        let dir = proc.add(pid, parent, exe, None);
        std::fs::write(
            dir.join("status"),
            format!("VmRSS:\t{size} kB\nVmSwap:\t0 kB\n"),
        )
        .unwrap();
    }

    fn why(proc: &Proc, pids: &[u32], owners: &[u32], age: Duration) -> String {
        format!("{:#}", game(proc.root(), pids, owners, age).unwrap_err())
    }

    #[test]
    fn the_game_is_what_has_the_window_and_not_a_bigger_helper() {
        let (proc, mut pids) = scope();
        assert!(is_it(proc.root(), &pids));
        assert_eq!(game(proc.root(), &pids, &[40, 40], HOUR).unwrap(), 40);
        // Another process of its own has one too, and so has the launcher that started it.
        add(&proc, 41, 40, "/games/native", 1200);
        pids.push(41);
        assert_eq!(game(proc.root(), &pids, &[40, 41], HOUR).unwrap(), 41);
        assert_eq!(game(proc.root(), &pids, &[21, 40, 41], HOUR).unwrap(), 41);
        assert_eq!(windows(proc.root(), &pids, &[40, 41]), [40, 41]);
        // One that is not in the scope is never it.
        assert!(why(&proc, &pids, &[99], HOUR).contains("cannot tell"));
    }

    #[test]
    fn a_browser_or_another_program_beside_it_refuses() {
        let (proc, mut pids) = scope();
        for (pid, exe) in [(50, "/usr/lib/firefox/firefox"), (51, "/usr/bin/editor")] {
            add(&proc, pid, 40, exe, 100);
            pids.push(pid);
            let name = exe.rsplit('/').next().unwrap();
            let said = why(&proc, &pids, &[40, pid], HOUR);
            assert!(said.contains(&format!("Close {name} first")), "{said}");
            assert_eq!(windows(proc.root(), &pids, &[40, pid]), [40]);
        }
    }

    #[test]
    fn a_stop_leaves_the_browser_and_what_it_started() {
        let (proc, all) = scope();
        let mut pids = all.clone();
        for (pid, parent, exe) in [
            (50, 40, "/usr/lib/firefox/firefox"),
            (51, 50, "/usr/lib/firefox/helper"),
            (52, 20, "/usr/bin/zenity"),
        ] {
            add(&proc, pid, parent, exe, 100);
            pids.push(pid);
        }
        let to_end = [all.as_slice(), &[52]].concat();
        // Also once the game has closed its window, or has ended.
        for owners in [&[40, 50, 52][..], &[50, 52]] {
            let beside = beside(proc.root(), &pids, owners);
            assert_eq!(beside, [50]);
            assert_eq!(without(proc.root(), &pids, &beside), to_end);
        }
        assert_eq!(without(proc.root(), &pids, &[]), pids);
    }

    #[test]
    fn it_is_only_called_starting_while_that_can_be() {
        let (proc, mut pids) = scope();
        assert_eq!(
            why(&proc, &pids, &[], Duration::ZERO),
            "The game is still starting"
        );
        assert!(why(&proc, &pids, &[], HOUR).contains("finds no window"));
        add(&proc, 50, 20, "/usr/bin/zenity", 100);
        pids.push(50);
        assert_eq!(
            why(&proc, &pids, &[50], Duration::ZERO),
            "The game is still starting"
        );
        assert!(why(&proc, &pids, &[50], HOUR).contains("cannot tell which"));
        // Clock ticks: the oldest began at 200, which are two seconds.
        std::fs::write(proc.root().join("uptime"), "62.50 100.00\n").unwrap();
        let old = age(proc.root(), &pids).as_secs_f64();
        assert!((60.0..61.0).contains(&old), "{old}");
    }

    #[test]
    fn once_wine_runs_there_it_is_wines() {
        let (proc, mut pids) = scope();
        pids.push(60);
        for exe in [
            "/opt/files/bin/wineserver",
            "/opt/files/bin/wine64-preloader",
        ] {
            add(&proc, 60, 20, exe, 100);
            assert!(!is_it(proc.root(), &pids), "{exe}");
        }
    }
}
