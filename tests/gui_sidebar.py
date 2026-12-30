#!/usr/bin/env python3
"""The arrow above Settings that folds the sidebar to a rail of icons and back.

It is the same setting as the switch in Settings, stays under the pointer and
keeps the focus, and is kept for the next start. On the way every entry stays at
its height, pressing again turns it round, and with the desktop's animations off
there is no way: the sidebar is there at once.

    tests/gui_sidebar.py [--binary target/debug/ferestre-gui] [--narrow]
"""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time

import gui_smoke as s
from controller_driver import Driver, focus, start_window_manager
from gui_launch import prepare, write

COLLAPSE, EXPAND = "Collapse the sidebar", "Expand the sidebar"
RAIL = 64
SPACE, TAB = 0x20, 0xFF09
ENTRIES = ("Home", "Game Pass", "My Library", "Friends", "Launch Game 0", "Settings")


def width_of(node):
    """None if the window is too busy to say."""
    try:
        return node.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW).width
    except s.GLib.GError:
        return None


class Window:
    def __init__(self, home, env):
        self.home = home
        with (home / "gui.log").open("ab") as log:
            self.process = subprocess.Popen([home / "bin/ferestre-gui"], env=env, stdout=log, stderr=log)
        self.app = s.find_app(self.process.pid, time.monotonic() + s.TIMEOUT)
        self.frame = self.wait(lambda r: next(iter(s.find_all(r, role="frame")), None), "the window")

    def wait(self, check, what):
        return s.wait_for(self.app, check, what, time.monotonic() + s.TIMEOUT)

    def shown(self, name, role=None):
        return next((n for n in s.find_all(self.app, role=role, name=name)
                     if n.get_state_set().contains(s.Atspi.StateType.SHOWING)), None)

    def box(self, name, role=None):
        node = self.wait(lambda r: self.shown(name, role), name)
        return node.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)

    def list(self):
        return self.wait(lambda r: self.shown("Home", "list item"), "the sidebar").get_parent()

    def width(self):
        return width_of(self.list())

    def toggle(self, name):
        return self.wait(lambda r: self.shown(name, "button"), name)

    def switched(self):
        node = self.wait(lambda r: next((n for n in s.find_all(r, name="Compact sidebar")
                                         if n.get_state_set().contains(s.Atspi.StateType.CHECKABLE)
                                         or n.get_role_name() in ("switch", "toggle button", "check box")), None),
                         "the switch in Settings")
        return node.get_state_set().contains(s.Atspi.StateType.CHECKED)

    def heights(self):
        """The middle of every entry, from the top."""
        return {name: (box := self.box(name, "list item" if name in ENTRIES[:4] else "button")).y + box.height / 2
                for name in ENTRIES}

    def rest(self, width):
        self.wait(lambda r: self.width() == width, f"a sidebar of {width} px")

    def way(self, name, end):
        """Press this. Every width it is seen at until it is at `end`."""
        # Found first: looking for it can take longer than the way.
        there = self.list()
        s.click_named(self.app, name)
        seen, deadline = [], time.monotonic() + s.TIMEOUT
        while not seen or seen[-1] != end:
            if time.monotonic() > deadline:
                raise s.Failure(f"the sidebar never got to {end} px: {seen}")
            width = width_of(there)
            if width and seen[-1:] != [width]:
                seen.append(width)
        return seen

    def close(self):
        s.click_named(self.frame, "Settings")
        s.click_named(self.frame, "Quit Ferestre")
        s.check(self.process.wait(timeout=10) == 0, "the window closes cleanly")
        s.check("panicked at" not in (self.home / "gui.log").read_text(), "without a panic")


def preference(home):
    file = home / "config/ferestre/window.json"
    return json.loads(file.read_text()).get("compact", False) if file.exists() else False


def animations(home, on):
    write(home / "config/gtk-4.0/settings.ini",
          f"[Settings]\ngtk-enable-animations={'true' if on else 'false'}\ngtk-decoration-layout=:close\n")


def check_wide(home, pad, env):
    window = Window(home, env)
    s.select_in_list(window.frame, "Settings")
    wide, before = window.width(), window.heights()
    toggle, settings = window.box(COLLAPSE, "button"), window.box("Settings", "button")
    s.check((toggle.x, toggle.width, toggle.height) == (settings.x, settings.width, settings.height)
            and 0 <= settings.y - toggle.y - toggle.height <= 8, "the arrow is directly above Settings, as large as it")
    s.check(not window.switched(), "the switch in Settings is off")

    way = window.way(COLLAPSE, RAIL)
    s.check(way == sorted(way, reverse=True) and any(RAIL < width < wide for width in way),
            f"it slides to the rail: {way}")
    window.toggle(EXPAND)
    s.check(window.heights() == before, f"every entry stays at its height: {before} and {window.heights()}")
    s.check(window.box(EXPAND, "button").width <= RAIL, "the arrow fits the rail")
    window.wait(lambda r: window.switched(), "the switch in Settings to follow")
    window.wait(lambda r: preference(home), "the choice to be written")

    way = window.way("Compact sidebar", wide)
    s.check(way == sorted(way), f"the switch in Settings slides it open: {way}")
    window.toggle(COLLAPSE)
    s.check(window.heights() == before, "every entry is where it was")

    # With the pointer: a button that is activated in another way waits 250 ms
    # before it does what it does. The second press is at the same place,
    # where the arrow still is, and soon enough on one of these tries.
    x, y = s.window_origin(window.process.pid)
    box = window.box(COLLAPSE, "button")
    x, y = x + box.x + RAIL // 2, y + box.y + box.height // 2
    s.Atspi.generate_mouse_event(x, y, "abs")
    tries = []
    for pause in (.1, .2, .3, .4, .5, .6, .15, .25, .35):
        there = window.list()
        back, deadline = [wide], time.monotonic() + 3
        s.Atspi.generate_mouse_event(x, y, "b1c")
        time.sleep(pause)
        s.Atspi.generate_mouse_event(x, y, "b1c")
        while (len(set(back)) == 1 or back[-1] != wide) and time.monotonic() < deadline:
            back.append(width_of(there) or back[-1])
        back = [width for n, width in enumerate(back) if n == 0 or back[n - 1] != width]
        tries.append(back)
        if len(back) > 2 and RAIL not in back and back[-1] == wide:
            s.check(True, f"pressed again half way it turns round: {back}")
            break
        window.rest(wide)
        time.sleep(.5)
    else:
        raise s.Failure(f"never seen to turn round: {tries}")
    s.check(not window.switched() and not preference(home), "and the setting with it")

    driver = Driver(window.app, pad)
    driver.pulse(12)
    driver.seek(COLLAPSE)
    for name, width in ((EXPAND, RAIL), (COLLAPSE, wide)):
        driver.press(0, lambda r: (node := focus(r)) and node.get_name() == name, f"the focus to stay on “{name}”")
        window.rest(width)
        time.sleep(.3)
        s.check(focus(window.app).get_name() == name, f"the controller folds it and stays on “{name}”")
    for name, width in ((EXPAND, RAIL), (COLLAPSE, wide), (EXPAND, RAIL)):
        s.Atspi.generate_keyboard_event(SPACE, None, s.Atspi.KeySynthType.SYM)
        window.rest(width)
        window.wait(lambda r: (node := focus(r)) and node.get_name() == name, f"the focus on “{name}”")
        s.check(True, f"the keyboard folds it and stays on “{name}”")
    s.Atspi.generate_keyboard_event(TAB, None, s.Atspi.KeySynthType.SYM)
    window.wait(lambda r: (node := focus(r)) and node.get_name() == "Settings", "Tab to go on to Settings")
    window.wait(lambda r: preference(home), "the choice to be written")
    window.close()

    window = Window(home, env)
    window.toggle(EXPAND)
    window.rest(RAIL)
    s.check(True, "the next start has the rail")
    window.close()

    animations(home, False)
    window = Window(home, env)
    window.rest(RAIL)
    for name, start, end in ((EXPAND, RAIL, wide), (COLLAPSE, wide, RAIL)) * 2:
        way = window.way(name, end)
        s.check(set(way) <= {start, end}, f"no way in between with animations off: {way}")
    window.close()


def check_narrow(home, env):
    """The sidebar is a page of its own there: with words, and nothing to fold."""
    write(home / "config/ferestre/window.json", json.dumps({"compact": True}))
    window = Window(home, env)
    s.click_named(window.frame, "Show navigation")
    s.check(window.width() > 200, "the navigation has its words though the rail is chosen")
    s.check(not window.shown(COLLAPSE) and not window.shown(EXPAND), "and no arrow, which would do nothing")
    s.check(window.box("Settings", "button").width > 200, "Settings too")
    window.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--binary", default="target/debug/ferestre-gui")
    parser.add_argument("--narrow", action="store_true")
    args = parser.parse_args()
    s.Atspi.init()
    wm = start_window_manager()
    try:
        with tempfile.TemporaryDirectory(prefix="ferestre-sidebar-") as directory:
            home = Path(directory)
            ids, _, pad, env = prepare(home, args.binary)
            write(home / f"state/ferestre/launches/{ids[0]}.stderr", "")
            animations(home, True)
            try:
                check_narrow(home, env) if args.narrow else check_wide(home, pad, env)
            except BaseException:
                print((home / "gui.log").read_text()[-3000:], flush=True)
                raise
            finally:
                subprocess.run(["pkill", "-f", str(home / "bin/ferestre-gui")])
        print("PASS")
    finally:
        if wm is not None:
            wm.terminate()
            wm.wait(timeout=5)


if __name__ == "__main__":
    main()
