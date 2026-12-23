#!/usr/bin/env python3
"""The in-game bar's widgets: a picture of every one in every state, and what
the player can do with them.

It starts a private Sway or X11 session, a picture in place of the game
(tests/overlay/scene.py), a fake SDL with one controller and a fake chat
program, and gives ferestre-overlay the data its workers would send. No sound
server, account, network or real game is involved.

Meant for the container of tests/run-overlay-widgets.sh.

    overlay_widgets.py shots --session sway --size 1920x1080 --scene busy --out DIR ...
    overlay_widgets.py checks --session x11 --out DIR ...
    overlay_widgets.py idle --session x11 --out DIR ...

`checks` prints one line per check, writes report.json, and exits with 1 if any
failed. `idle` measures the closed bar.
"""
import argparse
import json
import mmap
import os
from pathlib import Path
import re
import shutil
import signal
import struct
import subprocess
import sys
import threading
import time

import overlay_session as base
from overlay_session import until

HERE = Path(__file__).resolve().parent / 'overlay'
KEYS = {'left': 105, 'right': 106, 'up': 103, 'down': 108, 'ctrl': 29, 'm': 50, 'pagedown': 109, 'pageup': 104,
        'super': 125}
base.KEYS.update(KEYS)
PADS = 'input.bar-suppress'
BUTTONS = {'a': 0, 'b': 1, 'x': 2, 'y': 3, 'view': 4, 'guide': 5, 'menu': 6, 'lb': 9, 'rb': 10,
           'up': 11, 'down': 12, 'left': 13, 'right': 14}
FAMILIES = {'xbox': 1, 'playstation': 7, 'nintendo': 5}

FRIENDS = [
    {'gamertag': 'Cobalt Heron', 'favorite': True, 'state': 'Online',
     'playing': [{'name': 'Harbour Lights', 'device': 'Scarlett', 'rich_presence': 'Night shift, day 12'}]},
    {'gamertag': 'MarmaladeOwl', 'state': 'Online', 'playing': [{'name': 'Tin Rockets', 'device': 'WindowsOneCore'}]},
    {'gamertag': 'a very long gamertag that will not fit', 'state': 'Online',
     'playing': [{'name': 'The Extraordinarily Long Voyage of the Good Ship Persistence: Definitive Edition'}]},
    {'gamertag': 'Quiet Fern', 'state': 'Away'},
    {'gamertag': 'Ștefan 猫', 'state': 'Offline'},
    {'gamertag': 'Old Lantern', 'state': 'Offline'},
    {'gamertag': 'Hidden Person'},
]
ACHIEVEMENTS = [
    {'id': '1', 'name': 'First Light', 'description': 'Light the harbour lamp.', 'gamerscore': 10,
     'unlocked': True, 'unlocked_at': '2026-12-20T18:03:00Z'},
    {'id': '2', 'name': 'Full House', 'description': 'Moor every boat before the storm comes in from the west.',
     'gamerscore': 25, 'unlocked': True, 'unlocked_at': '2026-12-21T21:44:00Z'},
    {'id': '3', 'name': 'Long Haul', 'description': 'Sail 500 miles.', 'gamerscore': 50,
     'progress': {'percent': 64, 'current': '320', 'target': '500'}},
    {'id': '4', 'name': 'Steady Hands', 'description': 'Finish a delivery without a scratch.', 'gamerscore': 20,
     'progress': {'percent': 0, 'current': '0', 'target': '1'}},
    {'id': '5', 'gamerscore': 40, 'secret': True},
]


def now():
    return int(time.time())


def listing(status='ready', items=(), **more):
    return dict({'status': status, 'items': list(items), 'as_of': now() - 30 if items else None}, **more)


READY = {
    'audio': {'status': 'ready', 'volume': .8, 'muted': False},
    'friends': listing(items=FRIENDS), 'achievements': listing(items=ACHIEVEMENTS),
    'battery': [82, True], 'played-s': 4980, 'player-name': 'Cobalt Heron',
}


class Frames:
    """Writes the frame counter's file as its layer does."""

    def __init__(self, folder):
        self.path = folder / 'frames'
        self.path.write_bytes(b'FBFR' + struct.pack('<I', 1) + bytes(4088))
        self.fps, self.total, self.stopped = 0, 0, False
        with self.path.open('r+b') as file:
            self.map = mmap.mmap(file.fileno(), 4096)
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        last = time.monotonic_ns()
        while not self.stopped:
            time.sleep(.05)
            if not self.fps:
                last = time.monotonic_ns()
                continue
            while last < time.monotonic_ns():
                step = 1e9 / self.fps * (1 + .12 * ((self.total * 7919 % 13) / 6 - 1))
                last += int(step * (2.4 if self.total % 97 == 0 else 1))
                if last > time.monotonic_ns():
                    break
                struct.pack_into('<Q', self.map, 64 + self.total % 256 * 8, last)
                struct.pack_into('<I', self.map, 16, os.getpid())
                self.total += 1
                struct.pack_into('<Q', self.map, 8, self.total)


class Pad:
    def __init__(self, path):
        path.write_bytes(bytes(64))
        with path.open('r+b') as file:
            self.map = mmap.mmap(file.fileno(), 64)

    def connect(self, family):
        struct.pack_into('<ii', self.map, 48, FAMILIES.get(family, 0), int(family is not None))

    def press(self, *names):
        for name in names:
            self.map[BUTTONS[name]] = 1
            time.sleep(.1)
            self.map[BUTTONS[name]] = 0
            time.sleep(.1)

    def stick(self, x, y):
        struct.pack_into('<hh', self.map, 32, int(x * 32767), int(y * 32767))

    def polls(self):
        return struct.unpack_from('<I', self.map, 56)[0]


class Rig:
    def __init__(self, args, session, runtime):
        self.args, self.session, self.runtime = args, session, runtime
        self.checks, self.shots = [], 0
        session.start()
        # For Xlib in this process.
        os.environ['XAUTHORITY'] = session.env.get('XAUTHORITY', '')
        self.bar_dir = runtime / 'ferestre' / 'bar' / 'test-launch'
        for folder in reversed((self.bar_dir, *self.bar_dir.parents[:2])):
            folder.mkdir(mode=0o700)
        (self.bar_dir / 'input').write_bytes(b'FBIN' + struct.pack('<I', 1) + bytes(56))
        self.frames = Frames(self.bar_dir)
        self.pad = Pad(runtime / 'pad')
        self.chat = runtime / 'chat'
        self.chat.mkdir()
        os.mkfifo(self.chat / 'say')
        self.layout = runtime / 'layout.json'
        self.game = self.scene('game', self.bar_dir)
        self.overlay = None
        # GNOME makes its virtual keyboard with the first key, and drops that.
        self.key('a')
        time.sleep(.3)

    def scene(self, name, bar_dir, **more):
        from Xlib import display
        # What X11 calls the output's size: on Sway with a scale that is less
        # than its pixels.
        size = display.Display(self.session.env['DISPLAY']).screen()
        log = self.runtime / f'{name}.log'
        env = {'FERESTRE_BAR_DIR': str(bar_dir)} if bar_dir else {}
        child = self.session.spawn(
            [sys.executable, str(HERE / 'scene.py'), self.args.scene,
             f'0,0,{size.width_in_pixels},{size.height_in_pixels}', str(log), name], **env, **more)
        child.log = log
        until('the picture', lambda: log.exists() and 'ready' in log.read_text(), 20)
        time.sleep(.7)
        return child

    def to_front(self, title):
        """As the player would with a taskbar."""
        from Xlib import X, display
        d = display.Display(self.session.env['DISPLAY'])
        windows = d.screen().root.get_full_property(d.intern_atom('_NET_CLIENT_LIST'), X.AnyPropertyType).value
        self.session.switch(next(w for w in windows if d.create_resource_object('window', w).get_wm_name() == title))
        time.sleep(1)

    def start(self, family='xbox', capabilities=(PADS,), env=(), **more):
        """Starts the bar, with the layout of the last time."""
        self.stop()
        self.pad.connect(family)
        command = [str(self.args.overlay), '--bar-dir', str(self.bar_dir), '--title', 'Harbour Lights',
                   '--layout', str(self.layout)]
        for name in capabilities:
            command += ['--capability', name]
        full = dict(self.session.env, FERESTRE_TEST_PAD=str(self.runtime / 'pad'),
                    FERESTRE_CHAT=str(HERE / 'fake_chat.py'), FERESTRE_TEST_CHAT=str(self.chat),
                    FERESTRE_TEST_CHAT_WINDOW=self.args.session, **dict(env))
        full['LD_LIBRARY_PATH'] = str(self.args.sdl)
        full.update(more)
        self.overlay = Bar(command, full, self.session)
        self.launch()
        self.state(**READY)

    def stop(self):
        if self.overlay:
            self.overlay.send('quit')
            self.overlay.child.wait(5)
            self.overlay = None

    def launch(self, **more):
        self.state(launch=dict({'id': '0123456789abcdef', 'pid': 1, 'start_time': 1, 'name': 'Harbour Lights',
                                'product_id': 'TEST', 'title_id': '1', 'player': 'p1',
                                'capabilities': [PADS], 'can_stop': True}, **more))

    def state(self, **update):
        self.overlay.send('state ' + json.dumps({k.replace('_', '-'): v for k, v in update.items()}))

    def open(self):
        self.overlay.said().clear()
        self.overlay.send('open')
        self.opened = self.overlay.wait('opened')
        time.sleep(.35)
        return self.opened

    def close(self):
        self.overlay.send('close')
        return self.overlay.wait('focus')

    def pixels(self, box):
        """The middle of a box the overlay gave, for the session's pointer."""
        x, y, width, height = box
        return x + width / 2, y + height / 2

    def click(self, box):
        self.session.move(*self.pixels(box))
        time.sleep(.05)
        self.press_button()

    def press_button(self):
        self.session.button(True)
        time.sleep(.03)
        self.session.button(False)
        time.sleep(.12)

    def key(self, *names):
        for name in names:
            self.session.key(name, True)
        for name in reversed(names):
            self.session.key(name, False)
        time.sleep(.08)

    def tab(self, name):
        self.click(self.opened['buttons'][name])

    def say(self, **event):
        with (self.chat / 'say').open('w') as fifo:
            fifo.write(json.dumps(event) + '\n')
        time.sleep(.15)

    def heard(self):
        path = self.chat / 'heard'
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def shot(self, name):
        time.sleep(.25)
        self.shots += 1
        # On its own, so that the pointer's highlight is not in every picture.
        return self.session.shot(self.args.out / f'{self.args.prefix}{name}.png')

    def check(self, name, good, detail=''):
        self.checks.append({'check': name, 'ok': bool(good), 'detail': str(detail)})
        print(f'{"ok  " if good else "FAIL"} {name}{"" if good else f": {detail}"}', flush=True)
        return good

    def layout_now(self):
        return json.loads(self.layout.read_text())


class Bar(base.Overlay):
    def __init__(self, command, env, session):
        import queue
        self.child = subprocess.Popen(command, env=env, stdin=subprocess.PIPE, text=True,
                                      stdout=subprocess.PIPE, stderr=session.log, start_new_session=True)
        session.children.append(self.child)
        self.events, self.seen = queue.Queue(), []
        threading.Thread(target=self.read, daemon=True).start()
        self.ready = self.wait('ready', 20)

    def said(self):
        """Everything it said so far, or since `seen` was cleared."""
        time.sleep(.1)
        while not self.events.empty():
            self.seen.append(self.events.get())
        return self.seen

    def is_closed(self):
        return any(event['event'] == 'closed' for event in self.said())

    def requests(self, clear=False):
        self.said()
        found = [event['request'] for event in self.seen if event['event'] == 'request']
        if clear:
            self.seen.clear()
        return found


ALL = ('Session', 'Audio', 'Performance', 'Achievements', 'Friends', 'Chat')
TROUBLE = {
    'loading': 'loading', 'empty': 'ready', 'offline': 'offline', 'sign-in': 'sign-in-needed',
    'refused': 'refused', 'too-old': 'too-old', 'wait': {'throttled': {'retry_after_s': 95}},
}
AUDIO = {
    'loading': None, 'empty': 'no-match', 'offline': 'ambiguous',
    'refused': {'unavailable': 'No PipeWire sound server answers.'},
}


def shots(rig):
    compact = rig.args.logical[0] < 1500 or rig.args.logical[1] < 800
    rig.frames.fps = 118
    rig.start()
    rig.open()
    time.sleep(8)  # For a graph with something in it.

    def each(name, widgets):
        """All at once where there is room, and otherwise one by one."""
        if not compact:
            return rig.shot(name)
        for widget in widgets:
            # The first one is there before a layout is saved, so that the
            # click closes it and it takes another.
            for _ in range(2):
                if widget not in rig.visible():
                    rig.tab(widget)
                    time.sleep(.4)
            if widget not in rig.visible():
                raise RuntimeError(f'{widget} did not come up')
            rig.session.move(*rig.away)
            rig.shot(f'{name}-{widget.lower()}')

    corner = rig.session.outputs[0]
    rig.away = (corner[2] / 2, corner[3] - 8)
    rig.visible = lambda: rig.now_open()
    rig.session.move(*rig.away)
    rig.shot('start')
    if not compact:
        for widget in ALL[3:]:
            rig.tab(widget)
        rig.session.move(*rig.away)
        time.sleep(.6)
        rig.shot('all')
    each('ready', ALL)
    if rig.args.few:
        few(rig, compact)
        return
    aside = rig.frames.path.with_name('frames-aside')
    for name, status in TROUBLE.items():
        # Once without a frame counter, as in a game with anti-cheat.
        if name == 'empty':
            rig.frames.path.rename(aside)
        elif aside.exists():
            aside.rename(rig.frames.path)
        # Without the launch the earlier data stays, so start from nothing.
        rig.launch(id=f'{len(name):016}')
        update = {'played-s': 4980, 'player-name': 'Cobalt Heron', 'friends': listing(status), 'achievements': listing(status), 'battery': [9, False]}
        if AUDIO.get(name):
            update['audio'] = {'status': AUDIO[name]}
        rig.state(**update)
        rig.frames.fps = 0
        if name == 'empty':
            rig.state(stop='nothing')
        if name == 'offline':
            rig.state(stop='unavailable')
        time.sleep(.3)
        each(f'state-{name}', ('Session', 'Audio', 'Performance', 'Friends', 'Achievements')
             if name in AUDIO else ('Friends', 'Achievements'))
    rig.launch(id='00000000000000aa')
    rig.state(**dict(READY, friends=listing('offline', FRIENDS, stale=True, as_of=now() - 4000),
                     achievements=listing({'throttled': {'retry_after_s': 30}}, ACHIEVEMENTS, stale=True,
                                          as_of=now() - 300),
                     audio={'status': 'ready', 'volume': 1.3, 'muted': True}))
    rig.frames.fps = 47
    time.sleep(2)
    each('state-stale', ('Audio', 'Performance', 'Friends', 'Achievements'))
    few(rig, compact)


def few(rig, compact):
    """The parts that have a look of their own."""
    rig.launch(id='00000000000000bb')
    rig.state(**READY)
    rig.frames.fps = 118

    def show(widget):
        if widget not in rig.now_open():
            rig.tab(widget)
            time.sleep(.3)

    show('Chat')
    time.sleep(.3)
    rig.say(event='call', site='discord', state='ringing', muted=False)
    rig.session.move(*rig.away)
    rig.shot('call-ringing')
    rig.say(event='call', site='discord', state='active', muted=True)
    rig.shot('call-muted')
    rig.say(event='call', site=None, state='none', muted=False)
    rig.say(event='unavailable', reason='This system has no WebKitGTK 4.1.')
    rig.shot('chat-unavailable')
    show('Session')
    rig.tab('Menu')
    rig.session.move(*rig.away)
    rig.shot('menu')
    rig.key('esc')
    rig.tab('Settings')
    rig.session.move(*rig.away)
    rig.shot('settings')
    rig.tab('Settings')
    show('Session')
    rig.close()
    # With a controller.
    for family in FAMILIES:
        rig.start(family)
        rig.open()
        if 'Session' in rig.now_open():
            rig.pad.press('rb')
        time.sleep(.2)
        rig.shot(f'pad-{family}')
        if family == 'xbox':
            rig.pad.press('menu')
            rig.shot('pad-moving')
            rig.pad.press('b')
            rig.tab('Session') if 'Session' not in rig.now_open() else None
            rig.tab('Menu')
            rig.pad.press('down', 'a')
            rig.session.move(*rig.away)
            rig.shot('stop-question')
            rig.pad.press('b')
            show('Chat')
            time.sleep(.4)
            for _ in range(12):
                if any(line['cmd'] == 'focus' for line in rig.heard()[-3:]):
                    break
                rig.pad.press('rb')
            rig.say(event='want-keyboard', on=True)
            time.sleep(.2)
            rig.shot('keyboard')
            rig.pad.press('b')
        rig.close()
    # What stays on the closed bar.
    rig.stop()
    saved = rig.layout_now()
    saved['pinned'] = ['performance', 'audio', 'friends']
    rig.layout.write_text(json.dumps(saved))
    rig.start()
    rig.open()
    time.sleep(1)
    rig.close()
    time.sleep(1.2)
    rig.state(unlocked=ACHIEVEMENTS[1])
    time.sleep(.4)
    rig.shot('closed-pinned')
    rig.stop()


def now_open(rig):
    """The widgets on the page, from the layout the bar saves."""
    saved = rig.layout_now() if rig.layout.exists() else {'screens': {}}
    width, height = rig.args.logical
    screen = next(iter(saved['screens'].values()), None)
    if width < 1500 or height < 800:
        current = (screen or {}).get('current')
        return [current.capitalize()] if current else []
    return [name.capitalize() for name in (screen or {}).get('open', ['session', 'audio', 'performance'])]


Rig.now_open = now_open


def idle(rig):
    """Processor time and wake-ups of a closed bar, for half a minute each."""
    ticks = os.sysconf('SC_CLK_TCK')

    def spent():
        folder = Path(f'/proc/{rig.overlay.child.pid}')
        times = (folder / 'stat').read_text().rsplit(')', 1)[1].split()
        switches = {task.name: sum(map(int, re.findall(r'ctxt_switches:\s+(\d+)', (task / 'status').read_text())))
                    for task in (folder / 'task').iterdir()}
        return (int(times[11]) + int(times[12])) / ticks, switches

    results = {}
    rig.frames.fps = 118
    for name, pinned, times in (('nothing pinned', [], 1), ('performance pinned', ['performance'], 1),
                                ('performance pinned, opened often', ['performance'], 12)):
        rig.stop()
        rig.layout.write_text(json.dumps({'screens': {}, 'pinned': pinned}))
        rig.start()
        rig.open()
        time.sleep(2)
        rig.close()
        for _ in range(times - 1):
            # Each before the last one's timer looks again.
            rig.overlay.send('open')
            rig.overlay.wait('opened')
            rig.overlay.send('close')
            rig.overlay.wait('closed')
        time.sleep(3)
        polls = rig.pad.polls()
        before = spent()
        time.sleep(30)
        after = spent()
        # A thread that ended in between takes its count with it.
        woken = sum(count - before[1].get(thread, 0) for thread, count in after[1].items())
        results[name] = {'cpu_percent': round((after[0] - before[0]) / 30 * 100, 3),
                         'wakeups_per_s': round(woken / 30, 2),
                         'controller_reads': rig.pad.polls() - polls}
        print(name, results[name], flush=True)
    rig.check('the closed bar sleeps with nothing pinned', results['nothing pinned']['wakeups_per_s'] < 1
              and results['nothing pinned']['cpu_percent'] < .1, results['nothing pinned'])
    once, often = (results[name]['wakeups_per_s'] for name in list(results)[1:])
    rig.check('opening it often leaves nothing more running', often < once * 1.5 + 2, (once, often))
    rig.check('it does not read the controller', all(r['controller_reads'] == 0 for r in results.values()), results)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('what', choices=['shots', 'checks', 'idle'])
    parser.add_argument('--session', choices=['sway', 'x11', 'kwin', 'gnome'], default='sway')
    parser.add_argument('--size', default='1920x1080', help='the output, in its own pixels')
    parser.add_argument('--scale', type=float, default=1)
    parser.add_argument('--scene', choices=['light', 'busy'], default='busy')
    parser.add_argument('--few', action='store_true', help='without a picture of every state')
    parser.add_argument('--overlay', type=Path, required=True)
    parser.add_argument('--sdl', type=Path, required=True, help='the folder with the fake SDL')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--window-manager', default='openbox')
    parser.add_argument('--wlr-renderer', default='pixman')
    args = parser.parse_args()
    if 'FERESTRE_OVERLAY_SESSION' not in os.environ:
        runtime = Path(f'/tmp/overlay-{os.getpid()}')
        (runtime / 'home').mkdir(parents=True, mode=0o700)
        runtime.chmod(0o700)
        env = dict(os.environ, FERESTRE_OVERLAY_SESSION=str(runtime), XDG_RUNTIME_DIR=str(runtime),
                   HOME=str(runtime / 'home'))
        return subprocess.call(['dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    pixels = tuple(map(int, args.size.split('x')))
    args.logical = [round(side / args.scale) for side in pixels]
    # The sessions take their size per unit of scale.
    base.WIDTH, base.HEIGHT = (side / args.scale for side in pixels)
    args.scales = [int(args.scale) if args.scale == int(args.scale) else args.scale]
    args.prefix = f'{args.size}{"" if args.scale == 1 else f"@{args.scale}"}-{args.scene}-' if args.what == 'shots' else ''
    args.out.mkdir(parents=True, exist_ok=True)
    runtime = Path(os.environ['FERESTRE_OVERLAY_SESSION'])
    with (args.out / f'{args.prefix}session.log').open('w') as log:
        session = base.SESSIONS[args.session](args, runtime, log)
        rig, results = None, None
        try:
            rig = Rig(args, session, runtime)
            if args.what == 'checks':
                import overlay_checks
                overlay_checks.run(rig)
            else:
                results = {'shots': shots, 'idle': idle}[args.what](rig)
        except Exception:
            import traceback
            traceback.print_exc()
            if rig:
                rig.check('the run finished', False, traceback.format_exc().splitlines()[-1])
                try:
                    session.shot(args.out / f'{args.prefix}failure.png')
                except Exception:
                    pass
            else:
                return 1
        finally:
            session.finish()
    failed = [c for c in rig.checks if not c['ok']]
    if args.what != 'shots':
        (args.out / 'report.json').write_text(json.dumps(
            {'checks': rig.checks, 'failed': len(failed), 'results': results}, indent=1))
    print(f'{len(rig.checks) - len(failed)} of {len(rig.checks)} checks passed, {rig.shots} pictures')
    return 1 if failed else 0


if __name__ == '__main__':
    raise SystemExit(main())
