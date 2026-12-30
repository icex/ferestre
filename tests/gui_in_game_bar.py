#!/usr/bin/env python3
"""Settings, "In-game bar", through the real window.

On by default; the first window says so once, with a button that leads there;
turning it off is kept, ends a call in a bar that runs, and is undone by
turning it on again. Nothing asks for a shortcut by itself: the player sets one
up with the X server or with a stand-in for the desktop's shortcut service, and
the keys it got are shown. The controller button is kept; the command to bind is
this Ferestre's; and where the bar cannot work, Settings says why. No game, no
overlay and no real desktop service is involved.

    tests/gui_in_game_bar.py [--binary target/debug/ferestre-gui]
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

import gui_smoke as s
from controller_driver import start_window_manager

NEWS = "New: the in-game bar (experimental)."
REASON = "This package of Ferestre comes without the in-game bar."


def deadline():
    return time.monotonic() + s.TIMEOUT


def running_bar(folder):
    """Stands in for a bar that runs. Returns what the window tells it."""
    for path in (folder.parent, folder):
        path.mkdir(mode=0o700, exist_ok=True)
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(str(folder / "trigger.sock"))
    listener.listen()
    told = []

    def serve():
        while True:
            stream, _ = listener.accept()
            with stream:
                told.append(json.loads(stream.makefile().readline()))
                stream.sendall(b'{"version": 1}\n')

    threading.Thread(target=serve, daemon=True).start()
    return told


class Window:
    def __init__(self, home, binary, settings=True, **extra):
        self.home = home
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
                   XDG_STATE_HOME=str(home / "state"), XDG_CACHE_HOME=str(home / "cache"),
                   XDG_DATA_HOME=str(home / "data"), XDG_RUNTIME_DIR=str(home / "run"),
                   XODUS_CLI_DIR=str(home / "client"), XODUS_PROTON_DIR=str(home / "runtime"),
                   XODUS_GAMES_DIR=str(home / "games"), XODUS_STEAM_DIR=str(home / "steam"),
                   FERESTRE_TITLES=str(home / "titles"), FERESTRE_MARKET="US", GTK_A11Y="atspi",
                   GDK_BACKEND="x11", NO_PROXY="", no_proxy="",
                   FERESTRE_APPLICATION_ID="io.github.icex.ferestre.InGameBarTest", **extra)
        for name in ("http_proxy", "https_proxy", "all_proxy", "HTTPS_PROXY", "ALL_PROXY"):
            env[name] = "http://127.0.0.1:9"
        for name in ("APPDIR", "APPIMAGE", "SWAYSOCK", "GAMESCOPE_WAYLAND_DISPLAY",
                     "XDG_CURRENT_DESKTOP", "FERESTRE_OVERLAY"):
            if name not in extra:
                env.pop(name, None)
        with (home / "gui.log").open("ab") as log:
            self.process = subprocess.Popen([binary], env=env, stdout=log, stderr=log)
        self.app = s.find_app(self.process.pid, deadline())
        self.frame = self.wait(lambda r: next(iter(s.find_all(r, role="frame")), None), "window",
                               self.app)
        if settings:
            s.select_in_list(self.frame, "Runtime")
            self.shows("In-game bar (experimental)")

    def wait(self, check, what, root=None):
        return s.wait_for(root or self.frame, check, what, deadline())

    def shows(self, text):
        return self.wait(lambda r: any(text in t for t in s.texts(r)), f"“{text}”")

    def news(self):
        """The notifications about the bar."""
        return s.find_all(self.frame, role="alert", name_contains=NEWS)

    def switch(self):
        """The row's switch, and whether it is on."""
        def find(root):
            for role in ("switch", "toggle button", "check box"):
                for node in s.find_all(root, role=role):
                    if "In-game bar" in (node.get_name() or ""):
                        return node
            for node in s.find_all(root, name="In-game bar"):
                states = node.get_state_set()
                if states.contains(s.Atspi.StateType.CHECKABLE):
                    return node
            return None
        node = self.wait(find, "the in-game bar's switch")
        return node, node.get_state_set().contains(s.Atspi.StateType.CHECKED)

    def is_in_view(self, node):
        box, frame = (n.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
                      for n in (node, self.frame))
        return box.height > 0 and box.y > 0 and box.y + box.height < frame.height

    def bring_switch_into_view(self):
        """What is above it can fill a small window."""
        for _ in range(20):
            node = self.switch()[0]
            if self.is_in_view(node):
                return node
            box, frame = (n.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW) for n in (node, self.frame))
            bars = [bar.get_value_iface() for bar in s.find_all(self.frame, role="scroll bar")]
            bar = max((bar for bar in bars if bar), key=lambda bar: bar.get_maximum_value())
            bar.set_current_value(min(bar.get_current_value() + box.y - frame.height / 2, bar.get_maximum_value()))
            time.sleep(.5)
        raise s.Failure("the switch does not come into view")

    def key(self, keysym):
        s.Atspi.generate_keyboard_event(keysym, None, s.Atspi.KeySynthType.SYM)

    def type_shortcut(self, keys):
        """With Tab from the switch to the row that X11 has, and Enter."""
        def focused(root):
            return next((n for n in s.find_all(root, role="text")
                         if "Keyboard shortcut" in (n.get_name() or "")
                         and n.get_state_set().contains(s.Atspi.StateType.FOCUSED)), None)
        self.key(0xff09)
        entry = self.wait(focused, "the shortcut's entry to have the focus")
        s.Atspi.EditableText.set_text_contents(entry.get_editable_text_iface(), keys)
        self.key(0xff0d)

    def close(self):
        self.process.terminate()
        try:
            self.process.wait(10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/ferestre-gui")
    binary = Path(parser.parse_args().binary).resolve()
    scratch = tempfile.TemporaryDirectory(prefix="fbar-", dir="/var/tmp")
    home = Path(scratch.name)
    (home / "run").mkdir(mode=0o700)
    (home / "bin").mkdir()
    for folder in ("titles", "client", "runtime", "portal"):
        (home / folder).mkdir()
    for path, text in (("client/xodus-cli", "exit 1"), ("runtime/proton", "exit 0"),
                       ("bin/ferestre", "echo {}"), ("bin/ferestre-overlay", "exit 1")):
        (home / path).write_text(f"#!/bin/sh\n{text}\n")
        (home / path).chmod(0o755)
    (home / "runtime/version").write_text("bar-fixture\n")
    shutil.copy2(binary, home / "bin/ferestre-gui")
    program = home / "bin/ferestre-gui"
    settings = home / "config/ferestre/settings.toml"
    kept = home / "config/ferestre/window.json"
    kept.parent.mkdir(parents=True)
    # Lower than the Settings page.
    kept.write_text('{"size": [1000, 600]}')
    state = home / "state/ferestre/in-game-bar-shortcut.json"
    saved = lambda: settings.read_text() if settings.exists() else ""  # noqa: E731
    shortcut = lambda giver: json.loads(state.read_text()).get(giver) if state.exists() else None  # noqa: E731
    wm = window = portal = None

    def until(check, what):
        end = deadline()
        while not check():
            if time.monotonic() > end:
                raise s.Failure(f"{what}: {saved()!r} {(home / 'gui.log').read_text()[-2000:]}")
            time.sleep(0.05)
        print("ok:", what, flush=True)

    try:
        wm = start_window_manager()

        print("on X11")
        window = Window(home, program, settings=False)
        [news] = window.wait(lambda _: window.news(), "the notification about the bar")
        s.check("press the xbox or ps button or super+shift+g in a game" in news.get_name().lower(),
                f"the first window says that the bar is there, and how to open it: {news.get_name()}")
        s.click_named(news, "Settings")
        window.shows("In-game bar (experimental)")
        node, on = window.switch()
        s.check(on, "the bar is on from the start", window.frame)
        window.wait(lambda _: window.is_in_view(window.switch()[0]), "its switch to come into view")
        s.check(not window.news(), "the notification has gone")
        window.shows(f"{home}/bin/ferestre bar toggle")
        s.check(not saved(), "nothing was written")
        window.type_shortcut("Ctrl+Alt+F9")
        until(lambda: 'shortcut = "Ctrl+Alt+F9"' in saved()
              and shortcut("x11") == {"keys": "Ctrl+Alt+F9", "problem": None},
              "keys that are typed are kept, tried and free")
        s.click(window.switch()[0])
        until(lambda: "enabled = false" in saved(), "turning the bar off is kept")
        window.close()

        window = Window(home, program)
        s.check(not window.switch()[1], "it is still off in the next window", window.frame)
        s.check(not window.news(), "which does not announce it")
        s.click(window.switch()[0])
        until(lambda: "enabled" not in saved(), "and can be turned on again")
        window.close()
        s.check(json.loads(kept.read_text())["size"] == [1000, 600], "the window's size was left alone")

        print("with the desktop's shortcut service")
        # What X11 gave stays there, and is not shown for this service.
        settings.unlink()
        portal = subprocess.Popen(
            [sys.executable, Path(__file__).with_name("fake_shortcuts_portal.py"), home / "portal"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
        if portal.stdout.readline() != "ready\n":
            raise s.Failure("the stand-in portal did not start")
        # GTK stays on X11; only the shortcut's choice goes by this.
        wayland = {"WAYLAND_DISPLAY": "not-there"}
        portal.stdin.write("answer 1\n")
        window = Window(home, program, **wayland)
        s.check(not window.news(), "the bar is announced once, and not in every window")
        for turned in ("enabled = false", ""):
            s.click(window.switch()[0])
            until(lambda: turned in saved() and bool(turned) == ("enabled" in saved()),
                  f"turned {'off' if turned else 'on'}")
        time.sleep(1)
        window.shows("Not set up yet")
        s.check(not (home / "portal/calls").exists(), "the desktop was asked for nothing yet")
        s.click_named(window.frame, "Set up…")
        window.shows("No keys were set: the desktop's question was cancelled or turned down.")
        s.check(window.switch()[1] and not saved(), "a refused shortcut leaves the bar on")
        portal.stdin.write("answer 0\n")
        time.sleep(0.3)
        s.click_named(window.frame, "Set up…")
        window.shows("Meta+Shift+G")
        s.check(shortcut("portal:")["keys"] == "Meta+Shift+G", "the keys the desktop gave are shown, and kept")
        window.close()

        print("where it cannot work")
        kept.unlink()
        (home / "bin/ferestre-overlay").unlink()
        window = Window(home, program, **wayland)
        window.shows(REASON)
        s.check(not window.news() and "announced" not in (kept.read_text() if kept.exists() else ""),
                "it says why, and is not announced", window.frame)
        window.close()
        # As it was written while the bar was off by default.
        settings.write_text("[in-game-bar]\nenabled = true\n")
        window = Window(home, program, **wayland)
        s.check(window.switch()[1], "one turned on earlier is on", window.frame)
        told = running_bar(home / "run/ferestre/bar")
        s.press(window.bring_switch_into_view(), window.process.pid)
        until(lambda: "enabled = false" in saved(), "a click turns it off")
        until(lambda: told == [{"version": 1, "ask": "end-chat", "why": "turned-off"}],
              "and ends a call in the bar that runs")
        log = (home / "gui.log").read_text()
        s.check("panicked" not in log, "no window panicked")
        s.check("Gtk-CRITICAL" not in log and "GLib-GObject-CRITICAL" not in log,
                "and GTK had no complaint")
    finally:
        if window:
            window.close()
        for process in (portal, wm):
            if process:
                process.kill()
                process.wait()
        scratch.cleanup()
    print("in-game bar settings: all checks passed")


if __name__ == "__main__":
    main()
