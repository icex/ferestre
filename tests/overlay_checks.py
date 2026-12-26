"""What the player can do with the bar's widgets, for `overlay_widgets.py checks`.

The order matters little: every check starts the bar anew with the layout it
needs. Nothing is judged by the bar's own word where the other side can be
asked: the saved layout, the screen reader's tree, the picture, the window
under the bar, the chat program's log.
"""
import hashlib
import itertools
import json
import os
from pathlib import Path
import queue
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time

import overlay_session as base
from overlay_session import SLOW, rest, until
from overlay_widgets import (ACHIEVEMENTS, BOATS, COLOURS, FRIENDS, HERE, HERON, LAMP, MILES, OWL, PADS, READY, Bar,
                             draw, listing, now, people)

PARTS = {'Ferestre bar', 'Session', 'Games', 'Audio', 'Performance', 'Achievements', 'Friends', 'Discord', 'Settings'}
WIDE = '{width}x{height}'
# What is around the badge of LAMP, and what a locked achievement's picture
# makes of the badge of MILES.
GROUND, DIMMED = (48, 41, 8), (94, 69, 156)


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
                try:
                    name, part = node.get_name(), node.get_parent()
                    while part and part.get_name() not in PARTS:
                        part = part.get_parent()
                    return part and part.get_name(), name
                except self.GLib.Error:
                    continue  # As in nodes().
        return None, None

    def text(self, name):
        """What is written in the field with this name."""
        kind, text = self.Atspi.StateType, self.Atspi.Text
        for node, states in self.nodes():
            if node.get_name() == name and states.contains(kind.SHOWING) and node.get_role_name() == 'text':
                return text.get_text(node, 0, text.get_character_count(node))
        return None

    def sensitive(self, name):
        kind = self.Atspi.StateType
        return [states.contains(kind.SENSITIVE) for node, states in self.nodes()
                if node.get_name() == name and states.contains(kind.SHOWING) and node.get_role_name() != 'label']

    def lit(self):
        """The buttons of the bar whose widget is open, by what they say of it."""
        kind = self.Atspi.StateType
        return {node.get_name() for node, states in self.nodes()
                if states.contains(kind.EXPANDED) and states.contains(kind.SHOWING)}

    def unnamed(self):
        """What can have the focus and says nothing."""
        kind = self.Atspi.StateType
        return [node.get_role_name() for node, states in self.nodes()
                if states.contains(kind.FOCUSABLE) and states.contains(kind.SHOWING)
                and not node.get_name() and node.get_role_name() not in ('window', 'frame', 'application')]

    def names(self):
        kind = self.Atspi.StateType
        return {node.get_name() for node, states in self.nodes() if states.contains(kind.SHOWING)}

    def says(self, words):
        """Whether these words are in anything on the screen."""
        return any(words in (name or '') for name in self.names())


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


def soon(check, timeout=8):
    """Whether it comes true. The machine may be busy."""
    try:
        return bool(until('it', check, timeout))
    except TimeoutError:
        return False


def end_game(rig):
    """Ends the picture in place of the game."""
    try:
        os.killpg(rig.game.pid, signal.SIGTERM)
        rig.game.wait(5)
    except ProcessLookupError:
        pass


def coloured(image, url, box=None):
    """How many of a picture's pixels have the colour of one of ours."""
    image = image.crop(box) if box else image
    return sum(count for count, colour in image.getcolors(1 << 24) if same(colour, COLOURS[url], 6))


def spread(image, colour, box):
    """From where to where a colour is found in a box: left, top, right and
    bottom, or None."""
    from PIL import Image, ImageChops
    part = image.crop(box)
    red, green, blue = ImageChops.difference(part, Image.new('RGB', part.size, colour)).split()
    most = ImageChops.lighter(ImageChops.lighter(red, green), blue)
    found = most.point(lambda value: 255 * (value <= 6)).getbbox()
    return found and tuple(side + box[i % 2] for i, side in enumerate(found))


def is_wide(found):
    """Whether something fills the place of an achievement's picture."""
    return found and 102 <= found[2] - found[0] <= 104 and 56 <= found[3] - found[1] <= 58


def widget(rig, name):
    x, y, width, height = rig.opened['widgets'][name]
    return x, y, x + width, y + height


def menu(rig, tree):
    rig.tab('Menu')
    until('the menu', lambda: 'Stop game…' in tree.names(), 10)


def stop_game(rig, tree):
    """The menu's Stop game, and yes."""
    menu(rig, tree)
    rig.pad.press('down', 'a')
    soon(lambda: tree.focus() == 'Keep playing')
    rig.pad.press('right', 'a')


def controller(rig):
    tree = Tree()
    layout(rig)
    rig.start()
    rig.open()
    until('the screen reader to see the bar', tree.names, 30)
    rig.check('the focus starts on Back to game', tree.focus() == 'Back to game', tree.focus())
    seen = []
    for _ in range(5):
        rig.pad.press('right')
        seen.append(tree.focus())
    rig.check('the D-pad goes along the bar',
              seen == ['Session', 'Games', 'Audio', 'Performance', 'Achievements'], seen)
    rig.pad.press('right')
    rig.pad.press('left')
    rig.pad.press('a')
    rest(.2)
    rig.check('A opens a widget', 'achievements' in next(iter(rig.layout_now()['screens'].values()))['open'],
              rig.layout_now())
    rig.pad.stick(0, 1)
    rig.pad.stick(0, 0)
    rig.check('the stick goes from the bar into that widget', soon(lambda: tree.where()[0] == 'Achievements'),
              tree.where())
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
    rest(.3)
    rig.check('the Xbox button is not the open bar\'s to act on',
              not rig.overlay.is_closed())
    rig.pad.press('b')
    rest(.2)
    rig.check('B goes back to the bar first', tree.focus() == 'Audio'
              and not rig.overlay.is_closed(), tree.focus())
    rig.pad.press('b')
    closed = rig.overlay.wait('closed')
    rig.check('and then closes it', closed['reason'] == 'back', closed)
    rig.overlay.wait('focus')
    polls = rig.pad.polls()
    rest(.5)
    rig.check('nothing reads the controller of a closed bar', rig.pad.polls() == polls)

    # The button that opened it is still down.
    rig.pad.map[0] = 1
    rig.overlay.requests(clear=True)
    rig.open()
    rest(.3)
    rig.pad.map[0] = 0
    rest(.3)
    rig.check('a button held while it opens does nothing', not any(
        e['event'] in ('closed', 'pressed') for e in rig.overlay.said()), rig.overlay.seen)
    rig.close()

    # Without a runtime that keeps the pad from the game the bar has to do it,
    # as in overlay_pads.py. It cannot here: this SDL does not name the device.
    layout(rig)
    rig.start(capabilities=())
    rig.launch(capabilities=[])
    rig.open()
    rig.pad.press('right', 'a', 'b')
    names = tree.names()
    rig.check('a controller that the game gets too does nothing in the bar',
              tree.focus() == 'Back to game' and not rig.overlay.is_closed(), (tree.focus(), rig.overlay.seen))
    rig.check('and the bar says why',
              "This controller can't be used in the bar with this game's Proton" in names, names)
    rig.close()


def names(rig):
    tree = Tree()
    layout(rig, **screen(rig, ['session', 'audio', 'performance', 'achievements', 'friends', 'settings']))
    rig.start()
    rig.open()
    until('the screen reader to see the bar', tree.names, 30)
    unnamed = tree.unnamed()
    rig.check('everything that takes the focus has a name', not unnamed, unnamed)
    found = tree.names()
    want = {'Back to game', 'Menu', 'Session', 'Chat', 'Discord', 'Settings', 'Close Friends', 'Game volume'}
    rig.check('a screen reader finds the parts', want <= found, want - found)
    rig.close()
    # Small headings are grey beside the white of what they are about.
    opened = rig.open()
    rest(.5)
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
    rig.check('Ctrl+Tab goes to the first widget', tree.where() == ('Session', 'Back to game'), tree.where())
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
        rest(.03)
    rig.session.button(False)
    rest(.2)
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
    rest(.1)
    rig.session.move(2, 2)
    rig.session.button(False)
    rest(.2)
    rig.check('it stays inside the screen', min(places(rig)['audio']) >= 0, places(rig))
    menu(rig, Tree())
    rig.key('down')
    rig.key('down')
    rig.key('enter')
    rest(.5)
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
    rest(.4)
    rig.check('a click inside a widget leaves it open', not rig.overlay.is_closed())
    width, height = rig.session.size
    rig.session.move(width / 2, height / 2)
    rig.press_button()
    rig.check('a click beside the widgets closes it', rig.overlay.wait('closed')['reason'] == 'outside')
    rig.overlay.wait('focus')
    rest(.2)
    leaks = [line for line in log(rig)[start:] if line.startswith(('button', 'key'))]
    rig.check('and the game gets neither', not leaks, leaks)


def taps(rig):
    """Quick clicks while the page changes all the time. GTK then looks for the
    pointer again and again, also just before it hears that a button is up."""
    layout(rig)
    rig.start()
    rig.open()
    over = threading.Event()

    def change():
        for number in itertools.count():
            if over.wait(.01):
                return
            rig.state(audio=dict(READY['audio'], volume=number % 100 / 100))

    changing = threading.Thread(target=change)
    changing.start()
    try:
        heard = [rig.tab(name) for name in ('Friends', 'Achievements') * 60]
    finally:
        over.set()
        changing.join()
    rig.check('no quick click is lost', all(heard), f'{heard.count(False)} of {len(heard)}')
    rig.close()


def stop(rig):
    tree = Tree()
    layout(rig)
    rig.start()
    rig.open()
    menu(rig, tree)
    rig.pad.press('down', 'a')
    rig.check('Stop game asks first', soon(lambda: tree.focus() == 'Keep playing')
              and 'stop' not in rig.overlay.requests(), (tree.focus(), rig.overlay.requests()))
    rig.pad.press('a')
    rig.check('Keep playing sends nothing', 'stop' not in rig.overlay.requests())
    stop_game(rig, tree)
    rig.check('Close the game asks for it', rig.overlay.requests().count('stop') == 1, rig.overlay.requests())
    rig.state(stop='no-answer')
    rest(.2)
    rig.check('the answer is shown', any('answer' in (name or '') for name in tree.names()), tree.names())
    rig.check('and the focus is where the question was asked', tree.where() == ('Session', 'Back to game'), tree.where())
    rig.close()
    rig.launch(can_stop=False)
    rig.open()
    rig.check('without a way to stop the game its button is off, and it says why',
              tree.sensitive('Stop game') == [False] and any("can't close" in (n or '') for n in tree.names()),
              tree.sensitive('Stop game'))
    rig.close()


def suspend(rig):
    """Session's Suspend, with the controller and by its reason."""
    tree = Tree()
    layout(rig)
    rig.start()
    rig.open()
    rig.check('without the setting there is no Suspend', not tree.sensitive('Suspend'), tree.names())
    rig.close()
    rig.launch(can_suspend=True)
    rig.open()
    rig.check('Suspend is there and says what it costs',
              tree.sensitive('Suspend') == [True] and tree.says('disconnects online play'), tree.names())
    rig.shot('suspend')
    x, _, width, _ = rig.opened['widgets']['Session']
    rig.check('and the widget still fits', x + width <= rig.session.size[0], rig.opened['widgets'])
    rig.pad.press('rb')
    rig.check('RB goes to the widget', soon(lambda: tree.where()[0] == 'Session'), tree.where())
    for _ in range(4):
        if tree.where() == ('Session', 'Suspend'):
            break
        rig.pad.press('down')
        rest(.3)
    rig.check('and down to Suspend', tree.where() == ('Session', 'Suspend'), tree.where())
    rig.pad.press('a')
    closed = rig.overlay.wait('closed')
    rig.check('it closes the bar and asks for it once', closed['reason'] == 'suspend'
              and rig.overlay.requests().count('suspend') == 1, (closed, rig.overlay.requests()))
    why = 'This game uses anti-cheat, which may take the pause for cheating.'
    rig.launch(can_suspend=False, suspend_refusal=why)
    rig.open()
    rig.check('where it cannot be suspended the button is off, and it says why',
              tree.sensitive('Suspend') == [False] and tree.says(why), tree.names())
    rig.shot('suspend-refused')
    rig.close()


def same(a, b, near=12):
    return all(abs(p - q) <= near for p, q in zip(a, b))


def pinned(rig):
    layout(rig)
    rig.start()
    plain = rig.shot('before-pin')
    rig.open()
    rig.pad.press('rb', 'rb', 'rb', 'x')
    rest(.2)
    rig.check('X pins the widget', rig.layout_now()['pinned'] == ['performance'], rig.layout_now())
    rig.close()
    rest(.8)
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
    rest(.2)
    got = [line.split()[0] for line in log(rig)[start:] if line.startswith(('button', 'key'))]
    rig.check('a click on it goes through to the game', got == ['button-down', 'button-up', 'key-down', 'key-up'], got)
    shown = lambda: not same(rig.shot('pinned-now').getpixel(spot), plain.getpixel(spot))
    other = rig.scene('other', None)
    if rig.args.session == 'sway':
        rest(.5)
    rest(1)
    image = rig.shot('pinned-other')
    # The other window has the same picture.
    rig.check('it hides while another window is in front', same(image.getpixel(spot), plain.getpixel(spot)),
              (image.getpixel(spot), plain.getpixel(spot)))
    os.killpg(other.pid, signal.SIGTERM)
    rest(1)
    if rig.args.session == 'sway':
        # The other window took the only place for a fullscreen one.
        subprocess.run(['swaymsg', 'fullscreen', 'enable'], env=rig.session.env, check=True,
                       stdout=subprocess.DEVNULL)
    rest(1)
    rig.check('and comes back with the game', shown())
    rig.open()
    rig.pad.press('rb', 'rb', 'rb', 'x')
    rest(.2)
    rig.close()
    rest(.8)
    rig.check('unpinned it is gone', not shown())


def unanswered(rig):
    """The desktop says that it tells each window when a frame of it is on
    screen, and does not. GNOME forgets that at times for a window it does not
    manage, as the bar's are on X11."""
    if rig.args.session != 'x11':
        return
    from Xlib import X, Xatom, display
    x = display.Display(rig.session.env['DISPLAY'])
    root, name = x.screen().root, x.intern_atom('_NET_SUPPORTED')
    before = root.get_full_property(name, Xatom.ATOM).value
    layout(rig, pinned=['performance'])
    root.change_property(name, Xatom.ATOM, 32, [x.intern_atom('_NET_WM_FRAME_DRAWN')], X.PropModeAppend)
    x.sync()
    try:
        rig.start()
        left, top, width, height = rig.open()['widgets']['Session']
        box = int(left), int(top), int(left + width), int(top + height)
        image = rig.shot('unanswered-open').crop(box)
        rig.tab('Session')
        rest(.5)
        changed = sum(not same(a, b) for a, b in zip(image.getdata(), rig.shot('unanswered-less').crop(box).getdata()))
        rig.check('the open bar is painted without a word from the compositor', changed > width * height / 2,
                  (changed, box))
        rig.close()
        rest(.8)
        corner = 0, rig.session.size[1] * 2 // 3, rig.session.size[0] // 3, rig.session.size[1]
        image = rig.shot('unanswered-counter').crop(corner)
        rig.frames.fps = 45
        rest(3)
        changed = sum(not same(a, b) for a, b in
                      zip(image.getdata(), rig.shot('unanswered-count').crop(corner).getdata()))
        rig.check('and so is the pinned counter', changed > 20, changed)
    finally:
        rig.frames.fps = 90
        rig.stop()
        root.change_property(name, Xatom.ATOM, 32, before, X.PropModeReplace)
        x.sync()
        x.close()


def notice(rig):
    layout(rig)
    rig.start()
    plain = rig.shot('before-notice')
    rig.open()
    rig.close()
    start = len(log(rig))
    rig.state(unlocked=ACHIEVEMENTS[0])
    rig.overlay.wait('notice')
    rest(.3)
    image = rig.shot('notice')
    width, height = rig.session.size
    spots = [(x, height - 80) for x in range(0, width, 4)]
    changed = [spot for spot in spots if not same(image.getpixel(spot), plain.getpixel(spot))]
    rig.check('an unlock shows a notice at the bottom', changed
              and width / 4 < changed[0][0] and changed[-1][0] < width * 3 / 4, changed[:1])
    found = spread(image, GROUND, (width // 4, height - 160, width // 2, height))
    rig.check('with the picture the list has', is_wide(found), found)
    rig.key('a')
    rest(.2)
    got = [line.split()[0] for line in log(rig)[start:] if line.startswith(('focus-out', 'key'))]
    rig.check('and the game keeps the keyboard', got == ['key-down', 'key-up'], got)
    rest(6)
    image = rig.shot('notice-after')
    rig.check('it goes away by itself', all(same(image.getpixel(s), plain.getpixel(s)) for s in spots))

    def lightest(name, up):
        """Its text, which is white, at so many pixels from the bottom. The
        picture is left of the middle."""
        rest(.5)
        image = rig.shot(name).crop((width // 2, height - up - 50, width * 3 // 4, height - up - 10))
        return max(sum(pixel) for pixel in image.getdata())

    rig.state(unlocked=ACHIEVEMENTS[1])
    rig.overlay.wait('notice')
    closed = lightest('notice-closed', 56)
    rig.open()
    rig.state(unlocked=ACHIEVEMENTS[1])
    rig.overlay.wait('notice')
    opened = lightest('notice-open', 90)
    rig.check('the open bar does not dim it', opened > closed - 30 > 600, (closed, opened))


def resized(rig):
    """The game starts in a small window, where there is one widget at a time,
    and then takes the whole screen."""
    said = rig.args.out / f'{rig.args.prefix}session.log'
    layout(rig, **screen(rig, ['session', 'friends']))
    rig.start()
    end_game(rig)
    rig.game = rig.scene('small', rig.bar_dir, window=(1280, 720))
    rig.open()
    small = rig.opened['widgets']
    rig.tab('Audio')
    rig.close()
    end_game(rig)
    rig.game = rig.scene('game', rig.bar_dir)
    before = said.stat().st_size
    for _ in range(2):
        opened = rig.open()
        rig.close()
    width = opened['widgets']['Session'][2] / opened['scale']
    rig.check('a widget gets narrower with the room there is', small['Session'][2] / opened['scale'] == 480 > width,
              (small, opened['widgets']))
    with said.open() as file:
        file.seek(before)
        warned = [line.strip() for line in file if '-WARNING' in line or '-CRITICAL' in line]
    rig.check('and GTK finds nothing wrong with it', not warned, warned[:3])


def to_unlocked(rig, tree):
    """To the first achievement that is unlocked, which may have to be scrolled to."""
    for _ in range(8):
        if tree.where()[0] == 'Achievements':
            break
        rig.pad.press('rb')
    for _ in range(12):
        if 'First Light' in (tree.where()[1] or ''):
            break
        rig.pad.press('down')
    rest(.3)


def lists(rig):
    """Friends and achievements: their pictures, and what goes wrong."""
    tree = Tree()
    late = rig.art.pop(MILES)
    layout(rig, **screen(rig, ['session', 'achievements', 'friends']))
    rig.start()
    rig.open()
    pictures = lambda: [r['picture'] for r in rig.overlay.requests() if isinstance(r, dict) and 'picture' in r]
    asked, gone = pictures(), 'https://pictures.example/gone.png'
    # The sizes that were fetched before anybody looked.
    sizes = {**dict.fromkeys((HERON, OWL, gone), 100), **dict.fromkeys((LAMP, BOATS, MILES), 208)}
    rig.check('each picture is asked for once, in the size there is', len(asked) == len(sizes)
              and {picture['url']: picture['px'] for picture in asked} == sizes, asked)
    faces, icons = widget(rig, 'Friends'), widget(rig, 'Achievements')
    rig.check('friends have their pictures', soon(lambda: coloured(rig.shot('lists'), HERON, faces) > 500))
    image = rig.shot('lists')
    rig.check('one that cannot be had leaves a plain tile', not spread(image, DIMMED, icons)
              and not coloured(image, MILES, icons), spread(image, DIMMED, icons))
    draw(MILES, late)
    rig.state(picture={'url': MILES, 'path': str(late)})
    rig.check('and shows by itself when it comes late', soon(lambda: spread(rig.shot('lists'), DIMMED, icons)))
    image = rig.shot('lists')
    left, top, right, bottom = spread(image, DIMMED, icons) or (0, 0, 0, 0)
    # Its badge is in the middle, and at the bottom right is a lock.
    lock = (left + right) // 2 + 28, (top + bottom) // 2 + 5
    lightest = max(sum(pixel) for pixel in image.crop((*lock, lock[0] + 20, lock[1] + 20)).getdata())
    rig.check('a locked one is a little dimmed and has a lock', 17 <= right - left <= 21 and lightest > 600
              and not coloured(image, MILES, icons), (left, top, right, bottom, lightest))
    to_unlocked(rig, tree)
    found = spread(rig.shot('lists'), GROUND, icons)
    rig.check('and an achievement a wide one, at the left of its row', is_wide(found) and found[0] - icons[0] < 25, found)
    rig.art[MILES] = late
    rig.close()
    rig.open()
    asked = [picture['url'] for picture in pictures()]
    rig.check('the next time only the missing one is asked for again', asked == [gone], asked)
    owls = coloured(image, OWL, faces)
    rig.state(picture={'url': gone, 'path': str(rig.art[OWL])})
    rig.check('and comes into the row that is still there', soon(
        lambda: coloured(rig.shot('lists'), OWL, faces) > 1.5 * owls), owls)

    # Whose friends they are is not known, and the player tries again without
    # letting go of the controller.
    rig.launch(id='00000000000000d1')
    rig.state(nobody='unreadable')
    until('the message', lambda: 'Ferestre\'s accounts could not be read.' in tree.names())
    for _ in range(8):
        if tree.where() == ('Friends', 'Try again'):
            break
        rig.pad.press('rb')
    rig.check('without them Friends says why', tree.where() == ('Friends', 'Try again'), tree.where())
    rig.overlay.requests(clear=True)
    rig.pad.press('a')
    rig.check('Try again asks for it', {'refresh': 'friends'} in rig.overlay.requests(), rig.overlay.requests())
    rig.state(nobody='loading')
    rest(.3)
    during = tree.where()
    rig.shot('lists-loading')
    rig.state(nobody='unreadable')
    rest(.3)
    again_ = tree.where()
    rig.state(people=READY['people'])
    until('the list', lambda: tree.says('MarmaladeOwl'))
    after = tree.where()
    rig.check('and the focus stays in the widget, whatever comes', during == ('Friends', 'Loading…')
              and again_ == ('Friends', 'Try again') and after[0] == 'Friends' and after[1], (during, again_, after))
    for _ in range(4):
        if 'MarmaladeOwl' in (tree.where()[1] or ''):
            break
        rig.pad.press('down')
    owl = tree.where()
    rig.state(people=people(FRIENDS[1:]))
    rest(.3)
    rig.check('nor do newer lists move it', 'MarmaladeOwl' in (owl[1] or '') and tree.where() == owl,
              (owl, tree.where()))

    # A client from before these lists.
    rig.state(people={'support': 'TooOld'}, achievements=listing('too-old'))
    shown = lambda: tree.names() & {'Friends', 'Chat', 'Achievements', 'Close Friends', 'Close Achievements'}
    rig.check('without a client for them they have no place on the bar', soon(lambda: not shown()), shown())
    rig.check('and the focus is not lost with them', soon(lambda: tree.where()[0] in ('Ferestre bar', 'Session')),
              tree.where())
    # The tabs have moved.
    rig.close()
    rig.open()
    rig.tab('Settings')
    rig.check('Settings says why', soon(lambda: any('Not on the bar: Friends and Achievements' in (name or '')
                                                    for name in tree.names())), tree.names())
    rig.shot('lists-too-old')
    rig.state(people=READY['people'], achievements=READY['achievements'])
    rig.check('and with a newer one they are back', soon(lambda: {'Close Friends', 'Close Achievements'} <= tree.names()),
              tree.names())
    rig.close()


def chat(rig):
    tree = Tree()
    heard = lambda *cmds: [line for line in rig.heard() if line.get('cmd') in cmds]
    clear = lambda: (rig.chat / 'heard').write_text('')
    x11 = rig.args.session == 'x11'
    layout(rig)
    rig.start()
    rig.open()
    rest(.4)
    rig.check('the chat is not started for nothing', not rig.heard(), rig.heard())
    rig.tab('Discord')
    until('the chat window', lambda: heard('show'), 5)
    hello, place = heard('hello')[0], heard('place')[-1]
    rig.check('it is told who plays and where', hello['version'] == 1 and hello['player'] == 'p1'
              and hello['display'] == ('x11' if rig.args.session in ('x11', 'gnome') else 'layer'), hello)
    rig.close()
    opened = rig.open()
    x, y, width, height = opened['widgets']['Discord']
    scale = opened['scale']
    inside = (place['x'] * scale >= x and place['y'] * scale > y + 30 * scale
              and (place['x'] + place['width']) * scale <= x + width
              and (place['y'] + place['height']) * scale <= y + height)
    rig.check('its place is inside the widget', inside and place['width'] > 300, (place, opened['widgets']['Discord']))
    rig.check('it is hidden with the bar and shown again', [line['cmd'] for line in heard('show', 'hide')]
              == ['show', 'hide', 'show'], heard('show', 'hide'))

    # With the controller.
    clear()
    rig.overlay.seen.clear()
    for _ in range(6):
        rig.pad.press('rb')
        if heard('focus'):
            break
    rest(.3)
    rig.check('RB goes into the chat', heard('focus') == [{'cmd': 'focus', 'on': True}], rig.heard())
    rest(1.2)
    rig.check('the bar stays open when the chat has the focus',
              not rig.overlay.is_closed(), rig.overlay.seen)
    start = len(log(rig))
    rig.pad.stick(.9, 0)
    rest(.3)
    rig.pad.stick(0, 0)
    rig.pad.press('a', 'down')
    pointer = heard('pointer')
    rig.check('the stick moves its pointer', pointer and all(p['dx'] > 0 and p['dy'] == 0 for p in pointer), pointer[:2])
    rig.check('A clicks and the D-pad goes on', heard('click') and heard('nav') == [{'cmd': 'nav', 'key': 'down'}],
              heard('click', 'nav'))
    if x11:
        rig.key('b')
        rest(.2)
        rig.check('its window has the keyboard', any(line.get('window') == 'key' for line in rig.heard()), rig.heard()[-3:])
    rig.say(event='want-keyboard', on=True)
    rest(.4)
    rig.check('it gets a keyboard on screen', tree.focus() == 'q', tree.focus())
    rig.shot('chat-keyboard')
    clear()
    rig.pad.press('a', 'right', 'a', 'y', 'x', 'menu')
    text = [line['text'] for line in heard('text')]
    rig.check('and what is typed there', text == ['q', 'w', ' ', '\b', '\n'], text)
    rig.pad.press('b')
    rest(.3)
    rig.check('B hides the keyboard and goes back to the chat', heard('focus')[-1:] == [{'cmd': 'focus', 'on': True}],
              heard('focus'))
    rig.pad.press('b')
    rest(.2)
    rig.check('B leaves the chat', tree.focus() == 'Discord' and heard('focus')[-1] == {'cmd': 'focus', 'on': False},
              (tree.focus(), heard('focus')))
    rig.check('the game got none of it', not [line for line in log(rig)[start:] if line.startswith(('key', 'button'))],
              log(rig)[start:])

    # A call.
    rig.say(event='call', site='discord', state='active', muted=False)
    rest(.2)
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
    rest(.2)
    rig.check('and that reaches the chat', heard('mute') == [{'cmd': 'mute', 'on': True}] and heard('hangup'),
              rig.heard())
    if x11:
        rig.say(event='call', site=None, state='none', muted=False)
        px, py = (place['x'] + place['width'] / 2) * scale, (place['y'] + place['height'] / 2) * scale
        rig.session.move(px, py)
        rest(.3)
        rig.press_button()
        rest(.3)
        clicks = [line for line in rig.heard() if line.get('window') == 'click']
        rig.check('the mouse can click in its window', clicks and not rig.overlay.is_closed(), (clicks, rig.overlay.seen))
        spot = rig.opened['buttons']['Session']
        rig.click(spot)
        rest(.2)
        rig.check('and then in the bar again', any(e['event'] == 'pressed' for e in rig.overlay.said()), rig.overlay.seen)
        rig.check('without a click for the game', not [line for line in log(rig)[start:] if line.startswith('button')])
    # It crashes.
    rig.say(event='call', site='discord', state='active', muted=False)
    with (rig.chat / 'say').open('w') as fifo:
        fifo.write('die\n')
    rest(.5)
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
    rest(.3)
    rig.check('and the player is in it', heard('focus') == [{'cmd': 'focus', 'on': True}] and tree.focus() is None,
              (heard('focus'), tree.where()))
    # Its own keys: Esc leaves it, as B does.
    rig.say(event='close-request')
    rest(.3)
    rig.check('Esc in the chat only leaves it', heard('focus')[-1] == {'cmd': 'focus', 'on': False}
              and 'Discord' in rig.now_open() and not heard('hide'), (heard('focus', 'hide'), rig.now_open()))
    rig.close()
    rig.open()
    clear()
    rig.overlay.child.send_signal(signal.SIGTERM)
    rig.overlay.child.wait(5)
    rig.check('the chat is told to end with the bar', heard('quit') == [{'cmd': 'quit'}], rig.heard())
    rig.overlay = None
    rest(.3)
    left = subprocess.run(['pgrep', '-f', 'fake_chat.py'], capture_output=True, text=True).stdout.split()
    rig.check('and nothing of it is left', not left, left)
    rig.start(FERESTRE_CHAT='/missing/ferestre-chat')
    rig.open()
    rest(.3)
    if 'Discord' not in rig.now_open():
        rig.tab('Discord')
    rest(.3)
    rig.check('without the program it says so', any('not installed' in (n or '') for n in tree.names()), tree.names())
    rig.close()


def to_chat(rig):
    """Opens the bar with the chat in it, and goes into the chat."""
    opened = rig.open()
    if 'Discord' not in rig.now_open():
        rig.tab('Discord')
    until('the chat window', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    for _ in range(8):
        rig.pad.press('rb')
        if any(line['cmd'] == 'focus' for line in told(rig)):
            break
    rest(.5)
    return opened


def told(rig):
    """What the chat heard from the bar."""
    return [line for line in rig.heard() if 'cmd' in line]


def paused(folder):
    return struct.unpack_from('<I', (folder / 'input').read_bytes(), 8)[0]


def other_program(rig):
    """One that waits behind the game, what brings it to the front, and whether
    it is there."""
    if rig.args.session == 'x11':
        other = rig.scene('other', None)
        rig.to_front('game')
        return other, lambda: rig.to_front('other'), lambda: True
    state = rig.runtime / 'wayland-window'
    state.write_text('')
    if rig.args.session == 'sway':
        rig.session.workspace(2)
    other = rig.session.spawn([sys.executable, str(HERE / 'wayland_window.py'), str(state)],
                              GDK_BACKEND='wayland')
    # It can take the focus when it comes, and that can be late.
    until('the other window', state.read_text, 20)
    rest(1)
    rig.to_front('game')
    return other, rig.session.switch_native, lambda: state.read_text().split()[-1:] == ['True']


def leaving(rig):
    """The player goes from the chat to another program."""
    if rig.args.session == 'kwin':
        # One window over the other: without that the player sees no chat.
        layout(rig)
        rig.start()
        to_chat(rig)
        rig.pad.press('b')
        rest(.4)
        place = [line for line in told(rig) if line['cmd'] == 'place'][-1]
        middle = place['x'] + place['width'] // 2, place['y'] + place['height'] // 2
        image = rig.shot('chat-over-bar')
        rig.check('the chat is over the bar while the bar has the keyboard',
                  same(image.getpixel(middle), (47, 49, 54), 2), image.getpixel(middle))
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    other, go, active = other_program(rig)
    to_chat(rig)
    rig.check('the chat has the keyboard', any(line == {'cmd': 'focus', 'on': True} for line in told(rig)), told(rig))
    go()
    try:
        closed = rig.overlay.wait('closed', 3)
        rig.check('going to another program from the chat closes the bar', closed['reason'] == 'switched', closed)
    except TimeoutError as error:
        rig.check('going to another program from the chat closes the bar', False, error)
    rig.check('and gives the controller back', paused(rig.bar_dir) == 0)
    until('the chat to hide', lambda: any(line['cmd'] == 'hide' for line in told(rig)), 5)
    (rig.chat / 'heard').write_text('')
    rig.pad.press('a', 'down')
    rig.check('nothing more is sent to the chat', not told(rig), told(rig))
    rig.check('the other program keeps the focus', soon(active))
    os.killpg(other.pid, signal.SIGTERM)
    rest(.5)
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
    rest(.1)
    rig.pad.stick(0, 0)
    sent = [line for line in told(rig) if line['cmd'] in ('click', 'nav', 'pointer', 'text')]
    rig.check('a chat without the keyboard is not steered', not sent, sent)


CALL = dict(event='call', site='discord', state='active', muted=False)
NO_CALL = dict(event='call', site=None, state='none', muted=False)


def microphone(rig):
    """With the bar closed a small sign says that somebody can hear the player.
    Desktops keep notifications from fullscreen games."""
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    rig.open()
    rig.tab('Discord')
    until('the chat window', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    rig.close()
    rest(.5)
    middle, scale = rig.session.size[0] // 2, rig.opened['scale']
    place = middle - 60 * scale, 0, middle + 60 * scale, 90 * scale
    look = lambda name: rig.shot(name).crop(place)
    differ = lambda a, b: sum(not same(p, q) for p, q in zip(a.getdata(), b.getdata())) > 200
    plain = look('sign-none')
    there = lambda: differ(look('sign'), plain)
    rig.check('without a call there is no sign', not there())
    rig.say(**CALL)
    rig.check('a call with the bar closed has one', soon(there))
    rig.say(**dict(CALL, muted=True))
    rig.check('and a muted one has none', soon(lambda: not there()))
    rig.say(**CALL)
    rig.check('it is back when the microphone is', soon(there))
    rig.open()
    rest(.3)
    rig.close()
    rig.check('also after the bar was open', soon(there))
    # The microphone is on wherever the player is.
    other, go, active = other_program(rig)
    go()
    until('the other program', active)
    rest(1.5)
    during = look('sign-elsewhere')
    rig.say(**dict(CALL, muted=True))
    rest(1.5)
    rig.check('it stays over what the player goes to', differ(during, look('sign-elsewhere-muted')))
    rig.say(**CALL)
    os.killpg(other.pid, signal.SIGTERM)
    rest(.5)
    rig.to_front('game')
    rig.check('and is over the game again', soon(there))
    start = len(log(rig))
    rig.session.move(middle, 30 * scale)
    rig.press_button()
    rest(.3)
    rig.check('a click on it is the game\'s', any(line.startswith('button') for line in log(rig)[start:]),
              log(rig)[start:])
    rig.say(**NO_CALL)
    rig.check('it goes with the call', soon(lambda: not there()))
    rig.stop()


def kept_out(rig):
    """A game that has to keep the focus: the chat would take it."""
    if rig.args.session not in ('x11', 'gnome'):
        return
    tree = Tree()
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    rig.open()
    rig.tab('Discord')
    until('the chat window', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    rig.say(**CALL)
    rig.close()
    (rig.chat / 'heard').write_text('')
    rig.launch(capabilities=[PADS, 'bar.keep-focus'])
    rig.open()
    rest(.3)
    found = tree.names()
    rig.check('the widget says that the chat cannot open there', 'Discord can\'t open over this game' in found, found)
    rig.check('and that the call goes on', {'Mute the microphone', 'Hang up'} <= found
              and any('The call goes on' in (name or '') for name in found), found)
    rig.shot('chat-kept-out')
    rig.pad.press(*['rb'] * 7)
    rig.click(rig.opened['widgets']['Discord'])
    rest(.3)
    rig.say(event='focused')
    rest(.5)
    said = [line['cmd'] for line in told(rig)]
    rig.check('nothing leads into it', not {'show', 'focus'} & set(said) and not rig.overlay.is_closed(), said)
    rig.close()
    rig.launch(capabilities=[PADS])
    rig.open()
    rig.check('in another game it is there again', soon(lambda: told(rig)[-1]['cmd'] == 'show'), told(rig))
    rig.say(**NO_CALL)
    rig.close()


def locked_calls(rig):
    """An X11 locker that a key or a timer starts tells nobody, and a call may
    not go on unmuted behind it."""
    if rig.args.session != 'x11':
        return
    # Whatever in the bar notices a lock says so, and the chat counts it once.
    heard = lambda: [line for line, _ in itertools.groupby(line for line in told(rig) if line['cmd'] == 'lock')]
    for name in 'with the bar closed', 'with something pinned', 'from the chat':
        layout(rig, pinned=['performance'] if 'pinned' in name else [])
        (rig.chat / 'heard').write_text('')
        rig.start()
        to_chat(rig)
        rig.say(**CALL)
        rest(.3)
        if name != 'from the chat':
            rig.pad.press('b')
            rig.close()
        rest(1)
        child = locker(rig, 'i3lock')
        rig.check(f'the chat hears of a locker {name}', soon(lambda: heard() == [LOCK], 3) and child.poll() is None, heard())
        rig.check(f'and the bar is closed {name}', soon(rig.overlay.is_closed, 3), rig.overlay.seen[-2:])
        child.kill()
        child.wait()
        rig.check(f'and that it is gone {name}', soon(lambda: heard() == [LOCK, FREE], 3), heard())
        rig.to_front('game')
    # The game is gone, and the call goes on.
    os.killpg(rig.game.pid, signal.SIGTERM)
    rest(1)
    (rig.chat / 'heard').write_text('')
    child = locker(rig, 'i3lock')
    rig.check('without a game too', soon(lambda: heard() == [LOCK], 3) and child.poll() is None, heard())
    child.kill()
    child.wait()
    rig.stop()
    rig.game = rig.scene('game', rig.bar_dir)
    rest(1)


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
    rig.check('during a call it asks first', 'Hang up and open Discord' in found and 'Hang up' in found, found)
    rig.check('and shows neither chat', not any(line['cmd'] in ('show', 'hello', 'hangup', 'quit') for line in told(rig)),
              told(rig))
    rig.shot('chat-other-player')
    rig.launch(id='00000000000000f3', player='p2', name='Second')
    rest(.4)
    rig.check('back in a game of the call\'s Player it is there again', told(rig)[-1]['cmd'] == 'show', told(rig))
    rig.launch(id='00000000000000f4', player='p1', name='First')
    rest(.4)
    (rig.chat / 'heard').write_text('')
    for _ in range(12):
        if tree.focus() == 'Hang up and open Discord':
            break
        rig.pad.press('rb')
    rig.pad.press('a')
    # It can get the focus at once, and is told so right after.
    shown = lambda: [line['cmd'] for line in told(rig) if line['cmd'] in ('show', 'hide')][-1:] == ['show']
    until('the other chat', lambda: hellos() and shown(), 5)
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
    rest(.3)
    for _ in range(12):
        if tree.focus() == 'Try again':
            break
        rig.pad.press('rb')
    (rig.chat / 'heard').write_text('')
    rig.pad.press('a')
    until('the chat to show', lambda: any(line['cmd'] == 'show' for line in told(rig)), 8)
    rest(1)
    said = [line['cmd'] for line in told(rig)]
    rig.check('Try again ends the old chat and starts one that stays', 'quit' in said and 'show' in said
              and not any('stopped' in (name or '') for name in tree.names()), (said, tree.names()))
    # The on-screen keyboard, put away while its text field is still in use.
    for _ in range(8):
        if any(line['cmd'] == 'focus' for line in told(rig)):
            break
        rig.pad.press('rb')
    rest(.4)
    keys = lambda: 'Shift' in tree.names()
    rig.say(event='want-keyboard', on=True)
    rest(.4)
    shown = keys()
    rig.pad.press('b')
    rest(.4)
    rig.check('B puts the keyboard away', shown and not keys())
    rig.pad.press('y')
    rest(.4)
    rig.check('and Y brings it back at once', keys())
    rig.pad.press('b')
    rest(.4)
    rig.pad.press('a')
    rest(.9)
    rig.check('as does a click in the text field', keys())
    rig.pad.press('b')
    rest(.4)
    rig.pad.press('a')
    rig.say(event='want-keyboard', on=False)
    rest(.9)
    rig.check('and not one beside it', not keys())
    rig.close()


def uncounted(rig):
    """A game whose frames nobody counts, and one that counts them later. The
    widget is drawn every half second, and has something else to show."""
    tree = Tree()
    layout(rig)
    aside = rig.frames.path.with_name('frames-aside')
    rig.frames.path.rename(aside)
    try:
        rig.start()
        rig.open()
        rig.pad.press('rb', 'rb', 'rb')
        rest(1.5)
        rig.check('a widget that only says something keeps the focus', tree.where()[0] == 'Performance', tree.where())
    finally:
        aside.rename(rig.frames.path)
    shown = lambda: any(name.startswith('Frames per second') for name in tree.names() if name)
    rig.check('the frames show once they are counted', soon(shown), tree.names())
    rig.check('and the player is still in the widget', tree.where()[0] == 'Performance', tree.where())
    rig.pad.press('rb')
    rig.check('and gets past it', tree.where()[0] == 'Ferestre bar', tree.where())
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


def use(rig, seconds):
    """The player is there, with nothing but the controller."""
    end = time.monotonic() + seconds
    while time.monotonic() < end and not rig.overlay.is_closed():
        rig.pad.press('right', 'left')
        time.sleep(1)


def can_take(rig):
    """Whether another program gets the keyboard and the pointer."""
    from Xlib import X, display
    d = display.Display(rig.session.env['DISPLAY'])
    root = d.screen().root
    got = [root.grab_keyboard(False, X.GrabModeAsync, X.GrabModeAsync, X.CurrentTime),
           root.grab_pointer(False, 0, X.GrabModeAsync, X.GrabModeAsync, 0, 0, X.CurrentTime)]
    d.close()
    return got == [X.GrabSuccess] * 2


def in_use(rig):
    """X11 does not count a controller as somebody being there: a locker on a
    timer comes all the same, and needs the input. The game keeps the focus."""
    if rig.args.session != 'x11':
        return
    layout(rig)
    rig.start()
    rig.launch(capabilities=[PADS, 'bar.keep-focus'])
    rig.open()
    rig.check('the open bar has the input', not can_take(rig))
    rig.pad.stick(.3, 0)  # A worn one, at rest.
    use(rig, 36)
    rig.check('a bar used with a controller stays open', not rig.overlay.is_closed(), rig.overlay.seen[-2:])
    rig.check('but leaves the input to a locker', soon(lambda: can_take(rig), 2))
    start = len(log(rig))
    rig.key('a')
    rest(.5)
    rig.check('the bar has it again once somebody is there', not can_take(rig))
    rig.key('b')
    rest(.3)
    leaks = [line for line in log(rig)[start:] if line.startswith(('key', 'button'))]
    rig.check('and the game got neither key', not leaks, leaks)
    rig.check('the bar is still open after that', not rig.overlay.is_closed(), rig.overlay.seen[-2:])
    # Something lies on the stick. That is a move once, and no use after it.
    rig.pad.stick(.9, 0)
    closed = rig.overlay.wait('closed', 45)
    rig.pad.stick(0, 0)
    rig.check('and closes when it is left alone', closed['reason'] == 'idle', closed)
    rig.overlay.wait('focus')


def hung(rig):
    """The bar's main loop hangs while it has the input of an X11 session. No
    other program gets a key or a click until it is gone."""
    if rig.args.session != 'x11':
        return
    import ctypes
    layout(rig)
    rig.start()
    rig.open()
    rig.check('the open bar has the input', not can_take(rig))
    child = rig.overlay.child
    libc = ctypes.CDLL(None, use_errno=True)
    libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]
    # PTRACE_SEIZE and PTRACE_INTERRUPT hold the main thread, and only that.
    for request in 0x4206, 0x4207:
        if libc.ptrace(request, child.pid, None, None):
            raise OSError(ctypes.get_errno(), 'ptrace')
    os.waitpid(child.pid, 0)
    time.sleep(6)
    rig.check('one that may only be slow goes on', child.poll() is None and not can_take(rig), child.returncode)
    # An exit would tell the launch that this desktop cannot show a bar.
    rig.check('one that hangs ends as by a crash, so that the launch starts it again',
              soon(lambda: child.poll() is not None, 12) and child.returncode == -signal.SIGKILL, child.returncode)
    rig.check('and others have the input again', can_take(rig))
    child.kill()
    child.wait()
    rig.overlay = None


def rested(rig):
    """Nobody has used the keyboard or mouse for a while, and the player comes
    back from the chat with the controller."""
    if rig.args.session != 'x11':
        return
    layout(rig)
    rig.start()
    (rig.chat / 'heard').write_text('')
    to_chat(rig)
    time.sleep(33)
    rig.check('a locker can take the input while the player is in the chat', can_take(rig))
    rig.pad.press('b')
    rig.check('the controller brings the player back', soon(lambda: told(rig)[-1] == {'cmd': 'focus', 'on': False}, 3),
              told(rig)[-2:])
    rig.check('and a locker can still take the input', soon(lambda: can_take(rig), 3))
    # As long as a bar that hangs with the input would get.
    time.sleep(13)
    rig.check('the bar stays', rig.overlay.child.poll() is None and not rig.overlay.is_closed(),
              (rig.overlay.child.returncode, rig.overlay.seen[-2:]))
    rig.close()


GREEN = 0, 170, 0


def locker(rig, kind):
    """Starts i3lock, or a stand-in of overlay/locker.py, by hand: no desktop
    says a word about it."""
    if kind == 'i3lock':
        child = rig.session.spawn(['i3lock', '--nofork', '--color', '00aa00'])
        rest(1)
        return child
    child = subprocess.Popen([sys.executable, str(HERE / 'locker.py'), kind], env=rig.session.env, text=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, start_new_session=True)
    rig.session.children.append(child)
    child.said = child.stdout.readline().strip()
    return child


def lockers(rig):
    """X11 lockers that nobody announced, over the open bar and over what is
    pinned."""
    if rig.args.session != 'x11':
        return
    width, height = rig.session.size
    spots = [(60, height - 60), (width // 2, height - 80), (width // 2, 40), (width - 100, 100), (width // 2, 300)]
    is_green = lambda image: {image.getpixel(at) for at in spots} == {GREEN}

    # The player has the controller, and nobody the keyboard or the mouse.
    for kind, capabilities in (('grab', [PADS]), ('i3lock', [PADS, 'bar.keep-focus'])):
        layout(rig)
        rig.start()
        rig.launch(capabilities=capabilities)
        rig.open()
        rig.pad.stick(.3, 0)
        use(rig, 36)
        rig.check(f'the bar is open when {kind} comes', not rig.overlay.is_closed(), rig.overlay.seen[-2:])
        child = locker(rig, kind)
        try:
            closed = rig.overlay.wait('closed', 4)
            rig.check(f'it closes for {kind}', closed['reason'] == 'locked' and child.poll() is None, closed)
        except TimeoutError as error:
            rig.check(f'it closes for {kind}', False, error)
        rig.check(f'and gives the controller back under {kind}', paused(rig.bar_dir) == 0)
        rig.overlay.said().clear()
        rig.pad.press('a', 'right', 'a', 'rb', 'a')
        did = [event for event in rig.overlay.said() if event['event'] != 'request' or 'watch' not in event['request']]
        rig.check(f'and does nothing with it under {kind}', not did, did)
        if kind == 'i3lock':
            image = rig.shot('locked-in-use')
            rig.check('i3lock hides all of it', is_green(image), [image.getpixel(at) for at in spots])
        child.kill()
        child.wait()
        rig.pad.stick(0, 0)
        rest(1)
        rig.open()
        rig.check(f'it opens again after {kind}', True)
        rig.close()

    # The pinned counter is up when the locker comes.
    layout(rig)
    rig.start()
    plain = rig.shot('pins-none')
    layout(rig, pinned=['performance'])
    rig.start()
    rig.open()
    rig.close()
    corner = (28, height - 80, 224, height - 28)
    counted = lambda image: sum(not same(a, b) for a, b in zip(image.crop(corner).getdata(),
                                                               plain.crop(corner).getdata())) > 2000
    rig.check('the counter is up', soon(lambda: counted(rig.shot('pins'))))
    for kind in ('i3lock', 'window'):
        child = locker(rig, kind)
        if kind == 'i3lock':
            until('i3lock', lambda: is_green(rig.shot('pins-locked')), 5)
        else:
            rig.check('the plain locker has the input', child.said == 'there', child.said)
        # The pins look at the game twice a second.
        pictures = [rig.shot(f'pins-under-{kind}') for _ in range(8)]
        rig.check(f'nothing pinned comes over {kind}', all(map(is_green, pictures)),
                  [[image.getpixel(at) for at in spots] for image in pictures if not is_green(image)])
        rig.overlay.said().clear()
        rig.overlay.send('open')
        until('an answer', lambda: any(e['event'] in ('refused', 'opened') for e in rig.overlay.said()))
        said = [e for e in rig.overlay.seen if e['event'] in ('refused', 'opened')]
        rig.check(f'and it does not open under {kind}', 'locked' in said[0].get('reason', ''), said)
        rig.state(unlocked=ACHIEVEMENTS[1])
        rig.check(f'nor say what was unlocked under {kind}', is_green(rig.shot(f'pins-under-{kind}'))
                  and not any(e['event'] == 'notice' for e in rig.overlay.said()))
        child.kill()
        child.wait()
        rig.check(f'the counter is back after {kind}', soon(lambda: counted(rig.shot('pins'))))

    # Something small is over the game already.
    rig.to_front('game')
    child = locker(rig, 'corner')
    rig.check('the counter does not climb over a window that was there', soon(lambda: rig.shot('pins-corner').getpixel(
        spots[0]) == GREEN) and all(rig.shot('pins-corner').getpixel(spots[0]) == GREEN for _ in range(4)))
    rig.open()
    rig.close()
    rest(1)
    rig.check('nor when it is put up anew', all(rig.shot('pins-corner').getpixel(spots[0]) == GREEN for _ in range(4)))
    child.kill()
    child.wait()


def fake_logind(rig):
    """What the returned function is given, logind says."""
    logind = subprocess.Popen([sys.executable, str(HERE / 'fake_logind.py')], env=rig.session.env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    rig.session.children.append(logind)
    logind.stdout.readline()

    def say(line):
        logind.stdin.write(line + '\n')
        logind.stdin.flush()
        rest(.5)
    return logind, say


LOCK, FREE = {'cmd': 'lock', 'on': True}, {'cmd': 'lock', 'on': False}


def unlocking(rig):
    """The chat keeps a call muted until it hears that the screen is free, and
    the bar can have the call without the chat on screen."""
    logind, say = fake_logind(rig)
    heard = lambda *cmds: [line for line in told(rig) if line['cmd'] in cmds]
    layout(rig)
    (rig.chat / 'heard').write_text('')
    rig.start()
    rig.open()
    rig.tab('Discord')
    until('the chat window', lambda: heard('show'), 5)
    rig.say(event='call', site='discord', state='active', muted=False)
    rig.close()
    # The call has buttons of its own now, and Chat's has moved.
    rig.open()
    rig.tab('Discord')
    until('the chat to be closed', lambda: 'Discord' not in rig.now_open(), 5)
    rig.close()
    rig.check('without a lock the chat hears of none', not heard('lock'), heard('lock'))
    (rig.chat / 'heard').write_text('')
    for start, end in (('Lock', 'Unlock'), ('PrepareForSleep true', 'PrepareForSleep false')):
        say(start)
        rig.check(f'the chat hears of {start}', heard('lock') == [LOCK], heard('lock'))
        say(end)
        # After a sleep a locker may be there that says nothing. An open bar
        # has the keyboard, which it would not get behind one.
        rig.check(f'and is not told on {end} alone that it is over', heard('lock') == [LOCK], heard('lock'))
        rig.open()
        rest(.2)
        rig.check(f'but once the bar is open after {end}', heard('lock', 'show') == [LOCK, FREE], heard('lock', 'show'))
        rig.close()
        rig.open()
        rig.close()
        rig.check('and only once', heard('lock') == [LOCK, FREE], heard('lock'))
        (rig.chat / 'heard').write_text('')
    logind.stdin.close()
    logind.wait(5)


def locking(rig):
    """Nothing of the bar over a lock screen, and the counter back after it."""
    logind, say = fake_logind(rig)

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
    rest(.5)
    rig.open()
    rig.close()
    rest(1)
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
        rest(1.2)
        rig.check(f'the counter is back on {end}', shown('lock-back'))
    # One that never says that it is over.
    say('Lock')
    rest(4.5)
    rig.check('a locker that says nothing more does not keep it away', shown('lock-late'))
    rig.open()
    rig.close()
    if rig.args.session == 'x11':
        rest(1)
        subprocess.run(['xset', 's', 'activate'], env=rig.session.env, check=True)
        rest(.7)
        rig.check('the counter goes with the screen saver', not shown('lock-saver'))
        subprocess.run(['xset', 's', 'reset'], env=rig.session.env, check=True)
        rest(2)
        rig.check('and comes back after it', shown('lock-saver-over'))
        # One that says nothing at all.
        locker = rig.session.spawn(['i3lock', '--nofork', '--color', '00aa00'])
        rest(1.5)
        refused('under i3lock')
        rig.state(unlocked=ACHIEVEMENTS[1])
        rest(.5)
        image = rig.shot('lock-i3lock')
        width = rig.session.size[0]
        spots = [spot, (width // 2, height - 80), (width // 2, 40), (width - 100, 100)]
        rig.check('nothing of the bar is over i3lock', locker.poll() is None
                  and {image.getpixel(at) for at in spots} == {(0, 170, 0)}, [image.getpixel(at) for at in spots])
        locker.kill()
        rest(1.5)
        # The pointer rests on the chat, and the locker comes by itself.
        rig.to_front('game')
        (rig.chat / 'heard').write_text('')
        to_chat(rig)
        # Back to the bar, so that it has the keyboard and the chat the pointer.
        rig.pad.press('b')
        rest(.4)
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
        rest(3)
        image = rig.shot('lock-over-chat')
        rig.check('i3lock can lock while the pointer is over the chat', locker.poll() is None
                  and {image.getpixel(at) for at in spots} == {(0, 170, 0)}, [image.getpixel(at) for at in spots])
        locker.kill()
        rig.overlay.send('close')
        rest(1.5)
        rig.to_front('game')
        rig.open()
        rig.check('it opens again after that', True)
        rest(.2)
        heard = [line for line in told(rig) if line['cmd'] == 'lock']
        rig.check('the chat heard of this locker, and that it is over', heard == [LOCK, FREE], heard)
        rig.close()
    logind.stdin.close()
    logind.wait(5)


class FakeLaunch:
    """What `ferestre run` is to the bar: the folder, and one connection."""

    def __init__(self, rig, number, capabilities=(PADS,), product=None, player='ab' * 16, title='5'):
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
            'product_id': f'PRODUCT{product or number}', 'title_id': title, 'player': player,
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


class Leaving:
    """What the window holds for as long as an account signs out, see
    `bar/sign_out.rs`."""

    def __init__(self, rig, player):
        import fcntl
        self.file = open(rig.runtime / 'ferestre/bar/signing-out', 'a+')
        fcntl.flock(self.file, fcntl.LOCK_EX)
        self.file.truncate(0)
        self.file.write(player or '')
        self.file.flush()

    def end(self):
        self.file.close()


def end_chat(rig, why, **more):
    """What the window tells the bar."""
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(5)
        stream.connect(str(rig.runtime / 'ferestre/bar/trigger.sock'))
        stream.sendall((json.dumps(dict(more, version=1, ask='end-chat', why=why)) + '\n').encode())
        assert json.loads(stream.makefile().readline())['version'] == 1


def service(rig):
    """The login's own bar, without arguments, and two launches."""
    tree = Tree()
    rig.stop()
    os.killpg(rig.game.pid, signal.SIGTERM)
    rest(.5)
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(rig.runtime / 'state'))
    bar = rig.overlay = Bar([str(rig.args.overlay)], env, rig.session)
    second = subprocess.run([str(rig.args.overlay)], env=env, stdin=subprocess.DEVNULL, capture_output=True,
                            text=True, timeout=10)
    rig.check('a second one ends at once', second.returncode == 0 and 'already-running' in second.stdout, second)
    one, two = FakeLaunch(rig, 1), FakeLaunch(rig, 2)
    until('the launches', lambda: one.said and two.said, 5)
    rig.check('both launches are taken', one.said[0]['type'] == two.said[0]['type'] == 'registered', (one.said, two.said))
    games = [rig.scene('one', one.dir)]
    rig.overlay = bar
    rig.open()
    rig.check('it opens over the game in front', soon(lambda: 'Game 1' in tree.names()), tree.names())
    paused = struct.unpack_from('<I', (one.dir / 'input').read_bytes(), 8)[0]
    other = struct.unpack_from('<I', (two.dir / 'input').read_bytes(), 8)[0]
    rig.check('and pauses only that one\'s controller', (paused, other) == (1, 0), (paused, other))
    stop_game(rig, tree)
    rest(.5)
    rig.check('Stop goes to that launch alone', [line['type'] for line in one.said] == ['registered', 'stop']
              and [line['type'] for line in two.said] == ['registered'], (one.said, two.said))
    rig.close()
    games.append(rig.scene('two', two.dir))
    if rig.args.session == 'sway':
        rest(.5)
    rig.open()
    names_ = tree.names()
    rig.check('and then over the other one', 'Game 2' in names_ and 'Game 1' not in names_, names_)
    two.end()
    closed = bar.wait('closed')
    rig.check('it closes when that launch ends', closed['reason'] == 'game-gone', closed)
    rest(.5)
    bar.child.stdin.close()
    rest(.5)
    rig.check('it stays without a terminal', bar.child.poll() is None, bar.child.poll())
    one.end()
    bar.child.send_signal(signal.SIGTERM)
    rig.check('and ends when told to', bar.child.wait(5) == 0, bar.child.returncode)
    rig.check('the layout is in the state folder', (rig.runtime / 'state/ferestre/bar.json').exists())
    rig.overlay = None


CLIENT = HERE.parents[1] / 'crates/ferestre-core/tests/fixtures/fake-social-client.sh'
PLAYERS = {'ab' * 16: 'Cobalt Heron', 'cd' * 16: 'Ștefan 猫'}


class Client:
    """The stand-in for the Xodus client, in a folder of its own. The fixtures
    say which files are its answers."""

    def __init__(self, folder):
        self.dir = folder
        folder.mkdir()
        (folder / 'xodus-cli').symlink_to(CLIENT)
        self.knows('achievements-v1', 'social-v2')
        more = {'signed_in': True, 'legacy_saves': False, 'save_namespace': 'a' * 64}
        self.set('profiles', ','.join(json.dumps({'id': who, 'label': name, **more}, ensure_ascii=False)
                                      for who, name in PLAYERS.items()))
        self.set('watch', {'schema': 1, 'event': 'baseline'})
        self.set('list', self.achievements(ACHIEVEMENTS))
        subprocess.run([str(CLIENT.with_name('fake-social-v2.py')), str(folder), '--init'], check=True)
        first = next(iter(PLAYERS))
        self.change(first, lambda me: [one.update(picture=url) for one, url in zip(me['people'], (HERON, OWL))])

    def knows(self, *capabilities):
        self.set('capabilities', ','.join(map(json.dumps, ('store-player-accounts', *capabilities))))

    def set(self, name, answer):
        part = self.dir / 'part'
        part.write_text((answer if isinstance(answer, str) else json.dumps(answer)) + '\n')
        part.rename(self.dir / name)

    def change(self, player, how):
        """Changes what there is of a Player's friends and chats."""
        world = json.loads((self.dir / 'world.json').read_text())
        how(world[player])
        self.set('world.json', world)

    def rules(self, **rules):
        """What goes wrong with them from now on, by command."""
        self.set('social.json', {name.replace('_', '-'): rule for name, rule in rules.items()})

    def asked(self, command=None, player=None):
        """What it was asked of them, each with the time, the Player and the command."""
        path = self.dir / 'asked'
        lines = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        return [line for line in lines if command in (None, line[2]) and player in (None, line[1])]

    @staticmethod
    def achievements(items):
        done = [item for item in items if item.get('unlocked')]
        score = {'earned': sum(item['gamerscore'] for item in done),
                 'possible': sum(item['gamerscore'] for item in items)}
        return {'schema': 1, 'command': 'achievements', 'status': 'ok', 'total': len(items), 'unlocked': len(done),
                'truncated': False, 'gamerscore': score, 'achievements': items}

    def unlock(self, title, achievement):
        with (self.dir / f'watch-{title}').open('a') as file:
            file.write(json.dumps({'schema': 1, 'event': 'unlocked', 'achievement': achievement}) + '\n')

    def calls(self, *words):
        """How it was called, with all of these words in the line."""
        path = self.dir / 'calls'
        lines = path.read_text().splitlines() if path.exists() else []
        return [line for line in lines if all(word in line.split() for word in words)]

    def running(self):
        """Its processes, by their command line."""
        found = []
        for path in Path('/proc').glob('[0-9]*/cmdline'):
            try:
                line = path.read_bytes().replace(b'\0', b' ').decode()
            except OSError:
                continue
            if str(self.dir) in line:
                found.append(line)
        return found


def login(rig, name, saved=None, **more):
    """Starts the login's bar as `ferestre run` does: without arguments or a
    standard input, and with folders of its own."""
    rig.stop()
    end_game(rig)
    root = rig.runtime / name
    env = dict(rig.session.env, LD_LIBRARY_PATH=str(rig.args.sdl), FERESTRE_TEST_PAD=str(rig.runtime / 'pad'),
               FERESTRE_CHAT=str(HERE / 'fake_chat.py'), FERESTRE_TEST_CHAT=str(rig.chat),
               FERESTRE_TEST_CHAT_WINDOW=rig.args.session, XDG_STATE_HOME=str(root / 'state'),
               XDG_CONFIG_HOME=str(root / 'config'), XDG_CACHE_HOME=str(root / 'cache'), **more)
    (root / 'state/ferestre').mkdir(parents=True, exist_ok=True)
    (root / 'state/ferestre/bar.json').write_text(json.dumps(dict({'screens': {}, 'pinned': []}, **saved or {})))
    rig.overlay = Bar([str(rig.args.overlay)], env, rig.session, stdin=subprocess.DEVNULL)
    return env


def opened(rig, source):
    """Waits for it to open, and says what for."""
    asked = rig.overlay.wait('toggle')
    rig.check(f'the {source} opens it', asked['source'] == source, asked)
    rig.opened = rig.overlay.wait('opened')
    rest(.35)


def toggle(rig, env):
    subprocess.run([str(rig.args.ferestre), 'bar', 'toggle'], env=env, check=True, timeout=20,
                   stdin=subprocess.DEVNULL)


def workers(rig):
    """The login's bar with its own workers, and two games of two Players. A
    stand-in is the Xodus client. The pictures are on the disk already."""
    tree = Tree()
    client = Client(rig.runtime / 'client')
    one, two = PLAYERS
    client.rules(**{f'friends {one}': {'code': 'network'}})
    for title in '5', '6':
        client.set(f'watch-{title}', {'schema': 1, 'event': 'baseline'})
    pictures = rig.runtime / 'workers/cache/ferestre/bar-pictures'
    pictures.mkdir(parents=True, mode=0o700)
    for url in (HERON, OWL, LAMP, BOATS):
        draw(url, pictures / hashlib.sha256(url.encode()).hexdigest())
    env = login(rig, 'workers', screen(rig, ['session']), XODUS_CLI_DIR=str(client.dir))
    bar = rig.overlay
    first, second = FakeLaunch(rig, 41, player=one, title='5'), FakeLaunch(rig, 42, player=two, title='6')
    rig.game = rig.scene('workers', first.dir)
    titles = lambda what: sorted(line.split()[-1] for line in client.calls(what))
    rig.check('the unlocks of both games are followed from the start', soon(lambda: titles('watch') == ['5', '6']),
              client.calls())
    rig.check('and their lists are read before somebody looks', soon(lambda: titles('list') == ['5', '6']
              and client.asked('friends', two)), client.calls())

    rig.pad.press('guide')
    opened(rig, 'controller')
    rig.check('Session names the Player', soon(lambda: 'Cobalt Heron' in tree.names()), tree.names())
    rig.tab('Friends')
    rig.check('a list that failed can be tried again', soon(lambda: 'Try again' in tree.names()), tree.names())
    # It is below the invites and requests, which are there.
    for _ in range(14):
        where = tree.where()
        if where == ('Friends', 'Try again'):
            break
        rig.pad.press('down' if where[0] == 'Friends' else 'rb')
    # Not before: the worker tries again by itself, too.
    client.rules()
    rig.pad.press('a')
    rig.check('Try again reads them', soon(lambda: tree.says('QuietMaple'), 15), tree.names())
    rig.check('and the focus stays in the widget', tree.where()[0] == 'Friends', tree.where())
    x, y, width, height = rig.opened['widgets'].get('Friends', (0, 0, *rig.session.size))
    rig.check('with the pictures from the disk', soon(lambda: coloured(rig.shot('workers-friends'), OWL) > 500))
    rig.tab('Achievements')
    rig.check('Achievements are there without another question', soon(lambda: 'First Light' in tree.names())
              and titles('list') == ['5', '6'], client.calls('list'))
    width, height = rig.session.size
    icons = width * 3 // 4, 0, width, height
    to_unlocked(rig, tree)
    rig.check('with theirs', soon(lambda: is_wide(spread(rig.shot('workers-both'), GROUND, icons))))
    toggle(rig, env)
    closed = bar.wait('closed')
    rig.check('ferestre bar toggle closes it', closed['reason'] == 'command', closed)
    bar.wait('focus')
    toggle(rig, env)
    opened(rig, 'command')
    rig.pad.press('guide')
    closed = bar.wait('closed')
    rig.check('the Xbox button closes it', closed['reason'] == 'command', closed)
    bar.wait('focus')
    if rig.args.session == 'x11':
        # Nobody else hears the keys while the bar has the keyboard.
        start = len(log(rig))
        rig.key('super', 'shift', 'g')
        opened(rig, 'shortcut')
        rig.key('super', 'shift', 'g')
        closed = bar.wait('closed')
        rig.check('the shortcut closes it as well', closed['reason'] == 'shortcut', closed)
        bar.wait('focus')
        rig.check('and the game does not get its last key', 'key-down 42' not in log(rig)[start:], log(rig)[start:])

    # Something is unlocked in each game, and only one of them is in front.
    bar.said().clear()
    client.unlock('6', dict(ACHIEVEMENTS[1], id='other', name='Elsewhere', unlocked=True))
    rest(2)
    rig.check('an unlock in the other game is not shown over this one', not any(
        event['event'] == 'notice' for event in bar.said()), bar.seen)
    client.unlock('5', dict(ACHIEVEMENTS[0], unlocked=True, unlocked_at='2026-12-23T20:00:00Z'))
    noticed = bar.wait('notice', 10)
    rig.check('an unlock in this one is', noticed['id'] == ACHIEVEMENTS[0]['id'], noticed)
    below = width // 4, height - 160, width // 2, height
    rig.check('with its picture', soon(lambda: is_wide(spread(rig.shot('workers-notice'), GROUND, below)), 3))
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('the list has it too', soon(lambda: any('2 of ' in (name or '') or '2/' in (name or '')
                                                     for name in tree.names())), tree.names())
    toggle(rig, env)
    bar.wait('focus')

    end_game(rig)
    rig.game = rig.scene('workers-two', second.dir)
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('the other game has its own Player', soon(lambda: PLAYERS[two] in tree.names())
              and 'Cobalt Heron' not in tree.names() - {None}, tree.names())
    rig.check('and that Player\'s friends', soon(lambda: tree.says('Tin Whistle')) and not tree.says('QuietMaple'),
              tree.names())
    rig.shot('workers-other')
    toggle(rig, env)
    bar.wait('focus')
    first.end()
    second.end()
    rig.check('the watches end with their games', soon(lambda: len(client.calls('stopped')) == 2), client.calls())
    end_game(rig)

    # A client from before the lists.
    client.knows()
    asked = len(client.asked())
    third = FakeLaunch(rig, 43, player=one, title='7')
    rig.game = rig.scene('workers-old', third.dir)
    toggle(rig, env)
    opened(rig, 'command')
    lists_ = {'Friends', 'Chat', 'Achievements', 'Close Friends', 'Close Achievements'}
    rig.check('an older client: neither list has a place on the bar', soon(lambda: not tree.names() & lists_),
              tree.names())
    rig.tab('Settings')
    rig.check('and Settings says what is missing', soon(lambda: any('newer Xodus client' in (name or '')
                                                               for name in tree.names())), tree.names())
    leaving = Leaving(rig, one)
    end_chat(rig, 'signed-out', player=one)
    rest(1.5)
    during = tree.names() & lists_
    leaving.end()
    rest(1.5)
    rig.check('a sign-out brings neither back', not during and not tree.names() & lists_, (during, tree.names()))
    toggle(rig, env)
    bar.wait('focus')
    rig.check('nothing was asked of it', not [line for line in client.calls() if line.endswith(' 7')]
              and len(client.asked()) == asked, client.calls())

    # The client is updated while that game runs.
    client.knows('achievements-v1', 'social-v2')
    fourth = FakeLaunch(rig, 46, player=one, title='5')
    end_game(rig)
    rig.game = rig.scene('workers-new', fourth.dir)
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('after an update of the client both are there in the next game',
              soon(lambda: {'Friends', 'Achievements'} <= tree.names()), tree.names())
    toggle(rig, env)
    bar.wait('focus')

    # Nothing left to do.
    ended = time.monotonic()
    third.end()
    fourth.end()
    bar.wait('idle', 25)
    after = time.monotonic() - ended
    rig.check('it ends about ten seconds after the last game', bar.child.wait(5) == 0 and 8 < after < 16 * SLOW,
              (after, bar.child.returncode))
    rig.check('and no client is left', not client.running(), client.running())
    # Its output is a file of the player's.
    private = ('Heron', 'Maple', 'Whistle', 'XBL3', *PLAYERS)
    rig.check('nothing private is in what it says', not [line for line in bar.journal if any(p in line for p in private)],
              [line for line in bar.journal if any(p in line for p in private)])
    rig.overlay = None


def kept(rig):
    """The lists of the last time, for a game that starts without a network."""
    tree = Tree()
    client, player = Client(rig.runtime / 'client-kept'), next(iter(PLAYERS))
    shown = screen(rig, ['session', 'achievements', 'friends'])
    login(rig, 'kept', shown, XODUS_CLI_DIR=str(client.dir))
    game = FakeLaunch(rig, 44, player=player, title='5')
    folder = rig.runtime / 'kept/cache/ferestre/bar-lists' / player
    files = [folder / 'people-friends.json', folder / '5.json']
    rig.check('a Player\'s lists are kept on the disk', soon(lambda: all(file.exists() for file in files)),
              list(folder.glob('*')))
    modes = [file.stat().st_mode & 0o777 for file in (folder, *files)]
    rig.check('where nobody else can read them', modes == [0o700, 0o600, 0o600], modes)
    # A day later, and the bar did not even end as it should.
    rig.overlay.child.kill()
    rig.overlay = None
    game.end()
    for file in files:
        saved = json.loads(file.read_text())
        saved['not_before'] = saved['what']['as_of'] = now() - 25 * 3600
        file.write_text(json.dumps(saved))
    client.set('list', {'schema': 1, 'command': 'achievements', 'status': 'error', 'code': 'network'})
    client.rules(friends={'code': 'network'})
    env = login(rig, 'kept', shown, XODUS_CLI_DIR=str(client.dir))
    game = FakeLaunch(rig, 45, player=player, title='5')
    rig.game = rig.scene('kept', game.dir)
    rig.check('Xbox is asked for new ones', soon(lambda: len(client.asked('friends')) == len(client.calls('list')) == 2),
              client.calls())
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('and without an answer the last ones are shown', soon(
        lambda: tree.says('First Light') and tree.says('QuietMaple')), tree.names())
    ages = lambda: [name for name in tree.names() if name and '1 day ago' in name]
    rig.check('with their age', soon(lambda: len(ages()) == 2), tree.names())
    rig.shot('kept')
    toggle(rig, env)
    rig.overlay.wait('focus')
    game.end()
    rig.stop()


class Logged(Bar):
    """A bar that `ferestre run` started: its log says what it said."""

    def __init__(self, path):
        self.events, self.seen, self.journal, self.art = queue.Queue(), [], [], None
        until('the log', path.exists, 20)
        threading.Thread(target=self.follow, args=(path,), daemon=True).start()
        self.ready = self.wait('ready', 20)

    def follow(self, path):
        text = ''
        with path.open() as file:
            while path.exists():
                text += file.readline()
                if not text.endswith('\n'):
                    time.sleep(.02)
                    continue
                # GTK writes there too.
                if text.startswith('{'):
                    self.journal.append(f'{time.monotonic():.3f} bar: {text.strip()}')
                    self.events.put(json.loads(text))
                text = ''


def launched(rig):
    """From `ferestre run` to the bar and back. The game, Proton and Wine are
    the stand-ins of test_bar_launch.py; the bar and the CLI are not."""
    if not rig.args.ferestre:
        return
    os.environ['FERESTRE_BINARY'] = str(rig.args.ferestre)
    import test_bar_launch as cli
    rig.stop()
    end_game(rig)
    case = cli.BarLaunch()
    case.setUp()
    try:
        launch(rig, case)
    finally:
        rig.overlay = None
        end_game(rig)
        case.doCleanups()


def real_bar(rig, case, overlay=None, more=''):
    """Has the launches of `case` start the real bar on this desktop. Gives the
    processes of it that there are."""
    overlay = overlay or rig.args.overlay
    # A folder of its own holds the sockets of this launch's bar.
    desktop = {name: rig.session.env[name] for name in (
        'DISPLAY', 'XAUTHORITY', 'SWAYSOCK', 'DBUS_SESSION_BUS_ADDRESS', 'DBUS_SYSTEM_BUS_ADDRESS')
        if name in rig.session.env}
    if 'WAYLAND_DISPLAY' in rig.session.env:
        desktop['WAYLAND_DISPLAY'] = str(rig.runtime / rig.session.env['WAYLAND_DISPLAY'])
    del case.env['DISPLAY']
    case.env.update(desktop)
    # What a bar does not get from the launch, as it is only for tests.
    program = case.home / 'overlay'
    case.script(program, f"""#!/bin/sh
export LD_LIBRARY_PATH={rig.args.sdl} FERESTRE_TEST_PAD={rig.runtime}/pad FERESTRE_CHAT={HERE}/fake_chat.py
export FERESTRE_TEST_CHAT={rig.chat} FERESTRE_TEST_CHAT_WINDOW={rig.args.session} {more}
exec {overlay} "$@"
""")
    case.env['FERESTRE_OVERLAY'] = str(program)
    return lambda: processes(overlay)


def processes(program):
    """The ones that run this file."""
    return [int(path.parent.name) for path in Path('/proc').glob('[0-9]*/exe')
            if os.path.realpath(path) == os.path.realpath(program)]


def launch(rig, case):
    tree = Tree()
    overlays = real_bar(rig, case)
    run = case.launch()
    seen = case.seen(run)
    folder = Path(seen['env']['FERESTRE_BAR_DIR'])
    rig.check('the game starts with the folder of its launch', folder.parent == case.root and folder.is_dir(), folder)
    rig.check('and inherits nothing open', not [fd for fd in seen['fds'] if int(fd) > 2], seen['fds'])
    bar = rig.overlay = Logged(case.home / 'state/ferestre/overlay.log')
    rig.check('ferestre run starts one bar', len(overlays()) == 1, overlays())
    rig.game = rig.scene('launched', folder)
    toggle(rig, case.env)
    opened(rig, 'command')
    rig.check('it opens over the game of the launch', soon(lambda: 'Bar Fixture' in tree.names()), tree.names())
    rig.check('and pauses its controller', paused(folder) == 1)
    rig.shot('launched')
    rig.pad.press('guide')
    closed = bar.wait('closed')
    rig.check('the Xbox button closes it', closed['reason'] == 'command' and paused(folder) == 0, closed)
    bar.wait('focus')
    rig.pad.press('guide')
    opened(rig, 'controller')
    # Wine's taskkill reaches the game, and that closes.
    (case.games / 'closes').write_text(str(seen['pid']))
    stop_game(rig, tree)
    closed = bar.wait('closed')
    rig.check('Stop ends the game, and the bar goes with it', closed['reason'] == 'game-gone', closed)
    rig.check('it was asked once, by name', case.calls('wine-calls').count('taskkill') == 1
              and case.calls('wine-calls').endswith('taskkill /IM FakeGame.exe\n'), case.calls('wine-calls'))
    rig.check('the launch ends well', run.wait(25) == 0, case.errors()[-600:])
    rig.check('its folder is gone', not folder.exists())
    # There is no service manager here that could keep it.
    rig.check('and so is the bar', soon(lambda: not overlays(), 15), overlays())


def sound(rig):
    """The game's volume, on a private sound server that plays into nothing."""
    if rig.args.session != 'x11' or not rig.args.tone:
        return
    import bar_audio_session as audio
    tree = Tree()
    audio.WORK = str(rig.runtime / 'sound')
    os.makedirs(audio.WORK)
    audio.write_config(os.environ['HOME'])
    audio.start_servers()
    rig.session.children += audio.started
    env = login(rig, 'sounds', screen(rig, ['audio']))
    launch = FakeLaunch(rig, 51)
    rig.game = rig.scene('sound', launch.dir)
    wine = dict(WINEPREFIX=audio.WORK + '/pfx', WINEDEBUG='-all', WINEDLLOVERRIDES='mscoree=;mshtml=')
    subprocess.run(['wineboot', '-i'], env=dict(rig.session.env, **wine), stdin=subprocess.DEVNULL,
                   stdout=rig.session.log, stderr=rig.session.log, check=True, timeout=300)
    # The game, and a call that was opened from it.
    rig.session.spawn(['wine', shutil.copy(rig.args.tone, f'{audio.WORK}/Game.exe'), '0:3600000'],
                      FERESTRE_BAR_DIR=str(launch.dir), **wine)
    rig.session.spawn([sys.executable, audio.__file__, '--play', 'Call', 'phone'], FERESTRE_BAR_DIR=str(launch.dir))
    playing = lambda: (audio.of('Game.exe'), audio.of('Call'))
    until('both programs to play', lambda: playing() == ([(1.0, False)], [(1.0, False)]), 60)
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('the game\'s volume can be set', soon(lambda: tree.sensitive('Game volume') == [True], 15),
              tree.sensitive('Game volume'))
    rig.pad.press('rb')
    rig.check('RB goes to it', tree.where() == ('Audio', 'Mute the game'), tree.where())
    rig.pad.press('a')
    rig.check('A mutes the game, and nothing else', soon(lambda: playing() == ([(1.0, True)], [(1.0, False)])), playing())
    rig.pad.press('right', 'left', 'left', 'left', 'left')
    rig.check('left makes it quieter', soon(lambda: playing() == ([(.8, True)], [(1.0, False)])), playing())
    rig.shot('sound')
    quiet = playing()[0]
    toggle(rig, env)
    rig.overlay.wait('focus')
    rest(1)
    rig.check('it stays so when the bar closes', playing() == (quiet, [(1.0, False)]), playing())
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('and is shown when it opens again', soon(lambda: tree.sensitive('Unmute the game') == [True], 15), tree.names())
    toggle(rig, env)
    rig.overlay.wait('focus')
    launch.end()
    for name in reversed(audio.SERVERS):
        audio.end(audio.servers[name])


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
    bar = rig.overlay = Bar([str(rig.args.overlay)], env, rig.session)
    launch = FakeLaunch(rig, 9)
    until('the launch', lambda: launch.said, 5)
    rig.game = rig.scene('minimizing', launch.dir, FERESTRE_TEST_MINIMIZES='1')
    shown = lambda: 'minimized' not in rig.game.log.read_text()
    rig.check('the game is there', shown())
    bar.send('open')
    closed = bar.wait('closed')
    rig.check('it closes when the game minimizes itself', closed['reason'] == 'minimized', closed)
    rest(1)
    kept = lambda: [json.loads((state / 'ferestre/bar.json').read_text())[name] for name in ('keep_focus', 'minimized')]
    rig.check('and remembers it for this launch', kept() == [[], {'PRODUCT9': launch.id}], kept())
    if bar.ready['backend'] == 'layer-shell':
        again = bar.wait('ready', 15)
        rig.check('it starts again with the other method', again['backend'] == 'x11', again)
        until('the launch again', lambda: len(launch.said) > 1, 5)
    rest(1.5)
    # Not every window manager brings it back when it is asked to.
    rig.to_front('minimizing')
    before = rig.game.log.read_text().count('minimized')
    bar.send('open')
    opened = bar.wait('opened')
    rest(1.5)
    bar.said()
    rig.check('now it stays open, and the game too', not bar.is_closed()
              or bar.seen[-1]['event'] == 'opened', bar.seen[-3:])
    rig.check('the game did not minimize itself', rig.game.log.read_text().count('minimized') == before)
    start = len(log(rig))
    rig.opened = opened
    rig.tab('Audio')
    rig.key('a')
    rest(.2)
    leaks = [line for line in log(rig)[start:] if line.startswith(('key', 'button'))]
    rig.check('and gets no key or click', not leaks, leaks)
    rig.check('while the bar does', any(e['event'] == 'pressed' for e in bar.said()))
    rig.session.shot(rig.args.out / 'minimizing.png')
    first = bar.ready['backend']
    # The player can take that back.
    tree = Tree()
    rig.tab('Settings')
    rest(.3)
    for _ in range(12):
        if tree.focus() == 'Forget this':
            break
        rig.key('ctrl', 'tab') if tree.where()[0] != 'Settings' else rig.key('down')
    rig.shot('settings-forget')
    rig.key('enter')
    rest(.3)
    rig.check('Settings can forget it', kept() == [[], {}], (kept(), tree.where()))
    bar.send('close')
    bar.wait('closed')
    if first == 'layer-shell':
        back = bar.wait('ready', 15)
        rig.check('and the bar goes back to the first method', back['backend'] == first, back)
        until('the launch once more', lambda: len(launch.said) > 2, 5)
    rest(2)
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
            rest(1)
    rig.check('the second launch marks the game for good', kept() == [['PRODUCT9'], {}], kept())
    launch.end()
    if first == 'layer-shell':
        bar.wait('ready', 15)
    rig.stop()


def minimizing_call(rig):
    """The same during a call. The bar starts again for such a game, and the
    call has to outlast that."""
    if rig.args.session == 'sway':
        return
    tree = Tree()
    rig.stop()
    end_game(rig)
    (rig.chat / 'heard').write_text('')
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(rig.runtime / 'state-minimizing-call'), FERESTRE_CHAT=str(HERE / 'fake_chat.py'),
               FERESTRE_TEST_CHAT=str(rig.chat), FERESTRE_TEST_CHAT_WINDOW=rig.args.session)
    bar = rig.overlay = Bar([str(rig.args.overlay)], env, rig.session)
    one = FakeLaunch(rig, 71)
    until('the launch', lambda: one.said, 5)
    rig.game = rig.scene('before', one.dir)
    rig.open()
    rig.tab('Discord')
    until('the chat window', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    rig.say(**CALL)
    rig.close()
    one.end()
    end_game(rig)
    two = FakeLaunch(rig, 72)
    until('the next launch', lambda: two.said, 5)
    rig.game = rig.scene('minimizing', two.dir, FERESTRE_TEST_MINIMIZES='1')
    first = bar.ready['backend']
    bar.send('open')
    closed = bar.wait('closed')
    rig.check('during a call it closes too when the game minimizes itself', closed['reason'] == 'minimized', closed)
    if first == 'layer-shell':
        again_ = bar.wait('ready', 15)
        rig.check('and starts again for it', again_['backend'] == 'x11', again_)
        until('the launch again', lambda: len(two.said) > 1, 5)
        rig.check('the call goes on', soon(lambda: told(rig)[-1]['cmd'] == 'repeat')
                  and not any(line['cmd'] in ('quit', 'hangup') for line in told(rig)), told(rig)[-4:])
    rest(1.5)
    rig.to_front('minimizing')
    minimized = lambda: rig.game.log.read_text().count('minimized')
    before = minimized()
    bar.said()
    bar.seen.clear()
    bar.send('open')
    rig.opened = bar.wait('opened')
    rest(1)
    found = tree.names()
    rig.check('the bar opens over the game', minimized() == before and not bar.is_closed(), bar.seen[-2:])
    rig.check('and has the call', {'Mute the microphone', 'Hang up'} <= found, found)
    rig.shot('minimizing-call')
    (rig.chat / 'heard').write_text('')
    for _ in range(12):
        if tree.focus() == 'Mute the microphone':
            break
        rig.pad.press('right')
    rig.pad.press('a')
    rig.check('Mute reaches the chat', soon(lambda: {'cmd': 'mute', 'on': True} in told(rig), 3), told(rig))
    rig.say(**NO_CALL)
    rest(.5)
    bar.send('close')
    bar.wait('closed')
    if first == 'layer-shell':
        rig.check('the old chat ends with the call', soon(lambda: any(line['cmd'] == 'quit' for line in told(rig)), 5),
                  told(rig))
    two.end()
    end_game(rig)
    if first == 'layer-shell':
        back = bar.wait('ready', 15)
        rig.check('and the bar goes back to the first method', back['backend'] == first, back)
    rig.stop()
    left = lambda: subprocess.run(['pgrep', '-f', 'fake_chat.py'], capture_output=True, text=True).stdout.split()
    rig.check('and no chat is left', soon(lambda: not left(), 5), left())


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
    bar = rig.overlay = Bar([str(rig.args.overlay)], env, rig.session)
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
        rest(1)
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
        rest(2)
        rig.session.shot(rig.args.out / f'desktops-{wait}.png')
        rig.check(f'the game is not marked for {name}', not kept().get('keep_focus') and not kept().get('minimized'), kept())
        if leave is not minimize:
            desktop(0)
            rest(1)
        rig.to_front('ordinary')
        rest(.5)
    launch.end()
    rig.stop()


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
    rig.tab('Discord')
    until('the chat', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    rig.say(event='call', site='discord', state='active', muted=False)
    rig.close()
    one.end()
    rest(.5)
    said = [line['cmd'] for line in told(rig)]
    rig.check('a call goes on without its Player\'s game, and knows', said.count('game-gone') == 1 and 'quit' not in said, said)
    rig.say(event='call', site=None, state='none', muted=False)
    rest(.3)
    rig.check('and the chat ends with the call', told(rig)[-1]['cmd'] == 'quit', told(rig))
    two.end()
    rig.stop()


def next_game(rig):
    """A call goes on into the next games. Each shows it without the bar having
    been opened there, and the chat's small window is not in their way."""
    rig.stop()
    end_game(rig)
    (rig.chat / 'heard').write_text('')
    state = rig.runtime / 'state-next'
    (state / 'ferestre').mkdir(parents=True)
    (state / 'ferestre/bar.json').write_text(json.dumps({'screens': {}, 'pinned': ['session']}))
    env = dict(rig.session.env, FERESTRE_TEST_PAD=str(rig.runtime / 'pad'), LD_LIBRARY_PATH=str(rig.args.sdl),
               XDG_STATE_HOME=str(state), FERESTRE_CHAT=str(HERE / 'fake_chat.py'),
               FERESTRE_TEST_CHAT=str(rig.chat), FERESTRE_TEST_CHAT_WINDOW=rig.args.session)
    bar = rig.overlay = Bar([str(rig.args.overlay)], env, rig.session)
    launch = FakeLaunch(rig, 24, player='aa' * 16)
    until('the launch', lambda: launch.said, 5)
    rig.game = rig.scene('first', launch.dir)
    rig.open()
    rig.tab('Discord')
    until('the chat', lambda: any(line['cmd'] == 'show' for line in told(rig)), 5)
    rig.say(**CALL)
    rig.close()
    rest(.7)
    places_ = lambda: [line['cmd'] for line in told(rig) if line['cmd'] in ('game-gone', 'game-back')]
    signs = lambda: [e['shown'] for e in bar.said() if e['event'] == 'microphone-sign']
    # The Session widget has the name of the game that it is about.
    tree = Tree()
    named = lambda: sorted(name for name in tree.names() if (name or '').startswith('Game '))
    rig.check('a pinned widget stays over the first game', soon(lambda: named() == ['Game 24'], 3), named())
    for number, player, whose in (25, 'bb' * 16, 'another Player'), (26, 'aa' * 16, 'the same Player'):
        launch.end()
        end_game(rig)
        rig.check('without a game the chat has its small window', soon(lambda: places_() == ['game-gone'], 3), places_())
        (rig.chat / 'heard').write_text('')
        bar.said()
        bar.seen.clear()
        launch = FakeLaunch(rig, number, player=player)
        until('the launch', lambda: launch.said, 5)
        rest(.7)
        rig.check('also until the next game has a window', not places_() and not signs(), (places_(), signs()))
        rig.game = rig.scene(f'next-{number}', launch.dir)
        rig.check(f'the next game, of {whose}, has the sign by itself', soon(lambda: signs() == [True], 4),
                  signs())
        rig.check('and the small window goes', soon(lambda: places_() == ['game-back'], 3), places_())
        rig.check('no widget of the game before is there', not named(), named())
        rig.shot(f'next-game-{number}')
        rig.say(**dict(CALL, muted=True))
        rig.check('a mute takes the sign away', soon(lambda: signs() == [True, False], 3), signs())
        rig.say(**CALL)
        rest(1)
        rig.check('and all that does not bring the small window back', places_() == ['game-back'], places_())
        (rig.chat / 'heard').write_text('')
    rig.say(**NO_CALL)
    launch.end()
    rig.stop()


def signed_out(rig):
    """The window has a chat ended when its Player signs out, and when the bar is
    turned off. With a Player go the lists that were kept for them."""
    tree = Tree()
    (rig.chat / 'heard').write_text('')
    env = login(rig, 'signed-out', XODUS_CLI_DIR=str(Client(rig.runtime / 'client-signed-out').dir))
    mine, other = PLAYERS
    kept_ = lambda player=mine: sorted(path.name for path in
                                       (rig.runtime / 'signed-out/cache/ferestre/bar-lists').glob(f'{player}/*'))
    game, second = FakeLaunch(rig, 61, player=mine), FakeLaunch(rig, 63, player=mine)
    until('the launches', lambda: game.said and second.said, 5)
    rig.game = rig.scene('signed-out', game.dir)

    def ask(why, **more):
        end_chat(rig, why, **more)
        rest(.4)

    commands = lambda: [line['cmd'] for line in told(rig)]
    running = lambda: subprocess.run(['pgrep', '-f', 'fake_chat.py'], stdout=subprocess.DEVNULL).returncode == 0
    toggle(rig, env)
    opened(rig, 'command')
    rig.tab('Discord')
    until('the chat', lambda: 'show' in commands(), 5)
    rig.say(event='call', site='discord', state='active', muted=False)
    until('the lists', lambda: kept_() == ['5.json', 'people-friends.json'], 10)
    leaving = Leaving(rig, other)
    ask('signed-out', player=other)
    leaving.end()
    rig.check('another Player who signs out leaves the call alone', 'quit' not in commands() and running()
              and 'Hang up' in tree.names(), (commands(), tree.names()))
    rig.check('and the lists', kept_() == ['5.json', 'people-friends.json'], kept_())
    leaving = Leaving(rig, mine)
    ask('signed-out', player=mine)
    found = tree.names()
    rig.check('the lists of a Player who signs out are deleted', not kept_(), kept_())
    rig.check('the chat and its call end when its Player signs out', commands()[-1] == 'quit' and soon(lambda: not running())
              and 'Hang up' not in found, (commands(), found))
    # The sound's widget has a "Try again" of its own here.
    rig.check('the bar says so and stays open, without a way to start it', 'This Player signed out' in found
              and len(tree.sensitive('Try again')) == 1 and 'Start it again' not in found
              and not rig.overlay.is_closed(), found)
    rig.shot('chat-signed-out')
    (rig.chat / 'heard').write_text('')
    toggle(rig, env)
    rig.overlay.wait('closed')
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('it does not start again by itself', not told(rig) and 'This Player signed out' in tree.names(), told(rig))
    game.end()
    rest(1)
    rig.check('nor do the lists come back', not kept_(), kept_())
    leaving.end()
    # The bar has not been open over this one yet.
    end_game(rig)
    rig.game = rig.scene('signed-out-too', second.dir)
    toggle(rig, env)
    opened(rig, 'command')
    rest(1)
    rig.check('nor does a chat start in another game of theirs', not told(rig)
              and 'This Player signed out' in tree.names(), (told(rig), tree.names()))
    second.end()

    # Another game, and the switch in Settings.
    end_game(rig)
    game = FakeLaunch(rig, 62, player=other)
    until('the launch', lambda: game.said, 5)
    rig.game = rig.scene('turned-off', game.dir)
    toggle(rig, env)
    opened(rig, 'command')
    until('the next chat', lambda: 'show' in commands(), 5)
    rig.say(event='call', site='discord', state='active', muted=False)
    toggle(rig, env)
    rig.overlay.wait('closed')
    ask('turned-off')
    rig.check('turning the bar off ends a call, also in the closed bar', commands()[-1] == 'quit'
              and soon(lambda: not running()), commands())
    (rig.chat / 'heard').write_text('')
    toggle(rig, env)
    opened(rig, 'command')
    rig.check('the running game keeps the bar, which says so', not told(rig)
              and 'The in-game bar was turned off' in tree.names(), (told(rig), tree.names()))
    for _ in range(12):
        if tree.focus() == 'Start it again':
            break
        rig.pad.press('rb')
    rig.pad.press('a')
    rig.check('and there it can be started again', soon(lambda: 'show' in commands()), commands())
    until('the next lists', lambda: kept_(other) == ['5.json', 'people-friends.json'], 10)
    # The window did not know who it was.
    leaving = Leaving(rig, None)
    ask('signed-out', player=None)
    rig.check('no lists are left after a sign-out without a name', not kept_(other), kept_(other))
    rig.check('which leaves a Player\'s chat alone', running() and 'quit' not in commands(), commands())
    game.end()
    leaving.end()
    rig.stop()


# The last ones end the picture that stands for the game.
CHECKS = (controller, uncounted, twice, names, keyboard, moving, outside, taps, stop, suspend, pinned, unanswered, notice, resized,
          lists, chat, again, leaving, microphone, kept_out, players, in_use, hung, rested, locking, unlocking, lockers, locked_calls,
          service, workers, kept, sound, launched, minimizing, minimizing_call, desktops, two_players, next_game,
          signed_out)


def run(rig):
    import overlay_friends
    import overlay_games
    wanted = os.environ.get('CHECKS', '').split()
    rig.frames.fps = 90
    for check in CHECKS + overlay_games.CHECKS + overlay_friends.CHECKS:
        if wanted and check.__name__ not in wanted:
            continue
        rig.pad.connect('xbox')
        rig.pad.stick(0, 0)
        for button in range(32):
            rig.pad.map[button] = 0
        failed, before = sum(not c['ok'] for c in rig.checks), len(rig.session.children)
        try:
            check(rig)
        except Exception as error:
            rig.check(f'{check.__name__} finished', False, f'{type(error).__name__}: {error}')
            try:
                rig.session.shot(rig.args.out / f'failed-{check.__name__}.png')
            except Exception:
                pass
            clean_up(rig, before)
        if sum(not c['ok'] for c in rig.checks) > failed:
            keep_journal(rig, check.__name__)
    rig.stop()


def clean_up(rig, before):
    """After a check that stopped half-way, so that the next one has its game
    in front and nothing over it."""
    keep = {rig.game.pid, rig.overlay and rig.overlay.child.pid}
    for child in rig.session.children[before:]:
        if child.pid not in keep and child.poll() is None:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
    if rig.game.poll() is not None:
        rig.game = rig.scene('game', rig.bar_dir)
    rest(1)


def keep_journal(rig, name):
    """What the bar and the chat said and heard, in the order of time."""
    chat = rig.chat / 'journal'
    lines = (rig.overlay.journal if rig.overlay else []) + (chat.read_text().splitlines() if chat.exists() else [])
    (rig.args.out / f'failed-{name}.txt').write_text('\n'.join(sorted(lines)[-400:]) + '\n')
