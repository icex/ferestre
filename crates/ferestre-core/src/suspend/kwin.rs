//! Getting a game's windows out of the way before it stands still, and back.
//!
//! KWin disconnects a Wayland window that does not read what the pointer does
//! over it, and the game is lost with it. So the windows are minimised first,
//! and nothing is frozen before KWin has said that they are. A script then
//! stays in KWin that thaws the game when the player brings one of its windows
//! back from the taskbar, whether Ferestre runs or not. It does the same when
//! KWin finds that a window does not answer, which it only asks when it wants
//! the window closed: by the player in the taskbar, or signing out. The game
//! then closes as it would have, and does not hold up the sign-out.
//!
//! The in-game bar finds a game's window through KWin's window protocol
//! (`kwin.rs` in `ferestre-overlay`), which is of no use here: what is asked for
//! there ends with the connection, so nothing would be left to wake the game,
//! and Plasma has it for every program only since 6.8. Nor need the bar be on.

use crate::dbus::Bus;
use anyhow::{bail, Context, Result};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const KWIN: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";
/// How long KWin may take to say what a script found.
const ANSWER: Duration = Duration::from_secs(3);

pub(super) struct Kwin<'a> {
    bus: Bus,
    /// Where scripts are put for KWin to read.
    dir: &'a Path,
    /// The game's scope, which also names its script.
    unit: &'a str,
}

/// A script's file, gone once KWin has read it.
struct Script(PathBuf);

impl Drop for Script {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl<'a> Kwin<'a> {
    pub(super) fn connect(dir: &'a Path, unit: &'a str) -> Result<Self> {
        let bus = Bus::session().context("the desktop cannot be reached")?;
        Ok(Kwin { bus, dir, unit })
    }

    /// KWin's own process.
    pub(super) fn pid(&mut self) -> Option<u32> {
        let dbus = "org.freedesktop.DBus";
        let of = "GetConnectionUnixProcessID";
        let pid = self
            .bus
            .call(dbus, "/org/freedesktop/DBus", dbus, of, &[KWIN]);
        Some(u32::from_le_bytes(pid.ok()?.get(..4)?.try_into().ok()?))
    }

    /// Minimise the windows of `pids` and leave the script that wakes the game.
    /// Nothing is changed if one of them does not go. Returns whose windows they
    /// are.
    pub(super) fn hide(&mut self, pids: &[u32]) -> Result<Vec<u32>> {
        let source = hide(pids, self.unit, self.bus.name());
        self.run(self.unit, &source)?;
        let answer = self.answer();
        let owners = answer
            .as_ref()
            .ok()
            .and_then(|answer| serde_json::from_str(answer.strip_prefix("hidden ")?).ok());
        if let Some(owners) = owners {
            return Ok(owners);
        }
        self.forget();
        match answer?.as_str() {
            "none" => bail!("its window is not there yet"),
            _ => bail!("its window cannot be minimised"),
        }
    }

    /// Whether every window of `pids` is minimised.
    pub(super) fn are_hidden(&mut self, pids: &[u32]) -> Result<bool> {
        let source = are_hidden(pids, self.bus.name());
        let name = format!("{}-look", self.unit);
        let answer = self.run(&name, &source).and_then(|()| self.answer());
        self.unload(&name);
        Ok(answer? == "hidden")
    }

    /// Bring the windows of `pids` back, the last used one in front.
    pub(super) fn show(&mut self, pids: &[u32]) -> Result<()> {
        let name = format!("{}-show", self.unit);
        let shown = self.run(&name, &show(pids));
        self.unload(&name);
        shown
    }

    /// Take the script away that wakes the game.
    pub(super) fn forget(&mut self) {
        let unit = self.unit;
        self.unload(unit);
    }

    fn answer(&mut self) -> Result<String> {
        self.bus
            .wait_for_call("Answer", ANSWER)
            .context("KWin did not say whether the window is minimised")
    }

    fn unload(&mut self, name: &str) {
        let _ = self
            .bus
            .call(KWIN, "/Scripting", SCRIPTING, "unloadScript", &[name]);
    }

    fn run(&mut self, name: &str, source: &str) -> Result<()> {
        // One of the same name would not be loaded again.
        self.unload(name);
        let file = Script(self.dir.join(format!("{name}.js")));
        let _ = std::fs::remove_file(&file.0);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file.0)
            .and_then(|mut out| out.write_all(source.as_bytes()))
            .with_context(|| format!("writing {}", file.0.display()))?;
        let path = file.0.to_str().context("the state folder is not UTF-8")?;
        let id = self
            .bus
            .call(KWIN, "/Scripting", SCRIPTING, "loadScript", &[path, name])
            .context("KWin did not take a script")?;
        let id = id.get(..4).and_then(|id| id.try_into().ok());
        let Some(id) = id.map(i32::from_le_bytes).filter(|id| *id >= 0) else {
            bail!("KWin did not take a script");
        };
        self.bus
            .call(
                KWIN,
                &format!("/Scripting/Script{id}"),
                "org.kde.kwin.Script",
                "run",
                &[],
            )
            .context("KWin did not run a script")?;
        Ok(())
    }
}

/// `windows`: the game's, dialogs included.
fn windows(pids: &[u32]) -> String {
    format!(
        "const pids = {};\n\
         const windows = Array.from(workspace.stackingOrder)\n    \
             .filter(w => pids.includes(w.pid) && (w.normalWindow || w.dialog));\n",
        serde_json::to_string(pids).unwrap()
    )
}

fn tell(to: &str) -> String {
    format!(
        "const tell = text => callDBus({}, '/', 'io.github.icex.ferestre.Suspend', 'Answer', text);\n",
        serde_json::to_string(to).unwrap()
    )
}

fn hide(pids: &[u32], unit: &str, to: &str) -> String {
    format!(
        "{}{}const unit = {};\n{}",
        windows(pids),
        tell(to),
        serde_json::to_string(unit).unwrap(),
        "\
const before = windows.filter(w => !w.minimized);
for (const w of before) w.minimized = true;
if (!windows.some(w => w.normalWindow)) {
    tell('none');
} else if (!windows.every(w => w.minimized)) {
    for (const w of before) w.minimized = false;
    tell('stays');
} else {
    const ids = windows.map(w => String(w.internalId));
    const wake = () => callDBus('org.freedesktop.systemd1', '/org/freedesktop/systemd1',
        'org.freedesktop.systemd1.Manager', 'ThawUnit', unit);
    workspace.windowActivated.connect(w => {
        if (w && ids.includes(String(w.internalId))) wake();
    });
    for (const w of windows) {
        w.minimizedChanged.connect(() => { if (!w.minimized) wake(); });
        w.unresponsiveChanged.connect(() => { if (w.unresponsive) wake(); });
    }
    tell('hidden ' + JSON.stringify(windows.map(w => w.pid)));
}
"
    )
}

fn are_hidden(pids: &[u32], to: &str) -> String {
    format!(
        "{}{}tell(windows.every(w => w.minimized) ? 'hidden' : 'stays');\n",
        windows(pids),
        tell(to)
    )
}

fn show(pids: &[u32]) -> String {
    format!(
        "{}{}",
        windows(pids),
        "\
for (const w of windows) w.minimized = false;
const front = windows.filter(w => w.normalWindow).pop();
if (front) {
    if (front.desktops.length) workspace.currentDesktop = front.desktops[0];
    workspace.activeWindow = front;
}
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_names_exactly_this_games_processes_and_scope() {
        let source = hide(&[12, 34], "ferestre-game-1.scope", ":1.7");
        assert!(source.starts_with("const pids = [12,34];\n"));
        assert!(source.contains("const unit = \"ferestre-game-1.scope\";"));
        assert!(source.contains("callDBus(\":1.7\", '/'"));
        assert!(show(&[]).starts_with("const pids = [];"));
    }
}
