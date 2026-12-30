#!/usr/bin/env python3
"""Trailers on a game's page, through the real window and a made-up Store.

Nothing leaves this computer (fake_store.py). Needs a debug build, and
GStreamer with its good plugins and H.264 (Ubuntu: gstreamer1.0-plugins-good and
gstreamer1.0-libav); `--unable` tests a system without and needs neither, and
`--broken` one whose decoders are there and do not work.

    tests/gui_trailers.py [--binary target/debug/ferestre-gui] [--unable | --broken | --controller] [--pictures DIR]
"""
import argparse
import os
from pathlib import Path
import signal
import struct
import subprocess
import tempfile
import time

import gui_friends as friends
from fake_store import Store
import gui_memory
import gui_smoke as s
from controller_driver import start_window_manager
from gui_controller import SDL, TAP

GAME, PLAIN = "Test Game 00", "Test Game 01"
FIRST, SECOND = "The <b>first</b> & best", "Second"
ESCAPE, TAB = friends.ESCAPE, 0xFF09
NEEDS = "sudo apt install gstreamer1.0-plugins-good gstreamer1.0-libav"
UBUNTU = 'ID=ubuntu\nID_LIKE=debian\n'
SLIDER = {"role": "slider", "name": "Position in the trailer"}
# FFmpeg's decoder is there, and does not start.
BROKEN = """#include <dlfcn.h>
#include <string.h>
extern const char *g_type_name_from_instance(void *);
int gst_element_set_state(void *element, int state) {
    int (*real)(void *, int) = dlsym(dlopen("libgstreamer-1.0.so.0", RTLD_LAZY), "gst_element_set_state");
    return state > 1 && strstr(g_type_name_from_instance(element), "avdec_h264") ? 0 : real(element, state);
}
"""


class Page:
    def __init__(self, window, store, pictures):
        self.window, self.store, self.pictures = window, store, pictures
        self.app = window.app

    def on_screen(self, **which):
        return [n for n in s.find_all(self.app, **which)
                if n.get_state_set().contains(s.Atspi.StateType.SHOWING)]

    def button(self, name):
        return self.window.wait(lambda r: next((n for n in self.on_screen(role="button", name=name)
                                                if n.get_state_set().contains(s.Atspi.StateType.SENSITIVE)), None),
                                f"the button “{name}”")

    def click(self, name):
        s.click(self.button(name))

    def tab(self, name):
        s.click(self.window.wait(lambda r: next(iter(self.on_screen(role="page tab", name=name)), None), f"the tab “{name}”"))

    def open(self, game=GAME):
        s.click_named(self.window.frame, f"More actions for {game}")
        s.click_named(self.app, "Game details")
        self.window.wait(lambda r: any("All about" in (n.get_name() or "") for n in self.on_screen(role="label")),
                         f"the page of {game}")

    def close(self):
        self.window.key(ESCAPE)
        self.window.wait(lambda r: not self.on_screen(role="button", name="Open Store page"), "the page to close")

    def players(self):
        """The processes that play a trailer, not one that only looks."""
        found = []
        for path in Path("/proc").glob("[0-9]*/cmdline"):
            try:
                words = path.read_bytes().split(b"\0")
                parent = int(path.with_name("stat").read_text().rsplit(")", 1)[1].split()[1])
            except (OSError, IndexError):
                continue
            if b"--trailer-player" in words and b"check" not in words and parent == self.window.process.pid:
                found.append(int(path.parent.name))
        return found

    def silent(self, what):
        by = time.monotonic() + 5
        while self.players():
            if time.monotonic() > by:
                raise s.Failure(f"the player stays: {what}")
            time.sleep(0.05)

    def at(self):
        """Where the trailer is, in seconds."""
        slider = next(iter(self.on_screen(**SLIDER)), None)
        return slider.get_value_iface().get_current_value() / 1000 if slider else -1

    def plays(self, beyond=0.3):
        self.window.wait(lambda r: self.at() > beyond, f"it plays beyond {beyond} s")

    def place(self, node):
        """Where this is in the window: x, y, width and height."""
        box = node.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
        return box.x, box.y, box.width, box.height

    def says(self, words):
        self.window.wait(lambda r: any(words in (n.get_name() or "") for n in self.on_screen(role="label")), f"“{words}”")

    def point(self, node, *then):
        """The pointer goes to the middle of this, and does what `xdotool` calls that."""
        x, y = s.window_origin(self.window.process.pid)
        left, top, width, height = self.place(node)
        subprocess.run(["xdotool", "mousemove", str(x + left + width // 2), str(y + top + height // 2), *then], check=True)

    def picture(self, name):
        if self.pictures:
            time.sleep(0.6)
            subprocess.run(["import", "-window", "root", self.pictures / f"{name}.png"], check=True)


def check_playing(page):
    store, window = page.store, page.window
    page.open()
    play = page.button(f"Play trailer: {FIRST}")
    page.picture("before")
    time.sleep(1)
    s.check(not store.parts() and not page.players(), "nothing of a trailer is fetched before Play is pressed")
    s.click(play)
    page.plays()
    window.wait(lambda r: page.on_screen(role="button", name="Pause"), "the controls")
    page.picture("playing")
    s.check(not any("stream2" in part for part in store.parts()), "a size that the page has no use for is not asked for")
    s.check(any("stream1" in part for part in store.parts()), "the size for the page is")

    page.click("Pause")
    page.button("Play")
    time.sleep(0.5)
    stays = page.at()
    time.sleep(1)
    s.check(abs(page.at() - stays) < 0.1, "a pause holds it")
    page.click("Forward 10 seconds")
    window.wait(lambda r: abs(page.at() - stays - 10) < 0.3, "it goes ahead 10 seconds")
    time.sleep(1.5)
    s.check(abs(page.at() - stays - 10) < 0.3, "and stays there")
    page.click("Back 10 seconds")
    window.wait(lambda r: abs(page.at() - stays) < 0.3, "it goes back")
    slider = page.on_screen(role="slider", name="Position in the trailer")[0]
    slider.get_value_iface().set_current_value(5_000)
    window.wait(lambda r: abs(page.at() - 5) < 0.3, "it goes where the slider is")
    page.picture("paused")
    page.click("Play")
    page.plays(5.3)
    page.click("Mute")
    page.click("Unmute")

    # A pause also where another control has the focus.
    window.on("Pause")
    for _ in range(3):
        window.key(TAB)
    window.on(SLIDER["name"])
    for then in ("Play", "Pause"):
        window.key(0x20)
        page.button(then)
    window.key(TAB)
    window.on("Mute")
    window.key(0x20)
    page.button("Play")
    s.check(page.on_screen(role="button", name="Mute"), "it is a pause, and not what has the focus")
    window.key(0x20)
    page.button("Pause")

    there = page.place(page.button("Full view"))
    page.click("Full view")
    full = window.wait(lambda r: next((n for n in page.on_screen(role="frame", name=FIRST)), None), "the full view")
    s.check(len(page.players()) == 1, "it is the same trailer")
    before = page.at()
    page.plays(before + 0.3)
    page.picture("full-view")
    s.check(s.find_all(full, role="button", name="Leave full view"), "it has its controls")
    window.key(ESCAPE)
    window.wait(lambda r: not page.on_screen(role="frame", name=FIRST), "the full view to close")
    s.check(page.on_screen(role="button", name="Open Store page"), "the page is still there")
    before = page.at()
    page.plays(before + 0.3)

    def stayed(name):
        window.on(name)
        time.sleep(0.5)
        now = page.place(page.button("Full view" if name == "Full view" else "Next picture"))
        s.check(now == (there if name == "Full view" else following), f"the page has not moved: {now}")
    # A slow computer is at the end of the clip otherwise.
    page.on_screen(**SLIDER)[0].get_value_iface().set_current_value(5_000)
    following = page.place(page.button("Next picture"))
    stayed("Full view")
    page.click("Full view")
    page.click("Leave full view")
    stayed("Full view")
    page.click("Full view")
    page.button("Leave full view")
    page.on_screen(**SLIDER)[0].get_value_iface().set_current_value(118_500)
    page.button(f"Play trailer: {FIRST}")
    stayed(f"Play trailer: {FIRST}")
    page.click(f"Play trailer: {FIRST}")
    page.plays()
    page.click("Full view")
    page.button("Leave full view")
    os.kill(page.players()[0], signal.SIGKILL)
    page.button("Try again")
    stayed("Try again")
    page.click("Try again")
    page.plays()
    print("ok   play, pause, seek, mute, full view", flush=True)

    # The wheel is the page's, also over the slider, and what is hidden is not there.
    for hidden in (False, True):
        slider = page.on_screen(**SLIDER)[0]
        page.point(slider)
        # It plays on meanwhile, for as long as this machine takes.
        since, before, top = time.monotonic(), page.at(), page.place(slider)[1]

        def moved():
            now = page.at()
            by, passed = now - before, time.monotonic() - since
            return -0.1 <= by < passed + 1, f"from {before} to {now} in {passed:.1f} seconds"

        if hidden:
            time.sleep(4)
            page.point(slider, "click", "1")
            page.button("Play")
            is_it, how = moved()
            s.check(is_it, f"a click on hidden controls does not go to the slider: {how}")
            window.key(0x20)
            page.button("Pause")
            time.sleep(4)
            since, before = time.monotonic(), page.at()
        page.point(slider, "click", "5", "click", "5")
        time.sleep(0.7)
        is_it, how = moved()
        s.check(is_it, f"the wheel leaves the trailer alone: {how}")
        s.check(page.place(slider)[1] < top - 20, "and scrolls the page")
        subprocess.run(["xdotool", "click", "4", "click", "4"], check=True)
        window.wait(lambda r: page.place(slider)[1] == top, "the page to be back")
    print("ok   the wheel, and hidden controls", flush=True)

    page.click("Next picture")
    page.silent("another picture is shown")
    second = page.button(f"Play trailer: {SECOND}")
    s.check(not page.on_screen(role="button", name=f"Play trailer: {FIRST}")[0].get_state_set().contains(
        s.Atspi.StateType.SENSITIVE), "the trailer that is not shown cannot be reached")
    s.click(second)
    page.plays()
    page.tab("Package")
    page.silent("another tab is shown")
    page.tab("Overview")
    s.click(page.button(f"Play trailer: {SECOND}"))
    page.plays()
    page.close()
    page.silent("the page is closed")
    print("ok   it ends with its picture, its tab and its page", flush=True)

    page.open()
    page.click(f"Play trailer: {FIRST}")
    page.plays()
    page.on_screen(**SLIDER)[0].get_value_iface().set_current_value(118_500)
    page.button(f"Play trailer: {FIRST}")
    page.silent("its end")
    page.click(f"Play trailer: {FIRST}")
    page.plays()
    os.kill(page.players()[0], signal.SIGKILL)
    page.says("could not be played")
    s.check(window.process.poll() is None, "a player that crashes leaves the window alone")
    page.close()
    page.open()
    page.click(f"Play trailer: {FIRST}")
    page.plays()
    title = subprocess.run(["xdotool", "search", "--pid", str(window.process.pid), "--name", "^Ferestre$"],
                           capture_output=True, text=True).stdout.split()
    s.check(title, "the window is found")
    subprocess.run(["xdotool", "windowminimize", title[-1]], check=True)
    page.silent("the window is hidden")
    subprocess.run(["xdotool", "windowmap", title[-1], "windowactivate", title[-1]], check=True)
    page.click(f"Play trailer: {FIRST}")
    page.plays()
    subprocess.run([window.fixture.binary, "--play", "9NBLGGH2JHXJ"], env=window.fixture.env(**page.extra), timeout=20)
    window.wait(lambda r: (window.fixture.home / "started").exists(), "the game to start")
    page.silent("a game starts")
    print("ok   it ends with itself, a hidden window and a game", flush=True)


def check_trouble(page):
    window, store = page.window, page.store
    store.gone = True
    page.open()
    page.click(f"Play trailer: {FIRST}")
    page.button("Try again")
    page.picture("offline")
    page.says("could not be loaded")
    page.silent("a failure")
    store.gone = False
    page.click("Try again")
    page.plays()
    page.click("Next picture")
    page.silent("another picture")
    store.delay = 14
    page.click(f"Play trailer: {SECOND}")
    page.says("slow to load")
    page.picture("slow")
    page.window.fixture.opened()
    page.close()
    page.silent("the page is closed while it loads")
    store.delay = 0
    other = Store()
    store.elsewhere = other.address
    page.open()
    page.click(f"Play trailer: {FIRST}")
    page.button("Try again")
    s.check(not other.asked, f"no other server is asked: {other.asked}")
    store.elsewhere = None
    other.close()
    page.close()
    print("ok   a trailer that is gone, a slow one, and one that points elsewhere", flush=True)


def check_none(page):
    page.open(PLAIN)
    page.button("Next picture")
    time.sleep(1)
    names = [n.get_name() or "" for n in page.on_screen()]
    s.check(not any("railer" in name for name in names), "a game without trailers has no word of them")
    page.picture("no-trailer")
    page.close()
    print("ok   a game without trailers", flush=True)


def check_unable(page):
    window = page.window
    page.open()
    page.button(f"Watch on the Store page: {FIRST}")
    page.says(NEEDS)
    page.says("Opens in your browser")
    page.picture("unable")
    page.click(f"Watch on the Store page: {FIRST}")
    window.wait(lambda r: any(line.endswith("/detail/9ZZMEMORY000") for line in window.fixture.opened()),
                "the Store page in the browser")
    s.check(not page.store.parts() and not page.players(), "nothing of the trailer is fetched")
    page.close()
    print("ok   a system that cannot play them", flush=True)


def check_broken(page):
    page.open()
    page.click(f"Play trailer: {FIRST}")
    started = time.monotonic()
    page.says("no working decoder")
    s.check(time.monotonic() - started < 10, "it does not wait for long")
    page.says(NEEDS)
    s.check(not page.on_screen(role="button", name="Try again"), "again would not help")
    page.picture("broken")
    page.silent("a failure")
    page.click("Next picture")
    page.button(f"Watch on the Store page: {SECOND}")
    page.close()
    print("ok   a system whose decoder does not work", flush=True)


def check_controller(page):
    A, B, up, down, left, right = 0, 1, 11, 12, 13, 14
    window, home = page.window, page.window.fixture.home

    def press(bit, name=None):
        (home / "pad-next").write_bytes(struct.pack("<Hhhhh2xii", 1 << bit | TAP, 0, 0, 0, 0, 2, 1))
        (home / "pad-next").replace(home / "pad")
        time.sleep(0.23)
        if name:
            window.on(name)

    page.open()
    page.button(f"Play trailer: {FIRST}")
    window.wait(lambda r: window.focused(), "the controller's focus")
    for _ in range(8):
        if window.focused() == f"Play trailer: {FIRST}":
            break
        press(up if window.focused() not in ("Previous picture", "Next picture") else
              right if window.focused() == "Previous picture" else left)
    window.on(f"Play trailer: {FIRST}")
    press(A, "Pause")
    page.plays()
    press(A, "Play")
    press(right, "Back 10 seconds")
    press(right, "Forward 10 seconds")
    stays = page.at()
    press(A)
    window.wait(lambda r: abs(page.at() - stays - 10) < 0.3, "it goes ahead")
    press(right, "Mute")
    press(A, "Unmute")
    press(right, "Full view")
    there = page.place(page.button("Full view"))
    # With the button it was entered with, and with B.
    for leave in (A, B):
        press(A)
        window.wait(lambda r: page.on_screen(role="frame", name=FIRST), "the full view")
        page.button("Leave full view")
        time.sleep(1)
        page.picture("controller-full-view")
        press(leave)
        window.wait(lambda r: not page.on_screen(role="frame", name=FIRST), "the full view to close")
        window.on("Full view")
        time.sleep(0.5)
        s.check(page.place(page.button("Full view")) == there, "the page has not moved")
    s.check(len(page.players()) == 1, "it is still there")
    press(up)
    press(B)
    page.silent("the page is closed")
    print("ok   a controller", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--binary", default=str(gui_memory.REPO / "target/debug/ferestre-gui"))
    parser.add_argument("--unable", action="store_true", help="a system that cannot play a trailer")
    parser.add_argument("--broken", action="store_true", help="a system whose decoders do not work")
    parser.add_argument("--controller", action="store_true", help="with a controller only")
    parser.add_argument("--pictures", type=Path, help="keep pictures of the display here")
    args = parser.parse_args()
    s.Atspi.init()
    manager = start_window_manager()
    store = Store()
    store.product("9ZZMEMORY000", GAME, [FIRST, SECOND])
    store.product("9ZZMEMORY001", PLAIN)
    with tempfile.TemporaryDirectory(prefix="ferestre-trailers-", dir="/var/tmp") as home:
        home = Path(home)
        f = gui_memory.fixture(home, Path(args.binary).resolve())
        friends.write(home / "bin/ferestre", f'#!/bin/sh\n[ "$1" = run ] && touch "{home}/started" && sleep 4\nexit 0\n',
                      True)
        f.browser()
        friends.write(home / "os-release", UBUNTU)
        extra = store.env(home) | {"FERESTRE_OS_RELEASE": str(home / "os-release")}
        checks = [check_none, check_playing, check_trouble]
        if args.unable:
            extra |= {"GST_PLUGIN_SYSTEM_PATH": str(home / "none"), "GST_PLUGIN_PATH": ""}
            checks = [check_unable]
        elif args.broken:
            friends.write(home / "broken.c", BROKEN)
            subprocess.run(["cc", "-shared", "-fPIC", home / "broken.c", "-o", home / "broken.so"], check=True)
            others = ("openh264dec", "vah264dec", "vah264lpdec", "vaapih264dec", "nvh264dec", "nvh264sldec", "v4l2h264dec")
            extra |= {"LD_PRELOAD": str(home / "broken.so"),
                      "GST_PLUGIN_FEATURE_RANK": ",".join(f"{other}:NONE" for other in others)}
            checks = [check_broken]
        elif args.controller:
            friends.write(home / "sdl.c", SDL)
            (home / "lib").mkdir()
            subprocess.run(["cc", "-shared", "-fPIC", home / "sdl.c", "-o", home / "lib/libSDL2-2.0.so.0"], check=True)
            (home / "pad").write_bytes(struct.pack("<Hhhhh2xii", 0, 0, 0, 0, 0, 2, 1))
            extra |= {"LD_LIBRARY_PATH": str(home / "lib"), "FERESTRE_TEST_PAD_FILE": str(home / "pad")}
            checks = [check_controller]
        try:
            for check in checks:
                store.asked.clear()
                window = f.start(**extra)
                page = Page(window, store, args.pictures)
                page.extra = extra
                try:
                    for show in window.nodes(role="button", name="Show navigation"):
                        s.click(show)
                        window.wait(lambda r: window.nodes(role="list item", name="Friends"), "the navigation")
                    s.select_in_list(window.frame, "My Library")
                    check(page)
                except BaseException:
                    if args.pictures:
                        page.picture(f"failed-{check.__name__}")
                    s.dump(window.app, check.__name__)
                    raise
                finally:
                    window.close()
            log = (home / "gui.log").read_text()
            s.check("panicked at" not in log and "CRITICAL" not in log, f"nothing goes wrong unseen: {log[-2000:]}")
        except BaseException:
            print((home / "gui.log").read_text()[-3000:])
            raise
        finally:
            store.close()
            if manager:
                manager.terminate()
    print("PASS")


if __name__ == "__main__":
    main()
