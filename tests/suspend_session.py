#!/usr/bin/env python3
"""Suspend and resume a stand-in game, from start to end.

    python3 tests/suspend_session.py [--binaries target/debug] [--keep DIR]

`ferestre run` starts a stand-in game: a small GTK window that counts, holds
200 MB of memory with a checksum, saves when it is asked to close, and has a
stand-in for Wine's server beside it. The real CLI then suspends it, resumes it
and ends it, and the test looks at the game, at its control group and at the
window.

Nothing here can touch another program. The session is one unit of the login's
systemd, `ferestre-suspend-test-<pid>.service`, with at most 2 GB of memory. In it run
a D-Bus session, a systemd user manager of its own, which makes the game's
scope, and KWin on a virtual display; HOME and XDG_RUNTIME_DIR are private. All
of it ends with the unit. The game's memory is really moved out, to whatever
the machine swaps to (about 200 MB).

Needs cgroup v2 with a systemd login, KWin 6 with Xwayland, dbus-daemon, and
GTK 4 for Python. Skipped, with exit status 77, where one of them is missing.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SYSTEMD = next((p for p in ('/usr/lib/systemd/systemd', '/lib/systemd/systemd') if Path(p).exists()), None)
PRODUCT, NAME, SLUG = 'LOCAL-STANDIN', 'Stand-in Game', 'local-standin'
MEGABYTES = 200
SAVES_IN = 6
KWIN = ('org.kde.KWin', '/Scripting', 'org.kde.kwin.Scripting')


# The game.

def game(folder, name):
    """Runs as `C:\\Game\\StandIn.exe` with WINEPREFIX set, as Wine's would.
    A file beside it can give it a real game's habit: see `like`."""
    import gi
    gi.require_version('Gdk', '4.0')
    gi.require_version('Gtk', '4.0')
    from gi.repository import Gdk, GLib, Gtk
    out = Path(folder) / 'out'
    habit = (Path(folder) / 'habit').read_text() if (Path(folder) / 'habit').exists() else ''
    server = subprocess.Popen(['/opt/files/bin/wineserver', '100000'], executable='sleep', start_new_session=True)
    memory = os.urandom(1 << 20) * (MEGABYTES // 2) + bytes(range(256)) * (MEGABYTES // 2 << 12)
    memory = bytearray(memory)
    digest = hashlib.sha256(memory).hexdigest()
    loop = GLib.MainLoop()
    count, last = 0, time.monotonic()

    def beat():
        nonlocal count, last
        now, before = time.monotonic(), last
        if habit == 'brittle' and now - before > 1:
            server.kill()
            os._exit(44)
        count, last = count + 1, now
        # In one piece: it is read at any moment.
        (out / 'beat.new').write_text(str(count))
        (out / 'beat.new').replace(out / 'beat')
        if (out / 'verify').exists():
            (out / 'verify').unlink()
            good = hashlib.sha256(memory).hexdigest() == digest
            (out / 'verified').write_text('good' if good else 'bad')
        return True

    def save(*_):
        (out / 'saved').write_text(str(count))
        loop.quit()
        return True

    def close(*_):
        nonlocal habit
        if habit.startswith('launcher'):
            # Its window goes, and the game's own comes up so many milliseconds later.
            pause, habit = int(habit.split()[1]), ''
            window.destroy()
            GLib.timeout_add(pause, open_window)
            return True
        if habit == 'slow':
            GLib.timeout_add(SAVES_IN * 1000, save)
            return True

        def shown():
            return not window.get_surface().get_state() & Gdk.ToplevelState.SUSPENDED and save()
        if habit == 'patient':
            GLib.timeout_add(20, lambda: not shown())
            return True
        return save()

    def active(*_):
        if habit == 'restless' and not window.is_active():
            GLib.timeout_add(19, lambda: window.unminimize())

    def state(surface, _):
        if surface.get_state() & Gdk.ToplevelState.MINIMIZED:
            (out / 'saw-minimised').touch()

    def open_window():
        nonlocal window
        window = Gtk.Window(title=name, default_width=640, default_height=360)
        window.set_child(Gtk.Label(label='A stand-in for a game'))
        window.connect('close-request', close)
        window.connect('notify::is-active', active)
        window.present()
        window.get_surface().connect('notify::state', state)

    window = None
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, close)
    GLib.timeout_add(20, beat)
    open_window()
    (out / 'pid').write_text(str(os.getpid()))
    loop.run()
    if habit == 'lingers':
        # As Wine does. The test says when it is over.
        window.destroy()
        Gdk.Display.get_default().sync()
        until = time.monotonic() + 60
        while not (out / 'over').exists() and time.monotonic() < until:
            time.sleep(.05)
    server.kill()


# The session.

def missing():
    if not SYSTEMD or not Path('/sys/fs/cgroup/cgroup.controllers').exists():
        return 'systemd with cgroup v2'
    for program in ('systemd-run', 'systemctl', 'kwin_wayland', 'Xwayland', 'dbus-daemon', 'gdbus'):
        if not shutil.which(program):
            return program
    probe = "import gi; gi.require_version('Gtk', '4.0')"
    if subprocess.run([sys.executable, '-c', probe], stderr=subprocess.DEVNULL).returncode:
        return 'GTK 4 for Python'
    if subprocess.run(['systemd-run', '--user', '--scope', '-q', '--collect', '--unit=ferestre-suspend-test-probe',
                       'true'], stderr=subprocess.DEVNULL).returncode:
        return "the login's systemd"
    return None


def outside(options):
    lacks = missing()
    if lacks:
        print(f'SKIPPED: this needs {lacks}')
        return 77
    # They may be named in a folder that everybody can write to.
    sys.path.append(str(ROOT / 'tools'))
    from private_out import private_dir
    keep, window = (folder and private_dir(folder, '') for folder in (options.keep, options.window))
    unit = f'ferestre-suspend-test-{os.getpid()}'
    with tempfile.TemporaryDirectory(prefix='ferestre-suspend-', dir='/var/tmp') as tmp:
        properties = ['Delegate=yes', 'MemoryMax=2G', 'MemorySwapMax=2G', 'CPUWeight=20', 'IOWeight=20',
                      'KillMode=control-group', 'TimeoutStopSec=5',
                      # Another X server in this one removes the desktop's sockets and locks as it ends.
                      'TemporaryFileSystem=/tmp:mode=1777',
                      # The player's controllers would steer the windows in here.
                      'InaccessiblePaths=-/dev/input']
        passed = ['--setenv=' + name for name in ('PATH', 'LANG') if name in os.environ]
        command = ['systemd-run', '--user', '--quiet', '--collect', '--wait', '--pipe', '--service-type=exec',
                   f'--unit={unit}', *('--property=' + p for p in properties), *passed, '--',
                   sys.executable, str(Path(__file__).resolve()), '--inside', tmp,
                   '--binaries', str(Path(options.binaries).resolve())]
        if window:
            command += ['--window', str(window)]
        if options.back:
            command += ['--back']
        if options.only:
            command += ['--only', options.only]
        try:
            return subprocess.call(command)
        finally:
            subprocess.run(['systemctl', '--user', 'stop', unit + '.service'], stderr=subprocess.DEVNULL)
            if keep:
                for log in (*Path(tmp).glob('*.log'), *Path(tmp).glob('*.png')):
                    shutil.copy(log, keep)


def own_cgroup():
    return Path('/sys/fs/cgroup' + Path('/proc/self/cgroup').read_text().strip().split('::')[1])


def wait(test, what, limit=20.0, step=0.01):
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        found = test()
        if found:
            return found
        time.sleep(step)
    raise AssertionError('timed out: ' + what)


def script(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


class Session:
    """The bus, the service manager and the desktop."""

    def __init__(self, root, height=720):
        self.root = root
        self.children = []
        self.unit = own_cgroup()
        assert self.unit.name.startswith('ferestre-suspend-test-'), self.unit
        # A group with processes in it can have no controllers below it.
        for part in ('test', 'manager'):
            (self.unit / part).mkdir()
        (self.unit / 'test/cgroup.procs').write_text(str(os.getpid()))
        # The manager looks once, as it starts.
        (self.unit / 'cgroup.subtree_control').write_text('+memory')
        for name in ('home', 'run', 'units', 'bin'):
            (root / name).mkdir(mode=0o700, exist_ok=True)
        self.run_dir = root / 'run'
        self.env = {
            'PATH': f"{root / 'bin'}:{os.environ['PATH']}", 'LANG': os.environ.get('LANG', 'C.UTF-8'),
            'HOME': str(root / 'home'), 'TMPDIR': str(root), 'XDG_RUNTIME_DIR': str(self.run_dir),
            'DBUS_SESSION_BUS_ADDRESS': f"unix:path={self.run_dir / 'bus'}",
            'XDG_CURRENT_DESKTOP': 'KDE', 'XDG_SESSION_TYPE': 'wayland', 'LIBGL_ALWAYS_SOFTWARE': '1',
            'GSK_RENDERER': 'cairo', 'GTK_USE_PORTAL': '0', 'GTK_A11Y': 'none', 'QT_LOGGING_RULES': 'js.debug=true',
            'QT_FORCE_STDERR_LOGGING': '1', 'SDL_JOYSTICK_HIDAPI': '0',
            'SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT': '0xffff/0xffff',
        }
        (root / 'bus.conf').write_text(
            f'<busconfig><type>session</type><listen>{self.env["DBUS_SESSION_BUS_ADDRESS"]}</listen>'
            '<auth>EXTERNAL</auth><policy context="default"><allow send_destination="*"/>'
            '<allow receive_sender="*"/><allow own="*"/></policy></busconfig>')
        # Only what is in this folder: none of the login's own services. The
        # bus is one of them, as in a real login: the manager is on it only then.
        units = {'graphical-session.target': '[Unit]\nDescription=The desktop\n',
                 'default.target': '[Unit]\nDescription=Test\nWants=dbus.socket\nAfter=dbus.socket\n',
                 'dbus.socket': '[Unit]\nDefaultDependencies=no\n[Socket]\nListenStream=%t/bus\n',
                 'dbus.service': f"""[Unit]
DefaultDependencies=no
Requires=dbus.socket
[Service]
Type=notify
ExecStart={shutil.which('dbus-daemon')} --nofork --nopidfile --address=systemd: --systemd-activation \
 --config-file={root / 'bus.conf'}
"""}
        for name, text in units.items():
            (root / 'units' / name).write_text(text)
        self.start('manager', [SYSTEMD, '--user'], group='manager',
                   env={'SYSTEMD_UNIT_PATH': str(root / 'units'), 'SYSTEMD_LOG_TARGET': 'console'})
        wait(lambda: self.call('systemctl', '--user', 'is-system-running').stdout.strip() == 'running', 'systemd')
        self.call('systemctl', '--user', 'start', 'graphical-session.target')
        self.height = height
        # Only what KWin starts itself learns of its X11 display.
        script(root / 'bin/x11', f'''#!{sys.executable}
import json, os
told = {{name: os.environ[name] for name in ('DISPLAY', 'XAUTHORITY') if name in os.environ}}
open({str(root / 'x11.new')!r}, 'w').write(json.dumps(told))
os.rename({str(root / 'x11.new')!r}, {str(root / 'x11')!r})
''')
        self.desktop = None
        self.start_desktop()

    def start_desktop(self):
        (self.root / 'x11').unlink(missing_ok=True)
        x11 = Path('/tmp/.X11-unix')
        assert self.desktop or not list(Path('/tmp').iterdir()), "this is the desktop's own /tmp"
        x11.mkdir(exist_ok=True)
        x11.chmod(0o1777)
        # For the test of the bar, which is clicked.
        self.desktop = self.start('kwin', env={'KWIN_WAYLAND_NO_PERMISSION_CHECKS': '1'}, command=[
            'kwin_wayland', '--virtual', '--width', '1280', '--height', str(self.height), '--no-lockscreen',
            '--no-global-shortcuts', '--no-kactivities', '--xwayland', '--socket', 'suspend-test',
            str(self.root / 'bin/x11')])
        wait((self.run_dir / 'suspend-test').exists, 'KWin')
        self.env['WAYLAND_DISPLAY'] = 'suspend-test'
        wait(lambda: self.kwin('tell(1)', fail=False) == 1, 'KWin takes scripts')

    def end_desktop(self):
        """As a sign-out does where the login's systemd stays."""
        self.desktop.terminate()
        self.desktop.wait(10)

    def start(self, name, command, env=None, group=None):
        def join():
            if group:
                (self.unit / group / 'cgroup.procs').write_text(str(os.getpid()))
        log = open(self.root / f'{name}.log', 'ab')
        child = subprocess.Popen(command, env={**self.env, **(env or {})}, stdin=subprocess.DEVNULL,
                                 stdout=log, stderr=log, preexec_fn=join)
        self.children.append(child)
        return child

    def call(self, *command, env=None):
        return subprocess.run([str(c) for c in command], env={**self.env, **(env or {})}, capture_output=True,
                              text=True, timeout=60)

    def kwin(self, code, fail=True, stays=False):
        """What a KWin script passes to `tell`. It is taken away unless it `stays`."""
        name = f'test{time.monotonic_ns()}'
        file = self.root / f'{name}.js'
        file.write_text(f'const tell = o => console.info("{name} " + JSON.stringify(o));\n'
                        "const game = () => workspace.windowList().filter(w => w.caption === '" + NAME + "')[0];\n" + code)

        def call(path, method, *args):
            answer = self.call('gdbus', 'call', '--session', '--dest', 'org.kde.KWin', '--object-path', path,
                               '--method', method, *args)
            return answer.stdout
        # KWin may give it the number of a script that is still there.
        taken = call('/Scripting', 'org.freedesktop.DBus.Introspectable.Introspect')
        for spare in range(9):
            number = call('/Scripting', 'org.kde.kwin.Scripting.loadScript', str(file), name).strip('(),\n ')
            if f'"Script{number}"' not in taken:
                break
            call('/Scripting', 'org.kde.kwin.Scripting.unloadScript', name)
            call('/Scripting', 'org.kde.kwin.Scripting.loadScript', str(file), f'{name}-{spare}')
        for unused in range(spare):
            call('/Scripting', 'org.kde.kwin.Scripting.unloadScript', f'{name}-{unused}')
        if number:
            call(f'/Scripting/Script{number}', 'org.kde.kwin.Script.run')

        def said():
            lines = (self.root / 'kwin.log').read_text(errors='replace').splitlines()
            return [line.split(name + ' ', 1)[1] for line in lines if name + ' ' in line]
        try:
            return json.loads(wait(said, 'KWin says something', limit=5)[-1])
        except AssertionError:
            if fail:
                raise
            return None
        finally:
            if not stays:
                call('/Scripting', 'org.kde.kwin.Scripting.unloadScript', name)
            file.unlink()

    def active(self):
        """The title of the window with the focus. KWin is asked only once:
        more scripts would be in the way of Ferestre's."""
        def told():
            lines = (self.root / 'kwin.log').read_text(errors='replace').splitlines()
            return [line.split('activated: ', 1)[1] for line in lines if 'activated: ' in line]
        if not told():
            self.kwin("const say = w => console.info('activated: ' + (w ? w.caption : ''));"
                      "workspace.windowActivated.connect(say); say(workspace.activeWindow); tell(true)", stays=True)
        self.activated = told()
        return self.activated[-1]

    def close(self):
        for child in reversed(self.children):
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(10)
                except subprocess.TimeoutExpired:
                    child.kill()


class Launch:
    """One `ferestre run` of the stand-in, and what can be seen of it."""

    def __init__(self, session, binaries, backend='wayland', settings='[suspend-games]\nenabled = true\n', bar=False):
        self.session, self.cli = session, binaries / 'ferestre'
        root = session.root
        self.home = root / 'home'
        self.out = root / 'games/standin/out'
        shutil.rmtree(self.out, ignore_errors=True)
        for left in root.glob('held-*'):
            left.unlink()
        runtime = root / 'runtime'
        # Wine's server and the game, as Proton would start them.
        script(runtime / 'proton', f'''#!{sys.executable}
import os, sys
prefix = os.environ['STEAM_COMPAT_DATA_PATH'] + '/pfx/'
folder = os.path.dirname(os.path.abspath(next(a for a in sys.argv if a.endswith('StandIn.exe'))))
name = open(folder + '/name').read()
os.environ.update(WINEPREFIX=prefix, GDK_BACKEND='{backend}')
command = ['C:\\\\Game\\\\StandIn.exe', {str(Path(__file__).resolve())!r}, '--game', folder, name]
if os.path.exists(folder + '/leaves'):
    # A launcher: it starts the game and ends, once the test says so.
    import subprocess, time
    subprocess.Popen(command, executable={sys.executable!r}, start_new_session=True)
    while not os.path.exists(folder + '/out/left'):
        time.sleep(.05)
    sys.exit(0)
if os.path.exists(folder + '/wrapped'):
    import subprocess
    sys.exit(subprocess.run(command, executable={sys.executable!r}).returncode)
os.execv({sys.executable!r}, command)
''')
        (runtime / 'version').write_text('0 stand-in\n')
        (runtime / 'files/share/ferestre').mkdir(parents=True, exist_ok=True)
        (runtime / 'files/share/ferestre/capabilities.json').write_text(
            '{"capabilities": ["input.bar-suppress"]}')
        (runtime / 'files/bin').mkdir(exist_ok=True)
        # What is held for the game: each writes down when it has it.
        script(root / 'bin/systemd-inhibit', f'''#!/bin/sh
echo $$ > {root}/held-sleep
exec sleep 100000
''')
        script(root / 'bin/game-performance', f'''#!/bin/sh
echo $$ > {root}/held-performance
exec "$@"
''')
        script(root / 'bin/powerprofilesctl', '#!/bin/sh\nexit 1\n')
        script(root / 'bin/gamemoderun', '#!/bin/sh\nexec "$@"\n')
        # Notifications are written down. Everything else is the real one's.
        script(root / 'bin/gdbus', f'''#!/bin/sh
case "$*" in *Notifications.Notify*) printf '%s\\n' "$@" >> {root}/notified; exit 0;; esac
exec /usr/bin/gdbus "$@"
''')
        self.config = self.home / '.config/ferestre'
        self.config.mkdir(parents=True, exist_ok=True)
        (self.config / 'settings.toml').write_text(f'[in-game-bar]\nenabled = {str(bar).lower()}\n' + settings)
        self.describe('standin', PRODUCT, NAME, SLUG)
        (root / 'games/standin/habit').unlink(missing_ok=True)
        script(root / 'no-bar', '#!/bin/sh\nexit 1\n')
        client = root / 'client'
        script(client / 'xodus-cli', '#!/bin/sh\nexit 1\n')
        self.env = {
            'XODUS_PROTON_DIR': str(runtime), 'XODUS_GAMES_DIR': str(root / 'games'),
            'XODUS_STEAM_DIR': str(root / 'steam'), 'XODUS_CLI_DIR': str(client), 'XODUS_REPO_DIR': str(ROOT),
            'FERESTRE_OVERLAY': str(root / 'no-bar'), 'PROTON_USE_WINED3D': '1',
            'http_proxy': 'http://127.0.0.1:9', 'https_proxy': 'http://127.0.0.1:9',
            'FERESTRE_SUSPEND_KEEP_FREE_MB': '1', 'FERESTRE_SUSPEND_FREE_TO_PLAY_MB': '1',
        }
        session.env.update(self.env)
        self.process = None

    def describe(self, folder, product, name, slug):
        """A game with a recipe, of which there may be more than one."""
        folder = self.session.root / 'games' / folder
        (folder / 'out').mkdir(parents=True, exist_ok=True)
        (folder / 'out/pid').unlink(missing_ok=True)
        (folder / 'StandIn.exe').write_text('')
        (folder / 'name').write_text(name)
        (self.config / 'titles').mkdir(exist_ok=True)
        (self.config / 'titles' / f'{product}.toml').write_text(f'''schema = 1
[title]
product-id = "{product}"
name = "{name}"
slug = "{slug}"
kind = "local"
[install]
dir = "{folder}"
[launch]
executable = "StandIn.exe"
[status]
state = "untested"
summary = "Private fixture"
''')

    def like(self, habit):
        """How a real game takes it. 'restless': it moves its window as it loses
        the focus, and Wine then maps that again (Stardew Valley). 'patient': it
        closes only once it has shown another picture (Minecraft for Windows).
        'brittle': it ends when time has passed (Minecraft Dungeons II). 'slow':
        it takes a while to save."""
        (self.session.root / 'games/standin/habit').write_text(habit)
        return self

    def begin(self, wait_for_scope=True, **env):
        log = open(self.session.root / 'run.log', 'ab')
        self.process = subprocess.Popen([self.cli, 'run', PRODUCT], env={**self.session.env, **env},
                                        stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        self.seen()
        if wait_for_scope:
            wait(lambda: (r := self.record()) and (r['cgroup'] or r['refused']), 'its record')
        return self

    def put_aside(self):
        """Suspended, or this fails."""
        done = self.ferestre('suspend', SLUG)
        assert done.returncode == 0 and self.stands_still(), done.stderr
        return self

    def suspended(self):
        """The names on the list, and what was said on the way."""
        answer = self.ferestre('--json', 'suspended')
        return [g['name'] for g in json.loads(answer.stdout)['suspended']], answer.stderr

    def seen(self):
        wait(lambda: (self.out / 'pid').exists() and self.beat() > 5, 'the game runs')
        self.pid = int((self.out / 'pid').read_text())
        wait(self.window, 'its window')

    def window(self):
        return self.session.kwin('const w = game(); tell(w ? {min: w.minimized, active: w.active, '
                                 'x11: w.resourceClass !== undefined && !!w.windowRole} : null)')

    def beat(self):
        try:
            return int((self.out / 'beat').read_text())
        except (OSError, ValueError):
            return 0

    def runs(self):
        before = self.beat()
        try:
            wait(lambda: self.beat() > before + 3, 'it counts', limit=5)
            return True
        except AssertionError:
            return False

    def stands_still(self):
        time.sleep(0.1)
        before = self.beat()
        time.sleep(0.5)
        return self.beat() == before

    def cgroup(self):
        line = Path(f'/proc/{self.pid}/cgroup').read_text().strip()
        path = Path('/sys/fs/cgroup' + line.split('::')[1])
        # Before anything here looks at it, and so before the CLI does.
        assert path.is_relative_to(self.session.unit), path
        return path

    def memory(self):
        group = self.cgroup()
        return tuple(int((group / name).read_text()) >> 20 for name in ('memory.current', 'memory.swap.current'))

    def verify(self):
        (self.out / 'verified').unlink(missing_ok=True)
        (self.out / 'verify').touch()
        wait((self.out / 'verified').exists, 'the memory is checked')
        return (self.out / 'verified').read_text() == 'good'

    def record(self):
        found = list((self.home / '.local/state/ferestre/game-scopes').glob('*.json'))
        return json.loads(found[0].read_text()) if found else None

    def holds(self, name):
        try:
            pid = int((self.session.root / f'held-{name}').read_text())
            return Path(f'/proc/{pid}').exists() and ') Z ' not in Path(f'/proc/{pid}/stat').read_text()
        except (OSError, ValueError):
            return False

    @contextlib.contextmanager
    def stranger(self):
        """A process of the prefix outside the scope: Wine from an earlier start."""
        prefix = (Path(f'/proc/{self.pid}/environ').read_bytes().split(b'WINEPREFIX=')[1].split(b'\0')[0]).decode()
        other = subprocess.Popen(['C:\\windows\\system32\\services.exe', '1000'], executable='sleep',
                                 env={'WINEPREFIX': prefix, 'PATH': os.environ['PATH']})
        try:
            time.sleep(0.2)
            yield
        finally:
            other.kill()
            other.wait()

    def ferestre(self, *args, **env):
        return self.session.call(self.cli, *args, env=env)

    def gone(self):
        return not Path(f'/proc/{self.pid}').exists()


class Checks:
    def __init__(self):
        self.count = 0

    def __call__(self, what, good, seen=''):
        if not good:
            raise AssertionError(f'{what}: {seen}')
        self.count += 1
        print(f'ok: {what}', flush=True)


def timed(call):
    start = time.monotonic()
    result = call()
    return result, (time.monotonic() - start) * 1000


def suspends_and_resumes(check, session, binaries, backend):
    launch = Launch(session, binaries, backend).begin()
    where = f'({backend})'
    group = launch.cgroup()
    record = wait(lambda: (r := launch.record()) and r['cgroup'] and r, 'the record names the scope')
    check(f'the game has a scope of its own {where}',
          group.name == f"ferestre-game-{record['id']}.scope" and str(group) == record['cgroup'], group)
    listed = {int(p) for p in (group / 'cgroup.procs').read_text().split()}
    outside = Path(f'/proc/{launch.process.pid}/cgroup').read_text()
    check(f'and Ferestre is not in it {where}',
          launch.pid in listed and launch.process.pid not in listed and group.name not in outside, listed)
    check(f'the machine is kept awake and fast for it {where}',
          launch.holds('sleep') and launch.holds('performance'))

    before = launch.memory()
    done, took = timed(lambda: launch.ferestre('suspend', SLUG))
    check(f'it is suspended {where}', done.returncode == 0, done.stderr)
    after = launch.memory()
    print(f'   measured: suspend {took:.0f} ms in all; in memory {before[0]} -> {after[0]} MB, '
          f'swap {before[1]} -> {after[1]} MB', flush=True)
    check(f'it stands still, minimised {where}', launch.stands_still() and launch.window()['min'])
    check(f'most of its memory is out of the way {where}', after[0] < before[0] / 3, (before, after))
    wait(lambda: not launch.holds('sleep') and not launch.holds('performance'), 'the holds go')
    check(f'nothing is held for it meanwhile {where}', True)
    listing = json.loads(launch.ferestre('--json', 'suspended').stdout)['suspended']
    check(f'it is listed {where}', [g['product_id'] for g in listing] == [PRODUCT], listing)
    again = launch.ferestre('run', SLUG)
    check(f'another start is refused and says what to do {where}',
          again.returncode == 4 and 'ferestre resume' in again.stderr, again.stderr)
    removed = launch.ferestre('uninstall', '-y', PRODUCT)
    check(f'nor can it be removed {where}', removed.returncode == 1 and 'is suspended' in removed.stderr,
          removed.stderr)

    time.sleep(1)
    beat = launch.beat()
    start = time.monotonic()
    resumed = launch.ferestre('resume', SLUG)
    wait(lambda: launch.beat() > beat, 'it counts again')
    print(f'   measured: {(time.monotonic() - start) * 1000:.0f} ms from `resume` until it counts again', flush=True)
    check(f'it goes on where it was {where}', resumed.returncode == 0 and launch.beat() < beat + 200, resumed.stderr)
    check(f'with its memory as it was {where}', launch.verify())
    window = wait(lambda: (w := launch.window()) and w['active'] and w, 'its window is in front')
    check(f'and its window in front {where}', not window['min'])
    wait(lambda: launch.holds('sleep') and launch.holds('performance'), 'the holds come back')
    check(f'and what was held for it is held again {where}', True)
    record = launch.record()
    check(f'the time away is known {where}', record['away'] >= 1 and record['suspended-at'] is None, record)
    return launch


def never_sees_that_it_is_minimised(check, session, binaries):
    launch = Launch(session, binaries, 'x11').like('restless').begin()
    for number in range(1, 6):
        done = launch.ferestre('suspend', SLUG)
        check(f'a game that brings its window back is suspended all the same ({number})',
              done.returncode == 0 and launch.stands_still() and launch.window()['min'], done.stderr)
        done = launch.ferestre('resume', SLUG)
        window = launch.window()
        check(f'and goes on in front ({number})', done.returncode == 0 and launch.runs() and window['active']
              and not window['min'], (done.stderr, window))
    check('it never saw that it was minimised', not (launch.out / 'saw-minimised').exists())
    os.kill(launch.pid, signal.SIGTERM)
    launch.process.wait(30)


def two_come_back_in_any_order(check, session, binaries):
    launch = Launch(session, binaries)
    launch.describe('other', 'LOCAL-OTHER', 'Other Game', 'local-other')
    launch.begin()
    started = session.root / 'games/other/out/pid'
    with open(session.root / 'other.log', 'wb') as out:
        other = subprocess.Popen([launch.cli, 'run', 'LOCAL-OTHER'], env=session.env, stdout=out, stderr=out,
                                 start_new_session=True)
    look = "tell(workspace.windowList().filter(w => w.normalWindow).map(w => [w.caption, w.minimized, w.active]))"

    def shown():
        return {name: (not hidden, active) for name, hidden, active in session.kwin(look)}
    wait(lambda: started.exists() and 'Other Game' in shown(), 'the other game')
    names = {SLUG: NAME, 'local-other': 'Other Game'}
    for first, second in ((SLUG, 'local-other'), ('local-other', SLUG)):
        for title in (first, second):
            done = launch.ferestre('suspend', title)
            assert done.returncode == 0, done.stderr
        check('two are suspended', sorted(launch.suspended()[0]) == sorted(names.values()))
        for title in (first, second):
            done = launch.ferestre('resume', title)
            check(f'{names[title]} is back with its window, suspended {"first" if title == first else "last"}',
                  done.returncode == 0 and shown()[names[title]] == (True, True), (done.stderr, shown()))
    for game, process in ((launch.pid, launch.process), (int(started.read_text()), other)):
        os.kill(game, signal.SIGTERM)
        process.wait(30)


def a_game_that_does_not_cope_is_told(check, session, binaries):
    launch = Launch(session, binaries).like('brittle').begin()
    (session.root / 'notified').write_text('')
    launch.put_aside()
    time.sleep(1)
    launch.ferestre('resume', SLUG)
    code = launch.process.wait(30)
    told = (session.root / 'notified').read_text()
    check('a game that ends as it goes on is told', code == 44 and 'ended just after it was resumed' in told,
          (code, told))
    launch = Launch(session, binaries).begin().put_aside()
    (session.root / 'notified').write_text('')
    launch.ferestre('end', SLUG)
    launch.process.wait(30)
    told = (session.root / 'notified').read_text()
    check('but not one that was asked to close', told == '', told)


def is_not_suspended_as_it_closes(check, session, binaries):
    """It would be killed in the middle of its save, once its time is up."""
    for suspended in (False, True):
        which = 'suspended' if suspended else 'running'
        launch = Launch(session, binaries).like('slow').begin()
        if suspended:
            launch.put_aside()
        asked = launch.ferestre('end', SLUG)
        assert asked.returncode == 0, asked.stderr
        time.sleep(1)
        done = launch.ferestre('suspend', SLUG)
        check(f'a {which} game that was asked to close is not suspended', done.returncode == 1
              and 'is closing' in done.stderr and launch.runs(), done.stderr)
        launch.process.wait(30)
        check(f'and saves ({which})', (launch.out / 'saved').exists() and launch.gone())


def is_always_told_to_end(check, session, binaries):
    """The signal reaches it, however soon after it went on."""
    for number in range(8):
        launch = Launch(session, binaries).begin().put_aside()
        launch.ferestre('end', SLUG)
        try:
            launch.process.wait(10)
        except subprocess.TimeoutExpired:
            pass
        assert launch.gone() and (launch.out / 'saved').exists(), f'number {number} was not told'
    check('a suspended game hears that it is to end, each time', True)


def wakes_though_ferestre_died(check, session, binaries, backend):
    """Killed between the freeze and what comes after it: the game stands
    there on the screen."""
    launch = Launch(session, binaries, backend).begin()
    events = launch.cgroup() / 'cgroup.events'
    for _ in range(20):
        asked = subprocess.Popen([launch.cli, 'suspend', SLUG], env=session.env, stderr=subprocess.DEVNULL)
        with open(events) as state:
            while asked.poll() is None and 'frozen 1' not in state.read():
                state.seek(0)
        asked.kill()
        asked.wait()
        if launch.stands_still() and not launch.window()['min']:
            break
        launch.ferestre('resume', SLUG)
        assert launch.runs()
    else:
        return print(f'not tried: no kill came right after the freeze ({backend})', flush=True)
    session.kwin('workspace.activeWindow = null; workspace.activeWindow = game(); tell(true)')
    check(f'a game that was left frozen on the screen wakes when it is clicked ({backend})', launch.runs())
    wait(lambda: launch.record()['suspended-at'] is None, 'its launch puts the record right')
    launch.put_aside()
    check(f'and can be suspended again ({backend})', launch.window()['min'])
    launch.ferestre('end', '--without-saving', SLUG)
    launch.process.wait(30)


def wakes_from_the_taskbar(check, launch):
    check('it is suspended again', launch.ferestre('suspend', SLUG).returncode == 0 and launch.stands_still())
    launch.session.kwin('const w = game(); workspace.activeWindow = w; tell(true)')
    start = time.monotonic()
    beat = launch.beat()
    wait(lambda: launch.beat() > beat, 'it counts')
    print(f'   measured: {(time.monotonic() - start) * 1000:.0f} ms after its window was activated', flush=True)
    check('choosing its window wakes it, without Ferestre', launch.runs())
    wait(lambda: launch.record()['suspended-at'] is None, 'its launch puts the record right')
    check('and it is not listed any more',
          json.loads(launch.ferestre('--json', 'suspended').stdout)['suspended'] == [])


def keeps_running_without_room(check, launch):
    done = launch.ferestre('suspend', SLUG, FERESTRE_SUSPEND_KEEP_FREE_MB=str(1 << 30))
    check('without enough memory it is not suspended, and says so',
          done.returncode == 1 and 'not enough memory' in done.stderr, done.stderr)
    wait(lambda: not launch.window()['min'], 'the window is back')
    check('it goes on instead, with its window', launch.runs() and launch.verify())


def refuses_with_a_stranger(check, launch):
    with launch.stranger():
        done = launch.ferestre('suspend', SLUG)
        check('a prefix that is not all in the scope is left alone',
              done.returncode == 1 and 'Another program' in done.stderr and launch.runs(), done.stderr)
        check('with its window where it was', not launch.window()['min'])


def closes_with_a_save(check, launch):
    launch.ferestre('suspend', SLUG)
    check('it is suspended before the stop', launch.stands_still())
    done, took = timed(lambda: launch.ferestre('end', SLUG))
    check('it is asked to close', done.returncode == 0, done.stderr)
    code = launch.process.wait(20)
    check('it wakes and saves before it goes', launch.gone() and (launch.out / 'saved').exists(), code)
    check('and nothing is left of the launch', launch.record() is None)


def ends_with_a_signal(check, session, binaries):
    """The window's Force Stop: SIGTERM to everything of the launch."""
    launch = Launch(session, binaries).begin().put_aside()
    os.killpg(launch.process.pid, signal.SIGTERM)
    launch.process.wait(30)
    check('a launch that is told to end wakes its game first', launch.gone() and (launch.out / 'saved').exists())


def outlives_its_launch(check, session, binaries):
    launch = Launch(session, binaries).begin()
    wait(lambda: (r := launch.record()) and r['cgroup'], 'the record names the scope')
    launch.ferestre('suspend', SLUG)
    launch.process.kill()
    launch.process.wait()
    check('a killed `ferestre run` leaves the game suspended', launch.stands_still() and not launch.gone())
    removed = launch.ferestre('uninstall', '-y', PRODUCT)
    check('and its files safe', removed.returncode == 1 and 'is suspended' in removed.stderr, removed.stderr)
    check('it can still be resumed', launch.ferestre('resume', SLUG).returncode == 0 and launch.runs())
    check('and suspended', launch.ferestre('suspend', SLUG).returncode == 0 and launch.stands_still())
    done, took = timed(lambda: launch.ferestre('end', '--without-saving', SLUG))
    check('and ended at once', done.returncode == 0 and launch.gone() and not (launch.out / 'saved').exists(),
          done.stderr)
    print(f'   measured: {took:.0f} ms', flush=True)
    check('after which there is no record of it', launch.record() is None)


def an_end_is_no_crash(check, session, binaries):
    launch = Launch(session, binaries).begin()
    wait(lambda: (r := launch.record()) and r['cgroup'], 'the record names the scope')
    launch.ferestre('suspend', SLUG)
    done = launch.ferestre('end', '--without-saving', SLUG)
    code = launch.process.wait(20)
    check('an end the player asked for is not a failure of the launch', done.returncode == 0 and code == 0, code)


def a_lost_game_is_told(check, session, binaries):
    launch = Launch(session, binaries).begin()
    wait(lambda: (r := launch.record()) and r['cgroup'], 'the record names the scope')
    launch.ferestre('suspend', SLUG)
    (launch.cgroup() / 'cgroup.kill').write_text('1')
    launch.process.wait(20)
    told = (session.root / 'notified').read_text()
    check('a game that something else ended is told', 'was ended while suspended' in told, told)


def goes_on_while_its_memory_moves(check, session, binaries):
    """Resumed as soon as it stands still. Whoever asked for the suspend must
    not be told that it is suspended."""
    launch = Launch(session, binaries).begin()
    early = 0
    for _ in range(12):
        asked = subprocess.Popen([launch.cli, 'suspend', SLUG], env=session.env, stderr=subprocess.PIPE, text=True)
        asked.stderr.readline()
        launch.ferestre('resume', SLUG)
        said = asked.stderr.read()
        asked.wait()
        if 'is lost at a restart' not in said:
            early += 1
            assert 'goes on' in said and asked.returncode == 0, said
        assert launch.suspended()[0] == [] and launch.runs(), said
    check('a game resumed while its memory moves is not said to be suspended', early > 0, early)
    print(f'   {early} of 12 were early enough', flush=True)
    return launch


def leaves_other_windows_alone(check, launch):
    """A program with a window that the game started, and that is in its scope."""
    window = "import gi; gi.require_version('Gtk', '4.0'); from gi.repository import GLib, Gtk\n" \
             "w = Gtk.Window(title='A browser'); w.present(); GLib.MainLoop().run()"
    other = subprocess.Popen(['python3', '-c', window], env=launch.session.env)
    try:
        (launch.cgroup() / 'cgroup.procs').write_text(str(other.pid))
        shown = "const w = workspace.windowList().filter(w => w.caption === 'A browser')[0]; tell(w ? w.minimized : null)"
        wait(lambda: launch.session.kwin(shown) is False, 'its window')
        done = launch.ferestre('suspend', SLUG)
        check('a game is not suspended with another program', done.returncode == 1
              and 'would stop with it' in done.stderr and launch.runs(), done.stderr)
        wait(lambda: launch.session.kwin(shown) is False and not launch.window()['min'], 'the windows are back')
        check('and both windows are where they were', True)
    finally:
        other.kill()
        other.wait()


def closes_when_the_desktop_asks(check, session, binaries, backend):
    """Close in the taskbar. KWin asks the window, which cannot answer."""
    launch = Launch(session, binaries, backend).like('patient').begin().put_aside()
    start = time.monotonic()
    session.kwin('game().closeWindow(); tell(true)')
    launch.process.wait(30)
    print(f'   measured: closed {time.monotonic() - start:.1f} s after it was asked to ({backend})', flush=True)
    check(f'a suspended game closes from the taskbar, with a save ({backend})',
          launch.gone() and (launch.out / 'saved').exists())


def lets_the_player_sign_out(check, session, binaries):
    launch = Launch(session, binaries).begin().put_aside()
    ask = ('gdbus', 'call', '--session', '--timeout', '50', '--dest', 'org.kde.KWin', '--object-path', '/Session',
           '--method', 'org.kde.KWin.Session.closeWaylandWindows')
    done, took = timed(lambda: session.call(*ask))
    print(f'   measured: KWin had closed all windows after {took / 1000:.1f} s', flush=True)
    check('a suspended game does not stop a sign-out', 'true' in done.stdout and took < 20000, (took, done))
    launch.process.wait(30)
    check('and saves', (launch.out / 'saved').exists())

    launch = Launch(session, binaries).begin().put_aside()
    session.call('systemctl', '--user', 'stop', 'graphical-session.target')
    _, took = timed(lambda: wait(launch.gone, 'it ends with the desktop', limit=100))
    print(f'   measured: gone {took / 1000:.1f} s after the session target was stopped', flush=True)
    check("its scope ends with the desktop session, and not after systemd's minute and a half", took < 8000, took)
    launch.process.wait(30)
    session.call('systemctl', '--user', 'start', 'graphical-session.target')


def is_lost_with_the_desktop(check, session, binaries):
    """Signing out where the login's systemd stays, and nothing else ends it."""
    for attended in (True, False):
        which = 'with its launch' if attended else 'without its launch'
        launch = Launch(session, binaries).begin().put_aside()
        group = launch.cgroup()
        if not attended:
            launch.process.kill()
            launch.process.wait()
        session.end_desktop()
        if attended:
            launch.process.wait(30)
            check('its launch ends it once the desktop has gone', launch.gone() and not group.exists())
        session.start_desktop()
        if not attended:
            done = launch.ferestre('resume', SLUG)
            check('a game from the last desktop is not said to go on', done.returncode == 1
                  and 'has ended since' in done.stderr, done.stderr)
            wait(lambda: not group.exists(), 'its scope goes')
            check('and what is left of it is ended', launch.gone())
        else:
            listed, said = launch.suspended()
            check('it is told in the next session', listed == [] and 'has ended since' in said, (listed, said))
        listed, said = launch.suspended()
        check(f'once, and it is not listed ({which})', listed == [] and said == '', (listed, said))


def outlives_its_script(check, session, binaries):
    launch = Launch(session, binaries).begin().put_aside()
    helper = int(Path(f'/proc/{launch.process.pid}/task/{launch.process.pid}/children').read_text().split()[0])
    assert 'game-session' in Path(f'/proc/{helper}/cmdline').read_text()
    (session.root / 'notified').write_text('')
    os.kill(helper, signal.SIGKILL)
    launch.process.wait(40)
    listed, said = launch.suspended()
    check('a launch that ends leaves its suspended game to be found', listed == [NAME] and not launch.gone(), said)
    told = (session.root / 'notified').read_text()
    check('and says so', 'is still suspended' in told and 'was ended while' not in told, told)
    check('it can be resumed', launch.ferestre('resume', SLUG).returncode == 0 and launch.runs())
    launch.put_aside()
    launch.session.kwin('workspace.activeWindow = game(); tell(true)')
    check('the taskbar wakes it as well', launch.runs())
    listed, said = launch.suspended()
    check('which is seen without its launch', (listed, said) == ([], '')
          and launch.record()['suspended-at'] is None, (listed, said))
    os.kill(launch.pid, signal.SIGTERM)
    wait(launch.gone, 'it closes')
    listed, said = launch.suspended()
    check('so that a save is not called a loss', said == '' and (launch.out / 'saved').exists(), said)

    # The same with nobody looking in between, which nobody can tell apart.
    launch = Launch(session, binaries).begin().put_aside()
    launch.process.kill()
    launch.process.wait()
    launch.session.kwin('workspace.activeWindow = game(); tell(true)')
    assert launch.runs()
    os.kill(launch.pid, signal.SIGTERM)
    wait(launch.gone, 'it closes')
    wait(lambda: not Path(launch.record()['cgroup']).exists(), 'its scope goes')
    listed, said = launch.suspended()
    check('nor said to have been ended', 'has ended since' in said and 'while suspended' not in said, said)


def ends_without_its_main_process(check, session, binaries):
    """What the kernel does without memory: it ends the biggest process, and
    Proton and Wine's server stay."""
    launch = Launch(session, binaries)
    mark = session.root / 'games/standin/wrapped'
    mark.touch()
    (session.root / 'notified').write_text('')
    launch.begin().put_aside()
    group = launch.cgroup()
    os.kill(launch.pid, signal.SIGKILL)
    launch.process.wait(40)
    mark.unlink()
    told = (session.root / 'notified').read_text()
    check('a game whose main process was killed is told to be lost', 'was ended while suspended' in told, told)
    check('and nothing of it is kept', not group.exists() and launch.record() is None)


def works_with_a_full_disk(check, session, binaries):
    """Nothing can be written to the state folder."""
    launch = Launch(session, binaries).begin().put_aside()
    folder = launch.home / '.local/state/ferestre/game-scopes'
    folder.chmod(0o500)
    try:
        done = launch.ferestre('resume', SLUG)
        check('a full disk does not stop a resume', done.returncode == 0 and launch.runs(), done.stderr)
        wait(lambda: not launch.window()['min'], 'its window')
        done = launch.ferestre('suspend', SLUG)
        check('a suspend that cannot be recorded is taken back', done.returncode == 1 and launch.runs(), done.stderr)
        wait(lambda: not launch.window()['min'], 'its window again')
        folder.chmod(0o700)
        launch.put_aside()
        folder.chmod(0o500)
        done = launch.ferestre('end', '--without-saving', SLUG)
        check('nor an end', done.returncode == 0 and launch.gone(), done.stderr)
    finally:
        folder.chmod(0o700)
    launch.process.wait(30)
    launch.suspended()


def is_found_without_its_record(check, session, binaries):
    launch = Launch(session, binaries).begin().put_aside()
    next((launch.home / '.local/state/ferestre/game-scopes').glob('*.json')).unlink()
    launch.session.kwin('workspace.activeWindow = game(); tell(true)')
    check('without its record, the taskbar still brings it back', launch.runs())
    os.kill(launch.pid, signal.SIGTERM)
    launch.process.wait(30)


def refuses_what_it_must(check, session, binaries):
    protected = session.root / 'games/standin/EasyAntiCheat'
    for what, words, env in (('with anti-cheat', 'anti-cheat', {}),
                             ('on another desktop', 'KDE Plasma', {'XDG_CURRENT_DESKTOP': 'GNOME'})):
        launch = Launch(session, binaries)
        if not env:
            protected.mkdir()
        launch.begin(**env)
        inside, outside = (Path(f'/proc/{pid}/cgroup').read_text() for pid in (launch.pid, launch.process.pid))
        check(f'a game {what} starts as always', inside == outside and launch.record()['cgroup'] is None, inside)
        done = launch.ferestre('suspend', SLUG)
        check(f'and is not suspended {what}, with the reason',
              done.returncode == 1 and words in done.stderr and launch.runs(), done.stderr)
        done = launch.ferestre('end', '--without-saving', SLUG)
        check(f'nor said to have ended {what}', done.returncode == 1 and 'has ended' not in done.stderr
              and 'only be asked' in done.stderr and launch.runs(), done.stderr)
        if not env:
            protected.rmdir()
        launch.ferestre('end', SLUG)
        launch.process.wait(30)


def says_when_little_memory_is_left(check, session, binaries):
    launch = Launch(session, binaries)
    launch.describe('other', 'LOCAL-OTHER', 'Other Game', 'local-other')
    launch.begin().put_aside()
    (session.root / 'notified').write_text('')
    log = session.root / 'other.log'
    with open(log, 'wb') as out:
        other = subprocess.Popen([launch.cli, 'run', 'LOCAL-OTHER'], stdout=out, stderr=out, start_new_session=True,
                                 env={**session.env, 'FERESTRE_SUSPEND_FREE_TO_PLAY_MB': str(1 << 30)})
    started = session.root / 'games/other/out/pid'
    wait(started.exists, 'the other game')
    text, told = log.read_text(), (session.root / 'notified').read_text()
    check('a game started from a terminal says that little memory is free, and why',
          'of memory is free for Other Game, with ' + NAME in text and 'of memory is free' in told, text)
    other.terminate()
    other.wait(30)
    launch.ferestre('end', '--without-saving', SLUG)
    launch.process.wait(30)


def stands_still_with_its_gamescope(check, session, binaries):
    """Ferestre's Gamescope has the game's window."""
    if not shutil.which('gamescope') or not list(Path('/dev/dri').glob('renderD*')):
        return print('not tried: a game in Gamescope, which needs a graphics card', flush=True)
    launch = Launch(session, binaries, 'x11').begin(FERESTRE_GAMESCOPE_RESOLUTION='640x480')
    said = (session.root / 'run.log').read_text(errors='replace').rsplit(':: scaling 640x480 fullscreen', 1)
    assert len(said) == 2, 'Gamescope did not start'

    def compositor():
        """The processes of the scope that are Gamescope's."""
        names = {pid: Path(f'/proc/{pid}/comm').read_text().strip()
                 for pid in (launch.cgroup() / 'cgroup.procs').read_text().split()}
        return [int(pid) for pid, name in names.items() if name.startswith('gamescope')]
    found = wait(compositor, "Gamescope is in the game's scope")
    owner = session.kwin('tell(game().pid)')
    check('Gamescope, which has the window, is in the scope of the game', owner in found, (owner, found))
    launch.put_aside()
    check('both stand still, minimised', launch.window()['min'])
    check('and go on', launch.ferestre('resume', SLUG).returncode == 0 and launch.runs() and launch.verify())
    wait(lambda: not launch.window()['min'], 'its window is back')
    launch.put_aside()
    done = launch.ferestre('end', SLUG)
    launch.process.wait(30)
    check('and it closes with a save, and Gamescope with it', done.returncode == 0 and launch.gone()
          and (launch.out / 'saved').exists() and not Path(f'/proc/{owner}').exists(), done.stderr)


def is_suspended_from_the_bar(check, session, binaries):
    """The bar's end of the socket by hand, and a real launch behind it."""
    from test_bar_launch import Overlay
    folder = session.run_dir / 'ferestre/bar'
    folder.mkdir(parents=True, mode=0o700)
    folder.parent.chmod(0o700)
    overlay = Overlay(folder / 'overlay.sock')
    launch = Launch(session, binaries, bar=True).begin()
    entry = overlay.accept()['launch']
    check('the bar may suspend it', entry['can_suspend'] and entry['away'] == 0, entry)
    overlay.send(type='registered', version=1)
    overlay.send(type='suspend', id=entry['id'])
    wait(lambda: launch.suspended()[0] == [NAME], 'it is suspended')
    check('Suspend in the bar suspends it', launch.stands_still() and launch.window()['min'])
    check('and ends its entry', overlay.read() is None)
    time.sleep(1.2)
    launch.ferestre('resume', SLUG)
    again = overlay.accept()['launch']
    check('it is in the bar again afterwards, without the time away', again['id'] == entry['id'] and again['away'] >= 1,
          again)
    launch.ferestre('end', SLUG)
    launch.process.wait(30)
    overlay.close()


def is_suspended_with_the_real_bar(check, session, binaries):
    """The bar's own window, and a click on its button."""
    overlay = binaries / 'ferestre-overlay'
    if not overlay.exists():
        return print('not tried: the real in-game bar, which is not built', flush=True)
    sys.path.insert(0, str(ROOT / 'tests/overlay'))
    from wayland_input import KWinInput
    events = session.root / 'overlay-events.log'
    script(session.root / 'bin/overlay', f"""#!/bin/sh
exec {overlay} "$@" >> {events} 2>> {session.root}/overlay.log
""")
    env = {'FERESTRE_OVERLAY': str(session.root / 'bin/overlay')}
    launch = Launch(session, binaries, 'x11', bar=True).begin(**env)

    def said():
        lines = events.read_text().splitlines() if events.exists() else []
        return [json.loads(line) for line in lines if line.startswith('{')]
    pointer = KWinInput(str(session.run_dir / 'suspend-test'))

    def press_suspend():
        """Open the bar and click on the button. Returns why the bar closed."""
        for _ in range(5):
            seen = len(said())

            def after(event):
                return next((e for e in said()[seen:] if e.get('event') == event), None)
            launch.ferestre('bar', 'toggle')
            try:
                opened = wait(lambda: after('opened'), 'the bar opens', limit=3)
                break
            except AssertionError:      # It does not know the game yet.
                pass
        time.sleep(.5)
        left, top, width, height = opened['suspend']
        pointer.absolute(left + width // 2, top + height // 2, None)
        time.sleep(.2)
        pointer.button(True)
        time.sleep(.08)
        pointer.button(False)
        try:
            return wait(lambda: after('closed'), 'the bar closes', limit=5)['reason']
        except AssertionError:
            import suspend_window
            suspend_window.screenshot(session, session.root / 'bar.png')
            raise
    for number in range(1, 4):
        why = press_suspend()
        check(f'Suspend in the bar is pressed ({number})', why == 'suspend', why)
        # The bar looks for the game's window for a while after it has closed.
        time.sleep(2)
        check(f'and the game stays suspended ({number})', launch.suspended()[0] == [NAME] and launch.stands_still()
              and launch.window()['min'], (session.root / 'run.log').read_text(errors='replace')[-500:])
        launch.ferestre('resume', SLUG)
        check(f'until it is resumed ({number})', launch.runs() and launch.window()['active'])
    with launch.stranger():
        (session.root / 'notified').write_text('')
        why = press_suspend()
        wait(lambda: 'Another program' in (session.root / 'notified').read_text(), 'the refusal')
        window = wait(lambda: (w := launch.window()) and w['active'] and w, 'the game has the focus again')
        check('a refusal from the bar is told, and the game is in front', why == 'suspend' and not window['min']
              and launch.runs(), (why, window))
    launch.ferestre('end', SLUG)
    launch.process.wait(30)


def is_off_until_turned_on(check, session, binaries):
    launch = Launch(session, binaries, settings='').begin(wait_for_scope=False)
    outside = Path(f'/proc/{launch.process.pid}/cgroup').read_text()
    inside = Path(f'/proc/{launch.pid}/cgroup').read_text()
    check('with the setting off the game starts as always', outside == inside and launch.record() is None, inside)
    done = launch.ferestre('suspend', SLUG)
    check('and cannot be suspended', done.returncode == 1 and 'off' in done.stderr, done.stderr)
    os.kill(launch.process.pid, signal.SIGTERM)
    launch.process.wait(20)


def inside(options):
    root, binaries = Path(options.inside), Path(options.binaries)
    session, check = None, Checks()
    try:
        # Tall enough to have the setting in view.
        session = Session(root, height=1100 if options.window else 720)
        if options.window:
            sys.path.insert(0, str(Path(__file__).parent))
            import suspend_window
            suspend_window.run(check, session, binaries, Path(options.window), Launch)
            print(f'all {check.count} checks passed', flush=True)
            return 0
        if options.back:
            sys.path.insert(0, str(Path(__file__).parent))
            import suspend_back
            suspend_back.run(check, session, binaries, Launch)
            print(f'all {check.count} checks passed', flush=True)
            return 0
        x11 = json.loads(wait(lambda: (root / 'x11').exists() and (root / 'x11').read_text(), 'Xwayland'))
        if options.only:
            session.env.update(x11)
            for name in options.only.split(','):
                test = globals()[name]
                backends = ('x11', 'wayland') if 'backend' in test.__code__.co_varnames[:4] else (None,)
                for backend in backends:
                    test(check, session, binaries, *([backend] if backend else []))
            print(f'all {check.count} checks passed', flush=True)
            return 0
        is_off_until_turned_on(check, session, binaries)
        for backend in ('x11', 'wayland'):
            if backend == 'x11':
                session.env.update(x11)
            launch = suspends_and_resumes(check, session, binaries, backend)
            if backend == 'x11':
                closes_with_a_save(check, launch)
        wakes_from_the_taskbar(check, launch)
        refuses_with_a_stranger(check, launch)
        keeps_running_without_room(check, launch)
        closes_with_a_save(check, launch)
        ends_with_a_signal(check, session, binaries)
        outlives_its_launch(check, session, binaries)
        an_end_is_no_crash(check, session, binaries)
        a_lost_game_is_told(check, session, binaries)
        is_not_suspended_as_it_closes(check, session, binaries)
        is_always_told_to_end(check, session, binaries)
        for backend in ('x11', 'wayland'):
            wakes_though_ferestre_died(check, session, binaries, backend)
        launch = goes_on_while_its_memory_moves(check, session, binaries)
        leaves_other_windows_alone(check, launch)
        closes_with_a_save(check, launch)
        outlives_its_script(check, session, binaries)
        ends_without_its_main_process(check, session, binaries)
        works_with_a_full_disk(check, session, binaries)
        is_found_without_its_record(check, session, binaries)
        refuses_what_it_must(check, session, binaries)
        never_sees_that_it_is_minimised(check, session, binaries)
        two_come_back_in_any_order(check, session, binaries)
        a_game_that_does_not_cope_is_told(check, session, binaries)
        says_when_little_memory_is_left(check, session, binaries)
        is_suspended_from_the_bar(check, session, binaries)
        is_suspended_with_the_real_bar(check, session, binaries)
        stands_still_with_its_gamescope(check, session, binaries)
        for backend in ('x11', 'wayland'):
            closes_when_the_desktop_asks(check, session, binaries, backend)
        lets_the_player_sign_out(check, session, binaries)
        is_lost_with_the_desktop(check, session, binaries)
        print(f'all {check.count} checks passed', flush=True)
        return 0
    except BaseException as error:
        if options.window:
            suspend_window.screenshot(session, Path(options.window) / 'failed.png')
        print(f'FAILED after {check.count} checks: {error!r}', flush=True)
        for log in ('run.log', 'manager.log'):
            if (root / log).exists():
                print(f'--- {log}', *(root / log).read_text(errors='replace').splitlines()[-25:], sep='\n', flush=True)
        if not isinstance(error, AssertionError):
            raise
        return 1
    finally:
        if session:
            session.close()


def main():
    if sys.argv[1:2] == ['--game']:
        return game(*sys.argv[2:])
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binaries', default='target/debug', help='where ferestre and ferestre-gui are')
    parser.add_argument('--window', metavar='DIR', help='test the window instead, with screenshots in DIR')
    parser.add_argument('--back', action='store_true', help='test instead when the window comes to the front after a '
                        'game')
    parser.add_argument('--only', metavar='NAME,...', help='only these tests, by the names of their functions: those '
                        'that take no launch')
    parser.add_argument('--keep', metavar='DIR', help='copy the logs there')
    parser.add_argument('--inside', help=argparse.SUPPRESS)
    options = parser.parse_args()
    return inside(options) if options.inside else outside(options)


if __name__ == '__main__':
    sys.exit(main())
