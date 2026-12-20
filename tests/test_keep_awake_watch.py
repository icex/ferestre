#!/usr/bin/env python3
"""`ferestre keep-awake-watch`, with no window: a fake game from the Epic Games
Launcher holds the screen while it runs. Private D-Bus, home and
systemd-inhibit, so the real desktop is never asked."""
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
BIN = pathlib.Path(os.environ.get("FERESTRE_BINARY", ROOT / "target/debug/ferestre")).resolve()

# Answers Hello and Inhibit over a plain socket: no D-Bus library needed.
DESKTOP = r'''
import os, socket, struct, sys, threading
path, log = sys.argv[1:]
def note(text):
    with open(log, "a") as f: f.write(text + "\n")
def serve(c):
    f = c.makefile("rb"); f.read(1); f.readline(); c.sendall(b"OK 0\r\n"); f.readline()
    held = False
    while True:
        head = f.read(16)
        if len(head) < 16: break
        body, serial, fields = struct.unpack("<III", head[4:16])
        rest = f.read((fields + 7) // 8 * 8 + body)
        if b"Inhibit\0" in rest:
            held = True; note("hold " + rest[-body:].split(b"\0")[-2].decode(errors="replace"))
        c.sendall(b"l\2\1\1" + struct.pack("<III", 0, 1, 8) + b"\5\1u\0" + struct.pack("<I", serial))
    if held: note("release")
s = socket.socket(socket.AF_UNIX); s.bind(path); s.listen()
while True: threading.Thread(target=serve, args=(s.accept()[0],), daemon=True).start()
'''


class KeepAwakeWatch(unittest.TestCase):
    def setUp(self):
        if not BIN.is_file():
            self.fail(f"{BIN} is not there; cargo build -p ferestre-cli")
        self.dir = pathlib.Path(tempfile.mkdtemp(prefix="keep-awake-", dir="/var/tmp"))
        self.addCleanup(shutil.rmtree, self.dir)
        self.procs = []
        self.addCleanup(self.stop_all)
        fake = self.dir / "bin"
        fake.mkdir()
        (fake / "systemd-inhibit").write_text("#!/bin/sh\nexec sleep 60\n")
        (fake / "systemd-inhibit").chmod(0o755)
        self.log = self.dir / "log"
        self.log.touch()
        self.start([sys.executable, "-c", DESKTOP, str(self.dir / "bus"), str(self.log)])
        self.until(lambda: (self.dir / "bus").exists(), 10)
        self.env = {
            "PATH": f"{fake}:/usr/bin:/bin",
            "HOME": str(self.dir),
            "XDG_RUNTIME_DIR": str(self.dir),
            "DBUS_SESSION_BUS_ADDRESS": f"unix:path={self.dir}/bus",
            "XODUS_REPO_DIR": str(ROOT),
        }

    def start(self, argv, **kw):
        p = subprocess.Popen(argv, start_new_session=True, **kw)
        self.procs.append(p)
        return p

    def stop_all(self):
        for p in self.procs:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            p.wait()

    def until(self, check, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if check():
                return
            time.sleep(0.1)
        self.fail(f"timed out; log: {self.log.read_text() if self.log.exists() else ''!r}")

    def game(self, prefix):
        return self.start(["C:\\Game\\FakeGame.exe", "300"], executable="/usr/bin/sleep",
                          env={"WINEPREFIX": f"{prefix}/"})

    def test_a_game_from_epic_holds_the_screen_without_a_window(self):
        other = self.game(self.dir / "elsewhere/pfx")
        watcher = self.start([str(BIN), "keep-awake-watch"], env=self.env)
        # Else the second could take the lock first, and be the one that stays.
        self.until(lambda: f" {watcher.pid} " in pathlib.Path("/proc/locks").read_text(), 10)
        second = subprocess.run([str(BIN), "keep-awake-watch"], env=self.env, timeout=10)
        self.assertEqual(second.returncode, 0, "a second watcher exits at once")
        time.sleep(6)
        self.assertEqual(self.log.read_text(), "", "a prefix that is no game's is ignored")
        other.kill()

        epic = self.dir / ".local/share/com.epicgames.eglv2/compat/compatdata/Fortnite/pfx"
        epic.mkdir(parents=True)
        game = self.game(epic)
        self.until(lambda: "hold Playing Fortnite\n" in self.log.read_text(), 15)
        self.assertIsNone(watcher.poll())
        game.kill()
        game.wait()
        self.until(lambda: self.log.read_text().endswith("release\n"), 40)
        self.assertEqual(self.log.read_text().count("hold"), 1)


if __name__ == "__main__":
    unittest.main()
