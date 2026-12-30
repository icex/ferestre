#!/usr/bin/env python3
"""Settings, "Suspend games": where suspended games go, through the real window.

The drive that the test is on is an NVMe drive, a SATA SSD, a hard disk and more
by a stand-in for /sys, and Settings has to say so: the default place, the
warning, memory only where there is no NVMe drive, a disk chosen all the same, a
folder chosen with the folder browser, refused where it cannot be used, and gone
later. `ferestre suspend-to` has to agree, and sets the same. No game is involved.

    tests/gui_suspend_place.py [--binary target/debug/ferestre-gui] [--shots DIR]

With --shots a picture of each case goes to DIR (needs ImageMagick).
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

from controller_driver import start_window_manager
import gui_in_game_bar
import gui_smoke as s

ROOT = Path(__file__).resolve().parents[1]
TO, FOLDER, GRAPHICS = "Suspended games go to", "Folder for suspended games", "Graphics memory of suspended games"
# Where /sys has it, and whether it turns.
DRIVES = {
    "nvme": ("pci0000:00/nvme/nvme0/nvme0n1", 0),
    "sata": ("pci0000:00/ata1/host1/block/sda", 0),
    "hard-disk": ("pci0000:00/ata1/host1/block/sdb", 1),
    "usb": ("pci0000:00/usb2/2-1/host6/block/sdc", 0),
    "unknown": ("pci0000:00/virtio1/block/vda", 1),
}
WARNINGS = {"sata": "This is a SATA SSD", "hard-disk": "This is a hard disk", "usb": "This is a USB drive",
            "unknown": "cannot tell what kind of drive"}


def mount_of(folder):
    """Its device's number, its file system and what is mounted."""
    lines = [line.split() for line in Path("/proc/self/mountinfo").read_text().splitlines()]
    above = [line for line in lines if folder == Path(line[4]) or Path(line[4]) in folder.parents]
    line = max(reversed(above), key=lambda line: len(line[4]))
    at = line.index("-")
    return line[2], line[at + 1], line[at + 2]


def stand_in(sys_dir, folder, kind):
    """A /sys in which `folder` is on a drive of this kind."""
    shutil.rmtree(sys_dir, ignore_errors=True)
    path, turns = DRIVES[kind]
    device = sys_dir / "devices" / path
    (device / "queue").mkdir(parents=True)
    (device / "queue/rotational").write_text(f"{turns}\n")
    number, _, source = mount_of(folder)
    if number.startswith("0:"):     # btrfs
        link = sys_dir / "class/block" / Path(source).resolve().name
    else:
        link = sys_dir / "dev/block" / number
    link.parent.mkdir(parents=True)
    link.symlink_to(device)


def scratch_folder():
    for folder in (Path("/var/tmp"), ROOT):
        number, kind, source = mount_of(folder)
        if not number.startswith("0:") or source.startswith("/dev/"):
            return folder
    raise s.Failure("neither /var/tmp nor this checkout is on a drive")


class Settings(gui_in_game_bar.Window):
    def __init__(self, home, binary, shots, **extra):
        self.shots = shots
        super().__init__(home, binary, **extra)
        self.shows(TO)

    def has(self, text):
        """What is seen: rows that are hidden stay in the tree."""
        state = s.Atspi.StateType.SHOWING
        return any(node.get_state_set().contains(state) for node in s.find_all(self.frame, name_contains=text)) \
            or any(text in shown for shown in s.texts(self.frame))

    def lacks(self, text):
        self.wait(lambda _: not self.has(text), f"no “{text}”")

    def is_on(self, name):
        return any(node.get_state_set().contains(s.Atspi.StateType.FOCUSED)
                   for node in s.find_all(self.frame, name=name))

    def go_to(self, name):
        """With the arrow keys, as a controller does. What has the focus is in view."""
        self.key(0xff53)            # Right, from the sidebar into the page.
        for key in [0xff54] * 40 + [0xff52] * 40:       # Down, and up.
            time.sleep(.15)
            if self.is_on(name):
                return
            self.key(key)
        raise s.Failure(f"the arrow keys do not get to “{name}”")

    def choose(self, last):
        """Memory only, which is the last choice, or a disk."""
        self.go_to(TO)
        # The list may take a while to open, and before that the row would get the next key.
        self.key(0xff0d)
        self.wait(lambda _: not self.is_on(TO), "the list of places")
        time.sleep(.3)
        self.key(0xff57 if last else 0xff50)
        self.key(0xff0d)
        self.wait(lambda _: self.is_on(TO), "the list to close")

    def shot(self, name):
        if self.shots:
            self.go_to("Suspended games at a time")     # Below the others.
            time.sleep(1)
            subprocess.run(["import", "-window", "root", str(self.shots / f"{name}.png")], check=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/ferestre-gui")
    parser.add_argument("--shots", type=Path)
    options = parser.parse_args()
    binary = Path(options.binary).resolve()
    if options.shots:
        options.shots.mkdir(parents=True, exist_ok=True)
    scratch = tempfile.TemporaryDirectory(prefix="fplace-", dir=scratch_folder())
    home = Path(scratch.name)
    (home / "run").mkdir(mode=0o700)
    for folder in ("bin", "titles", "client", "runtime", "games", "big-drive/games", "big-drive/other"):
        (home / folder).mkdir(parents=True)
    for path, text in (("client/xodus-cli", "exit 1"), ("runtime/proton", "exit 0")):
        (home / path).write_text(f"#!/bin/sh\n{text}\n")
        (home / path).chmod(0o755)
    (home / "runtime/version").write_text("place-fixture\n")
    for name in ("ferestre-gui", "ferestre"):
        shutil.copy2(binary.with_name(name), home / "bin" / name)
    config = home / "config/ferestre"
    config.mkdir(parents=True)
    settings = config / "settings.toml"
    (config / "window.json").write_text('{"size": [1100, 1000]}')
    card = home / "drm/card0/device"
    (card / "ip_discovery/die/0/GC/0").mkdir(parents=True)
    for name, text in (("vendor", "0x1002"), ("device", "0x0001"), ("ip_discovery/die/0/GC/0/major", "12")):
        (card / name).write_text(text)
    extra = dict(FERESTRE_SYS_DIR=str(home / "sys"), FERESTRE_DRM_DIR=str(home / "drm"),
                 FERESTRE_KERNEL_RELEASE="6.18.2", XDG_CURRENT_DESKTOP="KDE", WAYLAND_DISPLAY="not-there")
    window = wm = None

    def ferestre(*args, fails=False):
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
                   XDG_STATE_HOME=str(home / "state"), XODUS_GAMES_DIR=str(home / "games"), **extra)
        done = subprocess.run([home / "bin/ferestre", *args], env=env, capture_output=True, text=True, timeout=30)
        if bool(done.returncode) != fails:
            raise s.Failure(f"{args}: {done.stdout}{done.stderr}")
        return done.stderr if fails else done.stdout

    def told(*args):
        return json.loads(ferestre("--json", "suspend-to", *args))

    def opened():
        nonlocal window
        if window:
            window.close()
        window = Settings(home, home / "bin/ferestre-gui", options.shots, **extra)

    def until(check, what):
        end = gui_in_game_bar.deadline()
        while not check():
            if time.monotonic() > end:
                raise s.Failure(f"{what}: {settings.read_text()!r}")
            time.sleep(.05)
        print("ok:", what, flush=True)

    own = str(home / "state/ferestre/game-scopes")
    try:
        wm = start_window_manager()

        print("an NVMe drive")
        settings.write_text("[suspend-games]\nenabled = true\n")
        stand_in(home / "sys", home, "nvme")
        opened()
        window.shows(f"{own} (default)")
        window.shows("NVMe drive, ")
        window.shows("Goes to the disk, encrypted")
        window.shows("Goes to the folder, encrypted. What cannot, such as all of a 32-bit game's, goes ")
        s.check(not any(window.has(text) for text in WARNINGS.values()), "an NVMe drive has no warning")
        place = told()
        s.check(place["to"] == "disk" and place["place"]["folder"] == own and not place["chosen"]
                and place["warning"] is None and place["place"]["direct_io"], f"the command says so too: {place}")
        window.shot("nvme")

        print("memory only")
        window.choose(last=True)
        until(lambda: 'to = "ram"' in settings.read_text(), "memory only is kept")
        window.shows("The game stays in memory, so there is less room for the next one")
        window.shows("Stays on the graphics card, as nothing is written to a disk")
        window.lacks("Goes to the folder, encrypted")
        window.lacks(FOLDER)
        s.check(told()["to"] == "ram", "the command says so too")
        window.shot("ram-only")
        window.choose(last=False)
        until(lambda: 'to = "disk"' in settings.read_text(), "and a disk again")
        window.shows(f"{own} (default)")

        print("a folder of the player's")
        s.click_named(window.frame, "Choose…")
        window.wait(lambda r: s.find_all(r, role="button", name="Use This Folder"), "the folder browser")
        for name in ("big-drive", "games"):
            window.wait(lambda r: s.find_all(r, role="button", name=name), name)
            s.click_named(window.frame, name)
        window.wait(lambda r: any(str(home / "big-drive/games") == text for text in s.texts(r)), "the folder")
        s.click_named(window.frame, "Use This Folder")
        chosen = str(home / "big-drive/games")
        until(lambda: f'folder = "{chosen}"' in settings.read_text(), "the folder is kept")
        window.shows(chosen)
        window.lacks("(default)")
        s.check(told()["place"]["folder"] == chosen, "the command says so too")

        for kind, warning in WARNINGS.items():
            stand_in(home / "sys", home, kind)
            opened()
            window.shows(warning)
            place = told()
            s.check(place["place"]["drive"] in (kind, f"{kind}-ssd") and warning in place["warning"],
                    f"{kind} has its warning, also from the command")
            window.shot(kind)

        print("the folder has gone")
        (home / "big-drive").rename(home / "taken-out")
        opened()
        window.shows(f"{chosen} is not there. Its drive may not be connected. For now suspended games stay in memory")
        window.shows("Stays on the graphics card, as nothing is written to a disk")
        s.check(told()["to"] == "ram" and "is not there" in told()["in_memory_because"], "nothing goes elsewhere")
        window.shot("gone")
        s.click_named(window.frame, "Use the default")
        until(lambda: "folder" not in settings.read_text(), "the default is there again")

        print("no NVMe drive")
        ferestre("suspend-to", "default")
        s.check(settings.read_text() == "[suspend-games]\nenabled = true\n", "the command takes everything back")
        opened()
        window.shows("This is the default here: Ferestre found no NVMe drive")
        window.lacks(FOLDER)
        s.check(told()["to"] == "ram" and not told()["nvme"], "the command says so too")
        window.shot("no-nvme")
        window.choose(last=False)
        until(lambda: 'to = "disk"' in settings.read_text(), "a disk can be chosen all the same")
        window.shows(WARNINGS["unknown"])
        window.shows(f"{own} (default)")

        print("what cannot be used")
        before = settings.read_text()
        for folder, why in (("/dev/shm", "is in memory"), ("/proc", ""), (str(home / "no-such"), "is not there")):
            s.check(why in ferestre("suspend-to", folder, fails=True), f"{folder} is refused")
        s.check(settings.read_text() == before, "and nothing is changed")
        settings.write_text('[suspend-games]\nenabled = true\nto = "tape"\n')
        s.check(told()["to"] == "ram", "settings that make no sense write nothing to a disk")
        log = (home / "gui.log").read_text()
        s.check("panicked" not in log, "no window panicked")
        s.check("Gtk-CRITICAL" not in log and "GLib-GObject-CRITICAL" not in log, "and GTK had no complaint")
    except Exception:
        if options.shots:
            subprocess.run(["import", "-window", "root", str(options.shots / "failed.png")])
        print((home / "gui.log").read_text()[-3000:] if (home / "gui.log").exists() else "", file=sys.stderr)
        raise
    finally:
        if window:
            window.close()
        if wm:
            wm.kill()
            wm.wait()
        scratch.cleanup()
    print("where suspended games go: all checks passed")


if __name__ == "__main__":
    main()
