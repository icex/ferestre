#!/usr/bin/env python3
"""A press does what it says, also when the page is drawn anew meanwhile.

GTK waits 250 ms between Enter (or an assistive technology's "click") and the
button's own `clicked`, and a mouse is down for a while. "Refresh library" draws
the page anew when its own 250 ms are over, so it is pressed first here, and
something on the page before they are. The games are stand-ins, as in
gui_launch.py.

    tests/gui_lost_press.py [--binary target/debug/ferestre-gui] [--only activate|menu|pointer]
"""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import time

from gui_friends import ESCAPE
import gui_launch
import gui_smoke as s
from gui_updater import deadline, write

REFRESH = 'Refresh library, subscriptions and catalogue'
PLAY = [f'Launch Game {n} · Play' for n in range(3)]
# What a button that is held down may keep the page from being drawn, in seconds.
MOST = 2


class Window:
    def __init__(self, home, binary):
        self.home = home
        self.ids, _, _, env = gui_launch.prepare(home, binary)
        write(home / 'config/gtk-4.0/settings.ini', '[Settings]\ngtk-enable-animations=false\n')
        with (home / 'gui.log').open('wb') as log:
            self.process = subprocess.Popen([home / 'bin/ferestre-gui'], env=env, stdout=log, stderr=log)
        self.app = s.find_app(self.process.pid, deadline())
        self.frame = self.wait(lambda r: next(iter(s.find_all(r, role='frame')), None), 'the window', self.app)
        s.select_in_list(self.frame, 'Installed')
        self.button(PLAY[0])
        time.sleep(2)           # What the start still draws.

    def wait(self, test, what, root=None, limit=20):
        return s.wait_for(root or self.frame, test, what, time.monotonic() + limit)

    def button(self, name, limit=20, role='button'):
        def ready(root):
            return next((n for n in s.find_all(root, role=role, name=name) if s.press_actions(n)[1]), None)
        return self.wait(ready, name, limit=limit)

    def meanwhile(self, name, role='button'):
        """Presses this just before the page is drawn anew."""
        refresh, button = self.button(REFRESH), self.button(name, role=role)
        refresh.get_action_iface().do_action(0)
        time.sleep(.1)
        button.get_action_iface().do_action(0)

    def refresh(self):
        s.click(self.button(REFRESH))

    def pointer(self, button, how):
        x, y = s.window_origin(self.process.pid)
        box = button.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
        x, y = x + box.x + box.width // 2, y + box.y + box.height // 2
        s.Atspi.generate_mouse_event(x, y, 'abs')
        time.sleep(.15)
        s.Atspi.generate_mouse_event(x, y, how)

    def launched(self, n):
        self.wait(lambda _: (self.home / f'launch-{self.ids[n]}').exists(), f'{PLAY[n]} to do something', limit=5)

    def end(self, n):
        for what in ('ready', 'end'):
            (self.home / f'{what}-{self.ids[n]}').touch()
        self.button(PLAY[n])
        time.sleep(1)
        for what in ('ready', 'end', 'launch'):
            (self.home / f'{what}-{self.ids[n]}').unlink()

    def rate(self, is_playable):
        """Changes what the card of the second game says, which the next drawing shows."""
        file = self.home / f'titles/{self.ids[1]}.toml'
        write(file, re.sub('state=".*"', f'state="{"playable" if is_playable else "menus"}"', file.read_text()))
        self.said = f'Compatibility: {"Playable" if is_playable else "Not playable"}'

    def is_new(self):
        return bool(s.find_all(self.frame, name=self.said))

    def drawn(self, within):
        self.wait(lambda _: self.is_new(), f'the page to be drawn anew within {within} s', limit=within)

    def menu_item(self, name):
        return next(iter(s.find_all(self.app, role='button', name=name)), None)


def check_activate(window):
    for is_playable in (True, False, True):
        window.rate(is_playable)
        window.meanwhile(PLAY[0])
        window.launched(0)
        window.drawn(3)
        window.end(0)
    print('ok   Play, while the page is drawn anew', flush=True)


def check_menu(window):
    window.rate(True)
    window.refresh()
    window.drawn(5)
    time.sleep(1.5)         # What else came of that.
    # The control in the menu button is what can be pressed.
    window.rate(False)
    window.meanwhile('More actions for Launch Game 0', role='toggle button')
    window.wait(lambda _: window.menu_item('Game details'), 'the menu', limit=5)
    time.sleep(3)
    s.check(window.menu_item('Game details'), 'the menu stays while the page is to be drawn anew')
    s.check(not window.is_new(), 'which waits for it')
    s.click(window.menu_item('Game details'))
    window.wait(lambda _: s.find_all(window.app, role='dialog'), 'the page of the game', limit=5)
    s.Atspi.generate_keyboard_event(ESCAPE, None, s.Atspi.KeySynthType.SYM)
    window.drawn(5)
    print('ok   the menu of a game', flush=True)


def check_pointer(window):
    window.rate(False)
    window.refresh()
    window.drawn(5)
    time.sleep(1.5)         # What else came of that.
    window.rate(True)
    window.pointer(window.button(PLAY[0]), 'b1p')
    window.refresh()
    time.sleep(.8)
    s.check(not window.is_new(), 'the page is not drawn anew under the mouse')
    window.pointer(window.button(PLAY[0]), 'b1r')
    window.launched(0)
    window.drawn(3)
    window.end(0)
    print('ok   a slow click', flush=True)

    window.rate(False)
    window.pointer(window.button(PLAY[0]), 'b1p')
    window.refresh()
    window.drawn(MOST + 2)
    print('ok   a button that is held down does not hold it for ever', flush=True)
    window.pointer(window.button(PLAY[0]), 'b1r')
    time.sleep(1)
    # Nothing of it is left.
    window.rate(True)
    window.refresh()
    window.drawn(1.5)
    window.pointer(window.button(PLAY[0]), 'b1c')
    window.launched(0)
    window.end(0)
    print('ok   and leaves nothing behind', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--binary', default='target/debug/ferestre-gui')
    checks = {'activate': check_activate, 'menu': check_menu, 'pointer': check_pointer}
    parser.add_argument('--only', choices=checks)
    args = parser.parse_args()
    s.Atspi.init()
    with tempfile.TemporaryDirectory(prefix='ferestre-lost-press-', dir='/var/tmp') as home:
        window = None
        try:
            window = Window(Path(home), Path(args.binary))
            for name, check in checks.items():
                if args.only in (None, name):
                    check(window)
            s.check('CRITICAL' not in (Path(home) / 'gui.log').read_text(), 'GTK has nothing to say against it')
        except Exception:
            print((Path(home) / 'gui.log').read_text()[-3000:])
            if window:
                s.dump(window.frame, 'failure')
            raise
        finally:
            if window:
                for id in window.ids:
                    (window.home / f'ready-{id}').touch()
                    (window.home / f'end-{id}').touch()
                time.sleep(.3)
                window.process.terminate()
                window.process.wait(5)
    print('PASS')


if __name__ == '__main__':
    main()
