#!/usr/bin/env python3
"""The warning before a shutdown, on a real desktop in a container of its own.

    python3 tests/shutdown_desktop.py begin [2] # stand-in games, all suspended
    python3 tests/shutdown_desktop.py command resume|end|suspend local-standin
    python3 tests/shutdown_desktop.py press Cancel | "Resume Tiny Farm" | ...
    python3 tests/shutdown_desktop.py show      # what the games, the guard and logind's locks do

Run it as the user of a desktop session whose computer may shut down: a
container with systemd of its own. docs/TESTING.md has the commands. It refuses
to run anywhere else. The games are those of tests/suspend_session.py, with
made-up names, and suspended by the real `ferestre suspend`.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tests'))
from suspend_session import Launch, wait  # noqa: E402

BINARIES = Path(os.environ.get('FERESTRE_BINARIES', ROOT / 'target/debug'))
GAMES = {'standin': ('LOCAL-STANDIN', 'Tiny Farm', 'local-standin'),
         'racer': ('LOCAL-RACER', 'Made-up Racer', 'local-racer'),
         'castle': ('LOCAL-CASTLE', 'Paper Castle', 'local-castle')}


class Desktop:
    """As much of suspend_session's session as a launch needs."""

    def __init__(self):
        self.root = Path.home() / 'shutdown-test'
        self.root.mkdir(exist_ok=True)
        path = f"{self.root / 'bin'}:/usr/local/bin:/usr/bin:/bin"
        self.env = {**os.environ, 'PATH': path, 'HOME': str(Path.home())}

    def call(self, *command, env=None):
        return subprocess.run([str(c) for c in command], env={**self.env, **(env or {})}, capture_output=True,
                              text=True, timeout=60)


def launch():
    # One window of each kind: Plasma asks only Wayland's to close. This goes between quotes.
    made = Launch(Desktop(), BINARIES, backend="wayland' if 'racer' not in folder else 'x11")
    made.home = Path.home()
    # The real ones, for the guard's locks are what is tested here.
    for env in (made.env, made.session.env):
        env.pop('DBUS_SYSTEM_BUS_ADDRESS')
    (made.session.root / 'bin/systemd-inhibit').unlink()
    (made.session.root / 'bin/gdbus').unlink()
    return made


def stand_in(number, name):
    """Where no game can be suspended yet: a frozen program with the record of one."""
    ident = f'{number:016x}'
    unit = f'ferestre-game-{ident}.scope'
    subprocess.Popen(['systemd-run', '--user', '--scope', '--quiet', f'--unit={unit}', 'sleep', '100000'],
                     start_new_session=True, stderr=subprocess.DEVNULL)

    def path():
        shown = subprocess.run(['systemctl', '--user', 'show', '--property=ControlGroup', '--value', unit],
                               capture_output=True, text=True).stdout.strip()
        return shown and '/sys/fs/cgroup' + shown
    group = Path(wait(path, unit))
    # A real one cannot go on without its desktop either.
    desktop = int(subprocess.run(['pgrep', '-o', '-x', 'gnome-shell|sway'], capture_output=True, text=True).stdout)
    started = int(Path(f'/proc/{desktop}/stat').read_text().rsplit(')', 1)[1].split()[19])
    folder = Path.home() / '.local/state/ferestre/game-scopes'
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f'{ident}.json').write_text(json.dumps({
        'id': ident, 'product-id': f'LOCAL-{number}', 'name': name, 'prefix': '/nowhere', 'run': 1, 'run-started': 1,
        'boot': Path('/proc/sys/kernel/random/boot_id').read_text().strip(), 'cgroup': str(group),
        'desktop': {'pid': desktop, 'started': started},
        'suspended-at': int(time.time()), 'graphics': {'stays': {'bytes': 0, 'why': 'a test'}}}))
    (group / 'cgroup.freeze').write_text('1')


def begin(count=2):
    games = list(GAMES.items())[:int(count)]
    if os.environ.get('XDG_CURRENT_DESKTOP') != 'KDE':
        for number, (_, (_, name, _)) in enumerate(games, 1):
            stand_in(number, name)
        subprocess.run(['systemd-run', '--user', '--quiet', '--collect', str(BINARIES / 'ferestre'), 'shutdown-guard'],
                       check=True)
        time.sleep(3)
        return show()
    session = Desktop()
    if not (session.root / 'home').exists():
        (session.root / 'home').symlink_to(Path.home())
    made = launch()
    for folder, (product, name, slug) in games:
        made.describe(folder, product, name, slug)
        out = made.session.root / 'games' / folder / 'out'
        (out / 'beat').unlink(missing_ok=True)
        # As from the desktop's menu: apart from this process.
        subprocess.run(['systemd-run', '--user', '--quiet', '--collect', '--property=ExitType=cgroup',
                        *(f'--setenv={k}={v}' for k, v in {**made.env, 'PATH': made.session.env['PATH']}.items()),
                        str(made.cli), 'run', product], check=True)
        wait(lambda: (out / 'beat').exists() and int((out / 'beat').read_text() or 0) > 5, f'{name} runs', 40)
        time.sleep(1)
        done = made.ferestre('suspend', slug)
        assert done.returncode == 0, done.stderr
    show()


def command(*words):
    """`ferestre` with these words, in the made-up player's home."""
    done = launch().ferestre(*words)
    print(done.returncode, done.stdout, done.stderr)


def show():
    beats = {}
    for turn in range(2):
        for folder, (_, name, _) in GAMES.items():
            file = Path.home() / f'shutdown-test/games/{folder}/out/beat'
            if file.exists():
                beats.setdefault(name, []).append(file.read_text())
        time.sleep(.5)
    print('runs:', [name for name, (a, b) in beats.items() if a != b])
    records = (Path.home() / '.local/state/ferestre/game-scopes').glob('*.json')
    print('launches:', sorted((r['name'], bool(r.get('suspended-at'))) for r in (json.loads(f.read_text()) for f in records)))
    guards = subprocess.run(['pgrep', '-f', '--', '--shutdown-guard'], capture_output=True, text=True).stdout.split()
    print('guards:', len(guards))
    locks = subprocess.run(['systemd-inhibit', '--list', '--no-pager', '--json=short'], capture_output=True, text=True)
    for lock in json.loads(locks.stdout or '[]'):
        if lock['who'] == 'Ferestre':
            print('lock:', lock['mode'], lock['what'], '-', lock['why'])


def press(name):
    """A button of the guard's window."""
    import gi
    gi.require_version('Atspi', '2.0')
    from gi.repository import Atspi
    Atspi.init()

    def find(node):
        try:
            if node.get_name() == name and node.get_role_name() in ('button', 'push button'):
                return node
            kids = [node.get_child_at_index(i) for i in range(node.get_child_count())]
        except Exception:
            return None
        return next((found for kid in kids if kid and (found := find(kid))), None)
    button = wait(lambda: find(Atspi.get_desktop(0)), f'a button {name}', 10, .2)
    assert button.get_action_iface().do_action(0)


if __name__ == '__main__':
    if not (Path('/.dockerenv').exists() and Path('/proc/1/comm').read_text().strip() == 'systemd'):
        sys.exit('only in a container with a systemd of its own: see docs/TESTING.md')
    {'begin': begin, 'command': command, 'show': show, 'press': press}[sys.argv[1]](*sys.argv[2:])
