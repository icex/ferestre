#!/usr/bin/env python3
"""Suspend a real, installed title off-screen, and measure it.

    tools/headless-suspend.py start DIR [--binaries target/debug] [--client DIR] [--bar]
    tools/headless-suspend.py do DIR VERB [ARGUMENT...]
    tools/headless-suspend.py stop DIR

`start` stays in the foreground: run it in the background and wait for "ready"
in its output. It makes a private Plasma-like session in one unit of the
login's systemd: a D-Bus of its own that can start no service, a systemd user
manager, KWin on the graphics card with a virtual 1280x720 screen, and
PipeWire with a sink that goes nowhere. Nothing is shown, played or typed on
the desktop. `do` then works in that session:

    add ID              copy a title and its Wine prefix from the real games
                        folder (as reflinks, where the file system can)
    launch ID [K=V..]   `ferestre run ID`, and wait for its window
    suspend ID          `ferestre suspend`, with times and memory
    resume ID           `ferestre resume`, with times, until the picture moves
    cycle ID N PAUSE    N times suspend, PAUSE seconds, resume
    mem [ID]            memory in RAM, in swap and on the card
    pictures [SECONDS]  how often the screen changes, of how many looks: the
                        frame rate, where that is lower
    sound [SECONDS]     how loud the silent sink is, in dBFS
    shot NAME           a picture of the virtual screen, DIR/shots/NAME.png
    key CODE [MS]       press a key (Linux input code) in the focused window
    click X Y           click there
    windows             KWin's list of windows
    close ID            close its window, as from the taskbar, and wait for it
    end ID [--without-saving]
    sh COMMAND...       any other command in the session

`resume` reports the first picture that is not an empty desktop, and the next
that differs from it, so leave no other window open for its times. It counts a
black window as shown: look at a picture too.

HOME, the games folder, prefixes, runtime and settings are private copies in
DIR, so the real saves and settings are not used. The one thing that is shared
is the sign-in: xodus-cli and xodus-service run through small wrappers that
give them, and only them, the real HOME and session bus. On the private bus
they would start another, locked wallet, and ask for its password. `start`
stops if the real bus has no unlocked keyring.

It watches for a game, or Ferestre, that somebody else starts, and for less
than 8 GB of free memory. Then it closes its games and ends. DIR has to be
under /var/tmp and is left behind, with the copies. Others can write to
/var/tmp, so a DIR that is there already is used only if it is a real folder,
yours, and closed to everybody else (mode 700). So are the folders in it.
"""
import argparse
import array
import json
import math
import os
from pathlib import Path
import shutil
import signal
import socket
import stat
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tests'), str(ROOT / 'tests/overlay'), str(ROOT / 'tools')]
import suspend_session
from private_out import closed_dir, refuse
from suspend_session import script, wait

GAMES = {'ferestre', 'ferestre-gui', 'xodus-cli', 'wineserver', 'wineserver64', 'wine', 'wine64', 'gamescope',
         'gamescope-wl', 'reaper'}
LEAST_FREE = 8 << 30
MIB = 1 << 20


# Outside: the unit, and what the person at the computer does.

def meminfo(name):
    line = next(l for l in open('/proc/meminfo') if l.startswith(name + ':'))
    return int(line.split()[1]) << 10


def strangers():
    """Games and Ferestres that are not in a session of this tool."""
    found = []
    for process in Path('/proc').glob('[0-9]*'):
        try:
            if process.stat().st_uid != os.getuid() or 'ferestre-suspend-test-' in (process / 'cgroup').read_text():
                continue
            name = os.path.basename(os.readlink(process / 'exe')).removesuffix(' (deleted)')
            line = (process / 'cmdline').read_bytes().replace(b'\0', b' ').decode(errors='replace')
        except OSError:
            continue
        if name in GAMES and 'keep-awake-watch' not in line:
            found.append(name)
    return found


def keyring_problem():
    """Asking for it must not start one, and it must not ask for a password."""
    def bus(*words):
        done = subprocess.run(['busctl', '--user', *words], capture_output=True, text=True, timeout=10)
        return done.stdout.strip()
    has = bus('call', 'org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'NameHasOwner', 's',
              'org.freedesktop.secrets')
    if has != 'b true':
        return 'no keyring runs on the session bus'
    locked = bus('get-property', 'org.freedesktop.secrets', '/org/freedesktop/secrets/aliases/default',
                 'org.freedesktop.Secret.Collection', 'Locked')
    return None if locked == 'b false' else 'the keyring is locked'


def own_folder(given, make=False):
    """DIR, if nobody else can have put anything in it. Programs are started
    from there, and its socket runs any command."""
    root = closed_dir(given, make)
    for name in ('home', 'games', 'client', 'shots'):
        if os.path.lexists(root / name):
            closed_dir(root / name)
    return root


def start(options):
    root = options.dir.resolve()
    problem = suspend_session.missing() or keyring_problem()
    if not root.is_relative_to('/var/tmp'):
        problem = 'DIR has to be under /var/tmp'
    unit = f'ferestre-suspend-test-{os.getpid()}'
    if others := strangers():
        problem = f'somebody uses Ferestre or plays: {", ".join(sorted(set(others)))}'
    if problem:
        sys.exit(f'!! {problem}')
    root = own_folder(options.dir, make=True)
    (root / 'control').unlink(missing_ok=True)
    properties = ['Delegate=yes', 'MemoryMax=20G', 'CPUWeight=50', 'IOWeight=50', 'KillMode=control-group',
                  'TimeoutStopSec=20', 'OOMScoreAdjust=500', 'TemporaryFileSystem=/tmp:mode=1777']
    passed = {name: os.environ[name] for name in ('PATH', 'LANG', 'HOME') if name in os.environ}
    passed['REAL_BUS'] = os.environ['DBUS_SESSION_BUS_ADDRESS']
    command = ['systemd-run', '--user', '--quiet', '--collect', '--wait', '--pipe', '--service-type=exec',
               f'--unit={unit}', *('--property=' + p for p in properties),
               *(f'--setenv={k}={v}' for k, v in passed.items()), '--', sys.executable, str(Path(__file__).resolve()),
               'inside', str(root), '--binaries', str(options.binaries.resolve()),
               '--client', str(options.client.resolve()), *(['--bar'] if options.bar else [])]
    session = subprocess.Popen(command, start_new_session=True)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    try:
        while session.poll() is None:
            time.sleep(5)
            why = None
            if others := strangers():
                why = f'somebody plays or opened Ferestre: {", ".join(sorted(set(others)))}'
            elif meminfo('MemAvailable') < LEAST_FREE:
                why = f'{meminfo("MemAvailable") >> 20} MiB of memory are free'
            if why:
                print(f'{time.strftime("%T")} ending: {why}', flush=True)
                try:
                    ask(root, ['quit'])
                except OSError:
                    pass
                session.wait(60)
        return session.returncode
    finally:
        subprocess.run(['systemctl', '--user', 'stop', unit + '.service'], stderr=subprocess.DEVNULL)
        (root / 'control').unlink(missing_ok=True)


def ask(given, words):
    root = own_folder(given)
    door = os.lstat(root / 'control')
    if not stat.S_ISSOCK(door.st_mode) or door.st_uid != os.geteuid():
        refuse(root / 'control', 'it is not a socket of this user')
    with socket.socket(socket.AF_UNIX) as link:
        link.connect(str(root / 'control'))
        link.sendall(json.dumps(words).encode() + b'\n')
        for line in link.makefile():
            print(line, end='', flush=True)


# Inside.

class Session(suspend_session.Session):
    """The test's session, but on the graphics card."""

    def start(self, name, command, env=None, group=None):
        if name == 'manager':
            for software in ('LIBGL_ALWAYS_SOFTWARE', 'GSK_RENDERER'):
                self.env.pop(software, None)
        if name == 'kwin':
            env = {'KWIN_SCREENSHOT_NO_PERMISSION_CHECKS': '1', 'KWIN_WAYLAND_NO_PERMISSION_CHECKS': '1'}
        return super().start(name, command, env, group)


class Inside:
    def __init__(self, options):
        self.root, self.binaries, self.real = options.dir, options.binaries, Path(os.environ['HOME'])
        self.t0, self.done, self.launches = time.monotonic(), threading.Event(), {}
        for name in ('run', 'units', 'bin'):
            if (self.root / name).exists():
                # systemd leaves folders in there that nobody may change.
                for folder, *_ in os.walk(self.root / name):
                    for inner in Path(folder).iterdir():
                        if inner.is_dir() and not inner.is_symlink():
                            inner.chmod(0o700)
                shutil.rmtree(self.root / name)
        # The home and the copies of an earlier start are used again.
        self.session = Session(self.root)
        self.home, self.games = self.root / 'home', self.root / 'games'
        self.shots = self.root / 'shots'
        for folder in (self.games, self.shots, self.root / 'client'):
            folder.mkdir(mode=0o700, exist_ok=True)
        x11 = json.loads(wait(lambda: (self.root / 'x11').exists() and (self.root / 'x11').read_text(), 'Xwayland'))
        self.session.env.update(x11)
        self.sound_server()
        self.state(options)
        from wayland_input import KWinInput
        self.input = KWinInput(str(self.session.run_dir / 'suspend-test'))

    # Setting up.

    def sound_server(self):
        """PipeWire with one sink that goes nowhere, and no real device."""
        config = self.home / '.config'
        (config / 'pipewire/pipewire.conf.d').mkdir(parents=True, exist_ok=True)
        (config / 'pipewire/pipewire.conf.d/silent.conf').write_text('''context.objects = [
  { factory = adapter args = { factory.name = support.null-audio-sink node.name = silent
      media.class = Audio/Sink audio.position = [ FL FR ] monitor.channel-volumes = true } } ]
''')
        (config / 'wireplumber/wireplumber.conf.d').mkdir(parents=True, exist_ok=True)
        (config / 'wireplumber/wireplumber.conf.d/no-devices.conf').write_text('''wireplumber.profiles = {
  main = { hardware.audio = disabled hardware.bluetooth = disabled hardware.video-capture = disabled } }
''')
        for name in ('pipewire', 'wireplumber', 'pipewire-pulse'):
            self.session.start(name, [name])
            time.sleep(1)

    def state(self, options):
        real = self.real / '.local/state/ferestre'
        ours = self.home / '.local/state/ferestre'
        config = self.home / '.config/ferestre'
        if not ours.exists():
            (ours / 'installed').mkdir(parents=True, mode=0o700)
            (ours / 'runtimes').mkdir()
            (config / 'titles').mkdir(parents=True, mode=0o700)
            for name in ('account.json', 'accounts', 'library.json', 'gamepass.json'):
                copy(real / name, ours / name)
            for name in ('account-roles.json', 'presence.json'):
                copy(self.real / '.config/ferestre' / name, config / name)
        (config / 'settings.toml').write_text(
            f'[in-game-bar]\nenabled = {str(options.bar).lower()}\n[suspend-games]\nenabled = true\n')
        client = self.root / 'client'
        back = self.root / 'bin/game-environment'
        # The client starts the game: that gets the private session again.
        script(back, f'''#!/bin/sh
export HOME={self.home} DBUS_SESSION_BUS_ADDRESS={self.session.env['DBUS_SESSION_BUS_ADDRESS']}
exec "$FERESTRE_TEST_SHIM" "$@"
''')
        copy(options.client / 'SERVICE_ID', client / 'SERVICE_ID')
        for name in ('xodus-cli', 'xodus-service'):
            # Ferestre looks for this word in the service before it runs it, as
            # an old one would not answer but start. So the wrapper has it if,
            # and only if, the real one does.
            word = b'FERESTRE_ACCOUNT_ROLES_SERVICE_V1'
            word = word.decode() if word in (options.client / name).read_bytes() else ''
            script(client / name, f'''#!/bin/bash
# {word}
export HOME={self.real} DBUS_SESSION_BUS_ADDRESS={os.environ['REAL_BUS']}
if [ "${{1-}}" = run ]; then
    export FERESTRE_TEST_SHIM="${{@: -1}}"
    set -- "${{@:1:$#-1}}" {back}
fi
exec {options.client / name} "$@"
''')
        self.session.env.update({
            'XODUS_GAMES_DIR': str(self.games), 'XODUS_CLI_DIR': str(client), 'XODUS_REPO_DIR': str(ROOT),
            'XODUS_STEAM_DIR': str(self.real / '.steam/steam'),
            'FERESTRE_OVERLAY': str(self.binaries / 'ferestre-overlay') if options.bar else '/bin/false'})

    # The verbs. What they yield is printed.

    def do_add(self, product):
        import tomllib
        ours, real = self.home / '.local/state/ferestre', self.real / '.local/state/ferestre'
        installed = json.loads((real / f'installed/{product}.json').read_text())
        selections = tomllib.loads((self.real / '.config/ferestre/runtime-selections.toml').read_text())
        runtime = Path(selections.get('titles', {}).get(product) or selections['default'])
        copy(runtime, ours / 'runtimes' / runtime.name)
        (self.home / '.config/ferestre/runtime-selections.toml').write_text(
            f'default = "{ours / "runtimes" / runtime.name}"\n\n[titles]\n')
        recipe = self.real / f'.config/ferestre/titles/{product}.toml'
        if recipe.exists():
            copy(recipe, self.home / f'.config/ferestre/titles/{product}.toml')
        source = Path(installed['dir'])
        installed['dir'] = str(self.games / 'installed' / source.name)
        copy(source, Path(installed['dir']))
        (ours / f'installed/{product}.json').write_text(json.dumps(installed))
        plan = self.session.call(self.binaries / 'ferestre', 'run', product, '--dry-run')
        line = next((l for l in plan.stdout.splitlines() if l.startswith('export STEAM_COMPAT_DATA_PATH=')), None)
        if not line:
            raise RuntimeError(plan.stderr or plan.stdout)
        prefix = Path(line.split('=', 1)[1].strip("'"))
        copy(self.real / 'xbox-games' / prefix.relative_to(self.games), prefix)
        yield f'{source.name}: copied, with its prefix'

    def record(self, product):
        for file in (self.home / '.local/state/ferestre/game-scopes').glob('*.json'):
            found = json.loads(file.read_text())
            if found['product-id'] == product:
                return found
        return None

    def group(self, product):
        found = self.record(product)
        path = Path(found['cgroup']) if found and found.get('cgroup') else None
        if not path or not path.is_relative_to(self.session.unit):
            raise RuntimeError(f'{product} has no scope: {(found or {}).get("refused") or "not running"}')
        return path

    def pids(self, group):
        return [int(p) for file in [group, *group.glob('**/')] for p in (file / 'cgroup.procs').read_text().split()]

    def windows(self):
        return self.session.kwin(
            'tell(workspace.windowList().filter(w => w.normalWindow || w.dialog).map(w => ({pid: w.pid, '
            'title: w.caption, class: String(w.resourceClass), min: w.minimized, active: w.active, '
            'x11: !!w.windowId, at: [w.x, w.y, w.width, w.height].map(Math.round)})))')

    def do_windows(self):
        for window in self.windows():
            try:
                window['comm'] = Path(f'/proc/{window["pid"]}/comm').read_text().strip()
            except OSError:
                pass
            yield json.dumps(window)

    def do_launch(self, product, *settings):
        log = open(self.root / f'run-{product}.log', 'ab')
        begun = time.monotonic()
        self.launches[product] = child = subprocess.Popen(
            [self.binaries / 'ferestre', 'run', product], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
            env={**self.session.env, **dict(s.split('=', 1) for s in settings)}, start_new_session=True)

        def shown():
            if child.poll() is not None:
                raise RuntimeError(f'it ended with {child.returncode}: see run-{product}.log')
            try:
                pids = self.pids(self.group(product))
            except (RuntimeError, OSError):
                return None
            return [w for w in self.windows() if w['pid'] in pids]
        found = wait(shown, 'its window', limit=240, step=.5)
        yield f'window after {time.monotonic() - begun:.1f} s: {found}'

    def frozen(self, group):
        return 'frozen 1' in (group / 'cgroup.events').read_text()

    def timed(self, group, frozen, *command):
        """Run it; when was the scope (un)frozen, and when was it done?"""
        begun, seen = time.monotonic(), None
        child = subprocess.Popen([self.binaries / 'ferestre', *command], env=self.session.env,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        while child.poll() is None or seen is None:
            if seen is None and self.frozen(group) == frozen:
                seen = time.monotonic() - begun
            if child.poll() is not None and self.frozen(group) != frozen:
                break
            time.sleep(.002)
        return child, child.stdout.read().strip(), begun, seen, time.monotonic() - begun

    def suspend(self, product):
        group = self.group(product)
        before = self.memory(group)
        child, said, _, seen, took = self.timed(group, True, 'suspend', product)
        return dict(ok=child.returncode == 0, said=said, frozen_ms=ms(seen), done_ms=ms(took), before=before,
                    after=self.memory(group))

    def resume(self, product):
        group = self.group(product)
        child, said, begun, seen, took = self.timed(group, False, 'resume', product)
        first = moved = None
        last = None
        while child.returncode == 0 and moved is None and time.monotonic() - begun < 30:
            picture = self.picture().tobytes()
            now = time.monotonic() - begun
            # An empty desktop is one colour.
            if first is None and len(set(picture[::997])) > 8:
                first, last = now, picture
            elif first is not None and picture != last:
                moved = now
        return dict(ok=child.returncode == 0, said=said, thawed_ms=ms(seen), done_ms=ms(took), shown_ms=ms(first),
                    moves_ms=ms(moved), after=self.memory(group))

    def do_suspend(self, product):
        yield json.dumps(self.suspend(product))

    def do_resume(self, product):
        yield json.dumps(self.resume(product))

    def do_cycle(self, product, times, pause):
        for number in range(1, int(times) + 1):
            down = self.suspend(product)
            time.sleep(float(pause))
            still = down['ok'] and self.frozen(self.group(product))
            up = self.resume(product)
            time.sleep(3)
            yield json.dumps(dict(cycle=number, still_frozen=still, suspend=down, resume=up))
            if not (down['ok'] and up['ok']):
                return

    def memory(self, group=None):
        card = sum(int(f.read_text()) for f in Path('/sys/class/drm').glob('card?/device/mem_info_vram_used'))
        zram = [int(n) for n in Path('/sys/block/zram0/mm_stat').read_text().split()] \
            if Path('/sys/block/zram0/mm_stat').exists() else [0, 0, 0]
        found = dict(available=meminfo('MemAvailable') // MIB, zram_data=zram[0] // MIB, zram_used=zram[2] // MIB,
                     card=card // MIB)
        if group:
            clients = {}
            for pid in self.pids(group):
                for info in Path(f'/proc/{pid}/fdinfo').glob('*'):
                    try:
                        text = dict(l.split(':', 1) for l in info.read_text().splitlines() if ':' in l)
                    except (OSError, ValueError):
                        continue
                    if 'drm-client-id' in text:
                        clients[text['drm-client-id']] = [int(text.get(k, '0').split()[0])
                                                          for k in ('drm-memory-vram', 'drm-memory-gtt')]
            found |= dict(ram=int((group / 'memory.current').read_text()) // MIB,
                          swap=int((group / 'memory.swap.current').read_text()) // MIB,
                          game_vram=sum(c[0] for c in clients.values()) >> 10,
                          game_gtt=sum(c[1] for c in clients.values()) >> 10,
                          processes=len(self.pids(group)))
        return found

    def do_mem(self, product=None):
        yield json.dumps(self.memory(self.group(product) if product else None))

    def do_pictures(self, seconds='3'):
        taken = changed = 0
        last, begun = None, time.monotonic()
        while time.monotonic() - begun < float(seconds):
            picture = self.picture().tobytes()
            taken, changed, last = taken + 1, changed + (picture != last), picture
        took = time.monotonic() - begun
        yield f'{changed / took:.1f} different pictures a second, of {taken / took:.1f} taken'

    def do_sound(self, seconds='3'):
        done = subprocess.run(['timeout', seconds, 'parec', '-d', 'silent.monitor', '--latency-msec=50',
                               '--format=s16le', '--rate=48000',
                               '--channels=2'], env=self.session.env, capture_output=True)
        samples = array.array('h', done.stdout[:len(done.stdout) // 2 * 2])
        level = math.sqrt(sum(s * s for s in samples[::7]) / max(1, len(samples[::7]))) / 32768
        yield f'{20 * math.log10(level):.1f} dBFS' if level else f'silence ({len(samples)} samples)'

    def picture(self):
        from PIL import Image
        import gi
        gi.require_version('Gio', '2.0')
        from gi.repository import Gio, GLib
        import tempfile
        if not hasattr(self, 'bus'):
            self.bus = Gio.DBusConnection.new_for_address_sync(
                self.session.env['DBUS_SESSION_BUS_ADDRESS'], Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
                | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
        with tempfile.TemporaryFile() as file:
            fds = Gio.UnixFDList.new()
            handle = fds.append(file.fileno())
            reply, _ = self.bus.call_with_unix_fd_list_sync(
                'org.kde.KWin', '/org/kde/KWin/ScreenShot2', 'org.kde.KWin.ScreenShot2', 'CaptureWorkspace',
                GLib.Variant('(a{sv}h)', ({}, handle)), None, Gio.DBusCallFlags.NONE, 10000, fds)
            info = reply.unpack()[0]
            size = info['stride'] * info['height']
            wait(lambda: os.fstat(file.fileno()).st_size >= size, 'the picture', step=.002)
            file.seek(0)
            data = file.read(size)
        order = 'RGBA' if info['format'] in (16, 17, 18) else 'BGRA'
        return Image.frombuffer('RGBA', (info['width'], info['height']), data, 'raw', order, info['stride'],
                                1).convert('RGB')

    def do_shot(self, name):
        self.picture().save(self.shots / f'{name}.png')
        yield str(self.shots / f'{name}.png')

    def do_key(self, code, held='60'):
        self.input.key(int(code), True)
        time.sleep(int(held) / 1000)
        self.input.key(int(code), False)
        yield 'pressed'

    def do_click(self, x, y):
        self.input.absolute(int(x), int(y), None)
        time.sleep(.2)
        self.input.button(True)
        time.sleep(.08)
        self.input.button(False)
        yield 'clicked'

    def do_close(self, product):
        begun, pids = time.monotonic(), self.pids(self.group(product))
        self.session.kwin(f'for (const w of workspace.windowList()) if ({pids}.includes(w.pid) && w.normalWindow) '
                          'w.closeWindow(); tell(1)')
        yield f'its launch ended with {self.launches[product].wait(60)} after {time.monotonic() - begun:.1f} s'

    def do_end(self, product, *how):
        begun = time.monotonic()
        done = self.session.call(self.binaries / 'ferestre', 'end', *how, product)
        yield f'{done.returncode} {done.stdout}{done.stderr}'.strip()
        child = self.launches.get(product)
        if child:
            yield f'its launch ended with {child.wait(60)} after {time.monotonic() - begun:.1f} s'

    def do_sh(self, *command):
        child = subprocess.Popen(command, env=self.session.env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT, text=True, errors='replace')
        yield from (line.rstrip('\n') for line in child.stdout)
        yield f'exit status {child.wait()}'

    def do_quit(self):
        for product, child in self.launches.items():
            if child.poll() is None:
                yield from self.do_end(product)
        self.done.set()

    # Serving `do`.

    def serve(self):
        with socket.socket(socket.AF_UNIX) as door:
            door.bind(str(self.root / 'control'))
            os.chmod(self.root / 'control', 0o600)
            door.listen()
            door.settimeout(.5)
            print('ready', flush=True)
            while not self.done.is_set():
                try:
                    link, _ = door.accept()
                except TimeoutError:
                    continue
                threading.Thread(target=self.answer, args=(link,), daemon=True).start()

    def answer(self, link):
        with link, link.makefile('rw') as talk, open(self.root / 'steps.log', 'a') as log:
            words = json.loads(talk.readline())
            log.write(f'{time.strftime("%T")} > {" ".join(words)}\n')
            try:
                for line in getattr(self, 'do_' + words[0])(*words[1:]):
                    log.write(line + '\n')
                    talk.write(line + '\n')
                    talk.flush()
            except BrokenPipeError:
                pass
            except Exception as error:
                log.write(f'!! {error!r}\n')
                talk.write(f'!! {error!r}\n')


def ms(seconds):
    return None if seconds is None else round(seconds * 1000)


def copy(source, to):
    if source.exists() and not to.exists():
        to.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(['cp', '-a', '--reflink=auto', str(source), str(to)], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('what', choices=('start', 'do', 'stop', 'inside'))
    parser.add_argument('dir', type=Path)
    if sys.argv[1:2] == ['do']:
        return ask(Path(sys.argv[2]), sys.argv[3:])
    parser.add_argument('--binaries', type=Path, default=ROOT / 'target/debug')
    parser.add_argument('--client', type=Path, default=os.environ.get('XODUS_CLI_DIR'),
                        help='where the real xodus-cli and xodus-service are')
    parser.add_argument('--bar', action='store_true', help='with the in-game bar')
    options = parser.parse_args()
    if options.what == 'stop':
        ask(options.dir, ['quit'])
        return wait(lambda: not (options.dir / 'control').exists(), 'the session ends', limit=90, step=.2) is not True
    if not options.client or not (options.client / 'xodus-cli').exists():
        parser.error('--client: no xodus-cli there')
    if options.what == 'start':
        return start(options)
    # `start` has looked at DIR. In here root's folders seem to be nobody's.
    inside = Inside(options)
    try:
        inside.serve()
    finally:
        inside.session.close()


if __name__ == '__main__':
    try:
        sys.exit(main())
    except BrokenPipeError:     # `do ... | head`: the command ran all the same
        os.dup2(os.open(os.devnull, os.O_WRONLY), 1)
