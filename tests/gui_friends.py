#!/usr/bin/env python3
"""The Friends page through the real window and the model it shares with the bar.

The client is a script. Its `social` commands are the ones of
crates/ferestre-core/tests/fixtures/fake-social-v2.py: two invented accounts,
Anna and Ben, who each have friends, requests and chats that change when the
window changes them, and answers that can be slow or wrong. Xbox's page opens in
a stand-in for a browser that only writes down how it was started. No token, no
network, no keyring.

    tests/gui_friends.py [--binary target/debug/ferestre-gui] [--narrow | --controller | --sign-out]
"""
import argparse
import fcntl
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time

import gui_smoke as s
from controller_driver import Driver, focus, start_window_manager
from gui_controller import SDL

REPO = Path(__file__).resolve().parent.parent
FAKE = REPO / "crates/ferestre-core/tests/fixtures/fake-social-v2.py"
# Or the client's own code, see docs/TESTING.md.
SOCIAL = FAKE.with_name("real-social-client.py") if os.environ.get("FERESTRE_TEST_XODUS") else FAKE
ANNA, BEN = "ab" * 16, "cd" * 16
CAPABILITIES = ("store-player-accounts", "social-v2", "send-message-v1", "social-search-v1", "add-friend-v1",
                "chat-session-v1")

CLIENT = r'''#!/usr/bin/env python3
import json,os,sys,time
from pathlib import Path
root=Path(os.environ['FERESTRE_TEST_HOME']);args=sys.argv[1:]
profile=os.environ.get('XODUS_ACCOUNT_PROFILE','ab'*16)
if '--profile' in args:
 i=args.index('--profile');profile=args[i+1];args=args[:i]+args[i+2:]
profiles=json.loads((root/'profiles.json').read_text())
one=next((p for p in profiles['profiles'] if p['id']==profile),None)
command=args[0]
if command=='migrate-accounts':print('{}')
elif command=='account-profiles':
 while (root/'slow-profiles').exists():time.sleep(.1)
 print(json.dumps(profiles))
elif command=='account':
 if one is None or not one['signed_in']:print('not signed in',file=sys.stderr);sys.exit(1)
 print(json.dumps({'gamertag':one['label'],'xuid':'fixture-'+profile[0]}))
elif command=='library':print(json.dumps({'items':[]}))
elif command=='logout':
 (root/'logging-out').write_text(profile)
 if (root/'slow-logout').exists():
  while not (root/'logout-ends').exists():time.sleep(.1)
  if (root/'logout-ends').read_text()=='fails':sys.exit(1)
 one['signed_in']=False
 (root/'profiles.new').write_text(json.dumps(profiles));(root/'profiles.new').replace(root/'profiles.json')
elif command=='social':
 if one is None or not one['signed_in']:
  print(json.dumps({'schema':1,'command':'social '+args[1],'status':'error','code':'signed-out'}));sys.exit(1)
 os.execv(os.environ['FERESTRE_TEST_SOCIAL'],['fake-social-v2.py',str(root/'social'),'--profile',profile,*args])
else:sys.exit(2)
'''

# It gets none of FERESTRE_*: the page takes our own variables out.
BROWSER = '#!/bin/sh\nprintf "%s\\n" "$@" >>"{home}/browser"\nsleep 60\n'


def write(path, text, executable=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    # Whole or not at all: somebody may be reading it.
    part = path.with_name(path.name + ".new")
    part.write_text(text)
    if executable:
        part.chmod(0o755)
    part.replace(path)


class Fixture:
    """A folder with everything the window reads, and the accounts in it."""

    def __init__(self, home, binary):
        self.home, self.binary = home, Path(binary).resolve()
        self.windows = []
        (home / "social").mkdir()
        subprocess.run([FAKE, home / "social", "--init"], check=True)
        self.profiles()
        write(home / "client/xodus-cli", CLIENT, True)
        write(home / "client/xodus-service", "#!/bin/sh\nexit 1\n", True)
        write(home / "client/SERVICE_ID", "0" * 64)
        write(home / "runtime/proton", "#!/bin/sh\nexit 0\n", True)
        write(home / "runtime/version", "0 ferestre-friends-fixture\n")
        write(home / "runtime/files/share/ferestre/capabilities.json", json.dumps({"schema": 1, "capabilities": []}))
        (home / "titles").mkdir()
        (home / "run").mkdir(mode=0o700)

    def profiles(self, *signed_out, capabilities=CAPABILITIES, default=ANNA):
        everyone = [{"id": id, "label": label, "signed_in": label not in signed_out, "legacy_saves": id == ANNA,
                     "save_namespace": id[:2] * 32} for id, label in ((ANNA, "Anna"), (BEN, "Ben"))]
        write(self.home / "profiles.json", json.dumps({"schema": 1, "capabilities": list(capabilities),
              "default_profile": default, "profiles": everyone if default else []}))

    def world(self, change=None):
        path = self.home / "social/world.json"
        world = json.loads(path.read_text())
        if change:
            change(world)
            write(path, json.dumps(world))
        return world

    def faults(self, **rules):
        write(self.home / "social/social.json", json.dumps(rules))

    def asked(self, player=None, command=None):
        """What the client was asked, as [when, player, command, input]."""
        path = self.home / "social/asked"
        lines = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        return [a for a in lines if player in (None, a[1]) and command in (None, a[2])]

    def browser(self, works=True):
        """From now on there is one that Xbox's page can open in. It is the
        desktop's own choice: this computer can have a real one."""
        program = self.home / "bin/chromium"
        if works:
            write(program, BROWSER.format(home=self.home), True)
        write(self.home / "data/applications/chromium.desktop",
              f"[Desktop Entry]\nType=Application\nName=Chromium\nExec={program} %U\n"
              "MimeType=x-scheme-handler/https;\n")
        write(self.home / "config/mimeapps.list",
              "[Default Applications]\nx-scheme-handler/https=chromium.desktop\n")

    def opened(self):
        path = self.home / "browser"
        return path.read_text().splitlines() if path.exists() else []

    def env(self, **extra):
        home = self.home
        env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / "config"),
                   XDG_STATE_HOME=str(home / "state"), XDG_CACHE_HOME=str(home / "cache"),
                   XDG_DATA_HOME=str(home / "data"), XDG_DATA_DIRS="/usr/share", XDG_RUNTIME_DIR=str(home / "run"),
                   XODUS_CLI_DIR=str(home / "client"), XODUS_PROTON_DIR=str(home / "runtime"),
                   XODUS_GAMES_DIR=str(home / "games"), XODUS_STEAM_DIR=str(home / "steam"),
                   FERESTRE_TITLES=str(home / "titles"), FERESTRE_MARKET="US", GTK_A11Y="atspi", GDK_BACKEND="x11",
                   FERESTRE_TEST_HOME=str(home), FERESTRE_TEST_SOCIAL=str(SOCIAL), NO_PROXY="", no_proxy="", TZ="UTC",
                   PATH=f"{home / 'bin'}:{os.environ['PATH']}",
                   FERESTRE_APPLICATION_ID="io.github.icex.ferestre.FriendsTest")
        for name in ("http_proxy", "https_proxy", "all_proxy", "HTTPS_PROXY", "ALL_PROXY"):
            env[name] = "http://127.0.0.1:9"
        for name in ("APPDIR", "APPIMAGE", "XDG_CURRENT_DESKTOP", "FERESTRE_ACCOUNT_ROLES"):
            env.pop(name, None)
        env.update(extra)
        return env

    def start(self, **extra):
        window = Window(self, self.env(**extra))
        self.windows.append(window)
        return window


class Window:
    def __init__(self, fixture, env):
        self.fixture = fixture
        with (fixture.home / "gui.log").open("ab") as log:
            self.process = subprocess.Popen([fixture.binary], env=env, stdout=log, stderr=log)
        self.app = s.find_app(self.process.pid, time.monotonic() + s.TIMEOUT)
        self.frame = self.wait(lambda r: next(iter(s.find_all(r, role="frame")), None), "the window", self.app)

    def wait(self, check, what, root=None):
        return s.wait_for(root or self.frame, check, what, time.monotonic() + s.TIMEOUT)

    def open(self):
        for show in self.nodes(role="button", name="Show navigation"):
            s.click(show)
            # Not "Settings": a notice has a button of that name.
            self.wait(lambda r: self.nodes(role="list item", name="Friends"), "the navigation")
        s.select_in_list(self.frame, "Friends")
        return self.wait(lambda r: s.find_all(r, name="Friends page"), "the Friends page")[0]

    def nodes(self, **which):
        return [n for n in s.find_all(self.frame, **which) if n.get_state_set().contains(s.Atspi.StateType.SHOWING)]

    def names(self):
        return [n.get_name() for n in self.nodes()]

    def shows(self, text):
        return self.wait(lambda r: any(text in name for name in self.names()), f"“{text}”")

    def hides(self, text):
        return self.wait(lambda r: not any(text in name for name in self.names()), f"no more “{text}”")

    def button(self, name):
        return self.wait(lambda r: next(iter(self.nodes(role="button", name=name)), None), f"the button “{name}”")

    def click(self, name):
        s.click(self.button(name))

    def rows(self):
        """The people and headings of the list, from top to bottom."""
        # Anew if a row goes while they are read.
        kinds = ("button", "push button", "heading")
        return self.wait(lambda r: [n.get_name() for n in self.nodes() if n.get_role_name() in kinds], "the rows")

    def focused(self):
        node = focus(self.app)
        return node.get_name() if node else None

    def on(self, name):
        try:
            return self.wait(lambda r: self.focused() == name, f"the focus on “{name}”")
        except s.Failure as failure:
            raise s.Failure(f"{failure}; it is on “{self.focused()}”")

    def key(self, keysym):
        s.Atspi.generate_keyboard_event(keysym, None, s.Atspi.KeySynthType.SYM)
        time.sleep(0.12)

    def search(self, text):
        """Puts this in the place of what stands in the search field, with the focus in it."""
        field = self.wait(lambda r: next((n for n in self.nodes(role="text") if n.get_editable_text_iface()), None),
                          "the search field")
        s.press(field, self.process.pid)
        s.Atspi.EditableText.set_text_contents(field.get_editable_text_iface(), text)

    def accounts(self):
        self.click("Change Player")
        return self.wait(lambda r: next(iter(s.find_all(r, role="frame", name="Accounts")), None), "Accounts", self.app)

    def close(self):
        if self.process.poll() is None:
            self.process.terminate()
            self.process.wait(10)


UP, DOWN, LEFT, RIGHT, PAGE_DOWN = 0xFF52, 0xFF54, 0xFF51, 0xFF53, 0xFF56
MENU, ESCAPE, ENTER, END = 0xFF67, 0xFF1B, 0xFF0D, 0xFF57
MAPLE, FOX, COMET, OTTER = "QuietMaple, Ann Example", "Amber Fox, Mira L.", "Slow Comet", "Zinc Otter"


def person(number, tag, **more):
    return {"xuid": f"25000000000{number:05}", "gamertag": tag, "plain_gamertag": tag, "friend": True,
            "favorite": False, "request_received": False, "request_sent": False, "blocked": False,
            "in_party": False, "state": "Offline", **more}


def check_reading_and_changing(f):
    window = f.start()
    time.sleep(1)
    s.check(not f.asked(), "nothing is asked before the page is opened")
    window.open()
    window.shows("Online (3)")
    rows = window.rows()
    order = ["Amber Fox invited you to a party", "Friend requests", "Online (3)", MAPLE, FOX, "Offline (2)", COMET,
             OTTER]
    s.check([r for r in rows if r in order] == order, f"requests and invites stand before the friends: {rows}")
    s.check("Anna" in window.names() and "Change Player" in rows, "it says whose friends these are")
    row = window.wait(lambda r: next((n for n in s.find_all(r, name="Friends")
                                      if n.get_description() == "2 friend requests and 2 unread chats"), None),
                      "the number beside Friends")
    s.check(row is not None, "the navigation says what waits")

    window.click("Friend requests")
    window.click("Accept friend request from Red Kite")
    window.shows("You and Red Kite are friends now.")
    window.click("Decline friend request from Paper Boat")
    window.shows("No new requests")
    window.shows("Online (4)")
    s.check([a[3]["xuid"][-2:] for a in f.asked(ANNA) if a[2] in ("accept", "decline")] == ["20", "21"],
            "each request was answered once, for the person it stood beside")

    window.click(MAPLE)
    window.shows("QuietMaple: Ready in five?")
    window.shows("You: Up for a round later?")
    window.wait(lambda r: f.asked(ANNA, "mark-read"), "a chat that was seen to be marked as read")
    window.on("Message")
    for letter in "hello":
        window.key(ord(letter))
    window.key(ENTER)
    window.shows("You: hello")
    window.wait(lambda r: f.asked(ANNA, "send-message"), "the message to go out")
    s.check(len(f.asked(ANNA, "send-message")) == 1 and not f.opened(), "sent once without a browser")
    window.click("View profile")
    window.shows("12 of 40 achievements")
    window.shows("1\u202f002 gamerscore")

    # Favourites go up in the list, and the focus goes with the person.
    window.click(OTTER)
    window.on("Message")
    window.key(ESCAPE)
    window.on(OTTER)
    s.check(window.rows().index(COMET) < window.rows().index(OTTER), "Zinc Otter is last")
    f.world(lambda w: w[ANNA]["people"].append(person(6, "Aa Newcomer")))
    window.key(MENU)
    window.on("View chat")
    s.click(window.button("Favorite"))
    window.shows("Zinc Otter is a favorite now.")
    window.shows("Aa Newcomer")
    window.on(OTTER)
    s.check(window.rows().index(OTTER) < window.rows().index("Aa Newcomer"),
            "the focus stays with a person whose row moves")

    # Remove is on the card only, and asks first, with Cancel under the focus.
    window.click(COMET)
    window.click("View profile")
    window.shows("gamerscore")
    window.click("Remove friend")
    window.shows("Remove Slow Comet from your friends list?")
    window.on("Cancel")
    window.key(ESCAPE)
    window.hides("Remove Slow Comet from your friends list?")
    s.check(not f.asked(ANNA, "remove-friend"), "Cancel removes nobody")
    window.click("Remove friend")
    window.click("Remove")
    window.shows("Slow Comet is no longer your friend.")
    window.wait(lambda r: not window.nodes(role="button", name=COMET), "the friend to leave the list")
    window.close()


def written(field):
    # Not up to -1: GTK 4.14 answers that with nothing, whatever the field holds.
    return s.Atspi.Text.get_text(field, 0, s.Atspi.Text.get_character_count(field))


def check_send_failure(f):
    f.faults(**{"send-message": {"code": "forbidden", "outcome": "not-done"}})
    window = f.start()
    window.open()
    window.click(OTTER)
    window.on("Message")
    for letter in "draft":
        window.key(ord(letter))
    window.click("Send")
    window.shows("Not sent. Xbox's privacy and safety settings do not allow it.")
    window.shows("You: draft")
    field = window.nodes(role="text", name="Message")[0]
    s.check(not written(field), "the field is free for the next one")
    s.check(not any("Message to Zinc Otter not sent" in name for name in window.names()),
            "it is said once, in the chat")
    window.key(ord("x"))
    window.click("Take back")
    window.on("Message")
    window.hides("Not sent.")
    field = window.nodes(role="text", name="Message")[0]
    s.check(written(field) == "draft x", f"its text is back in the field, before the next: {written(field)}")
    window.key(ESCAPE)
    window.click(MAPLE)
    window.on("Message")
    field = window.nodes(role="text", name="Message")[0]
    s.check(not written(field), "a draft stays out of another chat")
    s.check(len(f.asked(ANNA, "send-message")) == 1, "no automatic retry")

    # Uncertain, and then sent by a press, once.
    f.faults(**{"send-message": {"code": "timeout"}})
    write_message(window, "ab")
    window.shows("Delivery uncertain. Check the chat before sending again.")
    f.faults()
    window.key(UP)
    window.on("Send again")
    window.key(ENTER)
    window.on("Message")
    window.hides("Delivery uncertain")
    window.shows("You: ab")
    sent = [a[3]["text"] for a in f.asked(ANNA, "send-message")]
    s.check(sent == ["draft", "ab", "ab"], f"once for each press: {sent}")

    # Another chat is open before it is known: then it is said over the page.
    f.faults(**{"send-message": {"code": "refused", "outcome": "not-done", "wait": 2}})
    write_message(window, "c")
    window.click(COMET)
    window.shows("Message to QuietMaple not sent")
    window.click(MAPLE)
    window.shows("Not sent.")

    # The next one waits for it, also when it is written only now.
    f.faults()
    write_message(window, "d")
    window.shows("Not sent. It waited for the one before it.")
    s.check([a[3]["text"] for a in f.asked(ANNA, "send-message")][3:] == ["c"], "it does not overtake")
    window.click("Send again")
    window.hides("Not sent.")
    window.wait(lambda r: [a[3]["text"] for a in f.asked(ANNA, "send-message")][3:] == ["c", "c", "d"],
                "both in their order")

    # Its button has the focus when the chat turns out to have it.
    window.hides("Sending…")
    f.faults(**{"send-message": {"code": "network", "done": True}, "conversation": {"wait": 6}})
    write_message(window, "e")
    window.shows("Delivery uncertain.")
    window.key(UP)
    window.on("Send again")
    window.hides("Delivery uncertain.")
    window.on("Message")
    window.close()


def write_message(window, text):
    window.on("Message")
    for letter in text:
        window.key(ord(letter))
    window.key(ENTER)


def check_send_fast(f, old_client=False):
    """Each message is there at once, and once, whatever the client takes."""
    f.faults(**{"send-message": {"wait": 8}, "conversation": {"refresh_after": 5}})
    if old_client:
        f.profiles(capabilities=("store-player-accounts", "social-v2", "send-message-v1"))
    window = f.start()
    window.open()
    window.click(MAPLE)
    copies = lambda text: window.names().count(f"You: {text}")
    window.on("Message")
    began = time.monotonic()
    for text in ("one", "two"):
        write_message(window, text)
        window.wait(lambda r: copies(text) == 1, f"“{text}”")
    took = time.monotonic() - began
    s.check(took < 8, f"both are shown before the first has arrived: {took:.1f} s")
    window.shows("Sending…")
    field = window.nodes(role="text", name="Message")[0]
    s.check(not written(field), "the field is free")
    until = time.monotonic() + 60
    while any("Sending…" in name for name in window.names()):
        s.check(time.monotonic() < until, "they arrive")
        # Reading the window takes a moment, in which one can move: twice, then.
        s.check(any(all(window.names().count(f"You: {text}") == 1 for text in ("one", "two")) for _ in range(2)),
                "neither doubled nor gone")
        time.sleep(.2)
    time.sleep(6)
    s.check(copies("one") == copies("two") == 1, "nor after more readings")
    s.check([a[3]["text"] for a in f.asked(ANNA, "send-message")] == ["one", "two"], "each went out once, in order")
    if not old_client:
        window.click("View profile")
        window.shows("12 of 40 achievements")
        window.key(ESCAPE)
        for text in ("three", "four"):
            write_message(window, text)
        window.shows("You: four")
    s.check(len(f.asked(ANNA, "chat-session")) == (0 if old_client else 1), "one process for the chat, if there can be")
    window.close()
    if not old_client:
        f.faults()
        until = time.monotonic() + 20
        while "end" not in (f.home / "social/sessions").read_text() and time.monotonic() < until:
            time.sleep(.1)
        sessions = (f.home / "social/sessions").read_text().split()
        s.check(sessions.count("start") == sessions.count("end") == 1, "and it ends with the window")
        s.check([a[3]["text"] for a in f.asked(ANNA, "send-message")] == ["one", "two", "three", "four"],
                "after what was entered went out")


def check_send_with_older_client(f):
    check_send_fast(f, old_client=True)


def check_busy_person(f):
    """While something is being done with somebody, their profile never has the
    buttons of the one who was on it before, and Send does not pretend to work."""
    def profile(name):
        window.click(name)
        window.click("View profile")
        window.button("Open profile on Xbox.com")

    def can_send():
        return window.button("Send").get_state_set().contains(s.Atspi.StateType.SENSITIVE)

    f.faults(unfavorite={"wait": 12})
    window = f.start()
    window.open()
    profile(COMET)
    window.click("Unfavorite")
    window.wait(lambda r: f.asked(ANNA, "unfavorite"), "the change to begin")
    window.click(COMET)
    window.on("Message")
    window.key(ord("x"))
    s.check(not can_send(), "nothing can be sent to somebody who is busy")
    profile(OTTER)
    window.button("Block")
    profile(COMET)
    s.check(not window.nodes(role="button", name="Block"), "no button of the one who was here before")
    window.shows("Slow Comet is no longer a favorite.")
    window.click("Block")
    window.shows("Block Slow Comet?")
    window.key(ESCAPE)
    window.hides("Block Slow Comet?")
    window.click(COMET)
    window.on("Message")
    window.key(ord("x"))
    window.wait(lambda r: can_send(), "Send to work again")
    window.close()


def check_search(f):
    """Players who are no friends, through the search over the two tabs."""
    f.world(lambda w: w[ANNA]["people"].insert(0, person(60, "Maple Lantern#77", friend=False)))
    asked = lambda: [a[3]["query"] for a in f.asked(ANNA, "search")]
    leaf, xbox = "Maple Leaf#12", "Search Xbox for “maple”"
    window = f.start()
    window.open()
    window.shows("Online (3)")

    # Typing filters what is there and asks nobody.
    window.search("maple")
    window.shows("Friends (1)")
    window.button(xbox)
    s.check([r for r in window.rows() if r in (MAPLE, COMET, xbox)] == [MAPLE, xbox], "the row stands below the friend")
    window.search("nobody like that")
    row = window.button("Search Xbox for “nobody like that”")
    window.shows("Friends (0)")
    s.check(not any("No results for" in name for name in window.names()), "that nobody is here does not hide the row")
    time.sleep(1)
    s.check(not asked(), f"nothing goes to Xbox while somebody types: {asked()}")
    s.click(row)
    window.wait(lambda r: any("Nobody was found on Xbox" in n.get_description() for n in window.nodes(role="button")),
                "that nobody was found")

    # Enter asks, for this text alone, and the page says how it goes.
    f.faults(search={"wait": 2})
    window.search("maple")
    window.button(xbox)
    window.key(ENTER)
    window.wait(lambda r: "Searching…" in window.button(xbox).get_description(), "that it is searching")
    window.button(leaf)
    found = window.rows()
    order = ["On Xbox", "Maple Lantern#77", leaf, "Maple Syrup#40", "Old Maple Grove#3"]
    s.check([r for r in found if r in order] == order, f"who was found, in Xbox's order: {found}")
    s.check(found.count(MAPLE) == 1 and found.index(MAPLE) < found.index("On Xbox"), "a friend stands there once")
    s.check(asked() == ["nobody like that", "maple"], f"asked once for each: {asked()}")

    # What is done with somebody shows in their row.
    window.click("More options for Maple Lantern")
    window.click("Block")
    window.shows("Block Maple Lantern?")
    window.key(ESCAPE)
    window.hides("Block Maple Lantern?")
    window.on("More options for Maple Lantern")
    window.click("More options for Maple Lantern")
    window.click("Block")
    window.shows("Block Maple Lantern?")
    window.click("Block")
    window.shows("Maple Lantern is blocked.")
    window.wait(lambda r: window.button("Maple Lantern#77").get_description() == "Blocked", "the row to say so")

    # A press leads to the profile, and a friend request goes out from there.
    place = lambda name: [getattr(window.button(name).get_extents(s.Atspi.CoordType.WINDOW), n) for n in ("x", "y")]
    window.click(leaf)
    window.button("Open profile on Xbox.com")
    s.check(place("Add friend")[1] > place("View chat")[1], "what is sent at once stands below the rest")
    s.check(not f.asked(ANNA, "conversation"), "no chat was opened")
    s.check(window.focused() != "Add friend", "the page does not start on what changes something")
    window.click("Add friend")
    window.shows("Friend request sent to Maple Leaf.")
    window.wait(lambda r: not window.nodes(role="button", name="Add friend"), "the button to go")
    window.wait(lambda r: "Friend request sent" in window.button(leaf).get_description(), "the row to say so")
    s.check(len(f.asked(ANNA, "add-friend")) == 1, "one request was sent")
    window.click("More options for Maple Leaf")
    window.on("View chat")
    window.button("Block")
    s.check(window.names().count("Friend request sent") >= 2, "the menu says so as well as the page")
    window.key(ESCAPE)

    # The other tab has the same, for its own text.
    window.click("Chats tab")
    window.hides("On Xbox")
    window.search("leaf")
    f.faults(search={"code": "network"})
    s.press(window.button("Search Xbox for “leaf”"), window.process.pid)
    failed = "Cannot reach Xbox. Press to try again."
    window.wait(lambda r: failed in window.button("Search Xbox for “leaf”").get_description(), "why it failed")
    s.check(not any("No results for" in name for name in window.names()), "the failure is not hidden")
    window.on("Search Xbox for “leaf”")
    f.faults(search={"wait": 1})
    window.key(ENTER)
    window.button(leaf)
    window.on(leaf)
    # Another text has not found anybody yet.
    window.search("leafy")
    window.button("Search Xbox for “leafy”")
    s.check(not window.nodes(role="button", name=leaf), "what was found for another text goes")

    f.faults(search={"code": "throttled", "retry_after": 240})
    window.click("Search Xbox for “leafy”")
    wait = "Xbox asked to wait. Try again in 4 minutes."
    window.wait(lambda r: wait in window.button("Search Xbox for “leafy”").get_description(), "how long to wait")
    before = asked()
    f.faults()
    window.click("Search Xbox for “leafy”")
    time.sleep(1)
    s.check(asked() == before, "the wait is kept")
    window.close()
    files = [p for folder in ("cache", "state", "config") for p in (f.home / folder).rglob("*") if p.is_file()]
    kept = [p for p in files for text in (b"Maple Leaf", b"leafy") if text in p.read_bytes()]
    s.check(files and not kept, f"nothing of a search is on the disk: {kept}")

    # An older client: the page as it was.
    f.profiles(capabilities=("store-player-accounts", "social-v2", "send-message-v1"))
    window = f.start()
    window.open()
    window.shows("Online (3)")
    window.search("nobody")
    window.shows("No results for “nobody”")
    window.key(ENTER)
    time.sleep(1)
    s.check(asked() == before, "an older client is not asked")
    window.close()


def check_search_without_lists(f):
    """A search while the friends cannot be read, and with an answer that leaves much out."""
    said = [{"xuid": person(2, "")["xuid"], "gamertag": MAPLE + "#204", "friend": True},
            {"xuid": person(51, "")["xuid"], "gamertag": "Maple Syrup#40"}]
    f.faults(friends={"code": "network"}, person={"wait": 4},
             search={"raw": json.dumps({"schema": 1, "command": "social search", "status": "ok", "partial": False,
                                        "people": said})})
    window = f.start()
    window.open()
    window.shows("Cannot reach Xbox")
    window.search("maple")
    window.button("Search Xbox for “maple”")
    window.key(ENTER)
    friend = window.button(MAPLE)
    s.check(friend.get_description() == "Friend", f"nobody says that a friend is offline: {friend.get_description()}")
    # The open menu says what the profile brings.
    window.click("Maple Syrup#40")
    window.click("More options for Maple Syrup")
    window.on("View chat")
    s.check("Friend request sent" not in window.names(), "that is not known yet")
    window.wait(lambda r: window.names().count("Friend request sent") >= 3, "the page, the row and the menu to say so")
    window.key(ESCAPE)
    window.close()


def check_reads_only_what_is_seen(f):
    window = f.start()
    window.open()
    window.click(MAPLE)
    window.wait(lambda r: len(f.asked(ANNA, "conversation")) > 1, "an open chat to be read again")
    s.select_in_list(window.frame, "Home")
    time.sleep(2)
    before = len(f.asked())
    time.sleep(12)
    s.check(len(f.asked()) == before, "nothing is read while another page is shown")
    window.open()
    window.wait(lambda r: len(f.asked()) > before, "the chat to be read again on the page")
    window.close()


def check_xbox_page(f):
    window = f.start(XDG_DATA_DIRS=str(f.home / "data"))
    window.open()
    window.click(MAPLE)
    window.click("View profile")
    window.click("Open profile on Xbox.com")
    window.shows("Open Xbox's page?")
    window.shows("Sign in there as Anna.")
    window.click("Open")
    window.shows("needs Chrome, Chromium, Brave, Edge or Vivaldi")
    # One that dies at once has not opened anything, and it is the first time still.
    write(f.home / "bin/chromium", "#!/bin/sh\nsleep .5\nexit 1\n", True)
    f.browser(False)
    window.click("Open profile on Xbox.com")
    window.click("Open")
    window.shows("Chromium closed again right away.")
    f.browser()
    window.click("Open profile on Xbox.com")
    window.shows("Sign in there as Anna.")
    window.click("Open")
    window.wait(lambda r: f.opened(), "Xbox's page in the browser")
    opened = f.opened()
    s.check(f"--user-data-dir={f.home}/state/ferestre/xbox-page/{ANNA}" in opened, "Anna's page has her own folder")
    s.check("--app=https://play.xbox.com/user/QuietMaple204" in opened, f"it opens at the friend: {opened}")
    window.close()


def request(tag, received=True):
    """Somebody asks Anna to be a friend, or no longer does."""
    def change(world):
        for one in world[ANNA]["people"]:
            if one["gamertag"].startswith(tag):
                one.update(request_received=received)
    return change


def check_nothing_by_accident(f):
    """What the focus is on can go, or move, at the moment of a press. That press
    never answers a request, and a menu or a page never starts on something that
    changes anything."""
    answered = lambda: [a[2:] for a in f.asked(ANNA) if a[2] in ("accept", "decline", "block", "remove-friend")]
    soon = {"refresh_after": 15}
    f.faults(requests=soon, friends=soon, conversations=soon)
    window = f.start()

    def later(check, what):
        # The lists are read every half minute.
        end = time.monotonic() + 45
        while not check() and time.monotonic() < end:
            time.sleep(0.02)
        s.check(check(), what)

    # A menu gets two more items above the one with the focus.
    window.open()
    window.click("Chats tab")
    window.shows("Group chat")
    row = window.wait(lambda r: next((n for n in window.nodes(role="button") if "River Glass" in n.get_name()), None),
                      "the stranger's chat")
    s.click(row)
    window.on("Message")
    window.key(ESCAPE)
    window.key(MENU)
    window.on("View chat")
    f.world(request("River Glass"))
    later(lambda: window.nodes(role="button", name="Accept friend request"), "the request comes into the menu")
    window.on("View chat")
    f.world(request("River Glass", False))
    window.key(UP)
    window.on("Decline friend request")
    later(lambda: not window.nodes(role="button", name="Accept friend request"), "the request leaves the menu")
    window.on("View chat")
    window.key(ENTER)
    window.on("Message")

    # The menu of somebody who asks, and their card.
    window.click("Friends tab")
    window.click("Friend requests")
    window.click("More options for Red Kite")
    window.on("View chat")
    s.check(window.nodes(role="button", name="Accept friend request"), "the menu has the answers, too")
    window.key(ESCAPE)
    s.click(window.wait(lambda r: next((n for n in window.nodes(role="button") if n.get_name().startswith("Red Kite")),
                                       None), "the row of Red Kite"))
    window.button("Open profile on Xbox.com")
    s.check(window.focused() not in ("Accept friend request", "Decline friend request", "Block"),
            f"a card starts on nothing that changes something: {window.focused()}")
    window.key(UP)
    window.key(RIGHT)
    window.on("Decline friend request")
    f.world(request("Red Kite", False))
    later(lambda: not window.nodes(role="button", name="Decline friend request"), "the request leaves the card")
    window.on("View chat")
    f.world(request("Red Kite"))
    later(lambda: window.nodes(role="button", name="Accept friend request"), "the request is back")

    # A request goes, and with it the button that is being pressed, twice.
    window.click("Friend requests")
    window.shows("Paper Boat")
    for key in (UP, UP, DOWN):
        if (window.focused() or "").startswith("Paper Boat"):
            break
        window.key(key)
    window.key(RIGHT)
    window.on("Accept friend request from Paper Boat")
    f.world(request("Paper Boat", False))
    later(lambda: not any("Paper Boat" in name for name in window.names()), "the request goes")
    window.key(ENTER)
    time.sleep(1)
    window.key(ENTER)
    time.sleep(2)
    s.check(not answered(), f"nobody was answered: {answered()}")
    window.close()


def check_switching(f):
    f.browser()
    window = f.start()
    window.open()
    window.click(MAPLE)
    window.shows("Ready in five?")
    window.click("Friend requests")
    window.click("Accept friend request from Red Kite")
    window.shows("You and Red Kite are friends now.")
    accounts = window.accounts()
    choose = s.find_all(accounts, role="combo box")[1]
    s.click(s.find_all(choose, role="toggle button")[0])
    window.wait(lambda r: s.find_all(r, role="list item"), "the choice of Players", choose)
    window.key(END)
    window.key(ENTER)
    window.wait(lambda r: any("Ben plays with" in t for t in s.texts(r)), "Ben to be chosen", accounts)
    s.click_named(accounts, "Apply accounts")
    window.shows("Tin Whistle")
    names = " ".join(window.names())
    for gone in ("QuietMaple", "Slow Comet", "Red Kite", "Ready in five?"):
        s.check(gone not in names, f"nothing of Anna stays: {gone}")
    s.check("Ben" in window.names(), "the page is Ben's")
    # What was begun for Anna may still be noted on a slow machine.
    time.sleep(2)
    before = len(f.asked())
    window.click("Tin Whistle")
    window.shows("Only for Ben")
    s.check({a[1] for a in f.asked()[before:]} == {BEN}, "only Ben is asked about from then on")
    window.click("View profile")
    window.click("Open profile on Xbox.com")
    window.shows("Sign in there as Ben.")
    window.click("Open")
    window.wait(lambda r: any(BEN in line for line in f.opened()), "Ben's page")
    s.check(not any(ANNA in line for line in f.opened()), "it is not Anna's")
    # Once that browser has stayed, its buttons ask no more: they are drawn anew.
    time.sleep(2)
    # A question that is open says a name: it goes too.
    window.shows("gamerscore")
    window.click("Remove friend")
    window.shows("Remove Tin Whistle from your friends list?")
    write(f.home / "config/ferestre/account-roles.json",
          json.dumps({"store": ANNA, "player": ANNA, "generation": 99}))
    s.click_named(window.frame, "Refresh library, subscriptions and catalogue")
    window.shows("QuietMaple")
    window.hides("Tin Whistle")

    s.click_named(window.accounts(), "Sign out Anna")
    window.wait(lambda r: s.find_all(r, name="Sign out Anna?"), "the question", window.app)
    s.click_named(window.app, "Sign out")
    window.shows("Anna is signed out")
    window.hides("QuietMaple")
    window.close()


def sign_out(window, way):
    if way == "Accounts":
        s.click_named(window.accounts(), "Sign out Anna")
    else:
        s.click(window.wait(lambda r: next(iter(s.find_all(r, role="button", name_contains="Library loaded")), None),
                            "the account menu"))
        window.wait(lambda r: s.find_all(r, name="Accounts"), "the menu", window.app)
        s.click_named(window.app, "Sign out")
    window.wait(lambda r: any(n.startswith("Sign out") and n.endswith("?") for n in s.texts(r)), "the question",
                window.app)
    dialog = window.wait(lambda r: next((n for n, _ in s.walk(r) if n.get_role_name() in ("dialog", "alert")
                                         and s.find_all(n, name="Cancel")), None), "the question", window.app)
    s.click_named(dialog, "Sign out")


def leaving(f):
    """Whom the window says is signing out, for the in-game bar."""
    try:
        with open(f.home / "run/ferestre/bar/signing-out") as file:
            try:
                fcntl.flock(file, fcntl.LOCK_SH | fcntl.LOCK_NB)
                return None
            except BlockingIOError:
                return file.read()
    except FileNotFoundError:
        return None


def check_slow_sign_out(f, ends="well"):
    """The client still answers for an account while it signs it out."""
    roles = f.home / "config/ferestre/account-roles.json"
    kept = [f.home / "cache/ferestre/bar-lists" / ANNA / "people-friends.json",
            f.home / "cache/ferestre/bar-pictures" / ("0" * 64),
            f.home / "state/ferestre/xbox-page" / ANNA / "Cookies"]
    write(f.home / "slow-logout", "")
    for way in ("Accounts", "menu"):
        for name in ("logging-out", "logout-ends"):
            (f.home / name).unlink(missing_ok=True)
        f.profiles()
        # The menu signs out the client's own account as well.
        roles.unlink(missing_ok=True)
        if way == "Accounts":
            write(roles, json.dumps({"store": ANNA, "player": ANNA, "generation": 1}))
        window = f.start()
        window.open()
        window.shows("Online (3)")
        window.wait(lambda r: kept[0].exists(), "the friends on the disk")
        sign_out(window, way)
        window.wait(lambda r: (f.home / "logging-out").exists(), "the client to sign out")
        s.check(not kept[0].exists(), f"{way}: the friends are deleted first")
        s.check(leaving(f) == ANNA, f"{way}: the in-game bar can see who leaves")
        before = len(f.asked())
        # Each of them draws the page again.
        for _ in range(2):
            s.select_in_list(window.frame, "Home")
            window.open()
            time.sleep(1.5)
            s.check("QuietMaple" not in " ".join(window.names()), f"{way}: an account that leaves is not shown again")
        s.check(len(f.asked()) == before, f"{way}: nothing is asked for it: {f.asked()[before:]}")
        s.check(not kept[0].exists(), f"{way}: nothing of it is kept again")
        # Another program, such as the bar, was still writing.
        for path in kept:
            write(path, "{}")
        write(f.home / "logout-ends", ends)
        if ends == "well":
            window.shows("Anna is signed out")
            s.check(not any(path.exists() for path in kept), f"{way}: what was written meanwhile is deleted")
            time.sleep(2)
            s.check(len(f.asked()) == before and not kept[0].exists(), f"{way}: and nothing comes after it")
        else:
            window.shows("Online (3)")
            window.click(MAPLE)
            window.shows("Ready in five?")
        window.wait(lambda r: leaving(f) is None, f"{way}: the end for the in-game bar")
        window.close()


def check_window_that_dies(f):
    """The client goes on with the sign-out, and the bar waits for that alone."""
    write(f.home / "slow-logout", "")
    window = f.start()
    window.open()
    window.shows("Online (3)")
    sign_out(window, "menu")
    window.wait(lambda r: (f.home / "logging-out").exists(), "the client to sign out")
    window.process.kill()
    window.process.wait()
    s.check(leaving(f) == ANNA, "without the window the account is still leaving")
    write(f.home / "logout-ends", "well")
    end = time.monotonic() + s.TIMEOUT
    while leaving(f) is not None and time.monotonic() < end:
        time.sleep(.1)
    s.check(leaving(f) is None, "until the client is done")


def check_failed_sign_out(f):
    check_slow_sign_out(f, "fails")


def check_unnamed_sign_out(f):
    """The account signs out before the client has said which one it is."""
    write(f.home / "slow-logout", "")
    write(f.home / "slow-profiles", "")
    window = f.start()
    window.open()
    sign_out(window, "menu")
    time.sleep(1)
    (f.home / "slow-profiles").unlink()
    window.wait(lambda r: (f.home / "logging-out").exists(), "the client to sign out")
    s.select_in_list(window.frame, "Home")
    window.open()
    time.sleep(2)
    s.check(not f.asked(), "an answer that names it now does not bring it in")
    write(f.home / "logout-ends", "well")
    window.shows("Anna is signed out")
    s.check(not f.asked(), "and nothing was asked for it")
    window.close()


def check_troubles(f):
    f.faults(friends={"code": "network"}, conversations={"wait": 3})
    window = f.start()
    window.open()
    window.shows("Cannot reach Xbox")
    window.click("Chats tab")
    window.shows("Loading")
    window.shows("Group chat")
    window.click("Friends tab")
    f.faults(accept={"code": "timeout"})
    window.click("Try again")
    window.shows("Online (3)")
    window.click("Friend requests")
    window.click("Accept friend request from Red Kite")
    window.shows("Xbox did not confirm")
    window.close()

    f.profiles("Anna")
    window = f.start()
    window.open()
    window.shows("Anna is signed out")
    window.button("Open Accounts")
    s.check("QuietMaple" not in " ".join(window.names()), "a signed-out Player's friends are not shown")
    window.close()

    f.profiles(default=None)
    window = f.start()
    window.open()
    window.shows("Nobody is signed in")
    window.close()

    f.profiles(capabilities=["store-player-accounts"])
    window = f.start()
    window.open()
    window.shows("The Xodus client is too old")
    window.button("Check for updates")
    window.close()

    f.profiles()
    f.faults()
    f.world(lambda w: w[ANNA].update(people=[], chats=[], invites=[]))
    window = f.start()
    window.open()
    window.shows("No friends yet")
    window.click("Chats tab")
    window.shows("No chats yet")
    window.close()


def check_many(f):
    f.world(lambda w: w[ANNA].update(people=[person(100 + n, f"Friend {n:03}") for n in range(500)]))
    window = f.start()
    window.open()
    window.shows("Offline (500)")
    window.click("Friend 000")
    window.on("Message")
    window.key(ESCAPE)
    window.on("Friend 000")
    # A busy machine takes some of the keys late.
    for _ in range(12):
        for _ in range(30):
            window.key(PAGE_DOWN)
        if window.focused() == "Friend 499":
            break
    window.on("Friend 499")
    print("  ok: the last of 500 friends can be reached")
    window.close()


def check_narrow(f):
    """One page at a time, and a way back to the row one came from."""
    window = f.start()
    window.open()
    window.click(FOX)
    window.shows("Message")
    s.check(MAPLE not in window.rows(), "an open chat takes the place of the list")
    window.click("View profile")
    window.shows("Recent games")
    window.click("Back to the list")
    window.shows("No messages yet")
    window.click("Back to the list")
    window.on(FOX)
    window.click("Friend requests")
    window.shows("Paper Boat")
    window.key(ESCAPE)
    window.on("Friend requests")
    leaf = "Maple Leaf#12"
    window.search("maple")
    window.button("Search Xbox for “maple”")
    window.key(ENTER)
    window.click(leaf)
    window.button("Add friend")
    s.check("On Xbox" not in window.names(), "a profile takes the place of who was found")
    window.click("Back to the list")
    window.on(leaf)
    s.check("On Xbox" in window.names(), "who was found is still there")
    window.close()


def check_controller(f):
    write(f.home / "sdl.c", SDL)
    (f.home / "lib").mkdir()
    subprocess.run(["cc", "-shared", "-fPIC", f.home / "sdl.c", "-o", f.home / "lib/libSDL2-2.0.so.0"], check=True)

    def pad(buttons=0, kind=2):
        (f.home / "pad-next").write_bytes(struct.pack("<Hhhhh2xii", buttons, 0, 0, 0, 0, kind, 1))
        (f.home / "pad-next").replace(f.home / "pad")

    A, B, Y, MORE, RB, up, down, left, right = 0, 1, 3, 6, 10, 11, 12, 13, 14
    pad()
    window = f.start(LD_LIBRARY_PATH=str(f.home / "lib"), FERESTRE_TEST_PAD_FILE=str(f.home / "pad"))
    driver = Driver(window.app, pad, 2)

    def go(bit, name):
        driver.pulse(bit)
        window.on(name)

    window.wait(lambda r: window.focused(), "the controller's focus")
    driver.pulse(4)
    window.on("Home")
    for name in ("Game Pass", "My Library", "Friends"):
        go(down, name)
    driver.pulse(A)
    window.shows("Online (3)")
    window.on(MAPLE)
    go(up, "Friend requests")
    driver.pulse(A)
    window.on("Paper Boat#5")
    go(right, "Accept friend request from Paper Boat")
    go(right, "Decline friend request from Paper Boat")
    driver.pulse(A)
    window.shows("Paper Boat's friend request is declined.")
    window.on("Red Kite#77  Lena K.")
    go(left, "Friend requests")
    go(down, MAPLE)
    go(down, FOX)
    go(MORE, "Join party on Xbox.com")
    go(B, FOX)
    go(up, MAPLE)
    go(A, "Message")
    go(up, "View profile")
    go(A, "View chat")
    go(B, "Message")
    go(B, MAPLE)
    go(left, "Friends")
    go(right, MAPLE)
    driver.pulse(RB)
    window.shows("Group chat")
    window.on(MAPLE)
    driver.pulse(Y)
    window.wait(lambda r: window.nodes(role="text"), "the search field")
    s.check(not s.find_all(window.frame, name="Friends page") == [], "Search stays on the Friends page")
    window.search("maple")
    window.button("Search Xbox for “maple”")
    go(down, "Friends tab")
    go(down, MAPLE)
    go(down, "Search Xbox for “maple”")
    go(A, "Maple Leaf#12")
    go(MORE, "View chat")
    for name in ("Invite to new party on Xbox.com", "View profile", "Add friend"):
        go(down, name)
    driver.pulse(A)
    window.shows("Friend request sent to Maple Leaf.")
    window.on("Maple Leaf#12")
    driver.pulse(A)
    window.button("Open profile on Xbox.com")
    window.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--binary", default="target/debug/ferestre-gui")
    parser.add_argument("--narrow", action="store_true", help="in a window with room for one side")
    parser.add_argument("--controller", action="store_true", help="with a controller only")
    parser.add_argument("--by-accident", action="store_true", help="what has the focus goes as it is pressed")
    parser.add_argument("--sign-out", action="store_true", help="what happens while an account signs out")
    args = parser.parse_args()
    if args.narrow:
        checks = [check_narrow]
    elif args.controller:
        checks = [check_controller]
    elif args.by_accident:
        checks = [check_nothing_by_accident]
    elif args.sign_out:
        checks = [check_slow_sign_out, check_failed_sign_out, check_unnamed_sign_out, check_window_that_dies]
    else:
        checks = [check_reading_and_changing, check_send_failure, check_send_fast, check_send_with_older_client,
                  check_busy_person, check_search, check_search_without_lists, check_reads_only_what_is_seen,
                  check_xbox_page, check_switching, check_troubles, check_many]
    s.Atspi.init()
    manager = start_window_manager()
    try:
        for check in checks:
            print(check.__name__, flush=True)
            with tempfile.TemporaryDirectory(prefix="ferestre-friends-") as home:
                f = Fixture(Path(home), args.binary)
                try:
                    check(f)
                except Exception:
                    if f.windows:
                        s.dump(f.windows[-1].app, check.__name__)
                    print((f.home / "gui.log").read_text(), flush=True)
                    raise
                finally:
                    for window in f.windows:
                        window.close()
                s.check("panicked at" not in (f.home / "gui.log").read_text(), "no window panicked")
        print("all Friends page checks passed", flush=True)
    finally:
        if manager:
            manager.terminate()


if __name__ == "__main__":
    main()
