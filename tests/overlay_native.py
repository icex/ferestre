#!/usr/bin/env python3
"""Ferestre's in-game bar over a game that is a Linux program, on KDE Plasma.

`ferestre run` starts a local game whose wrapper runs `tests/overlay/native.c`
in place of Wine: with a window of Wayland's or of X11, on its own or in a
sandbox as such wrappers make them, with bubblewrap. That one has its own
process numbers, an empty environment and a Wayland connection of its own. The
login's bar is opened and closed with a virtual gamepad.

The checks of each game: the bar opens over it and closes, nothing of the
gamepad and the keyboard gets to it meanwhile and both do again afterwards, a
pinned widget is over it, Stop has it close its window, and the bar goes with
it. A program that the game starts does not get the bar, and neither does one
with the game's title that Ferestre did not start.

It makes a gamepad, as tests/bar_pads.py does, so other programs on the machine
see that: use a machine nobody is playing on. Runs only as root in a container
(docs/TESTING.md has the command). Never run it on a desktop in use.

    overlay_native.py --overlay BIN --ferestre BIN --out DIR [GAME ...]
"""
import argparse
import json
import os
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import sys
import threading
import time
import traceback

import overlay_session as base
from bar_pads import Pad
from overlay_checks import Tree, soon
from overlay_session import rest, until
from overlay_wayland import KWin, LoginBar
import test_bar_launch as launches

HERE = Path(__file__).resolve().parent / 'overlay'
PRODUCT = 'LOCAL-NATIVE-FIXTURE'
AT_REST = dict(a=0, b=0, guide=0, lx=0)
SETTLE = .4
PROTOCOLS = Path('/usr/share/wayland-protocols')
# A sandbox as strict as they come: nothing of the launch is left in it but
# what is named here.
SANDBOX = '''exec {native} context "$XDG_RUNTIME_DIR/sandbox-wayland" \\
    bwrap --unshare-all --clearenv --new-session --die-with-parent --dev-bind / / --proc /proc \\
    --setenv XDG_RUNTIME_DIR "$XDG_RUNTIME_DIR" --setenv WAYLAND_DISPLAY sandbox-wayland \\
    --setenv DISPLAY "$DISPLAY" --setenv XAUTHORITY "$XAUTHORITY" --setenv PATH "$PATH" \\
    '''
GAMES = {f'{window}{", sandboxed" if boxed else ""}': (window, boxed)
         for window in ('wayland', 'x11') for boxed in (False, True)}


class Game(base.Game):
    """One that `ferestre run` started, or a window of nobody's."""

    def __init__(self, path, child):
        self.path, self.child = path, child


class Test(base.Test):
    def build(self):
        """The game, and copies of it under other names."""
        out = self.runtime / 'bin'
        out.mkdir()
        parts = [HERE / 'native.c']
        for name, path in (('xdg-shell', 'stable/xdg-shell/xdg-shell.xml'),
                           ('security-context-v1', 'staging/security-context/security-context-v1.xml')):
            for kind, file in (('client-header', out / f'{name}-client-protocol.h'), ('private-code', out / f'{name}.c')):
                subprocess.run(['wayland-scanner', kind, str(PROTOCOLS / path), str(file)], check=True)
            parts.append(out / f'{name}.c')
        self.native = out / 'native-game'
        subprocess.run(['gcc', '-O1', '-Wall', '-Wextra', '-Werror', '-o', str(self.native), f'-I{out}', *map(str, parts),
                        '-lwayland-client', '-lX11'], check=True)
        self.programs = {name: Path(shutil.copy(self.native, out / name)) for name in ('firefox', 'viewer', 'launcher', 'stranger')}

    def fixture(self):
        """What `ferestre run` needs of an installation."""
        self.home = home = self.runtime / 'home'
        proton = home / 'proton'
        (proton / 'files/bin').mkdir(parents=True)
        (proton / 'files/share/ferestre').mkdir(parents=True)
        for path, text in ((proton / 'proton', '#!/bin/sh\nexit 1\n'), (proton / 'files/bin/wine', '#!/bin/sh\nexit 1\n'),
                           (proton / 'files/bin/wineserver', '#!/bin/sh\nexit 1\n')):
            path.write_text(text)
            path.chmod(0o755)
        (proton / 'version').write_text('0 native-fixture\n')
        # The runtime's Wine would keep the pads from its games. This one is none.
        (proton / 'files/share/ferestre/capabilities.json').write_text('{"capabilities": ["input.bar-suppress"]}')
        for name in ('installed', 'games', 'titles', 'steam'):
            (home / name).mkdir()
        (home / 'installed/Game.exe').write_bytes(b'on disk')
        self.launch_env = {k: v for k, v in self.session.env.items() if not k.startswith(('XODUS_', 'FERESTRE_', 'STEAM_', 'WINE'))}
        self.launch_env.update(
            HOME=str(home), XDG_CONFIG_HOME=str(self.runtime / 'config'), XDG_STATE_HOME=str(home / 'state'),
            XDG_CACHE_HOME=str(home / 'cache'), XDG_DATA_HOME=str(home / 'data'), XODUS_PROTON_DIR=str(proton),
            XODUS_GAMES_DIR=str(home / 'games'), XODUS_STEAM_DIR=str(home / 'steam'), FERESTRE_TITLES=str(home / 'titles'),
            XODUS_REPO_DIR=str(launches.REPO), XDG_CURRENT_DESKTOP='KDE', FERESTRE_NO_KEEP_AWAKE='1',
            FERESTRE_OVERLAY=str(self.args.overlay), FERESTRE_PERFORMANCE_READY='1', PROTON_USE_WINED3D='0')

    def start(self, window, boxed, name, size='full', program=()):
        """The game, as the player starts it."""
        log = self.runtime / f'{name}.log'
        log.touch()
        more = ' '.join(['--', *map(str, program)]) if program else ''
        command = f'{self.native} {window} {log} {size} "Native game" {more}'
        wrapper = self.runtime / 'wrapper'
        wrapper.write_text(f'#!/bin/sh\n# Wine\'s command line is not for this game.\n'
                           f'{SANDBOX.format(native=self.native) if boxed else "exec "}{command}\n')
        wrapper.chmod(0o755)
        (self.home / 'titles/local-native-fixture.toml').write_text(f'''schema = 1
[title]
product-id = "{PRODUCT}"
name = "Native fixture"
slug = "local-native-fixture"
kind = "local"
[install]
dir = "{self.home / 'installed'}"
[launch]
executable = "Game.exe"
wrapper = ["{wrapper}"]
[status]
state = "untested"
summary = "Private fixture"
''')
        run = subprocess.Popen([str(self.args.ferestre), 'run', PRODUCT], env=self.launch_env, stdin=subprocess.DEVNULL,
                               stdout=self.session.log, stderr=self.session.log, start_new_session=True)
        self.session.children.append(run)
        game = Game(log, run)
        until('the game', lambda: any(kind == 'ready' for _, kind, _ in game.lines()), 60)
        root = self.runtime / 'ferestre/bar'
        self.folder = next(path for path in root.iterdir() if path.is_dir())
        self.game = game
        rest(1)
        return game

    def pids(self, log):
        """Those with this log on their command line and the window's program."""
        found = []
        for entry in Path('/proc').iterdir():
            try:
                words = (entry / 'cmdline').read_bytes().split(b'\0')
                if str(log).encode() in words[:4] and words[1] in (b'wayland', b'x11'):
                    found.append(int(entry.name))
            except (OSError, ValueError, IndexError):
                continue
        return found

    def front(self, log):
        self.session.script('for (const w of workspace.windowList()) print("window", w.pid, w.caption);')
        for pid in self.pids(log):
            self.session.script(f'workspace.windowList().filter(w => w.pid === {pid}).forEach('
                                'w => { workspace.activeWindow = w; });')
        rest(.7)

    def pads(self, game, start):
        return [value for _, kind, value in game.lines(start) if kind == 'pad']

    def tap_pad(self, **held):
        self.pad.set(**held)
        rest(.09)
        self.pad.set(**dict.fromkeys(held, 0))
        rest(.15)

    def pad_arrives(self, name, game):
        start = game.mark()
        self.tap_pad(b=1)
        self.check(name, soon(lambda: self.pads(game, start)[-2:] == ['1 305 1', '1 305 0'], 3), self.pads(game, start))

    def key_arrives(self, name, game):
        start = game.mark()
        self.tap('a')
        self.check(name, soon(lambda: any(kind == 'key' and value == '30 down' for _, kind, value in game.lines(start)), 3),
                   game.lines(start))

    def button_opens(self, name):
        self.pad.set(guide=1)
        try:
            opened = self.overlay.wait('opened')
        except (RuntimeError, TimeoutError) as error:
            self.check(name, False, error)
            return False
        finally:
            rest(SETTLE)
            self.pad.set(guide=0)
            rest(.1)
        return self.check(name, opened)

    def refused(self, name, why):
        self.pad.set(guide=1)
        try:
            self.overlay.wait('opened', 2.5)
            self.overlay.send('close')
            self.overlay.wait('focus')
            return self.check(name, False, 'it opened')
        except (RuntimeError, TimeoutError) as error:
            return self.check(name, why in str(error), error)
        finally:
            self.pad.set(guide=0)
            rest(.2)

    def closes(self, name, game):
        """With the button, whose press is not the game's."""
        self.pad.set(guide=1)
        closed = self.overlay.wait('closed')
        rest(.1)
        self.pad.set(guide=0)
        focus = self.overlay.wait('focus')
        self.check(name, closed['reason'] == 'command' and focus['game_active'], (closed, focus))
        rest(.5)

    def opens_and_closes(self, game, boxed):
        self.pad_arrives('the game reads the gamepad', game)
        self.key_arrives('and the keyboard', game)
        self.pad.set(lx=1)
        rest(SETTLE)
        start = game.mark()
        if not self.button_opens('the Xbox button opens the bar'):
            self.pad.set(lx=0)
            return False
        self.check('a stick that is held comes to rest in the game', soon(lambda: '3 0 0' in self.pads(game, start), 3),
                   self.pads(game, start))
        self.pad.set(lx=0)
        rest(SETTLE)
        until('the screen reader to see the bar', self.tree.names, 30)
        self.session.shot(self.args.out / f'{game.path.stem}.png')
        name, text = (('a sandbox is why there is no frame rate', 'No frame rate for this game') if boxed else
                      ('the frame counter waits for frames', 'Waiting for the first frames…'))
        self.check(name, soon(lambda: text in self.tree.names()), self.tree.names())
        start = game.mark()
        self.tap_pad(across=1)
        self.check('it steers the bar', soon(lambda: self.tree.focus() == 'Session', 5), self.tree.focus())
        self.tap_pad(b=0, lx=1, rt=1)
        self.tap('a')
        rest(SETTLE)
        got = [line for line in game.lines(start) if line[1] in ('pad', 'key')]
        self.check('the game gets nothing of the gamepad and the keyboard', not got, got)
        self.closes('the button closes it', game)
        got = self.pads(game, start)
        self.check('and is not a press in the game', not got, got)
        self.pad_arrives('the game has the gamepad again', game)
        self.key_arrives('and the keyboard again', game)
        return True

    def stops(self, game):
        """The menu's Stop, with the gamepad."""
        stays = Path(f'{game.path}.stays')
        stays.touch()
        for name in 'a game that stays open is asked and goes on', 'and one that closes ends the launch':
            if not self.button_opens('it opens for Stop'):
                return
            until('the screen reader to see the bar', self.tree.names, 30)
            start = game.mark()
            self.tap_pad(view=1)
            until('the menu', lambda: 'Stop game…' in self.tree.names(), 10)
            for _ in range(12):
                if self.tree.focus() == 'Stop game…':
                    break
                self.tap_pad(along=1)
            self.tap_pad(a=1)
            if not self.check('Stop asks first', soon(lambda: self.tree.focus() == 'Keep playing'), self.tree.focus()):
                self.session.shot(self.args.out / f'{game.path.stem}-stop.png')
            self.tap_pad(across=1)
            self.tap_pad(a=1)
            asked = soon(lambda: any(kind == 'close' for _, kind, _ in game.lines(start)), 6)
            self.check('Stop has the game close its window', asked, game.lines(start))
            if stays.exists():
                rest(1)
                self.check(name, game.child.poll() is None and any('asked to close' in (n or '') for n in self.tree.names()),
                           self.tree.names())
                stays.unlink()
                self.closes('the bar closes', game)
        closed = self.overlay.wait('closed')
        self.check(name, closed['reason'] == 'game-gone' and soon(lambda: game.child.poll() is not None, 25), closed)

    def end(self, game):
        for pid in self.pids(game.path):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        try:
            game.child.wait(25)
        except subprocess.TimeoutExpired:
            os.killpg(game.child.pid, signal.SIGKILL)
        rest(.5)

    def start_child(self, game):
        for pid in self.pids(game.path)[:1]:
            os.kill(pid, signal.SIGUSR1)

    def run_game(self, name, window, boxed):
        stem = name.replace(', ', '-')
        self.log(f'{name}:')
        self.overlay = LoginBar(self, stem, {'pinned': ['session'], 'screens': {'1280x720': {
            'open': ['performance'], 'places': {}, 'current': 'performance'}}})
        # A program of the game's, as large. One of them has a browser's name.
        other = self.programs['firefox' if boxed else 'viewer']
        child_log = self.runtime / f'{stem}-browser.log'
        child_log.touch()
        game = self.start(window, boxed, stem, program=(other, window, child_log, 'full', 'Sign-in'))
        self.front(game.path)
        if boxed and window == 'wayland':
            self.check('its connection is a sandbox\'s', any(line[1:] == ('sandboxed', 'yes') for line in game.lines()), game.lines()[:3])
        if self.opens_and_closes(game, boxed):
            self.pinned(game, stem)
            self.start_child(game)
            until('its window', child_log.read_text, 20)
            rest(1)
            self.front(child_log)
            self.refused(f'it does not open over a {other.name} that the game started', "not this game's")
            self.end_window(child_log)
            stranger_log = self.runtime / f'{stem}-stranger.log'
            stranger_log.touch()
            self.session.spawn([str(self.programs['stranger']), window, str(stranger_log), 'full', 'Native game'])
            until('the other program', stranger_log.read_text, 20)
            rest(1)
            self.front(stranger_log)
            self.refused('nor over another program with its title', 'not a game Ferestre started')
            self.end_window(stranger_log)
            self.front(game.path)
            self.stops(game)
        self.end(game)
        self.overlay.end()

    def pinned(self, game, stem):
        """The pinned widget goes when the game does not have the front."""
        shown = self.session.shot(self.args.out / f'{stem}-pinned.png')
        plain = (0x20, 0x40, 0x60)
        spots = [(x, y) for x in range(0, 1280, 8) for y in range(0, 720, 8)
                 if max(abs(a - b) for a, b in zip(shown.getpixel((x, y)), plain)) > 24]
        self.check('a pinned widget is over the game', len(spots) > 20, len(spots))

    def end_window(self, log):
        for pid in self.pids(log):
            os.kill(pid, signal.SIGKILL)
        rest(1)

    def launcher(self):
        """A small launcher that starts the game and stays."""
        self.log('a launcher:')
        self.overlay = LoginBar(self, 'launcher', {})
        child_log = self.runtime / 'started.log'
        child_log.touch()
        launcher = self.start('wayland', True, 'small', '640x360', (self.programs['launcher'], 'wayland', child_log, 'full', 'Big'))
        self.front(launcher.path)
        if self.button_opens('it opens over the only window there is'):
            self.closes('and closes', launcher)
        self.start_child(launcher)
        until('the game', child_log.read_text, 20)
        rest(1)
        self.front(launcher.path)
        self.refused('it does not open over a small launcher beside the game', "not this game's")
        self.front(child_log)
        if self.button_opens('but over the game'):
            self.closes('and closes again', launcher)
        self.end_window(child_log)
        self.end(launcher)
        self.overlay.end()

    def log(self, line):
        print(line, flush=True)

    def run(self):
        self.build()
        self.fixture()
        self.tree = Tree()
        (self.runtime / 'config').mkdir(exist_ok=True)
        self.pad = Pad(0x045E, 0x028E, 'Microsoft X-Box 360 pad')
        try:
            for name in self.args.games or [*GAMES, 'launcher']:
                self.args.out.mkdir(exist_ok=True)
                try:
                    self.launcher() if name == 'launcher' else self.run_game(name, *GAMES[name])
                except (TimeoutError, RuntimeError, queue.Empty, StopIteration) as error:
                    traceback.print_exc()
                    self.session.shot(self.args.out / f'failed-{name.replace(", ", "-")}.png')
                    self.check(name, False, error)
                    self.pad.set(**AT_REST)
                    if self.overlay.child.poll() is None:
                        self.overlay.end()
                    for log in self.runtime.glob('*.log'):
                        self.end_window(log)
        finally:
            self.pad.unplug()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('games', nargs='*', choices=[[], *GAMES, 'launcher'], metavar='GAME')
    parser.add_argument('--overlay', type=Path, required=True)
    parser.add_argument('--ferestre', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    if not os.path.exists('/.dockerenv') or os.getuid() != 0:
        sys.exit('run this only as root in a container of its own; see docs/TESTING.md')
    if 'FERESTRE_OVERLAY_SESSION' not in os.environ:
        runtime = Path(f'/tmp/overlay-{os.getpid()}')
        (runtime / 'home').mkdir(parents=True, mode=0o700)
        runtime.chmod(0o700)
        env = dict(os.environ, FERESTRE_OVERLAY_SESSION=str(runtime), XDG_RUNTIME_DIR=str(runtime),
                   HOME=str(runtime / 'home'), SDL_JOYSTICK_DISABLE_UDEV='1', XDG_CURRENT_DESKTOP='KDE')
        return subprocess.call(['dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    # What the parts of overlay_session.py ask for.
    args.session, args.window, args.wine, args.scales, args.monitor = 'kwin', 'native', 'wine', [1], 0
    args.keep_focus, args.backend, args.overlay_env = False, 'auto', []
    args.out.mkdir(parents=True, exist_ok=True)
    runtime = Path(os.environ['FERESTRE_OVERLAY_SESSION'])
    with (args.out / 'session.log').open('w') as log:
        session = KWin(args, runtime, log)
        test = Test(args, session, runtime)
        try:
            session.start()
            for folder in (runtime / 'ferestre', runtime / 'ferestre/bar'):
                folder.mkdir(mode=0o700)
            test.run()
        except Exception as error:  # Still write down what was found so far.
            traceback.print_exc()
            test.check('the run finished', False, f'{type(error).__name__}: {error}')
        finally:
            session.finish()
    for log in runtime.glob('*.log'):
        shutil.copy(log, args.out / log.name)
    failed = [c for c in test.checks if not c['ok']]
    (args.out / 'report.json').write_text(json.dumps({'failed': len(failed), 'checks': test.checks}, indent=1, default=str))
    print(f'{len(test.checks) - len(failed)} of {len(test.checks)} checks passed')
    return 1 if failed or not test.checks else 0


if __name__ == '__main__':
    raise SystemExit(main())
