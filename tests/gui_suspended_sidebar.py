#!/usr/bin/env python3
"""The pause sign over suspended games in the sidebar's "Recently played".

The games are stand-ins: a launch is a record in the state folder and a process
that sleeps, and its control group is a folder that a small library has the
window see below /sys/fs/cgroup. A game is suspended, resumed or gone when that
folder and the record say so, as when the in-game bar, a command or a crash did
it. `tests/suspend_session.py --window` suspends a real process.

    tests/gui_suspended_sidebar.py [--binary target/debug/ferestre-gui] [--pictures DIR]
"""
import argparse
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile
import time
import zlib

import gui_smoke as s
from controller_driver import start_window_manager
from gui_controller_focus import pixel_row
from gui_friends import write
from gui_memory import FREES, MOST, memory

REPO = Path(__file__).resolve().parent.parent
GROUPS = '/sys/fs/cgroup/ferestre-sidebar-test'
LIMIT = 10
TAB = 0xFF09
# How wide the pause sign is.
SIGN = 22
NAMES = ('Harbour Lights', 'Tin Rockets', 'Paper Orchard', 'Second Tide', 'Glass Meridian', 'Quiet Signal',
         'Moss and Ember', 'Lantern Row', 'Nine Small Doors', 'Copper Weather', 'Low Orbit Choir', 'The Last Ferry')
# The covers, from nearly white to nearly black.
COLOURS = ((244, 241, 232), (32, 64, 128), (250, 214, 90), (18, 18, 24), (200, 60, 50), (120, 200, 190))
# `open` and `statx` are what Rust's std::fs calls.
SEES = r'''
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
static const char *real(const char *path, char *to, size_t size) {
    if (!path || strncmp(path, GROUPS, strlen(GROUPS))) return path;
    snprintf(to, size, "%s%s", FOLDER, path + strlen(GROUPS));
    return to;
}
int open64(const char *path, int flags, ...) {
    char to[4096];
    va_list more; va_start(more, flags); mode_t mode = va_arg(more, mode_t); va_end(more);
    int (*next)(const char *, int, ...) = dlsym(RTLD_NEXT, "open64");
    return next(real(path, to, sizeof to), flags, mode);
}
int statx(int dir, const char *path, int flags, unsigned mask, struct statx *out) {
    char to[4096];
    int (*next)(int, const char *, int, unsigned, struct statx *) = dlsym(RTLD_NEXT, "statx");
    return next(dir, real(path, to, sizeof to), flags, mask, out);
}
'''

# A game's window, in front of the other one.
IN_FRONT = r'''
#include <X11/Xlib.h>
int main(void) {
    Display *d = XOpenDisplay(0);
    XEvent event;
    XMapRaised(d, XCreateSimpleWindow(d, DefaultRootWindow(d), 900, 600, 200, 150, 0, 0, 0));
    for (;;) XNextEvent(d, &event);
}
'''


def cover(number):
    """A made-up cover: a colour with a lighter disc."""
    width, height, colour = 200, 300, COLOURS[number % len(COLOURS)]
    disc = bytes(min(255, part + 40) if part < 200 else part - 60 for part in colour)
    rows = bytearray()
    for y in range(height):
        rows += b'\0'
        for x in range(width):
            rows += disc if (x - 100) ** 2 + (y - 150) ** 2 < 60 ** 2 else bytes(colour)

    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(bytes(rows))) + chunk(b'IEND', b''))


class Launch:
    """A launch of a stand-in game, by somebody else than the window."""

    def __init__(self, home, number, name, frozen=False):
        self.home, self.id = home, f'{number:016x}'
        self.process = subprocess.Popen(['sleep', '600'], env=dict(os.environ, FERESTRE_LAUNCH_ID=self.id))
        unit = f'ferestre-game-{self.id}.scope'
        self.group = home / 'groups' / unit
        started = Path(f'/proc/{self.process.pid}/stat').read_text().rsplit(') ')[1].split()[19]
        self.file = home / f'state/ferestre/game-scopes/{self.id}.json'
        self.record = {
            'id': self.id, 'product-id': product(number), 'name': name, 'prefix': str(home / 'prefixes' / unit),
            'boot': Path('/proc/sys/kernel/random/boot_id').read_text().strip(), 'run': self.process.pid,
            'run-started': int(started), 'cgroup': f'{GROUPS}/{unit}'}
        write(self.group / 'cgroup.procs', '')
        self.freeze(frozen)
        self.write(**({'suspended-at': int(time.time())} if frozen else {}))

    def write(self, **more):
        self.record.update(more)
        write(self.file, json.dumps(self.record))

    def freeze(self, on):
        write(self.group / 'cgroup.events', f'populated 1\nfrozen {int(on)}\n')

    def suspend(self):
        """As `Games::suspend`: the game stands still long before its memory is moved."""
        self.write(**{'suspended-at': int(time.time()), 'moving': True})
        self.freeze(True)

    def moved(self):
        self.write(moving=False)

    def resume(self):
        self.freeze(False)
        self.write(**{'suspended-at': None})

    def end(self):
        """Also what a crash leaves."""
        write(self.group / 'cgroup.events', 'populated 0\nfrozen 0\n')
        self.process.kill()
        self.process.wait()
        self.file.unlink(missing_ok=True)


class Kept:
    """A game that was suspended before a restart: its record is of another boot, and what
    was kept of it is on the disk. Only its record and the names of its files are real."""

    def __init__(self, home, number, name):
        self.id = f'{number + 256:016x}'
        place = home / 'state/ferestre/suspended-over-restart'
        self.dir = place / self.id
        prefix = home / 'prefixes' / self.id
        at = int(time.time()) - 3600
        write(home / f'state/ferestre/game-scopes/{self.id}.json', json.dumps({
            'id': self.id, 'product-id': product(number), 'name': name, 'prefix': str(prefix / 'pfx'),
            'boot': 'before', 'run': 1, 'run-started': 1, 'suspended-at': at, 'kept': {'yes': {'bytes': 5}},
            'room': {'state': str(home / 'room'), 'place': str(place), 'game': str(home), 'runtime': str(home)}}))
        write(self.dir / 'record.json', json.dumps({
            'format': 0, 'id': self.id, 'product-id': product(number), 'name': name, 'prefix': str(prefix),
            'game': str(home), 'runtime': str(home), 'suspended-at': at, 'card': None, 'controllers': [],
            'computer': {'user': os.getuid(), 'processor': 'another', 'features': [], 'cards': []}}))
        for file, content in (('files.json', '{}'), ('game', 'x' * 5), ('key', 'k')):
            write(self.dir / file, content)


def product(number):
    return f'9ZZPAUSED{number:03}'


def prepare(home, binary):
    (home / 'bin').mkdir()
    (home / 'bin/ferestre-gui').symlink_to(Path(binary).resolve())
    write(home / 'bin/ferestre', '#!/bin/sh\necho "{}"\n', True)
    write(home / 'client/xodus-cli', '#!/bin/sh\nexit 1\n', True)
    write(home / 'runtime/proton', '#!/bin/sh\nexit 0\n', True)
    write(home / 'runtime/version', 'sidebar-fixture\n')
    schema = int(re.search(r'const CACHE_SCHEMA: u32 = (\d+);',
                           (REPO / 'crates/ferestre-core/src/catalog.rs').read_text())[1])
    for number, name in enumerate(NAMES):
        id = product(number)
        write(home / f'titles/{id}.toml',
              f'schema=1\n[title]\nproduct-id="{id}"\nname="{name}"\nslug="paused-{number}"\n'
              '[launch]\nexecutable="Game.exe"\n[status]\nstate="playable"\nsummary="Sidebar fixture"\n')
        write(home / f'games/paused-{number}/appxmanifest.xml', '<Package/>')
        about = {'product_id': id, 'name': name, 'has_packages': True, 'has_pc_package': True,
                 'package_format': 'MSIXVC'}
        cache = home / 'cache/ferestre/catalog'
        write(cache / f'{id}.json', json.dumps({'schema': schema, 'market': 'US', 'language': 'en-us', 'product': about}))
        (cache / 'images').mkdir(exist_ok=True)
        if number != 5:         # One without a picture.
            (cache / f'images/{id}-cover-600.png').write_bytes(cover(number))
        log = home / f'state/ferestre/launches/{id}.stderr'
        write(log, '')
        played = time.time() - 60 * (number + 1)
        os.utime(log, (played, played))
    write(home / 'sees.c', SEES)
    subprocess.run(['cc', '-shared', '-fPIC', f'-DGROUPS="{GROUPS}"', f'-DFOLDER="{home / "groups"}"',
                    str(home / 'sees.c'), '-o', str(home / 'sees.so'), '-ldl'], check=True)
    write(home / 'in-front.c', IN_FRONT)
    subprocess.run(['cc', str(home / 'in-front.c'), '-o', str(home / 'in-front'), '-lX11'], check=True)
    env = dict(os.environ, HOME=str(home), XDG_CONFIG_HOME=str(home / 'config'), XDG_STATE_HOME=str(home / 'state'),
               XDG_CACHE_HOME=str(home / 'cache'), XDG_DATA_HOME=str(home / 'data'), FERESTRE_TITLES=str(home / 'titles'),
               XODUS_CLI_DIR=str(home / 'client'), XODUS_PROTON_DIR=str(home / 'runtime'),
               XODUS_GAMES_DIR=str(home / 'games'), XODUS_STEAM_DIR=str(home / 'steam'), FERESTRE_MARKET='US',
               FERESTRE_LANGUAGE='en-us', GTK_A11Y='atspi', LD_PRELOAD=str(home / 'sees.so'),
               FERESTRE_APPLICATION_ID='io.github.icex.ferestre.SidebarTest', NO_PROXY='', no_proxy='', **FREES)
    for key in ('APPDIR', 'APPIMAGE', 'FERESTRE_PACKAGE_VERSION'):
        env.pop(key, None)
    for key in ('HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'http_proxy', 'https_proxy', 'all_proxy'):
        env[key] = 'http://127.0.0.1:9'
    return env


class Sidebar:
    def __init__(self, process, frame):
        self.process, self.frame = process, frame

    def buttons(self):
        """What is in Recently played, from top to bottom: its name and what is said of it."""
        found = [(n.get_name(), n.get_description()) for n in s.find_all(self.frame, role='button')
                 if (n.get_description() or '').split(' · ')[0] in ('Play', 'Resume', 'Return to game')
                 and f" · {n.get_name()}" in n.get_description()]
        return found

    def names(self):
        return [name for name, _ in self.buttons()]

    def button(self, name):
        return next((n for n in s.find_all(self.frame, role='button', name=name)
                     if f' · {name}' in (n.get_description() or '')), None)

    def says(self, name):
        return dict(self.buttons()).get(name)

    def wait(self, test, what):
        return s.wait_for(self.frame, test, what, time.monotonic() + s.TIMEOUT)

    def until(self, name, text):
        """How long it took."""
        since = time.monotonic()
        self.wait(lambda _: self.says(name) == text, f'“{text}” of {name}')
        return time.monotonic() - since

    def is_focused(self, name):
        button = self.button(name)
        return button is not None and button.get_state_set().contains(s.Atspi.StateType.FOCUSED)

    def reach(self, name):
        """With the keyboard."""
        for _ in range(60):
            if self.is_focused(name):
                return
            s.Atspi.generate_keyboard_event(TAB, None, s.Atspi.KeySynthType.SYM)
            time.sleep(.1)
        raise s.Failure(f'the keyboard does not reach {name}')

    def top(self, name):
        return self.button(name).get_component_iface().get_extents(s.Atspi.CoordType.WINDOW).y

    def fold(self, name, on):
        """The compact sidebar or the wide one, with this game in it."""
        def is_done(_):
            button = self.button(name)
            box = button and button.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
            return box and (box.width < 60) == on
        s.click_named(self.frame, 'Compact sidebar')
        self.wait(is_done, 'the compact sidebar' if on else 'the wide sidebar')

    def has_sign(self, name):
        """Whether a dark disc with a white ring is in the lower right corner of its picture. Not
        what is on it: that needs a library for SVG, which not every computer with this test has."""
        button = self.button(name)
        box = button.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW)
        # Its picture is at the same place in both sidebars. The box begins inside
        # of the button's border and padding, 6 together, but has its whole size.
        right, bottom = 40, box.height // 2 - 6 + 20
        row = pixel_row(self.process.pid, button, right - SIGN, bottom - SIGN // 2, SIGN)
        ring, disc = (row[1], row[-2]), (row[3], row[-4])
        return all(min(p >> 16, p >> 8 & 255, p & 255) > 200 for p in ring) and all(p == 0x111317 for p in disc)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--binary', default=str(REPO / 'target/debug/ferestre-gui'))
    parser.add_argument('--pictures', type=Path, help='leave pictures of the window here (needs ImageMagick)')
    args = parser.parse_args()
    s.Atspi.init()
    process = wm = frame = None
    launches = []
    with tempfile.TemporaryDirectory(prefix='ferestre-sidebar-') as tmp:
        home = Path(tmp)
        env = prepare(home, args.binary)

        def launch(number, name, **more):
            launches.append(Launch(home, number, name, **more))
            return launches[-1]

        def picture(name):
            if args.pictures:
                time.sleep(.5)
                args.pictures.mkdir(parents=True, exist_ok=True)
                subprocess.run(['import', '-window', 'root', str(args.pictures / f'{name}.png')], check=True)
        try:
            wm = start_window_manager()
            with (home / 'gui.log').open('wb') as log:
                process = subprocess.Popen([home / 'bin/ferestre-gui'], env=env, stdout=log, stderr=log)
            app = s.find_app(process.pid, time.monotonic() + s.TIMEOUT)
            frame = s.wait_for(app, lambda r: next(iter(s.find_all(r, role='frame')), None), 'the window',
                               time.monotonic() + s.TIMEOUT)
            s.select_in_list(frame, 'My Library')
            bar = Sidebar(process, frame)
            first, moss, oldest = NAMES[0], NAMES[6], NAMES[-1]
            bar.wait(lambda _: bar.names() == list(NAMES[:LIMIT]), 'the games played last')
            s.check(not any(bar.has_sign(name) for name in NAMES[:4]), 'no picture has a pause sign')

            # One that the sidebar had to be scrolled for has the focus.
            bar.reach(moss)
            time.sleep(.5)
            at = bar.top(moss)
            stayed = lambda: bar.is_focused(moss) and bar.top(moss) == at
            game = launch(6, moss)
            bar.until(moss, f'Return to game · {moss} · Running')
            game.suspend()
            took = bar.until(moss, f'Resume · {moss} · Suspended')
            s.check(took < 3, f'a game that was suspended elsewhere is shown as that in {took:.1f} s')
            bar.wait(lambda _: bar.has_sign(moss), 'the pause sign over its picture')
            s.check(stayed(), 'the focus and the place it is scrolled to stay')
            seen = set()
            for step in (game.moved, lambda: None):
                step()
                until = time.monotonic() + 1.5
                while time.monotonic() < until:
                    seen.add((bar.says(moss), bar.has_sign(moss)))
            s.check(seen == {(f'Resume · {moss} · Suspended', True)}, f'nothing flickers as its memory is moved: {seen}')
            picture('focus')

            old = launch(11, oldest, frozen=True)
            bar.until(oldest, f'Resume · {oldest} · Suspended')
            s.check(bar.names() == [*NAMES[:LIMIT - 1], oldest], f'one played long ago is put on the list: {bar.names()}')
            gone = launch(20, 'Not in This Folder', frozen=True)
            bar.until('Not in This Folder', 'Resume · Not in This Folder · Suspended')
            s.check(len(bar.names()) == LIMIT and oldest in bar.names(), 'and one that is not in the games folder now')
            s.check(stayed(), 'the focus and the place stay when others come and go')
            for number in (0, 2, 3):
                launch(number, NAMES[number], frozen=True)
            bar.wait(lambda _: all(bar.has_sign(NAMES[n]) for n in (0, 2, 3)), 'the sign over a light and a dark picture')
            picture('wide')

            game.resume()
            bar.until(moss, f'Return to game · {moss} · Running')
            s.check(not bar.has_sign(moss), 'a resumed game has no sign')
            game.suspend()
            bar.until(moss, f'Resume · {moss} · Suspended')
            game.end()
            bar.until(moss, f'Play · {moss}')
            s.check(not bar.has_sign(moss), 'nor one that crashed')
            bar.reach(oldest)
            place = bar.names().index(oldest)
            in_front = subprocess.Popen([home / 'in-front'])
            try:
                bar.wait(lambda _: not bar.is_focused(oldest), 'a game in front of the window')
                old.end()
                bar.wait(lambda _: oldest not in bar.names(), 'one played long ago to leave the list with its game')
            finally:
                in_front.kill()
                in_front.wait()
            bar.wait(lambda _: bar.is_focused(bar.names()[place]), 'the focus on the game that took its place')

            s.select_in_list(frame, 'Settings')
            bar.fold(first, True)
            s.select_in_list(frame, 'Home')
            for number in (0, 2, 3):
                bar.wait(lambda _: bar.has_sign(NAMES[number]), f'the sign over {NAMES[number]} in the compact sidebar')
            s.check(not bar.has_sign(NAMES[1]), 'and only over suspended games')
            launch(1, NAMES[1])
            bar.until(NAMES[1], f'Return to game · {NAMES[1]} · Running')
            order = bar.buttons()
            s.check([name for name in order if name[0] in NAMES[:4]] == order[:4], f'one that runs keeps its place: {order}')
            picture('compact')
            # What the two sidebars have is made once.
            s.select_in_list(frame, 'Settings')
            for on in (False, True):
                bar.fold(first, on)
                s.check(bar.buttons() == order, 'the list is the same in both sidebars')
            grown = []
            for times in (6, 10, 10, 10):
                before = memory(process)
                for number in range(times):
                    bar.fold(first, number % 2 == 1)
                grown.append((memory(process) - before) / times)
                if len(grown) > 1 and grown[-1] <= MOST:
                    break
            s.check(grown[-1] <= MOST, f'a change of the sidebar keeps nothing: {grown} KB more each time')
            gone.end()
            bar.wait(lambda _: 'Not in This Folder' not in bar.names(), 'a game that ended to go')
            for one in launches:
                one.end()
            bar.wait(lambda _: not any('Suspended' in about for _, about in bar.buttons()), 'the last ones to go')
            s.check('panicked at' not in (home / 'gui.log').read_text(), 'nothing panicked')

            # After a restart.
            kept = Kept(home, 2, NAMES[2])
            bar.until(NAMES[2], f'Resume · {NAMES[2]} · Suspended')
            bar.wait(lambda _: bar.has_sign(NAMES[2]), 'the sign over a game that waits on the disk')
            time.sleep(3)
            s.check(bar.has_sign(NAMES[2]) and kept.dir.is_dir(), 'which stays, though nothing of it runs')
            picture('kept')
            s.check('panicked at' not in (home / 'gui.log').read_text(), 'nothing panicked')
            print('all checks of the pause sign passed', flush=True)
        except Exception:
            print((home / 'gui.log').read_text()[-3000:], flush=True)
            if frame is not None:
                s.dump(frame, 'pause sign')
            raise
        finally:
            for one in launches:
                one.end()
            for running in (process, wm):
                if running is not None and running.poll() is None:
                    running.terminate()
                    running.wait(timeout=10)


if __name__ == '__main__':
    main()
