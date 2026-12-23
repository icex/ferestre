#!/usr/bin/env python3
"""`ferestre run` and the in-game bar: what a launch tells the overlay, and
what its game gets.

The shipped CLI starts a local game through the shipped scripts, with stand-ins
for Proton, Wine and the overlay. With the bar turned on in settings.toml the
launch makes a private folder under XDG_RUNTIME_DIR, names it to the game, and
registers with the overlay's socket; the overlay may ask for the game to be
closed, which is one `taskkill` without `/F` and nothing after it. The rest is
what must not happen: a socket or lock reaching the game, a launch waiting for
an overlay that is missing, stuck or gone, a bar for a launch that keeps
Steam's overlay, or any trace of it while the setting is off.

The "game" is `sleep` under a Windows image name. Everything lives in a
throwaway HOME and runtime folder under /var/tmp, no display or session bus is
used, and the test ends only processes it started.

    FERESTRE_BINARY=target/debug/ferestre python3 tests/test_bar_launch.py
"""

import json
import os
from pathlib import Path
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time
import unittest

BINARY = Path(os.environ.get("FERESTRE_BINARY", "target/debug/ferestre")).resolve()
REPO = Path(__file__).resolve().parents[1]
PRODUCT = "LOCAL-BAR-FIXTURE"
NAME = "Bar Fixture"
# How long a stop from outside waits before it ends a game (SESSION_WAIT). A
# stop from the bar must leave the game alone for longer than this.
ESCALATION = 15

# Stands in for Proton: writes down what a game would inherit, then runs one
# under the name Wine gives a Windows program, or whatever a test names in
# "images" instead: the first is the game, and the rest end with it.
PROTON = '''#!/usr/bin/env python3
import json, os, subprocess, sys
fds = {}
for fd in os.listdir("/proc/self/fd"):
    try:
        fds[fd] = os.readlink(f"/proc/self/fd/{fd}")
    except OSError:
        pass  # the listing's own
out = os.environ["XODUS_GAMES_DIR"]
env = dict(os.environ, WINEPREFIX=os.environ["STEAM_COMPAT_DATA_PATH"] + "/pfx/")
os.makedirs(env["WINEPREFIX"], exist_ok=True)
images = open(out + "/images").read().split() if os.path.exists(out + "/images") else ["FakeGame.exe"]
game, *others = [subprocess.Popen(["C:\\\\Game\\\\" + image, "120"], executable="sleep", env=env)
                 for image in images]
with open(out + "/seen.part", "w") as seen:
    json.dump({"env": dict(os.environ), "fds": fds, "pid": game.pid}, seen)
os.rename(out + "/seen.part", out + "/seen")
game.wait()
for other in others:
    other.kill()
    other.wait()
'''

# Stands in for `wine taskkill`: writes down how it was run and, when the test
# says the game closes, ends it.
WINE = '''#!/bin/sh
echo "$WINEPREFIX $*" >> "$XODUS_GAMES_DIR/wine-calls"
if [ -e "$XODUS_GAMES_DIR/closes" ]; then
    kill "$(cat "$XODUS_GAMES_DIR/closes")"
fi
'''

# A wrapper that hands the game over the way the Xbox client does, with its
# program in memory, so that the real-path image view takes it.
IN_MEMORY = '''#!/usr/bin/env python3
import os, sys
fd = os.memfd_create("game", 0)
os.write(fd, b"MZ" + b"fixture" * 100)
image = os.path.realpath("FakeGame.exe").replace("/", "\\\\")
os.environ["WINE_DLL_FILE_MAP"] = f"{fd}:\\\\??\\\\Z:{image}"
os.environ["FERESTRE_IMAGE_VIEW"] = "real-path"
os.execv(sys.argv[1], sys.argv[1:])
'''


def start_time(pid):
    return int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19])


class Overlay:
    """The overlay's end of the socket, by hand."""

    def __init__(self, path):
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(str(path))
        self.listener.listen()
        self.listener.settimeout(20)

    def accept(self):
        self.stream, _ = self.listener.accept()
        self.stream.settimeout(30)
        self.lines = self.stream.makefile("rb")
        size = struct.calcsize("3i")
        self.peer = struct.unpack("3i", self.stream.getsockopt(
            socket.SOL_SOCKET, socket.SO_PEERCRED, size))
        return self.read()

    def read(self):
        line = self.lines.readline()
        return json.loads(line) if line else None

    def send(self, **message):
        self.stream.sendall(json.dumps(message).encode() + b"\n")

    def hang_up(self):
        self.lines.close()
        self.stream.close()

    def close(self):
        if hasattr(self, "stream"):
            self.hang_up()
        self.listener.close()


class BarLaunch(unittest.TestCase):
    def setUp(self):
        if not BINARY.is_file():
            self.fail(f"{BINARY} is not there; cargo build -p ferestre-cli")
        scratch = tempfile.TemporaryDirectory(prefix="ferestre-bar-", dir="/var/tmp")
        self.addCleanup(scratch.cleanup)
        home = self.home = Path(scratch.name)
        runtime = home / "runtime"
        (runtime / "files/share/ferestre").mkdir(parents=True)
        (runtime / "files/bin").mkdir()
        self.script(runtime / "proton", PROTON)
        self.script(runtime / "files/bin/wine", WINE)
        self.script(runtime / "files/bin/wineserver",
                    '#!/bin/sh\necho "$*" >> "$XODUS_GAMES_DIR/wineserver-calls"\n')
        (runtime / "version").write_text("0 bar-fixture-runtime\n")
        (runtime / "files/share/ferestre/capabilities.json").write_text(
            '{"capabilities": ["input.bar-suppress"]}')
        self.games = home / "games"
        self.game_dir = home / "installed"
        self.game_dir.mkdir()
        self.games.mkdir()
        (self.game_dir / "FakeGame.exe").write_bytes(b"on disk")
        (home / "titles").mkdir()
        self.recipe()
        self.run_dir = home / "run"
        self.run_dir.mkdir(mode=0o700)
        self.root = self.run_dir / "ferestre/bar"
        self.settings = home / "config/ferestre/settings.toml"
        self.settings.parent.mkdir(parents=True)
        self.turn(True)
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("XODUS_", "FERESTRE_", "STEAM_", "WINE", "XDG_"))
                    and k not in ("DISPLAY", "WAYLAND_DISPLAY")}
        self.env.update(
            HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
            XDG_STATE_HOME=str(home / "state"), XDG_CACHE_HOME=str(home / "cache"),
            XDG_DATA_HOME=str(home / "data"), XDG_RUNTIME_DIR=str(self.run_dir),
            XODUS_PROTON_DIR=str(runtime), XODUS_GAMES_DIR=str(self.games),
            XODUS_STEAM_DIR=str(home / "steam"), FERESTRE_TITLES=str(home / "titles"),
            XODUS_REPO_DIR=str(REPO), DBUS_SESSION_BUS_ADDRESS=f"unix:path={home}/no-bus",
            # No screen, power or graphics questions to the machine.
            FERESTRE_NO_KEEP_AWAKE="1", FERESTRE_PERFORMANCE_READY="1", PROTON_USE_WINED3D="0")

    def script(self, path, text):
        path.write_text(text)
        path.chmod(0o755)

    def recipe(self, launch=""):
        (self.home / "titles/bar.toml").write_text(f'''schema = 1
[title]
product-id = "{PRODUCT}"
name = "{NAME}"
slug = "local-bar-fixture"
kind = "local"
[install]
dir = "{self.game_dir}"
[launch]
executable = "FakeGame.exe"
{launch}
[status]
state = "untested"
summary = "Private fixture"
''')

    def turn(self, on):
        self.settings.write_text("[in-game-bar]\nenabled = true\n" if on else "")

    def overlay(self):
        self.root.mkdir(parents=True, mode=0o700, exist_ok=True)
        self.root.chmod(0o700)
        overlay = Overlay(self.root / "overlay.sock")
        self.addCleanup(overlay.close)
        return overlay

    def launch(self, *args, **env):
        for old in ("seen", "wine-calls", "wineserver-calls", "closes"):
            (self.games / old).unlink(missing_ok=True)
        log = open(self.home / "stderr", "w+")
        self.addCleanup(log.close)
        run = subprocess.Popen([BINARY, "run", PRODUCT, *args], env={**self.env, **env},
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=log)

        def end():
            deadline = time.monotonic() + 25
            while run.poll() is None and time.monotonic() < deadline:
                self.end_game()  # again: it may only be starting now
                time.sleep(0.1)
            if run.poll() is None:
                run.kill()
            run.wait()
            self.end_game()
        self.addCleanup(end)
        return run

    def errors(self):
        return (self.home / "stderr").read_text()

    def seen(self, run):
        """What the game saw, once it has started."""
        path = self.games / "seen"
        deadline = time.monotonic() + 30
        while not path.exists():
            self.assertIsNone(run.poll(), self.errors())
            self.assertLess(time.monotonic(), deadline, f"no game: {self.errors()}")
            time.sleep(0.02)
        return json.loads(path.read_text())

    def end_game(self):
        """End the fake game this test started, if it is still that process."""
        try:
            pid = json.loads((self.games / "seen").read_text())["pid"]
            if Path(f"/proc/{pid}/cmdline").read_bytes().startswith(b"C:\\Game\\"):
                os.kill(pid, signal.SIGTERM)
        except (FileNotFoundError, ProcessLookupError):
            pass

    def running(self, pid):
        try:
            return b"FakeGame.exe" in Path(f"/proc/{pid}/cmdline").read_bytes()
        except (FileNotFoundError, ProcessLookupError):
            return False

    def calls(self, name):
        path = self.games / name
        return path.read_text() if path.exists() else ""

    def folders(self):
        return [p for p in self.root.iterdir() if p.is_dir()] if self.root.exists() else []

    def test_a_launch_registers_and_its_entry_ends_with_it(self):
        overlay = self.overlay()
        run = self.launch()
        message = overlay.accept()
        launch = message["launch"]
        folder = self.root / launch["id"]
        self.assertEqual(message, {"type": "register", "version": 1, "launch": {
            "id": launch["id"], "pid": run.pid, "start_time": start_time(run.pid),
            "name": NAME, "product_id": PRODUCT, "title_id": None, "player": None,
            "capabilities": ["input.bar-suppress"], "can_stop": True}})
        self.assertEqual(overlay.peer, (run.pid, os.getuid(), os.getgid()))
        overlay.send(type="registered", version=1)

        seen = self.seen(run)
        self.assertEqual(seen["env"].get("FERESTRE_BAR_DIR"), str(folder))
        self.assertEqual(stat.S_IMODE(folder.stat().st_mode), 0o700)
        self.assertEqual((folder / "input").read_bytes(), b"FBIN\1\0\0\0" + bytes(56))
        self.assertEqual((folder / "frames").read_bytes(), b"FBFR\1\0\0\0" + bytes(4088))
        # Nothing of the launch's own reaches the game: only its output does.
        extra = {fd: to for fd, to in seen["fds"].items() if int(fd) > 2}
        self.assertEqual(extra, {}, "the game inherited descriptors")

        self.end_game()
        self.assertIsNone(overlay.read(), "the entry did not end with the game")
        run.wait(25)
        self.assertEqual(self.folders(), [], "the folder was left behind")

    def test_a_stop_asks_once_and_the_game_that_closes_ends_the_launch(self):
        overlay = self.overlay()
        run = self.launch()
        launch = overlay.accept()["launch"]
        overlay.send(type="registered", version=1)
        game = self.seen(run)["pid"]
        # A request for some other launch is not this one's.
        overlay.send(type="stop", request=1, id="0" * 16)
        (self.games / "closes").write_text(str(game))
        overlay.send(type="stop", request=2, id=launch["id"])
        answer = overlay.read()
        if answer is not None:  # the launch may already be over
            self.assertEqual(answer, {"type": "stop-result", "request": 2, "result": "asked"})
        run.wait(25)
        prefix = self.games / "local-bar-fixture-proton/pfx"
        self.assertEqual(self.calls("wine-calls"), f"{prefix}/ taskkill /IM FakeGame.exe\n")
        self.assertNotIn("-k", self.calls("wineserver-calls"))

    def test_a_game_that_stays_open_is_never_ended(self):
        overlay = self.overlay()
        run = self.launch()
        launch = overlay.accept()["launch"]
        game = self.seen(run)["pid"]
        overlay.send(type="stop", request=5, id=launch["id"])
        self.assertEqual(overlay.read(), {"type": "stop-result", "request": 5, "result": "asked"})
        deadline = time.monotonic() + ESCALATION + 3
        while time.monotonic() < deadline:
            self.assertTrue(self.running(game), "the game was ended for staying open")
            self.assertIsNone(run.poll(), self.errors())
            time.sleep(0.25)
        self.assertEqual(self.calls("wine-calls").count("taskkill"), 1)
        self.assertNotIn("-k", self.calls("wineserver-calls"))

    def test_a_game_whose_name_something_else_has_too_cannot_be_asked(self):
        """`taskkill` would reach both, and asking only the launch's helper
        would leave the game."""
        overlay = self.overlay()
        (self.games / "images").write_text("FakeGame.exe Helper.exe")
        run = self.launch()
        launch = overlay.accept()["launch"]
        self.seen(run)
        prefix = self.games / "local-bar-fixture-proton/pfx"
        other = subprocess.Popen(["C:\\Other\\FakeGame.exe", "60"], executable="sleep",
                                 env={"WINEPREFIX": str(prefix), "PATH": os.environ["PATH"]})
        try:
            overlay.send(type="stop", request=1, id=launch["id"])
            self.assertEqual(overlay.read(),
                             {"type": "stop-result", "request": 1, "result": "unavailable"})
            self.assertEqual(self.calls("wine-calls"), "")
        finally:
            other.kill()
            other.wait()
        # Once it is the only one, it can be.
        overlay.send(type="stop", request=2, id=launch["id"])
        self.assertEqual(overlay.read(), {"type": "stop-result", "request": 2, "result": "asked"})
        self.assertEqual(self.calls("wine-calls"),
                         f"{prefix}/ taskkill /IM FakeGame.exe /IM Helper.exe\n")

    def test_a_game_that_is_still_starting_is_not_reported_as_asked(self):
        overlay = self.overlay()
        (self.games / "images").write_text("reg.exe xalia.exe")
        run = self.launch()
        launch = overlay.accept()["launch"]
        self.seen(run)
        overlay.send(type="stop", request=1, id=launch["id"])
        self.assertEqual(overlay.read(), {"type": "stop-result", "request": 1, "result": "nothing"})
        self.assertEqual(self.calls("wine-calls"), "")

    def test_a_missing_stuck_or_crashed_overlay_does_not_hold_a_launch(self):
        # Missing at first. The game starts, and is registered once there is
        # one, again after that one crashed.
        run = self.launch()
        self.seen(run)
        overlay = self.overlay()
        first = overlay.accept()["launch"]
        overlay.send(type="registered", version=1)
        overlay.hang_up()
        self.assertEqual(overlay.accept()["launch"], first)
        overlay.hang_up()
        self.end_game()
        run.wait(25)

        # Stuck: connected, and never read or answered.
        started = time.monotonic()
        run = self.launch()
        self.seen(run)
        self.end_game()
        run.wait(25)
        self.assertLess(time.monotonic() - started, 20)
        self.assertEqual(run.returncode, 0, self.errors())

    def test_a_killed_launch_ends_its_entry_and_the_next_clears_its_folder(self):
        overlay = self.overlay()
        run = self.launch()
        first = overlay.accept()["launch"]["id"]
        self.seen(run)
        run.kill()
        run.wait()
        self.assertIsNone(overlay.read(), "something else holds the connection")
        self.assertEqual([p.name for p in self.folders()], [first])
        self.end_game()
        time.sleep(0.5)
        overlay.hang_up()
        run = self.launch()
        second = overlay.accept()["launch"]["id"]
        self.assertNotEqual(first, second)
        self.assertEqual([p.name for p in self.folders()], [second])

    def test_there_is_no_bar_when_off_or_when_steams_overlay_is_kept(self):
        for enabled, args in ((False, ()), (True, ("--steam",))):
            with self.subTest(enabled=enabled, args=args):
                self.turn(enabled)
                run = self.launch(*args, FERESTRE_BAR_DIR="/run/another/launch")
                self.assertNotIn("FERESTRE_BAR_DIR", self.seen(run)["env"])
                self.assertFalse(self.root.exists(), "a folder was made")
                self.end_game()
                run.wait(25)

    def test_a_bar_that_cannot_be_set_up_does_not_fail_the_launch(self):
        self.root.mkdir(parents=True)
        self.root.chmod(0o755)
        run = self.launch()
        self.assertNotIn("FERESTRE_BAR_DIR", self.seen(run)["env"])
        self.assertIn("the in-game bar is off for this launch", self.errors())

    def image_view(self):
        """Have the game run in the real-path image view."""
        if subprocess.run(["unshare", "--user", "--map-root-user", "--mount", "true"],
                          stderr=subprocess.DEVNULL).returncode:
            if os.environ.get("FERESTRE_REQUIRE_USERNS") == "1":
                self.fail("unprivileged user namespaces are required")
            self.skipTest("unprivileged user namespaces are not available")
        wrapper = self.home / "in-memory.py"
        self.script(wrapper, IN_MEMORY)
        self.recipe(f'wrapper = ["{wrapper}"]')

    def test_a_game_still_starting_in_the_image_view_is_not_reported_as_asked(self):
        self.image_view()
        overlay = self.overlay()
        (self.games / "images").write_text("reg.exe xalia.exe")
        run = self.launch()
        launch = overlay.accept()["launch"]
        self.seen(run)
        # Long enough for the view to be listening.
        for request in range(1, 31):
            overlay.send(type="stop", request=request, id=launch["id"])
            self.assertEqual(overlay.read(),
                             {"type": "stop-result", "request": request, "result": "nothing"})
            time.sleep(0.1)
        self.assertEqual(self.calls("wine-calls"), "")

    def test_a_game_in_the_private_image_view_is_asked_inside_it(self):
        self.image_view()
        overlay = self.overlay()
        run = self.launch()
        launch = overlay.accept()["launch"]
        seen = self.seen(run)
        game = seen["pid"]
        self.assertNotEqual(os.readlink(f"/proc/{game}/ns/mnt"), os.readlink("/proc/self/ns/mnt"),
                            "the game is not in a view")
        self.assertEqual({fd: to for fd, to in seen["fds"].items() if int(fd) > 2}, {})
        deadline = time.monotonic() + 10
        request = 0
        while True:  # the view listens a moment after its game starts
            request += 1
            overlay.send(type="stop", request=request, id=launch["id"])
            answer = overlay.read()
            self.assertIsNotNone(answer, self.errors())
            self.assertEqual(answer["request"], request)
            if answer["result"] == "asked":
                break
            self.assertEqual(answer["result"], "nothing")
            self.assertLess(time.monotonic(), deadline, self.errors())
            time.sleep(0.1)
        prefix = self.games / "local-bar-fixture-proton/pfx"
        self.assertEqual(self.calls("wine-calls"), f"{prefix}/ taskkill /IM FakeGame.exe\n")
        self.assertTrue(self.running(game), "the game was ended")


if __name__ == "__main__":
    unittest.main()
