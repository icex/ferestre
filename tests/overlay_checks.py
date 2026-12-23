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
from overlay_widgets import ACHIEVEMENTS, HERE, PADS, READY, Bar, now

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
    # Small headings are grey beside the white of what they are about.
    opened = rig.open()
    time.sleep(.5)
    x, y, *_ = opened['widgets']['Session']
    image = rig.shot('greys').convert('L')
    brightest = lambda top, bottom: max(image.crop((x + 16, y + top, x + 110, y + bottom)).getdata())
    title, heading = brightest(54, 72), brightest(86, 100)
    rig.check('secondary text is grey', title > 235 and 120 < heading < 215, (title, heading))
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


def to_chat(rig):
    """Opens the bar with the chat in it, and goes into the chat."""
    opened = rig.open()
    if 'Chat' not in rig.now_open():
        rig.tab('Chat')
    until('the chat window', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    for _ in range(8):
        rig.pad.press('rb')
        if any(line['cmd'] == 'focus' for line in told(rig)):
            break
    time.sleep(.5)
    return opened


def told(rig):
    """What the chat heard from the bar."""
    return [line for line in rig.heard() if 'cmd' in line]


def paused(folder):
    return struct.unpack_from('<I', (folder / 'input').read_bytes(), 8)[0]


def leaving(rig):
    """The player goes from the chat to another program."""
    if rig.args.session == 'kwin':
        # One window over the other: without that the player sees no chat.
        layout(rig)
        rig.start()
        to_chat(rig)
        rig.pad.press('b')
        time.sleep(.4)
        place = [line for line in told(rig) if line['cmd'] == 'place'][-1]
        middle = place['x'] + place['width'] // 2, place['y'] + place['height'] // 2
        image = rig.shot('chat-over-bar')
        rig.check('the chat is over the bar while the bar has the keyboard',
                  same(image.getpixel(middle), (47, 49, 54), 2), image.getpixel(middle))
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    if rig.args.session == 'x11':
        other = rig.scene('other', None)
        rig.to_front('game')
        go, active = lambda: rig.to_front('other'), lambda: True
    else:
        state = rig.runtime / 'wayland-window'
        state.touch()
        if rig.args.session == 'sway':
            rig.session.workspace(2)
        other = rig.session.spawn([sys.executable, str(HERE / 'wayland_window.py'), str(state)],
                                  GDK_BACKEND='wayland')
        time.sleep(2)
        rig.to_front('game')
        go, active = rig.session.switch_native, lambda: state.read_text().split()[-1:] == ['True']
    to_chat(rig)
    rig.check('the chat has the keyboard', any(line == {'cmd': 'focus', 'on': True} for line in told(rig)), told(rig))
    go()
    try:
        closed = rig.overlay.wait('closed', 3)
        rig.check('going to another program from the chat closes the bar', closed['reason'] == 'switched', closed)
    except TimeoutError as error:
        rig.check('going to another program from the chat closes the bar', False, error)
    rig.check('and gives the controller back', paused(rig.bar_dir) == 0)
    (rig.chat / 'heard').write_text('')
    rig.pad.press('a', 'down')
    rig.check('nothing more is sent to the chat', not told(rig), told(rig))
    rig.check('the other program keeps the focus', active())
    os.killpg(other.pid, signal.SIGTERM)
    time.sleep(.5)
    rig.to_front('game')

    # It can lose the keyboard before the bar knows to whom.
    if rig.args.session != 'x11':
        return
    layout(rig)
    rig.start()
    to_chat(rig)
    (rig.chat / 'heard').write_text('')
    rig.say(event='blurred')
    rig.pad.press('a')
    rig.pad.stick(.9, 0)
    time.sleep(.1)
    rig.pad.stick(0, 0)
    sent = [line for line in told(rig) if line['cmd'] in ('click', 'nav', 'pointer', 'text')]
    rig.check('a chat without the keyboard is not steered', not sent, sent)


def players(rig):
    """The chat belongs to a Player, and so do its sign-ins."""
    tree = Tree()
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    to_chat(rig)
    hellos = lambda: [line['player'] for line in told(rig) if line['cmd'] == 'hello']
    rig.close()
    rig.launch(id='00000000000000f1', player='p2', name='Second')
    until('the first chat to end', lambda: told(rig)[-1]['cmd'] == 'quit', 3)
    rig.open()
    until('the second chat', lambda: len(hellos()) == 2 and told(rig)[-1]['cmd'] == 'show', 5)
    rig.check('a game of another Player gets that one\'s chat', hellos() == ['p1', 'p2'], hellos())
    # The same during a call.
    rig.say(event='call', site='discord', state='active', muted=False)
    rig.close()
    (rig.chat / 'heard').write_text('')
    rig.launch(id='00000000000000f2', player='p1', name='First')
    rig.open()
    found = tree.names()
    rig.check('during a call it asks first', 'Hang up and open the chat' in found and 'Hang up' in found, found)
    rig.check('and shows neither chat', not any(line['cmd'] in ('show', 'hello', 'hangup', 'quit') for line in told(rig)),
              told(rig))
    rig.shot('chat-other-player')
    rig.launch(id='00000000000000f3', player='p2', name='Second')
    time.sleep(.4)
    rig.check('back in a game of the call\'s Player it is there again', told(rig)[-1]['cmd'] == 'show', told(rig))
    rig.launch(id='00000000000000f4', player='p1', name='First')
    time.sleep(.4)
    (rig.chat / 'heard').write_text('')
    for _ in range(12):
        if tree.focus() == 'Hang up and open the chat':
            break
        rig.pad.press('rb')
    rig.pad.press('a')
    until('the other chat', lambda: hellos() and told(rig)[-1]['cmd'] == 'show', 5)
    said = [line['cmd'] for line in told(rig)]
    rig.check('Hang up ends the call, and the right chat opens', 'hangup' in said and 'quit' in said
              and hellos() == ['p1'] and 'Hang up' not in tree.names(), told(rig))
    rig.close()


def again(rig):
    """The chat says that it cannot work, and goes on running."""
    tree = Tree()
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    to_chat(rig)
    rig.pad.press('b')
    rig.say(event='unavailable', reason='Not today.')
    time.sleep(.3)
    for _ in range(12):
        if tree.focus() == 'Try again':
            break
        rig.pad.press('rb')
    (rig.chat / 'heard').write_text('')
    rig.pad.press('a')
    time.sleep(1.5)
    said = [line['cmd'] for line in told(rig)]
    rig.check('Try again ends the old chat and starts one that stays', 'quit' in said and 'show' in said
              and not any('stopped' in (name or '') for name in tree.names()), (said, tree.names()))
    # The on-screen keyboard, put away while its text field is still in use.
    for _ in range(8):
        if any(line['cmd'] == 'focus' for line in told(rig)):
            break
        rig.pad.press('rb')
    time.sleep(.4)
    keys = lambda: 'Shift' in tree.names()
    rig.say(event='want-keyboard', on=True)
    time.sleep(.4)
    shown = keys()
    rig.pad.press('b')
    time.sleep(.4)
    rig.check('B puts the keyboard away', shown and not keys())
    rig.pad.press('y')
    time.sleep(.4)
    rig.check('and Y brings it back at once', keys())
    rig.pad.press('b')
    time.sleep(.4)
    rig.pad.press('a')
    time.sleep(.9)
    rig.check('as does a click in the text field', keys())
    rig.pad.press('b')
    time.sleep(.4)
    rig.pad.press('a')
    rig.say(event='want-keyboard', on=False)
    time.sleep(.9)
    rig.check('and not one beside it', not keys())
    rig.close()


def twice(rig):
    """Steam Input shows the same controller a second time."""
    tree = Tree()
    layout(rig)
    rig.start()
    struct.pack_into('<i', rig.pad.map, 52, 2)
    rig.open()
    rig.pad.press('right')
    rig.check('one press goes one step', tree.focus() == 'Session', tree.focus())
    rig.pad.press('right')
    rig.overlay.requests(clear=True)
    rig.pad.press('rb', 'rb', 'a')
    asked = [r for r in rig.overlay.requests() if isinstance(r, dict) and 'set-muted' in r]
    rig.check('A mutes once', asked == [{'set-muted': True}], asked)
    rig.close()


def in_use(rig):
    """X11 does not count a controller as somebody being there."""
    if rig.args.session != 'x11':
        return
    layout(rig)
    rig.start()
    rig.launch(capabilities=[PADS, 'bar.keep-focus'])
    rig.open()
    end = time.monotonic() + 36
    while time.monotonic() < end and not rig.overlay.is_closed():
        rig.pad.press('right', 'left')
        time.sleep(1)
    rig.check('a bar used with a controller stays open', not rig.overlay.is_closed(), rig.overlay.seen[-2:])
    closed = rig.overlay.wait('closed', 40)
    rig.check('and closes when it is left alone', closed['reason'] == 'idle', closed)
    rig.overlay.wait('focus')


def locking(rig):
    """Nothing of the bar over a lock screen, and the counter back after it."""
    logind = subprocess.Popen([sys.executable, str(HERE / 'fake_logind.py')], env=rig.session.env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    rig.session.children.append(logind)
    logind.stdout.readline()

    def say(line):
        logind.stdin.write(line + '\n')
        logind.stdin.flush()
        time.sleep(.5)

    def refused(what):
        rig.overlay.said().clear()
        rig.overlay.send('open')
        end = time.monotonic() + 1.5
        while time.monotonic() < end and not any(e['event'] in ('refused', 'opened') for e in rig.overlay.said()):
            pass
        said = [e for e in rig.overlay.seen if e['event'] in ('refused', 'opened')]
        rig.check(f'it does not open {what}', len(said) == 1 and 'locked' in said[0].get('reason', ''), said)
        rig.check(f'and leaves the controller alone {what}', paused(rig.bar_dir) == 0)

    layout(rig)
    rig.start()
    plain = rig.shot('lock-before')
    layout(rig, pinned=['performance'])
    rig.start()
    time.sleep(.5)
    rig.open()
    rig.close()
    time.sleep(1)
    height = rig.session.size[1]
    spot = 60, height - 60
    # The counter is the only thing there.
    box = (28, height - 80, 224, height - 28)
    counted = lambda image: sum(not same(a, b) for a, b in zip(image.crop(box).getdata(), plain.crop(box).getdata())) > 2000
    shown = lambda name: counted(rig.shot(name))
    rig.check('the counter is there', shown('lock-pinned'), spot)
    ends = [('LockedHint true', 'LockedHint false'), ('PrepareForSleep true', 'PrepareForSleep false'),
            ('Lock', 'Unlock')]
    for start, end in ends:
        say(start)
        rig.check(f'the counter goes on {start}', not shown('lock-gone'))
        rig.state(unlocked=ACHIEVEMENTS[1])
        rig.check(f'no notice on {start}', not any(e['event'] == 'notice' for e in rig.overlay.said()))
        refused(f'after {start}')
        say(end)
        time.sleep(1.2)
        rig.check(f'the counter is back on {end}', shown('lock-back'))
    # One that never says that it is over.
    say('Lock')
    time.sleep(4.5)
    rig.check('a locker that says nothing more does not keep it away', shown('lock-late'))
    rig.open()
    rig.close()
    if rig.args.session == 'x11':
        time.sleep(1)
        subprocess.run(['xset', 's', 'activate'], env=rig.session.env, check=True)
        time.sleep(.7)
        rig.check('the counter goes with the screen saver', not shown('lock-saver'))
        subprocess.run(['xset', 's', 'reset'], env=rig.session.env, check=True)
        time.sleep(2)
        rig.check('and comes back after it', shown('lock-saver-over'))
        # One that says nothing at all.
        locker = rig.session.spawn(['i3lock', '--nofork', '--color', '00aa00'])
        time.sleep(1.5)
        refused('under i3lock')
        rig.state(unlocked=ACHIEVEMENTS[1])
        time.sleep(.5)
        image = rig.shot('lock-i3lock')
        width = rig.session.size[0]
        spots = [spot, (width // 2, height - 80), (width // 2, 40), (width - 100, 100)]
        rig.check('nothing of the bar is over i3lock', locker.poll() is None
                  and {image.getpixel(at) for at in spots} == {(0, 170, 0)}, [image.getpixel(at) for at in spots])
        locker.kill()
        time.sleep(1.5)
        # The pointer rests on the chat, and the locker comes by itself.
        rig.to_front('game')
        (rig.chat / 'heard').write_text('')
        to_chat(rig)
        # Back to the bar, so that it has the keyboard and the chat the pointer.
        rig.pad.press('b')
        time.sleep(.4)
        place = [line for line in told(rig) if line['cmd'] == 'place'][-1]
        rig.session.move(place['x'] + place['width'] // 2, place['y'] + place['height'] // 2)
        time.sleep(33)
        rig.shot('lock-over-chat-before')
        rig.check('the bar is still open', not rig.overlay.is_closed(), rig.overlay.seen[-3:])
        from Xlib import X, display
        d = display.Display(rig.session.env['DISPLAY'])
        taken = [d.screen().root.grab_keyboard(False, X.GrabModeAsync, X.GrabModeAsync, X.CurrentTime),
                 d.screen().root.grab_pointer(False, 0, X.GrabModeAsync, X.GrabModeAsync, 0, 0, X.CurrentTime)]
        d.close()
        rig.check('a locker can take the input while the pointer is over the chat', taken == [X.GrabSuccess] * 2, taken)
        locker = rig.session.spawn(['i3lock', '--nofork', '--color', '00aa00'])
        time.sleep(3)
        image = rig.shot('lock-over-chat')
        rig.check('i3lock can lock while the pointer is over the chat', locker.poll() is None
                  and {image.getpixel(at) for at in spots} == {(0, 170, 0)}, [image.getpixel(at) for at in spots])
        locker.kill()
        rig.overlay.send('close')
        time.sleep(1.5)
        rig.to_front('game')
        rig.open()
        rig.check('it opens again after that', True)
        rig.close()
    logind.stdin.close()
    logind.wait(5)


class FakeLaunch:
    """What `ferestre run` is to the bar: the folder, and one connection."""

    def __init__(self, rig, number, capabilities=(PADS,), product=None, player='ab' * 16):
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
            'product_id': f'PRODUCT{product or number}', 'title_id': '5', 'player': player,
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
    kept = lambda: [json.loads((state / 'ferestre/bar.json').read_text())[name] for name in ('keep_focus', 'minimized')]
    rig.check('and remembers it for this launch', kept() == [[], {'PRODUCT9': launch.id}], kept())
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
    rig.session.shot(rig.args.out / 'minimizing.png')
    first = bar.ready['backend']
    # The player can take that back.
    tree = Tree()
    rig.tab('Settings')
    time.sleep(.3)
    for _ in range(12):
        if tree.focus() == 'Forget this':
            break
        rig.key('ctrl', 'tab') if tree.where()[0] != 'Settings' else rig.key('down')
    rig.shot('settings-forget')
    rig.key('enter')
    time.sleep(.3)
    rig.check('Settings can forget it', kept() == [[], {}], (kept(), tree.where()))
    bar.send('close')
    bar.wait('closed')
    if first == 'layer-shell':
        back = bar.wait('ready', 15)
        rig.check('and the bar goes back to the first method', back['backend'] == first, back)
        until('the launch once more', lambda: len(launch.said) > 2, 5)
    time.sleep(2)
    # It does it in this launch and in the next one, which is no coincidence.
    for number in (9, 10):
        if number == 10:
            launch.end()
            os.killpg(rig.game.pid, signal.SIGTERM)
            if first == 'layer-shell':
                back = bar.wait('ready', 15)
                rig.check('without that game too', back['backend'] == first, back)
            launch = FakeLaunch(rig, 10, product=9)
            until('the next launch', lambda: launch.said, 5)
            rig.game = rig.scene('minimizing', launch.dir, FERESTRE_TEST_MINIMIZES='1')
        else:
            rig.to_front('minimizing')
        bar.send('open')
        closed = bar.wait('closed')
        rig.check(f'it minimizes itself in launch {number}', closed['reason'] == 'minimized', closed)
        if first == 'layer-shell':
            bar.wait('ready', 15)
            time.sleep(1)
    rig.check('the second launch marks the game for good', kept() == [['PRODUCT9'], {}], kept())
    launch.end()
    if first == 'layer-shell':
        bar.wait('ready', 15)
    bar.child.send_signal(signal.SIGTERM)
    bar.child.wait(5)


def desktops(rig):
    """The player goes to another desktop, or minimizes the game. That is not
    the game minimizing itself."""
    if rig.args.session == 'sway':
        return  # tests/overlay_session.py has its workspaces.
    rig.stop()
    try:
        os.killpg(rig.game.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    state = rig.runtime / 'state-desktops'
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(state))
    bar = Bar([str(rig.args.overlay)], env, rig.session)
    launch = FakeLaunch(rig, 7)
    until('the launch', lambda: launch.said, 5)
    rig.game = rig.scene('ordinary', launch.dir)

    def ask(kind, *data, window=None):
        from Xlib import X, display, protocol
        d = display.Display(rig.session.env['DISPLAY'])
        root = d.screen().root
        message = protocol.event.ClientMessage(window=window and d.create_resource_object('window', window) or root,
                                               client_type=d.intern_atom(kind), data=(32, [*data, *[0] * (5 - len(data))]))
        root.send_event(message, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
        d.sync()

    def kwin(path, method, *values):
        subprocess.run(['dbus-send', '--session', '--print-reply', '--dest=org.kde.KWin', path, method, *values],
                       env=rig.session.env, stdout=subprocess.DEVNULL, check=True)

    def desktop(number):
        if rig.args.session == 'kwin':
            kwin('/KWin', 'org.kde.KWin.setCurrentDesktop', f'int32:{number + 1}')
        elif rig.args.session == 'gnome':
            rig.key('super', 'pagedown' if number else 'pageup')
        else:
            ask('_NET_CURRENT_DESKTOP', number)

    def minimize():
        if rig.args.session == 'kwin':
            script = rig.runtime / 'minimize.js'
            script.write_text('workspace.windowList().forEach(w => { if (w.caption === "ordinary") w.minimized = true; });')
            kwin('/Scripting', 'org.kde.kwin.Scripting.loadScript', f'string:{script}')
            kwin('/Scripting', 'org.kde.kwin.Scripting.start')
        elif rig.args.session == 'gnome':
            # Its shortcut is for the window with the focus, which is the bar's.
            rig.session.call('org.gnome.Shell', '/org/gnome/Shell', 'org.gnome.Shell', 'Eval', '(s)',
                             'global.get_window_actors().map(a => a.meta_window)'
                             '.find(w => w.title === "ordinary").minimize()')
        else:
            from Xlib import display
            d = display.Display(rig.session.env['DISPLAY'])
            windows = d.screen().root.get_full_property(d.intern_atom('_NET_CLIENT_LIST'), 0).value
            for window in windows:
                if d.create_resource_object('window', window).get_wm_name() == 'ordinary':
                    ask('WM_CHANGE_STATE', 3, window=window)

    if rig.args.session == 'kwin':
        kwin('/VirtualDesktopManager', 'org.kde.KWin.VirtualDesktopManager.createDesktop', 'uint32:1', 'string:Two')
        time.sleep(1)
    kept = lambda: json.loads((state / 'ferestre/bar.json').read_text()) if (state / 'ferestre/bar.json').exists() else {}
    # At once, when a game that minimizes itself would do it too, and later.
    for name, leave, wait in (('another desktop', lambda: desktop(1), .3), ('another desktop, later', lambda: desktop(1), 2.5),
                              ('minimizing the game', minimize, 2.5)):
        bar.said().clear()
        bar.send('open')
        bar.wait('opened')
        time.sleep(wait)
        leave()
        try:
            closed = bar.wait('closed', 2.5)
            rig.check(f'{name} closes the bar', closed['reason'] == 'switched', closed)
        except TimeoutError as error:
            rig.check(f'{name} closes the bar', False, error)
            bar.send('close')
        rig.check(f'the controller is back after {name}', paused(launch.dir) == 0)
        time.sleep(2)
        rig.session.shot(rig.args.out / f'desktops-{wait}.png')
        rig.check(f'the game is not marked for {name}', not kept().get('keep_focus') and not kept().get('minimized'), kept())
        if leave is not minimize:
            desktop(0)
            time.sleep(1)
        rig.to_front('ordinary')
        time.sleep(.5)
    launch.end()
    bar.child.send_signal(signal.SIGTERM)
    bar.child.wait(5)


def two_players(rig):
    """Two launches of two Players, in the login's own bar."""
    rig.stop()
    try:
        os.killpg(rig.game.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    (rig.chat / 'heard').write_text('')
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(rig.runtime / 'state-players'), FERESTRE_CHAT=str(HERE / 'fake_chat.py'),
               FERESTRE_TEST_CHAT=str(rig.chat), FERESTRE_TEST_CHAT_WINDOW=rig.args.session)
    bar = rig.overlay = Bar([str(rig.args.overlay)], env, rig.session)
    one, two = FakeLaunch(rig, 21, player='aa' * 16), FakeLaunch(rig, 22, player='bb' * 16)
    until('the launches', lambda: one.said and two.said, 5)
    rig.game = rig.scene('one', one.dir)
    rig.open()
    rig.tab('Chat')
    until('the chat', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    rig.say(event='call', site='discord', state='active', muted=False)
    rig.close()
    one.end()
    time.sleep(.5)
    said = [line['cmd'] for line in told(rig)]
    rig.check('a call goes on without its Player\'s game, and knows', said.count('game-gone') == 1 and 'quit' not in said, said)
    rig.say(event='call', site=None, state='none', muted=False)
    time.sleep(.3)
    rig.check('and the chat ends with the call', told(rig)[-1]['cmd'] == 'quit', told(rig))
    two.end()
    rig.overlay = None
    bar.child.send_signal(signal.SIGTERM)
    bar.child.wait(5)


# The last ones end the picture that stands for the game.
CHECKS = (controller, twice, names, keyboard, moving, outside, stop, pinned, notice, chat, again, leaving, players,
          in_use, locking, service, minimizing, desktops, two_players)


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
