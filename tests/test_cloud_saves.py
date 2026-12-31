#!/usr/bin/env python3
"""`ferestre run` and `ferestre saves` with a game's saves in a stand-in cloud.

The shipped CLI starts a Store game through the shipped scripts. The client is a
script with a cloud in a file, and it is the game too: it reads the saves that
are there, may save, and holds the lock that tells that Wine runs. What is
checked is what a player would lose otherwise: that the cloud's save is there
before the game starts, that a new one is uploaded once Wine has ended and not
before, that both survive a crash of the game or of the launcher and a question
that nobody can answer, and that no trouble with the cloud keeps a game from
starting or changes its exit status.

Everything lives in a throwaway HOME under /var/tmp. Nothing here can reach
Xbox, a keyring or a real save.

    FERESTRE_BINARY=target/debug/ferestre python3 tests/test_cloud_saves.py
"""

import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time
import unittest

import cloud_saves_fixture as fixture

BINARY = Path(os.environ.get("FERESTRE_BINARY", "target/debug/ferestre")).resolve()
PRODUCT, NAME, SLUG = "9TESTSAVES00", "Cloud Saves Fixture", "cloud-saves-fixture"
ASKED = 6
ONE = {"slot1": {"data": b"from the console", "thumb": b"picture"}}
TWO = {"slot1": {"data": b"saved on this PC", "thumb": b"picture"}, "slot2": {"data": b"new"}}


class CloudSaves(unittest.TestCase):
    def setUp(self):
        if not BINARY.is_file():
            self.fail(f"{BINARY} is not there; cargo build -p ferestre-cli")
        scratch = tempfile.TemporaryDirectory(prefix="ferestre-saves-", dir="/var/tmp")
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.env = fixture.make_home(self.home, PRODUCT, NAME, SLUG)
        # Notifications go to this file, never to a desktop.
        fixture.write(self.home / "bin/gdbus", f'#!/bin/sh\nprintf "%s\\n" "$@" >> {self.home}/notified\n', True)
        self.env.update(PATH=f"{self.home}/bin:{os.environ['PATH']}",
                        DBUS_SESSION_BUS_ADDRESS=f"unix:path={self.home}/no-bus")
        for display in ("DISPLAY", "WAYLAND_DISPLAY"):
            self.env.pop(display, None)
        self.addCleanup(self.end_service)
        self.cloud = fixture.Cloud(self.home)
        fixture.set_mode(self.home, "sync")

    @property
    def prefix(self):
        """The Player's own, once a launch has made it."""
        made = [pfx.parent for pfx in (self.home / "games").rglob("pfx")]
        return made[0] if made else self.home / "none"

    def end_service(self):
        subprocess.run(["pkill", "-f", str(self.home / "client/xodus-service")], check=False)

    def play(self, saves=None, **more):
        """What the game will do."""
        if saves is not None:
            more["saves"] = fixture.packed(saves)
        fixture.write(self.home / "play.json", json.dumps(more))

    def start(self, *args, window=False):
        env = dict(self.env, FERESTRE_LAUNCH_ID="test-1") if window else self.env
        self.stderr = open(self.home / "stderr", "w+")
        self.addCleanup(self.stderr.close)
        run = subprocess.Popen([BINARY, "run", PRODUCT, *args], env=env, start_new_session=True,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=self.stderr)
        self.addCleanup(lambda: run.poll() is None and (run.kill(), run.wait()))
        return run

    def run_game(self, *args, window=False, code=0):
        for old in ("game-saw.json", "client.log"):
            (self.home / old).unlink(missing_ok=True)
        run = self.start(*args, window=window)
        self.assertEqual(run.wait(60), code, self.said())
        return self.said()

    def said(self):
        return (self.home / "stderr").read_text()

    def events(self):
        lines = [line for line in self.said().splitlines() if line.startswith(":: saves ")]
        return [json.loads(line.removeprefix(":: saves ")) for line in lines]

    def saves(self, *args, code=0, json_too=False):
        json_args = ["--json"] if json_too else []
        done = subprocess.run([BINARY, *json_args, "saves", *args], env=self.env, capture_output=True, text=True,
                              stdin=subprocess.DEVNULL, timeout=60)
        self.assertEqual(done.returncode, code, done.stderr + done.stdout)
        return json.loads(done.stdout) if json_too and code == 0 else done.stdout + done.stderr

    def until(self, what, condition):
        deadline = time.monotonic() + 30
        while not condition():
            self.assertLess(time.monotonic(), deadline, f"{what}: {self.said()}")
            time.sleep(.02)

    def saw(self):
        path = self.home / "game-saw.json"
        return fixture.unpacked(json.loads(path.read_text())) if path.exists() else None

    def here(self):
        return fixture.saves_here(self.prefix)

    def calls(self, *start):
        return fixture.client_calls(self.home, *start)

    def put_in_cloud(self, saves):
        for name, parts in saves.items():
            self.cloud.store(name, parts)

    def both_have(self, saves):
        self.assertEqual(self.here(), saves)
        self.assertEqual(self.cloud.saves(), saves)

    def synced(self):
        """A first run after which both sides have ONE."""
        self.put_in_cloud(ONE)
        self.play()
        self.run_game()
        self.both_have(ONE)

    def test_nothing_is_done_until_it_is_turned_on(self):
        (self.home / "config/ferestre/cloud-saves.json").unlink()
        self.put_in_cloud(ONE)
        self.play(TWO)
        for mode in (None, "off", "sync"):
            if mode:
                fixture.set_mode(self.home, mode, [PRODUCT] if mode == "sync" else [])
            self.run_game()
            self.assertEqual(self.calls("saves"), [])
            self.assertEqual(self.cloud.saves(), ONE)
            self.assertNotIn(":: saves", self.said())
            self.assertNotIn("Xbox cloud", self.said())
        self.assertFalse((self.home / "state/ferestre/save-backups").exists())

    def test_the_save_comes_before_the_game_and_goes_after_wine(self):
        self.put_in_cloud(ONE)
        self.play(TWO, wine_stays=1.5)
        self.run_game(window=True)
        self.assertEqual(self.saw(), ONE)
        self.both_have(TWO)
        kinds = [event["event"] for event in self.events()]
        self.assertEqual([kind for i, kind in enumerate(kinds) if kind != kinds[i - 1] or i == 0],
                         ["checking", "downloading", "synced", "checking", "uploading", "synced"])
        log = [json.loads(line) for line in (self.home / "client.log").read_text().splitlines()]
        order = [entry.get("wine") or " ".join(entry["args"][:2]) for entry in log
                 if "wine" in entry or entry["args"][0] in ("saves", "run")]
        self.assertEqual([it if not it.startswith("run") else "run" for it in order],
                         ["saves list", "saves fetch", "run", "ends", "saves list", "saves push"])
        # As the Player, never as the account that owns the game.
        self.assertEqual({call["profile"] for call in self.calls("saves")}, {fixture.PLAYER})
        self.assertIn("--lock", self.calls("saves")[0]["args"])
        # What stayed the same is not sent again.
        first = next(it for it in self.cloud.containers() if it["name"] == "slot1")
        self.assertEqual(len(first["blobs"]), 2)

    def test_nothing_private_is_said(self):
        self.put_in_cloud(ONE)
        self.play(TWO)
        for window in (False, True):
            said = self.run_game(window=window)
            log = (self.home / f"games/{SLUG}-launch.log")
            said += log.read_text() if log.exists() else ""
            for private in (fixture.OWNER, "slot1", fixture.PLAYER, "b" * 64, fixture.SCID.hex.upper()):
                self.assertNotIn(private, said)

    def test_an_unchanged_save_is_not_sent(self):
        self.synced()
        self.run_game()
        self.assertEqual([call["args"][1] for call in self.calls("saves")], ["list"])

    def test_the_exit_status_is_the_games_and_a_crash_loses_no_save(self):
        self.synced()
        self.play(TWO, code=3)
        self.run_game(code=3)
        self.both_have(TWO)
        # Nor does trouble with the upload change it.
        self.play(ONE, code=0)
        fixture.write(self.home / "saves-push.json", json.dumps({"code": "quota"}))
        self.run_game()
        self.assertEqual((self.here(), self.cloud.saves()), (ONE, TWO))
        self.assertIn("Xbox cloud is full", self.saves("status", PRODUCT))

    def test_a_cloud_in_trouble_keeps_no_game_from_starting(self):
        self.synced()
        for code in ("network", "forbidden", "bad-response", "throttled", "sign-in-expired"):
            with self.subTest(code=code):
                fixture.write(self.home / "saves-list.json", json.dumps({"code": code}))
                self.play(TWO)
                self.run_game(window=True)
                self.assertEqual(self.cloud.saves(), ONE)
        # Refused is refused: it is not asked again and again.
        self.run_game()
        self.assertEqual(self.calls("saves"), [])
        (self.home / "saves-list.json").unlink()
        self.play()
        self.run_game()
        self.assertEqual(self.calls("saves"), [])
        # But it is when the player asks.
        self.saves("sync", PRODUCT)
        self.both_have(TWO)

    def test_a_cut_upload_is_gone_on_with_and_asks_nothing(self):
        self.synced()
        three = {"slot1": {"data": b"1"}, "slot2": {"data": b"2"}, "slot3": {"data": b"3"}}
        self.play(three)
        fixture.write(self.home / "saves-push.json", json.dumps({"cut_after": 1}))
        self.run_game(window=True)
        # A part of it is there, and another device would play on with that.
        self.assertEqual(self.events()[-1], {"event": "waiting", "why": "partly"})
        self.assertIn("before you play on another device", self.saves("status", PRODUCT))
        self.assertNotIn(self.cloud.saves(), (ONE, three))
        (self.home / "saves-push.json").unlink()
        self.play()
        self.run_game(window=True)
        self.both_have(three)

    def test_a_launcher_that_was_killed_uploads_at_the_next_start(self):
        self.synced()
        self.play(TWO, waits=True)
        run = self.start()
        self.until("the game", (self.home / "game-started").exists)
        run.kill()
        run.wait()
        (self.home / "end-game").touch()
        self.until("the save", lambda: self.here() == TWO)
        self.until("the end of Wine", lambda: any("wine" in line for line in
                                                  (self.home / "client.log").read_text().splitlines()[-1:]))
        self.assertEqual(self.cloud.saves(), ONE)
        self.play()
        self.run_game()
        self.both_have(TWO)

    def test_stop_ends_the_game_and_a_second_one_the_upload(self):
        self.synced()
        self.play(TWO, waits=True)
        fixture.write(self.home / "saves-push.json", json.dumps({"until_closed": True}))
        run = self.start(window=True)
        self.until("the game", (self.home / "game-started").exists)
        (self.home / "end-game").touch()
        self.until("the upload", (self.home / "saves-push-waits").exists)
        time.sleep(.3)
        self.assertIsNone(run.poll(), "the upload was not waited for")
        run.send_signal(signal.SIGTERM)
        self.assertEqual(run.wait(30), 0, self.said())
        self.assertEqual(self.events()[-1], {"event": "waiting", "why": "stopped"})
        self.assertEqual(self.cloud.saves(), ONE)
        for name in ("saves-push.json", "end-game"):
            (self.home / name).unlink()
        self.play()
        self.run_game()
        self.both_have(TWO)

    def test_the_stop_that_ends_the_game_does_not_end_the_upload(self):
        self.synced()
        # The game saves and ends on its own a moment after the signal.
        self.play(TWO, waits=True)
        run = self.start(window=True)
        self.until("the game", (self.home / "game-started").exists)
        (self.home / "end-game").touch()
        run.send_signal(signal.SIGTERM)
        run.wait(60)
        if self.here() == TWO:  # else it was ended before it could save
            self.assertEqual(self.cloud.saves(), TWO, self.said())
        else:
            self.assertEqual((self.here(), self.cloud.saves()), (ONE, ONE))

    def end_login(self):
        """A login whose systemd says that it ends, once there is a file `ending`."""
        fixture.write(self.home / "bin/systemctl", f"""#!/bin/sh
case "$*" in
*graphical-session.target*) test -e {self.home}/ending && echo ActiveState=inactive || echo ActiveState=active;;
*is-system-running*) echo running;;
*) exit 1;;
esac
""", True)

    def test_an_upload_does_not_hold_up_the_end_of_the_login(self):
        self.synced()
        self.end_login()
        for is_late in (False, True):
            with self.subTest(is_late=is_late):
                for old in ("end-game", "ending", "saves-push-waits"):
                    (self.home / old).unlink(missing_ok=True)
                self.play(TWO, waits=True)
                fixture.write(self.home / "saves-push.json", json.dumps({"until_closed": True}))
                run = self.start(window=True)
                self.until("the game", (self.home / "game-started").exists)
                if is_late:
                    (self.home / "end-game").touch()
                    self.until("the upload", (self.home / "saves-push-waits").exists)
                    (self.home / "ending").touch()
                else:
                    (self.home / "ending").touch()
                    (self.home / "end-game").touch()
                self.assertEqual(run.wait(10), 0, self.said())
                self.assertEqual((self.home / "saves-push-waits").exists(), is_late)
                self.assertEqual(self.events()[-1], {"event": "waiting", "why": "stopped"})
                self.assertEqual((self.here(), self.cloud.saves()), (TWO, ONE))
                # The next login does it.
                (self.home / "ending").unlink()
                (self.home / "saves-push.json").unlink()
                self.play(ONE)
                self.run_game()
                self.assertEqual(self.saw(), TWO)
                self.both_have(ONE)

    def test_a_game_that_nobody_known_has_played_is_asked_about(self):
        # Without roles the accounts share one prefix.
        (self.home / "config/ferestre/account-roles.json").unlink()
        profiles = json.loads((self.home / "profiles.json").read_text())
        profiles["default_profile"] = fixture.PLAYER
        fixture.write(self.home / "profiles.json", json.dumps(profiles))
        self.synced()
        (self.home / "no-profiles").touch()
        self.play(TWO)
        self.run_game()
        self.assertEqual(self.here(), TWO)
        (self.home / "no-profiles").unlink()
        self.play()
        self.run_game(window=True, code=ASKED)
        self.assertEqual(self.events()[-1]["question"], "choose")
        self.assertEqual(self.cloud.saves(), ONE)

    def test_a_folder_that_cannot_be_written_is_said_without_its_name(self):
        self.synced()
        self.cloud.store("slot3", {"data": b"from the console"})
        root = fixture.wgs_root(self.prefix)
        leaf = fixture.the_leaf(root)
        leaf.chmod(0o500)
        self.addCleanup(leaf.chmod, 0o700)
        self.play()
        said = self.run_game()
        self.assertIn("the saves were not synced", said)
        self.assertNotIn(fixture.SCID.hex.upper(), said)
        self.assertNotIn(fixture.OWNER, said)

    def test_stop_before_the_start_starts_nothing(self):
        self.put_in_cloud(ONE)
        fixture.write(self.home / "saves-list.json", json.dumps({"until_closed": True}))
        run = self.start(window=True)
        self.until("the question to the cloud", (self.home / "saves-list-waits").exists)
        run.send_signal(signal.SIGTERM)
        self.assertEqual(run.wait(30), 128 + signal.SIGTERM, self.said())
        self.assertIsNone(self.saw())

    def test_two_saves_are_a_question_and_the_answer_counts_for_them_only(self):
        self.synced()
        other = {"slot1": {"data": b"played on the console"}}
        self.play(TWO)
        fixture.write(self.home / "saves-list.json", json.dumps({"code": "network"}))
        self.run_game()
        (self.home / "saves-list.json").unlink()
        self.cloud.store("slot1", other["slot1"])

        self.run_game(window=True, code=ASKED)
        self.assertIsNone(self.saw(), "the game was started")
        ask = self.events()[-1]
        self.assertEqual((ask["event"], ask["question"]), ("ask", "choose"))
        self.assertEqual(ask["local"]["size"], sum(len(c) for p in TWO.values() for c in p.values()))
        self.assertLess(abs(ask["cloud"]["time"] - time.time()), 600)
        self.assertEqual((self.here(), self.cloud.saves()), (TWO, other))

        # The console saves again: the answer was about another save.
        other = {"slot1": {"data": b"played on the console, and on"}}
        self.cloud.store("slot1", other["slot1"])
        answer = ("--saves", "use-cloud", "--saves-token", ask["token"])
        self.run_game(*answer, window=True, code=ASKED)
        token = self.events()[-1]["token"]
        self.assertNotEqual(token, ask["token"])
        self.play()
        self.run_game("--saves", "use-cloud", "--saves-token", token, window=True)
        self.assertEqual(self.saw(), other)
        self.both_have(other)

        # The other one is in a backup, and comes back as a new change.
        backups = self.saves("backups", PRODUCT, json_too=True)["backups"]
        mine = [it for it in backups if it["why"] == "choice" and it["side"] == "pc"]
        self.assertEqual(len(mine), 1, backups)
        self.saves("restore", PRODUCT, str(mine[0]["number"]))
        self.assertEqual((self.here(), self.cloud.saves()), (TWO, other))
        self.run_game(window=True)
        self.assertEqual(self.saw(), TWO)
        self.both_have(TWO)

    def test_from_steam_nobody_is_asked_and_both_saves_stay(self):
        self.synced()
        fixture.set_mode(self.home, "off")
        self.play(TWO)
        self.run_game()
        fixture.set_mode(self.home, "sync")
        self.cloud.store("slot1", {"data": b"played on the console"})
        there = self.cloud.saves()
        self.play()
        self.run_game()
        self.assertEqual(self.saw(), TWO)
        self.assertEqual((self.here(), self.cloud.saves()), (TWO, there))
        self.assertIn(f"{NAME} has two different saves", (self.home / "notified").read_text())
        self.assertNotIn("push", [call["args"][1] for call in self.calls("saves")])

    def test_saves_from_before_are_not_uploaded_without_asking(self):
        fixture.set_mode(self.home, "off")
        self.play(TWO)
        self.run_game()
        fixture.set_mode(self.home, "sync")
        self.run_game(window=True, code=ASKED)
        ask = self.events()[-1]
        self.assertEqual((ask["question"], ask["cloud"]), ("owner", None))
        self.assertEqual(self.cloud.saves(), {})
        self.run_game("--saves", "mine", "--saves-token", ask["token"], window=True)
        self.both_have(TWO)

    def test_skip_plays_once_without_syncing(self):
        self.synced()
        self.play(TWO)
        self.run_game("--saves", "skip")
        self.assertEqual(self.calls("saves"), [])
        self.assertEqual((self.here(), self.cloud.saves()), (TWO, ONE))
        self.play()
        self.run_game()
        self.both_have(TWO)

    def test_a_playfab_game_is_left_alone(self):
        (self.home / f"games/{SLUG}/PlayFabGameSave.dll").write_bytes(b"MZ")
        self.put_in_cloud(ONE)
        self.play(TWO)
        self.run_game()
        self.assertEqual(self.calls("saves"), [])
        self.assertEqual(self.cloud.saves(), ONE)
        self.assertIn("The game syncs its own saves", self.said())

    def test_a_client_without_the_commands_is_not_asked(self):
        profiles = json.loads((self.home / "profiles.json").read_text())
        profiles["capabilities"].remove("cloud-saves-v1")
        fixture.write(self.home / "profiles.json", json.dumps(profiles))
        self.play(TWO)
        self.run_game()
        self.assertEqual(self.calls("saves"), [])
        self.assertIn("Update the Xodus client", self.said())

    def test_look_and_copy_change_nothing(self):
        fixture.set_mode(self.home, "off")
        self.put_in_cloud(ONE)
        self.assertIn("slot1", self.saves("look", PRODUCT))
        found = self.saves("look", PRODUCT, json_too=True)
        self.assertEqual([it["name"] for it in found["saves"]], ["slot1"])
        into = self.home / "copy"
        self.saves("copy", PRODUCT, "--into", str(into))
        folder, = (into / "wgs").iterdir()
        self.assertEqual(folder.name, fixture.leaf_name(fixture.OWNER))
        self.assertEqual(fixture.read_saves(folder), ONE)
        self.assertIn("not empty", self.saves("copy", PRODUCT, "--into", str(into), code=1))
        for call in self.calls("saves"):
            self.assertNotIn("--lock", call["args"])
            self.assertIn(call["args"][1], ("list", "fetch"))
        for made in (self.prefix, self.home / "state/ferestre/cloud-saves",
                     self.home / "state/ferestre/save-backups"):
            self.assertFalse(made.exists(), f"{made} was made")

    def test_modes(self):
        self.assertEqual(self.saves("mode").strip(), "sync")
        self.saves("mode", "download")
        self.put_in_cloud(ONE)
        self.play(TWO)
        self.run_game()
        self.assertEqual((self.saw(), self.here(), self.cloud.saves()), (ONE, TWO, ONE))
        self.assertIn("only downloads are turned on", self.saves("status", PRODUCT))
        self.saves("mode", "off", "--for", PRODUCT)
        self.assertEqual(self.saves("mode", "--for", SLUG).strip(), "off")
        self.assertIn("turned off", self.saves("status", PRODUCT))
        self.saves("mode", "sync", "--for", PRODUCT)
        self.saves("mode", "sync")
        self.saves("sync", PRODUCT)
        self.both_have(TWO)
        self.assertIn("Saves synced", self.saves("status", PRODUCT))
        self.saves("mode", "always", code=2)

    def test_sync_waits_for_the_game_and_asks_in_a_terminal(self):
        self.synced()
        self.play(TWO, waits=True)
        run = self.start()
        self.until("the game", (self.home / "game-started").exists)
        self.saves("sync", PRODUCT, code=1)
        self.saves("restore", PRODUCT, "1", code=1)
        self.cloud.store("slot1", {"data": b"played on the console"})
        (self.home / "end-game").touch()
        run.wait(60)
        self.assertEqual(self.here(), TWO)
        said = self.saves("sync", PRODUCT, code=ASKED)
        self.assertIn("--saves use-pc --saves-token", said)
        token = said.split("--saves-token ")[1].split()[0]
        self.saves("sync", PRODUCT, "--saves", "use-pc", "--saves-token", token)
        self.both_have(TWO)

    def test_a_sync_that_failed_says_so_with_its_status(self):
        self.synced()
        fixture.write(self.home / "saves-list.json", json.dumps({"code": "network"}))
        said = self.saves("sync", PRODUCT, code=1)
        self.assertIn("were not compared", said)
        self.assertNotIn("Playing", said)
        (self.home / "saves-list.json").unlink()
        self.saves("sync", PRODUCT)

    def test_an_unchanged_save_is_not_said_to_be_synced_unseen(self):
        self.synced()
        fixture.write(self.home / "saves-list.json", json.dumps({"code": "network"}))
        self.run_game(window=True)
        self.assertEqual(self.events()[-1], {"event": "local", "why": "not-compared"})

    def test_a_cloud_that_lost_all_saves_is_a_question(self):
        self.synced()
        self.cloud.keep([])
        self.run_game(window=True, code=ASKED)
        ask = self.events()[-1]
        self.assertEqual((ask["question"], ask["cloud"]), ("choose", None))
        self.run_game("--saves", "use-pc", "--saves-token", ask["token"], window=True)
        self.both_have(ONE)

    def test_a_damaged_save_is_kept_and_not_uploaded(self):
        self.synced()
        index = fixture.the_leaf(fixture.wgs_root(self.prefix)) / "containers.index"
        index.write_bytes(index.read_bytes()[:-3])
        self.play()
        self.run_game(window=True, code=ASKED)
        ask = self.events()[-1]
        self.assertEqual((ask["question"], ask["local"]), ("damaged", None))
        self.run_game("--saves", "use-cloud", "--saves-token", ask["token"], window=True)
        self.both_have(ONE)
        kept = self.saves("backups", PRODUCT, json_too=True)["backups"]
        self.assertTrue(any(not it["readable"] for it in kept), kept)

    def test_a_wrong_answer_is_a_usage_error(self):
        for args in (["--saves", "yes"], ["--saves", "use-pc"], ["--saves-token", "a" * 64]):
            self.run_game(*args, code=2)
            self.assertIsNone(self.saw())


if __name__ == "__main__":
    unittest.main()
