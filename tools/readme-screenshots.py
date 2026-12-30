#!/usr/bin/env python3
"""Regenerate the README screenshots from a demo library and a synthetic account.

What it does
    Builds a throwaway demo HOME (a handful of installed titles as 4 kB fake
    folders, an owned library, a PC Game Pass list, one pending update and the
    signed-in account "Player One"), starts the release GUI in a private,
    virtual KWin session for each picture, drives it through AT-SPI and the
    tests' fake SDL controller, and captures the virtual screen through KWin's
    ScreenShot2 interface. The pictures land in docs/screenshots/:

        home.png               Home: hero carousel, quick links, shelves
        library-handheld.png   fullscreen My Library, a focused card, update badge
        running-game.png       a running title's Return to game / Stop overlay
        install-game.png       the install dialog over the blurred library
        stop-confirmation.png  the Stop confirmation, Cancel selected by the controller
        notifications.png      three stacked "Starting ..." notifications
        compact-sidebar.png    the icon rail with counts and recent games
        home-ultrawide.png     Home at 3440x1000 (a 32:9-style wide window)
        already-running.png    the "<title> is already running" dialog
        library.png            My Library with each game's compatibility label
        game-details.png       a game's details, with its known issues
        launch-settings.png    the launch settings editor
        friends.png            Friends: who is online, a request, an invite
        chat.png               a chat with a friend
        friend-card.png        a friend's profile
        player-search.png      players who are no friends, found on Xbox
        in-game-bar.png        the in-game bar open over a game, with its widgets
        in-game-chats.png      the bar on the Xbox chats
        in-game-chat.png       one of them
        pinned-widgets.png     the closed bar, with widgets that stay on screen

    Most are 1280x800. library.png and notifications.png are a little wider, for
    their cards to show all of their texts, and in-game-bar.png is 1920x1080: the
    bar shows its widgets side by side only on a screen of that size.

    The scenes find everything by its name, as a screen reader does, and never by
    its place or icon. If a name changes, the picture fails and says which one it
    looked for.

How to run it
    export PATH=$HOME/.cargo/bin:$PATH
    CARGO_TARGET_DIR=/var/tmp/ferestre-readme-target \\
        nice cargo build --release --offline -p ferestre-gui -p ferestre-overlay
    nice python3 tools/readme-screenshots.py \\
        --binary /var/tmp/ferestre-readme-target/release/ferestre-gui
    # ferestre-overlay is taken from beside it, unless --overlay names another
    # one or two pictures, kept in a scratch folder for a look first:
    python3 tools/readme-screenshots.py --only home,install-game --out /var/tmp/shots

    Needs util-linux `unshare` with unprivileged user namespaces, kwin_wayland,
    dbus-daemon, the AT-SPI registry, python3-gobject with Atspi, Pillow and a
    C compiler (for the fake controller library). The pictures of the bar also
    need Xwayland, python-xlib and gtk4-layer-shell. Scratch space is a private
    folder under /var/tmp/ferestre-readme-shots, removed afterwards unless
    --keep is given. The renderer is GTK's default, so the dialog blur shows
    as users see it; --renderer cairo is the fallback where GL does not work.

Privacy guarantees
    - The GUI never sees the real HOME, ~/.config/ferestre, the keyring or a
      real account. Each picture runs in its own user, mount, UTS, network and
      PID namespace in which /home, /tmp, /run/user, /run/media, /media and /mnt
      are empty tmpfs mounts. The demo HOME is /home/player on that tmpfs, the
      user is "player" (a bind-mounted passwd), the hostname is
      "ferestre-demo", and the free space the install dialog reports is the
      tmpfs's, not a real disk's. The stage that starts the GUI refuses to
      run unless HOME is /home/player, the real home folder is not reachable,
      and it is in a mount namespace of its own.
    - The D-Bus session is private and has no service activation, so no
      keyring, portal or volume monitor daemon is reached. There is no
      network, and the X server of the desktop cannot be reached.
    - The account is the fake client's "Player One" with a zero XUID and no
      gamerpic. Friends and chats come from the tests' stand-in for the client
      (fake-social-v2.py). Their gamertags are longer than Xbox allows, so nobody
      has them, and their pictures are drawn here, as is the game under the bar,
      which does not exist. The xodus-cli, ferestre CLI and the games are fakes; a
      "running game" is `sleep` under a Windows image name.
    - The games do not exist either. tools/readme_art.py draws their artwork, and
      their names, sizes and compatibility are made up here. Nothing is taken
      from this computer's library or catalogue. Image URLs point at an
      unroutable address.
    - Times are shown in UTC, and the battery of this computer is out of reach.
    - Before a picture is kept, tools/readme_check.py goes through every text
      that was on the screen and what else is in the file. --private FILE has it
      look for more words, such as your own gamertags.
"""
import argparse
import datetime
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import pwd
import random
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import readme_art

DEMO_HOME = Path("/home/player")
SCRATCH_ROOT = Path("/var/tmp/ferestre-readme-shots")
APP_ID = "io.github.icex.ferestre.ReadmeShots"
SOCKET = "ferestre-readme-wayland"
ACCOUNT = {"gamertag": "Player One", "xuid": "0000000000000000"}

# Games that do not exist, with the artwork of tools/readme_art.py. A real one's
# product ID never looks like these.
IDS = {name: f"9DEMO{at:07}" for at, name in enumerate(readme_art.GAMES, 1)}
RUNNING = "Harbour Lights"  # For the running, Stop and already-running shots, and under the bar.
# Installed, most recently played first, with gigabytes on the disk.
INSTALLED = {RUNNING: 8.4, "Cloudberry Farm": 1.9, "Copper Comet Rally": 9.2, "Tin Rockets": 4.7, "Lantern Row": 7.3}
UPDATE = "Lantern Row"
INSTALL = "Paper Orchard"  # For the install dialog.
DETAILS = "Moss and Ember"  # Plays with issues.
FOCUS = "Cloudberry Farm"  # The focused card in fullscreen.
UNTESTED = "Nine Small Doors"
OWNED = [*INSTALLED, INSTALL, DETAILS, UNTESTED, "Teapot Kingdoms", "Marble Courier"]
STARTED = ("Cloudberry Farm", "Copper Comet Rally", RUNNING)  # For the notifications.
GAMEPASS = [INSTALL, "Glass Meridian", "The Snail Express", "Second Tide", "Low Orbit Bakery", "Quiet Signal",
            "Fogbound Ferry", "Teapot Kingdoms", "Tin Rockets", "Marble Courier"]
DOWNLOAD_GB = {INSTALL: 6.4, DETAILS: 8.1, UNTESTED: 3.1, "Teapot Kingdoms": 9.6, "Marble Courier": 5.8}
RUNTIME = Path(".local/share/ferestre/runtimes/demo")

SHOTS = {
    # name: (width, height, window.json, controller)
    "home": (1280, 800, {}, False),
    "library-handheld": (1280, 800, {"fullscreen": True}, True),
    "running-game": (1280, 800, {"fullscreen": True}, True),
    "install-game": (1280, 800, {"fullscreen": True}, True),
    "stop-confirmation": (1280, 800, {"fullscreen": True}, True),
    "notifications": (1350, 800, {}, False),
    "compact-sidebar": (1280, 800, {"compact": True}, False),
    "home-ultrawide": (3440, 1000, {}, False),
    "already-running": (1280, 800, {}, False),
    "library": (1350, 800, {}, False),
    "game-details": (1280, 800, {}, False),
    "launch-settings": (1280, 800, {}, False),
    "friends": (1280, 800, {}, False),
    "chat": (1280, 800, {}, False),
    "friend-card": (1280, 800, {}, False),
    "player-search": (1280, 800, {}, False),
    "in-game-bar": (1920, 1080, {}, True),
    "in-game-chats": (1280, 800, {}, True),
    "in-game-chat": (1280, 800, {}, True),
    "pinned-widgets": (1280, 800, {}, True),
}
BAR = {name for name in SHOTS if name.startswith(("in-game-", "pinned-"))}

# The made-up people. A gamertag has at most 15 characters, and these have more.
PLAYER = "ab" * 16  # The tests' first account.
GAME = RUNNING  # tests/overlay_widgets.py has its achievements.
LONGEST_GAMERTAG = 15
MARIGOLD, TEASPOON, PANCAKE, MARMALADE, KETTLE = FRIENDS = [
    "Marigold Lighthouse", "Captain Teaspoon", "Professor Pancake", "Midnight Marmalade", "Sleepy Kettledrum"]
FARM, BOAT, RACE = PLAYED = "Cloudberry Farm", "Fogbound Ferry", "Copper Comet Rally"  # On a friend's card.
STRANGER = "Velvet Rhinoceros"
FOUND = ["Lantern Collector", "Old Paper Lantern", "The Lantern Keeper"]  # On Xbox, by their search.
FACES = dict(zip([*FRIENDS, STRANGER, *FOUND], (
    "#e0a030", "#3a8fb7", "#b5573c", "#6c56b3", "#4f8a5b", "#7a7f8c", "#c8783c", "#5878a8", "#3c9488")))

# The virtual screen has a desktop monitor's size. Fullscreen pictures are of a
# handheld, whose layout follows the screen's width in millimetres.
HANDHELD_SCREEN = "int gdk_monitor_get_width_mm(void *monitor) { (void)monitor; return 155; }\n"

CLIENT = r'''#!/usr/bin/env python3
# Fake xodus-cli: one synthetic signed-in account, nothing real.
import json, os, sys
from pathlib import Path
home = Path(os.environ['HOME'])
player = 'ab' * 16
args = [a for a in sys.argv[1:] if a != '--json']
if args[:1] == ['--profile']:
    args = args[2:]
with (home / '.client-calls').open('a') as log:
    log.write(' '.join(args) + '\n')
command = args[0] if args else ''
if command == 'account':
    print((home / '.fixture/account.json').read_text())
elif command == 'account-profiles':
    print((home / '.fixture/profiles.json').read_text())
elif command == 'social':
    social = home / '.fixture/social'
    os.execv(social / 'fake-social-v2.py', ['fake-social-v2.py', str(social), '--profile', player, *args])
elif command == 'library':
    print((home / '.fixture/library.json').read_text())
elif command == 'update':
    versions = json.loads((home / '.fixture/versions.json').read_text())
    print(json.dumps({'version': versions.get(args[1], '1.0.0.0')}))
elif command == 'migrate-accounts':
    print('{}')
else:
    sys.exit(1)
'''

# The fake `ferestre`: `run <id>` waits for `ready-<id>`, then starts a
# `sleep` named like the game, as tests/gui_launch.py does.
CLI = r'''#!/usr/bin/env python3
import json, os, subprocess, sys, time
from pathlib import Path
h = Path(os.environ['HOME']) / '.fixture'
if sys.argv[1:2] != ['run']:
    # An install or update stays queued, so its notification is the queued one.
    if any(a in ('install', 'update') for a in sys.argv[1:2]):
        while not (h / 'end-all').exists(): time.sleep(.05)
    print('{}'); sys.exit(0)
id = sys.argv[2]
(h / ('launch-' + id)).write_text(str(os.getpid()))
while not (h / ('ready-' + id)).exists():
    time.sleep(.03)
# Named as the recipe's executable, which is what tells the window the game is up.
exe = json.loads((h / 'executables.json').read_text()).get(id, 'Game.exe').replace('\\', '/').split('/')[-1]
child = subprocess.Popen(['bash', '-c', 'exec -a "$0" sleep 600', exe])
(h / ('game-pid-' + id)).write_text(str(child.pid))
try:
    while not (h / ('end-' + id)).exists(): time.sleep(.05)
finally:
    child.terminate(); child.wait(timeout=5)
'''


def write(path, text, executable=False):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    if executable:
        path.chmod(0o755)


# ---------------------------------------------------------------- outer stage

def catalogue_entry(name, schema):
    """What the Store would say of the game."""
    pid = IDS[name]
    return {
        "schema": schema, "market": "US", "language": "en-us",
        "product": {
            "product_id": pid,
            "name": name,
            "publisher": "Example Games",
            "product_kind": "Game",
            "download_bytes": int(DOWNLOAD_GB.get(name, 12) * 1_000_000_000),
            "content_ids": [f"00000000-0000-0000-0000-{zlib.crc32(pid.encode()):012d}"],
            "has_packages": True, "has_pc_package": True, "package_format": "MSIXVC",
            "image": "http://127.0.0.1:9/image.png",
            "artwork": {k: "http://127.0.0.1:9/image.png" for k in ("portrait", "landscape", "hero", "logo")},
        },
    }


def slug(name):
    return name.lower().replace(" ", "-")


def program(name):
    return name.replace(" ", "") + ".exe"


def recipe(name):
    """What Ferestre would know of the game, had somebody tested it."""
    text = f"""schema = 1

[title]
product-id = "{IDS[name]}"
name = "{name}"
slug = "{slug(name)}"

[launch]
executable = "{program(name)}"

[runtime]
requires = ["loader.memfd-main-image", "xgameruntime.user"]

[status]
state = "{'playable-with-issues' if name == DETAILS else 'playable'}"
summary = "{'Plays from start to end, with the problem below.' if name == DETAILS else 'Starts and plays; checked by a person.'}"
last-verified = 2026-12-20
verified-with = "A game made up for the screenshots."
"""
    if name == DETAILS:
        text += """
[[issues]]
symptom = "The first start can stay black for a minute"
cause = "The game prepares its shaders first and shows nothing meanwhile."
fix = "Wait for the menu. Later starts are quick."
"""
    return text


def picture_url(name):
    return f"https://pictures.example/{re.sub('[^a-z]+', '-', name.lower())}.png"


def draw_face(name, path, px=208):
    """A friend's picture: a plain face in the friend's colour."""
    from PIL import Image, ImageDraw
    image = Image.new("RGB", (416, 416), FACES[name])
    pen = ImageDraw.Draw(image)
    dark, light = "#1d1f23", "#f4f1ea"
    pen.ellipse((88, 88, 328, 328), light)
    look = list(FACES).index(name)
    for x in (160, 256):
        pen.ellipse((x - 16, 170, x + 16, 170 + (12 if look % 3 == 2 else 40)), dark)
    pen.arc((150, 190, 266, 280), 20, 160, dark, 12)
    if look % 2:
        pen.polygon(((96, 120), (208, 24), (320, 120)), dark)
    else:
        pen.rectangle((120, 60, 296, 112), dark)
    image.resize((px, px), Image.LANCZOS).save(path, "PNG")


def draw_game(path):
    """The game under the bar: a harbour at dusk, drawn here."""
    from PIL import Image, ImageDraw, ImageFilter
    import random
    chance = random.Random(4)
    width, height = 3840, 2160
    image = Image.new("RGB", (width, height))
    pen = ImageDraw.Draw(image)
    sea = 1330

    def blend(stops, share):
        at = min(int(share * (len(stops) - 1)), len(stops) - 2)
        part = share * (len(stops) - 1) - at
        return tuple(int(a + (b - a) * part) for a, b in zip(stops[at], stops[at + 1]))
    for y in range(height):
        sky = blend(((24, 28, 66), (74, 58, 112), (196, 98, 104), (250, 176, 112)), min(y / sea, 1))
        water = blend(((204, 128, 110), (72, 66, 108), (20, 26, 52)), max(y - sea, 0) / (height - sea))
        pen.line((0, y, width, y), sky if y < sea else water)
    for _ in range(170):
        x, y, size = chance.randrange(width), chance.randrange(sea // 2), chance.choice((2, 3, 5))
        pen.ellipse((x, y, x + size, y + size), (230, 226, 236))
    sun = Image.new("L", (width, height))
    ImageDraw.Draw(sun).ellipse((1500, 1030, 2060, 1590), 255)
    ImageDraw.Draw(sun).rectangle((0, sea, width, height), 0)
    glow = sun.filter(ImageFilter.GaussianBlur(140))
    image.paste((255, 206, 140), mask=glow.point(lambda value: value // 2))
    image.paste((255, 226, 170), mask=sun)
    pen = ImageDraw.Draw(image)
    for colour, base, rise in (((120, 78, 116), 1330, 330), ((78, 58, 100), 1330, 210)):
        points, x = [(0, base)], 0
        while x < width + 160:
            points.append((x, base - rise * chance.uniform(.35, 1) * (.35 + abs(x - 1800) / 2400)))
            x += 160
        pen.polygon([*points, (width, base)], colour)
    for _ in range(420):
        y = chance.randint(sea + 8, height)
        near = (y - sea) / (height - sea)
        x, long = int(chance.gauss(1780, 200 + 900 * near)), int(40 + 200 * near)
        pen.line((x, y, x + long, y), (246, 184, 136) if chance.random() < .6 else (52, 50, 92), int(3 + 6 * near))
    # The lighthouse on its rock.
    x = 2800
    rock = ((-470, 1480), (-330, 1250), (-130, 1190), (150, 1210), (390, 1330), (550, 1500))
    pen.polygon([(x + dx, y) for dx, y in rock], (34, 32, 54))
    pen.polygon(((x - 130, 1210), (x - 80, 520), (x + 80, 520), (x + 130, 1210)), (232, 222, 214))
    for top in (640, 860, 1080):
        lean = (top - 520) * 50 / 690
        pen.polygon(((x - 80 - lean, top), (x + 80 + lean, top), (x + 86 + lean, top + 100),
                     (x - 86 - lean, top + 100)), (176, 62, 62))
    pen.rectangle((x - 106, 494, x + 106, 524), (34, 32, 54))
    pen.rectangle((x - 66, 390, x + 66, 494), (255, 236, 170))
    pen.polygon(((x - 86, 390), (x, 300), (x + 86, 390)), (34, 32, 54))
    beam = Image.new("L", (width, height))
    ImageDraw.Draw(beam).polygon(((x, 440), (-400, 0), (-400, 560)), 90)
    image.paste((255, 236, 180), mask=beam.filter(ImageFilter.GaussianBlur(24)))
    pen = ImageDraw.Draw(image)
    for x, y, size in ((900, 1560, 1.5), (2140, 1450, .8), (420, 1420, .6)):
        spot = lambda dx, dy: (x + dx * size, y + dy * size)
        pen.polygon((spot(-190, 0), spot(200, 0), spot(140, 80), spot(-140, 80)), (40, 34, 52))
        pen.polygon((spot(0, -330), spot(0, -24), spot(-150, -24)), (236, 218, 200))
        pen.polygon((spot(16, -290), spot(16, -24), spot(130, -24)), (206, 160, 144))
    image.resize((1920, 1080), Image.LANCZOS).save(path)


def made_up_world(fixture):
    """The Player's friends and chats, as fake-social-v2.py keeps them."""
    now = datetime.datetime.now(datetime.timezone.utc)
    ago = lambda minutes: (now - datetime.timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%SZ")
    numbers = {name: 1 + at for at, name in enumerate(FACES)}
    ids = {name: f"25000000000{number:05}" for name, number in numbers.items()}

    def friend(name, state="Offline", presence=None, **more):
        return fixture.friend(numbers[name], name, state, presence, picture=picture_url(name), **more)

    def chat(number, name, *lines, read=True, muted=False):
        messages = [fixture.message(number * 100 + at, text, None if mine else ids[name], at=ago(minutes))
                    for at, (minutes, mine, text) in enumerate(lines)]
        return {"id": f"c0000000-0000-4000-8000-{number:012}", "type": "OneToOne", "people": [ids[name]],
                "muted": muted, "read_to": messages[-1 if read else 0]["id"], "messages": messages}
    played = lambda name, minutes, unlocked, total, score: {
        "id": "5", "name": name, "picture": picture_url(name), "last_played": ago(minutes), "achievements": {
            "unlocked": unlocked, "total": total, "gamerscore": score, "possible_gamerscore": 1000,
            "percent": score // 10}}
    people = [
        friend(MARIGOLD, "Online", f"{FARM}: Year 2, a rainy day", favorite=True, friends=24, followers=8,
               following=11, bio="Farming before breakfast", recent_games=[
                   played(FARM, 12, 31, 48, 640), played(BOAT, 60 * 26, 9, 30, 310),
                   played(RACE, 60 * 24 * 5, 44, 60, 720)]),
        friend(TEASPOON, "Online", f"{RACE}: Free roam"),
        friend(PANCAKE, "Online", GAME, favorite=True),
        friend(MARMALADE, "Away", "Home"),
        friend(KETTLE, presence="Last seen 2h ago: Teapot Kingdoms"),
        fixture.person(numbers[STRANGER], STRANGER, request_received=True, picture=picture_url(STRANGER)),
        *(fixture.person(numbers[name], name, picture=picture_url(name)) for name in FOUND),
    ]
    people[0]["gamerscore"] = 18240
    chats = [
        chat(1, MARIGOLD, (52, True, "Did you find the last of the golden berries?"),
             (49, False, "Two of them! The third is somewhere up the hill."),
             (47, True, "Take the lantern, it gets dark early now."),
             (14, False, "Got it. The whole barn is full!"),
             (11, True, "Nice. Want to race after dinner?"),
             (3, False, "Yes! Give me half an hour."), read=False),
        chat(2, PANCAKE, (95, False, "The storm level is much easier with two boats."),
             (90, True, "Saving that one for the weekend.")),
        chat(3, TEASPOON, (60 * 5, True, "Good race, that last corner was close!"),
             (60 * 5 - 4, False, "I still say the kerb was in the way.")),
        chat(4, KETTLE, (60 * 27, False, "The castle has a roof at last.")),
    ]
    invites = [{"id": "0a1b2c3d-0000-4000-8000-00000000abcd", "xuid": ids[TEASPOON], "gamertag": TEASPOON,
                "at": ago(2), "expires": "2099-12-24T21:30:00Z", "seen": False}]
    return {PLAYER: {"people": people, "chats": chats, "parties": [], "invites": invites}}


def social_fixture(repo):
    """The tests' stand-in for the client's `social` commands, as a module."""
    path = repo / "crates/ferestre-core/tests/fixtures/fake-social-v2.py"
    spec = importlib.util.spec_from_file_location("fake_social", path)
    module = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True  # tests/test_ci_changes.py goes through that folder.
    spec.loader.exec_module(module)
    return path, module


def build_people(repo, t):
    """The Player, the friends and their pictures, in the demo HOME."""
    path, fixture = social_fixture(repo)
    social = t / ".fixture/social"
    social.mkdir()
    shutil.copy2(path, social)
    write(social / "world.json", json.dumps(made_up_world(fixture)))
    write(t / ".fixture/profiles.json", json.dumps({
        "schema": 1, "capabilities": [
            "store-player-accounts", "social-v2", "send-message-v1", "social-search-v1", "add-friend-v1", "chat-session-v1"],
        "default_profile": PLAYER, "profiles": [{
            "id": PLAYER, "label": ACCOUNT["gamertag"], "signed_in": True, "legacy_saves": True,
            "save_namespace": "ab" * 32}]}))
    pictures = t / ".cache/ferestre/bar-pictures"
    pictures.mkdir(mode=0o700)
    place = lambda name: pictures / hashlib.sha256(picture_url(name).encode()).hexdigest()
    for name in FACES:
        draw_face(name, place(name))
    for name in PLAYED:
        shutil.copyfile(t / f".cache/ferestre/catalog/images/{IDS[name]}-64.png", place(name))


def build_template(repo, scratch):
    """The demo HOME, written under scratch/template and copied into each
    namespace's /home/player. All paths in it are written as /home/player."""
    t = scratch / "template"
    cat_schema = int(re.search(r"const CACHE_SCHEMA: u32 = (\d+);",
                               (repo / "crates/ferestre-core/src/catalog.rs").read_text())[1])
    list_schema = int(re.search(r"const LISTING_SCHEMA: u32 = (\d+);",
                                (repo / "crates/ferestre-core/src/gamepass.rs").read_text())[1])
    titles = t / ".fixture/titles"
    titles.mkdir(parents=True)
    shutil.copy2(repo / "titles/capabilities.toml", titles)
    out = t / ".cache/ferestre/catalog"
    (out / "images").mkdir(parents=True)
    for name, pid in IDS.items():
        (out / f"{pid}.json").write_text(json.dumps(catalogue_entry(name, cat_schema)))
        readme_art.covers(name, out / "images", pid)
        if name != UNTESTED:
            write(titles / f"{pid}.toml", recipe(name))
    # Installed titles: tiny fake folders, as the GUI tests make them.
    state = t / ".local/state/ferestre"
    now = time.time()
    for n, name in enumerate(INSTALLED):
        pid = IDS[name]
        d = t / "Games" / slug(name)
        write(d / "MicrosoftGame.config", f"<Game><StoreId>{pid}</StoreId></Game>")
        write(d / "appxmanifest.xml", '<Package><Identity Name="Demo.Game" Version="1.0.0.0"/></Package>')
        write(d / ".xodus-streaming.msixvc", "")
        record = {"product_id": pid, "dir": str(DEMO_HOME / "Games" / slug(name)),
                  "content_ids": ["00000000-0000-0000-0000-00000000000%d" % n], "package_version": "1.0.0.0"}
        write(state / f"installed/{pid}.json", json.dumps(record))
        if name == UPDATE:
            write(state / f"updates/{pid}.json", json.dumps({"schema": 1, "record": record, "available": "1.2.0.0"}))
            write(t / ".fixture/versions.json", json.dumps({record["content_ids"][0]: "1.2.0.0"}))
        played = state / f"launches/{pid}.stderr"
        write(played, "")
        os.utime(played, (now - 3600 * (n + 1) * 7, now - 3600 * (n + 1) * 7))
    items = [{"productId": IDS[name], "productType": "Game", "status": "Active"} for name in OWNED]
    write(state / "library.json", json.dumps({"count": len(items), "items": items}))
    write(t / ".fixture/library.json", json.dumps({"count": len(items), "items": items}))
    write(state / "gamepass.json", json.dumps({
        "schema": list_schema, "fetched": int(now), "market": "US", "product_ids": [IDS[name] for name in GAMEPASS],
        "tiers": {"included": {IDS[name]: ["PCSubMetadata"] for name in GAMEPASS}}}))
    write(state / "account.json", json.dumps(ACCOUNT))
    write(t / ".fixture/account.json", json.dumps(ACCOUNT))
    # Runtime, client and CLI fakes.
    rt = t / RUNTIME
    write(rt / "proton", "#!/bin/sh\nexit 0\n", True)
    write(rt / "version", "0 demo\n")
    write(rt / "files/share/ferestre/capabilities.json", json.dumps(
        {"capabilities": ["loader.memfd-main-image", "xgameruntime.user"]}))
    write(rt / "files/bin/wineserver", "#!/bin/sh\nexit 0\n", True)
    # A wine beside wineserver lets the already-running dialog describe the usual
    # close (ask the game, then end it after the wait), not the rare fallback.
    write(rt / "files/bin/wine", "#!/bin/sh\nexit 0\n", True)
    write(t / ".fixture/client/xodus-cli", CLIENT, True)
    build_people(repo, t)
    write(t / ".fixture/bin/ferestre", CLI, True)
    write(t / ".fixture/executables.json", json.dumps(
        {pid: program(name) for name, pid in IDS.items()}))
    write(t / ".config/gtk-4.0/settings.ini", "[Settings]\ngtk-enable-animations=true\n")
    (t / "Steam").mkdir()


def pretend_sizes():
    """Has Ferestre find the games' sizes where it keeps them once measured: the
    folders here are empty."""
    for name, size in INSTALLED.items():
        folder = DEMO_HOME / "Games" / slug(name)
        record = json.loads((DEMO_HOME / f".local/state/ferestre/installed/{IDS[name]}.json").read_text())

        def stamp(path):
            info = path.stat()
            both = lambda ns: [ns // 10**9, ns % 10**9]
            return {"device": info.st_dev, "inode": info.st_ino, "modified": both(info.st_mtime_ns),
                    "changed": both(info.st_ctime_ns), "len": info.st_size}
        write(DEMO_HOME / f".cache/ferestre/disk-usage/{IDS[name]}.json", json.dumps({
            "schema": 1, "bytes": int(size * 1e9), "fingerprint": {
                "dir": str(folder), "root": stamp(folder), "manifest": stamp(folder / "appxmanifest.xml"),
                "record": record}}))


def overlay_binary(args):
    return Path(args.overlay) if args.overlay else Path(args.binary).with_name("ferestre-overlay")


def prepare_scratch(repo, args):
    SCRATCH_ROOT.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="run-", dir=SCRATCH_ROOT))
    (scratch / "out").mkdir()
    shutil.copytree(repo / "tests", scratch / "tests", ignore=shutil.ignore_patterns("__pycache__", "fixtures"))
    (scratch / "tools").mkdir()
    for name in ("readme-screenshots.py", "readme_art.py"):
        shutil.copy2(Path(__file__).resolve().with_name(name), scratch / "tools")
    build_template(repo, scratch)
    if Path(args.binary).is_file():
        shutil.copy2(Path(args.binary).resolve(), scratch / "template/.fixture/bin/ferestre-gui")
    if overlay_binary(args).is_file():
        shutil.copy2(overlay_binary(args).resolve(), scratch / "template/.fixture/bin/ferestre-overlay")
        # Where the tests' own modules look for it.
        fixtures = Path("crates/ferestre-core/tests/fixtures")
        shutil.copytree(repo / fixtures, scratch / fixtures)
        (scratch / "sdl").mkdir()
        subprocess.run(["cc", "-shared", "-fPIC", str(repo / "tests/overlay/fake_sdl.c"), "-o",
                        str(scratch / "sdl/libSDL2-2.0.so.0")], check=True)
        draw_game(scratch / "game.png")
    # The tests' fake SDL: a controller whose state is a file.
    sys.path.insert(0, str(repo / "tests"))
    from gui_controller import SDL
    write(scratch / "sdl.c", SDL)
    (scratch / "template/.fixture/lib").mkdir()
    subprocess.run(["cc", "-shared", "-fPIC", str(scratch / "sdl.c"), "-o",
                    str(scratch / "template/.fixture/lib/libSDL2-2.0.so.0")], check=True)
    write(scratch / "screen.c", HANDHELD_SCREEN)
    subprocess.run(["cc", "-shared", "-fPIC", str(scratch / "screen.c"), "-o",
                    str(scratch / "template/.fixture/lib/handheld-screen.so")], check=True)
    write(scratch / "passwd", "root:x:0:0:root:/root:/bin/sh\n"
          f"player:x:{os.getuid()}:{os.getgid()}:Player One:{DEMO_HOME}:/bin/sh\n"
          "nobody:x:65534:65534:Nobody:/:/usr/bin/nologin\n")
    write(scratch / "group", f"root:x:0:\nplayer:x:{os.getgid()}:\nnobody:x:65534:\n")
    write(scratch / "hostname", "ferestre-demo\n")
    write(scratch / "config.json", json.dumps({
        "renderer": args.renderer, "uid": os.getuid(), "gid": os.getgid(),
        "outer_mnt_ns": os.readlink("/proc/self/ns/mnt"),
        "outer_net_ns": os.readlink("/proc/self/ns/net"),
        "real_home": pwd.getpwuid(os.getuid()).pw_dir,
        "debug": args.debug}))
    return scratch


def optimise(source, dest):
    """The pixels alone, in a small file. The colours of plain areas stay as they
    are. In the artwork and behind a dialog every value is made a multiple of
    four: nobody sees that, and the files are a third smaller."""
    from PIL import Image, ImageChops
    image = Image.open(source).convert("RGB")
    rounded = image.point([min((value + 2) // 4 * 4, 255) for value in range(256)] * 3)
    often = image.width * image.height // 1000
    plain = Image.new("L", image.size)
    for count, colour in image.getcolors(1 << 24):
        if count > often:
            apart = ImageChops.difference(image, Image.new("RGB", image.size, colour)).split()
            apart = ImageChops.lighter(ImageChops.lighter(apart[0], apart[1]), apart[2])
            plain = ImageChops.lighter(plain, apart.point([255] + [0] * 255))
    rounded.paste(image, mask=plain)
    rounded.save(dest, optimize=True)


def outer(args):
    repo = Path(__file__).resolve().parent.parent
    names = list(SHOTS) if not args.only else args.only.split(",")
    unknown = [n for n in names if n not in SHOTS]
    if unknown:
        raise SystemExit(f"unknown screenshot(s): {', '.join(unknown)}; known: {', '.join(SHOTS)}")
    needed = {overlay_binary(args) if name in BAR else Path(args.binary) for name in names}
    for binary in sorted(needed):
        if not binary.is_file():
            raise SystemExit(f"no program at {binary}; build it first (see the top of this file)")
    import readme_check
    words = readme_check.own_words(args.private)
    out = Path(args.out).resolve() if args.out else repo / "docs/screenshots"
    out.mkdir(parents=True, exist_ok=True)
    scratch = prepare_scratch(repo, args)
    failed = []
    try:
        for name in names:
            for attempt in range(2):
                print(f"== {name}" + (" (retry)" if attempt else ""), flush=True)
                code = subprocess.call(
                    ["unshare", "--user", "--map-root-user", "--mount", "--uts", "--net", "--pid", "--fork",
                     "--kill-child", "--mount-proc", sys.executable, "-I",
                     str(scratch / "tools/readme-screenshots.py"), "--stage", "ns", "--scratch", str(scratch),
                     "--shot", name], timeout=240)
                if code == 0 and (scratch / "out" / f"{name}.png").is_file():
                    clean = scratch / "out" / f"{name}-clean.png"
                    optimise(scratch / "out" / f"{name}.png", clean)
                    problems = (readme_check.png_problems(clean.read_bytes())
                                + readme_check.text_problems((scratch / "out" / f"{name}.txt").read_text(), words))
                    if problems:
                        print(f"   not kept: {'; '.join(problems)}")
                        failed.append(name)
                        break
                    shutil.copyfile(clean, out / f"{name}.png")
                    print(f"   {out / (name + '.png')} ({(out / (name + '.png')).stat().st_size // 1024} KB)")
                    break
            else:
                failed.append(name)
    finally:
        if args.keep:
            print("scratch kept in", scratch)
        else:
            shutil.rmtree(scratch, ignore_errors=True)
    if failed:
        raise SystemExit("failed: " + ", ".join(failed))


# ------------------------------------------------- namespace and session stages

def ns_stage(args):
    """Root in a private user namespace: hide every real home and mount, set
    up the demo home and identity, then drop back to the real uid."""
    scratch = Path(args.scratch)
    config = json.loads((scratch / "config.json").read_text())
    if os.readlink("/proc/self/ns/mnt") == config["outer_mnt_ns"]:
        raise SystemExit("refusing: not in a private mount namespace")

    def mount(*argv):
        subprocess.run(["mount", *argv], check=True)
    mount("--make-rprivate", "/")
    width, height = SHOTS[args.shot][:2]
    # 700 GiB of tmpfs: only what is written is used, and it is the free space
    # the install dialog reports.
    mount("-t", "tmpfs", "-o", "size=700g,mode=755", "tmpfs", "/home")
    for hidden in ("/run/user", "/run/media", "/media", "/mnt", "/sys/class/power_supply"):
        if os.path.isdir(hidden) and not os.path.islink(hidden):
            mount("-t", "tmpfs", "-o", "size=64m,mode=755", "tmpfs", hidden)
    # The desktop's X server has its socket and lock file here. A KWin that cannot
    # see that server's process would take the lock file for a dead one's and
    # delete it. The sockets without a file are out of reach by --net.
    mount("-t", "tmpfs", "-o", "size=1g,mode=1777", "tmpfs", "/tmp")
    os.mkdir("/tmp/.X11-unix")
    os.chmod("/tmp/.X11-unix", 0o1777)
    for name in ("passwd", "group", "hostname"):
        mount("--bind", str(scratch / name), f"/etc/{name}")
    socket.sethostname("ferestre-demo")
    shutil.copytree(scratch / "template", DEMO_HOME, symlinks=True)
    pretend_sizes()
    # Without the notification a first start has about the in-game bar.
    window = dict(SHOTS[args.shot][2], in_game_bar_announced=True)
    write(DEMO_HOME / ".config/ferestre/window.json", json.dumps(window))
    if args.shot == "notifications":
        # The start animation would cover the window until they are gone.
        write(DEMO_HOME / ".config/gtk-4.0/settings.ini", "[Settings]\ngtk-enable-animations=false\n")
    runtime = Path(f"/run/user/{config['uid']}")
    runtime.mkdir(mode=0o700)
    env = {"PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": str(DEMO_HOME), "USER": "player",
           "LOGNAME": "player", "XDG_RUNTIME_DIR": str(runtime), "LANG": "en_US.UTF-8", "TZ": "UTC"}
    conf = runtime / "session.conf"
    conf.write_text("<busconfig><type>session</type><listen>unix:tmpdir=" + str(runtime) +
                    "</listen><auth>EXTERNAL</auth><policy context=\"default\"><allow send_destination=\"*\"/>"
                    "<allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>")
    os.execvpe("unshare", ["unshare", "--user", f"--map-user={config['uid']}", f"--map-group={config['gid']}",
                           "dbus-run-session", f"--config-file={conf}", "--",
                           sys.executable, "-I", str(scratch / "tools/readme-screenshots.py"),
                           "--stage", "shoot", "--scratch", str(scratch), "--shot", args.shot,
                           "--size", f"{width}x{height}"], env)


def refuse_unless_private(config):
    real_home = config["real_home"]
    problems = []
    if os.environ.get("HOME") != str(DEMO_HOME):
        problems.append(f"HOME is {os.environ.get('HOME')!r}, not {DEMO_HOME}")
    if real_home != str(DEMO_HOME) and os.path.exists(real_home):
        problems.append(f"the real home {real_home} is reachable")
    if os.readlink("/proc/self/ns/mnt") == config["outer_mnt_ns"]:
        problems.append("not in a private mount namespace")
    if os.readlink("/proc/self/ns/net") == config["outer_net_ns"]:
        problems.append("not in a private network namespace")
    if list(Path("/tmp").glob(".X*-lock")):
        problems.append("the desktop's /tmp is reachable")
    if Path(DEMO_HOME / ".config/ferestre").resolve().is_relative_to(Path(real_home)):
        problems.append("the config folder is inside the real home")
    if problems:
        raise SystemExit("refusing to start the GUI: " + "; ".join(problems))


def shoot_stage(args):
    scratch = Path(args.scratch)
    config = json.loads((scratch / "config.json").read_text())
    refuse_unless_private(config)
    sys.path.insert(0, str(scratch / "tests"))
    width, height = (int(v) for v in args.size.split("x"))
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    session = runtime / "session"
    for part in ("config", "data"):
        (session / part).mkdir(parents=True, exist_ok=True)
    (session / "config/kwinrulesrc").write_text(
        "[General]\ncount=1\nrules=1\n\n[1]\nDescription=max\nmaximizehoriz=true\nmaximizehorizrule=3\n"
        "maximizevert=true\nmaximizevertrule=3\nnoborder=true\nnoborderrule=3\nwmclass=ferestre\nwmclassmatch=2\n")
    env = dict(os.environ, XDG_CONFIG_HOME=str(session / "config"), XDG_DATA_HOME=str(session / "data"),
               QT_QPA_PLATFORM="offscreen", KWIN_SCREENSHOT_NO_PERMISSION_CHECKS="1")
    for key in ("DISPLAY", "WAYLAND_DISPLAY", "AT_SPI_BUS_ADDRESS"):
        env.pop(key, None)
    lines = subprocess.check_output(["dbus-daemon", "--session", "--fork", "--print-address=1", "--print-pid=1"],
                                    text=True, env=env).splitlines()
    env["AT_SPI_BUS_ADDRESS"] = lines[0]
    os.environ["AT_SPI_BUS_ADDRESS"] = lines[0]
    children = []
    log = (scratch / "out" / f"{args.shot}-session.log").open("wb")
    try:
        registry = next(p for p in ("/usr/lib/at-spi2-registryd", "/usr/libexec/at-spi2-registryd",
                                    "/usr/libexec/at-spi2-core/at-spi2-registryd") if Path(p).is_file())
        children.append(subprocess.Popen([registry], env=env, stdout=log, stderr=log))
        if args.shot in BAR:
            BarScene(scratch, config, args.shot, width, height, log).run()
            return
        children.append(subprocess.Popen(
            ["kwin_wayland", "--virtual", "--width", str(width), "--height", str(height), "--no-lockscreen",
             "--no-global-shortcuts", "--no-kactivities", "--socket", SOCKET], env=env, stdout=log, stderr=log))
        until = time.monotonic() + 20
        while not (runtime / SOCKET).exists():
            if children[-1].poll() is not None or time.monotonic() > until:
                raise SystemExit("private KWin did not start")
            time.sleep(0.1)
        os.environ["WAYLAND_DISPLAY"] = SOCKET
        Scene(scratch, config, args.shot, width, height).run()
    finally:
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    child.kill()
        os.kill(int(lines[1]), signal.SIGTERM)


# ------------------------------------------------------------------ the scenes

class Scene:
    def __init__(self, scratch, config, shot, width, height):
        self.scratch, self.config, self.shot = scratch, config, shot
        self.width, self.height = width, height
        import gui_smoke
        self.s = gui_smoke
        self.fixture = DEMO_HOME / ".fixture"
        self.process = None
        self.games = []

    def env(self):
        h, f = DEMO_HOME, self.fixture
        env = dict(os.environ, HOME=str(h), XDG_CONFIG_HOME=str(h / ".config"),
                   XDG_STATE_HOME=str(h / ".local/state"), XDG_CACHE_HOME=str(h / ".cache"),
                   XDG_DATA_HOME=str(h / ".local/share"), FERESTRE_TITLES=str(f / "titles"),
                   XODUS_CLI_DIR=str(f / "client"), XODUS_PROTON_DIR=str(h / RUNTIME),
                   XODUS_STEAM_DIR=str(h / "Steam"), XODUS_GAMES_DIR=str(h / "Games"),
                   FERESTRE_MARKET="US", FERESTRE_LANGUAGE="en-us",
                   GTK_A11Y="atspi", FERESTRE_APPLICATION_ID=APP_ID, GDK_BACKEND="wayland",
                   GTK_USE_PORTAL="0", WAYLAND_DISPLAY=SOCKET, FERESTRE_TEST_NATIVE_WAYLAND="1",
                   FERESTRE_TEST_WM="1", FERESTRE_TEST_PRIVATE_KWIN="1")
        for key in ("APPDIR", "APPIMAGE", "FERESTRE_PACKAGE_VERSION", "FERESTRE_SCRIPTS_DIR",
                    "LIBGL_ALWAYS_SOFTWARE", "GSK_RENDERER", "QT_QPA_PLATFORM", ):
            env.pop(key, None)
        if self.config["renderer"] != "default":
            env["GSK_RENDERER"] = self.config["renderer"]
        for key in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"):
            env[key] = "http://127.0.0.1:9"
        env["NO_PROXY"] = env["no_proxy"] = ""
        if SHOTS[self.shot][3]:
            env["LD_LIBRARY_PATH"] = str(f / "lib")
            env["LD_PRELOAD"] = str(f / "lib/handheld-screen.so")
            env["FERESTRE_TEST_PAD_FILE"] = str(f / "pad")
        return env

    def pad(self, buttons=0, kind=2):
        (self.fixture / "pad-next").write_bytes(struct.pack("<Hhhhh2xii", buttons, 0, 0, 0, 0, kind, 1))
        (self.fixture / "pad-next").replace(self.fixture / "pad")

    def capture(self, wait=1.5, crop=None):
        """The virtual screen, through KWin's ScreenShot2."""
        time.sleep(wait)
        import gi
        gi.require_version("Gio", "2.0")
        from gi.repository import Gio, GLib
        from PIL import Image
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        r, w = os.pipe()
        fds = Gio.UnixFDList.new()
        index = fds.append(w)
        chunks = []

        def reader():
            while True:
                c = os.read(r, 1 << 20)
                if not c:
                    break
                chunks.append(c)
        thread = threading.Thread(target=reader, daemon=True)
        thread.start()
        result, _ = bus.call_with_unix_fd_list_sync(
            "org.kde.KWin", "/org/kde/KWin/ScreenShot2", "org.kde.KWin.ScreenShot2", "CaptureWorkspace",
            GLib.Variant("(a{sv}h)", ({"native-resolution": GLib.Variant("b", True)}, index)),
            GLib.VariantType("(a{sv})"), Gio.DBusCallFlags.NONE, -1, fds, None)
        os.close(w)
        meta = result.unpack()[0]
        need = meta["stride"] * meta["height"]
        until = time.monotonic() + 20
        while sum(map(len, chunks)) < need and time.monotonic() < until:
            time.sleep(0.05)
        data = b"".join(chunks)[:need]
        # QImage formats 4-6 are 32-bit xRGB words: BGRA bytes on little endian.
        raw = "BGRA" if meta.get("format", 4) in (4, 5, 6) else "RGBA"
        image = Image.frombuffer("RGBA", (meta["width"], meta["height"]), data, "raw", raw, meta["stride"], 1)
        out = self.scratch / "out" / f"{self.shot}.png"
        image = image.convert("RGB")
        if crop:
            image = image.crop(crop)
        image.save(out)
        # For the check: all of it, also what is blurred or cropped away.
        out.with_suffix(".txt").write_text("\n".join(self.s.texts(self.app)))
        print("captured", out.name, meta["width"], meta["height"], flush=True)

    def start(self):
        s = self.s
        s.Atspi.init()
        if SHOTS[self.shot][3]:
            self.pad()
        with (self.scratch / "out" / f"{self.shot}-gui.log").open("wb") as log:
            self.process = subprocess.Popen([self.fixture / "bin/ferestre-gui"], env=self.env(),
                                            stdout=log, stderr=log)
        self.app = s.find_app(self.process.pid, time.monotonic() + 30)
        self.frame = s.wait_for(self.app, lambda r: next(iter(s.find_all(r, role="frame")), None),
                                "the window", time.monotonic() + 30)

    def wait(self, test, what, limit=20):
        return self.s.wait_for(self.app, test, what, time.monotonic() + limit)

    def driver(self):
        from controller_driver import Driver
        return Driver(self.app, lambda buttons=0, kind=2: self.pad(buttons, kind), kind=2)

    def library(self):
        s = self.s
        if SHOTS[self.shot][2].get("fullscreen"):
            # Fullscreen has a row of section buttons instead of the sidebar.
            s.click(self.wait(lambda r: next(iter(s.find_all(r, role="button", name="My games")), None),
                              "the My games tab"))
        else:
            s.select_in_list(self.frame, "My Library")
        self.wait(lambda _: s.row_button(self.frame, UPDATE, "Update"), "the library to settle")

    def run(self):
        try:
            self.start()
            getattr(self, "scene_" + self.shot.replace("-", "_"))()
        except Exception:
            if self.config.get("debug") and getattr(self, "app", None) is not None:
                self.s.dump(self.app, "scene failure")
            raise
        finally:
            (self.fixture / "end-all").write_text("")
            for name in self.fixture.glob("launch-*"):
                (self.fixture / ("end-" + name.name[7:])).write_text("")
            if self.process is not None and self.process.poll() is None:
                self.process.terminate()
                try:
                    self.process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    self.process.kill()
            for game in self.games:
                if game.poll() is None:
                    game.kill()

    # One method per picture.
    def scene_home(self):
        time.sleep(6)
        self.capture(1)

    scene_home_ultrawide = scene_home

    def scene_library_handheld(self):
        self.library()
        time.sleep(2)
        self.dismiss_notifications()
        self.driver().seek(f"{FOCUS} · Play")
        self.capture(2)

    def start_running(self):
        s, name = self.s, RUNNING
        self.library()
        (self.fixture / f"ready-{IDS[RUNNING]}").write_text("")
        driver = self.driver()
        driver.seek(f"{name} · Play")
        driver.press(0, lambda root: s.row_button(root, name, "Stop"), "the game to run")
        self.wait(lambda _: s.row_button(self.frame, name, "Return to game"), "the game to be up")
        time.sleep(1.5)  # the card is rebuilt once the game is up
        return driver

    def scene_running_game(self):
        name = RUNNING
        driver = self.start_running()
        time.sleep(1)
        self.dismiss_notifications()
        driver.seek(f"{name} · Return to game")
        self.capture(2)

    def dismiss_notifications(self):
        s = self.s
        for button in s.find_all(self.frame, name="Dismiss notification"):
            try:
                s.click(button)
            except Exception:
                pass
        time.sleep(1)

    def scene_stop_confirmation(self):
        s, name = self.s, RUNNING
        driver = self.start_running()
        for attempt in range(4):
            driver.seek(f"{name} · Stop")
            time.sleep(0.5)
            driver.pulse(0)
            try:
                s.wait_for(self.app, lambda root: s.find_all(root, role="button", name="Stop Game"),
                           "the Stop dialog", time.monotonic() + 4)
                break
            except s.Failure:
                if attempt == 3:
                    raise
        self.capture(2.5)

    def scene_install_game(self):
        s, name = self.s, INSTALL
        self.library()
        driver = self.driver()
        driver.seek(f"{name} · Install")
        # Its details open first, with Install selected.
        driver.press(0, lambda root: s.find_all(root, role="button", name=f"Install {name}"), "the details")
        time.sleep(2)
        driver.press(0, lambda root: f"Install {name}?" in s.texts(root),
                     "the install dialog")
        self.capture(3)

    def scene_notifications(self):
        s = self.s
        self.library()
        # There is no network, and the window says so once.
        self.wait(lambda _: self.alerts(), "the notice about the catalogue", 30)
        self.dismiss_notifications()
        started = {IDS[name]: name for name in STARTED}
        # In quick succession: each notification is there for five seconds.
        for pid, name in started.items():
            for _ in range(20):
                s.click_named(self.frame, f"{name} · Play")
                until = time.monotonic() + 1
                while not (self.fixture / f"launch-{pid}").exists() and time.monotonic() < until:
                    time.sleep(0.02)
                if (self.fixture / f"launch-{pid}").exists():
                    break
        self.wait(lambda _: {f"Starting {name}" for name in started.values()} <= set(self.alerts()),
                  "all three notifications", 4)
        self.capture(0.3)

    def alerts(self):
        s, found = self.s, []
        for node, _ in s.walk(self.frame):
            try:
                if node.get_role_name() == "alert" and node.get_state_set().contains(s.Atspi.StateType.SHOWING):
                    found.append(node.get_name())
            except s.GLib.GError:
                continue
        return found

    def scene_compact_sidebar(self):
        self.wait(lambda root: self.s.find_all(root, role="button", name=RUNNING),
                  "recent game in the compact rail")
        self.scene_home()

    def scene_already_running(self):
        s, name = self.s, RUNNING
        self.library()
        prefix = DEMO_HOME / "Games" / f"{slug(RUNNING)}-proton" / "pfx"
        prefix.mkdir(parents=True, exist_ok=True)
        game = subprocess.Popen([f"C:\\Games\\{program(RUNNING)}", "600"], executable="sleep",
                                env={"WINEPREFIX": f"{prefix}/", "PATH": os.environ["PATH"]})
        self.games.append(game)
        time.sleep(0.5)
        title = f"{name} is already running"
        for _ in range(3):
            s.click_named(self.frame, f"{name} · Play")
            try:
                s.wait_for(self.app, lambda r: title in s.texts(r), title, time.monotonic() + 8)
                break
            except s.Failure:
                continue
        else:
            raise s.Failure("no already-running dialog")
        self.capture(2.5)


    def scene_library(self):
        self.library()
        time.sleep(2)
        self.dismiss_notifications()
        self.capture(2)

    def menu_item(self, name, item):
        s = self.s
        self.library()
        s.click_named(self.frame, f"More actions for {name}")
        time.sleep(1)
        s.click_named(self.app, item)

    def scene_game_details(self):
        self.menu_item(DETAILS, "Game details")
        # Without the network the catalog's part of the page is an error line.
        self.capture(5, crop=(170, 20, 1110, 570))

    def scene_launch_settings(self):
        self.menu_item(RUNNING, "Edit launch settings")
        self.capture(3)

    def shown(self, words, role=None):
        """The first thing on the screen with these words, or that begins with
        them if it is a button."""
        s = self.s
        return self.wait(lambda _: next((
            node for node in s.find_all(self.frame, role=role)
            if words in (node.get_name() or "") and (not role or node.get_name().startswith(words))
            and node.get_state_set().contains(s.Atspi.StateType.SHOWING)), None), f"“{words}”")

    def scene_friends(self):
        self.s.select_in_list(self.frame, "Friends")
        for name in (*FRIENDS, "Friend requests"):
            self.shown(name)
        time.sleep(2)
        self.dismiss_notifications()
        self.capture(2)

    def open_chat(self):
        self.s.select_in_list(self.frame, "Friends")
        self.s.click(self.shown(MARIGOLD, "button"))
        self.shown("You: Nice. Want to race after dinner?")

    def scene_chat(self):
        self.open_chat()
        self.dismiss_notifications()
        self.capture(2)

    def scene_friend_card(self):
        self.open_chat()
        self.s.click(self.shown("View profile", "button"))
        self.shown("31 of 48 achievements")
        self.dismiss_notifications()
        self.capture(2)

    def scene_player_search(self):
        s = self.s
        s.select_in_list(self.frame, "Friends")
        self.shown(MARIGOLD)
        field = self.wait(lambda _: next((
            node for node, _ in s.walk(self.frame) if node.get_editable_text_iface()
            and node.get_state_set().contains(s.Atspi.StateType.SHOWING)), None), "the search field")
        s.Atspi.EditableText.set_text_contents(field.get_editable_text_iface(), "lantern")
        s.click(self.shown("Search Xbox for", "button"))
        for name in FOUND:
            self.shown(name)
        self.dismiss_notifications()
        self.capture(2)


class BarScene:
    """The in-game bar over a picture of a game, in the private KWin session of
    tests/overlay_session.py and with the stand-ins of tests/overlay_widgets.py."""

    def __init__(self, scratch, config, shot, width, height, log):
        import overlay_checks
        import overlay_friends
        import overlay_session
        import overlay_widgets
        self.checks, self.friends, self.widgets = overlay_checks, overlay_friends, overlay_widgets
        self.scratch, self.shot = scratch, shot
        if config["renderer"] != "default":
            os.environ["GSK_RENDERER"] = config["renderer"]
        overlay_session.WIDTH, overlay_session.HEIGHT = width, height
        self.args = argparse.Namespace(
            session="kwin", scales=[1], logical=[width, height], scene=str(scratch / "game.png"), few=False,
            overlay=DEMO_HOME / ".fixture/bin/ferestre-overlay", sdl=scratch / "sdl", out=scratch / "out", prefix="")
        self.session = overlay_session.KWin(self.args, Path(os.environ["XDG_RUNTIME_DIR"]), log)

    def run(self):
        self.tree = self.checks.Tree()
        try:
            self.rig = self.widgets.Rig(self.args, self.session, self.session.runtime)
            getattr(self, "scene_" + self.shot.replace("-", "_"))()
        finally:
            self.session.finish()

    def capture(self, wait=1):
        # Away from everything that lights up under the pointer.
        self.session.move(self.args.logical[0] / 2, self.args.logical[1] - 4)
        time.sleep(wait)
        self.rig.shot(self.shot)
        names = sorted(name for name in self.tree.names() if name)
        (self.scratch / "out" / f"{self.shot}.txt").write_text("\n".join(names))

    def sees(self, words):
        if not self.checks.soon(lambda: self.tree.says(words), 20):
            raise RuntimeError(f"the bar does not say “{words}”, but {sorted(filter(None, self.tree.names()))}")

    def press(self, *names):
        """Presses the first thing whose name begins with one of these words,
        the first of them before the others."""
        def find():
            nodes = [node for node, states in self.tree.nodes()
                     if states.contains(self.tree.Atspi.StateType.SHOWING) and node.get_action_iface()]
            return next((node for name in names for node in nodes if (node.get_name() or "").startswith(name)), None)
        if not self.checks.soon(find, 20):
            raise RuntimeError(f"the bar has no button {names}, but {sorted(filter(None, self.tree.names()))}")
        find().get_action_iface().do_action(0)
        time.sleep(.5)

    def scene_in_game_bar(self):
        self.start(open_=["session", "games", "audio", "performance", "achievements", "friends"])
        self.rig.open()
        self.sees(MARIGOLD)
        self.sees("Full House")
        self.sees("Tin Rockets")
        self.capture(65)  # For a full graph.

    def scene_pinned_widgets(self):
        self.start(open_=["session"], pinned=["performance", "friends"])
        self.rig.open()
        time.sleep(1)
        self.rig.close()
        self.rig.state(unlocked=self.widgets.ACHIEVEMENTS[1])
        self.sees("Full House")
        self.capture(.5)

    def start(self, open_, pinned=()):
        """The bar with everything it shows given to it, so that there is a volume
        without a sound server and a frame rate without a game."""
        rig, widgets = self.rig, self.widgets
        faces, plain = {picture_url(name): name for name in FACES}, widgets.draw
        widgets.draw = lambda url, path, px=208: (
            draw_face(faces[url], path, px) if url in faces else plain(url, path, px))
        rig.art.update({url: self.session.runtime / f"face-{at}" for at, url in enumerate(faces)})
        world = json.loads((DEMO_HOME / ".fixture/social/world.json").read_text())
        friends = [dict(person, recent_games=None) for person in world[PLAYER]["people"] if person["friend"]]
        rig.layout.write_text(json.dumps(dict(self.checks.screen(rig, open_, open_[-1]), pinned=list(pinned))))
        rig.frames.stopped = True
        threading.Thread(target=self.frames, args=(rig.frames,), daemon=True).start()
        rig.start()
        rig.state(**dict(widgets.READY, player_name=ACCOUNT["gamertag"],
                         games={"last": self.played()}, people=dict(widgets.people(friends), player=ACCOUNT["gamertag"])))

    @staticmethod
    def frames(counter):
        """An even 120 frames a second, whatever else this computer does."""
        time.sleep(.2)
        last, chance = time.monotonic_ns(), random.Random(1)
        while True:
            while last < time.monotonic_ns():
                last += int(1e9 / 120 * chance.uniform(.86, 1.14) * (1.3 if counter.total % 80 == 0 else 1))
                struct.pack_into("<Q", counter.map, 64 + counter.total % 256 * 8, last)
                struct.pack_into("<I", counter.map, 16, os.getpid())
                counter.total += 1
                struct.pack_into("<Q", counter.map, 8, counter.total)
            time.sleep(.02)

    def played(self):
        """What Games shows: the installed ones, with the running one first."""
        art = DEMO_HOME / ".cache/ferestre/catalog/images"
        return [{"product_id": "TEST" if name == RUNNING else IDS[name], "name": name,
                 "state": {RUNNING: "running", UPDATE: "update"}.get(name, "ready"),
                 "artwork": str(art / f"{IDS[name]}-cover-600.png")} for name in INSTALLED]

    def chats(self):
        """The login's bar, which reads the friends and chats itself."""
        self.checks.PLAYERS[PLAYER] = ACCOUNT["gamertag"]
        world = json.loads((DEMO_HOME / ".fixture/social/world.json").read_text())
        page = self.friends.Friends(self.rig, "readme", start=False)
        page.change(PLAYER, lambda me: me.update(world[PLAYER]))
        for name in FACES:
            url = picture_url(name)
            draw_face(name, page.root / "cache/ferestre/bar-pictures" / hashlib.sha256(url.encode()).hexdigest())
        launch, game = self.checks.FakeLaunch, GAME

        class Launch(launch):
            def connect(self):
                self.entry["name"] = game
                super().connect()
        self.friends.FakeLaunch = Launch
        page.play(1)
        self.toggle()
        # A tab of Friends, or else a button of the bar.
        self.press("Chat")
        self.sees(KETTLE)
        self.sees("Yes! Give me half an hour.")

    def toggle(self):
        """What `ferestre bar toggle` asks of the bar."""
        with socket.socket(socket.AF_UNIX) as stream:
            stream.connect(str(self.session.runtime / "ferestre/bar/trigger.sock"))
            stream.sendall(b'{"version": 1, "ask": "toggle", "source": "command"}\n')
            stream.recv(1024)
        self.checks.opened(self.rig, "command")

    def scene_in_game_chats(self):
        self.chats()
        self.capture()

    def scene_in_game_chat(self):
        self.chats()
        self.press(MARIGOLD)
        self.sees("The whole barn is full!")
        self.sees("Send")
        self.capture()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0],
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binary", default="/var/tmp/ferestre-readme-target/release/ferestre-gui")
    parser.add_argument("--overlay", help="the in-game bar (default: ferestre-overlay beside --binary)")
    parser.add_argument("--private", metavar="FILE",
                        help="words that may be in no picture, one on each line; see readme_check.py")
    parser.add_argument("--only", help="comma-separated picture names (default: all)")
    parser.add_argument("--out", help="output folder (default: docs/screenshots)")
    parser.add_argument("--renderer", default="default", help="GSK renderer: default, gl, vulkan or cairo")
    parser.add_argument("--keep", action="store_true", help="keep the scratch folder")
    parser.add_argument("--debug", action="store_true")
    parser.add_argument("--stage", default="outer", help=argparse.SUPPRESS)
    parser.add_argument("--scratch", help=argparse.SUPPRESS)
    parser.add_argument("--shot", help=argparse.SUPPRESS)
    parser.add_argument("--size", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.stage == "outer":
        if os.environ.get("HOME") == str(DEMO_HOME):
            raise SystemExit("run this from a normal shell; it makes its own demo home")
        outer(args)
    elif args.stage == "ns":
        ns_stage(args)
    elif args.stage == "shoot":
        shoot_stage(args)
    else:
        raise SystemExit("unknown stage")


if __name__ == "__main__":
    main()
