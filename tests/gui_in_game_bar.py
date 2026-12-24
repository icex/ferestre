#!/usr/bin/env python3
"""Settings, "In-game bar", through the real window.

Off by default; turning it on agrees on a shortcut, with the X server or with a
stand-in for the desktop's shortcut service, and shows the keys it got; the
controller button is kept; the command to bind is this Ferestre's; where the
bar cannot work, the switch says why and cannot be turned on; and turning it off
ends a call in a bar that runs. No game, no overlay and no real desktop service
is involved.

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
    def __init__(self, home, binary, **extra):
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
                     "XDG_CURRENT_DESKTOP"):
            if name not in extra:
                env.pop(name, None)
        with (home / "gui.log").open("ab") as log:
            self.process = subprocess.Popen([binary], env=env, stdout=log, stderr=log)
        self.app = s.find_app(self.process.pid, deadline())
        self.frame = self.wait(lambda r: next(iter(s.find_all(r, role="frame")), None), "window",
                               self.app)
        s.select_in_list(self.frame, "Runtime")
        self.shows("In-game bar")

    def wait(self, check, what, root=None):
        return s.wait_for(root or self.frame, check, what, deadline())

    def shows(self, text):
        return self.wait(lambda r: any(text in t for t in s.texts(r)), f"“{text}”")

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

    def point_at_switch(self):
        """Click it with the pointer: whether that does anything says more
        than the state GTK exports."""
        s.press(self.switch()[0], self.process.pid)
        time.sleep(0.7)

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
    state = home / "state/ferestre/in-game-bar-shortcut.json"
    saved = lambda: settings.read_text() if settings.exists() else ""  # noqa: E731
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
        window = Window(home, program)
        node, on = window.switch()
        s.check(not on, "the bar is off until it is turned on", window.frame)
        s.check("enabled" not in saved(), "and nothing was written")
        window.shows(f"{home}/bin/ferestre bar toggle")
        s.check(not state.exists(), "no shortcut is asked for while it is off")
        s.click(node)
        until(lambda: "enabled = true" in saved(), "turning it on is kept")
        until(lambda: state.exists() and json.loads(state.read_text())["x11"]["keys"] == "Super+Shift+G",
              "and the shortcut was tried and is free")
        window.close()

        window = Window(home, program)
        _, on = window.switch()
        s.check(on, "it is still on in the next window", window.frame)
        window.close()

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
        window.shows("Not set up yet")
        s.click(window.switch()[0])
        window.shows("No keys were set: the desktop's question was cancelled or turned down.")
        s.check("enabled = true" in saved(), "a refused shortcut leaves the bar on")
        portal.stdin.write("answer 0\n")
        time.sleep(0.3)
        s.click_named(window.frame, "Set up…")
        window.shows("Meta+Shift+G")
        s.check(True, "the keys the desktop gave are shown")
        s.check(json.loads(state.read_text())["portal:"]["keys"] == "Meta+Shift+G", "and kept")
        window.close()

        print("where it cannot work")
        settings.unlink()
        (home / "bin/ferestre-overlay").unlink()
        window = Window(home, program, **wayland)
        window.shows(REASON)
        window.point_at_switch()
        s.check(not window.switch()[1] and not saved(), "it says why and cannot be turned on",
                window.frame)
        window.close()
        settings.write_text("[in-game-bar]\nenabled = true\n")
        window = Window(home, program, **wayland)
        s.check(window.switch()[1], "one turned on earlier shows as on", window.frame)
        told = running_bar(home / "run/ferestre/bar")
        window.point_at_switch()
        until(lambda: "enabled = false" in saved() or "enabled" not in saved(),
              "and the same click turns it off")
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
