#!/usr/bin/env python3
"""Ferestre's in-game bar over a game with a Wayland window, on KDE Plasma.

The game is that of tests/overlay_session.py, on Wine's Wayland driver or inside
Gamescope. X11 knows nothing of either window, so the bar finds it through KWin.
Unlike there, this KWin does not let every program do everything: whether it
tells an ordinary one about its windows is a part of what is tested.

First come that test's cycles, with the bar told which game it is for. Then the
login's bar, as `ferestre run` starts it: pinned widgets, another window with the
same title, a program that the game started, a game that makes its window again,
the list that leads to another game,
another desktop, a minimized game, a lock, the chat, a crash.

Meant for the container of tests/run-overlay-sessions.sh. Never run it on a
desktop in use.

    overlay_wayland.py --window wine|gamescope --overlay BIN --game game.exe --out DIR
    overlay_wayland.py --window none ...    a KWin that keeps its windows to itself

Prints one line per check, writes report.json and screenshots to DIR, and exits
with 1 if any check failed.
"""
import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
import os
from pathlib import Path
import pwd
import queue
import shutil
import signal
import subprocess
import sys
import threading
import time

import overlay_session as base
from overlay_session import Game, rest, until

HERE = Path(__file__).resolve().parent / 'overlay'
GAME_SESSION = spec_from_file_location('game_session', HERE.parents[1] / 'scripts/game-session.py')
game_session = module_from_spec(GAME_SESSION)
GAME_SESSION.loader.exec_module(game_session)
# As scripts/game-session.py does for a game in HDR, in fullscreen.
GAMESCOPE = ['gamescope', '--backend', 'wayland', '-f', '--hdr-enabled', '-W', '1280', '-H', '720',
             '-w', '1280', '-h', '720', '-r', '60', '--']


class KWin(base.KWin):
    free = {}

    def start(self):
        try:
            super().start()
        except RuntimeError:
            # Such a KWin takes no input from this test either.
            if self.args.window != 'none':
                raise


class LoginBar(base.Overlay):
    """The login's bar: without arguments, for every launch that registers."""

    def __init__(self, test, name, saved=None, **more):
        state = test.runtime / name
        (state / 'ferestre').mkdir(parents=True, exist_ok=True)
        self.saved = state / 'ferestre/bar.json'
        if saved is not None:
            self.saved.write_text(json.dumps(saved))
        env = dict(test.session.env, XDG_STATE_HOME=str(state), XDG_CONFIG_HOME=str(test.runtime / 'config'),
                   **more)
        self.child = subprocess.Popen([str(test.args.overlay)], env=env, stdin=subprocess.PIPE, text=True,
                                      stdout=subprocess.PIPE, stderr=test.session.log, start_new_session=True)
        test.session.children.append(self.child)
        self.events, self.seen = queue.Queue(), []
        threading.Thread(target=self.read, daemon=True).start()
        self.ready = self.wait('ready', 20)

    def end(self, how=signal.SIGTERM):
        os.killpg(self.child.pid, how)
        self.child.wait(10)


def processes(bar_dir=None, words=None):
    """Those of this launch, or with this in their command line."""
    found = []
    for entry in Path('/proc').iterdir():
        try:
            if bar_dir and f'FERESTRE_BAR_DIR={bar_dir}'.encode() in (entry / 'environ').read_bytes().split(b'\0'):
                found.append(int(entry.name))
            if words and words.encode() in (entry / 'cmdline').read_bytes():
                found.append(int(entry.name))
        except (OSError, ValueError):
            continue
    return found


class Test(base.Test):
    launch, ours = None, ()

    def start_game(self, bar_dir, name='game', window=None, options=(), prefix=None):
        """One with a Wayland window, unless `window` says otherwise."""
        window = window or self.args.window
        if window == 'x11':
            # Two in one prefix take the foreground from each other.
            return Game(self.session, self.args, self.runtime, bar_dir, name, options,
                        WINEPREFIX=str(self.runtime / 'other-prefix'))
        if window == 'wine':
            # Its own programs already run on this driver: see prepare.
            self.tell(bar_dir)
            return Game(self.session, self.args, self.runtime, bar_dir, name, options, DISPLAY='')
        path = self.runtime / f'{name}.log'
        path.touch()
        game = object.__new__(Game)
        game.path = path
        env = {'FERESTRE_BAR_DIR': str(bar_dir)} if bar_dir else {}
        if prefix:
            env['WINEPREFIX'] = str(self.runtime / prefix)
        game.child = self.session.spawn([*GAMESCOPE, self.args.wine, str(self.args.game), f'Z:{path}', *options], **env)
        self.tell(bar_dir, game.child.pid)
        until('the game', lambda: any(kind == 'ready' for _, kind, _ in game.lines()), 60)
        return game

    def tell(self, bar_dir, gamescope=None):
        """What the launch says of the window."""
        if bar_dir:
            game_session.no_x11_window({'FERESTRE_BAR_DIR': str(bar_dir)}, gamescope)

    def prepare(self):
        super().prepare()
        # The login's bar takes no folder that others can read.
        self.bar_dir.parent.chmod(0o700)
        if self.args.window == 'none':
            return
        # Wine takes one display driver for all that runs in a prefix.
        subprocess.run(['wineserver', '-k'], check=False)
        subprocess.run(['wineserver', '-w'], check=False, timeout=60)
        if self.args.window == 'wine':
            subprocess.run([self.args.wine, 'wineboot'], env=dict(self.session.env, DISPLAY=''), check=True,
                           stdout=self.session.log, stderr=self.session.log, timeout=180)

    def front(self, pids, act='workspace.activeWindow = w'):
        """What the player does to a window with the taskbar."""
        self.session.script(f'workspace.windowList().filter(w => {pids}.includes(w.pid)).forEach(w => {{ {act}; }});')
        rest(.7)

    def has_input(self, game, name='a', code='41'):
        start = game.mark()
        self.tap(name)
        try:
            return until('the key', lambda: self.got(start, 'key', f'{code} down', game), 3)
        except TimeoutError:
            return False

    def got(self, start, kind, value, game=None):
        return any(k == kind and v.startswith(value) for _, k, v in (game or self.game).lines(start))

    def refused(self, name, why):
        self.overlay.send('open')
        try:
            self.overlay.wait('opened', 2.5)
            self.overlay.send('close')
            return self.check(name, False, 'it opened')
        except (RuntimeError, TimeoutError) as error:
            return self.check(name, why in str(error), error)

    def opens_over_new(self, name):
        """The game has drawn, and its window may still be on its way."""
        def opened():
            self.overlay.send('open')
            try:
                return self.overlay.wait('opened')
            except RuntimeError:
                rest(.3)
        self.check(name, until('the bar', opened, 10))

    def opens(self, name):
        self.overlay.send('open')
        try:
            opened = self.overlay.wait('opened')
        except (RuntimeError, TimeoutError) as error:
            self.check(name, False, error)
            raise
        self.check(name, True)
        return opened

    def closes(self):
        self.overlay.send('close')
        closed = self.closed()
        focus = self.overlay.wait('focus')
        return closed, focus

    def spot_differs(self, name, plain, spots):
        image = self.session.shot(self.args.out / f'{name}.png')
        far = lambda a, b: any(abs(p - q) > 24 for p, q in zip(a, b))
        return [spot for spot in spots if far(image.getpixel(spot), plain.getpixel(spot))]

    # One game, in overlay_session.py's own way.

    def cycles(self):
        self.game = self.start_game(self.bar_dir)
        time.sleep(1)
        self.session.move(640, 360)
        self.click()
        self.check('the game has the keyboard', self.has_input(self.game))
        self.check('X11 does not know its window', not self.windows('_NET_CLIENT_LIST'))
        self.overlay = base.Overlay(self.session, self.args, self.bar_dir)
        self.check('the display method', self.overlay.ready['backend'] == 'layer-shell', self.overlay.ready)
        self.check('it finds Wayland windows', self.overlay.ready.get('wayland_windows'), self.overlay.ready)
        for number in range(self.args.cycles):
            self.cycle(number, ('escape', 'resume', 'outside', 'enter')[number % 4])
        for step in (self.held_key, self.reopen, self.crash, self.hang):
            step()
        self.overlay.send('quit')
        self.overlay.child.wait(10)

    # The login's bar.

    def pins(self):
        """A pinned widget over the game, and not over another window."""
        plain = self.session.shot(self.args.out / 'unpinned.png')
        self.overlay = LoginBar(self, 'pins', {'pinned': ['performance']})
        self.launch = self.FakeLaunch(self, 1)
        until('the launch', lambda: self.launch.said, 5)
        self.check('it says so to the launch', self.launch.said[0].get('wayland_windows') is True, self.launch.said)
        os.killpg(self.game.child.pid, signal.SIGKILL)
        for pid in processes(words='game.log'):
            os.kill(pid, signal.SIGKILL)
        rest(1)
        self.game = self.start_game(self.launch.dir, options=['remake'])
        self.ours = processes(self.launch.dir)
        self.opens_over_new('it opens for a launch')
        rest(.5)
        self.session.shot(self.args.out / 'open.png')
        self.closes()
        rest(1)
        # Not where the game's own bar goes along.
        spots = [(x, y) for x in range(0, 1280, 16) for y in range(0, 690, 16)]
        pinned = self.spot_differs('pinned', plain, spots)
        self.check('the pinned widget stays on screen', pinned, len(pinned))
        self.check('and the game has the keyboard', self.has_input(self.game))
        if pinned:
            start = self.game.mark()
            self.click(*pinned[len(pinned) // 2])
            self.check('a click on it goes to the game', self.got(start, 'button', 'left down'))
        self.other = self.start_game(None, 'other', 'x11' if self.args.window == 'gamescope' else None)
        rest(1)
        theirs = processes(words='other.log')
        self.front(theirs)
        rest(1)
        if self.args.window == 'wine':
            self.refused('another game with the same title is not taken for it', 'not a game Ferestre started')
        else:
            self.refused('an X11 window is not taken for it', 'not a game Ferestre started')
        left = self.spot_differs('pinned-other', plain, pinned)
        self.check('it hides while another window is in front', not left, len(left))
        self.front(self.ours)
        rest(1)
        self.check('and comes back with the game', self.spot_differs('pinned-again', plain, pinned))
        self.opens('it opens over the game again')
        rest(.5)
        self.front(theirs)
        self.left_for('another window', lambda: self.has_input(self.other))
        for pid in theirs:
            os.kill(pid, signal.SIGKILL)
        self.front(self.ours)
        self.refused_over_child('the Wayland game', self.launch.dir)
        self.front(self.ours)
        self.remade(plain, pinned)

    def refused_over_child(self, of, bar_dir):
        """A program that the game started, as a browser is for a sign-in. It
        has the launch's folder and a Wayland window, and is not the game."""
        active = self.runtime / 'child'
        active.unlink(missing_ok=True)
        active.touch()
        child = self.session.spawn([sys.executable, str(HERE / 'wayland_window.py'), str(active)],
                                   FERESTRE_BAR_DIR=str(bar_dir), GDK_BACKEND='wayland', DISPLAY='')
        until('its window', active.read_text, 20)
        self.front([child.pid])
        until('it is in front', lambda: active.read_text().split()[-1] == 'True')
        self.refused(f'nor is a program that {of} started', "not this game's")
        child.kill()
        child.wait()
        rest(1)

    def remade(self, plain, pinned):
        """The game hides its window and shows it again."""
        there = lambda start: self.got(start, 'remade', '1')
        start = self.game.mark()
        self.tap('b')
        until('the window again', lambda: there(start), 5)
        self.front(self.ours)
        rest(2)
        self.check('a pinned widget stays when the game makes its window again',
                   self.spot_differs('pinned-remade', plain, pinned))
        start = self.game.mark()
        self.tap('w')
        self.opens('it opens over the new window')
        until('the window again', lambda: there(start), 8)
        rest(3)
        closed = [event for event in list(self.overlay.events.queue) if event['event'] == 'closed']
        self.check('and stays open when there is another', not closed, closed)
        self.check('with the controller', self.pause(self.launch.dir) == 1)
        self.closes()
        self.check('and gives that one the keyboard', self.has_input(self.game))

    def beside_x11(self):
        """A game with an X11 window is found through X11 alone."""
        launch = self.FakeLaunch(self, 3)
        self.other = self.start_game(launch.dir, 'x11-game', 'x11')
        theirs = processes(launch.dir)
        self.front(theirs)
        self.opens_over_new('it opens over a game with an X11 window')
        rest(.5)
        self.closes()
        self.refused_over_child('the X11 game', launch.dir)
        launch.end()
        for pid in theirs:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        rest(1)
        self.front(self.ours)

    def another_game(self):
        """From one game with a Wayland window to the next and back, with the
        bar's list. The one that the player comes back to is minimized."""
        launch = self.FakeLaunch(self, 4)
        # Two Gamescopes with one prefix would share one foreground window.
        self.other = self.start_game(launch.dir, 'next-game', prefix='next-prefix')
        theirs = processes(launch.dir)
        self.overlay.end()
        self.overlay = LoginBar(self, 'games', {'screens': {'1280x720': {'open': ['games'], 'places': {}, 'current': 'games'}}})
        rest(1)
        self.front(self.ours)
        self.opens('it opens with the list of games')
        rest(1)
        self.session.shot(self.args.out / 'games.png')
        self.goes_to(self.other, 'the next game')
        self.front(self.ours, 'w.minimized = true')
        self.front(theirs)
        self.opens('it opens over that one')
        rest(1)
        self.goes_to(self.game, 'a minimized game')
        launch.end()
        for pid in theirs:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        rest(1)
        self.front(self.ours)

    def goes_to(self, game, name):
        # The two that run are the only ones, and the one in front is no button.
        closed = None
        for row in (169, 230):
            self.click(640, row)
            try:
                closed = self.overlay.wait('closed', 1.5)
                break
            except TimeoutError:
                continue
        self.check(f'the list leads to {name}', closed and closed['reason'] == 'other-game', closed)
        if closed:
            focus = self.overlay.wait('focus')
            self.check(f'{name} is in front', focus['game_active'], focus)
        self.check(f'and has the keyboard, {name}', self.has_input(game))

    def away(self):
        """The player goes to another desktop, or minimizes the game."""
        kwin = lambda path, method, *values: subprocess.run(
            ['dbus-send', '--session', '--print-reply', '--dest=org.kde.KWin', path, method, *values],
            env=self.session.env, stdout=self.session.log, check=True, timeout=20)
        kwin('/VirtualDesktopManager', 'org.kde.KWin.VirtualDesktopManager.createDesktop', 'uint32:1', 'string:Two')
        rest(1)
        desktop = lambda number: kwin('/KWin', 'org.kde.KWin.setCurrentDesktop', f'int32:{number}')
        for name, leave in (('another desktop', lambda: desktop(2)),
                            ('minimizing the game', lambda: self.front(self.ours, 'w.minimized = true'))):
            self.opens(f'it opens before {name}')
            rest(2.5)
            leave()
            try:
                closed = self.closed(3)
                self.check(f'it closes for {name}', closed['reason'] == 'switched', closed)
            except TimeoutError as error:
                self.check(f'it closes for {name}', False, error)
                self.overlay.send('close')
            rest(2)
            self.refused(f'it does not open after {name}', 'active')
            desktop(1)
            self.front(self.ours, 'w.minimized = false; workspace.activeWindow = w')
            self.check(f'the game is back after {name}', self.has_input(self.game))
        saved = json.loads(self.overlay.saved.read_text())
        self.check('the game is not one that minimizes itself', not saved.get('minimized') and not saved.get('keep_focus'),
                   saved)

    def minimizing(self):
        """A game that goes away as soon as the bar has the keyboard is brought
        back, and the bar does not turn to X11, where it could not be over it."""
        self.overlay.send('open')
        until('the panel', lambda: self.pause(self.launch.dir) == 1, 5)
        self.overlay.wait('opened')
        self.front(self.ours, 'w.minimized = true')
        closed = self.overlay.wait('closed')
        self.check('it closes when the game minimizes itself', closed['reason'] in ('minimized', 'switched'), closed)
        if closed['reason'] == 'minimized':
            focus = self.overlay.wait('focus')
            self.check('and brings it back', focus['game_active'], focus)
        else:
            self.front(self.ours, 'w.minimized = false; workspace.activeWindow = w')
        rest(2)
        self.check('it stays as it is', all(e['event'] != 'restarting' for e in self.overlay.seen)
                   and self.overlay.child.poll() is None)

    def pause(self, folder):
        return (folder / 'input').read_bytes()[8]

    def locks(self):
        self.bar_dir = self.launch.dir  # Where the checks of the pause look.
        self.game_window = None
        self.lock_signals()

    def back_in_game(self):
        self.front(self.ours)

    def chat(self):
        said = len(self.launch.said)
        self.overlay.end()
        self.chat = self.runtime / 'chat'
        self.chat.mkdir()
        (self.chat / 'heard').touch()
        os.mkfifo(self.chat / 'say')
        self.overlay = LoginBar(self, 'chat', {}, FERESTRE_CHAT=str(HERE / 'fake_chat.py'),
                                FERESTRE_TEST_CHAT=str(self.chat), FERESTRE_TEST_CHAT_WINDOW='kwin')
        until('the launch again', lambda: len(self.launch.said) > said, 5)
        opened, there = self.try_chat()
        self.check('the chat has the keyboard', there, self.heard()[-3:])
        self.session.shot(self.args.out / 'chat.png')
        subprocess.run(['pkill', '-KILL', '-f', 'fake_chat.py'], check=False)
        rest(2)
        self.check('the bar has the mouse again', self.pressed(
            'Audio', lambda: self.click(*self.to_pointer(opened['buttons']['Audio']))))
        self.closes()
        self.check('and then the game has the keyboard', self.has_input(self.game))

    def for_focus(self):
        """The bar is an X11 window for a game that was seen to need that, and
        then this one has a Wayland window."""
        old = self.launch.dir
        self.overlay.end()
        self.launch.end()
        rest(.5)
        self.overlay = LoginBar(self, 'for-focus', {'keep_focus': ['PRODUCT2']})
        self.launch = self.FakeLaunch(self, 2)
        first = self.overlay.wait('ready', 15)
        self.check('for such a game it is an X11 window', first['backend'] == 'x11', first)
        self.check('and still says that it finds the others', first['wayland_windows'], first)
        until('the launch', lambda: len(self.launch.said) > 1, 10)
        (self.launch.dir / 'wayland').touch()
        again = self.overlay.wait('ready', 15)
        self.check('for a Wayland window it goes back', again['backend'] == 'layer-shell', again)
        for pid in processes(old):
            os.kill(pid, signal.SIGKILL)
        rest(1)
        self.game = self.start_game(self.launch.dir)
        self.ours = processes(self.launch.dir)
        self.opens_over_new('and opens over it')
        self.closes()

    def leaves_nothing(self):
        """KWin's own files, after each of several bars that were killed. It
        has some more or fewer of them for other reasons too."""
        kwin = processes(words=str(self.runtime / 'kwin_wayland'))[0]
        files = lambda: len(list(Path(f'/proc/{kwin}/fd').iterdir()))
        self.overlay.end()
        left = []
        for number in range(6):
            self.overlay = LoginBar(self, f'killed-{number}', {'pinned': ['performance']})
            until('the launch', lambda: self.launch.said, 5)
            rest(1)
            self.opens(f'bar {number + 1} opens')
            during = files()
            self.overlay.end(signal.SIGKILL)
            rest(1)
            left.append(files())
        # The last of five more bars, against the first.
        self.check('nothing of a killed bar stays in KWin', left[-1] < left[0] + 5 and left[-1] < during, (during, left))
        self.check('and the game has the keyboard', self.has_input(self.game))

    def ends(self):
        self.overlay = LoginBar(self, 'ends', {})
        rest(1)
        self.opens('it opens before the end of the game')
        for pid in processes(self.launch.dir):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        closed = self.overlay.wait('closed')
        self.check('it closes when the game ends', closed['reason'] == 'game-gone', closed)

    def run(self):
        from overlay_checks import FakeLaunch
        self.FakeLaunch = FakeLaunch
        self.prepare()
        if self.args.window == 'none':
            self.overlay = LoginBar(self, 'none', {})
            self.check('it is there', self.overlay.ready['backend'] == 'layer-shell', self.overlay.ready)
            self.check('and says that it finds no Wayland windows', self.overlay.ready['wayland_windows'] is False)
            launch = FakeLaunch(self, 1)
            until('the launch', lambda: launch.said, 5)
            self.check('to the launch too', launch.said[0].get('wayland_windows') is False, launch.said)
            return
        self.cycles()
        for step in (self.pins, self.beside_x11, self.another_game, self.away, self.minimizing, self.locks, self.chat, self.for_focus,
                     self.leaves_nothing, self.ends):
            try:
                step()
            except (TimeoutError, RuntimeError, queue.Empty) as error:
                self.session.shot(self.args.out / f'failed-{step.__name__}.png')
                self.check(step.__name__, False, error)
                if self.launch and self.ours:
                    self.overlay.send('close') if self.overlay.child.poll() is None else None
                    self.front(self.ours, 'w.minimized = false; workspace.activeWindow = w')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--window', choices=['wine', 'gamescope', 'none'], required=True)
    parser.add_argument('--overlay', type=Path, required=True)
    parser.add_argument('--game', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--cycles', type=int, default=8)
    args = parser.parse_args()
    if 'FERESTRE_OVERLAY_SESSION' not in os.environ:
        try:
            pwd.getpwuid(os.getuid())
        except KeyError:
            # The container's image makes this file writable. D-Bus needs it.
            with open('/etc/passwd', 'a') as users:
                users.write(f'player:x:{os.getuid()}:{os.getgid()}::/tmp:/bin/sh\n')
        runtime = Path(f'/tmp/overlay-{os.getpid()}')
        (runtime / 'home').mkdir(parents=True, mode=0o700)
        runtime.chmod(0o700)
        env = dict(os.environ, FERESTRE_OVERLAY_SESSION=str(runtime), XDG_RUNTIME_DIR=str(runtime),
                   HOME=str(runtime / 'home'), WINEDEBUG='-all', WINEDLLOVERRIDES='mscoree,mshtml=')
        return subprocess.call(['dbus-run-session', '--', sys.executable, __file__, *sys.argv[1:]], env=env)
    # What the parts of overlay_session.py ask for.
    args.session, args.wine, args.scales, args.monitor = 'kwin', 'wine', [1], 0
    args.keep_focus, args.backend, args.overlay_env = False, 'auto', []
    args.out.mkdir(parents=True, exist_ok=True)
    runtime = Path(os.environ['FERESTRE_OVERLAY_SESSION'])
    with (args.out / 'session.log').open('w') as log:
        session = KWin(args, runtime, log)
        test = Test(args, session, runtime)
        try:
            test.run()
        except Exception as error:  # Still write down what was found so far.
            import traceback
            traceback.print_exc()
            test.check('the run finished', False, f'{type(error).__name__}: {error}')
            try:
                session.shot(args.out / 'failure.png')
            except Exception:
                pass
        finally:
            subprocess.run(['pkill', 'wineserver'], check=False)
            session.finish()
    for log in runtime.glob('*.log'):
        shutil.copy(log, args.out / log.name)
    failed = [c for c in test.checks if not c['ok']]
    (args.out / 'report.json').write_text(json.dumps(
        {'arguments': sys.argv[1:], 'failed': len(failed), 'checks': test.checks, 'notes': test.notes}, indent=1,
        default=str))
    print(f'{args.window}: {len(test.checks) - len(failed)} of {len(test.checks)} checks passed')
    return 1 if failed or not test.checks else 0


if __name__ == '__main__':
    raise SystemExit(main())
