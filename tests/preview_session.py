#!/usr/bin/env python3
"""An installed preview on a private desktop, with Proton, Wine and the bar.

Installs the preview with the commands of its INSTALL.md, chooses the test
runtime for a local game as the window does, and starts it with
`ferestre.AppImage run`: the small Windows program of the overlay tests. Then it
opens the in-game bar over it with `ferestre.AppImage bar toggle`, opens the chat
and a page in it (which only says so, there is no network), and ends the game.
Which files the game, the bar and the chat run and have loaded is read from
/proc. Every one must come from the runtime that was chosen, from the system, or
from the AppImage the bar has mounted for itself, and in the end nothing may be
left running or mounted, but for the helper that keeps the screen on.

    preview_session.py PREVIEW --session kwin|sway [--frames]

--frames starts the program with Direct3D 9 instead and checks the frame
counter. For a container of tests/run-preview-tests.sh; pictures and logs go to
/out.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time

from overlay_session import SESSIONS, until
from preview_install import TEST_RUNTIME, Preview, check, finish, write_recipe

LIBRARIES = {'libgtk4-layer-shell': 'FERESTRE_LAYER_SHELL_LIBRARY',
             'libgtk-layer-shell': 'FERESTRE_GTK3_LAYER_SHELL_LIBRARY'}
PRODUCT = 'LOCAL-PREVIEW'
OUT = Path('/out')


def processes(name):
    found = []
    for entry in Path('/proc').iterdir():
        try:
            if entry.name.isdigit() and (exe := os.readlink(entry / 'exe')).endswith('/' + name):
                found.append((int(entry.name), exe))
        except OSError:
            pass
    return sorted(found)


def arguments(pid):
    try:
        return Path(f'/proc/{pid}/cmdline').read_text().split('\0')[:-1]
    except OSError:
        return []


def loaded(pid, name):
    rows = [line.split(None, 5) for line in Path(f'/proc/{pid}/maps').read_text().splitlines()]
    return sorted({row[5] for row in rows if len(row) == 6 and name in row[5]})


def mounted():
    return [line.split()[1] for line in Path('/proc/mounts').read_text().splitlines() if '/.mount_' in line]


def system_has(library):
    return f'{library}.so.0 ' in subprocess.check_output(['/sbin/ldconfig', '-p'], text=True)


class Trial:
    def __init__(self, args):
        self.args, self.preview = args, Preview(args.preview)
        self.preview.prepare()
        for block in self.preview.blocks['Install']:
            self.preview.paste(block, ('sh',))
        self.image = self.preview.installed
        self.runtime = Path(tempfile.mkdtemp())  # XDG_RUNTIME_DIR
        os.environ.update(XDG_RUNTIME_DIR=str(self.runtime), NO_AT_BRIDGE='1', LANG='C.UTF-8',
                          FERESTRE_NO_KEEP_AWAKE='1', FERESTRE_PERFORMANCE_READY='1')
        home = self.preview.home
        game = home / 'game/game.exe'
        game.parent.mkdir()
        game.write_bytes(Path('/game.exe').read_bytes())
        self.log = game.with_name('seen.log')
        options = [f'Z:{self.log}', '0']
        if args.frames:
            options += ['d3d9']
            os.environ['PROTON_USE_WINED3D'] = '0'  # Also with a Vulkan driver that draws in software.
        write_recipe(home, 'Preview test', PRODUCT, game, options)
        config = home / '.config/ferestre'
        (config / 'settings.toml').write_text('[in-game-bar]\nenabled = true\n')
        (config / 'runtime-selections.toml').write_text(
            f'[titles]\n"{PRODUCT}" = "{self.preview.runtimes / TEST_RUNTIME}"\n')
        self.bar_log = home / '.local/state/ferestre/overlay.log'

    def lines(self, kind):
        """What the game wrote down of this kind, in order."""
        rows = [row.split(' ', 2) for row in self.log.read_text(errors='replace').splitlines()] if self.log.exists() else []
        return [row[2] for row in rows if len(row) == 3 and row[1] == kind]

    def said(self, event):
        """What the bar wrote into its log of this kind."""
        found = []
        for line in self.bar_log.read_text(errors='replace').splitlines() if self.bar_log.exists() else []:
            if line.startswith('{'):
                message = json.loads(line)
                found += [message] if message.get('event') == event else []
        return found

    def paused(self):
        """The bar's word to the controller driver, in the launch's folder."""
        [file] = (self.runtime / 'ferestre/bar').glob('*/input')
        return struct.unpack_from('<I', file.read_bytes(), 8)[0]

    def click(self, x, y):
        self.session.move(x - 5, y)
        time.sleep(.3)
        self.session.move(x, y)
        time.sleep(.2)
        self.session.button(True)
        time.sleep(.05)
        self.session.button(False)

    def start_game(self):
        self.log.unlink(missing_ok=True)
        with (OUT / 'launch.log').open('a') as log:
            self.launch = subprocess.Popen([self.image, 'run', PRODUCT], env=self.session.env, stdin=subprocess.DEVNULL,
                                           stdout=log, stderr=log, start_new_session=True)
        # The first start makes the game's Windows folder.
        until('the game', lambda: self.launch.poll() is not None or self.lines('ready'), 300)
        if not self.lines('ready'):
            raise RuntimeError(f'the launch ended with {self.launch.returncode}, see launch.log')
        wine = {exe for _, exe in processes('wine64-preloader')}
        check('the game runs with the Wine of the test runtime',
              wine and all(f'/runtimes/{TEST_RUNTIME}/' in exe for exe in wine), sorted(wine))

    def end_game(self):
        for entry in Path('/proc').iterdir():
            try:
                if entry.name.isdigit() and (entry / 'comm').read_text() == 'game.exe\n':
                    os.kill(int(entry.name), signal.SIGTERM)
            except (FileNotFoundError, ProcessLookupError):
                pass
        until('the launch to end', lambda: self.launch.poll() is not None, 60)

    def bar_is_gone(self, seconds):
        try:
            return until('the bar to go',
                         lambda: not processes('ferestre-overlay') and str(self.mount) not in mounted(), seconds)
        except TimeoutError:
            return False

    def the_bar(self):
        [(pid, exe), *more] = until('the bar', lambda: self.said('ready') and processes('ferestre-overlay'), 60)
        self.mount = Path(exe).parents[2]
        launches = [Path(exe).parents[2] for _, exe in processes('usr/bin/ferestre')]
        check('there is one bar, in a mount of its own and not in that of the launch',
              not more and str(self.mount) in mounted() and launches and self.mount not in launches, exe)
        env = Path(f'/proc/{pid}/environ').read_bytes().decode().split('\0')
        for library, variable in LIBRARIES.items():
            named = next((e.split('=', 1)[1] for e in env if e.startswith(variable + '=')), None)
            if system_has(library):
                check(f"{library}: the system's is used, so none is named", named is None, named)
            else:
                check(f"{library}: the system has none, so the image's is named", named == str(self.ours(library)), named)
        self.uses(pid, 'libgtk4-layer-shell')
        check('the bar uses layer-shell', self.said('ready')[-1].get('backend') == 'layer-shell', self.said('ready')[-1])

    def ours(self, library):
        return self.mount / f'usr/lib/ferestre/layer-shell/{library}.so.0'

    def uses(self, pid, library):
        """The right one of the two, and only that."""
        found = loaded(pid, library)
        good = found == [str(self.ours(library))] if not system_has(library) else \
            len(found) == 1 and found[0].startswith('/usr/lib')
        check(f'{library} is loaded from there', good, found)

    def toggle(self):
        told = subprocess.run([self.image, 'bar', 'toggle'], env=self.session.env, capture_output=True, text=True,
                              timeout=60)
        if told.returncode != 0:
            raise RuntimeError(f'`ferestre.AppImage bar toggle` is not heard: {told.stderr.strip()}')

    def open_the_bar(self):
        x, y, width, height = self.session.outputs[0][:4]
        self.click(x + width / 2, y + height / 2)
        until('the game in front', lambda: self.lines('foreground')[-1:] == ['1'], 60)
        check("the controller is the game's before the bar opens", self.paused() == 0)
        # Drawing the first time takes a busy machine longer than the bar gives itself.
        for attempt in range(1, 6):
            self.toggle()
            until('the bar to open', lambda: self.said('opened') or len(self.said('closed')) >= attempt, 60)
            if self.said('opened'):
                break
            print('     closed again:', self.said('closed')[-1], 'load', os.getloadavg()[0])
            time.sleep(2)
        check('the bar opens over the game', self.said('opened'))
        time.sleep(1)
        check('the controller is kept from the game while it is open', self.paused() == 1)
        self.session.shot(OUT / 'bar.png')

    def the_chat(self):
        x, y, width, height = self.said('opened')[-1]['buttons']['Discord']
        self.click(x + width / 2, y + height / 2)
        if self.sway_is_old():
            why = until('the bar to say why there is no chat', lambda: self.said('chat-unavailable'), 30)[-1]['reason']
            time.sleep(1)
            self.session.shot(OUT / 'chat-not-here.png')
            return check('this Sway would put the chat under the bar, so none is started and the bar says why',
                         'Sway 1.10' in why and not processes('ferestre-chat'), why)
        left, top, width = self.session.outputs[0][:3]
        self.its_page((int(left + width / 2 - 200), int(top + 160)), self.bar_log)

    def the_chat_alone(self):
        """Over the game as the bar would start it, but without the bar."""
        [(bar, _)] = processes('ferestre-overlay')
        rows = Path(f'/proc/{bar}/environ').read_bytes().decode().split('\0')
        env = dict(row.split('=', 1) for row in rows if '=' in row)
        env.pop('LD_PRELOAD', None)  # The bar takes that out for its children.
        log = OUT / 'chat-alone.log'
        with log.open('w') as file:
            chat = subprocess.Popen([self.mount / 'usr/bin/ferestre-chat'], env=env, stdin=subprocess.PIPE, stdout=file,
                                    stderr=file, text=True, start_new_session=True)
        for line in ({'cmd': 'hello', 'version': 1, 'player': None, 'display': 'layer'},
                     {'cmd': 'place', 'x': 100, 'y': 40, 'width': 440, 'height': 600}, {'cmd': 'show'}):
            chat.stdin.write(json.dumps(line) + '\n')
        chat.stdin.flush()
        self.its_page((140, 65), log)
        chat.stdin.close()
        check('the chat ends with its standard input', chat.wait(30) == 0, chat.returncode)

    def its_page(self, tab, log):
        [(pid, exe), *_] = until("the chat's window program", lambda: processes('ferestre-chat-view'), 60)
        check("the chat runs from the bar's mount", Path(exe).parents[2] == self.mount, exe)
        until('its library', lambda: loaded(pid, 'libgtk-layer-shell'), 30)
        self.uses(pid, 'libgtk-layer-shell')
        shown, end = False, time.monotonic() + 60
        while not shown and time.monotonic() < end:
            # The tabs, once the empty page is gone that it tries WebKit's sandbox with.
            time.sleep(2)
            shown = max(self.session.shot(OUT / 'chat.png').getpixel((tab[0] - 25, tab[1] - 10))) > 50
            shown = shown and not processes('WebKitWebProcess')
        bad = [line for line in log.read_text().splitlines() if 'unavailable' in line or 'chat-error' in line]
        check('it does not say that it cannot work here', not bad and processes('ferestre-chat-view'), bad)
        check('its tabs are there', shown)
        end = time.monotonic() + 60
        while not processes('WebKitWebProcess') and time.monotonic() < end:
            self.click(*tab)
            time.sleep(4)
        self.session.shot(OUT / 'chat-page.png')
        check("a page runs, in WebKit's sandbox", processes('WebKitWebProcess') and processes('bwrap'))

    def sway_is_old(self):
        if self.args.session != 'sway':
            return False
        version = subprocess.check_output(['sway', '--version'], text=True).split()[2]
        return tuple(map(int, version.split('-')[0].split('.')[:2])) < (1, 10)

    def the_counter(self):
        [file] = (self.runtime / 'ferestre/bar').glob('*/frames')
        # A picture can take seconds where the processor draws and is busy.
        before, end = file.read_bytes(), time.monotonic() + 20
        while file.read_bytes() == before and time.monotonic() < end:
            time.sleep(0.2)
        took = f'{time.monotonic() - end + 20:.1f} s'
        check('the frame counter counts', file.read_bytes() != before, took)
        layers = {path for pid, _ in processes('wine64-preloader') for path in loaded(pid, 'libferestre_frames')}
        check("the game has the image's layer, from the launch's mount and not from the bar's", len(layers) == 1
              and any(path.endswith('/usr/lib/ferestre/bar-layer/lib64/libferestre_frames.so') for path in layers)
              and str(self.mount) not in str(layers), sorted(layers))

    def the_end(self):
        self.end_game()
        gone = self.bar_is_gone(60)
        time.sleep(2)
        left = [found for name in ('ferestre', 'ferestre-overlay', 'ferestre-chat', 'ferestre-chat-view', 'WebKitWebProcess')
                for found in processes(name)]
        # `--install` starts it, and it stays: one process, from a mount of its own.
        helpers = [found for found in left if arguments(found[0])[1:] == ['keep-awake-watch']]
        own = [mount for mount in mounted() for _, exe in helpers if exe.startswith(mount + '/')]
        check('nothing of it is left running or mounted, but for the helper that keeps the screen on',
              gone and len(helpers) == 1 and left == helpers and mounted() == own,
              [(exe, *arguments(pid)[1:]) for pid, exe in left] + mounted())

    def run(self):
        self.session.start()
        self.session.env['XDG_CURRENT_DESKTOP'] = {'kwin': 'KDE'}.get(self.args.session, self.args.session)
        self.start_game()
        self.the_bar()
        if self.args.frames:
            self.the_counter()
        else:
            self.open_the_bar()
            self.the_chat()
            self.toggle()
            until('the bar to close', lambda: self.said('opened') and self.said('closed')
                  and self.said('closed')[-1]['reason'] != 'no-input', 20)
            check("it closes again, and the controller is the game's", self.paused() == 0, self.said('closed')[-1])
            if self.sway_is_old():
                self.the_chat_alone()
        self.the_end()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('preview')
    parser.add_argument('--session', choices=('kwin', 'sway'), required=True)
    parser.add_argument('--frames', action='store_true')
    args = parser.parse_args()
    if 'DBUS_SESSION_BUS_ADDRESS' not in os.environ:
        # What the bus starts has a lot to say, which goes into a file of its own.
        os.dup2(os.open(OUT / 'bus.log', os.O_WRONLY | os.O_CREAT, 0o644), 2)
        os.execvp('dbus-run-session', ['dbus-run-session', '--', sys.executable, *sys.argv])
    os.dup2(1, 2)
    args.scales, args.monitor, args.wlr_renderer, args.window_manager = [1], 0, 'pixman', 'openbox'
    trial = Trial(args)
    with (OUT / 'session.log').open('w') as log:
        trial.session = SESSIONS[args.session](args, trial.runtime, log)
        try:
            trial.run()
        except Exception as error:  # noqa: BLE001 - whatever it was, a picture helps
            check('the run', False, repr(error))
            try:
                trial.session.shot(OUT / 'failed.png')
            except Exception as problem:  # noqa: BLE001
                print('no picture:', problem)
        finally:
            trial.session.finish()
            if trial.bar_log.exists():
                shutil.copy(trial.bar_log, OUT)
    finish()


if __name__ == '__main__':
    main()
