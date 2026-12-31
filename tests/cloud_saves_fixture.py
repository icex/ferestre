"""Stand-ins for the tests of Xbox cloud saves: a client with a cloud in a file,
a game that saves, and the folder that such a game writes.

Everything here is made up, and nothing reaches a network. The folder's format is
written down here once more, apart from the launcher's own reader and writer, so
that one mistake is not made on both sides.
"""

import base64
import fcntl
import hashlib
import json
import os
from pathlib import Path
import select
import struct
import sys
import time
import uuid

STORE = "1" * 32
PLAYER = "2" * 32
OWNER = "0009000000000001"
IDENTITY, PUBLISHER = "Fixture.CloudSaves", "CN=Fixture"
TITLE_ID = "4D5E6F70"
SCID = uuid.UUID(f"00000000-0000-0000-0000-0000{TITLE_ID}")
CONFIG = (f'<Game configVersion="1"><Identity Name="{IDENTITY}" Publisher="{PUBLISHER}" '
          'Version="1.0.0.0"/><ExecutableList><Executable Name="FakeGame.exe" Id="Game"/>'
          f"</ExecutableList><TitleId>{TITLE_ID}</TitleId></Game>")
PACKAGES = "pfx/drive_c/users/steamuser/AppData/Local/Packages"
SERVICE = r'''#!/usr/bin/env python3
# FERESTRE_ACCOUNT_ROLES_SERVICE_V1
import json,os,socket,sys
from pathlib import Path
if '--capabilities' in sys.argv:
 print(json.dumps({'schema':1,'capabilities':['store-player-accounts','title-scoped-tokens']}));sys.exit(0)
with socket.socket(socket.AF_UNIX) as server:
 server.bind(str(Path(os.environ['XODUS_RUNTIME_DIR'])/'xodus.sock'));server.listen()
 while True:
  connection,_=server.accept();connection.close()
'''


def family():
    """As Windows makes it: 13 digits of base 32 from the publisher's hash."""
    digest = hashlib.sha256(PUBLISHER.encode("utf-16-le")).digest()[:8]
    bits = f"{int.from_bytes(digest, 'big'):064b}0"
    digits = "0123456789abcdefghjkmnpqrstvwxyz"
    return IDENTITY + "_" + "".join(digits[int(bits[i:i + 5], 2)] for i in range(0, 65, 5))


def wgs_root(prefix):
    return Path(prefix) / PACKAGES / family() / "SystemAppData/wgs"


def leaf_name(xuid="0" * 16):
    return f"{xuid}_{SCID.hex.upper()}"


def now():
    return int((time.time() + 11644473600) * 10**7)


def text(value):
    return struct.pack("<I", len(value)) + value.encode("utf-16-le")


def index_id(data):
    at = 16 + 2 * struct.unpack_from("<I", data, 12)[0] + 12
    length = struct.unpack_from("<I", data, at)[0]
    return data[at + 4:at + 4 + 2 * length].decode("utf-16-le")


def write_saves(leaf, saves):
    """A folder with these saves, as the runtime writes one: {save: {part: bytes}}."""
    leaf.mkdir(parents=True, exist_ok=True)
    there = leaf / "containers.index"
    # The folder keeps its ID for as long as it is there.
    ident = index_id(there.read_bytes()) if there.exists() else str(uuid.uuid4())
    entries = b""
    for name, parts in saves.items():
        folder = uuid.uuid4()
        (leaf / folder.hex.upper()).mkdir()
        manifest = struct.pack("<II", 4, len(parts))
        for part, content in parts.items():
            file = uuid.uuid4()
            (leaf / folder.hex.upper() / file.hex.upper()).write_bytes(content)
            manifest += part.encode("utf-16-le").ljust(128, b"\0") + 2 * file.bytes_le
        (leaf / folder.hex.upper() / "container.1").write_bytes(manifest)
        entries += text(name) + text(name) + text(f'"0x{time.time_ns():X}"') + struct.pack("<BI", 1, 1)
        entries += folder.bytes_le + struct.pack("<QQQ", now(), 0, sum(map(len, parts.values())))
    index = struct.pack("<III", 14, len(saves), 0) + text(f"{family()}!Game")
    index += struct.pack("<QI", now(), 3) + text(ident) + struct.pack("<Q", 256 << 20)
    part = leaf / "new-index"
    part.write_bytes(index + entries)
    part.replace(there)


def read_saves(leaf):
    """What the runtime would find there."""
    data = (leaf / "containers.index").read_bytes()
    at = 0

    def take(form):
        nonlocal at
        values = struct.unpack_from("<" + form, data, at)
        at += struct.calcsize("<" + form)
        return values if len(values) > 1 else values[0]

    def word():
        nonlocal at
        length = take("I") * 2
        at += length
        return data[at - length:at].decode("utf-16-le")

    version, count, _ = take("III")
    assert version == 14
    word(), take("QI"), word(), take("Q")
    saves = {}
    for _ in range(count):
        name, _, _ = word(), word(), word()
        number, _ = take("BI")
        folder = leaf / uuid.UUID(bytes_le=take("16s")).hex.upper()
        _, _, size = take("QQQ")
        manifest = (folder / f"container.{number}").read_bytes()
        version, blobs = struct.unpack_from("<II", manifest)
        assert version == 4 and len(manifest) == 8 + 160 * blobs
        parts = saves[name] = {}
        for i in range(8, len(manifest), 160):
            part = manifest[i:i + 128].decode("utf-16-le").split("\0")[0]
            file = uuid.UUID(bytes_le=manifest[i + 128:i + 144])
            parts[part] = (folder / file.hex.upper()).read_bytes()
        assert sum(map(len, parts.values())) == size
    assert at == len(data)
    return saves


def the_leaf(root):
    """The folder that the runtime takes without an XUID, or would make."""
    there = [leaf for leaf in root.glob(f"*_{SCID.hex.upper()}") if (leaf / "containers.index").exists()]
    newest = max(there, key=lambda leaf: (leaf / "containers.index").stat().st_mtime_ns, default=None)
    return newest or root / leaf_name()


def saves_here(prefix):
    root = wgs_root(prefix)
    return read_saves(the_leaf(root)) if root.exists() and list(root.glob("*/containers.index")) else {}


def packed(saves):
    return {name: {part: base64.b64encode(content).decode() for part, content in parts.items()}
            for name, parts in saves.items()}


def unpacked(saves):
    return {name: {part: base64.b64decode(content) for part, content in parts.items()}
            for name, parts in saves.items()}


def write(path, content, executable=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(path.name + ".new")
    part.write_text(content)
    if executable:
        part.chmod(0o755)
    part.replace(path)


class Cloud:
    """The cloud of the stand-in client: a folder below its HOME."""

    def __init__(self, home):
        self.dir = Path(home) / "cloud"
        self.file = self.dir / "state.json"

    def containers(self):
        return json.loads(self.file.read_text()) if self.file.exists() else []

    def keep(self, containers):
        write(self.file, json.dumps(sorted(containers, key=lambda it: it["name"].encode())))

    def store(self, name, parts, display_name=None, when=None):
        """One save, from another device or an upload: {part: bytes or an old blob}."""
        self.dir.mkdir(parents=True, exist_ok=True)
        blobs = []
        for part, content in parts.items():
            if isinstance(content, dict):
                blobs.append(content)
                continue
            sha256 = hashlib.sha256(content).hexdigest()
            (self.dir / sha256).write_bytes(content)
            blobs.append({"name": part, "atom": str(uuid.uuid4()).upper(), "size": len(content), "sha256": sha256})
        container = {"name": name, "display_name": display_name or name, "etag": f'"{uuid.uuid4().hex}"',
                     "time": when or str(now()), "size": sum(blob["size"] for blob in blobs), "blobs": blobs}
        self.keep([it for it in self.containers() if it["name"] != name] + [container])
        return container

    def saves(self):
        return {it["name"]: {blob["name"]: (self.dir / blob["sha256"]).read_bytes() for blob in it["blobs"]}
                for it in self.containers()}


def listed(containers):
    return [{key: it[key] for key in ("name", "display_name", "etag", "time", "size")} for it in containers]


def saves_command(home, args):
    """`xodus-cli saves`, as its docs/saves.md describes it."""
    def say(**event):
        print(json.dumps(event), flush=True)

    def option(name):
        return args[args.index(name) + 1] if name in args else None

    def fail(code, **more):
        event = {"command": "saves-list", "status": "error"} if what == "list" else {"event": "error"}
        say(schema=1, code=code, **event, **more)
        sys.exit(1)

    what = args[0]
    assert option("--family") == family() and option("--scid") == str(SCID).upper(), args
    assert (Path(option("--game-dir")) / "MicrosoftGame.config").is_file()
    trouble = home / f"saves-{what}.json"
    trouble = json.loads(trouble.read_text()) if trouble.exists() else {}
    if trouble.get("until_closed"):
        (home / f"saves-{what}-waits").touch()
        sys.stdin.read()
        fail("cancelled", outcome="not-done")
    if "code" in trouble:
        fail(trouble["code"], outcome=trouble.get("outcome", "not-done"))
    cloud = Cloud(home)
    containers = cloud.containers()
    total = sum(it["size"] for it in containers)
    if what == "list":
        return say(schema=1, command="saves-list", status="ok", owner=OWNER, size=total,
                   never_saved=not containers, containers=listed(containers))
    if what == "fetch":
        into = Path(option("--into"))
        if option("--want"):
            want = json.loads(Path(option("--want")).read_text())["containers"]
            containers = [it for it in containers if {"name": it["name"], "etag": it["etag"]} in want]
            if len(containers) != len(want):
                fail("changed")
        say(schema=1, event="started", owner=OWNER, total=total)
        (into / "blobs").mkdir(parents=True, exist_ok=True)
        for sha256 in {blob["sha256"] for it in containers for blob in it["blobs"]}:
            (into / "blobs" / sha256).write_bytes((cloud.dir / sha256).read_bytes())
        for done in trouble.get("progress", []):
            say(event="progress", done=done, total=trouble["total"])
        if trouble.get("hold"):
            while (home / trouble["hold"]).exists():
                # A closed stdin asks the client to stop.
                if select.select([sys.stdin], [], [], .05)[0]:
                    fail("cancelled")
        write(into / "snapshot.json", json.dumps({"schema": 1, "scid": str(SCID).upper(), "containers": containers}))
        return say(event="done", snapshot="snapshot.json")
    plan = json.loads(Path(option("--plan")).read_text())
    if plan["owner"] != OWNER:
        fail("wrong-owner", outcome="not-done")
    there = {it["name"]: it for it in containers}
    if {(it["name"], it["etag"]) for it in plan["expect"]} != {(it["name"], it["etag"]) for it in containers}:
        fail("changed", outcome="not-done")
    say(schema=1, event="started", owner=OWNER, total=1, quota=256 << 20)
    for number, put in enumerate(plan["put"]):
        if number == trouble.get("cut_after"):
            fail("network", outcome="partial")
        parts = {}
        for blob in put["blobs"]:
            if blob.get("atom"):
                parts[blob["name"]] = next(it for it in there[put["name"]]["blobs"] if it["atom"] == blob["atom"])
            else:
                content = (Path(option("--blobs")) / blob["sha256"]).read_bytes()
                assert hashlib.sha256(content).hexdigest() == blob["sha256"]
                parts[blob["name"]] = content
        say(event="stored", container=cloud.store(put["name"], parts, put["display_name"], put["time"]))
    for name in plan["delete"]:
        cloud.keep([it for it in cloud.containers() if it["name"] != name])
        say(event="deleted", name=name)
    say(event="done", released=True, containers=listed(cloud.containers()))


def the_game(home):
    """Runs where Wine would: reads the saves, plays, saves, and may leave Wine
    running for a while."""
    prefix = Path(os.environ["STEAM_COMPAT_DATA_PATH"])
    if "FERESTRE_TEST_PROTON" in os.environ:
        # A real one, with a real Windows program.
        game = next((home / "games").rglob("FakeGame.exe"))
        os.chdir(game.parent)
        # There is no service that knows an account here, so none is asked for.
        os.environ.pop("XGR_ACCOUNT_ROLES_V1", None)
        os.execv(os.environ["FERESTRE_TEST_PROTON"], [
            "proton", "waitforexitandrun", str(game), *json.loads(os.environ["FERESTRE_TEST_GAME_ARGS"])])
    pfx = prefix / "pfx"
    pfx.mkdir(parents=True, exist_ok=True)
    play = json.loads((home / "play.json").read_text()) if (home / "play.json").exists() else {}
    there = pfx.stat()
    server = Path(f"/tmp/.wine-{os.getuid()}/server-{there.st_dev:x}-{there.st_ino:x}")
    server.mkdir(parents=True, exist_ok=True)
    ready, tell = os.pipe()
    if os.fork() == 0:
        # What Wine's server does as long as anything of the session is there.
        os.setsid()
        game = os.getppid()
        lock = open(server / "lock", "w")
        fcntl.lockf(lock, fcntl.LOCK_EX)
        os.write(tell, b"1")
        for fd in (0, 1, 2, ready, tell):
            os.close(fd)
        while os.getppid() == game:
            time.sleep(.02)
        time.sleep(play.get("wine_stays", 0))
        note(home, wine="ends")
        os._exit(0)
    os.read(ready, 1)
    write(home / "game-saw.json", json.dumps(packed(saves_here(prefix))))
    write(home / "game-started", str(os.getpid()))
    while play.get("waits") and not (home / "end-game").exists():
        time.sleep(.02)
    if "saves" in play:
        write_saves(the_leaf(wgs_root(prefix)), unpacked(play["saves"]))
    (home / "game-started").unlink()
    sys.exit(play.get("code", 0))


def note(home, **what):
    with (home / "client.log").open("a") as log:
        log.write(json.dumps(what) + "\n")


def client():
    home, args = Path(os.environ["HOME"]), sys.argv[1:]
    profile = os.environ.get("XODUS_ACCOUNT_PROFILE") or STORE
    whole = list(args)
    if "--profile" in args:
        at = args.index("--profile")
        profile = args[at + 1]
        del args[at:at + 2]
    note(home, args=args, profile=profile)
    profiles = json.loads((home / "profiles.json").read_text())
    command = args[0]
    if command == "account-profiles":
        if (home / "no-profiles").exists():
            sys.exit(1)
        print(json.dumps(profiles))
    elif command == "account":
        print(json.dumps({"gamertag": next(p["label"] for p in profiles["profiles"] if p["id"] == profile),
                          "xuid": OWNER}))
    elif command == "library":
        print(json.dumps({"items": [{"productId": it, "productType": "Game", "status": "Active"}
                                    for it in json.loads((home / "library.json").read_text())]}))
    elif command == "update":
        print(json.dumps({"version": "1.0.0.0"}))
    elif command == "migrate-accounts":
        print("{}")
    elif command == "saves" and "FERESTRE_TEST_REAL_CLIENT" in os.environ:
        os.execv(os.environ["FERESTRE_TEST_REAL_CLIENT"], ["xodus-cli", *whole])
    elif command == "saves":
        saves_command(home, args[1:])
    elif command == "run":
        the_game(home)
    else:
        sys.exit(2)


def make_home(home, product, name, slug, capabilities=("store-player-accounts", "cloud-saves-v1")):
    """A HOME with one installed game, two accounts and these stand-ins. Returns
    the environment for a launcher in it."""
    tests = Path(__file__).resolve().parent
    write(home / "profiles.json", json.dumps({
        "schema": 1, "capabilities": list(capabilities), "default_profile": STORE, "profiles": [
            {"id": STORE, "label": "Store Fixture", "signed_in": True, "legacy_saves": True, "save_namespace": "a" * 64},
            {"id": PLAYER, "label": "Player Fixture", "signed_in": True, "legacy_saves": False, "save_namespace": "b" * 64}]}))
    write(home / "library.json", json.dumps([product]))
    write(home / "client/xodus-cli", f"#!/usr/bin/env python3\nimport sys\nsys.path.insert(0, {str(tests)!r})\n"
          "import cloud_saves_fixture\ncloud_saves_fixture.client()\n", True)
    write(home / "client/xodus-service", SERVICE, True)
    write(home / "client/SERVICE_ID", hashlib.sha256(SERVICE.encode()).hexdigest())
    write(home / "runtime/proton", '#!/bin/sh\n# close_fds=False\nshift\nexec "$@"\n', True)
    write(home / "runtime/version", "0 cloud-saves-fixture\n")
    write(home / "runtime/files/share/ferestre/capabilities.json", json.dumps({"schema": 1, "capabilities": [
        "xgameruntime.store-player-accounts", "xgameruntime.service-socket-override"]}))
    write(home / "runtime/files/bin/wineserver", "#!/bin/sh\nexit 0\n", True)
    write(home / f"titles/{slug}.toml", f'''schema = 1
[title]
product-id = "{product}"
name = "{name}"
slug = "{slug}"
[launch]
executable = "FakeGame.exe"
[status]
state = "playable"
summary = "Private fixture"
''')
    game = home / "games" / slug
    write(game / "MicrosoftGame.config", CONFIG)
    write(game / "FakeGame.exe", "fixture")
    write(game / ".xodus-streaming.msixvc", "")
    write(home / f"state/ferestre/installed/{product}.json", json.dumps({
        "product_id": product, "dir": str(game), "content_ids": ["00000000-0000-0000-0000-000000000004"],
        "package_version": "1.0.0.0"}))
    write(home / "config/ferestre/account-roles.json",
          json.dumps({"store": STORE, "player": PLAYER, "generation": 1}))
    (home / "s").mkdir(mode=0o700)
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("XODUS_", "FERESTRE_", "STEAM_", "WINE")) and key != "APPIMAGE"}
    nowhere = "http://127.0.0.1:9"
    env.update(
        HOME=str(home), XDG_CONFIG_HOME=str(home / "config"), XDG_STATE_HOME=str(home / "state"),
        XDG_CACHE_HOME=str(home / "cache"), XDG_DATA_HOME=str(home / "data"),
        XODUS_CLI_DIR=str(home / "client"), XODUS_GAMES_DIR=str(home / "games"),
        XODUS_PROTON_DIR=str(home / "runtime"), XODUS_RUNTIME_DIR=str(home / "s"),
        XODUS_STEAM_DIR=str(home / "steam"), XODUS_REPO_DIR=str(tests.parent),
        FERESTRE_TITLES=str(home / "titles"), FERESTRE_OVERLAY=str(home / "no-bar"),
        FERESTRE_NO_KEEP_AWAKE="1", FERESTRE_PERFORMANCE_READY="1", PROTON_USE_WINED3D="0",
        HTTPS_PROXY=nowhere, HTTP_PROXY=nowhere, ALL_PROXY=nowhere, https_proxy=nowhere, http_proxy=nowhere)
    return env


def set_mode(home, mode, games_off=()):
    write(Path(home) / "config/ferestre/cloud-saves.json",
          json.dumps({"schema": 1, "players": {PLAYER: {"mode": mode, "games_off": list(games_off)}}}))


def client_calls(home, *start):
    path = Path(home) / "client.log"
    calls = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
    return [call for call in calls if call.get("args", [])[:len(start)] == list(start)]
