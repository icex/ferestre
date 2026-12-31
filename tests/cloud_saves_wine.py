#!/usr/bin/env python3
"""Xbox cloud saves with the real runtime: what the launcher writes into a prefix
is what a game reads through XGameSave, and what the game then writes is what
the launcher uploads.

`ferestre run` starts a small Windows program (`cloud_saves_wine.c`) under the
shipped Proton. The cloud is the script of `cloud_saves_fixture.py`. The first
download goes into a prefix that Proton has never seen, as on a second PC.

    FERESTRE_BINARY=target/debug/ferestre FERESTRE_TEST_RUNTIME=<runtime> \\
        FERESTRE_TEST_GAME=<cloud_saves_wine.exe> python3 tests/cloud_saves_wine.py

FERESTRE_TEST_RUNTIME is the folder that has `proton` in it. The program is built
as run-tests.sh builds xgr_tests.c. CI does not run this: it needs a runtime.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import cloud_saves_fixture as fixture

BINARY = Path(os.environ.get("FERESTRE_BINARY", "target/debug/ferestre")).resolve()
RUNTIME = Path(os.environ.get("FERESTRE_TEST_RUNTIME", "/nonexistent"))
GAME = Path(os.environ.get("FERESTRE_TEST_GAME", "/nonexistent"))
PRODUCT, NAME, SLUG = "9TESTSAVES00", "Cloud Saves Fixture", "cloud-saves-fixture"
LARGE = bytes(range(256)) * 5000
FIRST = {"slot1": {"data": b"from the console", "thumb": b"picture"},
         "world/2": {"level.dat": LARGE, "empty": b""}, "old": {"data": b"to be deleted"}}


class UnderWine(unittest.TestCase):
    def setUp(self):
        for path in (BINARY, RUNTIME / "proton", GAME):
            if not path.is_file():
                self.fail(f"{path} is not there; see the top of this file")
        scratch = tempfile.TemporaryDirectory(prefix="ferestre-saves-", dir="/var/tmp", ignore_cleanup_errors=True)
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.env = fixture.make_home(self.home, PRODUCT, NAME, SLUG)
        shutil.copy2(GAME, self.home / "games" / SLUG / "FakeGame.exe")
        self.out = self.home / "out"
        self.out.mkdir()
        self.env.update(XODUS_PROTON_DIR=str(RUNTIME), FERESTRE_TEST_PROTON=str(RUNTIME / "proton"),
                        FERESTRE_TEST_GAME_ARGS=json.dumps([str(fixture.SCID), "Z:" + str(self.out).replace("/", "\\")]),
                        DBUS_SESSION_BUS_ADDRESS=f"unix:path={self.home}/no-bus", WINEDEBUG="-all")
        for display in ("DISPLAY", "WAYLAND_DISPLAY"):
            self.env.pop(display, None)
        self.addCleanup(lambda: subprocess.run(["pkill", "-f", str(self.home / "client/xodus-service")], check=False))
        self.cloud = fixture.Cloud(self.home)
        fixture.set_mode(self.home, "sync")

    def play(self, *commands, **files):
        """Run the game. Returns the saves that it found."""
        for name, content in files.items():
            (self.out / name).write_bytes(content)
        (self.out / "do.txt").write_text("".join("\t".join(command) + "\n" for command in commands))
        (self.out / "found.txt").unlink(missing_ok=True)
        with open(self.home / "said", "w+") as said:
            launch = subprocess.Popen([BINARY, "run", PRODUCT], env=self.env, stdin=subprocess.DEVNULL, stdout=said,
                                      stderr=said, start_new_session=True)
        try:
            status = launch.wait(240)
        except subprocess.TimeoutExpired:
            os.killpg(launch.pid, 9)
            status = "it does not end"
        log = self.out / "log.txt"
        self.said = (self.home / "said").read_text() + (log.read_text() if log.exists() else "the game never began")
        self.assertEqual(status, 0, self.said[-6000:])
        self.assertTrue((self.out / "found.txt").exists(), self.said[-6000:])
        found = {}
        for line in (self.out / "found.txt").read_text().splitlines():
            number, container, blob = line.split("\t")
            found.setdefault(container, {})[blob] = (self.out / number).read_bytes()
        return found

    def leaves(self):
        return sorted(leaf.parent.name for leaf in self.home.glob("games/**/wgs/*/containers.index"))

    def dump(self):
        """`tools/wgs_dump.py` was written without either side's code."""
        [index] = self.home.glob("games/**/wgs/*/containers.index")
        tool = Path(__file__).resolve().parents[1] / "tools/wgs_dump.py"
        done = subprocess.run(["python3", tool, index.parent], capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        return done.stdout

    def test_a_download_is_read_changed_and_uploaded(self):
        for name, parts in FIRST.items():
            self.cloud.store(name, parts)
        # Into a prefix that is not there yet.
        self.assertEqual(self.play(), FIRST)
        self.assertEqual(self.leaves(), [f"{fixture.OWNER}_{fixture.SCID.hex.upper()}"], "the runtime made no folder of its own")
        self.assertEqual(self.cloud.saves(), FIRST)

        found = self.play(("write", "slot1", "data", "changed"), ("drop", "slot1", "thumb"), ("delete", "old"),
                          ("write", "made_here", "big", "big"), ("write", "made_here", "small", "changed"),
                          changed=b"saved by the game", big=LARGE[::-1] * 3)
        self.assertEqual(found, FIRST)
        second = {"slot1": {"data": b"saved by the game"}, "world/2": FIRST["world/2"],
                  "made_here": {"big": LARGE[::-1] * 3, "small": b"saved by the game"}}
        self.assertEqual(self.cloud.saves(), second, self.said[-3000:])
        dump = self.dump()
        for name in second:
            self.assertIn(name, dump)

        # Another device plays; the game here finds that, and what it did not touch.
        self.cloud.store("slot1", {"data": b"again from the console", "new": b"part"})
        third = {**second, "slot1": {"data": b"again from the console", "new": b"part"}}
        self.assertEqual(self.play(("write", "slot1", "data", "changed")), third)
        third["slot1"] = {"data": b"saved by the game", "new": b"part"}
        self.assertEqual(self.cloud.saves(), third)
        self.assertEqual(self.play(), third)
        self.assertEqual(len(self.leaves()), 1)

    def test_saves_that_the_game_made_are_uploaded(self):
        # The runtime makes the folder, and calls it as it likes.
        self.assertEqual(self.play(("write", "slot1", "data", "first"), first=b"first save"), {})
        self.assertEqual(self.cloud.saves(), {"slot1": {"data": b"first save"}}, self.said[-3000:])
        self.cloud.store("slot1", {"data": b"played elsewhere"})
        self.assertEqual(self.play(), {"slot1": {"data": b"played elsewhere"}})
        self.assertEqual(len(self.leaves()), 1, "still the folder that the runtime made")


if __name__ == "__main__":
    unittest.main()
