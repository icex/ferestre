#!/usr/bin/env python3
"""Ferestre's bar with its real chat over a fullscreen Wine game, on one
desktop. The bar starts the chat, says where it goes, and hands the keyboard
over and back.

    chat_stack.py --session kwin --overlay BIN --chat BIN --game game.exe
                  --certificates DIR --out DIR [--scales 1,2 --monitor 1]

Uses the desktops, input and game of overlay_session.py and the local copy of
the sites in tests/chat/sites.py. Meant for the containers of
tests/run-chat-tests.sh. Never run it on a desktop in use.
"""
import argparse
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time

from PIL import ImageChops

import overlay_session
from overlay_session import SESSIONS, Game, Overlay, until

sys.path.insert(0, str(Path(__file__).resolve().parent / 'chat'))
from sites import Sites  # noqa: E402

DESKTOPS = {'kwin': 'KDE', 'gnome': 'GNOME'}
GREEN = (0, 170, 102)
PLAYER = '0123456789abcdef' * 2
PAGE = """<body><input id=all style="opacity:0"><script>
    all.onclick=()=>say('click',1);all.onkeydown=e=>say('key',e.key);
    onload=()=>{all.focus();say('ready',devicePixelRatio)}</script>"""


class Bar(Overlay):
    """ferestre-overlay, which starts the chat by itself."""

    def __init__(self, session, args, bar_dir, layout, **env):
        command = [str(args.overlay), '--bar-dir', str(bar_dir), '--title', 'Ferestre test game',
                   '--layout', str(layout)]
        self.child = subprocess.Popen(command, env=dict(session.env, **env), stdin=subprocess.PIPE, text=True,
                                      stdout=subprocess.PIPE, stderr=session.log, start_new_session=True)
        session.children.append(self.child)
        self.events, self.seen = queue.Queue(), []
        threading.Thread(target=self.read, daemon=True).start()
        self.ready = self.wait('ready', 20)

    def closed(self):
        time.sleep(.1)
        while not self.events.empty():
            self.seen.append(self.events.get())
        return [event for event in self.seen if event['event'] == 'closed']


class Stack(overlay_session.Test):
    def start(self):
        self.bar_dir = self.runtime / 'ferestre' / 'bar' / 'test-launch'
        self.bar_dir.mkdir(parents=True, mode=0o700)
        (self.bar_dir / 'input').write_bytes(b'FBIN\x01\0\0\0' + bytes(56))
        self.session.start()
        self.x_outputs = self.read_x_outputs()
        subprocess.run(['wine', 'wineboot', '-i'], env=self.session.env, stdout=self.session.log,
                       stderr=self.session.log, check=True, timeout=180)
        self.game = Game(self.session, self.args, self.runtime, self.bar_dir, options=[self.args.monitor])
        output = self.session.outputs[self.args.monitor]
        time.sleep(1)
        if self.args.session == 'sway':
            # Sway sometimes tiles the game instead of giving it the screen.
            subprocess.run(['swaymsg', '[title="Ferestre test game"]', 'fullscreen', 'enable'],
                           env=self.session.env, check=True, stdout=self.session.log, timeout=20)
            time.sleep(.5)
        self.session.move(output[0] + output[2] / 2, output[1] + output[3] / 2)
        self.click()
        self.tap('a')
        self.check('the game is in front', until('it', lambda: self.game.state('foreground') == '1'))

    def green(self, name):
        """Where the page is in a picture, in the pointer's coordinates."""
        image = self.session.shot(self.args.out / f'{name}.png').convert('RGB')
        scale = image.width / self.session.size[0]
        mask = image.point([255 * (abs(value - want) < 12) for want in GREEN for value in range(256)])
        red, green, blue = mask.split()
        box = ImageChops.multiply(ImageChops.multiply(red, green), blue).getbbox()
        return box and [round(value / scale) for value in box]

    def run(self):
        self.start()
        sites = Sites(self.args.certificates / 'site.pem', self.args.certificates / 'site.key')
        sites.pages['www.xbox.com', '/play'] = PAGE
        home = self.runtime / 'home'
        home.mkdir()
        self.overlay = Bar(self.session, self.args, self.bar_dir, self.runtime / 'layout.json', HOME=str(home),
                           XDG_STATE_HOME=str(self.runtime / 'state'), FERESTRE_CHAT=str(self.args.chat),
                           XDG_CURRENT_DESKTOP=DESKTOPS.get(self.args.session, ''))
        launch = {'id': '0123456789abcdef', 'pid': 1, 'start_time': 1, 'name': 'Ferestre test game',
                  'product_id': 'TEST', 'title_id': '1', 'player': PLAYER, 'capabilities': [], 'can_stop': True}
        self.overlay.send('state ' + json.dumps({'launch': launch}))
        self.overlay.send('open')
        opened = self.overlay.wait('opened')
        time.sleep(.5)
        self.click(*self.middle(opened['buttons']['Chat']))
        time.sleep(5)
        # The Xbox tab, at the left under the widget's title. The bar's tabs
        # and the widget are in the middle of the output.
        left, top, width = self.session.outputs[self.args.monitor][:3]
        left += width / 2 - 640
        self.session.move(left + 500, top + 300)
        time.sleep(.4)
        self.click(left + 440, top + 160)
        until('the page', lambda: sites.heard('ready'), 25)
        time.sleep(1.5)
        place = self.green('bar and chat')
        if not self.check('the chat shows, as large as its widget',
                          place and place[2] - place[0] > 250 and place[3] - place[1] > 150, place):
            return
        self.check('the bar is still open', not self.overlay.closed(), self.overlay.seen)
        self.check('the chat has a folder for this Player',
                   (self.runtime / 'state' / 'ferestre' / 'chat' / PLAYER / 'xbox').is_dir())
        mark = self.game.mark()
        at = ((place[0] + place[2]) / 2, (place[1] + place[3]) / 2)
        self.session.move(at[0] - 5, at[1])
        time.sleep(.4)
        self.click(*at)
        time.sleep(1)
        self.check('a click reaches the page', sites.heard('click'))
        self.tap('b')
        time.sleep(.7)
        self.check('and so does the keyboard', 'b' in sites.heard('key'), sites.heard('key'))
        self.check('the bar stays open meanwhile', not self.overlay.closed(), self.overlay.seen)
        self.check('and the chat on top', self.green('chat with the keyboard') == place)
        self.tap('esc')
        time.sleep(.7)
        self.check('Escape hides the chat', self.green('back in the bar') is None)
        self.check('and leaves the bar open', not self.overlay.closed(), self.overlay.seen)
        count = len(sites.heard('key'))
        self.click(*self.middle(opened['buttons']['Chat']))
        time.sleep(1)
        self.check('the widget shows it again', self.green('shown again') == place)
        leaks = [row[1:] for row in self.game.lines(mark) if row[1] in overlay_session.INPUT]
        self.check('the game got none of it', not leaks, leaks[:6])
        self.overlay.send('close')
        self.overlay.wait('closed')
        time.sleep(1)
        self.check('closing the bar hides the chat', self.green('closed') is None)
        start = self.game.mark()
        self.tap('c')
        time.sleep(.5)
        self.check('and the game has the keyboard', self.got(start, 'key', '43 down')
                   and len(sites.heard('key')) == count, sites.heard('key'))
        if self.args.session != 'sway':  # There the chat keeps the keyboard over any window.
            self.leave_chat(opened, at)

    def leave_chat(self, opened, at):
        """The player goes to another window straight from the chat."""
        game = self.windows('_NET_ACTIVE_WINDOW')[0]
        if self.args.session == 'x11':
            other, window = self.start_other()
            switch = lambda: self.session.switch(window)
            stays = lambda: self.windows('_NET_ACTIVE_WINDOW') == [window] and other.state('foreground') == '1'
        else:
            state = self.runtime / 'wayland-window'
            state.touch()
            self.session.spawn([sys.executable, str(overlay_session.HERE / 'wayland_window.py'), str(state)],
                               GDK_BACKEND='wayland')
            time.sleep(2)
            switch = self.session.switch_native
            stays = lambda: state.read_text().split()[-1:] == ['True']
        self.session.switch(game)
        until('the game in front', lambda: self.windows('_NET_ACTIVE_WINDOW') == [game]
              and self.game.state('foreground') == '1')
        self.overlay.seen.clear()
        self.overlay.send('open')
        self.overlay.wait('opened')
        time.sleep(1.5)
        if self.green('before leaving the chat') is None:
            self.click(*self.middle(opened['buttons']['Chat']))
            time.sleep(1)
        self.session.move(at[0] - 5, at[1])
        time.sleep(.4)
        self.click(*at)
        time.sleep(1.5)
        switch()
        self.left_for('another window, from the chat', stays)
        self.check('the chat is gone too', self.green('left the chat') is None)

    def middle(self, box):
        x, y = self.to_pointer(box)
        return x, y


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--session', choices=sorted(SESSIONS), required=True)
    for name in ('--overlay', '--chat', '--game', '--certificates', '--out'):
        parser.add_argument(name, type=Path, required=True)
    parser.add_argument('--scales', type=lambda text: [float(s) if '.' in s else int(s) for s in text.split(',')],
                        default=[1])
    parser.add_argument('--monitor', type=int, default=0)
    args = parser.parse_args()
    args.keep_focus, args.backend, args.overlay_env = False, 'auto', []
    args.wlr_renderer, args.window_manager = 'pixman', 'openbox'
    args.out.mkdir(parents=True, exist_ok=True)
    runtime = Path(tempfile.mkdtemp(prefix='stack-'))
    runtime.chmod(0o700)
    os.environ.update(XDG_RUNTIME_DIR=str(runtime), HOME=str(runtime), NO_AT_BRIDGE='1', WINEDEBUG='-all',
                      WINEDLLOVERRIDES='mscoree,mshtml=', WINEPREFIX=str(runtime / 'prefix'))
    with (args.out / 'session.log').open('w') as log:
        session = SESSIONS[args.session](args, runtime, log)
        test = Stack(args, session, runtime)
        try:
            test.run()
        except (TimeoutError, RuntimeError, OSError) as error:
            test.check('the run', False, repr(error))
            try:
                session.shot(args.out / 'failed.png')
            except Exception as problem:  # The desktop itself may be gone.
                print('no picture:', problem)
        finally:
            session.finish()
    failed = sum(not check['ok'] for check in test.checks)
    print(f'{len(test.checks) - failed} of {len(test.checks)} checks passed; {test.notes}')
    sys.exit(bool(failed))


if __name__ == '__main__':
    main()
