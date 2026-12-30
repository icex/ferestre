#!/usr/bin/env python3
"""The bar's volume control on a real PipeWire, inside a container.

  bar_audio_session.py --control BAR_AUDIO --game TONE_EXE --starter STARTER_EXE

Run by run-bar-audio-tests.sh. It starts a private PipeWire, WirePlumber and
pipewire-pulse with a sink that goes nowhere, and lets several programs play at
once: a game under Wine (bar_audio/tone.c), another game with a launch of its
own, a call and a music player that were both opened by the game and so
inherited its variables, and a program that claims the game's process number.
The control is `examples/bar_audio.rs`. What it did is read with pw-dump, which
shares nothing with it.
"""
import argparse
import ctypes
import json
import os
import queue
import shutil
import signal
import subprocess
import sys
import threading
import time

WORK = "/tmp/bar-audio"
RUN = WORK + "/run"
OURS, THEIRS = "0123456789abcdef", "fedcba9876543210"
SERVERS = ("pipewire", "wireplumber", "pipewire-pulse")

failed = []
started = []


def check(ok, what):
    print(("ok    " if ok else "FAIL  ") + what, flush=True)
    if not ok:
        failed.append(what)


def wait_for(done, limit=15):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        found = done()
        if found:
            return found
        time.sleep(0.05)
    return None


def spawn(command, **more):
    env = {**os.environ, **more.pop("env", {})}
    child = subprocess.Popen(command, env=env, start_new_session=True, **more)
    started.append(child)
    return child


def end(child):
    """Ends a program of this test and whatever it started."""
    try:
        os.killpg(child.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    child.wait()


def quiet(name):
    return open(f"{WORK}/{name}.log", "ab")


# A program that plays through libpulse, as a browser does.

def play_pulse(name, role):
    class Spec(ctypes.Structure):
        _fields_ = [("format", ctypes.c_int), ("rate", ctypes.c_uint32),
                    ("channels", ctypes.c_uint8)]

    os.environ["PULSE_PROP_media.role"] = role
    pulse = ctypes.CDLL("libpulse-simple.so.0")
    pulse.pa_simple_new.restype = ctypes.c_void_p
    error = ctypes.c_int()
    stream = pulse.pa_simple_new(None, name.encode(), 1, None, b"sound",
                                 ctypes.byref(Spec(3, 48000, 2)), None, None,
                                 ctypes.byref(error))
    if not stream:
        sys.exit(f"no stream: {error.value}")
    silence = bytes(9600)
    while pulse.pa_simple_write(ctypes.c_void_p(stream), silence, len(silence), None) == 0:
        pass


# What PipeWire says is playing.

def streams():
    """{node id: (client, volume 0..1.5, muted, balance)} of each playback stream."""
    try:
        text = subprocess.run(["pw-dump"], capture_output=True, timeout=10).stdout
        # A change during the dump adds a second document.
        objects, _ = json.JSONDecoder().raw_decode(text.decode())
    except (ValueError, subprocess.TimeoutExpired):
        return {}
    clients = {o["id"]: o["info"]["props"] for o in objects
               if o["type"].endswith(":Client") and o.get("info")}
    found = {}
    for o in objects:
        info = o.get("info") or {}
        props = info.get("props") or {}
        if props.get("media.class") != "Stream/Output/Audio":
            continue
        settings = next((p for p in info["params"].get("Props", []) if "channelVolumes" in p), None)
        if settings is None:
            continue
        # The volume people see is the cube root of the gain.
        volumes = [round(v ** (1 / 3), 2) for v in settings["channelVolumes"]]
        client = clients.get(props.get("client.id"), {})
        found[o["id"]] = (client.get("application.name", ""), max(volumes, default=0),
                          settings["mute"], volumes)
    return found


def of(name):
    return sorted(s[1:3] for s in streams().values() if s[0] == name)


def others(names):
    return sorted(s[:3] for s in streams().values() if s[0] in names)


def leftover(launch):
    """The programs that still carry a launch's variable."""
    found = []
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            if launch.encode() in open(f"/proc/{pid}/environ", "rb").read():
                found.append(open(f"/proc/{pid}/cmdline", "rb").read().split(b"\0")[0].decode())
        except OSError:
            pass
    return found


class Control:
    """The program under test, and the states it reported."""

    def __init__(self, program, folder, pid, *more):
        self.child = spawn([program, folder, str(pid), *more], stdin=subprocess.PIPE,
                           stdout=subprocess.PIPE, stderr=quiet("control"), text=True)
        self.lines = queue.Queue()
        self.last = None
        self.seen = []
        threading.Thread(target=self.follow, daemon=True).start()

    def follow(self):
        for line in self.child.stdout:
            self.last = json.loads(line)
            self.seen.append(self.last)

    def say(self, line):
        self.child.stdin.write(line + "\n")
        self.child.stdin.flush()

    def is_(self, status, volume=None, muted=None):
        """Whether it reaches this state."""
        def there():
            s = self.last
            return (s and (s["status"] == status or status in s["status"])
                    and volume in (None, round(s["volume"], 2)) and muted in (None, s["muted"]))
        return bool(wait_for(there))

    def close(self):
        self.child.stdin.close()
        return self.child.wait(timeout=5)


def write_config(home):
    """A sink that goes nowhere, and Wine's sound through PipeWire."""
    os.makedirs(home + "/.config/pipewire/pipewire.conf.d")
    with open(home + "/.config/pipewire/pipewire.conf.d/sink.conf", "w") as f:
        f.write("context.objects = [ { factory = adapter args = {"
                " factory.name = support.null-audio-sink node.name = nowhere"
                " media.class = Audio/Sink audio.position = [ FL FR ] } } ]\n")
    with open(home + "/.asoundrc", "w") as f:
        f.write("pcm.!default { type pipewire }\nctl.!default { type pipewire }\n")


def start_servers():
    for name in SERVERS:
        servers[name] = spawn([name], stdout=quiet(name), stderr=quiet(name))
        time.sleep(0.5)
    ready = wait_for(lambda: subprocess.run(
        ["wpctl", "inspect", "@DEFAULT_AUDIO_SINK@"], capture_output=True).returncode == 0)
    if not ready:
        sys.exit("the private PipeWire did not start")


servers = {}


def folder(launch):
    path = f"{RUN}/ferestre/bar/{launch}"
    os.makedirs(path, 0o700, exist_ok=True)
    return path


def launch_process():
    return spawn(["sleep", "3600"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--control", required=True)
    parser.add_argument("--game", required=True)
    parser.add_argument("--starter", required=True)
    args = parser.parse_args()

    os.makedirs(RUN, 0o700)
    home = WORK + "/home"
    write_config(home)
    for name in [n for n in os.environ if n.startswith(("PULSE_", "PIPEWIRE_", "FERESTRE_"))]:
        del os.environ[name]
    os.environ.update(HOME=home, XDG_RUNTIME_DIR=RUN, WINEDEBUG="-all",
                      WINEDLLOVERRIDES="mscoree=;mshtml=")
    bus = spawn(["dbus-daemon", "--session", "--nofork", f"--address=unix:path={RUN}/bus"],
                stderr=quiet("bus"))
    os.environ["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={RUN}/bus"
    wait_for(lambda: os.path.exists(RUN + "/bus"))
    assert bus.poll() is None
    start_servers()

    prefixes = {OURS: WORK + "/ours/pfx", THEIRS: WORK + "/theirs/pfx"}
    os.makedirs(WORK + "/ours")
    os.makedirs(WORK + "/theirs")
    subprocess.run(["wineboot", "-i"], env={**os.environ, "WINEPREFIX": prefixes[OURS]},
                   stderr=quiet("wine"), timeout=120, check=True)
    # Its server writes the registry on its way out.
    wait_for(lambda: subprocess.run(["pgrep", "wineserver"], capture_output=True).returncode, 30)
    shutil.copytree(prefixes[OURS], prefixes[THEIRS], symlinks=True)
    # The streams are named after the program.
    games = {}
    for name in ("Game.exe", "Other.exe", "Loose.exe", "Later.exe", "Alsa.exe",
                 "Started.exe"):
        games[name] = f"{WORK}/{name}"
        shutil.copy(args.game, games[name])

    def play(name, launch, parts, inherit=True, prefix=None, **env):
        env["WINEPREFIX"] = prefix or prefixes[launch]
        if inherit:
            env["FERESTRE_BAR_DIR"] = folder(launch)
        return spawn(["wine", games[name], *parts], env=env, stdout=quiet(name), stderr=quiet(name))

    ours = launch_process()
    # Opened by the game: its variables come along.
    inherited = {"FERESTRE_BAR_DIR": folder(OURS), "WINEPREFIX": prefixes[OURS]}
    call = spawn([sys.executable, __file__, "--play", "Call", "phone"], env=inherited)
    with open(WORK + "/silence", "wb") as f:
        f.truncate(48000 * 4 * 3600)
    os.environ["PIPEWIRE_DEBUG"] = "0"
    music = spawn(["pw-cat", "-p", "--raw", "--rate", "48000", "--channels", "2", "--format",
                   "s16", WORK + "/silence"], env=inherited, stderr=quiet("music"))
    other = play("Other.exe", THEIRS, ["0:3600000"])
    bystanders = ("Call", "pw-cat", "Other.exe")
    check(wait_for(lambda: len(others(bystanders)) == 3, 60), "three other programs play")
    # A stream gets its volume from the server a moment after it appears.
    time.sleep(1)
    before = others(bystanders)

    def unchanged(what):
        now = others(bystanders)
        check(now == before, what if now == before else f"{what}: {before} became {now}")

    control = Control(args.control, folder(OURS), ours.pid)
    check(control.is_("NoMatch"), "without the game there is no match")
    control.say("volume 0.2")
    control.say("mute")
    time.sleep(1)
    unchanged("and a command changes nothing")
    control.say("unmute")

    # Started by a launcher, whose command line for it need not name a program.
    path = "Z:" + games["Started.exe"].replace("/", "\\")
    for what, program, line, volume in (
            ("its whole path", path, f'"{path}" 0:3600000', 0.5),
            ("a short name", path, "Started 0:3600000", 0.6),
            ("a path without .exe", "-", path.removesuffix(".exe") + " 0:3600000", 0.7),
            ("only arguments", path, "0:1 0:3600000", 0.8)):
        game = spawn(["wine", args.starter, program, line],
                     env={"FERESTRE_BAR_DIR": folder(OURS), "WINEPREFIX": prefixes[OURS]},
                     stdout=quiet("starter"), stderr=quiet("starter"))
        check(control.is_("Ready"), f"a game started with {what} is found")
        control.say(f"volume {volume}")
        check(wait_for(lambda: of("Started.exe") == [(volume, False)]), "and controlled")
        end(game)
        # The game is Wine's child, not the launcher's.
        subprocess.run(["/usr/lib/x86_64-linux-gnu/wine/wineserver", "-k"],
                       env={**os.environ, "WINEPREFIX": prefixes[OURS]},
                       stderr=quiet("wine"), timeout=30)
        check(control.is_("NoMatch"), "and gone when it ends")
    unchanged("no other stream changed")

    # The game. A second stream opens after a while and closes again.
    game = play("Game.exe", OURS, ["0:3600000", "9000:14000"])
    check(control.is_("Ready", 1.0, False), "the game's stream is found, at the server's volume")
    began = time.monotonic()
    control.say("volume 0.5")
    check(wait_for(lambda: of("Game.exe") == [(0.5, False)]), "its volume is set")
    check(control.is_("Ready", 0.5, False), "and reported")
    unchanged("no other stream changed")
    node = next(i for i, s in streams().items() if s[0] == "Game.exe")
    subprocess.run(["wpctl", "set-volume", str(node), "0.8"], check=True,
                   stderr=quiet("wpctl"))
    check(control.is_("Ready", 0.8, False), "a change made elsewhere is reported")
    music_node = next(i for i, s in streams().items() if s[0] == "pw-cat")
    said = len(control.seen)
    subprocess.run(["wpctl", "set-volume", str(music_node), "0.7"], check=True,
                   stderr=quiet("wpctl"))
    time.sleep(0.5)
    check(len(control.seen) == said, "another program's change is not")
    subprocess.run(["wpctl", "set-volume", str(music_node), "1.0"], check=True,
                   stderr=quiet("wpctl"))
    for step in range(101):
        control.say(f"volume {step / 100 * 0.6:.3f}")
    check(wait_for(lambda: of("Game.exe") == [(0.6, False)]), "a dragged slider ends where it was let go")
    check(time.monotonic() - began < 9, "(all before the second stream opened)")

    check(wait_for(lambda: len(of("Game.exe")) == 2, 20), "a second stream opens")
    control.say("volume 0.3")
    check(wait_for(lambda: of("Game.exe") == [(0.3, False)] * 2), "both streams get a volume")
    control.say("mute")
    check(wait_for(lambda: of("Game.exe") == [(0.3, True)] * 2), "both are muted")
    check(control.is_("Ready", 0.3, True), "and reported as muted")
    control.say("volume 0.4")
    check(wait_for(lambda: of("Game.exe") == [(0.4, True)] * 2), "a volume does not unmute")
    control.say("unmute")
    check(wait_for(lambda: of("Game.exe") == [(0.4, False)] * 2), "both are unmuted")
    unchanged("no other stream changed")
    check(wait_for(lambda: len(of("Game.exe")) == 1, 30), "the second stream closes")
    check(control.is_("Ready", 0.4, False), "the first one is still the game's")

    # Somebody claims to be the game.
    windows = [int(p) for p in os.listdir("/proc") if p.isdigit()
               and open(f"/proc/{p}/cmdline", "rb").read().startswith(games["Game.exe"].encode())]
    liar = spawn([sys.executable, __file__, "--play", "Liar", "music"],
                 env={"PULSE_PROP_application.process.id": str(windows[0])})
    check(wait_for(lambda: of("Liar") == [(1.0, False)]), "a program claims the game's process")
    control.say("volume 0.6")
    check(wait_for(lambda: of("Game.exe") == [(0.6, False)]), "the game is still controlled")
    check(of("Liar") == [(1.0, False)], "and the other program is not")
    end(liar)

    # Nothing changes, so nothing should run.
    def cost():
        with open(f"/proc/{control.child.pid}/task/{worker}/status") as f:
            return int(next(l for l in f if l.startswith("voluntary")).split()[1])
    worker = next(t for t in os.listdir(f"/proc/{control.child.pid}/task")
                  if open(f"/proc/{control.child.pid}/task/{t}/comm").read() == "bar-audio\n")
    time.sleep(1)
    wakes = cost()
    time.sleep(3)
    wakes = cost() - wakes
    check(wakes <= 3, f"the worker sleeps while nothing changes ({wakes} wake-ups in 3 s)")

    # The sound server goes away and comes back.
    for name in reversed(SERVERS):
        end(servers[name])
    check(control.is_("Unavailable"), "a sound server that ended is reported")
    control.say("volume 0.1")
    time.sleep(0.5)
    end(game)
    start_servers()
    check(control.is_("NoMatch"), "the new server is found")
    game = play("Later.exe", OURS, ["0:3600000"])
    check(control.is_("Ready"), "and the game's new stream")
    now = of("Later.exe")
    check(now in ([(1.0, False)], [(0.6, False)]), f"what was asked in between is not carried out {now}")
    control.say("volume 0.5")
    check(wait_for(lambda: of("Later.exe") == [(0.5, False)]), "and it is controlled")

    # The launch is over, whatever still plays.
    end(ours)
    # Nothing in the sound server changed. Its next event shows it.
    control.say("volume 0.9")
    check(control.is_("NoMatch"), "after the launch ended nothing matches")
    time.sleep(0.5)
    check(of("Later.exe") == [(0.5, False)], "and nothing is changed")
    check(control.close() == 0, "the control ends with its handle")
    end(game)

    # A game without the variable, known by its ancestry. Its shell is the
    # launch, and Wine stays its child.
    ours = spawn(["sh", "-c", 'wine "$0" 0:3600000; true', games["Loose.exe"]],
                 env={"WINEPREFIX": prefixes[OURS]}, stdout=quiet("loose"), stderr=quiet("loose"))
    control = Control(args.control, folder(OURS), ours.pid)
    check(control.is_("Ready"), "a game that lost the variable is known by its ancestry")
    control.say("volume 0.5")
    check(wait_for(lambda: of("Loose.exe") == [(0.5, False)]), "and controlled")
    control.close()
    end(ours)

    # Two launches in one prefix, and a program that could be either's.
    ours = launch_process()
    silent = play("Game.exe", OURS, ["3600000:1"])
    time.sleep(3)
    sharing = play("Later.exe", THEIRS, ["3600000:1"], prefix=prefixes[OURS])
    time.sleep(2)
    loose = play("Loose.exe", OURS, ["0:3600000"], inherit=False)
    check(wait_for(lambda: len(of("Loose.exe")) == 1), "a program in a shared prefix plays")
    time.sleep(1)
    now = of("Loose.exe")
    control = Control(args.control, folder(OURS), ours.pid)
    check(control.is_("Ambiguous"), "it could be either launch's")
    control.say("volume 0.1")
    control.say("mute")
    time.sleep(1)
    check(of("Loose.exe") == now, f"so it is left alone ({now}, then {of('Loose.exe')})")
    end(sharing)
    check(control.is_("Ready"), f"with the other launch gone it is the game's ({control.last}, {leftover(THEIRS)})")
    control.say("volume 0.7")
    check(wait_for(lambda: of("Loose.exe") == [(0.7, False)]), "and can be controlled")
    control.close()
    for child in (loose, silent):
        end(child)

    # Straight to PipeWire, past its PulseAudio interface.
    subprocess.run(["wine", "reg", "add", r"HKCU\Software\Wine\Drivers", "/v", "Audio", "/d",
                    "alsa", "/f"], env={**os.environ, "WINEPREFIX": prefixes[OURS]},
                   stdout=quiet("wine"), stderr=quiet("wine"), timeout=60)
    game = play("Alsa.exe", OURS, ["0:3600000"])
    control = Control(args.control, folder(OURS), ours.pid)
    check(control.is_("Ready"), "a game that plays through ALSA is found")
    names = [s[0] for s in streams().values()]
    control.say("volume 0.5")
    direct = lambda: [s for s in streams().values() if s[0] not in bystanders]
    check(wait_for(lambda: [s[1] for s in direct()] == [0.5]), f"and controlled {names}")
    control.close()
    end(game)
    wait_for(lambda: not leftover(OURS), 30)
    end(ours)

    # A game that is a Linux program, in a sandbox that has its own process
    # numbers and nothing of the launch's variables. PipeWire has the number the
    # kernel gives it, PulseAudio's interface only the one it knows itself.
    sandbox = ["bwrap", "--unshare-all", "--clearenv", "--dev-bind", "/", "/", "--proc", "/proc",
               "--setenv", "XDG_RUNTIME_DIR", RUN, "--setenv", "HOME", home, "--"]
    for name, plays in (("pw-cat", ["pw-cat", "-p", "--raw", "--rate", "48000", "--channels", "2",
                                    "--format", "s16", WORK + "/silence"]),
                        ("Native", [sys.executable, __file__, "--play", "Native", "game"])):
        end(music)
        wait_for(lambda: not of("pw-cat"))
        ours = launch_process()
        native = spawn([*sandbox, *plays], env={"FERESTRE_BAR_DIR": folder(OURS)}, stderr=quiet("native"))
        check(wait_for(lambda: of(name)), f"a game in a sandbox plays, as {name}")
        time.sleep(1)
        control = Control(args.control, folder(OURS), ours.pid)
        check(control.is_("NoMatch"), "where the game is one of Wine's it is another program")
        control.close()
        control = Control(args.control, folder(OURS), ours.pid, "native")
        check(control.is_("Ready"), "where it may be a Linux program it is the game")
        control.say("volume 0.4")
        check(wait_for(lambda: of(name) == [(0.4, False)]), "and it is controlled")
        control.close()
        end(native)
        end(ours)

    for child in (call, music, other):
        end(child)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--play"]:
        play_pulse(sys.argv[2], sys.argv[3])
        sys.exit()
    try:
        main()
    except Exception as error:  # a broken run is a failed one
        check(False, f"the run went on: {error!r}")
        raise
    finally:
        for child in started:
            end(child)
        print(f"{len(failed)} failed", flush=True)
    sys.exit(bool(failed))
