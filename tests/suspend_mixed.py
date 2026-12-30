"""What meets each other while a game is suspended or resumed: run by
suspend_session.py --mixed, in its private session.

A game that fills the screen, so that its picture is there meanwhile, is suspended and
resumed with its memory in each place that Settings has. In the middle of that its launch is
killed, stopped, or told to end the game, its picture crashes, the computer shuts down, or
something else happens. Whatever it is: the game runs, is suspended or has ended, once, and
nothing else is left of it: no picture on the screen or in a folder, no program, no file.

MIXED_ROUNDS: how often each is done, at another moment each time. MIXED_ONLY: only what has
this in its name. MIXED_PLACE: only 'disk', 'chosen' or 'ram'."""
import contextlib
import json
import os
from pathlib import Path
import random
import signal
import subprocess
import sys
import time

import suspend_session
from suspend_cover import DESKTOP, OTHER, OTHER_NAME, OTHER_SLUG, ROOT, paint

NAME, PRODUCT, SLUG, wait = (getattr(suspend_session, name) for name in ('NAME', 'PRODUCT', 'SLUG', 'wait'))
AGAIN = 'so it was started again'


def pids(test):
    found = []
    for folder in Path('/proc').iterdir():
        try:
            if folder.name.isdigit() and ') Z ' not in (folder / 'stat').read_text():
                if test((folder / 'cmdline').read_bytes().split(b'\0'), (folder / 'comm').read_text()):
                    found.append(int(folder.name))
        except OSError:
            pass
    return found


class Mixed:
    def __init__(self, check, session, binaries, Launch, backend):
        self.check, self.session, self.binaries = check, session, binaries
        self.launch = launch = Launch(session, binaries, backend)
        session.env.update(FERESTRE_OVERLAY=str(session.root / 'bin/overlay'), FERESTRE_COVER_PATIENCE_MS='8000')
        launch.env.update(FERESTRE_OVERLAY=session.env['FERESTRE_OVERLAY'])
        launch.describe('other', OTHER, OTHER_NAME, OTHER_SLUG)
        for name, colour in (('standin', 'blue'), ('other', 'red')):
            paint(session.root / f'{colour}.png', colour)
            (session.root / 'games' / name / 'paints').write_text(str(session.root / f'{colour}.png'))
        self.scopes = launch.home / '.local/state/ferestre/game-scopes'
        self.chosen = session.root / 'chosen'
        self.chosen.mkdir(exist_ok=True)

    # What is there.

    def records(self):
        found = []
        for file in self.scopes.glob('*.json'):
            try:
                found.append(json.loads(file.read_text()))
            except (OSError, ValueError):
                pass
        return found

    def record(self, product=PRODUCT):
        return next((it for it in self.records() if it['product-id'] == product), None)

    def pictures(self):
        return [file for folder in (self.scopes, self.session.run_dir, self.chosen)
                for file in folder.glob('*.picture*')]

    def games(self):
        return pids(lambda command, _: b'StandIn.exe' in command[0])

    def launches(self):
        # Not who keeps a game's memory for when that is killed: it is a fork, and called the same.
        return pids(lambda command, comm: command[1:2] == [b'run'] and command[0].endswith(b'ferestre')
                    and not comm.startswith(('gk', 'graphics-keeper')))

    def covers(self):
        return pids(lambda command, _: b'--cover' in command)

    def guards(self):
        return pids(lambda command, _: b'--shutdown-guard' in command)

    def keepers(self):
        return pids(lambda _, comm: comm.startswith('gk'))

    def is_frozen(self, record):
        try:
            return 'frozen 1' in (Path(record['cgroup']) / 'cgroup.events').read_text()
        except (OSError, TypeError):
            return False

    # What is done.

    def begin(self, folder='standin', product=PRODUCT, name=NAME):
        out = self.session.root / 'games' / folder / 'out'
        for left in ('pid', 'beat'):
            (out / left).unlink(missing_ok=True)
        log = open(self.session.root / 'run.log', 'ab')
        process = subprocess.Popen([self.launch.cli, 'run', product], env=self.session.env, stdin=subprocess.DEVNULL,
                                   stdout=log, stderr=log, start_new_session=True)
        wait(lambda: self.session.active() == name, f'{name} in front', limit=60)
        wait(lambda: (it := self.record(product)) and it['cgroup'], 'its record')
        time.sleep(.5)
        return process

    def do(self, what, slug=SLUG):
        return subprocess.Popen([self.launch.cli, *what.split(), slug], env=self.session.env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)

    def done(self, process, code=0):
        said = process.communicate(timeout=120)[1]
        assert code is None or process.returncode == code, said
        return said

    def told(self):
        file = self.session.root / 'notified'
        return file.read_text() if file.exists() else ''

    def state(self):
        """'none', 'runs' or 'suspended', if all that is there goes with that. Else what does not."""
        records, games, pictures = self.records(), self.games(), self.pictures()
        if self.covers():
            return ('a picture is shown', self.covers())
        if not records:
            rest = (games, pictures, self.launches(), self.keepers(), self.guards(),
                    [it.name for it in self.scopes.iterdir() if it.name != 'lock'],
                    # Whoever is killed may leave a script for KWin: some bytes, until the player signs out.
                    [it.name for it in self.session.run_dir.glob('ferestre-game-*') if it.suffix != '.js'])
            return ('something is left', rest) if any(rest) else 'none'
        if len(records) > 1 or not records[0]['cgroup']:
            return ('records', records)
        record = records[0]
        within = [int(pid) for file in Path(record['cgroup']).rglob('cgroup.procs') for pid in file.read_text().split()]
        if len(games) != 1 or games[0] not in within:
            return ('games', games, within)
        if self.is_frozen(record):
            is_right = (record['suspended-at'] and not record['moving'] and len(pictures) <= 1
                        and len(self.guards()) == 1)
            return 'suspended' if is_right else ('suspended', record, pictures, self.guards())
        beat = self.launch.beat()
        time.sleep(.3)
        is_right = (not record['suspended-at'] and not record['moving'] and not record['lost'] and not pictures
                    and not self.keepers() and not self.guards() and self.launch.beat() > beat)
        return 'runs' if is_right else ('runs', record, pictures, self.keepers(), self.guards())

    def settles(self, what, *wanted, limit=60):
        found = None

        def is_so():
            nonlocal found
            found = self.state()
            return found in wanted
        try:
            wait(is_so, what, limit=limit, step=.1)
        except AssertionError:
            raise AssertionError(f'{what}: {found}, not {wanted}') from None
        return found

    def stays(self, what, seconds=3):
        """Whether it is still suspended a while later, or has ended: 'suspended' or 'none'."""
        until = time.monotonic() + seconds
        while time.monotonic() < until and self.record():
            time.sleep(.1)
        return self.settles(what, 'suspended', 'none')

    def ends(self):
        if self.record():
            self.done(self.do('end --without-saving'), None)
        self.settles('it ends', 'none')
        (self.session.root / 'notified').unlink(missing_ok=True)

    def clears_up(self):
        """After one that failed."""
        for record in self.records():
            with contextlib.suppress(OSError, TypeError):
                (Path(record['cgroup']) / 'cgroup.kill').write_text('1')
        for pid in (*self.launches(), *self.covers(), *self.guards(), *self.keepers(), *self.games()):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        time.sleep(1)
        for file in (*self.scopes.glob('*.*'), *self.pictures(), *self.session.run_dir.glob('ferestre-game-*')):
            file.unlink(missing_ok=True)

    def signal(self, number):
        for pid in self.launches():
            os.kill(pid, number)

    # What goes on at the same time.

    def is_killed(self):
        self.signal(signal.SIGKILL)

    def is_stopped(self):
        self.signal(signal.SIGTERM)

    def is_ended(self):
        self.done(self.do('end --without-saving'), None)

    def loses_its_picture(self):
        for pid in self.covers():
            os.kill(pid, signal.SIGKILL)

    def loses_whoever_asked(self):
        self.asker.kill()

    def is_wanted_after_all(self):
        self.done(self.do('resume'), None)

    def shuts_down(self):
        self.logind.stdin.write('down true\n')
        self.logind.stdin.flush()

    def is_woken(self):
        self.session.kwin('const w = game(); if (w) { w.minimized = false; workspace.activeWindow = w; } tell(1)')


# What may be there afterwards: while it was suspended, and while it was resumed.
MEETS = {
    'is_killed': (('none', 'runs', 'suspended'), ('none', 'runs', 'suspended')),
    'is_stopped': (('none',), ('none',)),
    'is_ended': (('none',), ('none',)),
    'loses_its_picture': (('suspended',), ('runs',)),
    'loses_whoever_asked': (('runs', 'suspended'), ('runs', 'suspended')),
    'is_wanted_after_all': (('runs', 'suspended'), ('runs',)),
    'is_woken': (('runs', 'suspended'), ('runs',)),
    'shuts_down': (('none', 'suspended', 'runs'), ('none', 'runs')),
}


def meets(it, place, what, rounds, chance):
    """Do this in the middle of a suspend, and of a resume."""
    seen = {}
    for turn in range(rounds):
        for part, wanted in zip(('suspend', 'resume'), MEETS[what]):
            it.begin()
            if part == 'resume':
                it.done(it.do('suspend'))
                it.settles('it is suspended', 'suspended')
            (it.session.root / 'notified').unlink(missing_ok=True)
            before = it.games()
            it.asker = it.do(part)
            # A suspend waits for the picture first.
            pause = chance.uniform(0, 2.5 if part == 'suspend' else 1.2)
            time.sleep(pause)
            getattr(it, what)()
            said = it.asker.communicate(timeout=120)[1]
            where = f'{place}: {what} {pause:.2f} s into a {part}'
            if what == 'is_killed' and it.asker.returncode and not it.games():
                # Its memory was on its way just then, so the game has ended, and the player was told. What is
                # left of it goes when somebody looks. Not if the game is there: that would start a guard.
                assert 'has ended' in said or it.told(), (where, said)
                subprocess.run([it.launch.cli, 'suspended'], env=it.session.env, capture_output=True)
            if what == 'loses_whoever_asked':
                # As Ferestre's window looks once a second.
                subprocess.run([it.launch.cli, 'suspended'], env=it.session.env, capture_output=True)
                if (record := it.record()) and record['moving']:
                    it.done(it.do('resume'))
            try:
                came = it.settles(where, *wanted)
            except AssertionError as error:
                raise AssertionError(f'{error}\n{said}\n{it.told()}') from None
            if what == 'shuts_down' and came == 'suspended':
                # The guard has heard of it just now, or came up too late to hear of it.
                came = it.stays(where)
            now = [pid for pid in it.games() if pid not in before]
            is_new = bool(now)
            assert not is_new or part == 'resume' and AGAIN in it.told(), (where, 'started again', came, before, now, said,
                                                                           it.told())
            key = f'{part}: {came}' + (', started again' if is_new else '')
            seen[key] = seen.get(key, 0) + 1
            if came == 'suspended':
                it.done(it.do('resume'))
                assert it.settles(f'{where}, then resumed', 'runs') == 'runs'
            if came == 'runs' or came == 'suspended':
                it.launch.out = it.session.root / 'games/standin/out'
                assert it.launch.verify(), where
            it.ends()
    it.check(f'({place}) {what}, {rounds} times in a suspend and in a resume', True)
    print(f'   measured: {seen}', flush=True)


def is_short_of_memory(it, place):
    """The picture goes, the game stays suspended with its picture kept, and comes back later."""
    if place == 'ram':
        # All of it is there still.
        return
    it.begin()
    it.done(it.do('suspend'))
    it.settles('it is suspended', 'suspended')
    kept = it.pictures()
    most = Path(it.record()['cgroup']) / 'memory.max'
    most.write_text(str(100 << 20))
    said = it.done(it.do('resume'), None)
    assert 'free memory' in said, said
    it.settles('it stays suspended', 'suspended')
    assert it.pictures() == kept, (kept, it.pictures())
    most.write_text('max')
    it.done(it.do('resume'))
    it.settles('it goes on', 'runs')
    it.ends()
    it.check(f'({place}) short of memory it stays suspended without its picture in the way', True)


def is_stopped_as_it_starts_again(it, place):
    """Brought back from the taskbar with its memory damaged, and stopped before the new start:
    nobody but its launch can take the picture away."""
    if place != 'disk':
        return
    import suspend_lost
    met = 0
    # Also stop it just after exec, when the old signal handler is gone
    # but the replacement may not have had time to write its record.
    for turn in range(9):
        it.launch.process = it.begin()
        it.done(it.do('suspend'))
        it.settles('it is suspended', 'suspended')
        file = next(it.scopes.glob('*.json'))
        it.launch.files = lambda: suspend_lost.files(it.launch)
        suspend_lost.damage(it.launch)
        it.is_woken()
        until = time.monotonic() + 40
        while os.path.exists(file):
            assert time.monotonic() < until, 'its record stays'
        run = it.launch.process
        environment = Path(f'/proc/{run.pid}/environ')
        if turn == 8:
            while b'FERESTRE_STARTED_AGAIN' not in environment.read_bytes():
                assert time.monotonic() < until, 'the launch did not replace itself'
        run.send_signal(signal.SIGSTOP)
        time.sleep(.05)
        is_old = b'FERESTRE_STARTED_AGAIN' not in environment.read_bytes()
        was_shown = bool(it.covers())
        run.terminate()
        run.send_signal(signal.SIGCONT)
        run.wait(30)
        if turn == 8:
            it.check(f'({place}) stopped the replacement with its picture up', not is_old and was_shown)
        met += is_old and was_shown
        it.settles(f'stopped before the new start ({is_old}, {was_shown})', 'none', limit=20)
    it.check(f'({place}) the picture goes if the player stops the new start', met >= 2, met)
    print(f'   measured: {met} of 8 came before it, with a picture', flush=True)


def goes_from_one_to_the_other_and_back(it, place):
    """And the other one's launch dies while the first comes back."""
    it.begin()
    it.done(it.do('suspend'))
    it.begin('other', OTHER, OTHER_NAME)
    for turn in range(2):
        it.done(it.do('suspend', OTHER_SLUG))
        it.done(it.do('resume'))
        wait(lambda: it.session.active() == NAME, 'the first')
        it.done(it.do('suspend'))
        it.done(it.do('resume', OTHER_SLUG))
        wait(lambda: it.session.active() == OTHER_NAME, 'the other')
    it.done(it.do('suspend', OTHER_SLUG))
    first = it.do('resume')
    time.sleep(.2)
    os.kill(it.record(OTHER)['run'], signal.SIGKILL)
    it.done(first)
    wait(lambda: it.session.active() == NAME and not it.covers(), 'the first, without a picture')
    it.done(it.do('end --without-saving', OTHER_SLUG), None)
    wait(lambda: not it.record(OTHER), 'the other ends')
    it.settles('only the first is there', 'runs')
    it.ends()
    it.check(f'({place}) from one to the other and back, twice', True)


def run(check, session, binaries, Launch):
    x11 = json.loads(wait(lambda: (session.root / 'x11').exists() and (session.root / 'x11').read_text(), 'Xwayland'))
    session.env.update(x11)
    suspend_session.script(session.root / 'bin/overlay', f"""#!/bin/sh
export LIBGL_ALWAYS_SOFTWARE=1 GSK_RENDERER=cairo GTK_A11Y=none
exec {binaries}/ferestre-overlay "$@"
""")
    session.start('desktop-window', [sys.executable, '-c', DESKTOP, str(session.root / 'typed')],
                  env={'GDK_BACKEND': 'wayland'})
    wait(lambda: session.active() == 'Desktop', 'the desktop')
    rounds, only = int(os.environ.get('MIXED_ROUNDS', 2)), os.environ.get('MIXED_ONLY', '')
    chance = random.Random(int(os.environ.get('MIXED_SEED', 20)))
    it = Mixed(check, session, binaries, Launch, 'wayland')
    # Who shuts down is a stand-in, on a bus of its own.
    address = f"unix:path={session.run_dir / 'system-bus'}"
    session.start('system-bus', ['dbus-daemon', '--session', '--nofork', f'--address={address}'])
    wait((session.run_dir / 'system-bus').exists, 'the bus')
    session.env['DBUS_SYSTEM_BUS_ADDRESS'] = address
    it.logind = subprocess.Popen([sys.executable, ROOT / 'tests/fake_session_end.py', 'nobody'], env=session.env,
                                 text=True, stdin=subprocess.PIPE, stdout=open(session.root / 'logind.log', 'w'))
    failed = []
    try:
        for place in ('disk', str(it.chosen), 'ram'):
            if os.environ.get('MIXED_PLACE', Path(place).name) != Path(place).name:
                continue
            done = it.launch.ferestre('suspend-to', place)
            assert done.returncode == 0, done.stderr
            place = Path(place).name
            tests = [(test.__name__, test, ()) for test in (
                goes_from_one_to_the_other_and_back, is_short_of_memory,
                is_stopped_as_it_starts_again)]
            tests += [(what, meets, (what, rounds, chance)) for what in MEETS]
            for name, test, more in tests:
                if only not in name:
                    continue
                try:
                    test(it, place, *more)
                except AssertionError as error:
                    # The others have their own to say.
                    print(f'FAILED: ({place}) {name}: {error}', flush=True)
                    failed.append(f'{name} ({place})')
                    it.clears_up()
        assert not failed, ', '.join(failed)
    finally:
        it.logind.kill()
