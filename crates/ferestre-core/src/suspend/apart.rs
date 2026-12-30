//! What serves a game that can be suspended, apart from Ferestre's window: a systemd scope
//! of its own for the launch and all that it starts.
//!
//! A suspended game outlasts the window, and what was moved out of its memory is held by
//! its launch. Without this the launch is in the service that the desktop has made for the
//! window, and ends with that, for example if the desktop is told to quit Ferestre, or the
//! system stops the service as something in it runs out of memory.
//!
//! From an AppImage the launch has a mount of its own ([`command`]), and the process that
//! serves this goes along.

use crate::bar::start::outside;
use crate::running::own_uid;
use crate::{deadline, detached, updater};
use std::ffi::OsString;
use std::io::{Error, Result};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const SCOPE: &str = "ferestre-launch-";
/// How long the service manager may take to answer, and then to move us.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
const MOVES_WITHIN: Duration = Duration::from_secs(2);
const MANAGER: [&str; 4] = [
    "org.freedesktop.systemd1",
    "/org/freedesktop/systemd1",
    "org.freedesktop.systemd1.Manager",
    "StartTransientUnit",
];

/// How the window starts `ferestre` for a game that may be suspended: from the AppImage,
/// if it runs from one, so that the window's mount may go. `None` if there is no such mount.
pub fn command() -> Option<Command> {
    let mount = PathBuf::from(std::env::var_os("APPDIR")?);
    let image = updater::current_image()?;
    // One that was unpacked instead of mounted would not become `ferestre`, but wait for it.
    let device = |path: &Path| Some(std::fs::metadata(path).ok()?.dev());
    if device(&mount) == device(mount.parent()?) {
        return None;
    }
    let mut command = Command::new(image);
    for (name, value) in of_the_image(&mount, std::env::vars_os()) {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    detached::without_our_files(&mut command);
    Some(command)
}

/// What another mount of the image must not get to know of this one, and what is left of it.
fn of_the_image(
    mount: &Path,
    env: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, Option<OsString>)> {
    env.filter_map(|(name, value)| {
        if ["APPIMAGE", "ARGV0", "FERESTRE_PACKAGE_VERSION"]
            .iter()
            .any(|own| name == *own)
        {
            return Some((name, None));
        }
        let left = outside(value.clone(), mount);
        (left.as_ref() != Some(&value)).then_some((name, left))
    })
    .collect()
}

/// Go into a scope of our own, with what serves our AppImage's mount if nobody else uses
/// that. Before this launch starts anything, as that would stay behind.
pub fn leave_the_window() -> Result<()> {
    let pid = std::process::id();
    let is_apart = || own_group().is_some_and(|group| group.starts_with(SCOPE));
    // Of a service that was made for us alone we are the main process, and it ends with us.
    let has_its_own = std::env::var("SYSTEMD_EXEC_PID").is_ok_and(|main| main == pid.to_string());
    if is_apart() || has_its_own {
        return Ok(());
    }
    let started = super::Process::of(pid).map_or(0, |own| own.started);
    let unit = format!("{SCOPE}{pid}-{started}.scope");
    let mut pids = vec![pid];
    pids.extend(serves_our_mount(Path::new("/proc")));
    let mut command = Command::new("busctl");
    command.args(["--user", "--quiet", "call"]).args(MANAGER);
    command.args(request(&unit, &pids));
    let answer = deadline::output(&mut command, ANSWERS_WITHIN)?;
    if !answer.status.success() {
        let why = String::from_utf8_lossy(&answer.stderr).trim().to_string();
        return Err(Error::other(why));
    }
    let by = Instant::now() + MOVES_WITHIN;
    while !is_apart() {
        if Instant::now() >= by {
            return Err(Error::other("systemd did not do it in time"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// The arguments of `StartTransientUnit`, as `busctl` takes them.
fn request(unit: &str, pids: &[u32]) -> Vec<String> {
    let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
    let count = pids.len().to_string();
    let mut words = vec!["ssa(sv)a(sa(sv))", unit, "fail", "6", "PIDs", "au", &count];
    words.extend(pids.iter().map(String::as_str));
    words.extend(["Description", "s", "Ferestre: a game's launch"]);
    words.extend(["Slice", "s", "app.slice"]);
    words.extend(["CollectMode", "s", "inactive-or-failed"]);
    // As for the game's own scope: see `cgroup::scope_command`.
    words.extend(["OOMPolicy", "s", "continue"]);
    words.extend(["PartOf", "as", "1", "graphical-session.target", "0"]);
    words.into_iter().map(str::to_string).collect()
}

/// The name of our control group.
fn own_group() -> Option<String> {
    let groups = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let own = groups.lines().find_map(|line| line.strip_prefix("0::"))?;
    Some(own.rsplit('/').next()?.to_string())
}

/// The process that serves the AppImage mount we run from. The image's runtime keeps a pipe
/// between the two: the mount goes when nobody holds our end any more. `None` if something
/// else runs from the same mount.
fn serves_our_mount(proc: &Path) -> Option<u32> {
    let image = updater::current_image()?;
    let mount = PathBuf::from(std::env::var_os("APPDIR")?);
    let own = std::process::id();
    let pipes = pipes_of(proc, own);
    let mut serves = None;
    for entry in std::fs::read_dir(proc).ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        if pid == own || !entry.metadata().is_ok_and(|it| it.uid() == own_uid()) {
            continue;
        }
        let Ok(program) = std::fs::read_link(entry.path().join("exe")) else {
            continue;
        };
        if program.starts_with(&mount) {
            return None;
        }
        // The image may have been replaced meanwhile.
        let program = program.to_string_lossy();
        if Path::new(program.trim_end_matches(" (deleted)")) == image
            && pipes_of(proc, pid).iter().any(|pipe| pipes.contains(pipe))
        {
            serves = Some(pid);
        }
    }
    serves
}

fn pipes_of(proc: &Path, pid: u32) -> Vec<PathBuf> {
    let files = std::fs::read_dir(proc.join(pid.to_string()).join("fd"));
    let links = files.into_iter().flatten().flatten();
    let links = links.filter_map(|file| std::fs::read_link(file.path()).ok());
    links
        .filter(|link| link.to_string_lossy().starts_with("pipe:"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_mount_of_the_image_learns_nothing_of_this_one() {
        let env = [
            ("APPIMAGE", "/home/a/ferestre.AppImage"),
            ("APPDIR", "/tmp/.mount_a"),
            ("FERESTRE_PACKAGE_VERSION", "v1"),
            (
                "FERESTRE_SCRIPTS_DIR",
                "/tmp/.mount_a/usr/lib/ferestre/scripts",
            ),
            ("XODUS_CLI_DIR", "/opt/client"),
            ("PATH", "/tmp/.mount_a/usr/bin:/usr/bin"),
            ("LANG", "C"),
        ];
        let env = env.map(|(name, value)| (name.into(), value.into()));
        let changed = of_the_image(Path::new("/tmp/.mount_a"), env.into_iter());
        let gone = |name: &str| changed.contains(&(name.into(), None));
        assert!(gone("APPIMAGE") && gone("APPDIR") && gone("FERESTRE_PACKAGE_VERSION"));
        assert!(gone("FERESTRE_SCRIPTS_DIR"));
        assert!(changed.contains(&("PATH".into(), Some("/usr/bin".into()))));
        // The player's own choice, and the rest.
        assert_eq!(changed.len(), 5);
    }

    #[test]
    fn the_scope_gets_each_process_and_ends_with_the_desktop() {
        let words = request("ferestre-launch-1-2.scope", &[1, 7]).join(" ");
        assert!(
            words.starts_with("ssa(sv)a(sa(sv)) ferestre-launch-1-2.scope fail 6 PIDs au 2 1 7 ")
        );
        assert!(words.ends_with(" PartOf as 1 graphical-session.target 0"));
    }

    #[test]
    fn two_that_share_a_pipe_are_told_from_others() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let ours = pipes_of(Path::new("/proc"), std::process::id());
        let theirs = pipes_of(Path::new("/proc"), child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(theirs.iter().any(|pipe| ours.contains(pipe)));
        assert!(pipes_of(Path::new("/nonexistent"), 1).is_empty());
    }
}
