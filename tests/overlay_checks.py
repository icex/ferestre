"""What the player can do with the bar's widgets, for `overlay_widgets.py checks`.

The order matters little: every check starts the bar anew with the layout it
needs. Nothing is judged by the bar's own word where the other side can be
asked: the saved layout, the screen reader's tree, the picture, the window
under the bar, the chat program's log.
"""
import json
import os
from pathlib import Path
import queue
import signal
import socket
import struct
import subprocess
import sys
import threading
import time

import overlay_session as base
from overlay_session import until
from overlay_widgets import ACHIEVEMENTS, PADS, READY, Bar, now

PARTS = {'Ferestre bar', 'Session', 'Audio', 'Performance', 'Achievements', 'Friends', 'Chat', 'Settings'}
WIDE = '{width}x{height}'


class Tree:
    """The bar as a screen reader sees it."""

    def __init__(self):
        import gi
        gi.require_version('Atspi', '2.0')
        from gi.repository import Atspi, GLib
        self.Atspi, self.GLib = Atspi, GLib

    def is_the_bar(self, app):
        try:
            return 'ferestre' in Path(f'/proc/{app.get_process_id()}/comm').read_text()
        except (OSError, self.GLib.Error):
            return False  # It has ended.

    def nodes(self):
        desktop = self.Atspi.get_desktop(0)
        desktop.clear_cache()
        todo = [desktop.get_child_at_index(i) for i in range(desktop.get_child_count())]
        # GNOME Shell is in there too.
        todo = [app for app in todo if app and self.is_the_bar(app)]
        while todo:
            node = todo.pop()
            try:
                if node is None:
                    continue
                node.clear_cache_single()
                states = node.get_state_set()
                yield node, states
                todo += [node.get_child_at_index(i) for i in range(node.get_child_count())]
            except self.GLib.Error:
                continue  # It went away in between.

    def focus(self):
        for node, states in self.nodes():
            if states.contains(self.Atspi.StateType.FOCUSED) and node.get_role_name() not in ('window', 'frame'):
                return node.get_name()
        return None

    def where(self):
        """The part of the bar with the focus, and what has it."""
        for node, states in self.nodes():
            if states.contains(self.Atspi.StateType.FOCUSED) and node.get_role_name() not in ('window', 'frame'):
                name, part = node.get_name(), node.get_parent()
                while part and part.get_name() not in PARTS:
                    part = part.get_parent()
                return part and part.get_name(), name
        return None, None

    def sensitive(self, name):
        kind = self.Atspi.StateType
        return [states.contains(kind.SENSITIVE) for node, states in self.nodes()
                if node.get_name() == name and states.contains(kind.SHOWING) and node.get_role_name() != 'label']

    def unnamed(self):
        """What can have the focus and says nothing."""
        kind = self.Atspi.StateType
        return [node.get_role_name() for node, states in self.nodes()
                if states.contains(kind.FOCUSABLE) and states.contains(kind.SHOWING)
                and not node.get_name() and node.get_role_name() not in ('window', 'frame', 'application')]

    def names(self):
        kind = self.Atspi.StateType
        return {node.get_name() for node, states in self.nodes() if states.contains(kind.SHOWING)}


def layout(rig, **saved):
    rig.stop()
    rig.layout.write_text(json.dumps(dict({'screens': {}, 'pinned': []}, **saved)))


def screen(rig, open_, current=None, places=None):
    width, height = rig.args.logical
    return {'screens': {WIDE.format(width=width, height=height):
                        {'open': open_, 'places': places or {}, 'current': current}}}


def places(rig):
    until('the saved layout', lambda: rig.layout_now()['screens'], 2)
    return next(iter(rig.layout_now()['screens'].values()))['places']


def log(rig):
    return rig.game.log.read_text().splitlines()


def controller(rig):
    tree = Tree()
    layout(rig)
    rig.start()
    rig.open()
    rig.check('the focus starts on Resume', tree.focus() == 'Resume', tree.focus())
    seen = []
    for _ in range(5):
        rig.pad.press('right')
        seen.append(tree.focus())
    rig.check('the D-pad goes along the bar',
              seen == ['Session', 'Audio', 'Performance', 'Achievements', 'Friends'], seen)
    rig.pad.press('left')
    rig.pad.press('a')
    time.sleep(.2)
    rig.check('A opens a widget', 'achievements' in next(iter(rig.layout_now()['screens'].values()))['open'],
              rig.layout_now())
    rig.pad.stick(0, 1)
    time.sleep(.1)
    rig.pad.stick(0, 0)
    time.sleep(.1)
    rig.check('the stick goes from the bar into that widget', tree.where()[0] == 'Achievements', tree.where())
    rig.pad.press('b')
    rig.pad.press('b')
    rig.check('B twice closes the bar from a widget', rig.overlay.wait('closed')['reason'] == 'back')
    rig.overlay.wait('focus')

    layout(rig)
    rig.start()
    rig.open()
    seen = []
    for _ in range(4):
        rig.pad.press('rb')
        seen.append(tree.where()[0])
    rig.check('RB goes from widget to widget and back to the bar',
              seen == ['Session', 'Audio', 'Performance', 'Ferestre bar'], seen)
    rig.pad.press('lb')
    rig.check('LB goes the other way', tree.where()[0] == 'Performance', tree.where())
    rig.pad.press('rb')
    rig.pad.press('rb', 'rb')
    rig.overlay.requests(clear=True)
    rig.pad.press('a')
    muted = rig.overlay.requests(clear=True)
    rig.pad.press('right', 'right', 'right')
    loud = rig.overlay.requests()
    rig.check('A mutes the game', {'set-muted': True} in muted, muted)
    rig.check('right makes it louder', any(isinstance(r, dict) and r.get('set-volume', 0) > .8 for r in loud), loud)
    rig.pad.press('guide')
    time.sleep(.3)
    rig.check('the Xbox button is not the open bar\'s to act on',
              not rig.overlay.is_closed())
    rig.pad.press('b')
    time.sleep(.2)
    rig.check('B goes back to the bar first', tree.focus() == 'Audio'
              and not rig.overlay.is_closed(), tree.focus())
    rig.pad.press('b')
    closed = rig.overlay.wait('closed')
    rig.check('and then closes it', closed['reason'] == 'back', closed)
    rig.overlay.wait('focus')
    polls = rig.pad.polls()
    time.sleep(.5)
    rig.check('nothing reads the controller of a closed bar', rig.pad.polls() == polls)

    # The button that opened it is still down.
    rig.pad.map[0] = 1
    rig.overlay.requests(clear=True)
    rig.open()
    time.sleep(.3)
    rig.pad.map[0] = 0
    time.sleep(.3)
    rig.check('a button held while it opens does nothing', not any(
        e['event'] in ('closed', 'pressed') for e in rig.overlay.said()), rig.overlay.seen)
    rig.close()

    layout(rig)
    rig.start(capabilities=())
    rig.launch(capabilities=[])
    polls = rig.pad.polls()
    rig.open()
    rig.pad.press('right', 'a')
    names = tree.names()
    rig.check('without a runtime that keeps the pad from the game it is not read',
              rig.pad.polls() == polls and tree.focus() == 'Resume', (rig.pad.polls() - polls, tree.focus()))
    rig.check('and the bar says why', any('newer Ferestre runtime' in name for name in names if name), names)
    rig.close()


def names(rig):
    tree = Tree()
    layout(rig, **screen(rig, ['session', 'audio', 'performance', 'achievements', 'friends', 'settings']))
    rig.start()
    rig.open()
    until('the screen reader to see the bar', tree.names, 5)
    unnamed = tree.unnamed()
    rig.check('everything that takes the focus has a name', not unnamed, unnamed)
    found = tree.names()
    want = {'Resume', 'Menu', 'Session', 'Chat', 'Settings', 'Close Friends', 'Game volume'}
    rig.check('a screen reader finds the parts', want <= found, want - found)
    rig.close()


def keyboard(rig):
    tree = Tree()
    layout(rig)
    rig.start(family=None)
    rig.open()
    rig.key('ctrl', 'tab')
    rig.check('Ctrl+Tab goes to the first widget', tree.where() == ('Session', 'Resume'), tree.where())
    rig.key('ctrl', 'm')
    before = rig.opened['widgets']['Session']
    for _ in range(4):
        rig.key('left')
    rig.key('enter')
    moved = places(rig)['session']
    scale = rig.opened['scale']
    rig.check('Ctrl+M and the arrows move it', abs(before[0] / scale - 96 - moved[0]) <= 1, (before, moved))
    rig.key('ctrl', 'm')
    rig.key('down')
    rig.key('esc')
    rig.check('Esc puts it back', places(rig)['session'] == moved, places(rig))
    rig.key('esc')
    rig.check('Esc closes the bar', rig.overlay.wait('closed')['reason'] == 'escape')
    rig.overlay.wait('focus')


def moving(rig):
    layout(rig)
    rig.start()
    opened = rig.open()
    x, y, width, height = opened['widgets']['Audio']
    rig.session.move(x + width / 2, y + 16)
    rig.session.button(True)
    for step in range(1, 11):
        rig.session.move(x + width / 2 + 40 * step, y + 16 + 30 * step)
        time.sleep(.03)
    rig.session.button(False)
    time.sleep(.2)
    rig.shot('moved')
    rig.close()
    again = rig.open()['widgets']['Audio']
    rig.check('the mouse moves a widget by its title', abs(again[0] - x - 400) <= 3 and abs(again[1] - y - 300) <= 3,
              (x, y, again))
    rig.start()
    after = rig.open()['widgets']['Audio']
    rig.check('it is there the next time the program runs', after == again, (after, again))
    # Not off the screen.
    rig.session.move(after[0] + width / 2, after[1] + 16)
    rig.session.button(True)
    rig.session.move(3, 3)
    time.sleep(.1)
    rig.session.move(2, 2)
    rig.session.button(False)
    time.sleep(.2)
    rig.check('it stays inside the screen', min(places(rig)['audio']) >= 0, places(rig))
    rig.tab('Menu')
    rig.key('down')
    rig.key('down')
    rig.key('enter')
    time.sleep(.5)
    rig.shot('put-back')
    rig.check('the menu puts everything back', not places(rig), places(rig))
    rig.close()


def outside(rig):
    layout(rig)
    rig.start()
    plain = rig.shot('before-dim')
    opened = rig.open()
    if rig.args.session != 'x11':
        # Without a compositor there is no dimming.
        dim = rig.shot('dim')
        width, height = dim.size
        spots = [(x, y) for x in (2, width // 2, width - 3) for y in (2, height // 2, height - 3)]
        bright = [spot for spot in spots if sum(dim.getpixel(spot)) > sum(plain.getpixel(spot)) * .7 + 6]
        rig.check('the whole game is dimmed', not bright, bright)
    start = len(log(rig))
    x, y, _, _ = opened['widgets']['Performance']
    rig.session.move(x + 60, y + 16)
    rig.press_button()
    time.sleep(.4)
    rig.check('a click inside a widget leaves it open', not rig.overlay.is_closed())
    width, height = rig.session.size
    rig.session.move(width / 2, height / 2)
    rig.press_button()
    rig.check('a click beside the widgets closes it', rig.overlay.wait('closed')['reason'] == 'outside')
    rig.overlay.wait('focus')
    time.sleep(.2)
    leaks = [line for line in log(rig)[start:] if line.startswith(('button', 'key'))]
    rig.check('and the game gets neither', not leaks, leaks)


def stop(rig):
    tree = Tree()
    layout(rig)
    rig.start()
    rig.open()
    rig.tab('Menu')
    rig.pad.press('down', 'a')
    time.sleep(.2)
    rig.check('Stop game asks first', tree.focus() == 'Keep playing' and 'stop' not in rig.overlay.requests(),
              (tree.focus(), rig.overlay.requests()))
    rig.pad.press('a')
    rig.check('Keep playing sends nothing', 'stop' not in rig.overlay.requests())
    rig.tab('Menu')
    rig.pad.press('down', 'a')
    time.sleep(.2)
    rig.pad.press('right', 'a')
    rig.check('Close the game asks for it', rig.overlay.requests().count('stop') == 1, rig.overlay.requests())
    rig.state(stop='no-answer')
    time.sleep(.2)
    rig.check('the answer is shown', any('answer' in (name or '') for name in tree.names()), tree.names())
    rig.close()
    rig.launch(can_stop=False)
    rig.open()
    rig.check('without a way to stop the game its button is off, and it says why',
              tree.sensitive('Stop game') == [False] and any("can't close" in (n or '') for n in tree.names()),
              tree.sensitive('Stop game'))
    rig.close()


def same(a, b, near=12):
    return all(abs(p - q) <= near for p, q in zip(a, b))


def pinned(rig):
    layout(rig)
    rig.start()
    plain = rig.shot('before-pin')
    rig.open()
    rig.pad.press('rb', 'rb', 'rb', 'x')
    time.sleep(.2)
    rig.check('X pins the widget', rig.layout_now()['pinned'] == ['performance'], rig.layout_now())
    rig.close()
    time.sleep(.8)
    image = rig.shot('pinned')
    width, height = rig.session.size
    changed = [(x, y) for x in range(0, width, 8) for y in range(0, height, 8)
               if not same(image.getpixel((x, y)), plain.getpixel((x, y)))]
    left = [spot for spot in changed if spot[0] < width / 3 and spot[1] > height * 2 / 3]
    rig.check('the counter stays in its corner, and nothing else does', left and len(left) == len(changed),
              (len(changed), len(left), changed[:3]))
    if not left:
        return
    spot = left[len(left) // 2]
    start = len(log(rig))
    rig.session.move(*spot)
    rig.press_button()
    rig.key('a')
    time.sleep(.2)
    got = [line.split()[0] for line in log(rig)[start:] if line.startswith(('button', 'key'))]
    rig.check('a click on it goes through to the game', got == ['button-down', 'button-up', 'key-down', 'key-up'], got)
    shown = lambda: not same(rig.shot('pinned-now').getpixel(spot), plain.getpixel(spot))
    other = rig.scene('other', None)
    if rig.args.session == 'sway':
        time.sleep(.5)
    time.sleep(1)
    image = rig.shot('pinned-other')
    # The other window has the same picture.
    rig.check('it hides while another window is in front', same(image.getpixel(spot), plain.getpixel(spot)),
              (image.getpixel(spot), plain.getpixel(spot)))
    os.killpg(other.pid, signal.SIGTERM)
    time.sleep(1)
    if rig.args.session == 'sway':
        # The other window took the only place for a fullscreen one.
        subprocess.run(['swaymsg', 'fullscreen', 'enable'], env=rig.session.env, check=True,
                       stdout=subprocess.DEVNULL)
    time.sleep(1)
    rig.check('and comes back with the game', shown())
    rig.open()
    rig.pad.press('rb', 'rb', 'rb', 'x')
    time.sleep(.2)
    rig.close()
    time.sleep(.8)
    rig.check('unpinned it is gone', not shown())


def notice(rig):
    layout(rig)
    rig.start()
    plain = rig.shot('before-notice')
    rig.open()
    rig.close()
    start = len(log(rig))
    rig.state(unlocked=ACHIEVEMENTS[1])
    rig.overlay.wait('notice')
    time.sleep(.3)
    image = rig.shot('notice')
    width, height = rig.session.size
    spots = [(x, height - 80) for x in range(0, width, 4)]
    changed = [spot for spot in spots if not same(image.getpixel(spot), plain.getpixel(spot))]
    rig.check('an unlock shows a notice at the bottom', changed
              and width / 4 < changed[0][0] and changed[-1][0] < width * 3 / 4, changed[:1])
    rig.key('a')
    time.sleep(.2)
    got = [line.split()[0] for line in log(rig)[start:] if line.startswith(('focus-out', 'key'))]
    rig.check('and the game keeps the keyboard', got == ['key-down', 'key-up'], got)
    time.sleep(6)
    image = rig.shot('notice-after')
    rig.check('it goes away by itself', all(same(image.getpixel(s), plain.getpixel(s)) for s in spots))


def chat(rig):
    tree = Tree()
    heard = lambda *cmds: [line for line in rig.heard() if line.get('cmd') in cmds]
    clear = lambda: (rig.chat / 'heard').write_text('')
    x11 = rig.args.session == 'x11'
    layout(rig)
    rig.start()
    rig.open()
    time.sleep(.4)
    rig.check('the chat is not started for nothing', not rig.heard(), rig.heard())
    rig.tab('Chat')
    until('the chat window', lambda: heard('show'), 5)
    hello, place = heard('hello')[0], heard('place')[-1]
    rig.check('it is told who plays and where', hello['version'] == 1 and hello['player'] == 'p1'
              and hello['display'] == ('x11' if rig.args.session in ('x11', 'gnome') else 'layer'), hello)
    rig.close()
    opened = rig.open()
    x, y, width, height = opened['widgets']['Chat']
    scale = opened['scale']
    inside = (place['x'] * scale >= x and place['y'] * scale > y + 30 * scale
              and (place['x'] + place['width']) * scale <= x + width
              and (place['y'] + place['height']) * scale <= y + height)
    rig.check('its place is inside the widget', inside and place['width'] > 300, (place, opened['widgets']['Chat']))
    rig.check('it is hidden with the bar and shown again', [line['cmd'] for line in heard('show', 'hide')]
              == ['show', 'hide', 'show'], heard('show', 'hide'))

    # With the controller.
    clear()
    rig.overlay.seen.clear()
    for _ in range(6):
        rig.pad.press('rb')
        if heard('focus'):
            break
    time.sleep(.3)
    rig.check('RB goes into the chat', heard('focus') == [{'cmd': 'focus', 'on': True}], rig.heard())
    time.sleep(1.2)
    rig.check('the bar stays open when the chat has the focus',
              not rig.overlay.is_closed(), rig.overlay.seen)
    start = len(log(rig))
    rig.pad.stick(.9, 0)
    time.sleep(.3)
    rig.pad.stick(0, 0)
    rig.pad.press('a', 'down')
    pointer = heard('pointer')
    rig.check('the stick moves its pointer', pointer and all(p['dx'] > 0 and p['dy'] == 0 for p in pointer), pointer[:2])
    rig.check('A clicks and the D-pad goes on', heard('click') and heard('nav') == [{'cmd': 'nav', 'key': 'down'}],
              heard('click', 'nav'))
    if x11:
        rig.key('b')
        time.sleep(.2)
        rig.check('its window has the keyboard', any(line.get('window') == 'key' for line in rig.heard()), rig.heard()[-3:])
    rig.say(event='want-keyboard', on=True)
    time.sleep(.4)
    rig.check('it gets a keyboard on screen', tree.focus() == 'q', tree.focus())
    rig.shot('chat-keyboard')
    clear()
    rig.pad.press('a', 'right', 'a', 'y', 'x', 'menu')
    text = [line['text'] for line in heard('text')]
    rig.check('and what is typed there', text == ['q', 'w', ' ', '\b', '\n'], text)
    rig.pad.press('b')
    time.sleep(.3)
    rig.check('B hides the keyboard and goes back to the chat', heard('focus')[-1:] == [{'cmd': 'focus', 'on': True}],
              heard('focus'))
    rig.pad.press('b')
    time.sleep(.2)
    rig.check('B leaves the chat', tree.focus() == 'Chat' and heard('focus')[-1] == {'cmd': 'focus', 'on': False},
              (tree.focus(), heard('focus')))
    rig.check('the game got none of it', not [line for line in log(rig)[start:] if line.startswith(('key', 'button'))],
              log(rig)[start:])

    # A call.
    rig.say(event='call', site='discord', state='active', muted=False)
    time.sleep(.2)
    found = tree.names()
    rig.check('a call can be muted and ended', {'Mute the microphone', 'Hang up'} <= found, found)
    clear()
    rig.session.move(rig.session.size[0] / 2, 4)
    for _ in range(12):
        if tree.focus() == 'Hang up':
            break
        rig.pad.press('right')
    rig.pad.press('left', 'a')
    rig.pad.press('right', 'a')
    time.sleep(.2)
    rig.check('and that reaches the chat', heard('mute') == [{'cmd': 'mute', 'on': True}] and heard('hangup'),
              rig.heard())
    if x11:
        rig.say(event='call', site=None, state='none', muted=False)
        px, py = (place['x'] + place['width'] / 2) * scale, (place['y'] + place['height'] / 2) * scale
        rig.session.move(px, py)
        time.sleep(.3)
        rig.press_button()
        time.sleep(.3)
        clicks = [line for line in rig.heard() if line.get('window') == 'click']
        rig.check('the mouse can click in its window', clicks and not rig.overlay.is_closed(), (clicks, rig.overlay.seen))
        spot = rig.opened['buttons']['Session']
        rig.click(spot)
        time.sleep(.2)
        rig.check('and then in the bar again', any(e['event'] == 'pressed' for e in rig.overlay.said()), rig.overlay.seen)
        rig.check('without a click for the game', not [line for line in log(rig)[start:] if line.startswith('button')])
    # It crashes.
    rig.say(event='call', site='discord', state='active', muted=False)
    with (rig.chat / 'say').open('w') as fifo:
        fifo.write('die\n')
    time.sleep(.5)
    found = tree.names()
    rig.check('a crash is said, and the call is gone', 'Hang up' not in found
              and any('stopped' in (name or '').lower() or 'closed' in (name or '').lower() for name in found), found)
    rig.shot('chat-crashed')
    rig.check('the bar goes on', not rig.overlay.is_closed())
    clear()
    rig.pad.press('down')
    for _ in range(8):
        if tree.focus() and 'gain' in tree.focus():
            break
        rig.pad.press('rb')
    rig.pad.press('a')
    until('the chat again', lambda: heard('hello'), 4)
    rig.check('it can be started again', True)
    time.sleep(.3)
    clear()
    rig.overlay.child.send_signal(signal.SIGTERM)
    rig.overlay.child.wait(5)
    rig.check('the chat is told to end with the bar', heard('quit') == [{'cmd': 'quit'}], rig.heard())
    rig.overlay = None
    time.sleep(.3)
    left = subprocess.run(['pgrep', '-f', 'fake_chat.py'], capture_output=True, text=True).stdout.split()
    rig.check('and nothing of it is left', not left, left)
    rig.start(FERESTRE_CHAT='/missing/ferestre-chat')
    rig.open()
    time.sleep(.3)
    if 'Chat' not in rig.now_open():
        rig.tab('Chat')
    time.sleep(.3)
    rig.check('without the program it says so', any('not installed' in (n or '') for n in tree.names()), tree.names())
    rig.close()


class FakeLaunch:
    """What `ferestre run` is to the bar: the folder, and one connection."""

    def __init__(self, rig, number, capabilities=(PADS,)):
        self.id = f'{number:016x}'
        root = rig.runtime / 'ferestre' / 'bar'
        self.dir = root / self.id
        self.dir.mkdir(mode=0o700)
        (self.dir / 'input').write_bytes(b'FBIN' + struct.pack('<I', 1) + bytes(56))
        (self.dir / 'frames').write_bytes(b'FBFR' + struct.pack('<I', 1) + bytes(4088))
        import fcntl
        self.lock = os.open(self.dir, os.O_RDONLY)
        fcntl.flock(self.lock, fcntl.LOCK_EX)
        self.said, self.ended = [], False
        self.overlay = root / 'overlay.sock'
        start = Path('/proc/self/stat').read_text().rsplit(')', 1)[1].split()[19]
        self.entry = {
            'id': self.id, 'pid': os.getpid(), 'start_time': int(start), 'name': f'Game {number}',
            'product_id': f'PRODUCT{number}', 'title_id': '5', 'player': 'ab' * 16,
            'capabilities': list(capabilities), 'can_stop': True}
        self.connect()
        threading.Thread(target=self.read, daemon=True).start()

    def connect(self):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.connect(str(self.overlay))
        self.send({'type': 'register', 'version': 1, 'launch': self.entry})

    def send(self, line):
        self.socket.sendall((json.dumps(line) + '\n').encode())

    def read(self):
        while not self.ended:
            for text in self.socket.makefile():
                line = json.loads(text)
                self.said.append(line)
                if line['type'] == 'stop':
                    self.send({'type': 'stop-result', 'request': line['request'], 'result': 'nothing'})
            # As a launch does when the bar is started again.
            while not self.ended:
                time.sleep(.2)
                try:
                    self.connect()
                    break
                except OSError:
                    continue

    def end(self):
        self.ended = True
        self.socket.shutdown(socket.SHUT_RDWR)
        self.socket.close()
        os.close(self.lock)


def service(rig):
    """The login's own bar, without arguments, and two launches."""
    tree = Tree()
    rig.stop()
    os.killpg(rig.game.pid, signal.SIGTERM)
    time.sleep(.5)
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(rig.runtime / 'state'))
    bar = Bar([str(rig.args.overlay)], env, rig.session)
    second = subprocess.run([str(rig.args.overlay)], env=env, stdin=subprocess.DEVNULL, capture_output=True,
                            text=True, timeout=10)
    rig.check('a second one ends at once', second.returncode == 0 and 'already-running' in second.stdout, second)
    one, two = FakeLaunch(rig, 1), FakeLaunch(rig, 2)
    until('the launches', lambda: one.said and two.said, 5)
    rig.check('both launches are taken', one.said[0]['type'] == two.said[0]['type'] == 'registered', (one.said, two.said))
    games = [rig.scene('one', one.dir)]
    rig.overlay = bar
    rig.open()
    rig.check('it opens over the game in front', 'Game 1' in tree.names(), tree.names())
    paused = struct.unpack_from('<I', (one.dir / 'input').read_bytes(), 8)[0]
    other = struct.unpack_from('<I', (two.dir / 'input').read_bytes(), 8)[0]
    rig.check('and pauses only that one\'s controller', (paused, other) == (1, 0), (paused, other))
    rig.tab('Menu')
    rig.pad.press('down', 'a')
    time.sleep(.2)
    rig.pad.press('right', 'a')
    time.sleep(.5)
    rig.check('Stop goes to that launch alone', [line['type'] for line in one.said] == ['registered', 'stop']
              and [line['type'] for line in two.said] == ['registered'], (one.said, two.said))
    rig.close()
    games.append(rig.scene('two', two.dir))
    if rig.args.session == 'sway':
        time.sleep(.5)
    rig.open()
    names_ = tree.names()
    rig.check('and then over the other one', 'Game 2' in names_ and 'Game 1' not in names_, names_)
    two.end()
    closed = bar.wait('closed')
    rig.check('it closes when that launch ends', closed['reason'] == 'game-gone', closed)
    time.sleep(.5)
    bar.child.stdin.close()
    time.sleep(.5)
    rig.check('it stays without a terminal', bar.child.poll() is None, bar.child.poll())
    one.end()
    bar.child.send_signal(signal.SIGTERM)
    rig.check('and ends when told to', bar.child.wait(5) == 0, bar.child.returncode)
    rig.check('the layout is in the state folder', (rig.runtime / 'state/ferestre/bar.json').exists())
    rig.overlay = None


def minimizing(rig):
    """A game that minimizes itself without the focus: the login's bar notices,
    and leaves the focus alone the next time."""
    if rig.args.session == 'sway':
        return  # Sway knows no minimized windows. See the overlay's --input.
    rig.stop()
    try:
        os.killpg(rig.game.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    state = rig.runtime / 'state-minimizing'
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(state))
    bar = Bar([str(rig.args.overlay)], env, rig.session)
    launch = FakeLaunch(rig, 9)
    until('the launch', lambda: launch.said, 5)
    rig.game = rig.scene('minimizing', launch.dir, FERESTRE_TEST_MINIMIZES='1')
    shown = lambda: 'minimized' not in rig.game.log.read_text()
    rig.check('the game is there', shown())
    bar.send('open')
    closed = bar.wait('closed')
    rig.check('it closes when the game minimizes itself', closed['reason'] == 'minimized', closed)
    time.sleep(1)
    rig.check('and remembers the game', json.loads((state / 'ferestre/bar.json').read_text())['keep_focus']
              == ['PRODUCT9'])
    if bar.ready['backend'] == 'layer-shell':
        again = bar.wait('ready', 15)
        rig.check('it starts again with the other method', again['backend'] == 'x11', again)
        until('the launch again', lambda: len(launch.said) > 1, 5)
    time.sleep(1.5)
    # Not every window manager brings it back when it is asked to.
    rig.to_front('minimizing')
    before = rig.game.log.read_text().count('minimized')
    bar.send('open')
    opened = bar.wait('opened')
    time.sleep(1.5)
    bar.said()
    rig.check('now it stays open, and the game too', not bar.is_closed()
              or bar.seen[-1]['event'] == 'opened', bar.seen[-3:])
    rig.check('the game did not minimize itself', rig.game.log.read_text().count('minimized') == before)
    start = len(log(rig))
    rig.opened = opened
    rig.tab('Audio')
    rig.key('a')
    time.sleep(.2)
    leaks = [line for line in log(rig)[start:] if line.startswith(('key', 'button'))]
    rig.check('and gets no key or click', not leaks, leaks)
    rig.check('while the bar does', any(e['event'] == 'pressed' for e in bar.said()))
    bar.send('close')
    time.sleep(.5)
    rig.session.shot(rig.args.out / 'minimizing.png')
    launch.end()
    if bar.ready['backend'] == 'layer-shell':
        back = bar.wait('ready', 15)
        rig.check('and goes back to the first method without that game', back['backend'] == 'layer-shell', back)
    bar.child.send_signal(signal.SIGTERM)
    bar.child.wait(5)


CHECKS = (controller, names, keyboard, moving, outside, stop, pinned, notice, chat, service, minimizing)


def run(rig):
    wanted = os.environ.get('CHECKS', '').split()
    rig.frames.fps = 90
    for check in CHECKS:
        if wanted and check.__name__ not in wanted:
            continue
        rig.pad.connect('xbox')
        rig.pad.stick(0, 0)
        for button in range(32):
            rig.pad.map[button] = 0
        try:
            check(rig)
        except Exception as error:
            rig.check(f'{check.__name__} finished', False, f'{type(error).__name__}: {error}')
            try:
                rig.session.shot(rig.args.out / f'failed-{check.__name__}.png')
            except Exception:
                pass
    rig.stop()
