#!/usr/bin/env python3
"""Ferestre's in-game bar over a fullscreen Wine window, on one desktop.

Starts a private KWin, Sway, GNOME Shell or X11 session, a small fullscreen
Windows program that hides and confines the pointer (tests/overlay/game.c), and
ferestre-overlay. Then it opens and closes the panel with input sent through
the compositor, and checks after every step what the panel got and what the
game got. It needs no account, network or real game.

Meant for the container of tests/run-overlay-sessions.sh, which builds
everything and runs all four sessions. Never run it on a desktop in use: Xvfb
apart, it starts a whole desktop session.

    overlay_session.py --session gnome --overlay BIN --game game.exe --out DIR

Prints one line per check, writes report.json and screenshots to DIR, and exits
with 1 if any check failed.
"""
import argparse
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parent / 'overlay'))

from PIL import Image

# evdev codes, and the Windows virtual keys the game logs for them.
KEYS = {'esc': 1, 'tab': 15, 'enter': 28, 'a': 30, 'space': 57, 'b': 48, 'c': 46, 'w': 17}
WIDTH, HEIGHT = 1280, 720
# What must never reach the game while the panel is open.
INPUT = ('key', 'char', 'button', 'raw-key', 'raw-button', 'async')


def until(what, check, timeout=5.0):
    end = time.monotonic() + timeout
    while True:
        found = check()
        if found:
            return found
        if time.monotonic() > end:
            raise TimeoutError(f'timed out waiting for {what}')
        time.sleep(.02)


class Session:
    """A private desktop session. `outputs` is [(x, y, width, height, scale)]
    in the coordinates its pointer uses."""

    own_sizes = True  # Whether outputs can differ in size.

    def __init__(self, args, runtime, log):
        self.args, self.runtime, self.log = args, runtime, log
        self.children = []
        self.env = dict(os.environ)
        for name in ('DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY'):
            self.env.pop(name, None)
        self.scales = args.scales
        x = 0
        self.outputs = []
        # Each output has 1280x720 pixels per unit of its scale.
        self.pixels = [(round(WIDTH * scale), round(HEIGHT * scale)) for scale in self.scales]
        if not self.own_sizes:
            self.pixels = [max(self.pixels)] * len(self.pixels)
        for scale, pixels in zip(self.scales, self.pixels):
            size = (round(pixels[0] / scale), round(pixels[1] / scale))
            self.outputs.append((x, 0, *size, scale))
            x += size[0]
        self.size = (x, max(o[3] for o in self.outputs))

    def spawn(self, command, **more):
        env = dict(self.env, **more)
        child = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, stdout=self.log,
                                 stderr=self.log, start_new_session=True)
        self.children.append(child)
        return child

    def session_env(self, path):
        """The variables a program started by the compositor gets."""
        until('the session to start', path.exists, 40)
        time.sleep(.3)
        for entry in path.read_bytes().split(b'\0'):
            name, _, value = entry.decode().partition('=')
            if name in ('DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY'):
                self.env[name] = value

    def move(self, x, y):
        self.input.absolute(x, y, self.size)

    def nudge(self, dx, dy):
        self.input.relative(dx, dy)

    def button(self, down):
        self.input.button(down)

    def key(self, name, down):
        self.input.key(KEYS[name], down)

    def finish(self):
        for child in reversed(self.children):
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for child in self.children:
            try:
                child.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)


class KWin(Session):
    own_sizes = False

    def start(self):
        from wayland_input import KWinInput
        found = self.runtime / 'session-env'
        # The installed file carries a capability containers do not have, and
        # then cannot be started. A copy has none.
        probe = self.runtime / 'print-session-env'
        probe.write_text(f'#!/bin/sh\nenv -0 > {found}\nexec sleep infinity\n')
        probe.chmod(0o700)
        kwin = shutil.copy(shutil.which('kwin_wayland'), self.runtime / 'kwin_wayland')
        self.spawn([str(kwin), '--virtual', '--xwayland', '--width', str(self.pixels[0][0]),
                    '--height', str(self.pixels[0][1]), '--output-count', str(len(self.scales)), '--no-lockscreen',
                    '--no-global-shortcuts', '--no-kactivities', '--socket', 'ferestre-test',
                    str(probe)],
                   KWIN_WAYLAND_NO_PERMISSION_CHECKS='1',
                   KWIN_SCREENSHOT_NO_PERMISSION_CHECKS='1')
        self.session_env(found)
        self.env['WAYLAND_DISPLAY'] = 'ferestre-test'
        if self.scales != [1]:
            wanted = []
            for number, (x, y, _, _, scale) in enumerate(self.outputs):
                wanted += [f'output.{number + 1}.scale.{scale}', f'output.{number + 1}.position.{x},{y}']
            subprocess.run(['kscreen-doctor', *wanted], env=dict(self.env, QT_QPA_PLATFORM='wayland'),
                           stdout=self.log, stderr=self.log, check=True, timeout=20)
            time.sleep(1)
        self.input = KWinInput(str(self.runtime / 'ferestre-test'))

    def shot(self, path):
        import gi
        gi.require_version('Gio', '2.0')
        from gi.repository import Gio, GLib
        bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        # A file and not a pipe: KWin gives up on a pipe that is read slowly.
        with tempfile.TemporaryFile() as file:
            fds = Gio.UnixFDList.new()
            handle = fds.append(file.fileno())
            reply, _ = bus.call_with_unix_fd_list_sync(
                'org.kde.KWin', '/org/kde/KWin/ScreenShot2', 'org.kde.KWin.ScreenShot2',
                'CaptureWorkspace', GLib.Variant('(a{sv}h)', ({}, handle)), None,
                Gio.DBusCallFlags.NONE, 10000, fds)
            info = reply.unpack()[0]
            size = info['stride'] * info['height']
            until('the picture', lambda: os.fstat(file.fileno()).st_size >= size)
            file.seek(0)
            data = file.read(size)
        image = Image.frombuffer('RGBA', (info['width'], info['height']), data, 'raw', 'BGRA',
                                 info['stride'], 1).convert('RGB')
        image.save(path)
        return image


class Sway(Session):
    def start(self):
        from wayland_input import WlrootsInput
        found = self.runtime / 'session-env'
        config = self.runtime / 'sway.conf'
        lines = ['xwayland force', f'exec env -0 > {found}']
        for number, (x, y, _, _, scale) in enumerate(self.outputs):
            lines.append(f'output HEADLESS-{number + 1} mode {self.pixels[number][0]}x{self.pixels[number][1]} position {x} {y} scale {scale}')
        config.write_text('\n'.join(lines) + '\n')
        self.spawn(['sway', '--config', str(config)], WLR_BACKENDS='headless',
                   WLR_HEADLESS_OUTPUTS=str(len(self.scales)), WLR_LIBINPUT_NO_DEVICES='1',
                   WLR_RENDERER=self.args.wlr_renderer)
        self.session_env(found)
        self.input = WlrootsInput(str(self.runtime / self.env['WAYLAND_DISPLAY']))

    def shot(self, path):
        subprocess.run(['grim', '-s', '1', str(path)], env=self.env, check=True, timeout=20)
        return Image.open(path).convert('RGB')


class Gnome(Session):
    """Input goes through Mutter's own remote desktop interface."""

    def start(self):
        import gi
        gi.require_version('Gio', '2.0')
        from gi.repository import Gio, GLib
        self.GLib, self.Gio = GLib, Gio
        # GNOME Shell does not start without a system bus. This one is private
        # and has nobody on it.
        self.env['DBUS_SYSTEM_BUS_ADDRESS'] = subprocess.check_output(
            ['dbus-daemon', '--session', '--fork', '--print-address=1'], text=True).strip()
        monitors = []
        for width, height in self.pixels:
            monitors += ['--virtual-monitor', f'{width}x{height}']
        self.spawn(['gnome-shell', '--headless', '--unsafe-mode', '--wayland-display', 'ferestre-test',
                    *monitors])
        self.env['WAYLAND_DISPLAY'] = 'ferestre-test'
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        until('GNOME Shell', lambda: self.owned('org.gnome.Shell.Screenshot')
              and self.owned('org.gnome.Mutter.RemoteDesktop'), 60)
        display = until('XWayland', lambda: re.search(
            r'public X11 display (:\d+)', Path(self.log.name).read_text(errors='replace')), 20)
        self.env['DISPLAY'] = display[1]
        self.env['XAUTHORITY'] = str(until('its authority file', lambda: next(
            self.runtime.glob('.mutter-Xwaylandauth*'), None)))
        if self.scales != [1]:
            self.scale_outputs()
        # Tells X11 programs the scale to use, as in a full GNOME session.
        self.spawn(['/usr/libexec/gsd-xsettings'])
        time.sleep(1)
        self.remote = self.call('org.gnome.Mutter.RemoteDesktop', '/org/gnome/Mutter/RemoteDesktop',
                                'org.gnome.Mutter.RemoteDesktop', 'CreateSession')[0]
        self.notify('Start')
        # The overview is open after login, and covers everything.
        self.call('org.gnome.Shell', '/org/gnome/Shell', 'org.gnome.Shell', 'Eval', '(s)',
                  'Main.overview.hide()')
        time.sleep(1)

    def owned(self, name):
        return self.call('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus',
                         'NameHasOwner', '(s)', name)[0]

    def call(self, name, path, interface, method, kinds=None, *values):
        body = self.GLib.Variant(kinds, values) if kinds else None
        return self.bus.call_sync(name, path, interface, method, body, None,
                                  self.Gio.DBusCallFlags.NONE, 15000, None).unpack()

    def scale_outputs(self):
        where = ('org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
                 'org.gnome.Mutter.DisplayConfig')
        serial, monitors, _, _ = self.call(*where, 'GetCurrentState')
        monitors.sort(key=lambda monitor: monitor[0][0])
        layout = []
        for (x, y, _, _, scale), monitor in zip(self.outputs, monitors):
            mode = next(m for m in monitor[1] if m[6].get('is-current'))
            layout.append((x, y, float(scale), 0, x == 0, [(monitor[0][0], mode[0], {})]))
        self.call(*where, 'ApplyMonitorsConfig', '(uua(iiduba(ssa{sv}))a{sv})', serial, 1, layout, {})
        time.sleep(1)

    def notify(self, method, kinds=None, *values):
        self.call('org.gnome.Mutter.RemoteDesktop', self.remote,
                  'org.gnome.Mutter.RemoteDesktop.Session', method, kinds, *values)

    def move(self, x, y):
        # The screen's own barriers and scales change a relative motion, so
        # look where it ended up and correct it. The first motion is for a
        # pointer that is there already: see click.
        self.nudge(-4, 4)
        for _ in range(10):
            ok, place = self.call('org.gnome.Shell', '/org/gnome/Shell', 'org.gnome.Shell', 'Eval',
                                  '(s)', 'global.get_pointer()')
            now = json.loads(place)
            if max(abs(now[0] - x), abs(now[1] - y)) <= 1:
                return
            self.nudge(x - now[0], y - now[1])
            time.sleep(.02)
        raise RuntimeError(f'the pointer is at {now}, not at {x}, {y}')

    def nudge(self, dx, dy):
        self.notify('NotifyPointerMotionRelative', '(dd)', float(dx), float(dy))

    def button(self, down):
        self.notify('NotifyPointerButton', '(ib)', 0x110, bool(down))

    def key(self, name, down):
        self.notify('NotifyKeyboardKeycode', '(ub)', KEYS[name], bool(down))

    def shot(self, path):
        ok, _ = self.call('org.gnome.Shell.Screenshot', '/org/gnome/Shell/Screenshot',
                          'org.gnome.Shell.Screenshot', 'Screenshot', '(bbs)', False, False, str(path))
        if not ok:
            raise RuntimeError('GNOME took no screenshot')
        return Image.open(path).convert('RGB')


class X11(Session):
    """Xvfb and a window manager. Input goes through the XTEST extension."""

    def start(self):
        from Xlib import X, display
        from Xlib.ext import xtest
        read, write = os.pipe()
        self.children.append(subprocess.Popen(
            ['Xvfb', '-displayfd', str(write), '-screen', '0', f'{self.size[0]}x{self.size[1]}x24',
             '-nolisten', 'tcp', '-noreset'], pass_fds=[write], stdout=self.log, stderr=self.log,
            start_new_session=True))
        os.close(write)
        self.env['DISPLAY'] = ':' + os.fdopen(read).readline().strip()
        if len(self.outputs) > 1:
            for number, (x, y, width, height, _) in enumerate(self.outputs):
                subprocess.run(['xrandr', '--setmonitor', f'TEST-{number + 1}',
                                f'{width}/{width}x{height}/{height}+{x}+{y}',
                                'screen' if number == 0 else 'none'], env=self.env, check=True)
        self.spawn([self.args.window_manager])
        time.sleep(1)
        self.x, self.xtest = display.Display(self.env['DISPLAY']), xtest
        self.X = X

    def fake(self, kind, detail=0, x=0, y=0):
        self.xtest.fake_input(self.x, kind, detail=detail, x=x, y=y)
        self.x.sync()

    def move(self, x, y):
        self.fake(self.X.MotionNotify, x=int(x), y=int(y))

    def nudge(self, dx, dy):
        self.fake(self.X.MotionNotify, 1, int(dx), int(dy))

    def button(self, down):
        self.fake(self.X.ButtonPress if down else self.X.ButtonRelease, 1)

    def key(self, name, down):
        self.fake(self.X.KeyPress if down else self.X.KeyRelease, KEYS[name] + 8)

    def shot(self, path):
        subprocess.run(['import', '-window', 'root', str(path)], env=self.env, check=True, timeout=20)
        return Image.open(path).convert('RGB')


SESSIONS = {'kwin': KWin, 'sway': Sway, 'gnome': Gnome, 'x11': X11}


class Game:
    def __init__(self, session, args, runtime, bar_dir, name='game', options=()):
        self.path = runtime / f'{name}.log'
        self.path.touch()
        env = {'FERESTRE_BAR_DIR': str(bar_dir)} if bar_dir else {}
        self.child = session.spawn(['wine', str(args.game), f'Z:{self.path}', *map(str, options)], **env)
        until('the game', lambda: any(kind == 'ready' for _, kind, _ in self.lines()), 60)

    def lines(self, start=0, end=None):
        with self.path.open() as file:
            file.seek(start)
            data = file.read() if end is None else file.read(end - start)
        rows = [line.split(' ', 2) for line in data.splitlines()]
        return [(int(row[0]), row[1], row[2]) for row in rows if len(row) == 3]

    def mark(self):
        return self.path.stat().st_size

    def state(self, kind):
        values = [value for _, name, value in self.lines() if name == kind]
        return values[-1] if values else None


class Overlay:
    def __init__(self, session, args, bar_dir):
        command = [str(args.overlay), '--bar-dir', str(bar_dir), '--title', 'Ferestre test game']
        if args.keep_focus:
            command += ['--input', 'keep-focus']
        if args.backend != 'auto':
            command += ['--backend', args.backend]
        env = dict(session.env, **dict(pair.split('=', 1) for pair in args.overlay_env))
        self.child = subprocess.Popen(command, env=env, stdin=subprocess.PIPE, text=True,
                                      stdout=subprocess.PIPE, stderr=session.log, start_new_session=True)
        session.children.append(self.child)
        self.events = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()
        self.seen = []
        self.ready = self.wait('ready', 20)

    def read(self):
        for line in self.child.stdout:
            self.events.put(json.loads(line))

    def send(self, command):
        self.child.stdin.write(command + '\n')
        self.child.stdin.flush()

    def wait(self, kind, timeout=7.0):
        end = time.monotonic() + timeout
        while True:
            try:
                event = self.events.get(timeout=max(end - time.monotonic(), .001))
            except queue.Empty:
                raise TimeoutError(f'the overlay did not say "{kind}"; it said {self.seen[-3:]}')
            self.seen.append(event)
            if event['event'] == kind:
                return event
            if event['event'] in ('refused', 'unavailable'):
                raise RuntimeError(f'the overlay said {event}')


class Test:
    def __init__(self, args, session, runtime):
        self.args, self.session, self.runtime = args, session, runtime
        self.checks = []
        self.notes = {}

    def check(self, name, good, detail=''):
        self.checks.append({'check': name, 'ok': bool(good), 'detail': str(detail)})
        print(f'{"ok  " if good else "FAIL"} {name}{": " + str(detail) if detail != "" else ""}', flush=True)
        return good

    # Input, as a person would make it.

    def tap(self, key):
        self.session.key(key, True)
        time.sleep(.03)
        self.session.key(key, False)
        time.sleep(.03)

    def click(self, x=None, y=None):
        if x is not None:
            self.session.move(x, y)
        else:
            # A hand moves the mouse a little before it clicks. Without that,
            # XWayland can still have the place the game last put the pointer.
            self.session.nudge(2, 0)
            self.session.nudge(-2, 0)
        time.sleep(.05)
        self.session.button(True)
        time.sleep(.03)
        self.session.button(False)
        time.sleep(.03)

    def to_pointer(self, box):
        """The middle of a box the overlay reported, in pointer coordinates."""
        x, y = box[0] + box[2] / 2, box[1] + box[3] / 2
        if self.overlay.ready['backend'] == 'layer-shell' or self.args.session == 'x11':
            return x, y
        # From XWayland's pixels to the compositor's, on the output it is on.
        for (left, top, width, height), output in zip(self.x_outputs, self.session.outputs):
            if left <= x < left + width and top <= y < top + height:
                return (output[0] + (x - left) * output[2] / width,
                        output[1] + (y - top) * output[3] / height)
        raise RuntimeError(f'{box} is on no output')

    def read_x_outputs(self):
        from Xlib import display
        os.environ['XAUTHORITY'] = self.session.env.get('XAUTHORITY', '')
        self.x = display.Display(self.session.env['DISPLAY'])
        monitors = self.x.screen().root.xrandr_get_monitors().monitors
        rects = sorted((m.x, m.y, m.width_in_pixels, m.height_in_pixels) for m in monitors)
        self.notes['x11_outputs'] = rects
        return rects

    def game_holds_pointer(self):
        """Whether another client has grabbed the pointer, as ClipCursor does."""
        from Xlib import X
        status = self.x.screen().root.grab_pointer(
            True, 0, X.GrabModeAsync, X.GrabModeAsync, X.NONE, X.NONE, X.CurrentTime)
        if status == X.GrabSuccess:
            self.x.ungrab_pointer(X.CurrentTime)
        self.x.sync()
        return status == X.AlreadyGrabbed

    def windows(self, name):
        """The windows in a property of the root window."""
        value = self.x.screen().root.get_full_property(self.x.intern_atom(name), 0)
        return [window for window in value.value if window] if value else []

    def activate(self, window):
        """What a taskbar does."""
        from Xlib import X, protocol
        message = protocol.event.ClientMessage(
            window=self.x.create_resource_object('window', window),
            client_type=self.x.intern_atom('_NET_ACTIVE_WINDOW'), data=(32, [2, 0, 0, 0, 0]))
        self.x.screen().root.send_event(
            message, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
        self.x.sync()

    def takes_pointer(self):
        """The same, for a game that does so on a click."""
        for _ in range(5):
            if self.game_holds_pointer():
                return True
            self.click()
            time.sleep(.3)
        return False

    # What the game saw.

    def got(self, start, kind, value):
        return any(k == kind and v.startswith(value) for _, k, v in self.game.lines(start))

    def game_reacts(self, name, key, code):
        start = self.game.mark()
        self.tap(key)
        self.click()
        try:
            until(name, lambda: self.got(start, 'key', f'{code} down') and self.got(start, 'key', f'{code} up')
                  and self.got(start, 'button', 'left down') and self.got(start, 'button', 'left up'), 2)
            return self.check(name, True)
        except TimeoutError:
            return self.check(name, False, [r[1:] for r in self.game.lines(start)][:12])

    def paused(self):
        with (self.bar_dir / 'input').open('rb') as file:
            data = file.read()
        paused, _, beat = struct.unpack_from('<IIQ', data, 8)
        return paused == 1 and time.monotonic_ns() - beat < 250_000_000

    def pressed(self, label, act):
        act()
        try:
            return self.overlay.wait('pressed', 2)['button'] == label
        except TimeoutError:
            return False

    def picture(self, name, opened):
        image = self.session.shot(self.args.out / f'{name}.png')
        x, y = self.to_pointer(opened['panel'])
        # Below the buttons, where the panel is plain.
        output = next(o for o in self.session.outputs if o[0] <= x < o[0] + o[2])
        scale = image.width / self.session.size[0]
        at = lambda px, py: image.getpixel((round(px * scale), round(py * scale)))
        panel, beside = at(x, y + 40), at(output[0] + output[2] * .3, output[1] + output[3] * .5)
        near = lambda a, b: all(abs(p - q) < 40 for p, q in zip(a, b))
        return self.check(f'{name}: the panel is over the game', near(panel, (29, 32, 39))
                          and beside[0] > 120 and beside[1] < 40 and near(beside, (beside[0], 0, beside[0])),
                          f'panel {panel}, game {beside}')

    def cycle(self, number, how):
        name = f'cycle {number + 1} ({how})'
        self.game_reacts(f'{name}: the game has the input before', 'a', '41')
        place_before = self.game.state('move')
        start = self.game.mark()
        began = time.monotonic()
        self.overlay.send('open')
        opened = self.overlay.wait('opened')
        self.notes.setdefault('open_ms', []).append(round((time.monotonic() - began) * 1000))
        self.notes['opened'] = opened
        time.sleep(.05)
        now_open = self.game.mark()  # Nothing has moved the pointer yet.
        good = self.check(f'{name}: the controller is paused', self.paused())
        if number < 2 or number == self.args.cycles - 1:
            time.sleep(.3)
            self.picture(f'open-{number + 1}', opened)
        self.tap('b')
        place = self.to_pointer(opened['buttons']['Audio'])
        self.check(f'{name}: the first click reaches the panel',
                   self.pressed('Audio', lambda: self.click(*place)))
        self.tap('tab')
        self.check(f'{name}: the keyboard reaches the panel',
                   self.pressed('Performance', lambda: self.tap('space')))
        closing = self.game.mark()
        if how == 'escape':
            self.tap('esc')
        elif how == 'resume':
            self.click(*self.to_pointer(opened['buttons']['Resume']))
        elif how == 'enter':
            # Tab goes from the last button round to Resume.
            self.tap('tab')
            self.tap('enter')
        else:
            x, y = self.to_pointer(opened['panel'])
            output = next(o for o in self.session.outputs if o[0] <= x < o[0] + o[2])
            self.click(output[0] + output[2] * .3, output[1] + output[3] * .5)
        try:
            closed = self.overlay.wait('closed')
        except TimeoutError as error:
            self.check(f'{name}: it closes', False, error)
            raise
        want = {'enter': 'resume'}.get(how, how)
        self.check(f'{name}: it closes', closed['reason'] == want, closed['reason'])
        self.check(f'{name}: the game is active again', closed['game_active'],
                   'after asking' if closed['asked_for_focus'] else '')
        time.sleep(.25)
        rows = self.game.lines(start)
        leaks = [row[1:] for row in rows if row[1] in INPUT]
        self.check(f'{name}: no key or click reached the game', not leaks, leaks[:10] or '')
        # Up to the last key or click, which moves the pointer once more.
        # Windows repeats WM_MOUSEMOVE without any motion; that is not a leak.
        # With --keep-focus the game stays in front, and can ask for the
        # pointer's place. That is the price of it; see the overlay's --input.
        motion = ('raw-move',) if self.args.keep_focus else ('raw-move', 'cursor')
        moved = [row[1:] for row in self.game.lines(now_open, closing)
                 if row[1] in motion or (row[1] == 'move' and row[2] != place_before)]
        self.check(f'{name}: no motion reached the game while open', not moved, moved[:5] or '')
        self.notes.setdefault('motion_on_open', []).append(
            [value for _, kind, value in self.game.lines(start, now_open) if kind == 'raw-move'])
        self.notes.setdefault('motion_on_return', []).append(
            [value for _, kind, value in self.game.lines(closing) if kind == 'raw-move'])
        for kind in ('active', 'minimized'):
            self.notes.setdefault(f'{kind}_changes', []).append(
                [value for _, k, value in rows if k == kind])
        self.check(f'{name}: the controller is back', not self.paused())
        self.game_reacts(f'{name}: the game has the input after', 'c', '43')

    def held_key(self):
        """A key held while the panel opens must not stay down in the game."""
        self.session.key('w', True)
        until('W in the game', lambda: self.game.lines()[-1] and self.got(0, 'async', '57 down'), 2)
        self.overlay.send('open')
        self.overlay.wait('opened')
        time.sleep(.2)
        self.session.key('w', False)
        time.sleep(.2)
        self.overlay.send('close')
        self.overlay.wait('closed')
        time.sleep(.4)
        last = [v for _, k, v in self.game.lines() if k == 'async' and v.startswith('57')][-1]
        self.check('a key held while opening is up afterwards', last == '57 up', last)

    def crash(self):
        """The game gets its input back from a panel that was killed."""
        self.overlay.send('open')
        self.overlay.wait('opened')
        os.killpg(self.overlay.child.pid, signal.SIGKILL)
        self.overlay.child.wait()
        time.sleep(1.1)
        self.game_reacts('after a crash the game has the input', 'a', '41')
        self.check('after a crash the pause has expired', not self.paused())
        self.overlay = Overlay(self.session, self.args, self.bar_dir)

    def other_window(self):
        """Another program's window in front: the panel must not open."""
        game = self.windows('_NET_ACTIVE_WINDOW')
        before = self.windows('_NET_CLIENT_LIST')
        other = Game(self.session, self.args, self.runtime, None, 'other')
        new = until('the other window', lambda: [
            w for w in self.windows('_NET_CLIENT_LIST') if w not in before], 5)
        time.sleep(1)
        if self.windows('_NET_ACTIVE_WINDOW') == game:
            # GNOME leaves a new window behind the one in use. Switch to it.
            self.activate(new[0])
        until('the other window in front', lambda: self.windows('_NET_ACTIVE_WINDOW') == new[:1]
              and other.state('foreground') == '1', 5)
        self.session.shot(self.args.out / 'other.png')
        self.overlay.send('open')
        try:
            self.overlay.wait('opened', 2.5)
            self.check('it does not open over another program', False)
        except RuntimeError as error:
            self.check('it does not open over another program', "not this game's" in str(error), error)
        except TimeoutError as error:
            self.check('it does not open over another program', False, error)
        os.killpg(other.child.pid, signal.SIGTERM)
        subprocess.run(['pkill', '-f', 'other.log'], check=False)
        time.sleep(1)

    def game_exit(self):
        self.click()
        time.sleep(.5)
        self.overlay.send('open')
        self.overlay.wait('opened')
        subprocess.run(['pkill', '-KILL', '-f', 'game.log'], check=False)
        try:
            closed = self.overlay.wait('closed', 5)
            self.check('it closes when the game ends', closed['reason'] == 'game-gone', closed['reason'])
        except TimeoutError as error:
            self.check('it closes when the game ends', False, error)

    def run(self):
        self.bar_dir = self.runtime / 'ferestre' / 'bar' / 'test-launch'
        self.bar_dir.mkdir(parents=True, mode=0o700)
        (self.bar_dir / 'input').write_bytes(b'FBIN' + struct.pack('<I', 1) + bytes(56))
        self.session.start()
        self.x_outputs = self.read_x_outputs()
        subprocess.run(['wine', 'wineboot', '-i'], env=self.session.env, stdout=self.session.log,
                       stderr=self.session.log, check=True, timeout=180)
        place = self.args.monitor
        if self.args.session == 'x11' and place:
            # Wine does not see the outputs xrandr --setmonitor makes up.
            place = ','.join(map(str, self.session.outputs[place][:4]))
        options = [place, *self.args.game_options]
        self.game = Game(self.session, self.args, self.runtime, self.bar_dir, options=options)
        self.notes['game_monitor'] = self.game.state('monitor')
        output = self.session.outputs[self.args.monitor]
        middle = (output[0] + output[2] / 2, output[1] + output[3] / 2)
        time.sleep(1)
        self.session.move(*middle)
        self.click()
        self.tap('a')
        time.sleep(.5)
        self.session.shot(self.args.out / 'before.png')
        self.check('the game is in front', self.game.state('foreground') == '1')
        self.check('the game holds the pointer', self.takes_pointer())
        self.overlay = Overlay(self.session, self.args, self.bar_dir)
        want = self.args.expect_backend or ('x11' if self.args.session in ('gnome', 'x11') else 'layer-shell')
        self.check('the display method', self.overlay.ready['backend'] == want, self.overlay.ready['backend'])
        ways = ('escape', 'resume', 'outside', 'enter')
        for number in range(self.args.cycles):
            self.cycle(number, ways[number % len(ways)])
            if number == 0:
                self.check('the game holds the pointer again', self.takes_pointer())
        self.session.shot(self.args.out / 'after.png')
        if self.args.extras:
            for extra in (self.held_key, self.crash, self.other_window, self.game_exit):
                try:
                    extra()
                except (TimeoutError, RuntimeError) as error:
                    self.check(extra.__name__, False, error)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--session', choices=SESSIONS, required=True)
    parser.add_argument('--overlay', type=Path, required=True)
    parser.add_argument('--game', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--cycles', type=int, default=20)
    parser.add_argument('--scales', default='1', help='one output per scale, such as 1,2')
    parser.add_argument('--monitor', type=int, default=0, help='the output the game covers, from 0')
    parser.add_argument('--game-options', nargs='*', default=[], choices=['look', 'd3d9'])
    parser.add_argument('--backend', default='auto', choices=['auto', 'layer-shell', 'x11'])
    parser.add_argument('--expect-backend')
    parser.add_argument('--keep-focus', action='store_true', help='see --input in the overlay')
    parser.add_argument('--overlay-env', nargs='*', default=[], metavar='NAME=VALUE')
    parser.add_argument('--window-manager', default='openbox')
    parser.add_argument('--wlr-renderer', default='pixman')
    parser.add_argument('--extras', action='store_true', help='also crash, another window, game exit')
    args = parser.parse_args()
    if 'FERESTRE_OVERLAY_SESSION' not in os.environ:
        # A session bus and runtime directory of its own, before anything else.
        runtime = Path(f'/tmp/overlay-{os.getpid()}')
        runtime.mkdir(mode=0o700)
        (runtime / 'home').mkdir()
        env = dict(os.environ, FERESTRE_OVERLAY_SESSION=str(runtime), XDG_RUNTIME_DIR=str(runtime),
                   HOME=str(runtime / 'home'), WINEDEBUG='-all', WINEDLLOVERRIDES='mscoree,mshtml=')
        return subprocess.call(['dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    args.scales = [float(s) if '.' in s else int(s) for s in args.scales.split(',')]
    args.out.mkdir(parents=True, exist_ok=True)
    runtime = Path(os.environ['FERESTRE_OVERLAY_SESSION'])
    with (args.out / 'session.log').open('w') as log:
        session = SESSIONS[args.session](args, runtime, log)
        test = Test(args, session, runtime)
        try:
            test.run()
        except Exception as error:  # Still write down what was found so far.
            import traceback
            traceback.print_exc()
            test.check('the run finished', False, f'{type(error).__name__}: {error}')
            try:
                session.shot(args.out / 'failure.png')
            except Exception:
                pass
        finally:
            subprocess.run(['pkill', 'wineserver'], check=False)
            session.finish()
    for name in ('game.log', 'other.log'):
        if (runtime / name).exists():
            shutil.copy(runtime / name, args.out / name)
    failed = [c for c in test.checks if not c['ok']]
    (args.out / 'report.json').write_text(json.dumps(
        {'session': args.session, 'arguments': sys.argv[1:], 'failed': len(failed),
         'checks': test.checks, 'notes': test.notes}, indent=1, default=str))
    print(f'{args.session}: {len(test.checks) - len(failed)} of {len(test.checks)} checks passed')
    print('\n'.join(f'  {name}: {json.dumps(value, default=str)}' for name, value in test.notes.items()))
    return 1 if failed or not test.checks else 0


if __name__ == '__main__':
    raise SystemExit(main())
