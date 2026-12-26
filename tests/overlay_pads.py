#!/usr/bin/env python3
"""The in-game bar has the controller and the game does not, whatever Wine runs
the game.

The login's real bar, real SDL 2 and virtual GAMEPADS, never a keyboard or a
mouse. The game is a Windows program that prints what it sees of them
(tests/overlay/pads.c), under the Wine or Proton that --wine names. Without one
it is a picture. Either way a plain reader of the pads' event devices stands for
every other program.

    overlay_pads.py --overlay BIN --out DIR [--wine .../bin/wine64 --program pads.exe]
        [--suppresses] [--session x11|kwin|sway|gnome] [CHECK...]

--suppresses is for a runtime with `input.bar-suppress`: there the bar has to
leave the pads alone. It makes device nodes and shows the pads to the machine,
so it runs only in a container, as docs/TESTING.md says. Prints one line per
check and the times it took, and exits with 1 if any failed.
"""
import argparse
import ctypes
import fcntl
import glob
import json
import os
from pathlib import Path
import select
import signal
import struct
import subprocess
import sys
import threading
import time
import traceback

import overlay_session as base
from bar_pads import Pad
from overlay_checks import FakeLaunch, Tree, soon
from overlay_session import rest, until
from overlay_widgets import HERE, PADS, Bar

NAME = 'Microsoft X-Box 360 pad'
WIDGETS = ['session', 'games', 'audio', 'performance', 'achievements', 'friends', 'discord']
# For a change to get through to the game.
SETTLE = .3
EVIOCGRAB = 0x40044590
AT_REST = dict(a=0, b=0, x=0, y=0, lb=0, rb=0, view=0, menu=0, guide=0, left=0, right=0,
               lx=0, ly=0, rx=0, ry=0, lt=0, rt=0, across=0, along=0)
now = time.monotonic


class SwappedPad(Pad):
    """As the kernel's driver for all HID pads has some, such as Hori's for the
    PlayStation 4: the right stick on Z and RZ, and the triggers on RX and RY."""

    MOVES = dict(lx=0, ly=1, rx=2, ry=5, lt=3, rt=4, across=16, along=17)
    STICKS, TRIGGERS = (0, 1, 2, 5), (3, 4)

    def axis(self, code, high):
        return (0, -1, 1, 0, 0) if code >= 16 else (128 if code in self.STICKS else 0, 0, 255, 0, 0)

    def value(self, name, held):
        code = self.MOVES[name]
        return int(held if code >= 16 else 128 + held * 127 if code in self.STICKS else held * 255)


class HidPad(Pad):
    """A pad that has a hidraw device too. Its reports are those of an Xbox pad
    over Bluetooth."""

    # The sticks, the triggers, the D-pad and the buttons.
    DESCRIPTOR = bytes.fromhex('''
        05010905a1018501 0930093109320935150027ffff0000751095048102
        050209c526ff0395018102 09c48102
        050109391501250835 00463b01651475048142 3500450065008103
        05091901290f150025017501950f8102 9501810375088103c0''')

    def __init__(self, vendor, product, name, bus=3):
        self.held = dict(AT_REST)
        self.fd = os.open('/dev/uhid', os.O_RDWR | os.O_NONBLOCK)
        unique = f'ferestre-test-{time.monotonic_ns()}'
        os.write(self.fd, struct.pack('<I128s64s64sHHIIII', 11, name.encode(), b'', unique.encode(),
                                      len(self.DESCRIPTOR), bus, vendor, product, 0x110, 0) + self.DESCRIPTOR)
        device = until('the pad', lambda: next(
            (Path(path).parent for path in glob.glob('/sys/class/hidraw/hidraw*/device/uevent')
             if unique in Path(path).read_text()), None))
        event = until('its event device', lambda: next(device.glob('input/input*/event*/dev'), None))
        self.nodes = []
        for path, folder in (event, '/dev/input'), (next(device.glob('hidraw/hidraw*/dev')), '/dev'):
            node = Path(folder) / path.parent.name
            node.parent.mkdir(exist_ok=True)
            node.unlink(missing_ok=True)
            os.mknod(node, 0o020666, os.makedev(*map(int, path.read_text().split(':'))))
            os.chmod(node, 0o666)
            self.nodes.append(node)
        self.node, self.hidraw = self.nodes

    def set(self, **held):
        self.held.update(held)
        h = self.held
        stick = [int(32768 + h[name] * 32767) for name in ('lx', 'ly', 'rx', 'ry')]
        hat = {(0, -1): 1, (1, 0): 3, (0, 1): 5, (-1, 0): 7}.get((h['across'], h['along']), 0)
        buttons = ('a', 'b', None, 'x', 'y', None, 'lb', 'rb', None, None, 'view', 'menu', 'guide', 'left', 'right')
        bits = sum(1 << i for i, name in enumerate(buttons) if name and h[name])
        report = struct.pack('<B6HBHB', 1, *stick, int(h['lt'] * 1023), int(h['rt'] * 1023), hat, bits, 0)
        os.write(self.fd, struct.pack('<IH', 12, len(report)) + report)

    def unplug(self):
        os.write(self.fd, struct.pack('<I', 1))
        os.close(self.fd)
        for node in self.nodes:
            node.unlink()


class Seen:
    """What the game and other programs get of the pads. Each interface has a
    name, and says what it shows whenever that is something else."""

    def __init__(self):
        self.lines, self.state, self.rest = [], {}, {}

    def put(self, name, state):
        self.lines.append((now(), name, state))
        self.state[name] = state

    def learn(self):
        """Nobody touches the pads now."""
        self.rest = dict(self.state)

    def there(self):
        return {name for name, state in self.state.items() if state != 'none'}

    def held(self):
        """The interfaces that show something held."""
        return {name for name in self.there() if self.state[name] != self.rest.get(name)}

    def since(self, start, but=()):
        return [line for line in self.lines if line[0] > start and line[1] not in but]


class Reader:
    """A program that reads an event device."""

    def __init__(self, seen, pad):
        self.seen, self.name = seen, f'evdev {pad.node.name}'
        self.fd = os.open(pad.node, os.O_RDONLY | os.O_NONBLOCK)
        self.held = {}
        seen.put(self.name, '{}')
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        while True:
            select.select([self.fd], [], [])
            try:
                data = os.read(self.fd, 24 * 64)
            except OSError:
                return self.seen.put(self.name, 'none')
            for at in range(0, len(data), 24):
                kind, code, value = struct.unpack_from('<HHi', data, at + 16)
                if kind in (1, 3):
                    self.held[code] = value
            self.seen.put(self.name, str({code: value for code, value in sorted(self.held.items()) if value}))


def hang(thread):
    """Stops one thread of a program. Returns what lets it go on."""
    libc = ctypes.CDLL(None, use_errno=True)
    libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]

    def trace(request):
        if libc.ptrace(request, thread, None, None) == -1:
            raise OSError(ctypes.get_errno(), f'ptrace {request:#x}')
    seize, interrupt, detach = 0x4206, 0x4207, 17
    trace(seize)
    trace(interrupt)
    return lambda: trace(detach)


class Run:
    def __init__(self, args, session, runtime):
        self.args, self.session, self.runtime = args, session, runtime
        self.checks, self.times, self.pads = [], {}, []
        self.seen = Seen()
        session.start()
        os.environ['XAUTHORITY'] = session.env.get('XAUTHORITY', '')
        if args.session == 'x11':
            self.name_the_size()
        self.env = dict(session.env, SDL_JOYSTICK_DISABLE_UDEV='1', XDG_STATE_HOME=str(runtime / 'state'),
                        XDG_CONFIG_HOME=str(runtime / 'config'), XDG_CACHE_HOME=str(runtime / 'cache'),
                        SDL_GAMECONTROLLER_ALLOW_STEAM_VIRTUAL_GAMEPAD='1',
                        FERESTRE_CHAT=str(HERE / 'fake_chat.py'), FERESTRE_TEST_CHAT=str(runtime / 'chat'),
                        FERESTRE_TEST_CHAT_WINDOW=args.session)
        (runtime / 'chat').mkdir()
        os.mkfifo(runtime / 'chat/say')
        for folder in reversed((runtime / 'ferestre/bar', runtime / 'ferestre')):
            folder.mkdir(mode=0o700, exist_ok=True)
        if args.wine:
            env = dict(self.env, WINEPREFIX=str(runtime / 'prefix'), WINEDEBUG='-all')
            subprocess.run([args.wine, 'wineboot', '-i'], env=env, stdin=subprocess.DEVNULL, stdout=session.log,
                           stderr=session.log, timeout=400)
        self.layout = runtime / 'state/ferestre/bar.json'
        self.layout.parent.mkdir(parents=True)
        self.bar, self.tree, self.game, self.told = None, Tree(), None, 0
        self.shown, self.launches = 0, 0
        # XInput, DirectInput, raw input, and the reader of the event device.
        self.interfaces = 4 if args.wine else 1

    def name_the_size(self):
        """Newer versions of Xvfb say that every screen has 1280x1024."""
        width, height = self.session.size
        subprocess.run(['xrandr', '--setmonitor', 'TEST', f'{width}/{width}x{height}/{height}+0+0', 'screen'],
                       env=self.session.env, check=True)
        rest(.5)

    # The bar and the game.

    def start_bar(self, open_=(), pinned=()):
        if self.bar:
            self.note('the bar ends')
            if self.bar.child.poll() is None:
                self.bar.child.send_signal(signal.SIGTERM)
                self.bar.child.wait(10)
            self.told = 0
        size = '{}x{}'.format(*self.session.size)
        self.layout.write_text(json.dumps({'screens': {size: {
            # The saved name of Discord is an older one.
            'open': ['chat' if name == 'discord' else name for name in open_], 'places': {}, 'current': None}}, 'pinned': list(pinned)}))
        self.bar = Bar([str(self.args.overlay)], self.env, self.session, stdin=subprocess.DEVNULL)

    def start_game(self, **env):
        """A launch, and its game in front."""
        self.launches += 1
        self.launch = FakeLaunch(self, self.launches, (PADS,) if self.args.suppresses else ())
        env['FERESTRE_BAR_DIR'] = str(self.launch.dir)
        if self.args.wine:
            env = dict(self.env, WINEPREFIX=str(self.runtime / 'prefix'), WINEDEBUG='-all', **env)
            self.game = subprocess.Popen([self.args.wine, str(self.args.program)], env=env, text=True,
                                         stdout=subprocess.PIPE, stderr=self.session.log, stdin=subprocess.DEVNULL,
                                         start_new_session=True)
            self.session.children.append(self.game)
            threading.Thread(target=self.read_game, args=[self.game], daemon=True).start()
        else:
            width, height = self.session.size
            self.game = self.session.spawn([sys.executable, str(HERE / 'scene.py'), 'light', f'0,0,{width},{height}',
                                            str(self.runtime / 'scene.log')], **env)
        until('the game in front', self.is_in_front, 60)
        rest(1)

    def end_game(self):
        self.launch.end()
        os.killpg(self.game.pid, signal.SIGKILL)
        if self.args.wine:
            env = dict(self.env, WINEPREFIX=str(self.runtime / 'prefix'))
            for how in '-k', '-w':
                subprocess.run([Path(self.args.wine).with_name('wineserver'), how], env=env, timeout=30)
        self.game.wait()
        rest(.5)
        self.seen.state = {name: state for name, state in self.seen.state.items() if name.startswith('evdev')}

    def read_game(self, game):
        for line in game.stdout:
            name, _, state = line.strip().partition(' ')
            self.seen.put(name, state)

    def is_in_front(self):
        from Xlib import X, display, error
        d = display.Display(self.env['DISPLAY'])
        try:
            active = d.screen().root.get_full_property(d.intern_atom('_NET_ACTIVE_WINDOW'), X.AnyPropertyType)
            name = active and active.value[0] and d.create_resource_object('window', active.value[0]).get_wm_name()
            return name in ('Pad game', 'Test game')
        except error.XError:
            return False
        finally:
            d.close()

    def plug(self, make):
        """A pad, once the game shows it too."""
        before = self.seen.there()
        pad = make()
        self.pads.append(pad)
        Reader(self.seen, pad)
        end = now() + 30 * base.SLOW
        while len(self.seen.there() - before) < self.interfaces and now() < end:
            # An interface may show a pad only once something is pressed, and
            # may not have been there for the first press.
            for lx in .6, 0:
                pad.set(lx=lx, a=lx > 0)
                rest(.15)
        rest(SETTLE)
        self.recognize()
        return pad

    def recognize(self):
        """Which interfaces show which pad. Wine can give a pad another number
        when one comes or goes."""
        self.seen.learn()
        for pad in self.pads:
            pad.set(lx=1)
            rest(SETTLE)
            pad.names = self.seen.held()
            pad.set(lx=0)
            rest(SETTLE)
        names = [pad.names for pad in self.pads]
        self.check('the game sees every pad', all(len(own) == self.interfaces for own in names)
                   and len(set().union(*names)) == self.interfaces * len(names), names)

    # What is done, and what comes of it.

    def check(self, name, good, detail=''):
        self.checks.append({'check': name, 'ok': bool(good), 'detail': str(detail)})
        line = f'{"ok  " if good else "FAIL"} {name}{"" if good else f": {detail}"}'
        print(line, flush=True)
        self.note(line)
        return good

    def note(self, line):
        """For whoever looks into a failure."""
        with (self.args.out / 'journal').open('a') as journal:
            for told in self.bar.journal[self.told:] if self.bar else ():
                journal.write(told + '\n')
            journal.write(f'{now():.3f} test: {line}\n')
        self.told = len(self.bar.journal) if self.bar else 0
        with (self.args.out / 'seen').open('a') as seen:
            while self.seen.lines[self.shown:]:
                at, name, state = self.seen.lines[self.shown]
                seen.write(f'{at:.3f} {name}: {state}\n')
                self.shown += 1

    def took(self, what, start, end):
        self.times.setdefault(what, []).append(round((end - start) * 1000, 1))

    def but(self):
        """Our Wine keeps the pads only from its own programs."""
        return [name for name in self.seen.state if name.startswith('evdev')] if self.args.suppresses else []

    def held(self):
        return self.seen.held() - set(self.but())

    def silent(self, what, start):
        lines = self.seen.since(start, self.but())
        if self.args.suppresses:
            # That Wine goes on with reports of a pad at rest.
            lines = [line for line in lines if line[2] not in self.seen.rest.values()]
        return self.check(what, not lines, f'{len(lines)} changes, first {lines[:4]}')

    def let_go(self, pad):
        pad.set(**AT_REST)

    def tap(self, pad, **held):
        pad.set(**held)
        rest(.09)
        pad.set(**dict.fromkeys(held, 0))
        rest(.12)

    def where(self):
        """The part of the bar that the pad is in."""
        path = self.runtime / 'chat/heard'
        told = [line for line in path.read_text().splitlines() if '"focus"' in line] if path.exists() else []
        return 'discord' if told and json.loads(told[-1])['on'] else (self.tree.where()[0] or '').lower()

    def said(self, kind, start):
        """When the bar said this, since then."""
        lines = [line for line in self.bar.journal if f'"event":"{kind}"' in line and float(line.split()[0]) >= start]
        return float(lines[0].split()[0]) if lines else None

    def open(self, pad, **held):
        """With the Xbox button, which is let go again, or with these."""
        self.bar.said().clear()
        pad.set(**{'guide': 1, **held})
        self.bar.wait('opened')
        rest(SETTLE)
        pad.set(guide=0)
        rest(.1)

    def back(self, what, start):
        """How long it takes until all that shows the pad shows a stick that
        moves all the time."""
        names = self.pads[0].names - set(self.but())
        until(what, lambda: names <= {line[1] for line in self.seen.since(start)}, 8)
        first = {}
        for at, name, _ in self.seen.since(start):
            first.setdefault(name, at)
        end = max(first[name] for name in names)
        self.took(what, start, end)
        return end - start

    def arrives(self, what, pad):
        """All of the pad works in the game, and nothing stays held."""
        wrong = {}
        for held in dict(b=1), dict(rt=1), dict(across=-1), dict(lx=1), dict(ry=-1):
            pad.set(**held)
            rest(SETTLE)
            missing = pad.names - self.seen.held()
            pad.set(**dict.fromkeys(held, 0))
            rest(SETTLE)
            if missing:
                wrong[f'{held} is missing'] = missing
            if self.seen.held():
                wrong[f'{held} is stuck'] = {name: self.seen.state[name] for name in self.seen.held()}
        return self.check(what, not wrong, wrong)


class Wiggle:
    """Moves a stick all the time. It never comes to rest."""

    def __init__(self, pad, **more):
        self.pad, self.on = pad, True
        pad.set(lx=1, **more)
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    def run(self):
        for step in range(1 << 30):
            if not self.on:
                return
            self.pad.set(lx=.7 + .05 * (step % 7))
            time.sleep(.004)

    def stop(self):
        self.on = False
        self.thread.join()
        self.pad.set(lx=0)


def everywhere(run):
    """The pad steers every widget, and nothing of it gets to the game."""
    run.start_bar(WIDGETS)
    run.start_game()
    pad = run.plug(lambda: Pad(0x045E, 0x028E, NAME))
    run.arrives('the pad works in the game', pad)

    pad.set(a=1, lt=1, rt=1, lx=1, ry=-1, along=-1)
    rest(SETTLE)
    run.check('and what is held shows', run.held() == set(run.seen.rest) - set(run.but()), run.seen.state)
    start = now()
    pad.set(guide=1)
    run.bar.wait('opened')
    opened = run.said('opened', start)
    rest(SETTLE)
    run.check('all of it is at rest in the game', not run.held(), {name: run.seen.state[name] for name in run.held()})
    # When each came to rest. SDL lets go of an Xbox button only after 250 ms,
    # which is one more report of a pad at rest.
    last, state = {}, {}
    for at, name, now_held in run.seen.since(start, run.but()):
        if state.get(name) != now_held:
            last[name], state[name] = at, now_held
    run.took('from the press to the open bar', start, opened)
    for name, at in last.items():
        run.took(f'from the press to rest in the game, {name}', start, at)
    run.check('before the bar is open', all(at <= opened for at in last.values()),
              {name: f'{(at - opened) * 1000:.1f} ms after it' for name, at in last.items()})
    if run.args.suppresses:
        grabbed = False
        with open(pad.node, 'rb') as file:
            try:
                fcntl.ioctl(file, EVIOCGRAB, 1)
                fcntl.ioctl(file, EVIOCGRAB, 0)
            except OSError:
                grabbed = True
        run.check('the bar leaves the pad alone', not grabbed)
    mark = now()
    until('the screen reader to see the bar', run.tree.names, 30)
    run.check('nothing that was held is a press', run.tree.focus() == 'Back to game', run.tree.focus())
    run.let_go(pad)
    rest(SETTLE)
    run.check('nor is letting go', run.tree.focus() == 'Back to game' and not run.bar.is_closed(), run.tree.focus())

    seen = []
    icons = [*WIDGETS[:-1], 'chat', 'discord']
    for _ in icons:
        run.tap(pad, across=1)
        seen.append(run.tree.focus())
    run.check('the D-pad goes along the bar', [name.lower() for name in seen if name] == icons, seen)

    def go_to(name):
        for _ in range(12):
            if run.where() == name:
                return True
            run.tap(pad, rb=1)

    seen = []
    for _ in range(len(WIDGETS) + 1):
        run.tap(pad, rb=1)
        seen.append(run.where())
    run.check('RB goes to every widget and back to the bar',
              sorted(seen) == sorted([*WIDGETS, 'ferestre bar']) and seen[-1] == 'ferestre bar', seen)
    back = []
    for _ in range(len(WIDGETS) + 1):
        run.tap(pad, lb=1)
        back.append(run.where())
    run.check('LB goes the other way', back == [*seen[-2::-1], 'ferestre bar'], back)
    for name in WIDGETS:
        go_to(name) or run.check(f'to {name}', False, run.where())
        for way in dict(along=1), dict(across=1), dict(across=-1), dict(ly=-1), dict(lx=1), dict(along=-1):
            run.tap(pad, **way)
    chat = [json.loads(line) for line in (run.runtime / 'chat/heard').read_text().splitlines()]
    run.check('the D-pad goes on in Discord', {'cmd': 'nav', 'key': 'down'} in chat, chat)

    def saved():
        return json.loads(run.layout.read_text())

    run.check('to Session', go_to('session'), run.tree.where())
    run.tap(pad, x=1)
    run.check('X pins it', soon(lambda: saved()['pinned'] == ['session']), saved())
    run.tap(pad, x=1)
    run.check('and takes the pin out', soon(lambda: not saved()['pinned']), saved())
    run.tap(pad, menu=1)
    run.tap(pad, across=1)
    run.tap(pad, along=1)
    run.tap(pad, a=1)
    run.check('Menu and the D-pad move it', soon(lambda: 'session' in next(iter(saved()['screens'].values()))['places']),
              saved())
    run.tap(pad, y=1)
    run.check('Y hides it', soon(lambda: 'session' not in next(iter(saved()['screens'].values()))['open']), saved())
    run.tap(pad, view=1)
    run.check('View opens the menu', soon(lambda: 'Stop game…' in run.tree.names()), run.tree.names())
    run.tap(pad, b=1)
    run.check('B closes it', soon(lambda: 'Stop game…' not in run.tree.names()), run.tree.names())
    where = run.tree.where()
    run.tap(pad, ly=1)
    run.check('the stick goes on', run.tree.where() != where, where)
    pad.set(lt=1, rt=1, rx=1, ry=1, left=1, right=1)
    rest(.1)
    run.let_go(pad)
    rest(SETTLE)
    run.silent('the game got nothing of all that', mark)

    # Out of a widget B goes back to the bar first.
    for _ in range(3):
        if run.where() == 'ferestre bar':
            break
        run.tap(pad, b=1)
    mark = now()
    pad.set(b=1)
    closed = run.bar.wait('closed')
    run.check('B closes the bar', closed['reason'] == 'back', closed)
    rest(.5)
    pad.set(b=0)
    rest(SETTLE)
    run.silent('the game got nothing of that press', mark)
    run.bar.wait('focus')
    run.arrives('the pad works in the game again', pad)


def closing(run):
    """With the button that opened it, with a stick that is pushed all the time,
    and many times in a row."""
    pad = run.pads[0]
    leaks, stuck = [], []
    for _ in range(6):
        run.open(pad)
        wiggle = Wiggle(pad)
        rest(SETTLE)
        mark = now()
        pad.set(guide=1)
        run.bar.wait('closed')
        rest(.2)
        leaks += run.seen.since(mark, run.but())
        up = now()
        pad.set(guide=0)
        run.bar.wait('focus')
        run.back('from the last button to the stick in the game', up)
        wiggle.stop()
        rest(SETTLE)
        stuck += run.held()
    if not run.args.suppresses:  # There the stick is the game's at once.
        run.check('the button that closes it is not for the game, nor the stick meanwhile', not leaks, leaks[:4])
    run.check('no stick stays pushed', not stuck, stuck)
    # A stick that is pushed and does not move at all.
    run.open(pad, guide=1, lx=1)
    run.check('a pushed stick is at rest in the game', not run.held(), run.seen.state)
    run.tap(pad, guide=1)
    run.bar.wait('focus')
    rest(SETTLE)
    if not run.args.suppresses:  # There it has to move first.
        run.check('and is back once the bar has closed', run.held() == set(run.seen.rest), run.seen.state)
    run.let_go(pad)
    # One after the other, as fast as the bar takes them.
    for _ in range(8):
        pad.set(guide=1)
        run.bar.wait('opened')
        pad.set(guide=0)
        rest(.06)
        run.tap(pad, guide=1)
        run.bar.wait('closed')
        rest(.25)
    rest(.5)
    run.arrives('after many times the pad still works', pad)
    if run.args.suppresses:
        return
    # A trigger that does not come all the way back.
    pad.set(lt=.08)
    run.open(pad)
    wiggle = Wiggle(pad)
    rest(SETTLE)
    pad.set(guide=1)
    run.bar.wait('closed')
    up = now()
    pad.set(guide=0)
    run.bar.wait('focus')
    took = run.back('from the last button with a worn trigger', up)
    run.check('a worn trigger does not keep the pad', took < 1 * base.SLOW, f'{took:.2f} s')
    wiggle.stop()
    run.let_go(pad)
    rest(SETTLE)
    # A button that never comes up.
    run.open(pad)
    pad.set(x=1, lx=1)
    run.session.key('esc', True)
    run.session.key('esc', False)
    run.bar.wait('closed')
    start = now()
    rest(2)
    run.check('a button that is down keeps the pad', not run.held(), run.seen.state)
    soon(run.held)
    run.took('from the closed bar with a button that is stuck', start, now())
    run.check('but not for ever', 2.5 < now() - start < 4, now() - start)
    run.let_go(pad)
    rest(SETTLE)
    run.arrives('and the pad works', pad)


def pinned(run):
    """Only the open bar has the pad, not the widgets that stay."""
    pad = run.pads[0]
    run.start_bar(['session'], ['session'])
    rest(.7)
    run.open(pad)
    run.tap(pad, b=1)
    run.bar.wait('focus')
    rest(.5)
    run.arrives('under a pinned widget the game has the pad', pad)


def lost(run):
    """A bar that crashes, hangs, or has to make room."""
    pad = run.pads[0]

    def back(what, start, limit):
        took = run.back(what, start)
        run.check(f'{what}: the game has the pad', took < limit * base.SLOW, f'{took:.2f} s')

    # The one that reads the pads can hang too. There that changes nothing.
    threads = ['main loop'] * 3 + ([] if run.args.suppresses else ['bar-pads'] * 2)
    for name in threads:
        run.open(pad)
        wiggle = Wiggle(pad)
        rest(SETTLE)
        run.held() and run.check('the bar has it', False, run.seen.state)
        tasks = Path(f'/proc/{run.bar.child.pid}/task')
        thread = next((int(task.name) for task in tasks.iterdir() if (task / 'comm').read_text().strip() == name),
                      run.bar.child.pid)
        start = now()
        go_on = hang(thread)
        # pause.rs gives a main loop two seconds more.
        back(f'from a hang of {"the thread that reads the pads" if name == "bar-pads" else "the main loop"}', start,
             3.4 if run.args.suppresses else 1.4)
        go_on()
        rest(.8)
        run.check('a bar that goes on has the pad again', not run.held(), run.seen.state)
        wiggle.stop()
        run.tap(pad, b=1)
        closed = run.bar.wait('closed')
        run.check('and is steered with it', closed['reason'] == 'back', closed)
        run.bar.wait('focus')
        rest(.3)

    run.open(pad)
    # A button that is down is no reason to wait then.
    wiggle = Wiggle(pad, rt=1)
    rest(SETTLE)
    start = now()
    base.Test.logind(run, 'Session', 'Lock')
    back('from the lock', start, .6)
    run.check('it closed for that', run.bar.wait('closed')['reason'] == 'locked')
    wiggle.stop()
    run.let_go(pad)
    base.Test.logind(run, 'Session', 'Unlock')
    rest(1)

    for _ in range(3):
        run.open(pad)
        wiggle = Wiggle(pad)
        rest(SETTLE)
        run.held() and run.check('the bar has it', False, run.seen.state)
        start = now()
        os.killpg(run.bar.child.pid, signal.SIGKILL)
        back('from a bar that is killed', start, 1.4)
        wiggle.stop()
        run.bar.child.wait()
        run.start_bar()
        rest(1)
    run.arrives('after that the pad works', pad)


def others(run):
    """Another pad that comes and goes, and Steam Input's copy."""
    pad = run.pads[0]
    run.open(pad)
    until('the screen reader to see the bar', run.tree.names, 30)
    known = run.seen.there()
    second = Pad(0x045E, 0x028E, NAME)
    run.pads.append(second)
    Reader(run.seen, second)
    # The game sees that it is there. Raw input only has what it does.
    soon(lambda: len(run.seen.there() - known) >= max(run.interfaces - 1, 1), 15)
    rest(1)
    run.seen.learn()
    run.tap(second, across=1)
    run.check('a pad that is connected now steers the bar', run.tree.focus() == 'Session', run.tree.focus())
    pressed = now()
    for _ in range(5):
        run.tap(second, across=1, y=1)
        run.tap(second, lx=1, rt=1)
    run.silent('and the game gets nothing of either', pressed)
    run.tap(pad, guide=1)
    run.bar.wait('focus')
    rest(SETTLE)
    # What an interface shows of it may take a first press.
    run.tap(second, b=1)
    rest(1)
    run.recognize()
    run.arrives('after that the second one works in the game', second)

    # As a program has it that gives it other buttons.
    with open(second.node, 'rb', buffering=0) as other:
        os.set_blocking(other.fileno(), False)
        fcntl.ioctl(other, EVIOCGRAB, 1)
        run.open(pad)
        rest(.5)
        run.check('nothing is written to a pad that another program has for itself', other.read(24) is None)
    rest(1.3)
    mark = now()
    run.tap(second, across=1)
    run.check('and once that is over the bar takes it', soon(lambda: run.tree.focus() == 'Session'), run.tree.focus())
    rest(SETTLE)
    run.silent('and the game gets nothing of it', mark)
    run.tap(pad, guide=1)
    run.bar.wait('focus')
    rest(SETTLE)

    run.open(second)
    second.unplug()
    run.pads.remove(second)
    rest(.5)
    run.check('unplugging it does not close the bar', not run.bar.is_closed())
    run.tap(pad, across=1)
    run.check('and the first one still steers', soon(lambda: run.tree.focus() == 'Session'), run.tree.focus())
    run.tap(pad, b=1)
    run.bar.wait('focus')
    rest(1)

    # Steam's copy shows the same a little later. Some Wines learn of a new one
    # only from udev, which is not there, so it is connected before the game.
    copy = Pad(0x28DE, 0x11FF, 'Microsoft X-Box 360 pad 0')
    run.pads.append(copy)
    Reader(run.seen, copy)
    for _ in range(3):
        # GE-Proton10 now and then misses a pad when it starts, also without the bar.
        run.end_game()
        run.start_game()
        end = now() + 10 * base.SLOW
        while len(run.seen.there()) < 2 * run.interfaces and now() < end:
            for lx in .6, 0:
                pad.set(lx=lx, a=lx > 0)
                copy.set(lx=lx, a=lx > 0)
                rest(.15)
        if len(run.seen.there()) >= 2 * run.interfaces:
            break
    rest(SETTLE)
    run.recognize()

    def both(**held):
        for value in held, dict.fromkeys(held, 0):
            pad.set(**value)
            time.sleep(.008)
            copy.set(**value)
            rest(.09)
        rest(.06)

    both(guide=1)
    run.bar.wait('opened')
    rest(SETTLE)
    until('the screen reader to see the bar', run.tree.names, 30)
    mark = now()
    seen = []
    for _ in range(3):
        both(across=1)
        seen.append(run.tree.focus())
    run.check("with Steam's copy each press counts once", seen == ['Session', 'Games', 'Audio'], seen)
    run.silent('and the game gets neither', mark)
    both(b=1)
    run.bar.wait('focus')
    rest(SETTLE)
    run.arrives('afterwards the copy works', copy)
    run.arrives('and the pad', pad)
    copy.unplug()
    run.pads.remove(copy)
    rest(.5)
    run.recognize()


def layouts(run):
    """A pad with its triggers where others have the right stick. What is held
    when the bar opens does not make the one the other."""
    if run.args.suppresses:
        return print('    left out: there the bar leaves the pads alone')
    first = run.pads[0]
    for name, held, let_go in ('with a trigger held', dict(lt=1), dict(lt=0)), ('with worn triggers', dict(lt=.14, rt=.14), {}), (
            'with a trigger and the right stick held', dict(lt=1, rx=1), dict(lt=0, rx=0)):
        pad = SwappedPad(0x0F0D, 0x0066, 'HORI CO.,LTD. HORIPAD FPS PLUS 4', version=0x111)
        try:
            reader = Reader(run.seen, pad)
            # Without udev SDL looks for new ones every three seconds.
            rest(3.5)
            pad.set(**held)
            rest(SETTLE)
            at = lambda codes: {code: reader.held.get(code, 0 if code in pad.TRIGGERS else 128) for code in codes}
            run.open(first)
            rest(SETTLE)
            run.check(f'{name}: the sticks are in the middle in the game', set(at(pad.STICKS).values()) == {128}, at(pad.STICKS))
            run.check(f'{name}: and the triggers at rest', set(at(pad.TRIGGERS).values()) == {0}, at(pad.TRIGGERS))
            pad.set(**let_go)
            run.tap(first, b=1)
            start = now()
            run.bar.wait('focus')
            came = soon(lambda: pad.set(ly=.5) or pad.set(ly=0) or run.seen.since(start), 8)
            run.check(f'{name}: the game has the pad again', came and now() - start < 1.5 * base.SLOW, f'{now() - start:.2f} s')
            rest(SETTLE)
            run.check(f'{name}: and no stick stays pushed', set(at(pad.STICKS).values()) == {128}, at(pad.STICKS))
        finally:
            pad.unplug()
        rest(1)
    run.recognize()


def raw_hid(run):
    """Pads with a hidraw device. A grab does not hold back what the game reads
    there, so the bar must not use such a pad, and says so."""
    if run.args.suppresses:
        return print('    left out: that Wine holds back what it reads there too')
    generic, xbox = ((0x1209, 0x0F01), 3), ((0x045E, 0x0B13), 5)
    # Proton reads any pad there that it is told to, and Xbox ones over
    # Bluetooth. So does the bar's own SDL with the latter.
    for (ids, bus), through_hidraw in (generic, True), (generic, False), (xbox, bool(run.args.wine)):
        run.end_game()
        for pad in run.pads[:]:
            pad.unplug()
            run.pads.remove(pad)
        pad = HidPad(*ids, 'Ferestre test pad', bus)
        run.pads.append(pad)
        Reader(run.seen, pad)
        run.start_bar(['session'])
        rest(1)
        told = '0x{:04x}/0x{:04x}'.format(*ids) if through_hidraw and ids == generic[0] else '0'
        run.start_game(PROTON_ENABLE_HIDRAW=told)
        reader = None
        if through_hidraw and not run.args.wine:
            with open(pad.hidraw, 'rb') as file:
                reader = subprocess.Popen(['sleep', '600'], stdin=file,
                                          env=dict(run.env, FERESTRE_BAR_DIR=str(run.launch.dir)))
        for _ in range(4):
            run.tap(pad, a=1, lx=1)
        rest(1)
        run.seen.learn()
        has = {pid: {os.path.realpath(path) for path in glob.glob(f'/proc/{pid}/fd/*')}
               for pid in os.listdir('/proc') if pid.isdigit()}
        # Wine always opens it, and the event device too if it reads that.
        reads = [pid for pid, files in has.items() if str(pad.hidraw) in files and str(pad.node) not in files]
        reads = {Path(f'/proc/{pid}/comm').read_text().strip() for pid in reads} - {'ferestre-overla'}
        run.check('the game reads the pad through hidraw' if through_hidraw else
                  'the game reads the pad as an event device', bool(reads) == through_hidraw, reads)
        run.open(pad)
        until('the screen reader to see the bar', run.tree.names, 30)
        text = "This controller can't be used in the bar with this game's Proton"
        says = soon(lambda: text in run.tree.names(), 2)
        focus, mark = run.tree.focus(), now()
        run.tap(pad, across=1)
        moved = soon(lambda: run.tree.focus() != focus, 1)
        if through_hidraw:
            run.check('the bar says that it cannot use the pad', says, run.tree.names())
            run.tap(pad, b=1)
            rest(SETTLE)
            run.check('it does not', not moved and not run.bar.is_closed(), run.tree.focus())
            run.check('the game has it', run.seen.since(mark))
            run.tap(pad, guide=1)
            run.check('the Xbox button closes the bar all the same', run.bar.wait('closed')['reason'] == 'command')
        else:
            run.check('it steers the bar', moved and not says, run.tree.focus())
            rest(SETTLE)
            run.silent('and the game gets nothing', mark)
        if reader:
            reader.kill()
            reader.wait()


CHECKS = [everywhere, closing, pinned, lost, others, layouts, raw_hid]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('checks', nargs='*', choices=[[], *(check.__name__ for check in CHECKS)], metavar='CHECK')
    parser.add_argument('--overlay', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--wine')
    parser.add_argument('--program', type=Path, help='tests/overlay/pads.c')
    parser.add_argument('--suppresses', action='store_true')
    parser.add_argument('--session', choices=base.SESSIONS, default='x11')
    parser.add_argument('--window-manager', default='openbox')
    parser.add_argument('--wlr-renderer', default='pixman')
    args = parser.parse_args()
    if not os.path.exists('/.dockerenv'):
        sys.exit('run this only in a container of its own; see docs/TESTING.md')
    if 'FERESTRE_OVERLAY_SESSION' not in os.environ:
        runtime = Path(f'/tmp/overlay-{os.getpid()}')
        (runtime / 'home').mkdir(parents=True, mode=0o700)
        runtime.chmod(0o700)
        env = dict(os.environ, FERESTRE_OVERLAY_SESSION=str(runtime), XDG_RUNTIME_DIR=str(runtime),
                   HOME=str(runtime / 'home'))
        return subprocess.call(['dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    runtime = Path(os.environ['FERESTRE_OVERLAY_SESSION'])
    args.scales = [1]
    # With room for every widget.
    base.WIDTH, base.HEIGHT = 1920, 1080
    args.out.mkdir(parents=True, exist_ok=True)
    chosen = [check for check in CHECKS if not args.checks or check.__name__ in args.checks]
    if everywhere not in chosen:
        # The others start from what it leaves.
        chosen.insert(0, everywhere)
    with (args.out / 'session.log').open('w') as log:
        session = base.SESSIONS[args.session](args, runtime, log)
        run = None
        try:
            run = Run(args, session, runtime)
            for check in chosen:
                print(f'{check.__name__}:', flush=True)
                run.note(f'{check.__name__}:')
                check(run)
        except Exception:
            traceback.print_exc()
            if run is None:
                return 1
            run.check('the run finished', False, traceback.format_exc().splitlines()[-1])
        finally:
            for pad in run.pads if run else []:
                pad.unplug()
            session.finish()
    for what, times in run.times.items():
        print(f'    {what}: {", ".join(map(str, times))} ms')
    failed = [check for check in run.checks if not check['ok']]
    (args.out / 'report.json').write_text(json.dumps({'checks': run.checks, 'times': run.times}, indent=1))
    print(f'{len(run.checks) - len(failed)} of {len(run.checks)} checks passed')
    return 1 if failed else 0


if __name__ == '__main__':
    raise SystemExit(main())
