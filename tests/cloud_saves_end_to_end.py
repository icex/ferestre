#!/usr/bin/env python3
"""Two PCs with the real launcher and the real client, and one stand-in cloud.

`tests/test_cloud_saves.py` has a script for a client. This has Xodus itself,
built with a test server in place of Xbox, so what the launcher asks for and what
the client answers have to fit each other. Two throwaway homes are two devices of
one player; they play in turn, without a connection, and at the same time. After
every test the stand-in must not have seen a request that the service would
refuse. The game is a script here too, see `cloud_saves_fixture.py`.

It needs two programs of the Xodus sources, so CI does not run it:

    cargo build -p xodus-cli --features saves-test-server
    cargo build -p saves-stand-in
    FERESTRE_BINARY=target/debug/ferestre XODUS_BUILD=<xodus>/target/debug \\
        python3 tests/cloud_saves_end_to_end.py

A client that is built like that signs in nobody and never talks to Xbox.
"""

import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest
import urllib.request

import cloud_saves_fixture as fixture

BINARY = Path(os.environ.get("FERESTRE_BINARY", "target/debug/ferestre")).resolve()
BUILD = Path(os.environ.get("XODUS_BUILD", "target/debug")).resolve()
PRODUCT, NAME, SLUG = "9TESTSAVES00", "Cloud Saves Fixture", "cloud-saves-fixture"
ASKED = 6
# Longer than the client's block of 1 MiB, and all bytes.
LARGE = bytes(range(256)) * 5000
ONE = {"slot1": {"data": b"one", "large": LARGE}, "options": {"data": b"loud"}}
TWO = {"slot1": {"data": b"two", "large": LARGE}, "world/2": {"data": b"new"}}
THREE = {"slot1": {"data": b"three", "large": LARGE[1:]}, "world/2": {"data": b""}}


class Service:
    """The stand-in for Xbox's storage, a program of the client's sources."""

    def __init__(self):
        self.process = subprocess.Popen([BUILD / "saves-stand-in"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        text=True)
        self.url = self.process.stdout.readline().strip()

    def ask(self, what, body=None):
        data = None if body is None else json.dumps(body).encode()
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(urllib.request.Request(f"{self.url}/_test/{what}", data=data), timeout=20) as answer:
            return json.load(answer)

    def rule(self, method, target, action, skip=0):
        self.ask("rule", {"method": method, "target": target, "action": action, "skip": skip})

    def requests(self):
        return [(it["method"], it["path"]) for it in self.ask("state")["requests"]]

    def saves(self):
        spaces = self.ask("state")["spaces"]
        return {it["name"]: {name: base64.b64decode(content) for name, content in it["blobs"].items()}
                for space in spaces for it in space["containers"]}

    def close(self):
        self.process.stdin.close()
        self.process.wait(10)
        self.process.stdout.close()


class Device:
    def __init__(self, home, service):
        self.home = home
        self.env = fixture.make_home(home, PRODUCT, NAME, SLUG)
        fixture.write(home / "bin/gdbus", f'#!/bin/sh\nprintf "%s\\n" "$@" >> {home}/notified\n', True)
        self.env.update(
            PATH=f"{home}/bin:{os.environ['PATH']}", FERESTRE_TEST_REAL_CLIENT=str(BUILD / "xodus-cli"),
            XODUS_SAVES_TEST_URL=service.url, XODUS_SAVES_TEST_OWNER=fixture.OWNER,
            # A credential store that is asked for would fail here.
            DBUS_SESSION_BUS_ADDRESS=f"unix:path={home}/no-bus")
        for display in ("DISPLAY", "WAYLAND_DISPLAY"):
            self.env.pop(display, None)
        fixture.set_mode(home, "sync")

    def start(self, saves=None, *args, **more):
        if saves is not None:
            more["saves"] = fixture.packed(saves)
        fixture.write(self.home / "play.json", json.dumps(more))
        for old in ("game-saw.json", "end-game"):
            (self.home / old).unlink(missing_ok=True)
        with open(self.home / "stderr", "w") as stderr:
            return subprocess.Popen([BINARY, "run", PRODUCT, *args], env=dict(self.env, FERESTRE_LAUNCH_ID="test"),
                                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr,
                                    start_new_session=True)

    def said(self):
        return (self.home / "stderr").read_text()

    def events(self):
        lines = [line for line in self.said().splitlines() if line.startswith(":: saves ")]
        return [json.loads(line.removeprefix(":: saves ")) for line in lines]

    def until_it_runs(self, launch):
        until = time.monotonic() + 60
        while not (self.home / "game-started").exists():
            assert launch.poll() is None and time.monotonic() < until, self.said()
            time.sleep(.02)

    def play(self, saves=None, *args, code=0, **more):
        """One game from start to end. Returns the saves that it found."""
        status = self.start(saves, *args, **more).wait(120)
        assert status == code, f"{status}: {self.said()}"
        saw = self.home / "game-saw.json"
        return fixture.unpacked(json.loads(saw.read_text())) if saw.exists() else None

    def asked(self):
        """The question that ended the last launch."""
        question = self.events()[-1]
        assert question["event"] == "ask", self.said()
        return question

    def answer(self, answer, saves=None):
        return self.play(saves, "--saves", answer, "--saves-token", self.asked()["token"])

    def here(self):
        made = [pfx.parent for pfx in (self.home / "games").rglob("pfx")]
        return fixture.saves_here(made[0]) if made else {}

    def saves(self, *args):
        done = subprocess.run([BINARY, "--json", "saves", *args], env=self.env, capture_output=True, text=True,
                              stdin=subprocess.DEVNULL, timeout=120)
        assert done.returncode == 0, done.stderr + done.stdout
        return json.loads(done.stdout) if done.stdout.startswith("{") else done.stdout

    def end(self):
        subprocess.run(["pkill", "-f", str(self.home / "client/xodus-service")], check=False)


class EndToEnd(unittest.TestCase):
    def setUp(self):
        for program in (BINARY, BUILD / "xodus-cli", BUILD / "saves-stand-in"):
            if not program.is_file():
                self.fail(f"{program} is not there; see the top of this file")
        self.service = Service()
        self.addCleanup(self.service.close)
        self.one, self.two = self.device(), self.device()

    def device(self):
        scratch = tempfile.TemporaryDirectory(prefix="ferestre-saves-", dir="/var/tmp")
        self.addCleanup(scratch.cleanup)
        device = Device(Path(scratch.name), self.service)
        self.addCleanup(device.end)
        return device

    def tearDown(self):
        self.assertEqual(self.service.ask("state")["faults"], [], "a request that the service would not take")
        self.assertFalse(any(space["locked"] for space in self.service.ask("state")["spaces"]), "a lock was left")

    def all_have(self, saves):
        self.assertEqual(self.service.saves(), saves)
        for device in (self.one, self.two):
            self.assertEqual(device.here(), saves)

    def test_two_pcs_in_turn(self):
        self.assertEqual(self.one.play(ONE), {})
        self.assertEqual(self.service.saves(), ONE)
        self.assertEqual(self.two.play(TWO), ONE)
        self.assertEqual(self.service.saves(), TWO, "one save changed, one new, one deleted")
        self.assertEqual(self.one.play(THREE), TWO)
        self.assertEqual(self.two.play(), THREE)
        self.all_have(THREE)
        # Nothing new: one look before and one after, and nothing is written.
        self.service.ask("forget", {})
        self.assertEqual(self.two.play(), THREE)
        writes = [it for it in self.service.requests() if it[0] != "GET" and not it[1].endswith("/lock")]
        self.assertEqual(writes, [])

    def test_only_what_changed_is_sent(self):
        self.one.play(ONE)
        self.service.ask("forget", {})
        self.one.play({**ONE, "options": {"data": b"quiet"}})
        self.assertFalse([it for it in self.service.requests() if "slot1" in it[1] and it[0] != "GET"])
        self.assertEqual(self.service.saves()["options"], {"data": b"quiet"})

    def test_both_were_played_without_the_other(self):
        for answer, kept, other in (("use-cloud", TWO, THREE), ("use-pc", THREE, TWO)):
            with self.subTest(answer):
                self.one.play(ONE)
                self.two.play()
                self.all_have(ONE)
                # The second PC has no connection.
                self.two.env["XODUS_SAVES_TEST_URL"] = "http://127.0.0.1:9"
                self.assertEqual(self.two.play(THREE), ONE)
                self.assertEqual(self.two.events()[-1]["event"], "waiting")
                self.two.env["XODUS_SAVES_TEST_URL"] = self.service.url
                self.one.play(TWO)
                self.assertIsNone(self.two.play(code=ASKED), "the game waits for an answer")
                self.assertEqual(self.two.asked()["question"], "choose")
                self.assertEqual((self.two.here(), self.service.saves()), (THREE, TWO), "asking changes nothing")
                self.assertEqual(self.two.answer(answer), kept)
                self.one.play()
                self.all_have(kept)
                # The one that was not taken is a backup, and can come back.
                copies = [it["number"] for it in self.two.saves("backups", PRODUCT)["backups"]]
                came_back = False
                for number in copies:
                    self.two.saves("restore", PRODUCT, str(number))
                    came_back = came_back or self.two.here() == other
                self.assertTrue(came_back, "the other save is among the backups")
                self.two.play(ONE)
                self.one.play()
                self.all_have(ONE)

    def test_both_play_at_the_same_time(self):
        self.one.play(ONE)
        self.two.play()
        for _ in range(3):
            games = [self.one.start(TWO, waits=True)]
            self.one.until_it_runs(games[0])
            games.append(self.two.start(THREE, waits=True))
            self.two.until_it_runs(games[1])
            # Both end, and upload, at once.
            for device in (self.one, self.two):
                fixture.write(device.home / "end-game", "")
            self.assertEqual([game.wait(120) for game in games], [0, 0], self.one.said() + self.two.said())
            cloud = self.service.saves()
            self.assertIn(cloud, (TWO, THREE), "one whole save, and no mixture")
            first, second = (self.one, self.two) if cloud == TWO else (self.two, self.one)
            self.assertEqual(second.here(), THREE if cloud == TWO else TWO, "the other PC still has its own")
            second.play(code=ASKED)
            self.assertEqual(second.asked()["question"], "choose")
            second.answer("use-pc")
            self.assertEqual(first.play(ONE), second.here())
            second.play()
            self.all_have(ONE)

    def test_another_device_has_the_lock(self):
        self.one.play(ONE)
        self.service.ask("give-lock-away", {})
        self.assertIsNone(self.one.play(code=ASKED))
        self.assertEqual(self.one.asked()["question"], "elsewhere")
        self.assertEqual(self.one.answer("skip", TWO), ONE)
        self.assertEqual(self.service.saves(), ONE)
        self.service.ask("free-lock", {})
        self.assertEqual(self.one.play(), TWO)
        self.assertEqual(self.service.saves(), TWO)

    def test_an_upload_is_cut_off_at_every_request(self):
        """After each the next sync ends with the same save on both sides."""
        self.one.play(ONE)
        for action in ("drop", "lose-answer"):
            for number in range(40):
                during = f"{action} at request {number}"
                fresh = {**TWO, "slot1": {"data": during.encode()}}
                self.one.play(ONE)
                self.assertEqual(self.service.saves(), ONE)
                self.service.ask("forget", {})
                self.service.rule("", "", action, skip=number)
                # The first requests are those before the game.
                self.one.play(fresh)
                state = self.service.ask("state")
                self.assertEqual(state["faults"], [], during)
                self.service.ask("forget", {})
                self.assertEqual(self.one.here(), fresh, f"{during}: the save on this PC stays")
                # Its own lock may still be there, and is taken again.
                self.assertEqual(self.one.play(), fresh, during)
                self.assertEqual(self.service.saves(), fresh, during)
                if len(state["requests"]) <= number:
                    break
            else:
                self.fail("a sync of more than 40 requests")

    def test_saves_that_were_all_deleted_elsewhere_are_a_question(self):
        self.one.play(ONE)
        self.two.play({})
        self.assertEqual(self.service.saves(), ONE, "deleting everything is asked about first")
        self.assertIsNone(self.two.play(code=ASKED))
        self.two.answer("use-pc")
        # The service says now what it says of a game that never saved.
        self.assertEqual(self.service.saves(), {})
        self.assertIsNone(self.one.play(code=ASKED))
        question = self.one.asked()
        self.assertEqual((question["question"], question["cloud"]), ("choose", None))
        self.assertEqual(self.one.here(), ONE)
        self.one.answer("use-pc")
        self.assertEqual(self.two.play(), ONE)
        self.all_have(ONE)

    def test_compressed_bytes_replace_no_save(self):
        self.one.play(ONE)
        self.two.play()
        self.one.play(TWO)
        self.service.ask("settings", {"gzip": "counted"})
        self.assertEqual(self.two.play(), ONE, "the game starts with the save of this PC")
        self.assertEqual((self.two.here(), self.service.saves()), (ONE, TWO))
        self.service.ask("settings", {})
        self.assertEqual(self.two.play(), TWO)
        self.all_have(TWO)

    def test_a_look_and_a_copy_only_read(self):
        self.one.play(ONE)
        fixture.set_mode(self.two.home, "off")
        self.service.ask("forget", {})
        look = self.two.saves("look", PRODUCT)
        self.assertEqual(sorted(it["name"] for it in look["saves"]), sorted(ONE), look)
        self.two.saves("copy", PRODUCT, "--into", str(self.two.home / "copy"))
        requests = self.service.requests()
        self.assertTrue(requests and all(method == "GET" for method, _ in requests), requests)
        contents = {path.read_bytes() for path in (self.two.home / "copy").rglob("*") if path.is_file()}
        self.assertLessEqual({content for parts in ONE.values() for content in parts.values()}, contents)
        self.assertEqual((self.two.here(), self.service.saves()), ({}, ONE))


if __name__ == "__main__":
    unittest.main()
