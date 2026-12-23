#!/usr/bin/env python3
"""When ferestre-chat says `blurred`: once for each time its window loses the
keyboard, on one desktop and without the bar.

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

PAGE = """<body><select id=all style='width:100%;height:100%'><option>a<option>b</select>
    <input id=text><script>all.onmousedown=()=>say('pressed',1);say('ready',1)</script>"""


def run(session, args, check):
    sites = Sites(args.certificates / 'site.pem', args.certificates / 'site.key')
    sites.pages['discord.com', '/app'] = PAGE
    display = 'x11' if args.session in ('x11', 'gnome') else 'layer'

    def start(player):
        chat = Chat(args.chat, session.env, session.log, player=player, display=display)
        session.children.append(chat.child)
        count = len(sites.heard('ready'))
        chat.open('discord')
        until('the page', lambda: len(sites.heard('ready')) > count, 20)
        time.sleep(1.5)
        return chat

    def times(chat, wait=2.5):
        """How often it said so since the last look."""
        time.sleep(wait)
        new = chat.drain()[getattr(chat, 'mark', 0):]
        chat.mark = len(chat.seen)
        return sum(event['event'] == 'blurred' for event in new)

    def focus(chat):
        chat.send('show')
        chat.send('focus')
        chat.wait('focused')
        return times(chat)

    chat = start(ANNA)
    check('not while it has the keyboard', times(chat) == 0, chat.seen)
    chat.click()
    until('the list', lambda: sites.heard('pressed'))
    check('not for a list its page opens', times(chat) == 0, chat.seen[-3:])
    # As long as the list is open it has the keyboard, whatever else asks.
    for down in (True, False):
        session.key('esc', down)
        time.sleep(.1)
    time.sleep(.5)
    chat.send('nav', key='lb')
    chat.send('nav', key='rb')
    check('nor for going from one site to the other', times(chat) == 0, chat.seen[-3:])

    other = start(BEN)
    check('once when another window takes the keyboard', times(chat) == 1, chat.seen[-3:])
    check('and that window keeps it', times(other) == 0, other.seen[-3:])
    chat.send('hide')
    check('not again when it is hidden after that', times(chat) == 0, chat.seen[-3:])
    other.quit()

    check('not when it gets it back', focus(chat) == 0, chat.seen[-3:])
    chat.send('hide')
    check('once when it is hidden', times(chat) == 1, chat.seen[-3:])
    chat.send('hide')
    chat.send('lock')
    check('not again for a window without it', times(chat) == 0, chat.seen[-3:])

    check('not when it shows', focus(chat) == 0, chat.seen[-3:])
    chat.send('lock')
    check('once for the lock of the bar', times(chat) == 1, chat.seen[-3:])
    focus(chat)
    subprocess.run(['dbus-send', '--system', '--type=signal', '/org/freedesktop/login1/session/_31',
                    'org.freedesktop.login1.Session.Lock'], env=session.env, check=True)
    check('once for a lock that only the chat hears of', times(chat) == 1, chat.seen[-3:])

    focus(chat)
    chat.send('focus', on=False)
    check('not when the bar takes the keyboard back', times(chat) == 0, chat.seen[-3:])
    check('it ends when told to', chat.quit() == 0)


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
