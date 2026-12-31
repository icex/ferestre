#!/usr/bin/env python3
"""Xbox cloud saves through the real window and the real `ferestre run`.

The client is a script with a cloud in a file (tests/cloud_saves_fixture.py),
and the game too. Checked are the switch, which is off at first; the line on the
game's page while a sync goes on and after it; every question, answered with the
mouse, the keyboard and, with --controller, a controller; that no answer is the
one that Enter gives, and that Escape and B start and change nothing.

    tests/gui_cloud_saves.py [--binary target/debug/ferestre-gui] [--controller] [--shots DIR]

Without --controller nothing of the X pointer is used. --shots keeps pictures of
each question, to be looked at.
"""
import argparse
import ctypes
import ctypes.util
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import time
import zlib

import cloud_saves_fixture as fixture
import gui_smoke as s
from controller_driver import Driver, focus, start_window_manager
from gui_controller import SDL

PRODUCT, SLUG = "9TESTSAVES00", "cloud-saves-fixture"
NAME = "A Game & Its <Saves>: The Definitive Anniversary Edition"
ESCAPE, ENTER = 0xff1b, 0xff0d
ONE = {"slot1": {"data": b"from the console"}}
TWO = {"slot1": {"data": b"saved on this PC"}}
THREE = {"slot1": {"data": b"played on the console again"}}
SWITCH = "Sync saves with Xbox (experimental)"
CHOOSE = "Which save do you want to use?"
OWNER = "Use the saves on this PC for Player Fixture?"
ELSEWHERE = f"{NAME} is open on another device"
NO_LOCAL = "Your save could not be downloaded"
DAMAGED = "The save on this PC is damaged"


def picture(path):
    """The whole of this test's own X screen, as a PNG."""
    lib = ctypes.CDLL(ctypes.util.find_library("X11"))
    ptr, ulong, integer = ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int
    lib.XOpenDisplay.restype = lib.XGetImage.restype = ptr
    lib.XDefaultRootWindow.restype = lib.XGetPixel.restype = ulong
    lib.XDefaultRootWindow.argtypes = lib.XCloseDisplay.argtypes = lib.XDestroyImage.argtypes = [ptr]
    lib.XGetImage.argtypes = [ptr, ulong, integer, integer, ctypes.c_uint, ctypes.c_uint, ulong, integer]
    lib.XDisplayWidth.argtypes = lib.XDisplayHeight.argtypes = [ptr, integer]

    class Image(ctypes.Structure):
        _fields_ = [("width", integer), ("height", integer), ("xoffset", integer), ("format", integer),
                    ("data", ptr), ("byte_order", integer), ("unit", integer), ("bit_order", integer),
                    ("pad", integer), ("depth", integer), ("bytes_per_line", integer)]
    display = lib.XOpenDisplay(None)
    width, height = lib.XDisplayWidth(display, 0), lib.XDisplayHeight(display, 0)
    image = lib.XGetImage(display, lib.XDefaultRootWindow(display), 0, 0, width, height, ulong(-1).value, 2)
    info = ctypes.cast(image, ctypes.POINTER(Image)).contents
    data = ctypes.string_at(info.data, info.bytes_per_line * height)
    lib.XDestroyImage(image)
    lib.XCloseDisplay(display)
    rows = bytearray()
    for y in range(height):
        line = data[y * info.bytes_per_line:][:width * 4]
        rgb = bytearray(width * 3)
        rgb[0::3], rgb[1::3], rgb[2::3] = line[2::4], line[1::4], line[0::4]
        rows += b"\0" + rgb

    def chunk(kind, content):
        return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", zlib.crc32(kind + content))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
                     + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b""))


class Window:
    def __init__(self, home, options):
        self.home, self.options = home, options
        env = fixture.make_home(home, PRODUCT, NAME, SLUG)
        fixture.write(home / f"cache/ferestre/catalog/{PRODUCT}.json", json.dumps({
            "schema": 1, "market": "US", "language": "en-us", "product": {
                "product_id": PRODUCT, "name": NAME, "has_packages": True, "has_pc_package": True,
                "package_format": "MSIXVC"}}))
        fixture.write(home / "config/gtk-4.0/settings.ini", "[Settings]\ngtk-enable-animations=0\n")
        (home / "bin").mkdir(exist_ok=True)
        shutil.copy2(options.binary, home / "bin/ferestre-gui")
        (home / "bin/ferestre").symlink_to(Path(options.binary).resolve().with_name("ferestre"))
        env.update(GTK_A11Y="atspi", FERESTRE_APPLICATION_ID="io.github.icex.ferestre.CloudSavesTest")
        if options.controller:
            fixture.write(home / "sdl.c", SDL)
            (home / "lib").mkdir()
            subprocess.run(["cc", "-shared", "-fPIC", home / "sdl.c", "-o", home / "lib/libSDL2-2.0.so.0"], check=True)
            self.pad()
            env.update(LD_LIBRARY_PATH=str(home / "lib"), FERESTRE_TEST_PAD_FILE=str(home / "pad"))
        self.cloud = fixture.Cloud(home)
        self.windows = s.Windows(str(home))
        self.process = self.windows.start([home / "bin/ferestre-gui"], env, "window", stdout=None)
        self.app = s.find_app(self.process.pid, time.monotonic() + s.TIMEOUT)
        self.frame = self.wait(lambda r: next(iter(s.find_all(r, role="frame", name="Ferestre")), None), "the window")
        self.wait(lambda r: s.find_all(r, role="button", name="Show navigation")
                  or s.find_all(r, role="button", name_contains="Store Fixture"), "the first page")
        self.driver = Driver(self.app, self.pad, 1) if options.controller else None

    def pad(self, buttons=0, kind=1):
        (self.home / "pad-next").write_bytes(struct.pack("<Hhhhh2xii", buttons, 0, 0, 0, 0, kind, 1))
        (self.home / "pad-next").replace(self.home / "pad")

    def wait(self, check, what, root=None):
        return s.wait_for(root or self.app, check, what, time.monotonic() + s.TIMEOUT)

    def key(self, keysym):
        s.Atspi.generate_keyboard_event(keysym, None, s.Atspi.KeySynthType.SYM)
        time.sleep(.2)

    def shot(self, name):
        if self.options.shots:
            time.sleep(.6)
            picture(Path(self.options.shots) / f"{name}.png")

    # What the game and the cloud do.

    def play(self, saves=None, **more):
        if saves is not None:
            more["saves"] = fixture.packed(saves)
        fixture.write(self.home / "play.json", json.dumps(more))

    def trouble(self, command, **what):
        path = self.home / f"saves-{command}.json"
        fixture.write(path, json.dumps(what)) if what else path.unlink(missing_ok=True)

    def here(self):
        made = [pfx.parent for pfx in (self.home / "games").rglob("pfx")]
        return fixture.saves_here(made[0]) if made else {}

    def files(self):
        """The save files as they are, even damaged ones."""
        return {str(path): path.read_bytes() for path in self.home.glob("games/**/wgs/**/*") if path.is_file()}

    def runs(self):
        return len(fixture.client_calls(self.home, "run"))

    def in_cloud(self, saves):
        for name, parts in saves.items():
            self.cloud.store(name, parts)

    def both_have(self, saves, why):
        self.wait(lambda _: self.here() == self.cloud.saves() == saves, why)

    # What the player does.

    def go(self, page):
        # In a narrow window the sidebar is a page of its own.
        if not s.find_all(self.frame, role="button", name="Settings"):
            s.click_named(self.frame, "Show navigation")
            self.wait(lambda r: s.find_all(r, role="button", name="Settings"), "the navigation")
        s.select_in_list(self.frame, page)

    def launch(self):
        if not s.row_button(self.frame, NAME, "Play"):
            self.go("Installed")
        button = self.wait(lambda r: s.row_button(r, NAME, "Play"), "Play", self.frame)
        s.click(button)

    def plays(self, runs, why):
        self.wait(lambda _: self.runs() == runs, why)
        self.wait(lambda r: s.row_button(r, NAME, "Play"), "the game to be over", self.frame)

    def question(self, heading, *answers):
        """The question is there, with these answers, and none is likelier."""
        self.wait(lambda r: s.find_all(r, name=heading), heading)
        # The one before may still be going away.
        self.wait(lambda r: {n.get_name() for n in s.find_all(r, role="button")} >= {"Cancel", *answers},
                  f"the answers to “{heading}”")
        time.sleep(.4)
        there = focus(self.app)
        name = there.get_name() if there else None
        s.check(name not in answers, f"“{heading}” gives no answer by itself (focus: {name})", self.app)

    def is_gone(self, heading):
        self.wait(lambda r: not s.find_all(r, name=heading), f"“{heading}” to go")

    def answer(self, name):
        if self.driver:
            self.driver.seek(name)
            self.shot("controller")
            self.driver.pulse(0)
        else:
            s.click_named(self.app, name)

    def cancel(self, heading, runs):
        """Escape, B or the button: nothing starts and nothing changes."""
        before = (self.files(), self.cloud.saves())
        if self.driver:
            self.driver.pulse(1)
        else:
            self.key(ESCAPE)
        self.is_gone(heading)
        time.sleep(1)
        s.check(self.runs() == runs and (self.files(), self.cloud.saves()) == before,
                f"“{heading}” cancelled: nothing is started or changed", self.app)

    def says(self, text):
        return self.wait(lambda r: next((t for t in s.texts(r) if text in t), None), f"“{text}”")

    def open_page(self):
        s.row_action(self.app, self.frame, "Game details", NAME)
        self.wait(lambda r: s.find_all(r, role="button", name="Open Store page"), "the game's page")

    def close_page(self):
        self.key(ESCAPE)
        self.wait(lambda r: not s.find_all(r, role="button", name="Open Store page"), "the page to close")

    def switch(self):
        # The row and the switch in it have the same name; only the switch has an
        # action.
        node = self.wait(lambda r: next((n for role in ("switch", "toggle button", "check box")
                                         for n in s.find_all(r, role=role, name_contains=SWITCH)), None), SWITCH)
        return node, node.get_state_set().contains(s.Atspi.StateType.CHECKED)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/ferestre-gui")
    parser.add_argument("--controller", action="store_true")
    parser.add_argument("--shots")
    options = parser.parse_args()
    s.Atspi.init()
    home = Path(tempfile.mkdtemp(prefix="fsaves-", dir="/var/tmp"))
    window = None
    wm = start_window_manager()
    problems = []
    try:
        s.check_panic_detection(str(home))
        window = Window(home, options)
        questions(window, home)
        if not options.controller:
            pages(window, home)
        s.click_named(window.frame, "Close")
        s.check(window.process.wait(timeout=10) == 0, "the window closes")
        print("all cloud save checks passed")
    except BaseException:
        if options.shots:
            picture(Path(options.shots) / "failed.png")
        for log in home.glob("state/ferestre/**/*launch*"):
            if log.is_file():
                print(log, log.read_text()[-3000:])
        raise
    finally:
        if window:
            fixture.write(home / "end-game", "")
            if window.process.poll() is None:
                window.process.terminate()
                window.process.wait(10)
            problems = window.windows.problems()
        if wm:
            wm.terminate()
        subprocess.run(["pkill", "-f", str(home / "client/xodus-service")], check=False)
        time.sleep(.5)
        shutil.rmtree(home, ignore_errors=True)
    if problems:
        raise s.Failure("; ".join(problems))


def questions(window, home):
    choices = home / "config/ferestre/cloud-saves.json"
    # Off at first, and then no launch says or asks anything.
    window.go("Runtime")
    node, on = window.switch()
    s.check(not on and not choices.exists(), "syncing is off until it is turned on", window.frame)
    window.says("Your saves are downloaded before a game starts and uploaded after it ends.")
    window.in_cloud(ONE)
    window.play(TWO)
    window.launch()
    window.plays(1, "the game with syncing off")
    s.check(not fixture.client_calls(home, "saves"), "with the switch off nothing is asked of the cloud")
    window.go("Runtime")
    node, _ = window.switch()
    s.click(node)
    window.wait(lambda _: choices.exists() and
                json.loads(choices.read_text())["players"][fixture.PLAYER]["mode"] == "sync", "the switch to be saved")
    if window.options.shots:
        for bar in s.find_all(window.frame, role="scroll bar"):
            value = bar.get_value_iface()
            if value and value.get_maximum_value() > 300:
                box = window.switch()[0].get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
                value.set_current_value(value.get_current_value() + box.y - 300)
        window.shot("switch")

    # Both sides have a save, and nothing was ever agreed on.
    window.play()
    window.launch()
    window.question(CHOOSE, "Use This PC", "Use Xbox Cloud")
    text = next(t for t in s.texts(window.app) if "Ferestre keeps a copy" in t)
    s.check(f"{NAME} was saved on this PC and somewhere else" in text and "This PC: today, " in text
            and "Xbox cloud: today, " in text, f"both saves are described: {text!r}")
    window.shot("choose")
    window.cancel(CHOOSE, 1)
    window.launch()
    window.question(CHOOSE, "Use This PC", "Use Xbox Cloud")
    window.driver.pulse(0) if window.driver else window.key(ENTER)
    time.sleep(1)
    s.check(window.here() == TWO and window.cloud.saves() == ONE and window.runs() == 1,
            "neither Enter nor A chooses a save")
    if s.find_all(window.app, name=CHOOSE):
        window.driver.pulse(1) if window.driver else window.key(ESCAPE)
    window.is_gone(CHOOSE)
    window.launch()
    window.question(CHOOSE, "Use This PC", "Use Xbox Cloud")
    window.answer("Use Xbox Cloud")
    window.plays(2, "the game with the cloud's save")
    s.check(fixture.unpacked(json.loads((home / "game-saw.json").read_text())) == ONE, "the game sees the chosen save")
    window.both_have(ONE, "both sides to have the cloud's save")

    # Again, and this PC's. No connection while it was played.
    window.trouble("list", code="network")
    window.play(TWO)
    window.launch()
    window.plays(3, "the game without a connection")
    window.says("Playing offline. Your save is uploaded later.")
    window.trouble("list")
    window.in_cloud(THREE)
    window.play()
    window.launch()
    window.question(CHOOSE, "Use This PC", "Use Xbox Cloud")
    window.answer("Use This PC")
    window.plays(4, "the game with this PC's save")
    window.both_have(TWO, "both sides to have this PC's save")

    # Another device has it open.
    window.trouble("list", code="locked")
    window.launch()
    window.question(ELSEWHERE, "Try Again", "Play Without Syncing")
    window.shot("elsewhere")
    window.cancel(ELSEWHERE, 4)
    window.launch()
    window.question(ELSEWHERE, "Try Again", "Play Without Syncing")
    window.answer("Try Again")
    time.sleep(1.5)
    window.question(ELSEWHERE, "Try Again", "Play Without Syncing")
    window.answer("Play Without Syncing")
    window.plays(5, "the game without syncing")
    window.trouble("list")

    # The save here is damaged.
    index = next(home.glob("games/**/wgs/*/containers.index"))
    index.write_bytes(index.read_bytes()[:-2])
    window.launch()
    window.question(DAMAGED, "Play Without Syncing", "Use Xbox Cloud")
    window.says("saved today, ")
    window.shot("damaged")
    window.cancel(DAMAGED, 5)
    window.launch()
    window.question(DAMAGED, "Play Without Syncing", "Use Xbox Cloud")
    window.answer("Use Xbox Cloud")
    window.plays(6, "the game with the cloud's save in place of the damaged one")
    window.both_have(TWO, "the damaged save to be replaced")

    # No save here, and no connection.
    for folder in list(home.glob("games/**/wgs")):
        shutil.rmtree(folder)
    window.trouble("list", code="network")
    window.launch()
    window.question(NO_LOCAL, "Try Again", "Play")
    window.shot("no-local")
    window.cancel(NO_LOCAL, 6)
    window.launch()
    window.question(NO_LOCAL, "Try Again", "Play")
    window.trouble("list")
    window.answer("Try Again")
    window.plays(7, "the game after a second try")
    window.both_have(TWO, "the save to be downloaded after all")

    # Saves from before, and none in the cloud.
    shutil.rmtree(home / "cloud")
    shutil.rmtree(home / "state/ferestre/cloud-saves")
    window.launch()
    window.question(OWNER, "Don't Sync", "Use")
    window.shot("owner")
    window.cancel(OWNER, 7)
    window.launch()
    window.question(OWNER, "Don't Sync", "Use")
    window.answer("Use")
    window.plays(8, "the game once its saves are the Player's")
    window.both_have(TWO, "the saves from before to be uploaded")


def pages(window, home):
    # The line on the game's page while the save comes, and playing without.
    window.in_cloud(THREE)
    fixture.write(home / "hold", "")
    window.trouble("fetch", progress=[12_000_000], total=40_000_000, hold="hold")
    window.launch()
    window.wait(lambda _: fixture.client_calls(home, "saves", "fetch"), "the download")
    window.open_page()
    window.says("Syncing saves… 12 MB of 40 MB")
    window.shot("syncing")
    s.click_named(window.app, "Play Without Syncing")
    window.plays(9, "the game without waiting for the cloud")
    (home / "hold").unlink()
    window.trouble("fetch")
    window.close_page()
    s.check(window.here() == TWO, "the save here stayed")
    window.launch()
    window.plays(10, "the next launch")
    window.both_have(THREE, "the download on the next launch")
    window.open_page()
    window.says("Saves synced today, ")
    window.shot("synced")
    window.close_page()

    # An upload that did not work can be done from the page.
    window.trouble("push", code="network")
    window.play(ONE)
    window.launch()
    window.plays(11, "a game whose upload fails")
    window.says("Your save is not in the Xbox cloud yet: there was no connection.")
    window.trouble("push")
    window.open_page()
    window.says("Not uploaded yet.")
    window.shot("waiting")
    s.click_named(window.app, "Upload Now")
    window.both_have(ONE, "the upload from the page")
    window.says("Saves synced today, ")
    window.close_page()

    # While it uploads the game is over, and Stop means the upload.
    window.trouble("push", until_closed=True)
    window.play(TWO)
    window.launch()
    window.wait(lambda _: (home / "saves-push-waits").exists(), "the upload")
    window.open_page()
    window.says("Uploading saves…")
    window.shot("uploading")
    s.click_named(window.app, f"Stop {NAME}")
    window.wait(lambda r: s.find_all(r, name="Stop uploading?"), "the question about the upload")
    window.shot("stop-uploading")
    s.click_named(window.app, "Stop Uploading")
    window.plays(12, "the game whose upload was stopped")
    window.trouble("push")
    window.in_cloud(THREE)

    # Two saves now: the page offers to choose, without starting the game.
    window.open_page()
    window.wait(lambda r: s.find_all(r, role="button", name="Upload Now"), "Upload Now")
    s.click_named(window.app, "Upload Now")
    window.question(CHOOSE, "Use This PC", "Use Xbox Cloud")
    window.key(ESCAPE)
    window.is_gone(CHOOSE)
    window.says("Choose a save the next time you play.")
    window.shot("needs-an-answer")
    s.click_named(window.app, "Choose Now")
    window.question(CHOOSE, "Use This PC", "Use Xbox Cloud")
    s.click_named(window.app, "Use This PC")
    window.both_have(TWO, "the choice from the page")
    s.check(window.runs() == 12, "choosing on the page starts no game")
    window.close_page()

    # One game can be left out.
    s.row_action(window.app, window.frame, "Stop syncing saves", NAME)
    window.wait(lambda _: json.loads((home / "config/ferestre/cloud-saves.json").read_text())
                ["players"][fixture.PLAYER]["games_off"] == [PRODUCT], "the game to be left out")
    calls = len(fixture.client_calls(home, "saves"))
    window.launch()
    window.plays(13, "a game that is left out")
    s.check(len(fixture.client_calls(home, "saves")) == calls, "a game that is left out asks nothing of the cloud")
    window.open_page()
    time.sleep(1)
    s.check(not any("Saves synced" in t for t in s.texts(window.app)), "and its page says nothing about saves")
    window.close_page()


if __name__ == "__main__":
    main()
