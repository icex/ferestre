#!/usr/bin/env python3
"""Wine tools with real runtimes and the real winetricks, by hand.

Two local games with a runtime and a prefix each. For each: "Edit launch settings",
Wine configuration, where the Windows version is set to 7 and amstream.dll is
turned off; then winetricks, where the font Andale Mono is installed (it is
downloaded). What was set has to be in that game's prefix, and in no other, and
the game, a small program that writes down what it sees, has to see it.

It needs an X server of its own with a window manager, a session bus, xdotool,
import (ImageMagick), winetricks, zenity and cabextract, a network, and
wine_tools_probe.c built with mingw:

    x86_64-w64-mingw32-gcc -o probe.exe tests/wine_tools_probe.c -lgdi32
    xvfb-run -a -s '-screen 0 1280x900x24' dbus-run-session -- sh -c 'openbox & \\
        python3 tests/wine_tools_real.py --probe probe.exe --runtime A --runtime B'

`--appimage IMAGE` runs the packaged Ferestre in the place of `--binary`.
`--variables` sets, for a build that is not packaged, what a careless AppImage
does: library, Python and GTK paths into a folder of broken files.
"""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

import gui_smoke as s
from gui_launch import prepare
from gui_updater import write

LONG = 240


def run(*command, **more):
    return subprocess.run(command, capture_output=True, text=True, **more).stdout


def until(test, what, limit=LONG):
    end = time.monotonic() + limit
    while time.monotonic() < end:
        found = test()
        if found:
            return found
        time.sleep(0.3)
    raise s.Failure(f'timed out: {what}')


def window(title, limit=LONG):
    """The visible window of that name, in front and with the keyboard."""
    def there():
        ids = run('xdotool', 'search', '--onlyvisible', '--name', title).split()
        return ids and ids[-1]
    found = until(there, f'the window {title!r}', limit)
    time.sleep(1)
    subprocess.run(['xdotool', 'windowactivate', '--sync', found], check=False, timeout=20)
    time.sleep(0.5)
    return found


def keys(*names):
    for name in names:
        subprocess.run(['xdotool', 'key', '--clearmodifiers', name], check=True)
        time.sleep(0.35)


def click(target, x, y):
    subprocess.run(['xdotool', 'mousemove', '--window', target, str(x), str(y), 'click', '1'], check=True)
    time.sleep(0.6)


class Desk:
    def __init__(self, args, home):
        self.pictures, self.n = args.pictures, 0
        self.h = home

    def picture(self, name):
        if self.pictures:
            self.n += 1
            Path(self.pictures).mkdir(parents=True, exist_ok=True)
            subprocess.run(['import', '-window', 'root', f'{self.pictures}/{self.n:02}-{name}.png'], check=False)


def registry(prefix):
    pfx = prefix / 'pfx'
    return ''.join((pfx / name).read_text(errors='replace') for name in ('user.reg', 'system.reg'))


def configure(desk, name):
    """Windows 7, and amstream.dll turned off, in Wine's own window."""
    box = window('^Wine configuration$')
    desk.picture(f'{name}-winecfg')
    # Windows Version, then the Libraries tab. The dialog is of a fixed size.
    # Below 10 are 8.1, 8, 2008 R2 and 7.
    click(box, 247, 370)
    keys('Down', 'Down', 'Down', 'Down', 'Return')
    desk.picture(f'{name}-winecfg-version')
    click(box, 125, 36)
    click(box, 120, 175)
    subprocess.run(['xdotool', 'type', '--delay', '60', 'amstream'], check=True)
    click(box, 309, 167)
    time.sleep(1)
    desk.picture(f'{name}-winecfg-library')
    return box


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', default='target/debug/ferestre-gui')
    parser.add_argument('--appimage')
    parser.add_argument('--variables', action='store_true')
    parser.add_argument('--probe', required=True)
    parser.add_argument('--runtime', action='append', required=True)
    parser.add_argument('--close', action='store_true', help='close the window while the last winetricks is open')
    parser.add_argument('--pictures')
    args = parser.parse_args()
    s.Atspi.init()
    process = None
    with tempfile.TemporaryDirectory(prefix='ferestre-wine-tools-', dir='/var/tmp') as tmp:
        h = Path(tmp)
        prepare(h, args.binary)
        env = dict(os.environ, HOME=str(h), XDG_CONFIG_HOME=str(h / 'config'), XDG_STATE_HOME=str(h / 'state'),
                   XDG_CACHE_HOME=str(h / 'cache'), XDG_DATA_HOME=str(h / 'data'), GTK_A11Y='atspi',
                   XODUS_GAMES_DIR=str(h / 'games'), XODUS_STEAM_DIR=str(h / 'steam'),
                   FERESTRE_APPLICATION_ID='io.github.icex.ferestre.WineToolsTest')
        shutil.copy2(Path(args.binary).resolve().with_name('ferestre'), h / 'bin/ferestre')
        env['FERESTRE_SCRIPTS_DIR'] = str(Path('scripts').resolve())
        program = [str(h / 'bin/ferestre-gui')]
        ferestre = [str(h / 'bin/ferestre')]
        if args.appimage:
            env.pop('FERESTRE_SCRIPTS_DIR')
            program = ferestre = [str(Path(args.appimage).resolve())]
        games, chosen = [], ''
        for number, runtime in enumerate(args.runtime):
            runtime = Path(runtime).resolve()
            tool = h / 'steam/compatibilitytools.d' / runtime.name
            tool.parent.mkdir(parents=True, exist_ok=True)
            tool.symlink_to(runtime)
            ident, name = f'LOCAL-TOOLS-{number}', f'Tools Game {number}'
            # Blanks, as people's folders have.
            prefix = h / f'prefixes/the game {number}'
            game = h / f'drive/Game {number}'
            write(game / 'none', '')
            shutil.copy2(args.probe, game / 'Game.exe')
            write(h / f'config/ferestre/titles/{ident}.toml', f'''schema = 1
[title]
product-id = "{ident}"
name = "{name}"
slug = "local-tools-{number}"
kind = "local"
[install]
dir = "{game}"
prefix = "{prefix}"
[launch]
executable = "Game.exe"
args = ['Z:{str(h / f"seen-{number}").replace("/", chr(92))}']
[status]
state = "untested"
summary = "Added by hand"
''')
            chosen += f'{ident} = "{tool}"\n'
            games.append((ident, name, prefix, h / f'seen-{number}'))
        write(h / 'config/ferestre/runtime-selections.toml', '[titles]\n' + chosen)
        if args.variables:
            # What finds these does not work.
            broken = h / 'mount/usr/lib'
            for name in ('libgtk-4.so.1', 'libX11.so.6', 'libfreetype.so.6', 'libcurl.so.4'):
                write(broken / name, 'not a library')
            write(broken / 'python3/os.py', 'raise SystemExit("python of the image")')
            # The window needs its own libraries: only the tools' command
            # is started with these.
            real = h / 'bin/ferestre-real'
            (h / 'bin/ferestre').rename(real)
            write(h / 'bin/ferestre', f'''#!/bin/bash
case "$1" in wine-config|winetricks)
export APPDIR={h}/mount APPIMAGE={h}/x.AppImage ARGV0=x OWD=/
export PATH={h}/mount/usr/bin:$PATH GTK_PATH={broken}/gtk-4.0 GIO_MODULE_DIR={broken}/gio
export PYTHONHOME={h}/mount/usr PYTHONPATH={broken}/python3 GDK_PIXBUF_MODULE_FILE={broken}/none
export LD_LIBRARY_PATH={broken};;
esac
exec {real} "$@"
''', True)
        desk = Desk(args, h)
        log = (h / 'gui.log').open('wb')

        def start():
            nonlocal process
            process = subprocess.Popen(program, env=env, stdout=log, stderr=log)
            # An AppImage's window may be another process than the one started.
            def pid():
                return run('pgrep', '-n', '-x', 'ferestre-gui').strip()
            app = s.find_app(int(until(pid, 'the window')), time.monotonic() + 60)
            frame = s.wait_for(app, lambda r: next(iter(s.find_all(r, role='frame')), None),
                               'the window', time.monotonic() + 60)
            return app, frame

        def play(ident, seen):
            seen.unlink(missing_ok=True)
            ended = subprocess.run([*ferestre, 'run', ident], env=env, capture_output=True, text=True, timeout=LONG)
            if not seen.exists():
                raise s.Failure(f'the game did not run: {ended.stderr[-3000:]}')
            return dict(line.split('=') for line in seen.read_text().split())

        try:
            app, frame = start()
            s.select_in_list(frame, 'My Library')

            def button(tool):
                return next(iter(s.find_all(app, role='button', name=tool)), None)

            def is_on(tool):
                node = button(tool)
                return node and node.get_state_set().contains(s.Atspi.StateType.SENSITIVE)

            def says(text, limit=LONG):
                s.wait_for(app, lambda r: any(text in t for t in s.texts(r)), f'the page to say {text!r}',
                           time.monotonic() + limit)

            for number, (ident, name, prefix, seen) in enumerate(games):
                print(f'{name}: {Path(args.runtime[number]).name}', flush=True)
                s.row_action(app, frame, 'Edit launch settings', name)
                until(lambda: is_on('Wine configuration'), 'the button for Wine configuration')
                desk.picture(f'{number}-page')
                others = [(p, registry(p)) for _, _, p, _ in games if p != prefix and (p / 'pfx').exists()]
                s.click_named(app, 'Wine configuration')
                desk.picture(f'{number}-making')
                box = configure(desk, str(number))
                says('Wine configuration is open')
                said = (h / f'state/ferestre/launches/{ident}-wine-config.stderr').read_text()
                s.check('Making the Wine prefix' in said, 'the prefix was made first, and the page was told')
                s.check(not is_on('Wine configuration') and not is_on('Winetricks'),
                        'no second tool while one is open')
                refused = subprocess.run([*ferestre, 'run', ident], env=env, capture_output=True, text=True, timeout=60)
                s.check(refused.returncode == 4 and 'Wine configuration is open' in refused.stderr,
                        'a launch says that it is open, and does not start')
                desk.picture(f'{number}-open')
                # Edit, Disable, OK, then OK.
                keys('alt+e')
                window('Edit Override', 20)
                keys('alt+d')
                desk.picture(f'{number}-disable')
                keys('Return')
                time.sleep(1)
                desk.picture(f'{number}-winecfg-done')
                click(box, 205, 428)
                until(lambda: is_on('Winetricks'), 'the buttons again')
                text = registry(prefix)
                s.check('"CurrentVersion"="6.1"' in text and '"amstream"=""' in text,
                        'the Windows version and the library are in the prefix')
                for other, before in others:
                    s.check(registry(other) == before, f'and {other.name} is as it was')
                saw = play(ident, seen)
                s.check(saw == {'windows': '6.1', 'amstream': '0', 'andale': '0'},
                        f'the game sees Windows 7, no amstream.dll and not yet the font ({saw})')

                time.sleep(2)  # The page looks each second whether the game runs.
                until(lambda: is_on('Winetricks'), 'the button for Winetricks')
                s.click_named(app, 'Winetricks')
                window('Winetricks')
                says('Winetricks is open')
                desk.picture(f'{number}-winetricks')
                closes = args.close and number + 1 == len(games)
                if closes:
                    subprocess.run(['pkill', '-x', 'ferestre-gui'], check=True)
                    process.wait(timeout=30)
                    time.sleep(3)
                font(desk, number, prefix)
                if closes:
                    until(lambda: not run('pgrep', '-f', f'winetricks {ident}'), 'winetricks to end')
                else:
                    until(lambda: is_on('Winetricks'), 'the buttons again')
                saw = play(ident, seen)
                s.check(saw == {'windows': '6.1', 'amstream': '0', 'andale': '1'},
                        f'the game starts, with the font and what was set before ({saw})')
                for other, before in others:
                    s.check(registry(other) == before, f'and {other.name} is as it was')
                if not closes:
                    s.click_named(app, 'Cancel')
                    time.sleep(1)
            print('Wine tools work with every runtime', flush=True)
        except Exception:
            desk.picture('failure')
            print((h / 'gui.log').read_text(errors='replace')[-4000:])
            for path in [*(h / 'games').glob('*.log'), *h.glob('state/ferestre/launches/*')]:
                print(f'--- {path.name}\n{path.read_text(errors="replace")[-3000:]}')
            if process and process.poll() is None:
                s.dump(app, 'failure')
            raise
        finally:
            if process and process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
            for runtime in args.runtime:
                for _, _, prefix, _ in games:
                    subprocess.run([f'{runtime}/files/bin/wineserver', '-k'], check=False,
                                   env=dict(env, WINEPREFIX=str(prefix / 'pfx')))
            time.sleep(1)


def font(desk, number, prefix):
    """Through winetricks' menus: this prefix, a font, Andale Mono."""
    def visible(title):
        return run('xdotool', 'search', '--onlyvisible', '--name', title).split()

    def answer(target, x, y, what):
        """Click there, and wait for that dialog to end. The next one is
        another program, which may get the same window number."""
        shown = run('xdotool', 'getwindowpid', target)
        click(target, x, y)
        until(lambda: run('xdotool', 'getwindowpid', target) != shown, what)

    def menu(title):
        """Wait for a menu, past the questions and the notes before it."""
        def there():
            for question, x, y in (('One-time question', 106, 259), ('^Information$', 190, 206),
                                   ('^winetricks$', 0, 0)):
                for asked in visible(question):
                    if x:
                        click(asked, x, y)
                    else:
                        subprocess.run(['xdotool', 'windowactivate', '--sync', asked], check=False, timeout=20)
                        keys('Return')
            return visible(title)
        until(there, f'winetricks to show {title!r}')
        return window(title)

    ok, cancel, second = (745, 449), (260, 449), (44, 191)
    click(menu('choose a wineprefix'), *ok)
    main_menu = menu('current prefix is')
    title = run('xdotool', 'getwindowname', main_menu)
    s.check(f'"{prefix}/pfx"' in title, f'winetricks is at the prefix of the game ({title.strip()})')
    desk.picture(f'{number}-winetricks-menu')
    click(main_menu, *second)
    answer(main_menu, *ok, 'the menu to close')
    fonts = menu('current prefix is')
    click(fonts, *second)
    desk.picture(f'{number}-winetricks-fonts')
    answer(fonts, *ok, 'the list to close')
    main_menu = menu('current prefix is')
    s.check((prefix / 'pfx/winetricks.log').read_text().split() == ['andale'], 'the font is installed')
    click(main_menu, *cancel)
    until(lambda: visible('choose a wineprefix'), 'the first menu')
    click(window('choose a wineprefix'), *cancel)


if __name__ == '__main__':
    sys.path.insert(0, str(Path(__file__).parent))
    main()
