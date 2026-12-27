//! Getting a game's windows out of the way before it stands still, and back.
//!
//! A game must not see that it is minimised. Under X11 some do not bear it:
//! Wine maps Stardew Valley's window again, so that it comes back at once, and
//! Minecraft for Windows stays black after it. So the game first only loses the
//! focus, which makes it let go of the pointer. Then it is frozen, and only then
//! minimised, at once: KWin disconnects a Wayland window that does not read what
//! the pointer does over it, and the game is lost with it. Going on is the same
//! backwards: its windows are back before it runs.
//!
//! A script is put into KWin before the freeze, and stays there, that thaws the game when the player brings one of its
//! windows back from the taskbar, whether Ferestre runs or not. It does the same
//! when KWin finds that a window does not answer, which it only asks when it
//! wants the window closed: by the player in the taskbar, or signing out. The
//! game then closes as it would have, and does not hold up the sign-out.
//!
//! The in-game bar finds a game's window through KWin's window protocol
//! (`kwin.rs` in `ferestre-overlay`), which is of no use here: what is asked for
//! there ends with the connection, so nothing would be left to wake the game,
//! and Plasma has it for every program only since 6.8. Nor need the bar be on.

use crate::dbus::Bus;
use anyhow::{ensure, Context, Result};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const KWIN: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";
/// How long KWin may take to say what a script found.
const ANSWER: Duration = Duration::from_secs(3);
/// More scripts than anybody has.
const FILLERS: usize = 100;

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

    /// Whose the windows of `pids` are. Fails while there is none.
    pub(super) fn owners(&mut self, pids: &[u32]) -> Result<Vec<u32>> {
        let owners: Vec<u32> = serde_json::from_str(&self.ask("look", &owners(pids))?)?;
        ensure!(!owners.is_empty(), "its window is not there yet");
        Ok(owners)
    }

    /// Take the focus from the windows of `pids`, as another window would.
    pub(super) fn leave(&mut self, pids: &[u32]) -> Result<()> {
        self.ask("leave", &leave(pids)).map(drop)
    }

    /// Leave the script that wakes the game of `pids`. It stays until
    /// [`Kwin::forget`].
    pub(super) fn watch(&mut self, pids: &[u32]) -> Result<()> {
        self.run(self.unit, &watch(pids, self.unit))?;
        self.answer().map(drop)
    }

    /// Minimise the windows of `pids`, which stand still. Nothing is changed if
    /// one of them does not go.
    pub(super) fn hide(&mut self, pids: &[u32]) -> Result<()> {
        ensure!(
            self.ask("hide", &hide(pids))? == "hidden",
            "its window cannot be minimised"
        );
        Ok(())
    }

    /// Whether every window of `pids` is minimised.
    pub(super) fn are_hidden(&mut self, pids: &[u32]) -> Result<bool> {
        Ok(self.ask("look", &are_hidden(pids))? == "hidden")
    }

    /// Bring the windows of `pids` back, the last used one in front unless one
    /// of `beside` has the focus. They are when this returns.
    pub(super) fn show(&mut self, pids: &[u32], beside: &[u32]) -> Result<()> {
        self.ask("show", &show(pids, beside)).map(drop)
    }

    /// Take the script away that wakes the game.
    pub(super) fn forget(&mut self) {
        let unit = self.unit;
        self.unload(unit);
    }

    /// Run a script that ends with what it tells.
    fn ask(&mut self, what: &str, source: &str) -> Result<String> {
        let name = format!("{}-{what}", self.unit);
        let answer = self.run(&name, source).and_then(|()| self.answer());
        self.unload(&name);
        answer
    }

    fn answer(&mut self) -> Result<String> {
        self.bus
            .wait_for_call("Answer", ANSWER)
            .context("KWin did not say what it did with the window")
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
        let source = format!("{}{source}", tell(self.bus.name()));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file.0)
            .and_then(|mut out| out.write_all(source.as_bytes()))
            .with_context(|| format!("writing {}", file.0.display()))?;
        let path = file.0.to_str().context("the state folder is not UTF-8")?;
        let mut fillers = Vec::new();
        let id = self.load(path, name, &mut fillers);
        for filler in fillers {
            self.unload(&filler);
        }
        let id = id?;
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

    /// Load a script under a number that is no other's, and return that.
    ///
    /// KWin numbers a script by how many there are. Once an earlier one has
    /// been taken away that is also the number of a later one, and the new
    /// script cannot be reached by it. So `fillers` are loaded, and never run,
    /// until the number is free.
    fn load(&mut self, path: &str, name: &str, fillers: &mut Vec<String>) -> Result<i32> {
        let introspect = "org.freedesktop.DBus.Introspectable";
        let xml = self
            .bus
            .call(KWIN, "/Scripting", introspect, "Introspect", &[])
            .context("KWin did not say which scripts it has")?;
        let taken = numbers(&String::from_utf8_lossy(&xml));
        loop {
            let id = self.load_as(path, name)?;
            if !taken.contains(&id) {
                return Ok(id);
            }
            self.unload(name);
            ensure!(fillers.len() < FILLERS, "KWin has no number for a script");
            let filler = format!("{name}-{}", fillers.len());
            self.load_as(path, &filler)?;
            fillers.push(filler);
        }
    }

    fn load_as(&mut self, path: &str, name: &str) -> Result<i32> {
        let id = self
            .bus
            .call(KWIN, "/Scripting", SCRIPTING, "loadScript", &[path, name])
            .context("KWin did not take a script")?;
        let id = id.get(..4).and_then(|id| id.try_into().ok());
        id.map(i32::from_le_bytes)
            .filter(|id| *id >= 0)
            .context("KWin did not take a script")
    }
}

/// The numbers of the scripts in what D-Bus says of `/Scripting`.
fn numbers(xml: &str) -> Vec<i32> {
    let nodes = xml.split("<node name=\"Script").skip(1);
    nodes
        .filter_map(|node| node.split('"').next()?.parse().ok())
        .collect()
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

fn owners(pids: &[u32]) -> String {
    format!(
        "{}{}",
        windows(pids),
        "\
const there = windows.some(w => w.normalWindow) ? windows : [];
tell(JSON.stringify(there.map(w => w.pid)));
"
    )
}

fn leave(pids: &[u32]) -> String {
    format!(
        "{}{}",
        windows(pids),
        "\
if (windows.includes(workspace.activeWindow)) workspace.activeWindow = null;
tell('left');
"
    )
}

/// A window that comes up between this and the freeze is seen to as well.
fn watch(pids: &[u32], unit: &str) -> String {
    format!(
        "const pids = {};\nconst unit = {};\n{}",
        serde_json::to_string(pids).unwrap(),
        serde_json::to_string(unit).unwrap(),
        "\
const own = w => w && pids.includes(w.pid) && (w.normalWindow || w.dialog);
const wake = () => callDBus('org.freedesktop.systemd1', '/org/freedesktop/systemd1',
    'org.freedesktop.systemd1.Manager', 'ThawUnit', unit);
const follow = w => {
    if (!own(w)) return;
    w.minimizedChanged.connect(() => { if (!w.minimized) wake(); });
    // A game that waits until its picture is shown closes only then.
    w.unresponsiveChanged.connect(() => {
        if (!w.unresponsive) return;
        for (const w of Array.from(workspace.stackingOrder).filter(own)) w.minimized = false;
        wake();
    });
};
workspace.windowActivated.connect(w => { if (own(w)) wake(); });
workspace.windowAdded.connect(follow);
Array.from(workspace.stackingOrder).forEach(follow);
tell('watches');
"
    )
}

fn hide(pids: &[u32]) -> String {
    format!(
        "{}{}",
        windows(pids),
        "\
// Or the next of its windows would be activated, which wakes it.
if (windows.includes(workspace.activeWindow)) workspace.activeWindow = null;
const before = windows.filter(w => !w.minimized);
for (const w of before) w.minimized = true;
if (!windows.every(w => w.minimized)) {
    for (const w of before) w.minimized = false;
    tell('stays');
} else {
    // What the player sees now has the focus, as after any minimising.
    if (!workspace.activeWindow) {
        const next = Array.from(workspace.stackingOrder).filter(w => w.normalWindow && !w.minimized
            && (!w.desktops.length || w.desktops.includes(workspace.currentDesktop))).pop();
        if (next) workspace.activeWindow = next;
    }
    tell('hidden');
}
"
    )
}

fn are_hidden(pids: &[u32]) -> String {
    format!(
        "{}tell(windows.every(w => w.minimized) ? 'hidden' : 'stays');\n",
        windows(pids)
    )
}

fn show(pids: &[u32], beside: &[u32]) -> String {
    format!(
        "{}const beside = {};\n{}",
        windows(pids),
        serde_json::to_string(beside).unwrap(),
        "\
const active = workspace.activeWindow;
for (const w of windows) w.minimized = false;
const front = windows.filter(w => w.normalWindow).pop();
if (front && !(active && beside.includes(active.pid))) {
    if (front.desktops.length) workspace.currentDesktop = front.desktops[0];
    workspace.activeWindow = front;
}
tell('shown');
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_names_exactly_this_games_processes_and_scope() {
        let source = watch(&[12, 34], "ferestre-game-1.scope");
        assert!(source.starts_with("const pids = [12,34];\n"));
        assert!(source.contains("const unit = \"ferestre-game-1.scope\";"));
        assert!(tell(":1.7").contains("callDBus(\":1.7\", '/'"));
        assert!(show(&[], &[]).starts_with("const pids = [];"));
    }

    #[test]
    fn the_numbers_that_kwin_has_given_are_read() {
        let xml = "<node>\n  <interface name=\"org.kde.kwin.Scripting\"/>\n  \
                   <node name=\"Script0\"/>\n  <node name=\"Script12\"/>\n  \
                   <node name=\"ScriptX\"/>\n</node>";
        assert_eq!(numbers(xml), [0, 12]);
        assert_eq!(numbers("<node/>"), [0; 0]);
    }
}
