#!/usr/bin/env python3
"""`ferestre bar play ID`, by which the in-game bar has the window play a title."""
import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

import gui_launch
import gui_smoke as s
from gui_updater import write, deadline

# The accounts come late, as from a keychain that has to be unlocked first.
CLIENT = r'''#!/usr/bin/env python3
import json,os,sys,time
from pathlib import Path
h=Path(os.environ['HOME'])
if sys.argv[1:2]!=['account-profiles']:sys.exit(1)
time.sleep(2)
if (h/'no-accounts').exists():sys.exit(1)
(h/'answered').touch()
print(json.dumps({'schema':1,'capabilities':['store-player-accounts'],'default_profile':'1'*32,'profiles':[
 {'id':'1'*32,'label':'Player Fixture','signed_in':True,'legacy_saves':True,'save_namespace':'a'*64}]}))
'''


# The window of another version, which knows nothing of `play`.
OLD = '''
import sys
from gi.repository import Gio
app = Gio.Application(application_id=sys.argv[1])
app.connect('activate', lambda app: (app.hold(), print('open', flush=True)))
app.run([])
'''


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', default='target/debug/ferestre-gui')
    binary = Path(parser.parse_args().binary)
    s.Atspi.init()
    started = []
    frame = None
    with tempfile.TemporaryDirectory(prefix='ferestre-play-ui-') as tmp:
        h = Path(tmp)
        ids, _, _, env = gui_launch.prepare(h, binary)
        # A removal that takes until the test lets it end.
        write(h / 'bin/ferestre', gui_launch.CLI.replace("if sys.argv[1:2]!=['run']:", """\
if sys.argv[1:2]==['uninstall']:
 (h/'removes').touch()
 while not (h/'removed').exists(): time.sleep(.03)
if sys.argv[1:2]!=['run']:"""), True)
        # The real command line, which looks for the window beside itself. The
        # window's own launches go to the stand-in.
        cli = h / 'real/ferestre'
        cli.parent.mkdir()
        shutil.copy2(binary.resolve().with_name('ferestre'), cli)
        (h / 'real/ferestre-gui').symlink_to(h / 'bin/ferestre-gui')

        def play(what, log='play.log'):
            with (h / log).open('ab') as out:
                process = subprocess.Popen([cli, 'bar', 'play', what], env=env, stdout=out, stderr=out)
            started.append(process)
            return process

        def wait_until(test, what, limit=20):
            by = time.monotonic() + limit
            while not test():
                if time.monotonic() > by:
                    raise s.Failure(f'timed out: {what}')
                time.sleep(.05)

        def launched(n):
            return (h / f'launch-{ids[n]}').exists()

        def window(process):
            app = s.find_app(process.pid, deadline())
            return s.wait_for(app, lambda r: next(iter(s.find_all(r, role='frame')), None), 'window', deadline())

        def told():
            return (h / 'notices').read_text()

        with (h / 'notices').open('w') as out:
            notices = subprocess.Popen(
                ['dbus-monitor', '--session', "interface='org.freedesktop.Notifications',member='Notify'"], stdout=out)
        started.append(notices)
        try:
            wait_until(told, 'dbus-monitor')
            old = subprocess.Popen([sys.executable, '-c', OLD, env['FERESTRE_APPLICATION_ID']], env=env,
                                   stdout=subprocess.PIPE, text=True)
            started.append(old)
            s.check(old.stdout.readline() == 'open\n', 'a window from before an update is open')
            s.check(play(ids[0]).wait(timeout=20) == 1, 'the title is not handed to it')
            wait_until(lambda: 'The next game did not start' in told() and 'too old for this' in told(),
                       'the desktop says why')
            s.check(not launched(0), 'and nothing is played')
            old.terminate()
            old.wait(timeout=5)

            first = play(ids[0])
            frame = window(first)
            wait_until(lambda: launched(0), 'the title is played by a window that was not open')
            s.check(first.poll() is None, 'the first process is the window')

            second = play(ids[1])
            s.check(second.wait(timeout=20) == 0, 'the second one only hands the title over')
            wait_until(lambda: launched(1), 'the open window plays it')
            frames = s.find_all(s.find_app(first.pid, deadline()), role='frame')
            s.check(len(frames) == 1, 'there is one window')

            s.check(play('9ZZNOTTHERE1').wait(timeout=20) == 0, 'an unknown title is handed over too')
            s.wait_for(frame, lambda r: any('is not an installed game' in t for t in s.texts(r)),
                       'the window says that it is not installed', deadline())
            for id in ids[:2]:
                (h / f'ready-{id}').touch()
                (h / f'end-{id}').touch()
            wait_until(lambda: len(s.find_all(frame, name_contains='· Return to game')) == 0, 'the games have ended')

            # A window that is to close once it has removed a game.
            app = s.find_app(first.pid, deadline())
            s.select_in_list(frame, 'Installed')
            s.wait_for(frame, lambda r: s.row_menus(r) or None, 'the installed games', deadline())
            s.details_action(app, frame, 'Uninstall Launch Game 1', 'Launch Game 1')
            s.wait_for(frame, lambda r: s.find_all(r, role='button', name='Remove'), 'the question', deadline())
            s.click_named(frame, 'Remove')
            wait_until(lambda: (h / 'removes').exists(), 'the removal starts')
            s.click_named(frame, 'Close')
            s.wait_for(frame, lambda r: s.find_all(r, role='button', name='Finish and Close'), 'the question',
                       deadline())
            time.sleep(.3)
            s.click_named(frame, 'Finish and Close')
            s.wait_for(frame, lambda r: any('will close when it is safe' in t for t in s.texts(r)), 'it waits',
                       deadline())
            (h / f'launch-{ids[0]}').unlink()
            s.check(play(ids[0]).wait(timeout=20) == 0, 'a title is handed to a window that is about to close')
            s.wait_for(frame, lambda r: any('Choose Keep Window Open' in t for t in s.texts(r)),
                       'it says why it does not play it', deadline())
            s.check(not launched(0), 'and does not')
            (h / 'removed').touch()
            s.check(first.wait(timeout=20) == 0, 'the window closes')

            write(h / 'client/xodus-cli', CLIENT, True)
            write(h / 'config/ferestre/account-roles.json',
                  json.dumps({'store': '1' * 32, 'player': '1' * 32, 'generation': 1}))
            late = play(ids[2])
            frame = window(late)
            s.check(not launched(2), 'nothing is played before it is known who plays')
            wait_until(lambda: launched(2), 'it is played once the accounts are there')
            s.check((h / 'answered').exists(), 'the accounts were there first')
            s.check('panicked at' not in (h / 'play.log').read_text(), 'nothing panicked')
            print('all play checks passed', flush=True)
        except Exception:
            print((h / 'play.log').read_text(), flush=True)
            if frame is not None:
                s.dump(frame, 'play failure')
            raise
        finally:
            for process in started:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=5)
            for file in h.glob('launch-*'):
                (h / file.name.replace('launch-', 'ready-')).touch()
                (h / file.name.replace('launch-', 'end-')).touch()
            time.sleep(.5)


if __name__ == '__main__':
    main()
