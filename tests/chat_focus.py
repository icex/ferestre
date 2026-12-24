#!/usr/bin/env python3
"""When ferestre-chat says `blurred`: once for each time its window loses the
keyboard, on one desktop and without the bar. And that a list of its page does
not keep the keyboard, or close more than itself.

    chat_focus.py --session kwin --chat BIN --certificates DIR --out DIR

Uses the desktops of overlay_session.py and the local copy of the sites in
tests/chat/sites.py. Meant for the containers of tests/run-chat-tests.sh.
Never run it on a desktop in use.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from chat_session import ANNA, BEN, Chat, until
from overlay_session import SESSIONS

sys.path.insert(0, str(Path(__file__).resolve().parent / 'chat'))
from sites import Sites  # noqa: E402

GREEN = (0, 170, 102)  # The background of every page here.
PAGE = """<body><select id=all style='width:100%;height:100%'><option>a<option>b</select>
    <input id=text><script>all.onmousedown=()=>say('pressed',1);onkeydown=e=>say('key',e.key);
    say('ready',1)</script>"""


def run(session, args, check):
    sites = Sites(args.certificates / 'site.pem', args.certificates / 'site.key')
    sites.pages['discord.com', '/app'] = PAGE
    kind = 'x11' if args.session in ('x11', 'gnome') else 'layer'
    os.environ.update({name: session.env[name] for name in ('DISPLAY', 'XAUTHORITY') if name in session.env})

    def start(player):
        chat = Chat(args.chat, session.env, session.log, player=player, display=kind)
        session.children.append(chat.child)
        count = len(sites.heard('ready'))
        chat.open('discord')
        until('the page', lambda: len(sites.heard('ready')) > count, 60)
        time.sleep(1.5)
        return chat

    def said(chat, wait=2.5):
        """What the bar has to act on, since the last look."""
        time.sleep(wait)
        new = chat.drain()[getattr(chat, 'mark', 0):]
        chat.mark = len(chat.seen)
        return [event['event'] for event in new if event['event'] in ('blurred', 'close-request')]

    def focus(chat):
        chat.send('show')
        chat.send('focus')
        chat.wait('focused')
        return said(chat)

    def tap(key):
        for down in (True, False):
            session.key(key, down)
            time.sleep(.1)

    def hears():
        """Whether the page itself gets the keys. A busy machine takes its time."""
        count = len(sites.heard('key'))
        tap('a')
        end = time.monotonic() + 3
        while 'a' not in sites.heard('key')[count:] and time.monotonic() < end:
            time.sleep(.05)
        return 'a' in sites.heard('key')[count:]

    def open_list():
        count = len(sites.heard('pressed'))
        chat.click()
        until('the list', lambda: len(sites.heard('pressed')) > count)
        time.sleep(.7)

    def is_free():
        """Whether a screen locker could have the keyboard. Only on X11 can a
        program keep it from others."""
        if kind != 'x11':
            return True
        from Xlib import X, display
        x = display.Display()
        status = x.screen().root.grab_keyboard(False, X.GrabModeAsync, X.GrabModeAsync, X.CurrentTime)
        x.close()
        return status == X.GrabSuccess

    # The first key of a new keyboard only tells XWayland about it.
    tap('space')
    chat = start(ANNA)
    check('not while it has the keyboard', said(chat) == [], chat.seen)
    # It showed for the first time and took the keyboard at once. GNOME misses
    # that, and gives the keys to nobody, if the chat does not see to it.
    check('the page has the keys', hears(), sites.heard('key'))

    # A list that a page opens is a window of its own. As long as it is open, it
    # has the keyboard, and no other window gets it, whatever asks for it.
    open_list()
    check('not for a list its page opens', said(chat) == [], chat.seen[-3:])
    check('the list has the keys', not hears(), sites.heard('key'))
    tap('esc')
    check('Escape closes the list and nothing else', (said(chat), hears()) == ([], True), chat.seen[-3:])
    tap('esc')
    check('the next one is for the bar', said(chat) == ['close-request'], chat.seen[-3:])
    open_list()
    chat.send('nav', key='b')
    check('B closes the list and nothing else', (said(chat), hears()) == ([], True), chat.seen[-3:])
    chat.send('nav', key='b')
    check('the next one is for the bar too', said(chat) == ['close-request'], chat.seen[-3:])
    for name, command, more in (('hidden', 'hide', {}), ('locked', 'lock', {}), ('out of focus', 'focus', {'on': False})):
        open_list()
        chat.send(command, **more)
        found = said(chat)
        check(f'{name} with a list open: it lets go of the keyboard',
              is_free() and found == ([] if command == 'focus' else ['blurred']), [is_free(), found])
        check(f'{name} with a list open: that is gone', (focus(chat), hears()) == ([], True), chat.seen[-3:])
    chat.send('nav', key='lb')
    chat.send('nav', key='rb')
    check('nor for going from one site to the other', said(chat) == [], chat.seen[-3:])

    other = start(BEN)
    check('once when another window takes the keyboard', said(chat) == ['blurred'], chat.seen[-3:])
    check('and that window keeps it', said(other) == [], other.seen[-3:])
    chat.send('hide')
    check('not again when it is hidden after that', said(chat) == [], chat.seen[-3:])
    if args.session == 'kwin':
        # KWin gives the keyboard of a window that goes away to the game. The
        # other window is the bar here, and slow to take it.
        focus(chat)
        chat.send('focus', on=False)
        chat.send('hide')
        time.sleep(.4)
        check('its window stays until the bar has the keyboard', hears(), sites.heard('key')[-3:])
        focus(other)
    other.quit()
    check('and is gone then', not hears(), sites.heard('key')[-3:])

    check('not when it gets it back', focus(chat) == [], chat.seen[-3:])
    chat.send('hide')
    check('once when it is hidden', said(chat) == ['blurred'], chat.seen[-3:])
    chat.send('hide')
    chat.send('lock')
    check('not again for a window without it', said(chat) == [], chat.seen[-3:])

    check('not when it shows', focus(chat) == [], chat.seen[-3:])
    chat.send('lock')
    check('once for the lock of the bar', said(chat) == ['blurred'], chat.seen[-3:])
    focus(chat)
    subprocess.run(['dbus-send', '--system', '--type=signal', '/org/freedesktop/login1/session/_31',
                    'org.freedesktop.login1.Session.Lock'], env=session.env, check=True)
    check('once for a lock that only the chat hears of', said(chat) == ['blurred'], chat.seen[-3:])

    focus(chat)
    chat.send('focus', on=False)
    check('not when the bar takes the keyboard back', said(chat) == [], chat.seen[-3:])
    check('it ends when told to', chat.quit() == 0)

    if args.session == 'x11':
        # The desktop says that it tells each window when a frame of it is on
        # screen, and does not. GNOME forgets that at times for a window it does
        # not manage. The first frame is from before the page.
        from Xlib import X, Xatom, display
        x = display.Display()
        x.screen().root.change_property(x.intern_atom('_NET_SUPPORTED'), Xatom.ATOM, 32,
                                        [x.intern_atom('_NET_WM_FRAME_DRAWN')], X.PropModeAppend)
        x.sync()
        chat = start(ANNA)
        found = session.shot(args.out / 'painted.png').getpixel((320, 500))
        check('it is painted without a word from the compositor',
              all(abs(a - b) < 12 for a, b in zip(found, GREEN)), found)
        chat.quit()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--session', choices=sorted(SESSIONS), required=True)
    for name in ('--chat', '--certificates', '--out'):
        parser.add_argument(name, type=Path, required=True)
    args = parser.parse_args()
    args.scales, args.wlr_renderer, args.window_manager = [1], 'pixman', 'openbox'
    args.out.mkdir(parents=True, exist_ok=True)
    runtime = Path(tempfile.mkdtemp(prefix='focus-'))
    runtime.chmod(0o700)
    os.environ.update(XDG_RUNTIME_DIR=str(runtime), HOME=str(runtime), XDG_STATE_HOME=str(runtime / 'state'),
                      NO_AT_BRIDGE='1')
    checks = []

    def check(name, good, detail=''):
        checks.append(bool(good))
        print(f'{"ok  " if good else "FAIL"} {name}{"" if good else ": " + str(detail)}', flush=True)

    with (args.out / 'session.log').open('w') as log:
        session = SESSIONS[args.session](args, runtime, log)
        try:
            session.start()
            run(session, args, check)
        except (TimeoutError, RuntimeError, OSError) as error:
            check('the run', False, repr(error))
        finally:
            session.finish()
    print(f'{sum(checks)} of {len(checks)} checks passed')
    sys.exit(not all(checks))


if __name__ == '__main__':
    main()
