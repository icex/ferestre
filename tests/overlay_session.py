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
import mmap
import os
from pathlib import Path
import pwd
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

HERE = Path(__file__).resolve().parent / 'overlay'
sys.path.insert(0, str(HERE))

from PIL import Image

# evdev codes, and the Windows virtual keys the game logs for them.
KEYS = {'esc': 1, 'tab': 15, 'enter': 28, 'a': 30, 'space': 57, 'b': 48, 'c': 46, 'w': 17,
        'left': 105, 'ctrl': 29}
WIDTH, HEIGHT = 1280, 720
# How much longer to wait for everything, for a busy machine.
SLOW = float(os.environ.get('SLOW', 1))
# What must never reach the game while the panel is open.
INPUT = ('key', 'char', 'button', 'raw-key', 'raw-button', 'async')


def rest(seconds):
    time.sleep(seconds * SLOW)


def until(what, check, timeout=5.0):
    end = time.monotonic() + timeout * SLOW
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
        for name in ('DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'SWAYSOCK'):
            self.env.pop(name, None)
        # GNOME Shell does not start without a system bus, and the overlay
        # listens to logind there. This one is private and has nobody on it.
        self.env['DBUS_SYSTEM_BUS_ADDRESS'] = subprocess.check_output(
            ['dbus-daemon', '--session', '--fork', '--print-address=1'], text=True).strip()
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
            if name in ('DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'SWAYSOCK'):
                self.env[name] = value

    def move(self, x, y):
        self.input.absolute(x, y, self.size)

    def nudge(self, dx, dy):
        self.input.relative(dx, dy)

    def button(self, down):
        self.input.button(down)

    def key(self, name, down):
        self.input.key(KEYS[name], down)

    def switch(self, window):
        """Goes to another X11 window, as the player would with a taskbar."""
        from Xlib import X, display, protocol
        x = display.Display(self.env['DISPLAY'])
        message = protocol.event.ClientMessage(
            window=x.create_resource_object('window', window),
            client_type=x.intern_atom('_NET_ACTIVE_WINDOW'), data=(32, [2, 0, 0, 0, 0]))
        x.screen().root.send_event(
            message, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
        x.sync()
        x.close()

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
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass


class KWin(Session):
    own_sizes = False
    free = {'KWIN_WAYLAND_NO_PERMISSION_CHECKS': '1'}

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
                   KWIN_SCREENSHOT_NO_PERMISSION_CHECKS='1', **self.free)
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

    def switch_native(self):
        """With a KWin script, as X11 cannot ask for a Wayland window."""
        self.script('workspace.activeWindow = workspace.windowList().find('
                    'w => w.caption === "Ferestre test window");')

    def script(self, text):
        self.scripts = getattr(self, 'scripts', 0) + 1
        script = self.runtime / f'script-{self.scripts}.js'
        script.write_text(text)
        for call in (('/Scripting', 'org.kde.kwin.Scripting.loadScript', f'string:{script}'),
                     ('/Scripting', 'org.kde.kwin.Scripting.start')):
            subprocess.run(['dbus-send', '--session', '--print-reply', '--dest=org.kde.KWin', *call],
                           env=self.env, stdout=self.log, check=True, timeout=20)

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
        # QImage's formats RGBX8888, RGBA8888 and the premultiplied one, which
        # KWin 6.8 gives. Earlier ones have blue first.
        order = 'RGBA' if info['format'] in (16, 17, 18) else 'BGRA'
        image = Image.frombuffer('RGBA', (info['width'], info['height']), data, 'raw', order,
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

    def switch(self, window):
        """To the workspace it is on: Sway does not let a program choose."""
        subprocess.run(['swaymsg', f'[id={window}]', 'focus'], env=self.env, check=True,
                       stdout=self.log, timeout=20)

    def switch_native(self):
        self.workspace(2)

    def workspace(self, number):
        subprocess.run(['swaymsg', 'workspace', str(number)], env=self.env, check=True,
                       stdout=self.log, timeout=20)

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

    def switch_native(self):
        self.call('org.gnome.Shell', '/org/gnome/Shell', 'org.gnome.Shell', 'Eval', '(s)',
                  'Main.activateWindow(global.get_window_actors().map(a => a.meta_window)'
                  '.find(w => w.title === "Ferestre test window"))')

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
    def __init__(self, session, args, runtime, bar_dir, name='game', options=(), wine=None, **env):
        self.path = runtime / f'{name}.log'
        self.path.touch()
        if bar_dir:
            env['FERESTRE_BAR_DIR'] = str(bar_dir)
        self.child = session.spawn([wine or args.wine, str(args.game), f'Z:{self.path}', *map(str, options)], **env)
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
    def __init__(self, session, args, bar_dir, **more):
        command = [str(args.overlay), '--bar-dir', str(bar_dir), '--title', 'Ferestre test game']
        if args.keep_focus:
            command += ['--input', 'keep-focus']
        if args.backend != 'auto':
            command += ['--backend', args.backend]
        env = dict(session.env, **more, **dict(pair.split('=', 1) for pair in args.overlay_env))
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
        end = time.monotonic() + timeout * SLOW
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


class Heartbeat:
    """Watches the input file as Wine does, and keeps the greatest age the
    heartbeat had while the controller was paused."""

    def __init__(self, path):
        with path.open('rb') as file:
            self.data = mmap.mmap(file.fileno(), 64, prot=mmap.PROT_READ)
        self.oldest, self.running = 0, True
        self.thread = threading.Thread(target=self.watch, daemon=True)
        self.thread.start()

    def watch(self):
        while self.running:
            paused, _, beat = struct.unpack_from('<IIQ', self.data, 8)
            # The time first would count a wait between the two reads.
            now = time.monotonic_ns()
            if paused and struct.unpack_from('<IIQ', self.data, 8) == (paused, 0, beat):
                self.oldest = max(self.oldest, (now - beat) / 1e6)
            time.sleep(.002)

    def stop(self):
        self.running = False
        self.thread.join()
        return self.oldest


class Test:
    def __init__(self, args, session, runtime):
        self.args, self.session, self.runtime = args, session, runtime
        self.ferestre_wine = '/' in args.wine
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
        self.point(x, y)
        self.press()

    def point(self, x=None, y=None):
        if x is not None:
            self.session.move(x, y)
        else:
            # A hand moves the mouse a little before it clicks. Without that,
            # XWayland can still have the place the game last put the pointer.
            self.session.nudge(2, 0)
            self.session.nudge(-2, 0)
        time.sleep(.05)

    def press(self):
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

    def let_go(self, start):
        """Whether the game itself finds everything up again. It looks a little
        after the message that says so."""
        states = dict(value.split() for _, kind, value in self.game.lines(start) if kind == 'async')
        return set(states.values()) <= {'up'}

    def game_reacts(self, name, key, code):
        start = self.game.mark()
        self.tap(key)
        self.click()
        nudged = time.monotonic()

        def reacted():
            nonlocal nudged
            if self.ferestre_wine and time.monotonic() - nudged > .5:
                # That Wine now and then gives a game the end of a click only
                # with the next event, whether there is a bar or not.
                nudged = time.monotonic()
                self.session.nudge(1, 0)
                self.session.nudge(-1, 0)
            return (self.got(start, 'key', f'{code} down') and self.got(start, 'key', f'{code} up')
                    and self.got(start, 'button', 'left down') and self.got(start, 'button', 'left up')
                    and self.let_go(start))
        try:
            until(name, reacted, 2)
            return self.check(name, True)
        except TimeoutError:
            return self.check(name, False, [r[1:] for r in self.game.lines(start)][:12])

    def pause_state(self):
        """The paused word as it is, and how old the heartbeat is, in ms."""
        with (self.bar_dir / 'input').open('rb') as file:
            data = file.read()
        paused, _, beat = struct.unpack_from('<IIQ', data, 8)
        return paused, (time.monotonic_ns() - beat) / 1e6

    def closed(self, timeout=7.0):
        """Waits for the panel to close. The controller must be back by then,
        and not only once the heartbeat is too old."""
        event = self.overlay.wait('closed', timeout)
        paused, age = self.pause_state()
        self.check(f'the controller is back at once ({event["reason"]})', paused == 0,
                   f'paused {paused}, heartbeat {age:.0f} ms old')
        return event

    def pressed(self, label, act):
        act()
        try:
            return self.overlay.wait('pressed', 2)['button'] == label
        except TimeoutError:
            return False

    def picture(self, name, opened):
        """It fades in, which takes longer the first time."""
        end = time.monotonic() + 1.5 * SLOW
        while True:
            good, detail = self.look(name, opened)
            if good or time.monotonic() > end:
                return self.check(f'{name}: the panel is over the game', good, detail)
            time.sleep(.1)

    def look(self, name, opened):
        image = self.session.shot(self.args.out / f'{name}.png')
        # Between the first button and the edge, where the bar is plain.
        left, top, width, height = opened['panel']
        x, y = self.to_pointer([left, top + height // 2, 8 * opened['scale'], 0])
        output = next(o for o in self.session.outputs if o[0] <= x < o[0] + o[2])
        scale = image.width / self.session.size[0]
        at = lambda px, py: image.getpixel((round(px * scale), round(py * scale)))
        panel, beside = at(x, y), at(output[0] + output[2] * .04, output[1] + output[3] * .5)
        near = lambda a, b: all(abs(p - q) < 40 for p, q in zip(a, b))
        return (near(panel, (28, 28, 30)) and beside[0] > 120 and beside[1] < 40
                and near(beside, (beside[0], 0, beside[0])), f'panel {panel}, game {beside}')

    def cycle(self, number, how):
        name = f'cycle {number + 1} ({how})'
        self.game_reacts(f'{name}: the game has the input before', 'a', '41')
        place_before = self.game.state('move')
        start = self.game.mark()
        began = time.monotonic()
        beats = Heartbeat(self.bar_dir / 'input')
        self.overlay.send('open')
        opened = self.overlay.wait('opened')
        self.notes.setdefault('open_ms', []).append(round((time.monotonic() - began) * 1000))
        self.notes['opened'] = opened
        time.sleep(.05)
        now_open = self.game.mark()  # Nothing has moved the pointer yet.
        self.check(f'{name}: the controller is paused', self.pause_state()[0] == 1)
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
        # Moving there is still something the game must not see. Closing the
        # panel ends that, so what follows is only the key or button.
        if how == 'resume':
            self.point(*self.to_pointer(opened['buttons']['Back to game']))
        elif how == 'outside':
            x, y = self.to_pointer(opened['panel'])
            output = next(o for o in self.session.outputs if o[0] <= x < o[0] + o[2])
            self.point(output[0] + output[2] * .04, output[1] + output[3] * .5)
        time.sleep(.1)
        closing = self.game.mark()
        if how == 'escape':
            self.tap('esc')
        elif how == 'enter':
            # Performance, Audio, Games, Session, and Back to game at the start of the bar.
            for _ in range(4):
                self.tap('left')
            self.tap('enter')
        else:
            self.press()
        try:
            closed = self.overlay.wait('closed')
        except TimeoutError as error:
            self.check(f'{name}: it closes', False, error)
            raise
        paused, _ = self.pause_state()
        self.check(f'{name}: the controller is back', paused == 0, f'paused {paused}')
        age = beats.stop()
        self.notes.setdefault('heartbeat_ms', []).append(round(age))
        self.check(f'{name}: the heartbeat was fresh all the time', 0 < age < 250, f'{age:.0f} ms')
        want = {'enter': 'resume'}.get(how, how)
        self.check(f'{name}: it closes', closed['reason'] == want, closed['reason'])
        focus = self.overlay.wait('focus')
        self.check(f'{name}: the game is active again', focus['game_active'],
                   'after asking' if focus['asked_for_focus'] else '')
        time.sleep(.25)
        rows = self.game.lines(start)
        leaks = [row[1:] for row in rows if row[1] in INPUT]
        self.check(f'{name}: no key or click reached the game', not leaks, leaks[:10] or '')
        # Up to the last key or click.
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
        self.closed()
        self.overlay.wait('focus')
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
        paused, age = self.pause_state()
        self.check('after a crash the pause has expired', paused == 0 or age > 1000,
                   f'paused {paused}, heartbeat {age:.0f} ms old')
        self.overlay = Overlay(self.session, self.args, self.bar_dir)

    def hang(self):
        """A panel that hangs gives the controller back, and one that goes on
        afterwards still closes."""
        self.overlay.send('open')
        self.overlay.wait('opened')
        os.kill(self.overlay.child.pid, signal.SIGSTOP)
        time.sleep(1.2)
        _, age = self.pause_state()
        os.kill(self.overlay.child.pid, signal.SIGCONT)
        self.check('a stopped panel no longer holds the controller', age > 1000, f'{age:.0f} ms')
        self.overlay.send('close')
        self.closed()
        self.overlay.wait('focus')

    def reopen(self):
        """Opened again right after closing: each close is still reported."""
        first = len(self.overlay.seen)
        self.overlay.send('open')
        self.overlay.wait('opened')
        self.overlay.send('close')
        time.sleep(.05)
        self.overlay.send('open')
        self.overlay.wait('opened')
        self.overlay.send('close')
        self.overlay.wait('focus')
        said = [event['event'] for event in self.overlay.seen[first:]
                if event['event'] != 'request']  # What the widgets ask of their workers.
        self.check('a quick close and open reports both',
                   said == ['opened', 'closed', 'opened', 'closed', 'focus'], said)

    def start_other(self):
        """Another program, on a workspace of its own on Sway."""
        before = self.windows('_NET_CLIENT_LIST')
        if self.args.session == 'sway':
            self.session.workspace(2)
        apart = {}
        if self.ferestre_wine:
            # That Wine does not switch between two programs in one prefix that
            # both confine the pointer, whether there is a bar or not.
            apart = {'wine': 'wine', 'WINEPREFIX': str(self.runtime / 'other-prefix'), 'WINEDLLPATH': ''}
        other = Game(self.session, self.args, self.runtime, None, 'other', **apart)
        window = until('the other window', lambda: [
            w for w in self.windows('_NET_CLIENT_LIST') if w not in before], 5)[0]
        time.sleep(1)
        if self.windows('_NET_ACTIVE_WINDOW') != [window]:
            # GNOME leaves a new window behind the one in use. Switch to it.
            self.session.switch(window)
        self.in_front(other, window)
        return other, window

    def in_front(self, program, window):
        until('the window in front', lambda: self.windows('_NET_ACTIVE_WINDOW') == [window]
              and program.state('foreground') == '1', 5)

    def other_window(self):
        """Another program's window in front: the panel must not open. If the
        player goes to one while it is open, it closes and leaves it alone."""
        game = self.windows('_NET_ACTIVE_WINDOW')[0]
        other, window = self.start_other()
        self.session.shot(self.args.out / 'other.png')
        self.overlay.send('open')
        try:
            self.overlay.wait('opened', 2.5)
            self.check('it does not open over another program', False)
        except RuntimeError as error:
            self.check('it does not open over another program', "not this game's" in str(error), error)
        except TimeoutError as error:
            self.check('it does not open over another program', False, error)
        try:
            self.session.switch(game)
            self.in_front(self.game, game)
            self.overlay.send('open')
            self.overlay.wait('opened')
            time.sleep(.5)
            self.session.switch(window)
            self.left_for('another window', lambda: self.windows('_NET_ACTIVE_WINDOW') == [window]
                          and other.state('foreground') == '1')
            start = other.mark()
            self.tap('a')
            time.sleep(.3)
            keys = [value for _, kind, value in other.lines(start) if kind == 'key']
            self.check('the other window has the keyboard', keys == ['41 down', '41 up'], keys)
        finally:
            os.killpg(other.child.pid, signal.SIGTERM)
            subprocess.run(['pkill', '-f', 'other.log'], check=False)
            time.sleep(1)
        self.session.switch(game)
        self.in_front(self.game, game)

    def left_for(self, what, stays):
        """After the player went somewhere else with the panel open."""
        try:
            closed = self.closed(2)
        except TimeoutError as error:
            self.check(f'it closes for {what}', False, error)
            self.session.shot(self.args.out / 'left.png')
            self.overlay.send('close')
            self.overlay.wait('closed')
            return
        self.check(f'it closes for {what}', closed['reason'] == 'switched', closed['reason'])
        # Longer than the overlay ever asks for the game.
        time.sleep(2)
        self.check(f'it does not take the focus back from {what}', stays())

    def native_window(self):
        """The same with a Wayland program, which X11 knows nothing about."""
        state = self.runtime / 'wayland-window'
        state.touch()
        game = self.windows('_NET_ACTIVE_WINDOW')[0]
        if self.args.session == 'sway':
            self.session.workspace(2)
        program = self.session.spawn([sys.executable, str(HERE / 'wayland_window.py'), str(state)],
                                     GDK_BACKEND='wayland')
        until('the Wayland window', state.read_text, 20)
        rest(1)
        active = lambda: state.read_text().split()[-1:] == ['True']
        self.session.switch(game)
        self.in_front(self.game, game)
        self.check('the Wayland window is not active yet', not active())
        self.overlay.send('open')
        self.overlay.wait('opened')
        time.sleep(.5)
        self.session.switch_native()
        self.left_for('a Wayland window', active)
        self.session.shot(self.args.out / 'native.png')
        os.killpg(program.pid, signal.SIGTERM)
        time.sleep(.5)
        self.session.switch(game)
        self.in_front(self.game, game)

    def logind(self, interface, signal, *values):
        """What logind says when the screen is to be locked."""
        import gi
        gi.require_version('Gio', '2.0')
        from gi.repository import Gio, GLib
        flags = (Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT
                 | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION)
        bus = Gio.DBusConnection.new_for_address_sync(
            self.session.env['DBUS_SYSTEM_BUS_ADDRESS'], flags)
        bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'RequestName',
                      GLib.Variant('(su)', ('org.freedesktop.login1', 0)), None, Gio.DBusCallFlags.NONE, 5000)
        body = GLib.Variant('(b)', values) if values else None
        bus.emit_signal(None, '/org/freedesktop/login1/session/_31', f'org.freedesktop.login1.{interface}',
                        signal, body)
        bus.flush_sync()
        time.sleep(.3)
        bus.close_sync()

    def lock_signals(self):
        """The panel makes room when the screen is about to be locked."""
        for name, end, *signal in (('the lock signal', ('Session', 'Unlock'), 'Session', 'Lock'),
                                   ('going to sleep', ('Manager', 'PrepareForSleep', False),
                                    'Manager', 'PrepareForSleep', True)):
            self.overlay.send('open')
            self.overlay.wait('opened')
            if values := signal[2:]:
                # The end of a sleep is no reason to close.
                self.logind(*signal[:2], False)
                self.check('waking up does not close it', self.pause_state()[0] == 1)
            self.logind(*signal[:2], *values)
            try:
                closed = self.closed(1)
                self.check(f'it closes for {name}', closed['reason'] == 'locked', closed['reason'])
            except TimeoutError as error:
                self.check(f'it closes for {name}', False, error)
                self.overlay.send('close')
            time.sleep(.5)
            self.back_in_game()
            self.overlay.send('open')
            try:
                said = self.overlay.wait('opened', 1)
                self.overlay.send('close')
            except (RuntimeError, TimeoutError) as error:
                said = str(error)
            self.check(f'it stays closed after {name}', 'the screen is locked' in said, said)
            # Without this it would be refused for good.
            self.logind(*end)
            time.sleep(.3)

    def back_in_game(self):
        """After a lock, the focus is left to the desktop."""
        self.session.switch(self.game_window)
        self.in_front(self.game, self.game_window)

    def lock(self, name, start=None, sure=True):
        """A real screen locker, which needs the X11 grabs. Only noted if it is
        not `sure` that the game lets it have them."""
        locker = self.session.spawn(['i3lock', '--nofork', '--color', '00aa00'])
        if start:
            start()
        # It is on screen at once, but gives up after two seconds without the
        # grabs.
        time.sleep(4)
        image = self.session.shot(self.args.out / f'locked-{name.replace(" ", "-")}.png')
        # Its indicator is in the middle, and nowhere near these.
        spots = [image.getpixel((x, y)) for x in (100, 900, 1200) for y in (100, 600)]
        locked = locker.poll() is None and self.game_holds_pointer() and set(spots) == {(0, 170, 0)}
        if sure:
            self.check(f'the screen locks {name}', locked, f'exit {locker.poll()}, {set(spots)}')
        else:
            self.notes[f'the screen locks {name}'] = locked
        return locker

    def locker(self):
        """X11 only: a screen locker works while the panel is open."""
        # The X server's screen saver starts it, as with xss-lock.
        self.overlay.send('open')
        self.overlay.wait('opened')
        # The game has the pointer again before the locker asks for it. With the
        # runtime's Wine i3lock never gets it from a game, bar or no bar.
        locker = self.lock('from the screen saver', lambda: subprocess.run(
            ['xset', 's', 'activate'], env=self.session.env, check=True), sure=not self.ferestre_wine)
        self.check('it closed for the screen saver', self.closed(1)['reason'] == 'locked')
        locker.kill()
        subprocess.run(['xset', 's', 'reset'], env=self.session.env, check=True)
        time.sleep(.5)
        self.back_in_game()
        # One with a timer of its own, which says nothing before it locks.
        self.overlay.send('open')
        opened = self.overlay.wait('opened')
        self.point(*self.to_pointer(opened['buttons']['Audio']))
        time.sleep(5)
        self.check('it holds the input while in use', self.game_holds_pointer())
        time.sleep(27)
        self.check('it lets go when left alone', not self.game_holds_pointer())
        start = self.game.mark()
        self.point(*self.to_pointer(opened['buttons']['Session']))
        time.sleep(.3)
        self.check('it takes the input again', self.game_holds_pointer())
        self.check('and still works', self.pressed('Session', self.press))
        leaks = [row[1:] for row in self.game.lines(start) if row[1] in INPUT + ('raw-move',)]
        self.check('the game got none of it', not leaks, leaks)
        time.sleep(32)
        locker = self.lock('when left alone')
        self.session.nudge(5, 5)
        self.check('it closes under a locker', self.closed(2)['reason'] == 'locked')
        self.check('the locker is still there', locker.poll() is None and self.game_holds_pointer())
        locker.kill()
        time.sleep(.5)
        self.back_in_game()

    def with_chat(self):
        """Another overlay, whose chat is tests/overlay/fake_chat.py."""
        self.overlay.child.terminate()
        self.overlay.child.wait(10)
        self.chat = self.runtime / 'chat'
        self.chat.mkdir()
        (self.chat / 'heard').touch()
        os.mkfifo(self.chat / 'say')
        self.overlay = Overlay(self.session, self.args, self.bar_dir, FERESTRE_CHAT=str(HERE / 'fake_chat.py'),
                               FERESTRE_TEST_CHAT=str(self.chat), FERESTRE_TEST_CHAT_WINDOW=self.args.session)

    def heard(self):
        """What the chat got from the bar."""
        return [json.loads(line) for line in (self.chat / 'heard').read_text().splitlines()]

    def try_chat(self):
        """Opens the bar and goes from widget to widget until the chat has the
        keyboard. Whether it got it."""
        self.overlay.send('open')
        opened = self.overlay.wait('opened')
        time.sleep(.3)
        if 'Discord' not in opened['widgets']:
            self.pressed('Discord', lambda: self.click(*self.to_pointer(opened['buttons']['Discord'])))
        until('the chat', lambda: {'cmd': 'show'} in self.heard(), 20)
        rest(1)
        for _ in range(10):
            if {'cmd': 'focus', 'on': True} in self.heard():
                rest(.5)
                return opened, True
            self.session.key('ctrl', True)
            self.tap('tab')
            self.session.key('ctrl', False)
            rest(.3)
        return opened, False

    def longest_pause(self, seconds):
        """How long the game drew nothing at most, for this long from now on."""
        start, frames, pause = self.game.mark(), None, 0
        last = began = time.monotonic()
        while time.monotonic() - began < seconds:
            now = sum(kind == 'drawn' for _, kind, _ in self.game.lines(start))
            if now != frames:
                frames, last = now, time.monotonic()
            pause = max(pause, time.monotonic() - last)
            time.sleep(.02)
        return pause

    def chat_ends(self):
        """The chat's program ends while the player is in it. The desktop then
        offers the focus to the game, which must not wait for the pointer: the
        bar has that until it closes."""
        self.with_chat()
        opened, there = self.try_chat()
        self.check('the chat has the keyboard', there, self.heard()[-3:])
        subprocess.run(['pkill', '-KILL', '-f', 'fake_chat.py'], check=False)
        pause = self.longest_pause(4)
        self.check('the game goes on when the chat ends under the player', pause < 1, f'{pause:.1f} s without a frame')
        self.check('the bar has the mouse again', self.pressed(
            'Audio', lambda: self.click(*self.to_pointer(opened['buttons']['Audio']))))
        self.tap('tab')
        self.check('and the keyboard', self.pressed('Performance', lambda: self.tap('space')))
        self.overlay.send('close')
        self.closed()
        self.overlay.wait('focus')
        self.game_reacts('and then the game has both', 'a', '41')

    def game_exit(self):
        self.click()
        time.sleep(.5)
        self.overlay.send('open')
        self.overlay.wait('opened')
        subprocess.run(['pkill', '-KILL', '-f', 'game.log'], check=False)
        try:
            closed = self.closed(5)
            self.check('it closes when the game ends', closed['reason'] == 'game-gone', closed['reason'])
        except TimeoutError as error:
            self.check('it closes when the game ends', False, error)

    def prepare(self):
        """The desktop, the bar's folder and the game's Wine."""
        self.bar_dir = self.runtime / 'ferestre' / 'bar' / 'test-launch'
        self.bar_dir.mkdir(parents=True, mode=0o700)
        (self.bar_dir / 'input').write_bytes(b'FBIN' + struct.pack('<I', 1) + bytes(56))
        self.session.start()
        self.x_outputs = self.read_x_outputs()
        if self.ferestre_wine:
            # As a runtime's own script does: its vkd3d is not beside its Wine.
            libraries = Path(self.args.wine).parent.parent / 'lib'
            self.session.env['WINEDLLPATH'] = f'{libraries}/vkd3d:{libraries}/wine'
        # With the folder, as the game: Wine's own programs, which get the raw
        # mouse input, may stay from here.
        subprocess.run([self.args.wine, 'wineboot', '-i'], env=dict(self.session.env, FERESTRE_BAR_DIR=str(self.bar_dir)),
                       stdout=self.session.log, stderr=self.session.log, check=True, timeout=180)

    def run(self):
        self.prepare()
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
        try:
            self.overlay = Overlay(self.session, self.args, self.bar_dir)
        except RuntimeError as error:
            if self.args.expect_unavailable:
                self.check('it says why there is no panel', "'unavailable'" in str(error)
                           and self.args.expect_unavailable in str(error), error)
                return
            raise
        want = self.args.expect_backend or ('x11' if self.args.session in ('gnome', 'x11') else 'layer-shell')
        self.check('the display method', self.overlay.ready['backend'] == want, self.overlay.ready['backend'])
        ways = ('escape', 'resume', 'outside', 'enter')
        for number in range(self.args.cycles):
            self.cycle(number, ways[number % len(ways)])
            if number == 0:
                self.check('the game holds the pointer again', self.takes_pointer())
        self.session.shot(self.args.out / 'after.png')
        if self.args.extras:
            self.game_window = self.windows('_NET_ACTIVE_WINDOW')[0]
            extras = [self.held_key, self.reopen, self.crash, self.hang, self.other_window]
            extras += [self.lock_signals]
            extras += [self.locker] if self.args.session == 'x11' else [self.native_window]
            for extra in (*extras, self.chat_ends, self.game_exit):
                try:
                    extra()
                except (TimeoutError, RuntimeError) as error:
                    self.check(extra.__name__, False, error)


def compare(known, failed):
    """Whether a run failed as it is known to: the same checks, each with the
    text that tells its cause apart from others."""
    details = {check['check']: check['detail'] for check in failed}
    changes = [f'did not fail: {name}' for name in known if name not in details]
    changes += [f'new failure: {name}: {detail}' for name, detail in details.items() if name not in known]
    changes += [f'failed in another way: {name}: {details[name]}' for name, text in known.items()
                if name in details and text not in details[name]]
    for change in changes:
        print(f'FAIL {change}')
    return 1 if changes else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--session', choices=SESSIONS, required=True)
    parser.add_argument('--overlay', type=Path, required=True)
    parser.add_argument('--game', type=Path, required=True)
    parser.add_argument('--wine', default='wine', help='another Wine, such as files/bin/wine of a Ferestre runtime')
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--cycles', type=int, default=20)
    parser.add_argument('--scales', default='1', help='one output per scale, such as 1,2')
    parser.add_argument('--monitor', type=int, default=0, help='the output the game covers, from 0')
    parser.add_argument('--game-options', nargs='*', default=[], choices=['look', 'd3d9'])
    parser.add_argument('--backend', default='auto', choices=['auto', 'layer-shell', 'x11'])
    parser.add_argument('--expect-backend')
    parser.add_argument('--expect-unavailable', metavar='TEXT', help='it must not start, and say this')
    parser.add_argument('--keep-focus', action='store_true', help='see --input in the overlay')
    parser.add_argument('--overlay-env', nargs='*', default=[], metavar='NAME=VALUE')
    parser.add_argument('--window-manager', default='openbox')
    parser.add_argument('--wlr-renderer', default='pixman')
    parser.add_argument('--extras', action='store_true', help='also crash, other windows, screen lock, game exit')
    parser.add_argument('--known-failure', metavar='NAME',
                        help='pass only if exactly the checks in tests/overlay/known-failures.json fail')
    args = parser.parse_args()
    if 'FERESTRE_OVERLAY_SESSION' not in os.environ:
        # A session bus and runtime directory of its own, before anything else.
        runtime = Path(f'/tmp/overlay-{os.getpid()}')
        runtime.mkdir(mode=0o700)
        (runtime / 'home').mkdir()
        env = dict(os.environ, FERESTRE_OVERLAY_SESSION=str(runtime), XDG_RUNTIME_DIR=str(runtime),
                   HOME=str(runtime / 'home'), WINEDEBUG='-all', WINEDLLOVERRIDES='mscoree,mshtml=')
        return subprocess.call(['dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    try:
        pwd.getpwuid(os.getuid())
    except KeyError:
        # The container's image makes this file writable. i3lock needs it.
        with open('/etc/passwd', 'a') as users:
            users.write(f'player:x:{os.getuid()}:{os.getgid()}::/tmp:/bin/sh\n')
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
    if args.known_failure:
        known = json.loads((HERE / 'known-failures.json').read_text())[args.known_failure]
        return compare(known['checks'], failed)
    return 1 if failed or not test.checks else 0


if __name__ == '__main__':
    raise SystemExit(main())
