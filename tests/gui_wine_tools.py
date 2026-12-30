#!/usr/bin/env python3
"""Wine configuration and Winetricks in "Edit launch settings", with stand-ins.

The window and `ferestre` are the real ones. The runtime's `proton`, winetricks
and zenity are small scripts that write down how they were started and stay
"open" until the test ends them; nothing here is Wine. Covered: which prefix,
runtime and environment the tools get, with a prefix that has to be made first
and with the variables of an AppImage; no second tool and no launch while one is
open, also after the page and the window were closed; changes on the page that
are not saved; a program that runs in the prefix; what to install when
winetricks is missing; a tool that fails; and opening one with the keyboard.
`tests/wine_tools_real.py` does it with real runtimes and the real winetricks.

    cargo build -p ferestre-gui -p ferestre-cli
    xvfb-run -a --server-args='-screen 0 1280x720x24 -noreset' \\
        dbus-run-session -- python3 tests/gui_wine_tools.py
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time

import gui_smoke as s
from controller_driver import focus, start_window_manager
from gui_already_running import sensitive, start_fake_game
from gui_launch import prepare
from gui_updater import write, deadline

TAB, ENTER = 0xFF09, 0xFF0D
# Proton and the rest get these and no more of the system's programs.
PROGRAMS = ('sh', 'bash', 'env', 'python3', 'sleep', 'cat', 'mkdir')
RECORD = r'''
import json,os,sys
from pathlib import Path
def record(name):
    path = Path(os.environ['HOME']) / name
    path.with_suffix('.new').write_text(json.dumps({'args': sys.argv, 'env': dict(os.environ), 'pid': os.getpid()}))
    path.with_suffix('.new').replace(path)
'''
PROTON = '#!/usr/bin/env python3' + RECORD + r'''
import time
prefix = Path(os.environ['STEAM_COMPAT_DATA_PATH']) / 'pfx'
while not (Path(os.environ['HOME']) / 'go-on').exists():
    time.sleep(0.05)
prefix.mkdir(parents=True, exist_ok=True)
(prefix / 'system.reg').write_text('WINE REGISTRY Version 2\n')
if (Path(os.environ['HOME']) / 'proton-fails').exists():
    sys.exit('the stand-in for Proton failed')
record('proton-' + sys.argv[2])
if sys.argv[2] == 'winecfg.exe':
    # As Proton does, it does not wait.
    if os.fork() == 0:
        os.setsid()
        os.environ['WINEPREFIX'] = str(prefix)
        os.execvp('sleep', ['C:\\windows\\system32\\winecfg.exe', '600'])
'''
WINETRICKS = '#!/usr/bin/env python3' + RECORD + r'''
import subprocess
record('winetricks')
subprocess.run([os.environ['WINE'], 'winecfg', '-v'])
if (Path(os.environ['HOME']) / 'winetricks-fails').exists():
    sys.exit('the stand-in for winetricks failed')
sys.exit(subprocess.run(['zenity', '600']).returncode and 0)
'''
WINE = '#!/usr/bin/env python3' + RECORD + "\nrecord('wine')\n"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', default='target/debug/ferestre-gui')
    parser.add_argument('--pictures')
    args = parser.parse_args()
    s.Atspi.init()
    process = None
    ours = []
    with tempfile.TemporaryDirectory(prefix='ferestre-wine-tools-', dir='/var/tmp') as tmp:
        h = Path(tmp)
        ids, _, _, env = prepare(h, args.binary)
        product, name = ids[0], 'Launch Game 0'
        cli = h / 'bin/ferestre'
        shutil.copy2(Path(args.binary).resolve().with_name('ferestre'), cli)
        write(h / 'games/launch-0/Game.exe', 'MZ')
        runtime = h / 'runtime'
        write(runtime / 'proton', PROTON, True)
        write(runtime / 'files/bin/wine', WINE, True)
        write(runtime / 'files/bin/wineserver', '#!/bin/sh\n', True)
        (runtime / 'files/lib/x86_64-linux-gnu').mkdir(parents=True)
        programs, mount = h / 'programs', h / 'mount'
        programs.mkdir()
        for program in PROGRAMS:
            (programs / program).symlink_to(shutil.which(program))
        write(h / 'os-release', 'ID=fedora\n')
        env.update(PATH=f'{mount}/usr/bin:{programs}', FERESTRE_OS_RELEASE=str(h / 'os-release'),
                   FERESTRE_OSTREE_MARKER=str(h / 'none'), FERESTRE_SCRIPTS_DIR=str(Path('scripts').resolve()),
                   # What an AppImage's start sets, and other things that are not for Wine.
                   APPDIR=str(mount), APPIMAGE=str(h / 'Ferestre.AppImage'), OWD='/',
                   PYTHONPATH=f'{mount}/usr/lib/python3', GTK_PATH=f'{mount}/usr/lib/gtk-4.0',
                   WINEPREFIX='/not/this/one', WINEARCH='win32', SteamGameId='1')
        prefix = h / 'games/launch-0-proton'

        def start():
            nonlocal process
            with (h / 'gui.log').open('ab') as log:
                process = subprocess.Popen([h / 'bin/ferestre-gui'], env=env, stdout=log, stderr=log)
            app = s.find_app(process.pid, deadline())
            frame = s.wait_for(app, lambda r: next(iter(s.find_all(r, role='frame')), None), 'window', deadline())
            s.select_in_list(frame, 'My Library')
            s.wait_for(frame, lambda _: s.row_button(frame, 'Launch Game 2', 'Update'), 'the library to settle', deadline())
            return app, frame

        def receipt(file):
            path = h / file
            until = deadline()
            while not path.exists():
                if time.monotonic() > until:
                    raise s.Failure(f'{file} was not started')
                time.sleep(0.05)
            found = json.loads(path.read_text())
            path.unlink()
            return found

        def is_clean(what, found):
            bad = [k for k, v in found['env'].items() if str(mount) in v
                   or k in ('APPDIR', 'APPIMAGE', 'OWD', 'WINEARCH', 'SteamGameId', 'FERESTRE_SCRIPTS_DIR')]
            s.check(not bad, f'{what} gets nothing of the AppImage, Steam or another Wine ({bad})')

        def picture(what):
            if args.pictures:
                Path(args.pictures).mkdir(parents=True, exist_ok=True)
                subprocess.run(['import', '-window', 'root', f'{args.pictures}/{what}.png'], check=False)

        wm = start_window_manager()
        try:
            app, frame = start()

            def wait(test, what, limit=None):
                return s.wait_for(app, test, what, time.monotonic() + (limit or s.TIMEOUT))

            def says(text):
                wait(lambda r: any(text in t for t in s.texts(r)), f'the page to say {text!r}')

            def button(tool):
                return next(iter(s.find_all(app, role='button', name=tool)), None)

            def is_on(tool, on=True):
                def test(_):
                    node = button(tool)
                    return node is not None and sensitive(node) == on
                wait(test, f'{tool} to be {"on" if on else "off"}')

            def page():
                s.row_action(app, frame, 'Edit launch settings', name)

            def close_page():
                s.click_named(app, 'Cancel')
                wait(lambda r: not s.find_all(r, role='button', name='Winetricks') or None, 'the page to close')

            page()
            print('winetricks is not installed')
            is_on('Wine configuration')
            is_on('Winetricks', False)
            says('sudo dnf install winetricks zenity cabextract')
            write(programs / 'winetricks', WINETRICKS, True)
            (programs / 'zenity').symlink_to(shutil.which('sleep'))
            write(programs / 'cabextract', '#!/bin/sh\n', True)
            is_on('Winetricks')
            says(f"For this game's Wine prefix {prefix}, with launch-fixture.")

            print('changes that are not saved')
            entry = next(n for n, _ in s.walk(app) if n.get_name() == 'Wine prefix directory'
                         and n.get_editable_text_iface() is not None)
            text = entry.get_editable_text_iface()
            text.insert_text(0, '/elsewhere', len('/elsewhere'))
            is_on('Wine configuration', False)
            is_on('Winetricks', False)
            says('Save first')
            text.delete_text(0, len('/elsewhere'))
            is_on('Wine configuration')

            print('Wine configuration')
            s.click_named(app, 'Wine configuration')
            is_on('Winetricks', False)
            says('Making the Wine prefix for Wine configuration first')
            picture('making')
            write(h / 'go-on', '')
            found = receipt('proton-winecfg.exe')
            s.check(found['args'] == [str(runtime / 'proton'), 'run', 'winecfg.exe']
                    and found['env']['STEAM_COMPAT_DATA_PATH'] == str(prefix),
                    "it is started by the game's runtime, in the game's prefix")
            is_clean('Proton', found)
            says('Wine configuration is open')
            is_on('Wine configuration', False)
            refused = subprocess.run([cli, 'run', product], env=env, capture_output=True, text=True, timeout=60)
            s.check(refused.returncode == 4 and 'Wine configuration is open for Launch Game 0' in refused.stderr,
                    'ferestre run says that it is open, and starts nothing')
            second = subprocess.run([cli, 'winetricks', product], env=env, capture_output=True, text=True, timeout=60)
            s.check(second.returncode != 0 and 'Wine configuration is open' in second.stderr, 'nor does a second tool')
            close_page()
            s.click_named(frame, f'{name} · Play')
            says('Wine configuration is open for Launch Game 0. Close it, then start the game.')
            page()
            says("Wine configuration is open for this game's Wine prefix.")
            is_on('Wine configuration', False)

            print('the window closes, the tool stays')
            process.terminate()
            process.wait(timeout=10)
            time.sleep(1)
            tools = [int(p) for p in os.listdir('/proc') if p.isdigit() and is_ours(p, h)]
            s.check(len(tools) == 1, 'Wine configuration is still there')
            app, frame = start()
            page()
            is_on('Winetricks', False)
            os.kill(tools[0], signal.SIGTERM)
            is_on('Winetricks')
            s.check(not (h / 'proton-winecfg.exe').exists(), 'it was started once')

            print('Winetricks, with the keyboard')
            def key(symbol):
                s.Atspi.generate_keyboard_event(symbol, None, s.Atspi.KeySynthType.SYM)
                time.sleep(0.15)
            for _ in range(60):
                at = focus(app)
                if at is not None and at.get_name() == 'Winetricks':
                    break
                key(TAB)
            else:
                raise s.Failure('Tab never comes to Winetricks')
            picture('focus')
            (h / 'go-on').unlink()
            key(ENTER)
            says('Opening Winetricks')
            write(h / 'go-on', '')
            made = receipt('proton-cmd.exe')
            s.check(made['args'][1:] == ['run', 'cmd.exe', '/c', 'exit'], 'the runtime makes the prefix ready')
            found = receipt('winetricks')
            wine = receipt('wine')
            s.check(found['args'][1:] == ['--gui'] and found['env']['WINEPREFIX'] == str(prefix / 'pfx')
                    and found['env']['WINE_BIN'] == str(runtime / 'files/bin/wine'),
                    "winetricks gets the game's prefix, and its window is asked for")
            s.check(found['env'].get('WINE_BINDIR') == str(runtime / 'files/bin'),
                    'and an older one, which ends at a script for wineserver, where the programs are')
            is_clean('winetricks', found)
            s.check('LD_LIBRARY_PATH' not in found['env'] or str(runtime) not in found['env']['LD_LIBRARY_PATH'],
                    "its own programs do not get the runtime's libraries")
            s.check(wine['args'] == [str(runtime / 'files/bin/wine'), 'winecfg', '-v']
                    and str(runtime / 'files/lib/x86_64-linux-gnu') in wine['env']['LD_LIBRARY_PATH'],
                    "its wine is the runtime's, with the runtime's libraries")
            says('Winetricks is open')
            picture('winetricks-open')
            subprocess.run(['pkill', '-f', '^zenity 600'], check=True)
            is_on('Winetricks')
            wait(lambda r: focus(r) is not None and focus(r).get_name() == 'Winetricks', 'the focus to be where it was')

            print('failures')
            write(h / 'winetricks-fails', '')
            s.click_named(app, 'Winetricks')
            says('Winetricks ended with an error')
            says(str(h / 'games/launch-0-winetricks.log'))
            s.check('the stand-in for winetricks failed' in (h / 'games/launch-0-winetricks.log').read_text(),
                    'and that log has what it said')
            picture('failure')
            s.click_named(app, 'Close', 'the message')
            is_on('Wine configuration')
            write(h / 'proton-fails', '')
            s.click_named(app, 'Wine configuration')
            wait(lambda r: any('Wine configuration did not open' in t for t in s.texts(r)), 'the message', 30)

            print("Wine's settings, left by a command that died")
            (h / 'proton-fails').unlink()
            s.click_named(app, 'Close', 'the message')
            is_on('Wine configuration')
            s.click_named(app, 'Wine configuration')
            says('Wine configuration is open')
            subprocess.run(['pkill', '-KILL', '-f', f'wine-config {product}'], check=True)
            says("winecfg.exe runs in this game's Wine prefix. Close it first.")
            s.click_named(app, 'Close', 'the message')
            refused = subprocess.run([cli, 'run', product], env=env, capture_output=True, text=True, timeout=60)
            s.check(refused.returncode == 4 and 'winecfg.exe' in refused.stderr,
                    'nothing starts beside them, which could be with another Wine')
            for pid in os.listdir('/proc'):
                if pid.isdigit() and is_ours(pid, h):
                    os.kill(int(pid), signal.SIGTERM)
            is_on('Wine configuration')

            print('something runs in the prefix')
            game = start_fake_game(h, prefix / 'pfx', ours)
            says("FakeGame.exe runs in this game's Wine prefix. Close it first.")
            is_on('Winetricks', False)
            game.kill()
            game.wait()
            is_on('Winetricks')
            print('PASS: Wine tools')
        except Exception:
            picture('wrong')
            print((h / 'gui.log').read_text(errors='replace')[-3000:])
            for path in h.glob('state/ferestre/launches/*'):
                print(f'--- {path.name}\n{path.read_text(errors="replace")[-2000:]}')
            if process and process.poll() is None:
                s.dump(app, 'wine tools failure')
            raise
        finally:
            if process and process.poll() is None:
                process.terminate()
                process.wait(timeout=5)
            if wm is not None:
                wm.terminate()
                wm.wait(timeout=5)
            for game in ours:
                if game.poll() is None:
                    game.kill()
                    game.wait()
            for pid in os.listdir('/proc'):
                if pid.isdigit() and is_ours(pid, h):
                    os.kill(int(pid), signal.SIGKILL)


def is_ours(pid, home):
    """Whether this is a stand-in for winecfg that this test started."""
    try:
        return (b'winecfg.exe\x00600' in Path(f'/proc/{pid}/cmdline').read_bytes()
                and str(home).encode() in Path(f'/proc/{pid}/environ').read_bytes())
    except OSError:
        return False


if __name__ == '__main__':
    main()
