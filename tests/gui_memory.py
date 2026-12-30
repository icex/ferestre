#!/usr/bin/env python3
"""What the window opens and draws again is freed.

Each page or dialog below is opened again and again, and the window's own memory
may not grow with it. A control that holds the dialog it is in keeps all of that
dialog for as long as the window is open; this finds the ones that cost 0.1 MB
or more each time. The games, the client and the accounts are made up, as in
gui_friends.py.

    tests/gui_memory.py [--binary target/debug/ferestre-gui] [--only editor,accounts]
"""
import argparse
import itertools
import json
import os
from pathlib import Path
import re
import shutil
import socket
import tempfile
import time

from fake_store import Store
import gui_friends as friends
import gui_smoke as s

REPO = Path(__file__).resolve().parent.parent
GAMES = 12
INSTALLED = "Minecraft for Windows"
# What one more time may cost, in KB, once everything was drawn some times.
MOST = 60
# Freed memory goes back at once, or it would hide or look like a leak.
FREES = {"MALLOC_ARENA_MAX": "1", "MALLOC_TRIM_THRESHOLD_": "65536", "MALLOC_MMAP_THRESHOLD_": "65536"}


def fixture(home, binary):
    f = friends.Fixture(home, binary)
    # Beside the window, where it looks for the command.
    friends.write(home / "bin/ferestre", "#!/bin/sh\nexit 0\n", True)
    f.binary = home / "bin/ferestre-gui"
    shutil.copy2(binary, f.binary)
    schema = re.search(r"const CACHE_SCHEMA: u32 = (\d+);",
                       (REPO / "crates/ferestre-core/src/catalog.rs").read_text()).group(1)
    items = []
    for number in range(GAMES):
        product = f"9ZZMEMORY{number:03}"
        items.append({"productId": product, "productType": "Game", "status": "Active"})
        # Never answered, so the tiles go on waiting for a cover.
        picture = "https://pictures.example/a.png"
        about = {"product_id": product, "name": f"Test Game {number:02}", "publisher": "Test",
                 "download_bytes": 10**9, "content_ids": [f"content-{number}"], "has_packages": True,
                 "has_pc_package": True, "package_format": "MSIXVC", "image": picture,
                 "artwork": {kind: picture for kind in ("portrait", "landscape", "hero", "logo")}}
        friends.write(home / f"cache/ferestre/catalog/{product}.json",
                      json.dumps({"schema": int(schema), "market": "US", "language": "en-us", "product": about}))
    friends.write(home / "client/xodus-cli",
                  friends.CLIENT.replace("print(json.dumps({'items':[]}))", "print((root/'owned.json').read_text())"),
                  True)
    friends.write(home / "owned.json", json.dumps({"count": GAMES, "items": items}))
    friends.write(home / "games/bedrock/game/appxmanifest.xml",
                  '<Package><Identity Name="Microsoft.MinecraftUWP" Version="9.9.9.9" /></Package>')
    # Quicker, and GTK 4.14 keeps a dialog that is still going when the next comes.
    friends.write(home / "config/gtk-4.0/settings.ini", "[Settings]\ngtk-enable-animations=false\n")
    for recipe in (REPO / "titles").glob("*.toml"):
        friends.write(home / "titles" / recipe.name, recipe.read_text())
    return f


class Actions:
    def __init__(self, window):
        self.window = window
        self.fold = None

    def dialogs(self):
        return [n for n in s.find_all(self.window.app, role="dialog")
                if n.get_state_set().contains(s.Atspi.StateType.SHOWING)]

    def dialog(self, *buttons, meanwhile=None):
        for button in buttons:
            s.click_named(self.window.app, button)
        # The page with a game's details may still be going.
        shown = self.window.wait(lambda r: next((d for d in self.dialogs() if s.find_all(d, name="Cancel")), None),
                                 f"a dialog after {buttons}")
        if meanwhile:
            meanwhile(shown)
        s.click_named(shown, "Cancel")
        self.window.wait(lambda r: not self.dialogs(), f"the dialog of {buttons} to go")

    def to(self, section):
        s.select_in_list(self.window.frame, section)

    def home(self):
        self.to("Settings")
        self.to("Home")

    def library(self):
        s.click_named(self.window.frame, "Installed")
        s.click_named(self.window.frame, "My games")

    def neural(self):
        def tab(dialog):
            s.click_named(dialog, "Neural rendering (experimental)")
            self.window.wait(lambda r: s.find_all(dialog, name="Starting network"), "the page")
        self.dialog(f"More actions for {INSTALLED}", "Edit launch settings", meanwhile=tab)

    def accounts(self):
        shown = self.window.accounts()
        self.window.wait(lambda r: s.find_all(shown, name="Apply accounts"), "the accounts")
        s.click_named(shown, "Close")
        self.window.wait(lambda r: not s.find_all(self.window.app, role="frame", name="Accounts"),
                         "the accounts to go")

    def account_menu(self):
        s.click(self.window.wait(lambda r: next((n for n in self.window.nodes(role="button")
                                                 if n.get_name().endswith("Library loaded")), None), "the account"))
        self.window.wait(lambda r: self.window.nodes(name="Reload library"), "the menu")
        self.window.key(friends.ESCAPE)
        self.window.wait(lambda r: not self.window.nodes(name="Reload library"), "the menu to go")

    def sidebar(self):
        # The same button both times, whose name changes.
        self.fold = self.fold or self.window.button("Collapse the sidebar")
        for _ in range(2):
            # Asked once: as its name changes, it says now and then that it has none.
            self.window.wait(lambda r: s.actionable(self.fold)[1], "the arrow").do_action(0)
            # An activated button waits 250 ms, and the way is 220 ms long.
            time.sleep(.55)

    def trailer(self, waits=None, tab=None):
        """The page of a game, closed while its trailer plays, after the next of these waits or after another tab was
        shown."""
        s.click_named(self.window.app, "More actions for Test Game 00")
        s.click_named(self.window.app, "Game details")
        self.window.wait(lambda r: any(n.get_state_set().contains(s.Atspi.StateType.SENSITIVE)
                                       for n in s.find_all(self.window.app, role="button", name="Play trailer: Test")),
                         "the trailer")
        s.click_named(self.window.app, "Play trailer: Test")
        slider = {"role": "slider", "name": "Position in the trailer"}
        if waits:
            time.sleep(next(waits))
        else:
            self.window.wait(lambda r: any(n.get_value_iface().get_current_value() > 100
                                           for n in s.find_all(self.window.app, **slider)), "it to play")
        if tab:
            s.click_named(self.window.app, tab)
            self.window.wait(lambda r: not s.find_all(self.window.app, **slider), "the trailer to go")
        self.window.key(friends.ESCAPE)
        self.window.wait(lambda r: not self.dialogs(), "the page to go")

    def all(self):
        """name: the page it is on, how often, and what is done."""
        waits = itertools.cycle((0, 0.05, 0.1, 0.15, 0.25, 0.4))
        library, more = "My Library", f"More actions for {INSTALLED}"
        return {
            "library": (library, 10, self.library),
            "sidebar": (library, 40, self.sidebar),
            "home": ("Home", 8, self.home),
            "editor": (library, 4, lambda: self.dialog(more, "Edit launch settings")),
            "neural": (library, 4, self.neural),
            "add-game": (library, 6, lambda: self.dialog("Library actions", "Add game…")),
            "install": (library, 6, lambda: self.dialog("More actions for Test Game 00", "Install")),
            "move": (library, 6, lambda: self.dialog(more, "Game details", f"Move location {INSTALLED}")),
            "runtime": ("Settings", 8, lambda: self.dialog("Choose default runtime")),
            "trailer": (library, 5, self.trailer),
            "trailer-tab": (library, 5, lambda: self.trailer(tab="Package")),
            "trailer-at-once": (library, 5, lambda: self.trailer(waits)),
            "accounts": ("Friends", 5, self.accounts),
            "account-menu": ("Settings", 8, self.account_menu),
        }


def memory(process):
    """What the window has for itself, in KB, once it is quiet."""
    time.sleep(1)
    return int(re.search(r"^Anonymous:\s+(\d+)", Path(f"/proc/{process.pid}/smaps_rollup").read_text(), re.M).group(1))


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--binary", default=str(REPO / "target/debug/ferestre-gui"))
    parser.add_argument("--only", help="comma-separated names")
    parser.add_argument("--without", default="", help="comma-separated names")
    args = parser.parse_args()
    s.Atspi.init()
    failed = []
    with tempfile.TemporaryDirectory(prefix="ferestre-memory-", dir="/var/tmp") as home:
        f = fixture(Path(home), Path(args.binary).resolve())
        store = Store()
        store.product("9ZZMEMORY000", "Test Game 00", ["Test"])
        silent = socket.create_server(("127.0.0.1", 0), backlog=64)
        proxy = f"http://127.0.0.1:{silent.getsockname()[1]}"
        window = f.start(https_proxy=proxy, HTTPS_PROXY=proxy, **FREES, **store.env(Path(home)))
        try:
            actions = Actions(window).all()
            for name in args.only.split(",") if args.only else actions:
                if name in args.without.split(","):
                    continue
                page, times, act = actions[name]
                s.select_in_list(window.frame, page)
                grown = []
                for _ in range(3):
                    act()
                # What is kept to be used again is kept once: a second part that
                # stays level is as good.
                for _ in range(4):
                    before = memory(window.process)
                    for _ in range(times):
                        act()
                    grown.append((memory(window.process) - before) / times)
                    if grown[-1] <= MOST:
                        break
                good = grown[-1] <= MOST
                print("ok  " if good else "FAIL", f"{name}: KB more each time, {times} times:",
                      ", ".join(f"{part:.0f}" for part in grown), flush=True)
                if not good:
                    failed.append(name)
        except BaseException:
            print((Path(home) / "gui.log").read_text()[-3000:])
            raise
        finally:
            window.close()
            store.close()
    s.check(not failed, f"kept in memory after it closed: {', '.join(failed)}")
    print("PASS")


if __name__ == "__main__":
    main()
