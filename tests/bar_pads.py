#!/usr/bin/env python3
"""Who acts on the Xbox button: real SDL, virtual pads, the real Library window
and the overlay's own code (`bar_stand_in`), all at once.

Makes virtual GAMEPADS through /dev/uinput, never a keyboard or a mouse, and
removes them. Other programs on the machine can see them while it runs, so do
not run it on a desktop in use. It makes device nodes, so it runs only in a
container (docs/TESTING.md has the command), on an X server and a session bus
of its own.
"""
import argparse
import fcntl
import glob
import os
from pathlib import Path
import struct
import subprocess
import sys
import time

import test_bar_trigger as trigger

EV_SYN, EV_KEY, EV_ABS = 0, 1, 3
BUTTONS = dict(a=0x130, b=0x131, x=0x133, y=0x134, lb=0x136, rb=0x137, view=0x13A,
               menu=0x13B, guide=0x13C, left=0x13D, right=0x13E)
AXES = {0: 32767, 1: 32767, 3: 32767, 4: 32767, 2: 255, 5: 255, 16: 1, 17: 1}
# From -1 to 1, and the triggers from 0.
MOVES = dict(lx=0, ly=1, lt=2, rx=3, ry=4, rt=5, across=16, along=17)

COVER = '''
import ctypes, time
x = ctypes.CDLL("libX11.so.6")
x.XOpenDisplay.restype = ctypes.c_void_p
x.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
x.XDefaultRootWindow.restype = ctypes.c_ulong
x.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong] + [ctypes.c_uint] * 5 + [ctypes.c_ulong] * 2
x.XCreateSimpleWindow.restype = ctypes.c_ulong
x.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
x.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
x.XFlush.argtypes = [ctypes.c_void_p]
d = x.XOpenDisplay(None)
w = x.XCreateSimpleWindow(d, x.XDefaultRootWindow(d), 0, 0, 1280, 720, 0, 0, 0)
x.XStoreName(d, w, b"Stand-in game")
x.XMapWindow(d, w)
x.XFlush(d)
time.sleep(600)
'''


class Pad:
    MOVES = MOVES

    def axis(self, code, high):
        """Where it is when nobody touches it, how far it goes, and as the driver
        of an Xbox 360 pad has them, its fuzz and flat."""
        return 0, 0 if high == 255 else -high, high, *((16, 128) if high == 32767 else (0, 0))

    def value(self, name, held):
        return int(held * AXES[MOVES[name]])

    def __init__(self, vendor, product, name, more=(), version=0x110):
        self.fd = os.open("/dev/uinput", os.O_WRONLY | os.O_NONBLOCK)
        fcntl.ioctl(self.fd, 0x40045564, EV_KEY)
        fcntl.ioctl(self.fd, 0x40045564, EV_ABS)
        for code in (*BUTTONS.values(), *more):
            fcntl.ioctl(self.fd, 0x40045565, code)
        for code, high in AXES.items():
            fcntl.ioctl(self.fd, 0x40045567, code)
            fcntl.ioctl(self.fd, 0x401C5504, struct.pack("<H2x6i", code, *self.axis(code, high), 0))
        fcntl.ioctl(self.fd, 0x405C5503,
                    struct.pack("<4H80sI", 3, vendor, product, version, name.encode(), 0))
        fcntl.ioctl(self.fd, 0x5501)
        name = fcntl.ioctl(self.fd, 0x8040552C, bytes(64)).split(b"\0")[0].decode()
        deadline = time.monotonic() + 5
        while not (found := glob.glob(f"/sys/devices/virtual/input/{name}/event*/dev")):
            assert time.monotonic() < deadline, "no device"
            time.sleep(0.01)
        self.node = Path("/dev/input") / found[0].split("/")[-2]
        self.node.parent.mkdir(exist_ok=True)
        major, minor = map(int, Path(found[0]).read_text().split(":"))
        self.node.unlink(missing_ok=True)
        os.mknod(self.node, 0o020666, os.makedev(major, minor))
        os.chmod(self.node, 0o666)

    def set(self, **held):
        data = b""
        for name, value in held.items():
            if name in BUTTONS:
                event = EV_KEY, BUTTONS[name], value
            else:
                event = EV_ABS, self.MOVES[name], self.value(name, value)
            data += struct.pack("<qqHHi", 0, 0, *event)
        os.write(self.fd, data + struct.pack("<qqHHi", 0, 0, EV_SYN, 0, 0))

    def unplug(self):
        fcntl.ioctl(self.fd, 0x5502)
        os.close(self.fd)
        self.node.unlink()


class Pads(trigger.Home):
    """Each test starts with the Library behind a "game"."""

    gui = None

    def setUp(self):
        super().setUp()
        for name in ("SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT", "SDL_VIDEODRIVER"):
            del self.env[name]
        self.env.update(
            DISPLAY=os.environ["DISPLAY"], XAUTHORITY=os.environ.get("XAUTHORITY", ""),
            SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD="1",
            DBUS_SESSION_BUS_ADDRESS=os.environ["DBUS_SESSION_BUS_ADDRESS"],
            XDG_CACHE_HOME=str(self.home / "cache"), XDG_DATA_HOME=str(self.home / "data"),
            XODUS_CLI_DIR=str(self.home / "client"), XODUS_PROTON_DIR=str(self.home / "runtime"),
            XODUS_GAMES_DIR=str(self.home / "games"), XODUS_STEAM_DIR=str(self.home / "steam"),
            FERESTRE_TITLES=str(self.home / "titles"), FERESTRE_MARKET="US", GTK_A11Y="none",
            GSK_RENDERER="cairo", http_proxy="http://127.0.0.1:9",
            https_proxy="http://127.0.0.1:9",
            FERESTRE_APPLICATION_ID="io.github.icex.ferestre.BarPadsTest")
        for folder in ("titles", "client", "runtime"):
            (self.home / folder).mkdir()
        self.start(["openbox", "--sm-disable"])
        self.physical = self.pad(0x045E, 0x028E, "Test pad")
        log = open(self.home / "gui.log", "w")
        self.addCleanup(log.close)
        self.start([self.gui], stdout=log, stderr=log)
        self.library = self.window("^Ferestre")
        self.start([sys.executable, "-c", COVER])
        self.game = self.window("^Stand-in game$")
        time.sleep(1.5)

    def pad(self, *about):
        pad = Pad(*about)
        self.addCleanup(pad.unplug)
        return pad

    def start(self, argv, **kw):
        process = subprocess.Popen(argv, env=self.env, **kw)
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return process

    def xdotool(self, *args):
        return subprocess.run(["xdotool", *args], env=self.env, text=True, timeout=30,
                              capture_output=True).stdout.split()

    def window(self, name):
        found = self.xdotool("search", "--sync", "--onlyvisible", "--name", name)
        self.assertTrue(found, name)
        return found[-1]

    def cover(self):
        self.xdotool("windowactivate", "--sync", self.game)
        self.assertEqual(self.xdotool("getactivewindow"), [self.game])

    def came_forward(self):
        time.sleep(0.4)
        front = self.xdotool("getactivewindow")
        self.assertIn(front, ([self.library], [self.game]))
        return front == [self.library]

    def press(self, *pads, held=0.08, apart=0.0, **buttons):
        buttons = buttons or {"guide": 1}
        for pad in pads:
            pad.set(**buttons)
            time.sleep(apart)
        time.sleep(held)
        for pad in pads:
            pad.set(**dict.fromkeys(buttons, 0))
            time.sleep(apart)
        time.sleep(0.05)

    def playing(self):
        """An overlay with a game, and the time the button takes to change hands."""
        overlay = self.overlay()
        game = self.launch()
        overlay.next("launches")
        time.sleep(0.3)
        return overlay, game

    def test_the_library_has_the_button_until_a_game_with_the_bar_runs_and_after(self):
        self.cover()
        self.press(self.physical)
        self.assertTrue(self.came_forward(), "without an overlay")
        overlay, game = self.playing()
        for _ in range(5):
            self.cover()
            self.press(self.physical)
            self.assertEqual(overlay.toggles(), ["controller"])
            self.assertFalse(self.came_forward(), "both acted")
        game.close()
        time.sleep(0.5)
        self.press(self.physical)
        self.assertTrue(self.came_forward(), "after the game")
        self.assertEqual(overlay.toggles(), [])
        # The overlay is killed in the middle of a game.
        self.cover()
        self.launch()
        overlay.next("launches")
        time.sleep(0.3)
        overlay.process.kill()
        overlay.process.wait()
        time.sleep(0.3)
        self.press(self.physical)
        self.assertTrue(self.came_forward(), "after the overlay died")

    def test_one_action_with_the_library_in_front(self):
        overlay, _ = self.playing()
        self.xdotool("windowactivate", "--sync", self.library)
        self.press(self.physical)
        self.assertEqual(overlay.toggles(), ["controller"])

    def test_every_pad_opens_it_and_steams_copy_does_not_count(self):
        # A DualSense as the kernel's own driver has it: its triggers are
        # buttons too, and SDL goes by their order.
        second = self.pad(0x054C, 0x0CE6, "Second test pad", (0x138, 0x139), 0x8111)
        copy = self.pad(0x28DE, 0x11FF, "Microsoft X-Box 360 pad 0")
        overlay = self.overlay()
        while overlay.next("pads")["count"] != 3:
            pass
        self.launch()
        overlay.next("launches")
        time.sleep(0.3)
        self.cover()
        for name, pad in (("first", self.physical), ("second", second), ("copy", copy)):
            self.press(pad)
            self.assertEqual(overlay.toggles(), ["controller"], name)
        for _ in range(5):
            self.press(self.physical, copy, apart=0.03)
            self.assertEqual(overlay.toggles(), ["controller"])
        # A tap so short that the copy comes only after it.
        self.press(self.physical, held=0.03)
        self.press(copy, held=0.03)
        self.assertEqual(overlay.toggles(), ["controller"])
        self.assertFalse(self.came_forward())

    def test_a_press_held_while_a_game_starts_is_not_two(self):
        overlay = self.overlay()
        self.cover()
        self.physical.set(guide=1)
        time.sleep(0.2)
        self.launch()
        overlay.next("launches")
        time.sleep(0.5)
        self.physical.set(guide=0)
        self.assertEqual(overlay.toggles(), [])
        self.assertTrue(self.came_forward(), "it was the Library's when pressed")

    def test_the_other_combination_leaves_the_xbox_button_to_the_library(self):
        self.settings.write_text('[in-game-bar]\nenabled = true\nbutton = "view+menu"\n')
        overlay, _ = self.playing()
        self.cover()
        self.press(self.physical, view=1)
        self.press(self.physical, menu=1)
        self.assertEqual(overlay.toggles(), [])
        self.press(self.physical, view=1, menu=1)
        self.assertEqual(overlay.toggles(), ["controller"])
        self.assertFalse(self.came_forward())
        self.press(self.physical)
        self.assertEqual(overlay.toggles(), [])
        self.assertTrue(self.came_forward())


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--gui", default="target/debug/ferestre-gui")
    args, rest = parser.parse_known_args()
    if not os.path.exists("/.dockerenv") or os.getuid() != 0:
        sys.exit("run this only as root in a container of its own; see docs/TESTING.md")
    Pads.gui = str(Path(args.gui).resolve())
    trigger.unittest.main(argv=[sys.argv[0], *rest], defaultTest="Pads")


if __name__ == "__main__":
    main()
