#!/usr/bin/env python3
"""`ferestre run` and the in-game bar: what a launch tells the overlay, and
what its game gets.

The shipped CLI starts a local game through the shipped scripts, with stand-ins
for Proton, Wine and the overlay. The launch makes a private folder under
XDG_RUNTIME_DIR, names it to the game, and registers with the overlay's socket;
the overlay may ask for the game to be closed, which is one `taskkill` without
`/F` and nothing after it. The rest is what must not happen: a socket or lock
reaching the game, a launch waiting for an overlay that is stuck or gone, a bar
for a launch that keeps Steam's overlay, or any trace of it with the bar turned
off in settings.toml or on a desktop that cannot show it.

The "game" is `sleep` under a Windows image name. Everything lives in a
throwaway HOME and runtime folder under /var/tmp, no session bus is used, the
display the launch is told of is not there, and the test ends only processes it
started.

    FERESTRE_BINARY=target/debug/ferestre python3 tests/test_bar_launch.py

The real overlay is never started: FERESTRE_OVERLAY names a stand-in, or
nothing at all. No service manager is reached either, except in `Service`,
which starts a systemd of its own and runs only with FERESTRE_TEST_SYSTEMD=1:
it needs a container with a writable cgroup tree (docs/TESTING.md).
"""

import ctypes
import json
import os
from pathlib import Path
import shutil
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
# says the game closes, ends it. With `nameless`, the game is one that Wine has
# no name for: only its process ID reaches it.
WINE = '''#!/bin/sh
echo "$WINEPREFIX $*" >> "$XODUS_GAMES_DIR/wine-calls"
if [ -e "$XODUS_GAMES_DIR/nameless" ]; then
    case "$1 $2" in
    "tasklist "*) printf '"steam.exe","32","Console","1","9 K"\\r\\n"","244","Console","1","873,612 K"\\r\\n'; exit;;
    "taskkill /IM") exit 128;;
    esac
fi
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
        self.script(home / "no-bar", "#!/bin/sh\nexit 1\n")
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
            FERESTRE_OVERLAY=str(home / "no-bar"), DISPLAY=":not-there",
            # No screen, power or graphics questions to the machine.
            FERESTRE_NO_KEEP_AWAKE="1", FERESTRE_PERFORMANCE_READY="1", PROTON_USE_WINED3D="0")

    def script(self, path, text):
        path.write_text(text)
        path.chmod(0o755)

    def recipe(self, launch="", product=PRODUCT, slug="local-bar-fixture", game_dir=None):
        (self.home / f"titles/{slug}.toml").write_text(f'''schema = 1
[title]
product-id = "{product}"
name = "{NAME}"
slug = "{slug}"
kind = "local"
[install]
dir = "{game_dir or self.game_dir}"
[launch]
executable = "FakeGame.exe"
{launch}
[status]
state = "untested"
summary = "Private fixture"
''')

    def turn_off(self):
        self.settings.write_text("[in-game-bar]\nenabled = false\n")

    def overlay(self):
        self.root.mkdir(parents=True, mode=0o700, exist_ok=True)
        self.root.chmod(0o700)
        overlay = Overlay(self.root / "overlay.sock")
        self.addCleanup(overlay.close)
        return overlay

    def launch(self, *args, product=PRODUCT, program=BINARY, **env):
        for old in ("seen", "wine-calls", "wineserver-calls", "closes"):
            (self.games / old).unlink(missing_ok=True)
        log = open(self.home / "stderr", "w+")
        self.addCleanup(log.close)
        run = subprocess.Popen([program, "run", product, *args], env={**self.env, **env},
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
            "capabilities": ["input.bar-suppress"], "can_stop": True,
            "can_suspend": False, "suspend_refusal": None, "away": 0,
            "native": False}})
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

    def test_the_overlay_is_told_where_the_game_may_be_a_linux_program(self):
        overlay = self.overlay()
        wrapper = self.home / "wrapper"
        self.script(wrapper, '#!/bin/sh\nexec "$@"\n')
        for launch, start in ((f'wrapper = ["{wrapper}"]', b"MZ"), ("", b"\x7fELF"), ("", b"#!/bin/sh\n")):
            with self.subTest(launch=launch, start=start):
                self.recipe(launch)
                (self.game_dir / "FakeGame.exe").write_bytes(start)
                run = self.launch()
                self.assertIs(overlay.accept()["launch"]["native"], True)
                overlay.send(type="registered", version=1)
                self.seen(run)
                self.end_game()
                run.wait(25)
                overlay.hang_up()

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

    def test_a_store_game_which_wine_has_no_name_for_is_asked_by_its_number(self):
        overlay = self.overlay()
        (self.games / "nameless").touch()
        run = self.launch()
        launch = overlay.accept()["launch"]
        game = self.seen(run)["pid"]
        prefix = self.games / "local-bar-fixture-proton/pfx"
        by_name = f"{prefix}/ taskkill /IM FakeGame.exe\n"
        # Another title in the prefix may have no name either.
        other = subprocess.Popen(["C:\\Other\\Other.exe", "60"], executable="sleep",
                                 env={"WINEPREFIX": str(prefix), "PATH": os.environ["PATH"]})
        try:
            overlay.send(type="stop", request=1, id=launch["id"])
            self.assertEqual(overlay.read(), {"type": "stop-result", "request": 1, "result": "asked"})
            self.assertEqual(self.calls("wine-calls"), by_name)
        finally:
            other.kill()
            other.wait()
        (self.games / "closes").write_text(str(game))
        overlay.send(type="stop", request=2, id=launch["id"])
        overlay.read()  # the answer, unless the launch is already over
        run.wait(25)
        self.assertEqual(self.calls("wine-calls"), by_name * 2 + f"{prefix}/ tasklist /FO CSV /NH\n"
                         f"{prefix}/ taskkill /PID 244\n")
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
        # Not there at first. The game starts, and is registered once there is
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

    def notifications(self):
        """What the desktop would have shown."""
        calls = self.home / "gdbus-calls"
        return calls.read_text().splitlines() if calls.exists() else []

    def test_a_game_with_a_wayland_window_leaves_the_bar_and_the_xbox_button(self):
        """Such an overlay finds games by their X11 windows only, and keeps the
        Xbox button for as long as it has a launch. One from before there was
        another kind does not say so."""
        (self.home / "bin").mkdir()
        self.script(self.home / "bin/gdbus", f'#!/bin/sh\necho "$*" >> "{self.home}/gdbus-calls"\n')
        self.env["PATH"] = f"{self.home}/bin:{self.env['PATH']}"
        overlay = self.overlay()
        run = self.launch()
        launch = overlay.accept()["launch"]
        overlay.send(type="registered", version=1)
        game = self.seen(run)["pid"]
        self.assertNotIn("Wayland window", self.errors())
        # As scripts/game-session.py does, which this game did not go through.
        (self.root / launch["id"] / "wayland").touch()
        self.assertIsNone(overlay.read(), "the launch is still there")
        overlay.listener.settimeout(3)
        with self.assertRaises(TimeoutError, msg="the launch came back"):
            overlay.accept()
        self.assertTrue(self.running(game))
        self.assertIn("This game has a Wayland window", self.errors())
        told = self.notifications()
        self.assertEqual(len(told), 1, told)
        self.assertIn(f"No in-game bar in {NAME}", told[0])
        self.assertIn("KDE Plasma 6.8 or newer", told[0])
        self.assertIn("The Xbox button opens Ferestre.", told[0])
        self.end_game()
        self.assertEqual(run.wait(25), 0, self.errors())
        self.assertEqual(self.folders(), [])

    def test_an_overlay_that_finds_wayland_windows_keeps_the_game(self):
        overlay = self.overlay()
        run = self.launch()
        launch = overlay.accept()["launch"]
        overlay.send(type="registered", version=1, wayland_windows=True)
        self.seen(run)
        (self.root / launch["id"] / "wayland").touch()
        overlay.stream.settimeout(3)
        with self.assertRaises(TimeoutError, msg="the launch left"):
            overlay.read()
        self.assertNotIn("Wayland window", self.errors())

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

    def whole(self, *args, **env):
        """A launch from its start to its end: what its game saw, and what it
        said."""
        run = self.launch(*args, **env)
        seen = self.seen(run)
        self.end_game()
        self.assertEqual(run.wait(25), 0, self.errors())
        # A pipe has another number in every launch.
        fds = {fd: to.split(":")[0] for fd, to in seen["fds"].items()}
        return {"env": seen["env"], "fds": fds}, self.errors().splitlines()

    def test_there_is_no_bar_when_off_or_when_steams_overlay_is_kept(self):
        for args in (("--steam",), ()):
            with self.subTest(args=args):
                if not args:
                    self.turn_off()
                seen, said = self.whole(*args, FERESTRE_BAR_DIR="/run/another/launch")
                self.assertNotIn("FERESTRE_BAR_DIR", seen["env"])
                self.assertFalse(self.root.exists(), "a folder was made")
                self.assertNotIn("in-game bar", "\n".join(said))

    def test_where_it_cannot_be_shown_a_launch_says_so_once_and_is_as_with_it_off(self):
        # A system without the layer-shell library.
        (self.home / "bin").mkdir()
        self.script(self.home / "bin/ldconfig", "#!/bin/sh\necho '0 libs found'\n")
        self.env["PATH"] = f"{self.home}/bin:{self.env['PATH']}"
        self.layer()
        cases = {
            "comes without the in-game bar": {"FERESTRE_OVERLAY": str(self.home / "no-overlay")},
            "does not work in a Gamescope session": {"XDG_CURRENT_DESKTOP": "gamescope"},
            "no way to show something over a game": {"DISPLAY": ""},
            "needs the gtk4-layer-shell library": {"SWAYSOCK": "/not-there",
                                                   "WAYLAND_DISPLAY": "not-there"},
            "XDG_RUNTIME_DIR is not set": {"XDG_RUNTIME_DIR": ""},
        }
        on = {says: self.whole(**env) for says, env in cases.items()}
        self.assertFalse(self.root.exists(), "a folder was made")
        self.turn_off()
        for says, env in cases.items():
            with self.subTest(says):
                seen, said = on[says]
                about = [line for line in said if "in-game bar" in line]
                self.assertEqual(len(about), 1, said)
                self.assertIn(says, about[0])
                said.remove(about[0])
                self.assertEqual((seen, said), self.whole(**env))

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

    def overlay_program(self, then):
        """A stand-in overlay that writes down how it was started."""
        out = self.home / "started"
        path = self.home / "overlay-program"
        self.script(path, f'''#!/usr/bin/env python3
import json, os, sys
fds = sorted(os.listdir("/proc/self/fd"))
with open({str(out)!r}, "a") as f:
    print(json.dumps([sys.argv[1:], dict(os.environ), os.getcwd(), os.getpgid(0) == os.getpid(),
                      fds]), file=f)
{then}
''')
        self.env["FERESTRE_OVERLAY"] = str(path)
        return lambda: [json.loads(line) for line in out.read_text().splitlines()] \
            if out.exists() else []

    def until(self, check, seconds=15):
        deadline = time.monotonic() + seconds
        while not check():
            self.assertLess(time.monotonic(), deadline, self.errors())
            time.sleep(0.05)

    def test_the_overlay_is_started_with_only_what_it_needs(self):
        starts = self.overlay_program("sys.exit(1)")
        run = self.launch(SWAYSOCK="/run/sway.sock", WAYLAND_DISPLAY="not-there",
                          FERESTRE_LAYER_SHELL_LIBRARY="/not-there", LD_PRELOAD="",
                          STEAM_COMPAT_APP_ID="1", XDG_CURRENT_DESKTOP="sway",
                          MY_SECRET="private")
        game = self.seen(run)["pid"]
        self.until(lambda: "this desktop cannot show it" in self.errors())
        [[args, env, cwd, own_group, fds]] = starts()
        self.assertEqual((args, cwd, own_group), ([], "/", True))
        self.assertEqual(env["SWAYSOCK"], "/run/sway.sock")
        self.assertEqual(env["XDG_CURRENT_DESKTOP"], "sway")
        self.assertEqual(env["XDG_RUNTIME_DIR"], str(self.run_dir))
        for name in ("MY_SECRET", "LD_PRELOAD", "STEAM_COMPAT_APP_ID", "FERESTRE_BAR_DIR",
                     "FERESTRE_OVERLAY", "WINEPREFIX", "XGR_XUID"):
            self.assertNotIn(name, env)
        # The fourth is the listing's own.
        self.assertEqual(fds, ["0", "1", "2", "3"], "the overlay inherited descriptors")
        # It said that it cannot be shown here: not tried again.
        time.sleep(2)
        self.assertEqual(len(starts()), 1)
        self.assertTrue(self.running(game))

    def test_an_overlay_that_crashes_does_not_take_the_game_along(self):
        starts = self.overlay_program("os.abort()")
        run = self.launch()
        game = self.seen(run)["pid"]
        self.until(lambda: "it stopped 3 times" in self.errors())
        time.sleep(1)
        self.assertEqual(len(starts()), 3)
        self.assertTrue(self.running(game))
        self.end_game()
        run.wait(25)
        self.assertEqual(run.returncode, 0, self.errors())

    def image_files(self, name, overlay):
        """What an AppImage with this overlay has in it, in a folder."""
        files = self.home / name
        (files / "usr/lib/ferestre/client").mkdir(parents=True)
        (files / "usr/lib/ferestre/scripts").symlink_to(REPO / "scripts")
        (files / "usr/bin").mkdir()
        shutil.copy2(BINARY, files / "usr/bin/ferestre")
        shutil.copy2(overlay, files / "usr/bin/ferestre-overlay")
        shutil.copy2(REPO / "packaging/appimage/AppRun", files / "AppRun")
        (files / "AppRun").chmod(0o755)
        self.script(files / "usr/lib/ferestre/client/xodus-cli", "#!/bin/sh\nexit 1\n")
        (files / "usr/lib/ferestre/VERSION").write_text(f"v-{name}\n")
        return files

    def test_an_appimage_without_fuse_shares_its_files_with_the_overlay(self):
        starts = self.overlay_program("sys.exit(1)")
        overlay = Path(self.env.pop("FERESTRE_OVERLAY"))
        # As --appimage-extract-and-run calls it. Mounting would fail again.
        files = self.image_files("appimage_extracted_0123", overlay)
        image = self.home / "Ferestre.AppImage"
        self.script(image, f"#!/bin/sh\ntouch {self.home}/image-ran\nexit 127\n")
        run = self.launch(program=files / "AppRun", APPDIR=str(files), APPIMAGE=str(image))
        self.seen(run)
        self.until(starts)
        [args, env, *_] = starts()[0]
        self.assertEqual(args, [])
        self.assertEqual(env["XODUS_CLI_DIR"], f"{files}/usr/lib/ferestre/client")
        self.assertFalse((self.home / "image-ran").exists())

    def test_an_appimage_gives_the_overlay_a_mount_of_its_own(self):
        starts = self.overlay_program("sys.exit(1)")
        overlay = Path(self.env.pop("FERESTRE_OVERLAY"))
        # A system that has neither layer-shell library, so the image's count.
        (self.home / "bin").mkdir()
        self.script(self.home / "bin/ldconfig", "#!/bin/sh\necho '0 libs found'\n")
        self.env["PATH"] = f"{self.home}/bin:{self.env['PATH']}"
        libraries = {"FERESTRE_LAYER_SHELL_LIBRARY": "libgtk4-layer-shell.so.0",
                     "FERESTRE_GTK3_LAYER_SHELL_LIBRARY": "libgtk-layer-shell.so.0"}
        # Two mounts of one image, with the shipped AppRun: the launch's, and
        # the one the image makes when it is run again.
        first, second = (self.image_files(name, overlay) for name in ("first", "second"))
        for mount in (first, second):
            (mount / "usr/lib/ferestre/layer-shell").mkdir()
            for library in libraries.values():
                (mount / "usr/lib/ferestre/layer-shell" / library).touch()
        image = self.home / "Ferestre.AppImage"
        self.script(image, f'''#!/bin/sh
echo "$*" > {self.home}/image-args
export APPDIR={second} APPIMAGE={image}
exec {second}/AppRun "$@"
''')
        # Without these it may not be able to mount itself again.
        mounting = {"TMPDIR": str(self.home / "tmp"), "FUSERMOUNT_PROG": "/my/fusermount"}
        (self.home / "tmp").mkdir()
        run = self.launch(program=first / "AppRun", APPDIR=str(first), APPIMAGE=str(image),
                          XDG_DATA_DIRS=f"{first}/usr/share:/usr/share", **mounting)
        self.seen(run)
        self.until(starts)
        self.assertEqual((self.home / "image-args").read_text(), "bar overlay\n")
        [args, env, *_] = starts()[0]
        self.assertEqual(args, [])
        self.assertNotIn(str(first), json.dumps(env), "the launch's mount goes with the launch")
        self.assertEqual(env["XODUS_CLI_DIR"], f"{second}/usr/lib/ferestre/client")
        self.assertEqual(env["PATH"], f"{second}/usr/bin:{self.env['PATH']}")
        self.assertEqual(env["XDG_DATA_DIRS"], "/usr/share")
        self.assertEqual(env["FERESTRE_PACKAGE_VERSION"], "v-second")
        self.assertEqual(env["APPDIR"], str(second))
        for name, library in libraries.items():
            self.assertEqual(env[name], f"{second}/usr/lib/ferestre/layer-shell/{library}")
        self.assertEqual({name: env.get(name) for name in mounting}, mounting)

    def as_steams_reaper(self):
        """Take in what a launch leaves behind, as Steam does. The shortcut
        shows as running until there is nothing left."""
        def subreaper(on):
            self.assertEqual(ctypes.CDLL(None).prctl(36, on, 0, 0, 0), 0)
        subreaper(1)
        self.addCleanup(subreaper, 0)

    def left_behind(self):
        """This process's running children, but for `ours`."""
        found = []
        for pid in Path(f"/proc/self/task/{os.getpid()}/children").read_text().split():
            try:
                state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
                if state != "Z" and int(pid) not in self.ours:
                    found.append(Path(f"/proc/{pid}/cmdline").read_bytes())
            except FileNotFoundError:
                pass
        return found

    ours = ()

    def test_no_overlay_is_left_for_steam_to_wait_for(self):
        """Without a service manager the overlay goes with the launch that
        started it, and another launch starts the next one."""
        self.as_steams_reaper()
        starts = self.overlay_program("import time; time.sleep(60)")
        run = self.launch()
        self.until(starts)
        first = self.seen(run)["pid"]
        other_dir = self.home / "other"
        other_dir.mkdir()
        (other_dir / "FakeGame.exe").write_bytes(b"on disk")
        self.recipe(product="LOCAL-OTHER-FIXTURE", slug="local-other-fixture", game_dir=other_dir)
        # The first overlay never answers, so the second launch has one too.
        other = self.launch(product="LOCAL-OTHER-FIXTURE")
        self.seen(other)
        self.until(lambda: len(starts()) == 2)
        os.kill(first, signal.SIGTERM)
        self.assertEqual(run.wait(25), 0, self.errors())
        self.ours = (other.pid,)
        self.assertEqual(self.left_behind(), [])
        self.end_game()
        self.assertEqual(other.wait(25), 0, self.errors())
        self.assertEqual(self.left_behind(), [])

    def test_a_killed_launch_leaves_no_overlay_either(self):
        self.as_steams_reaper()
        starts = self.overlay_program("import time; time.sleep(60)")
        run = self.launch()
        self.seen(run)
        self.until(starts)
        run.kill()
        run.wait()
        overlay = lambda: [c for c in self.left_behind() if b"overlay-program" in c]  # noqa: E731
        self.until(lambda: not overlay(), 5)

    def test_bar_overlay_becomes_the_overlay(self):
        starts = self.overlay_program("sys.exit(7)")
        done = subprocess.run([BINARY, "bar", "overlay"], env=self.env, timeout=20)
        self.assertEqual(done.returncode, 7)
        self.assertEqual(starts()[0][0], [], "the overlay takes no arguments")

    def test_another_launch_starts_the_overlay_when_the_first_ones_goes(self):
        starts = self.overlay_program("import time; time.sleep(60)")
        overlay = self.overlay()
        run = self.launch()
        overlay.accept()
        overlay.send(type="registered", version=1)
        self.seen(run)
        time.sleep(1.5)
        self.assertEqual(starts(), [], "there is one")
        # As when the launch that has it as a child ends.
        overlay.close()
        self.until(starts)

    def test_an_overlay_that_is_there_is_used(self):
        starts = self.overlay_program("sys.exit(1)")
        overlay = self.overlay()
        run = self.launch()
        overlay.accept()
        overlay.send(type="registered", version=1)
        self.seen(run)
        time.sleep(2)
        self.assertEqual(starts(), [])

    def test_a_setup_step_that_may_run_wine_has_the_folder_too(self):
        # The shipped scripts, but for the step's own.
        repo = self.home / "repo"
        (repo / "scripts").mkdir(parents=True)
        for entry in REPO.iterdir():
            if entry.name != "scripts":
                (repo / entry.name).symlink_to(entry)
        for entry in (REPO / "scripts").iterdir():
            if entry.name != "fix-xcurl.sh":
                (repo / "scripts" / entry.name).symlink_to(entry)
        step = self.home / "step"
        self.script(repo / "scripts/fix-xcurl.sh",
                    f'#!/bin/sh\necho "$FERESTRE_BAR_DIR" > {step}\n')
        self.recipe('[[setup]]\naction = "substitute-xcurl"\nwhen = "every-launch"')
        overlay = self.overlay()
        run = self.launch(XODUS_REPO_DIR=str(repo), FERESTRE_BAR_DIR="/run/another/launch")
        folder = self.root / overlay.accept()["launch"]["id"]
        self.assertEqual(self.seen(run)["env"]["FERESTRE_BAR_DIR"], str(folder))
        self.assertEqual(step.read_text(), f"{folder}\n")

    def left_over(self, seconds):
        """A wineserver an earlier launch left: something holding its lock."""
        prefix = self.games / "local-bar-fixture-proton/pfx"
        prefix.mkdir(parents=True)
        at = prefix.stat()
        base = Path(f"/tmp/.wine-{os.getuid()}")
        if not base.exists():
            base.mkdir(mode=0o700)
            self.addCleanup(lambda: list(base.iterdir()) or base.rmdir())
        server = base / f"server-{at.st_dev:x}-{at.st_ino:x}"
        server.mkdir()
        self.addCleanup(server.rmdir)
        lock = server / "lock"
        self.addCleanup(lock.unlink)
        lock.touch()
        # A record lock belongs to its process, so another one takes it.
        holder = subprocess.Popen(
            [sys.executable, "-c", "import fcntl,sys,time; f=open(sys.argv[1],'w'); "
             "fcntl.lockf(f, fcntl.LOCK_EX); print(flush=True); time.sleep(float(sys.argv[2]))",
             str(lock), str(seconds)], stdout=subprocess.PIPE)
        self.addCleanup(holder.stdout.close)
        self.addCleanup(holder.wait)
        self.addCleanup(holder.kill)
        holder.stdout.readline()
        return holder

    def test_wine_left_from_an_earlier_launch_is_waited_for(self):
        overlay = self.overlay()
        self.left_over(1.5)
        run = self.launch()
        self.assertEqual(overlay.accept()["launch"]["capabilities"], ["input.bar-suppress"])
        self.seen(run)

    def test_wine_that_stays_is_left_alone_and_controllers_are_not_promised(self):
        overlay = self.overlay()
        holder = self.left_over(60)
        run = self.launch()
        self.assertEqual(overlay.accept()["launch"]["capabilities"], [])
        self.seen(run)
        self.assertIn("Wine from an earlier launch still runs", self.errors())
        self.assertIsNone(holder.poll(), "the earlier session was ended")
        self.assertNotIn("-k", self.calls("wineserver-calls"))

    def layer(self):
        layer = self.home / "bar-layer"
        (layer / "share/vulkan/implicit_layer.d").mkdir(parents=True)
        self.env["FERESTRE_BAR_LAYER"] = str(layer)
        return layer

    def test_the_frame_counter_is_added_to_the_players_own_layers(self):
        layer = self.layer()
        run = self.launch(XDG_DATA_DIRS="/my/share", VK_IMPLICIT_LAYER_PATH="/my/layers")
        env = self.seen(run)["env"]
        self.assertEqual(env["FERESTRE_BAR_FRAMES"], "1")
        self.assertEqual(env["XDG_DATA_DIRS"], f"/my/share:{layer}/share")
        self.assertEqual(env["VK_IMPLICIT_LAYER_PATH"],
                         f"/my/layers:{layer}/share/vulkan/implicit_layer.d")

    def test_a_game_with_anti_cheat_never_gets_the_frame_counter(self):
        layer = self.layer()
        (self.game_dir / "EasyAntiCheat").mkdir()
        (self.game_dir / "EasyAntiCheat/Settings.json").write_text("{}")
        run = self.launch(FERESTRE_BAR_FRAMES="1")
        env = self.seen(run)["env"]
        self.assertNotIn("FERESTRE_BAR_FRAMES", env)
        self.assertNotIn(str(layer), json.dumps(env.get("XDG_DATA_DIRS", "")))
        self.assertIn("FERESTRE_BAR_DIR", env, "the bar itself stays")

    def test_the_frame_counter_is_off_with_the_bar(self):
        self.layer()
        self.turn_off()
        run = self.launch(FERESTRE_BAR_FRAMES="1")
        self.assertNotIn("FERESTRE_BAR_FRAMES", self.seen(run)["env"])


@unittest.skipUnless(os.environ.get("FERESTRE_TEST_SYSTEMD") == "1", "needs a container")
class Service(BarLaunch):
    """The overlay as a service of the login's systemd: here one started by
    this test, with no unit of the machine's own."""

    def setUp(self):
        super().setUp()
        units = self.home / "units"
        units.mkdir()
        for name in ("basic", "shutdown", "exit"):
            (units / f"{name}.target").write_text("[Unit]\nDescription=Test\n")
        # systemd-run --wait goes through the session bus, which systemd joins
        # only as a service of its own.
        (units / "dbus.socket").write_text("[Socket]\nListenStream=%t/bus\n")
        (units / "dbus.service").write_text(
            "[Unit]\nRequires=dbus.socket\n[Service]\nType=notify\nExecStart=/usr/bin/dbus-daemon "
            "--session --address=systemd: --nofork --nopidfile --systemd-activation\n")
        (units / "default.target").write_text("[Unit]\nWants=dbus.socket dbus.service\n")
        self.env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={self.run_dir}/bus"
        env = {"HOME": str(self.home), "PATH": os.environ["PATH"], "MANAGER_SECRET": "private",
               "XDG_RUNTIME_DIR": str(self.run_dir), "SYSTEMD_UNIT_PATH": str(units),
               "SWAYSOCK": "/run/old-session"}
        log = open(self.home / "systemd.log", "w")
        self.addCleanup(log.close)
        manager = subprocess.Popen(["/usr/lib/systemd/systemd", "--user"], env=env, stdout=log,
                                   stderr=log)
        self.ours = (manager.pid,)

        def stop():
            # Exit at once; SIGTERM would want systemd's own exit.target.
            manager.send_signal(signal.SIGRTMIN + 24)
            try:
                manager.wait(15)
            except subprocess.TimeoutExpired:
                manager.kill()
                manager.wait()
        self.addCleanup(stop)
        joined = ["dbus-send", "--session", "--print-reply", "--dest=org.freedesktop.systemd1",
                  "/org/freedesktop/systemd1", "org.freedesktop.DBus.Peer.Ping"]
        deadline = time.monotonic() + 15
        while subprocess.run(joined, env=self.env, capture_output=True, timeout=20).returncode:
            text = (self.home / "systemd.log").read_text()
            self.assertIsNone(manager.poll(), text)
            self.assertLess(time.monotonic(), deadline, text)
            time.sleep(0.05)
        self.as_steams_reaper()

    def units(self):
        done = subprocess.run(["systemctl", "--user", "list-units", "--all", "--plain",
                               "--no-legend", "*ferestre*.service"], env=self.env, text=True,
                              capture_output=True, timeout=10)
        self.assertEqual((done.returncode, done.stderr), (0, ""))
        return done.stdout

    def test_the_overlay_outlives_the_launch_and_is_not_its_child(self):
        out = self.home / "pid"
        starts = self.overlay_program(
            f"open({str(out)!r}, 'w').write(str(os.getpid()))\nimport time; time.sleep(60)")
        run = self.launch(MY_SECRET="private", XDG_CURRENT_DESKTOP="KDE",
                          https_proxy="http://me:pass%word$HOME@proxy")
        self.seen(run)
        self.until(lambda: out.exists() and out.read_text())
        [[args, env, cwd, _, _]] = starts()
        self.assertEqual((args, cwd), ([], "/"))
        self.assertEqual(env["XDG_CURRENT_DESKTOP"], "KDE")
        self.assertEqual(env["https_proxy"], "http://me:pass%word$HOME@proxy")
        for name in ("MY_SECRET", "MANAGER_SECRET", "SWAYSOCK", "FERESTRE_BAR_DIR",
                     "INVOCATION_ID"):
            self.assertNotIn(name, env)
        self.assertIn("app-io.github.icex.ferestre@", self.units())
        self.end_game()
        self.assertEqual(run.wait(25), 0, self.errors())
        self.assertEqual(self.left_behind(), [])
        overlay = Path("/proc", out.read_text(), "cmdline")
        time.sleep(1)
        self.assertIn(b"overlay-program", overlay.read_bytes(), "it went with the launch")

    def test_how_it_ended_is_known_through_the_manager(self):
        for then, said, count in (("print('no display', flush=True); sys.exit(1)",
                                   "this desktop cannot show it", 1),
                                  ("os.abort()", "it stopped 3 times", 3),
                                  ("os.kill(os.getpid(), 9)", "it stopped 3 times", 3)):
            with self.subTest(then=then):
                (self.home / "started").unlink(missing_ok=True)
                starts = self.overlay_program(then)
                run = self.launch()
                self.seen(run)
                self.until(lambda: said in self.errors(), 25)
                self.assertEqual(len(starts()), count)
                self.assertEqual(self.units(), "", "a failed service stays listed")
                self.end_game()
                run.wait(25)
        self.assertIn("no display", (self.home / "state/ferestre/overlay.log").read_text())


def load_tests(loader, tests, _pattern):
    """`Service` has only its own tests, and not those it inherits."""
    suite = unittest.TestSuite(loader.loadTestsFromTestCase(BarLaunch))
    suite.addTests(Service(name) for name in vars(Service) if name.startswith("test_"))
    return suite


if __name__ == "__main__":
    unittest.main()
