#!/usr/bin/env python3
"""What opens the in-game bar: the desktop's shortcut service, a key on X11 and
`ferestre bar toggle`, and how the overlay lives from one game to the next.

`bar_stand_in` (an example of ferestre-trigger) stands in for the overlay: the
shipped code for all of that, without the bar. Its launches are played by this
test. The portal is a stand-in on a private bus. The X11 part needs Xvfb and
xdotool, and uses only an X server of its own.

    cargo build -p ferestre-cli && cargo build -p ferestre-trigger --example bar_stand_in
    python3 tests/test_bar_trigger.py
"""
import json
import os
from pathlib import Path
import queue
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest

REPO = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("FERESTRE_BINARY", REPO / "target/debug/ferestre")).resolve()
STAND_IN = Path(os.environ.get("FERESTRE_BAR_STAND_IN",
                               BINARY.parent / "examples/bar_stand_in")).resolve()
ID = "in-game-bar"


def start_time(pid):
    return int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19])


class Stand:
    """The stand-in overlay, and what it says."""

    def __init__(self, env):
        self.process = subprocess.Popen([STAND_IN], env=env, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.PIPE, text=True)
        self.lines = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.lines.put(json.loads(line))
        self.lines.put(None)

    def next(self, kind, seconds=20):
        """The next event of this kind; other kinds before it are skipped."""
        deadline = time.monotonic() + seconds
        while True:
            event = self.lines.get(timeout=max(0.01, deadline - time.monotonic()))
            if event is None:
                raise AssertionError(f"the overlay ended before {kind}")
            if event["event"] == kind:
                return event

    def toggles(self, seconds=0.7):
        """Every toggle until it has been quiet this long."""
        found = []
        while True:
            try:
                event = self.lines.get(timeout=seconds)
            except queue.Empty:
                return found
            if event is None:
                return found
            if event["event"] == "toggle":
                found.append(event["source"])

    def close(self):
        self.process.kill()
        self.process.wait()
        self.process.stdout.close()


class Home(unittest.TestCase):
    def setUp(self):
        for program in (BINARY, STAND_IN):
            if not program.is_file():
                self.fail(f"{program} is not there; see the top of this file")
        scratch = tempfile.TemporaryDirectory(prefix="ferestre-trigger-", dir="/var/tmp")
        self.addCleanup(scratch.cleanup)
        self.home = home = Path(scratch.name)
        self.run_dir = home / "run"
        self.run_dir.mkdir(mode=0o700)
        self.settings = home / "config/ferestre/settings.toml"
        self.settings.parent.mkdir(parents=True)
        self.state = home / "state/ferestre/in-game-bar-shortcut.json"
        self.env = {"HOME": str(home), "PATH": os.environ["PATH"],
                    "XDG_CONFIG_HOME": str(home / "config"),
                    "XDG_STATE_HOME": str(home / "state"),
                    "XDG_RUNTIME_DIR": str(self.run_dir), "XODUS_REPO_DIR": str(REPO),
                    "XDG_CURRENT_DESKTOP": "Test",
                    # A bus that is not there, and no pads.
                    "DBUS_SESSION_BUS_ADDRESS": f"unix:path={home}/no-bus",
                    "SDL_JOYSTICK_DISABLE_UDEV": "1", "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT":
                    "0xffff/0xffff", "SDL_VIDEODRIVER": "dummy"}
        if "LD_LIBRARY_PATH" in os.environ:
            self.env["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]

    def overlay(self):
        stand = Stand(self.env)
        self.addCleanup(stand.close)
        stand.next("started")
        return stand

    def launch(self):
        """A launch of this process's own, as `ferestre run` registers one."""
        id = os.urandom(8).hex()
        folder = self.run_dir / "ferestre/bar" / id
        folder.mkdir(mode=0o700)
        stream = socket.socket(socket.AF_UNIX)
        self.addCleanup(stream.close)
        stream.connect(str(folder.parent / "overlay.sock"))
        stream.sendall(json.dumps({"type": "register", "version": 1, "launch": {
            "id": id, "pid": os.getpid(), "start_time": start_time(os.getpid()),
            "name": "Fixture", "product_id": "FIXTURE", "title_id": None, "player": None,
            "capabilities": [], "can_stop": False}}).encode() + b"\n")
        return stream

    def toggle(self):
        return subprocess.run([BINARY, "bar", "toggle"], env=self.env, text=True,
                              capture_output=True, timeout=20)

    giver = "portal:Test"

    def shortcut(self, giver=None):
        """What Settings would show in this kind of session."""
        states = json.loads(self.state.read_text()) if self.state.exists() else {}
        return states.get(giver or self.giver)

    def set_up(self, keys=None, step="set-up"):
        """What Settings does when a shortcut is applied."""
        if keys:
            self.settings.write_text(f'[in-game-bar]\nshortcut = "{keys}"\n')
        done = subprocess.run([STAND_IN, step], env=self.env, text=True, capture_output=True,
                              timeout=20)
        self.assertEqual(done.returncode, 0, done.stderr)
        return json.loads(done.stdout)

    def until(self, check, seconds=15):
        deadline = time.monotonic() + seconds
        while not check():
            self.assertLess(time.monotonic(), deadline, "too late")
            time.sleep(0.05)


class Overlay(Home):
    def test_the_command_opens_the_bar_once_and_says_when_it_cannot(self):
        answer = self.toggle()
        self.assertNotEqual(answer.returncode, 0)
        self.assertIn("no game with the in-game bar is running", answer.stderr)
        overlay = self.overlay()
        self.assertEqual(self.toggle().returncode, 0)
        self.assertEqual(overlay.toggles(), ["command"])
        overlay.close()
        self.assertIn("no game with the in-game bar", self.toggle().stderr)

    def test_the_overlay_goes_after_the_last_game_and_not_between_games(self):
        overlay = self.overlay()
        first = self.launch()
        self.assertEqual(len(overlay.next("launches")["launches"]), 1)
        first.close()
        self.assertEqual(overlay.next("launches")["launches"], [])
        time.sleep(4)
        second = self.launch()
        overlay.next("launches")
        # Longer than it waits without a game.
        time.sleep(11)
        self.assertIsNone(overlay.process.poll())
        second.close()
        ended = time.monotonic()
        overlay.next("idle")
        self.assertGreater(time.monotonic() - ended, 8)
        self.assertEqual(overlay.process.wait(10), 0)

    def test_the_window_can_have_the_chat_ended(self):
        overlay = self.overlay()
        for end in ({"why": "turned-off"}, {"why": "signed-out", "player": "ab" * 16},
                    {"why": "signed-out", "player": None}):
            with self.subTest(end), socket.socket(socket.AF_UNIX) as stream:
                stream.settimeout(10)
                stream.connect(str(self.run_dir / "ferestre/bar/trigger.sock"))
                stream.sendall(json.dumps(dict(end, version=1, ask="end-chat")).encode() + b"\n")
                self.assertEqual(json.loads(stream.makefile().readline())["version"], 1)
                self.assertEqual(overlay.next("end-chat")["end"], end)
        self.assertEqual(overlay.toggles(), [])

    def test_there_is_one_overlay(self):
        self.overlay()
        second = Stand(self.env)
        self.addCleanup(second.close)
        second.next("second")
        self.assertEqual(second.process.wait(10), 0)


def has_portal_parts():
    try:
        import gi  # noqa: F401
    except ImportError:
        return False
    return shutil.which("dbus-daemon") is not None


@unittest.skipUnless(has_portal_parts(), "needs python3-gi and dbus-daemon")
class Portal(Home):
    def setUp(self):
        super().setUp()
        self.bus()
        self.portal_state = self.home / "portal"
        self.portal_state.mkdir()

    def bus(self):
        path = self.home / "bus"
        config = self.home / "bus.conf"
        config.write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"'
            ' "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">\n'
            f"<busconfig><type>session</type><listen>unix:path={path}</listen>"
            '<policy context="default"><allow send_destination="*" eavesdrop="true"/>'
            '<allow eavesdrop="true"/><allow own="*"/></policy></busconfig>')
        daemon = subprocess.Popen(["dbus-daemon", f"--config-file={config}", "--nofork"])
        self.addCleanup(daemon.wait)
        self.addCleanup(daemon.kill)
        self.env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={path}"
        self.until(path.exists)

    def portal(self):
        portal = subprocess.Popen(
            [sys.executable, REPO / "tests/fake_shortcuts_portal.py", self.portal_state],
            env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        for cleanup in (portal.wait, portal.stdout.close, portal.stdin.close, portal.kill):
            self.addCleanup(cleanup)
        self.assertEqual(portal.stdout.readline(), "ready\n")
        return lambda line: portal.stdin.write(line + "\n")

    def known(self, keys):
        (self.portal_state / "shortcuts").write_text(json.dumps({ID: keys}))

    def calls(self):
        path = self.portal_state / "calls"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def agreed(self, giver="portal:Test"):
        self.state.parent.mkdir(parents=True, exist_ok=True)
        self.state.write_text(json.dumps({giver: {"keys": "Meta+G", "problem": None}}))

    def asked(self):
        """How often a shortcut was asked for."""
        return [call[0] for call in self.calls()].count("BindShortcuts")

    def test_each_press_of_the_desktops_shortcut_is_one_toggle(self):
        tell = self.portal()
        self.known("Meta+Shift+G")
        overlay = self.overlay()
        self.until(self.shortcut)
        self.assertEqual(self.shortcut()["keys"], "Meta+Shift+G")
        tell(f"press {ID}")
        self.assertEqual(overlay.toggles(), ["shortcut"])
        tell("press something-else")
        tell(f"press {ID}")
        tell(f"press {ID}")
        self.assertEqual(overlay.toggles(), ["shortcut", "shortcut"])
        self.assertEqual(self.calls()[0], ["Register", "io.github.icex.ferestre"])
        # KDE sends the presses only to a session that bound the shortcut. For
        # one that the desktop knows nobody is asked.
        self.assertEqual(self.asked(), 1)
        tell(f"keys {ID} F9")
        self.until(lambda: self.shortcut()["keys"] == "F9")

    def test_a_known_shortcut_stays_when_the_desktop_does_not_bind_it_again(self):
        tell = self.portal()
        tell("answer 1")
        self.known("Meta+Shift+G")
        self.overlay()
        self.until(self.shortcut)
        self.assertEqual(self.asked(), 1)
        self.assertEqual(self.shortcut(), {"keys": "Meta+Shift+G", "problem": None})
        tell(f"keys {ID} F9")
        self.until(lambda: self.shortcut()["keys"] == "F9")

    def test_a_shortcut_without_keys_is_set_in_the_desktops_settings(self):
        self.portal()
        self.known("")
        state = self.set_up()
        self.assertIsNone(state["keys"])
        self.assertIn("Set them in its settings", state["problem"])
        self.assertIn("ConfigureShortcuts", [call[0] for call in self.calls()])
        self.assertEqual(self.asked(), 0)
        # The player sets them there, and comes back.
        self.known("Meta+Shift+G")
        self.assertEqual(self.set_up(step="look-again")["keys"], "Meta+Shift+G")
        self.assertEqual(self.asked(), 0)

    def test_gnome_lists_nothing_until_the_shortcut_is_bound(self):
        tell = self.portal()
        tell("quiet yes")
        time.sleep(0.3)
        self.assertEqual(self.set_up()["keys"], "Meta+Shift+G")
        # Changed in the desktop's dialog, which opens only for a session that
        # bound it.
        self.assertIn("ConfigureShortcuts", [call[0] for call in self.calls()])
        self.known("Ctrl+F9")
        self.assertEqual(self.set_up(step="look-again")["keys"], "Ctrl+F9")
        overlay = self.overlay()
        self.until(lambda: self.asked() == 3)
        time.sleep(0.5)
        tell(f"press {ID}")
        self.assertEqual(overlay.toggles(), ["shortcut"])

    def test_nothing_is_looked_up_for_a_player_who_never_agreed(self):
        self.portal()
        self.assertIsNone(self.set_up(step="look-again"))
        self.assertEqual(self.asked(), 0)

    def test_a_cancel_is_called_one_and_the_next_try_asks_again(self):
        tell = self.portal()
        for answer in (1, 2):
            tell(f"answer {answer}")
            time.sleep(0.3)
            state = self.set_up()
            self.assertIsNone(state["keys"])
            self.assertIn("cancelled", state["problem"])
        self.assertEqual(self.asked(), 2)
        tell("answer 0")
        time.sleep(0.3)
        self.assertEqual(self.set_up()["keys"], "Meta+Shift+G")

    def test_a_ferestre_that_is_not_in_the_menu_is_told_how_to_get_there(self):
        tell = self.portal()
        tell("menu no")
        time.sleep(0.3)
        state = self.set_up()
        self.assertIsNone(state["keys"])
        self.assertIn("--install", state["problem"])
        self.assertNotIn("GDBus", state["problem"])

    def test_nothing_is_asked_over_a_game_that_was_not_agreed_to(self):
        self.portal()
        overlay = self.overlay()
        self.until(lambda: "ListShortcuts" in [call[0] for call in self.calls()])
        self.assertEqual(overlay.toggles(), [])
        self.assertNotIn("BindShortcuts", [call[0] for call in self.calls()])
        self.assertIsNone(self.shortcut())

    def test_what_was_agreed_to_is_bound_with_the_players_keys(self):
        self.settings.write_text('[in-game-bar]\nshortcut = "Ctrl+Alt+B"\n')
        self.agreed()
        tell = self.portal()
        overlay = self.overlay()
        self.until(lambda: self.shortcut()["keys"] != "Meta+G")
        [[_, [[name, about]]]] = [c for c in self.calls() if c[0] == "BindShortcuts"]
        self.assertEqual((name, about["preferred_trigger"]), (ID, "CTRL+ALT+b"))
        tell(f"press {ID}")
        self.assertEqual(overlay.toggles(), ["shortcut"])

    def test_a_yes_to_x11_or_to_another_desktop_is_not_one_to_this(self):
        self.portal()
        for giver in ("x11", "portal:Other"):
            with self.subTest(giver=giver):
                self.agreed(giver)
                self.portal_state.joinpath("calls").unlink(missing_ok=True)
                overlay = self.overlay()
                self.until(lambda: "ListShortcuts" in [call[0] for call in self.calls()])
                self.launch()
                overlay.next("launches")
                time.sleep(1)
                self.assertEqual(self.asked(), 0)
                self.assertIsNone(self.shortcut())
                self.assertEqual(self.shortcut(giver)["keys"], "Meta+G")
                overlay.close()

    def test_a_refusal_is_said_and_not_asked_about_at_the_next_game(self):
        self.agreed()
        tell = self.portal()
        tell("answer 1")
        time.sleep(0.3)
        for _ in range(2):
            overlay = self.overlay()
            self.launch()
            overlay.next("launches")
            time.sleep(1)
            self.assertEqual(self.asked(), 1)
            self.assertEqual(self.shortcut(),
                             {"keys": None, "problem": "No keys were set: the desktop's question "
                                                       "was cancelled or turned down."})
            overlay.close()

    def test_what_is_agreed_to_in_settings_reaches_an_overlay_that_is_there(self):
        tell = self.portal()
        overlay = self.overlay()
        self.until(lambda: "ListShortcuts" in [call[0] for call in self.calls()])
        self.assertEqual(self.set_up("Ctrl+F9")["keys"], "Ctrl+F9")
        time.sleep(1)
        # Told apart from the window's own session, which is closed.
        tell(f"press {ID}")
        self.assertEqual(overlay.toggles(), ["shortcut"])

    def test_a_desktop_without_the_service_is_said_and_the_command_still_works(self):
        overlay = self.overlay()
        self.until(self.shortcut)
        self.assertIsNone(self.shortcut()["keys"])
        self.assertIn("no shortcut service", self.shortcut()["problem"])
        self.assertEqual(self.toggle().returncode, 0)
        self.assertEqual(overlay.toggles(), ["command"])


@unittest.skipUnless(shutil.which("Xvfb") and shutil.which("xdotool"), "needs Xvfb and xdotool")
class X11(Home):
    giver = "x11"

    def setUp(self):
        super().setUp()
        read, write = os.pipe()
        server = subprocess.Popen(["Xvfb", "-displayfd", str(write), "-nolisten", "tcp"],
                                  pass_fds=(write,), stderr=subprocess.DEVNULL)
        self.addCleanup(server.wait)
        self.addCleanup(server.kill)
        os.close(write)
        with os.fdopen(read) as number:
            self.env["DISPLAY"] = f":{number.readline().strip()}"

    def keys(self, *args):
        subprocess.run(["xdotool", *args], env=self.env, check=True, timeout=20)

    def test_the_key_opens_the_bar_also_with_locks_on(self):
        overlay = self.overlay()
        self.until(self.shortcut)
        self.assertEqual(self.shortcut()["keys"], "Super+Shift+G")
        self.keys("key", "super+shift+g")
        self.assertEqual(overlay.toggles(), ["shortcut"])
        self.keys("key", "Num_Lock")
        self.keys("key", "Caps_Lock")
        self.keys("key", "super+shift+g")
        self.assertEqual(overlay.toggles(), ["shortcut"])
        for other in ("g", "super+g", "ctrl+super+shift+g"):
            self.keys("key", other)
        self.assertEqual(overlay.toggles(), [])

    def test_holding_the_key_is_one_press(self):
        overlay = self.overlay()
        self.until(self.shortcut)
        self.keys("keydown", "super", "keydown", "shift", "keydown", "g")
        time.sleep(1.5)
        self.keys("keyup", "g", "keyup", "shift", "keyup", "super")
        self.assertEqual(overlay.toggles(), ["shortcut"])

    def test_settings_does_not_take_the_overlay_for_another_program(self):
        overlay = self.overlay()
        self.until(self.shortcut)
        works = {"keys": "Super+Shift+G", "problem": None}
        self.assertEqual(self.set_up(), works)
        self.assertEqual(self.shortcut(), works)
        self.keys("key", "super+shift+g")
        self.assertEqual(overlay.toggles(), ["shortcut"])

    def test_new_keys_replace_the_overlays_at_once(self):
        overlay = self.overlay()
        self.until(self.shortcut)
        self.assertEqual(self.set_up("Ctrl+F9")["keys"], "Ctrl+F9")
        self.keys("key", "ctrl+F9")
        self.assertEqual(overlay.toggles(), ["shortcut"])
        self.keys("key", "super+shift+g")
        self.assertEqual(overlay.toggles(), [])

    def test_keys_changed_by_hand_count_from_the_next_game(self):
        overlay = self.overlay()
        self.until(self.shortcut)
        first = self.launch()
        overlay.next("launches")
        self.settings.write_text('[in-game-bar]\nshortcut = "Ctrl+F9"\n')
        first.close()
        self.assertEqual(overlay.next("launches")["launches"], [])
        self.launch()
        overlay.next("launches")
        self.until(lambda: self.shortcut()["keys"] == "Ctrl+F9")
        self.keys("key", "ctrl+F9")
        self.keys("key", "super+shift+g")
        self.assertEqual(overlay.toggles(), ["shortcut"])

    def test_a_key_that_is_taken_is_said(self):
        first = self.overlay()
        self.until(self.shortcut)
        self.state.unlink()
        # A second login's overlay on the same X server.
        other = self.home / "run2"
        other.mkdir(mode=0o700)
        self.env["XDG_RUNTIME_DIR"] = str(other)
        self.overlay()
        self.until(self.shortcut)
        self.assertIsNone(self.shortcut()["keys"])
        self.assertIn("Another program has Super+Shift+G", self.shortcut()["problem"])
        self.keys("key", "super+shift+g")
        self.assertEqual(first.toggles(), ["shortcut"])


if __name__ == "__main__":
    unittest.main()
