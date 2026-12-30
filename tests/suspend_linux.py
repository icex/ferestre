#!/usr/bin/env python3
"""Move the memory of a stand-in for a big Linux game out and back: `crates/ferestre-vram`.

    cargo build -p ferestre-vram --features faults --examples
    python3 tests/suspend_linux.py [CASE...] [--mover target/debug/examples/vram_move]     # in a container
    python3 tests/suspend_linux.py --card [CASE...]                                        # with a real AMD card

The game (`tests/linux_game.c`) runs in a sandbox (bubblewrap) with users and process
numbers of its own, an empty environment and --die-with-parent. It has 130 threads, 60,000
mappings, some hundred graphics buffers and pictures that a stand-in for the desktop has too, which is
outside. After each move it looks at every byte, and says a checksum.

Without `--card` a stand-in for the driver (`tests/vram_no_card.c`) has the graphics memory. It
makes `/dev/dri/renderD128` an ordinary file, so that is only for a container, as root:
`--cap-add SYS_ADMIN --cap-add SYS_PTRACE --security-opt writable-cgroups=true --security-opt seccomp=unconfined
--security-opt apparmor=unconfined --security-opt systempaths=unconfined --tmpfs /dev/dri:size=4g,mode=755`.
With `--small` it also tries a disk without room.

With `--card` everything is hidden, but a mistake here can hang the card, and with it the desktop. So nothing is
started while a game runs or is suspended on this computer, and it ends at the first
graphics error in the kernel's log.
"""
import argparse
import os
from pathlib import Path
import random
import re
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import suspend_memory as base
import suspend_vram as card
from suspend_memory import expect, mb

ROOT = Path(__file__).resolve().parents[1]
CASES = {}
NODE = Path('/dev/dri/renderD128')
CARD = False
SMALL = None
SIZE = 300


def case(function):
    CASES[function.__name__.replace('_', '-')] = function
    return function


class Game(base.Game):
    """The game in its sandbox, below a wrapper as Ferestre's, and the desktop."""

    def __init__(self, mode='', *, boxed=True, size=None, threads=130, mappings=60000, buffers=400, name=None,
                 first=False, driver='libvulkan_radeon.so', to=None, wrap=(),
                 program='linux_game', disk=None):
        CARD and card.nobody_plays()
        self.disk = disk
        number = base.Game.count + 1
        size = SIZE if size is None else size
        out, socket = FOLDER / f'{number}.out', FOLDER / f'{number}.desktop'
        env = {} if CARD else {'LD_PRELOAD': str(FOLDER / 'vram_no_card.so')}
        # What the sandbox calls the card.
        inside = name or NODE
        self.desktop = subprocess.Popen([FOLDER / 'linux_game', 'desktop', socket], env={**env, 'CARD': str(NODE)}) \
            if buffers and program == 'linux_game' else None
        game = [FOLDER / 'linux_game', out, FOLDER / driver, size, threads, mappings, buffers, *([mode] if mode else [])]
        if program != 'linux_game':
            game = [FOLDER / program, out, size, buffers]
        env |= {'CARD': str(inside), 'DESKTOP': str(socket)}
        if boxed:
            sets = [it for pair in env.items() for it in ('--setenv', *pair)]
            game = ['bwrap', '--unshare-user', '--unshare-pid', '--unshare-ipc', '--unshare-uts', '--die-with-parent',
                    '--clearenv', *(['--as-pid-1'] if first else []), '--ro-bind', '/usr', '/usr',
                    *(it for link in ('lib', 'lib64', 'bin') for it in ('--symlink', f'usr/{link}', f'/{link}')),
                    '--proc', '/proc', '--dev', '/dev', '--tmpfs', '/tmp', '--bind', FOLDER, FOLDER,
                    '--dev-bind', NODE, inside,
                    # Where a graphics driver looks for the card.
                    *(['--ro-bind', '/sys', '/sys'] if program != 'linux_game' else []), *sets, *game]
        else:
            game = ['env', *(f'{key}={value}' for key, value in env.items()), *game]
        # The wrapper stays above it.
        super().__init__('/bin/sh', '-c', '"$@"; exit 0', 'sh', *game, to=to, wrap=wrap)
        self.out = out
        self.buffers = buffers
        self.wrapper = self.pid
        self.sum = None
        self.wait_for('ready')
        self.pid = next(pid for pid in self.pids() if Path(f'/proc/{pid}/comm').read_text() == f'{program}\n')

    def start_mover(self, command=(), wrap=()):
        # Its files are made before it starts.
        (FOLDER / f'{base.Game.count}.out').touch()
        preload = () if CARD else ('env', f'LD_PRELOAD={FOLDER / "vram_no_card.so"}',
                                    *([f'NO_CARD_DISK={self.disk}'] if self.disk else []))
        return super().start_mover(command, (*wrap, *preload))

    def wait_for(self, text, limit=120, since=''):
        end = time.monotonic() + limit
        while text not in (self.said().rpartition(since)[2] if since else self.said()):
            expect(time.monotonic() < end and self.state() != 'gone', f'no "{text}" ({self.state()}): {self.said()[-600:]}')
            time.sleep(.005)

    def pids(self):
        return [int(pid) for pid in (self.group / 'cgroup.procs').read_text().split()]

    def state(self):
        if self.pid == getattr(self, 'wrapper', None) or not hasattr(self, 'wrapper'):
            return 'S'
        return super().state()

    def check(self):
        """Every byte, and the same checksum each time."""
        self.checks += 1
        os.kill(self.pid, signal.SIGUSR1)
        self.wait_for(f'ok {self.checks} ')
        self.wait_for('\n', since=f'ok {self.checks} ')
        found = self.said().splitlines()[-1].split()[2:]
        self.sum = self.sum or found
        expect(found == self.sum, f'checksums {found}, not {self.sum}')

    def out_and(self, kinds=('graphics', 'memory')):
        """Move it out. Exactly these kinds must go."""
        took, text = self.do('out-linux')
        left, normal = text.split(' | ')
        bytes_, stays = int(re.search(r'bytes: (\d+)', left)[1]), int(re.search(r'stay: (\d+)', left)[1])
        gone, written = map(int, re.search(r'gone=(\d+) written=(\d+)', normal).groups())
        self.text = text
        went = [kind for kind, size in (('graphics', bytes_), ('memory', gone)) if size]
        expect(sorted(went) == sorted(kinds), f'{went} went: {text}')
        expect(self.frozen(), 'it runs')
        return dict(took=took, graphics=bytes_, stays=stays, gone=gone, written=written)

    def refused(self, *reasons):
        good, _, text = self.ask('out-linux')
        expect(not good and all(it in text for it in reasons), f'{good} {text}')
        expect(self.runs(), 'it does not run')
        self.check()
        return text

    def on_card(self):
        """MB of graphics memory that all have."""
        if not CARD:
            return NODE.stat().st_blocks >> 11
        for info in Path(f'/proc/{self.pid}/fdinfo').iterdir():
            text = info.read_text()
            if 'drm-driver:\tamdgpu' in text:
                return sum(int(it) for it in re.findall(r'drm-resident-(?:vram|gtt):\s+(\d+)', text)) >> 10
        return 0

    def mappings(self):
        return len(Path(f'/proc/{self.pid}/maps').read_text().splitlines())

    def on_card_at(self):
        """Where it has pieces of the card mapped, how long they are, and what it may do with them."""
        lines = Path(f'/proc/{self.pid}/maps').read_text().splitlines()
        node = NODE.stat()
        return [line.split()[:2] for line in lines if line.split()[4] == str(node.st_ino) and
                line.split()[3] == f'{os.major(node.st_dev):02x}:{os.minor(node.st_dev):02x}']

    def __exit__(self, *_):
        super().__exit__()
        if self.desktop:
            self.desktop.kill()
            self.desktop.wait()


def moves(game, times=5, tables=0):
    """`tables`: MB that the driver keeps for the addresses of the buffers, as long as the program lives."""
    game.check()
    first = None
    maps, places = game.mappings(), game.on_card_at()
    for number in range(times):
        before, normal = game.on_card(), game.anonymous()
        moved = game.out_and()
        left, after = game.on_card(), game.anonymous()
        # The pictures of the window stay, and what is locked or the kernel's.
        expect(moved['stays'] == 12 << 20 and left < 24 + tables, f'{left} of {before} MB are on the card: {game.text}')
        first = first or left
        expect(left <= first + 2, f'{left} MB are left on the card, and {first} MB the first time')
        # One of a buffer that is closed would keep its memory on the card. Only the pictures stay.
        expect(len(game.on_card_at()) == 12, f'{len(game.on_card_at())} mappings of the card are left')
        expect(after < 24 << 20, f'{mb(after)} of {mb(normal)} MB are left: {game.text}')
        back, _ = game.do('back 0')
        expect(game.runs(), 'it does not run')
        game.check()
        expect(game.on_card_at() == places, 'the card is mapped in other places, or with other rights')
        expect(abs(game.mappings() - maps) < 8, f'{game.mappings()} mappings, not {maps}')
    print(f'   {maps} mappings; graphics {before} MB -> {left} MB, normal {mb(normal)} -> {mb(after)} MB; '
          f'out {moved["took"]:.2f} s, back {back:.2f} s; checksums {" ".join(game.sum)}')


@case
def in_a_sandbox():
    """All of it goes and comes back, five times."""
    with Game() as game:
        spaces = [os.readlink(f'/proc/{game.pid}/ns/{it}') != os.readlink(f'/proc/self/ns/{it}') for it in ('user', 'pid', 'mnt')]
        status = Path(f'/proc/{game.pid}/status').read_text()
        expect(all(spaces) and len(re.search(r'NSpid:(.*)', status)[1].split()) == 2, 'it is in no sandbox')
        expect(int(re.search(r'Threads:\s+(\d+)', status)[1]) > 130, 'too few threads')
        moves(game)


@case
def many_pieces():
    """12,000 graphics buffers, and 74,000 pieces of mappings of them that were taken apart."""
    with Game('pieces', size=64, mappings=2000, buffers=12000) as game:
        maps = Path(f'/proc/{game.pid}/maps').read_text()
        expect((count := len(re.findall(r'renderD', maps))) > 60000, f'only {count} mappings')
        # 1.3 GB go to the disk each time.
        # Each buffer lies in 2 MB of addresses of its own, and has a table of 4 KB for them.
        moves(game, 2 if CARD else 3, tables=12000 * 4 >> 10 if CARD else 0)


@case
def places_on_the_card():
    """Buffers where the copies of an older Ferestre went, areas without a buffer in the middle of all gaps, one buffer in
    2000 places, and hardly any room: what the game has there is as it was after each move."""
    some = dict(size=32, mappings=2000, threads=30)
    # The real card gets no tables for terabytes.
    for mode, buffers in (('places', 400), ('sparse', 400), *(() if CARD else (('little-room', 200),))):
        with Game(mode, buffers=buffers, **some) as game:
            print(f'   {mode}:')
            moves(game, 3, tables=40 if CARD else 0)
    if CARD:
        return
    with Game('no-room', buffers=200, **some) as game:
        game.check()
        for _ in range(2):
            game.out_and(('memory',))
            expect('no room for a copy' in game.text, game.text)
            told = log()
            expect(all(it in told for it in ('stays on the card, because', 'no room for a copy', 'buffers that could go: 202 with',
                                             'stay, shared: 12 with 12288 KB', 'The card allows 0x10000-0x800000000000 and 0xffff8000',
                                             '0x1ffff0000-')), told)
            game.do('back 0')
            game.check()
        print(f'   no-room: {game.text.rsplit("|", 1)[0].split("}")[-1].strip()}')


@case
def with_vulkan():
    """A game that uses Vulkan, with the system's own driver: 3000 buffers, some at addresses that can be asked for again,
    and 8 GB of sparse resources of which a few parts have memory, some of it twice."""
    if not CARD:
        return print('   SKIPPED: needs --card')
    subprocess.run(['gcc', '-O2', '-Wall', '-Wextra', '-Wno-missing-field-initializers', '-o', FOLDER / 'sparse_game',
                    ROOT / 'tests/sparse_game.c', '-lvulkan'], check=True)
    with Game(program='sparse_game', size=256, buffers=3000) as game:
        print('  ', game.said().splitlines()[0])
        game.check()
        for _ in range(3):
            before = game.on_card()
            moved = game.out_and()
            left = game.on_card()
            back, _ = game.do('back 0')
            expect(game.runs(), 'it does not run')
            game.check()
        print(f'   {game.mappings()} mappings; graphics {before} MB -> {left} MB; out {moved["took"]:.2f} s, back {back:.2f} s; '
              f'checksums {" ".join(game.sum)}')
        expect(left < before / 4, f'{left} of {before} MB are left on the card')


def log():
    """What the mover has written for the log of a launch since the last time."""
    path = FOLDER / 'errors'
    text = path.read_text()
    path.write_text('')
    return text


@case
def another_takes_over():
    """Where any program may trace any other: whoever brings the memory back is killed at any moment, and another one
    goes on. What the first had mapped for its copy is gone, wherever that was, and nothing of the game's."""
    came = {}
    # Not every system lets a program have users of its own. In a container it may be allowed to trace all instead:
    # `setpriv --inh-caps +sys_ptrace --ambient-caps +sys_ptrace`.
    may_trace = int(re.search(r'CapEff:\s+(\w+)', Path('/proc/self/status').read_text())[1], 16) >> 19 & 1
    for number in range(base.TIMES):
        with Game(('places', 'sparse', 'little-room')[number % 3], size=32, mappings=2000, buffers=120, threads=6, boxed=False,
                  wrap=() if may_trace else card.OPEN) as game:
            game.do('all-trace')
            game.check()
            before = game.on_card()
            game.out_and()
            back = game.do('back 0')[0]
            game.check()
            game.out_and()
            for _ in range(2):
                game.mover.stdin.write('back 0\n')
                time.sleep(random.uniform(0, back))
                game.mover.kill()
                game.mover.wait()
                game.mover = game.start_mover()
                game.do('all-trace')
                what = game.do('adopt')[1]
                # For a moment it makes calls with its memory half back, and ends if nobody has it then.
                what = 'ended' if game.state() == 'gone' else what
                came[what] = came.get(what, 0) + 1
                if what != 'held':
                    break
            if what == 'ended':
                expect(game.empty(), 'something is left of it')
                continue
            if what == 'held':
                game.do('back 0')
            else:
                expect(what == 'nothing', what)
                (game.group / 'cgroup.freeze').write_text('0')
            expect(game.runs(), f'it does not run: {what}')
            game.check()
            expect(abs(game.on_card() - before) < 3, f'{game.on_card()} MB on the card, not {before}')
            game.out_and()
            game.do('back 0')
            game.check()
    print(f'   {came}')
    expect(came.get('held', 0) > 2, 'nobody took over')


@case
def on_its_own():
    """The same without a sandbox."""
    with Game(boxed=False) as game:
        moves(game, 3)


@case
def first_of_its_sandbox():
    """As the first process of its sandbox, which signals of others there do not reach."""
    with Game(first=True) as game:
        moves(game, 3)


@case
def another_name_for_the_card():
    """The sandbox calls the card something else, also as another device is called."""
    for name in '/run/gpu', '/dev/shm/card', '/dev/nvidia0':
        with Game(name=name, mappings=2000) as game:
            expect(name in Path(f'/proc/{game.pid}/maps').read_text(), 'it has the usual name')
            moves(game, 2)


@case
def a_node_that_tells_nothing():
    """The game has the first node of the card open too, which does not even list what it has: all of it comes back, also
    by another one."""
    if CARD:
        return print('   SKIPPED: the desktop has that node')
    small = dict(size=32, mappings=2000, buffers=100, threads=6, boxed=False)
    with Game('looked', **small) as game:
        links = [os.readlink(it) for it in Path(f'/proc/{game.pid}/fd').iterdir()]
        expect('/dev/dri/card0' in links, links)
        moves(game, 2)
    may_trace = int(re.search(r'CapEff:\s+(\w+)', Path('/proc/self/status').read_text())[1], 16) >> 19 & 1
    with Game('looked', wrap=() if may_trace else card.OPEN, **small) as game:
        game.do('all-trace')
        game.check()
        game.out_and()
        game.mover.kill()
        game.mover.wait()
        game.mover = game.start_mover()
        game.do('all-trace')
        expect(game.do('adopt')[1] == 'held', 'nobody took over')
        game.do('back 0')
        expect(game.runs(), 'it does not run')
        game.check()


@case
def what_stays():
    """In doubt it stays, all of it or one kind, and the game goes on with it."""
    small = dict(size=64, mappings=4000, buffers=100, threads=30)
    # Mostly a try with these would end a game that has no other way: so nothing is tried.
    for mode, reason in (('ring', 'io_uring'), ('hidden-ring', 'io_uring'), ('filter', 'seccomp'),
                         ('no-new-code', 'cannot be made to give its memory back')):
        with Game(mode, **small) as game:
            game.check()
            print(f'   {mode}: {game.refused(reason)}')
            game.refused(reason)
    for mode, goes, reason in (('lent', 'graphics', 'lent some of it'), ('unknown', 'graphics', 'landlock'),
                               ('not-in-children', 'memory', 'a way of its own')):
        with Game(mode, **small) as game:
            game.check()
            for _ in range(3):
                moved = game.out_and((goes,))
                expect(reason in game.text, game.text)
                game.do('back 0')
                game.check()
            print(f'   {mode}: only the {goes} memory goes, {mb(moved["graphics"] + moved["gone"])} MB: {game.text.split(" ", 14)[-1]}')
    for driver in 'amdvlk64.so', 'something.so':
        with Game(driver=driver, **small) as game:
            game.check()
            game.out_and(('memory',))
            expect("not Mesa's" in game.text, game.text)
            game.do('back 0')
            game.check()
    print("   another graphics driver: only the normal memory goes")
    # Without address space the way back for its graphics memory cannot be tried, and would not be there.
    with Game(**small) as game:
        game.check()
        places, all_of_it = game.on_card_at(), resource.prlimit(game.pid, resource.RLIMIT_AS)
        used = int(re.search(r'VmSize:\s+(\d+)', Path(f'/proc/{game.pid}/status').read_text())[1]) << 10
        resource.prlimit(game.pid, resource.RLIMIT_AS, (used + (8 << 20), all_of_it[1]))
        game.out_and(('memory',))
        expect('would not map' in game.text and game.on_card_at() == places, game.text)
        game.do('back 0')
        game.check()
        print(f'   too little address space: {game.text.split(" ", 14)[-1]}')
        resource.prlimit(game.pid, resource.RLIMIT_AS, all_of_it)
        moves(game, 1)


@case
def many_mappings():
    """The game has as many mappings as the system allows, but for a few: its graphics memory stays, or goes and comes back."""
    went = {}
    for free in 0, 12, 14, 16, 18, 20, 22, 26:
        with Game(f'crowded-{free}', size=16, mappings=200, buffers=60, threads=6) as game:
            game.check()
            places = game.on_card_at()
            good, _, text = game.ask('out-linux')
            left = re.search(r'bytes: (\d+)', text)
            went[free] = bool(good and int(left[1]))
            if good:
                game.do('back 0')
            expect(game.runs() and game.on_card_at() == places, f'{free}: {text}')
            game.check()
    print('   the graphics memory goes with so many mappings left:', *(free for free, it in went.items() if it))
    expect(went[26] and not went[0], went)


@case
def no_room():
    """A disk that is too small for one kind or for both."""
    if not SMALL:
        return print('   SKIPPED: needs --small')
    free = os.statvfs(SMALL)
    free = free.f_bavail * free.f_frsize - (2 << 30)
    sizes = dict(mappings=4000, threads=30)
    with Game(size=(free >> 20) + 100, buffers=400, to=SMALL, **sizes) as game:
        game.check()
        game.out_and(('graphics',))
        expect('are needed' in game.text, game.text)
        game.do('back 0')
        game.check()
        print(f'   {mb(free)} MB: {game.text.rsplit(" | ", 1)[1]}')
    with open(SMALL / 'fills it', 'wb') as file:
        os.posix_fallocate(file.fileno(), 0, free)
        with Game(size=200, buffers=400, to=SMALL, **sizes) as game:
            game.check()
            print(f'   full: {game.refused("are needed")}')
        file.truncate(0)


@case
def a_disk_that_fails_late():
    """What was written is only in the page cache, and does not get to the disk: the game keeps all, and goes on."""
    if CARD:
        return print('   SKIPPED: only without a card')
    for disk, reasons in (('fails', ['cannot write the game']), ('hangs', ['the disk does not answer'])):
        with Game(size=64, mappings=4000, buffers=100, threads=30, disk=disk) as game:
            game.check()
            places, began = game.on_card_at(), time.monotonic()
            text = game.refused(*reasons)
            took = time.monotonic() - began
            expect(all(text.count(it) == 2 for it in reasons), f'not for both kinds: {text}')
            # Each kind has its own limit, and two seconds more.
            expect(took < 20 + 40 + 2 * 2 + 10, f'it stood still for {took:.0f} s')
            expect(game.on_card_at() == places, 'the card is mapped in other places')
            print(f'   {disk}: after {took:.1f} s: {text}')


@case
def every_failure():
    """Each call to the kernel fails once. On the way out the game goes on as before or is out
    all the same, on the way back it stays held and comes back after. It is never ended."""
    with Game('some-pieces', size=48, mappings=600, buffers=40, threads=12) as game:
        for way in 'out-linux', 'back 0':
            failed = number = 0
            while True:
                way == 'back 0' and game.do('out-linux')
                game.do(f'fail {number}')
                good, _, text = game.ask(way)
                came = int(game.do('fail -1')[1]) < 0
                failed += not good
                if way == 'out-linux':
                    expect(game.frozen() == good, f'{number}: {text}')
                    good and game.do('back 0')
                elif not good:
                    expect(game.frozen(), f'{number}: {text}')
                    game.do('back 0')
                expect(game.runs(), f'{way} {number}: it does not run: {text}')
                game.check()
                if not came:
                    expect(good, text)
                    break
                number += 1 if number < 700 else random.randint(3, 40)
            print(f'   {way}: {number} calls, {failed} of those tried make it fail')
            if way == 'out-linux':
                calls = number
        # Several in a row, once all of it is in the files: also what is to undo the first fails.
        counts = {}
        for many in 4, 9, 16:
            for number in range(max(0, calls - 420), calls, 5):
                game.do(f'fail {number} {many}')
                good, _, text = game.ask('out-linux')
                game.do('fail -1')
                # Without its group frozen it is still held.
                expect(not good or game.frozen() or game.state() in 'tT', f'{number}: {text}')
                good and game.do('back 0')
                expect(game.runs(), f'{number}, {many} in a row: it does not run: {text}')
                game.check()
                counts[good] = counts.get(good, 0) + 1
        print(f'   several in a row: {counts.get(True, 0)} times it is out all the same, {counts.get(False, 0)} it goes on')


@case
def helper_dies():
    """Whoever moves or holds the memory is killed at any moment: the game goes on with all of it,
    stands still with all of it, or is ended. It never runs without."""
    if card.is_strict() is False:
        return print('   SKIPPED: any program may trace any other here')
    counts = {}
    for number in range(base.TIMES):
        with Game(size=150, mappings=20000, buffers=200, threads=30) as game:
            game.check()
            out = game.out_and()['took']
            back, _ = game.do('back 0')
            game.check()
            way = 'back 0' if number % 2 else 'out-linux'
            number % 2 and game.out_and()
            game.mover.stdin.write(way + '\n')
            time.sleep(random.uniform(0, 1.2 * (back if number % 2 else out)))
            game.mover.kill()
            game.mover.wait()
            time.sleep(.5)
            expect(game.keeper_is_done(), 'its memory does not come back')
            if game.state() == 'gone':
                expect(game.empty(), 'something is left of it')
                what = 'ended'
            else:
                what = 'stood still with all of it' if game.frozen() else 'went on'
                (game.group / 'cgroup.freeze').write_text('0')
                game.check()
            counts[what] = counts.get(what, 0) + 1
    # With its graphics memory out nobody can bring it back.
    with Game(size=64, mappings=2000, buffers=100, threads=12) as game:
        game.out_and()
        game.mover.kill()
        game.mover.wait()
        expect(game.empty(), 'it stands still for ever')
    # With only the normal memory out, that comes back by itself.
    with Game('not-in-children', size=64, mappings=2000, buffers=100, threads=12) as game:
        game.check()
        game.out_and(('memory',))
        game.mover.kill()
        game.mover.wait()
        expect(game.keeper_is_done() and game.frozen() and game.state() != 'gone', 'it did not come back')
        (game.group / 'cgroup.freeze').write_text('0')
        game.check()
    print(f'   killed in the middle: {counts}')


@case
def nothing_grows():
    """40 moves leave no more descriptors, mappings or memory than 5."""
    with Game(size=64, mappings=4000, buffers=100, threads=30) as game:
        def look():
            mover = Path(f'/proc/{game.mover.pid}')
            return [len(list((mover / 'fd').iterdir())), len(list((mover / 'task').iterdir())),
                    len(list(Path(f'/proc/{game.pid}/fd').iterdir())), game.mappings(), game.on_card(), mb(game.anonymous())]
        seen = {}
        for number in range(1, 41):
            game.out_and()
            game.do('back 0')
            if number in (5, 40):
                time.sleep(1.5)
                game.check()
                seen[number] = look()
        expect(seen[5][:3] == seen[40][:3] and all(b - a < 9 for a, b in zip(seen[5][3:], seen[40][3:])), seen)
        print('   descriptors and threads of the mover, descriptors and mappings of the game, MB on the card, MB of its own:', seen)


def main():
    global FOLDER, CARD, SMALL, SIZE
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('cases', nargs='*', metavar='CASE')
    parser.add_argument('--mover', default=ROOT / 'target/debug/examples/vram_move', type=Path)
    parser.add_argument('--folder', type=Path, help='on a disk; /var/tmp without it')
    parser.add_argument('--small', type=Path, help='a folder on a disk with between 2.2 and 2.4 GB free')
    parser.add_argument('--size', type=int, default=SIZE, metavar='MB', help="of the game's normal memory, but for the small pieces")
    parser.add_argument('--times', type=int, default=20, help='for what can go either way')
    parser.add_argument('--card', action='store_true', help='with the real graphics card')
    parser.add_argument('--wait', type=float, default=0, metavar='MINUTES', help='with --card: in all, for games to end')
    parser.add_argument('--list', action='store_true')
    parser.add_argument('--inside', action='store_true', help=argparse.SUPPRESS)
    options = parser.parse_args()
    if options.list:
        return print(*(f'{name}: {(f.__doc__ or "").split(chr(10))[0]}' for name, f in CASES.items()), sep='\n')
    CARD = options.card
    is_container = Path('/.dockerenv').exists()
    if not CARD and not is_container:
        parser.error('without --card this is only for a container')
    if CARD and not options.inside and not is_container:
        env = {k: v for k, v in os.environ.items() if k not in ('DISPLAY', 'WAYLAND_DISPLAY')}
        return subprocess.run(
            ['systemd-run', '--user', '--scope', '--quiet', '--collect', '-p', 'Delegate=yes', '-p', 'CPUWeight=20',
             '-p', 'IOWeight=20', '--', sys.executable, __file__, *sys.argv[1:], '--inside'], env=env).returncode
    own = Path('/sys/fs/cgroup') / Path('/proc/self/cgroup').read_text().strip().split('::/', 1)[1]
    supervisor = own / 'supervisor'
    supervisor.mkdir(exist_ok=True)
    for pid in (own / 'cgroup.procs').read_text().split():
        (supervisor / 'cgroup.procs').write_text(pid)
    base.SCOPE, base.TIMES, base.MOVER = own, options.times, options.mover.resolve()
    SMALL, SIZE = options.small, options.size
    card.WAIT_UNTIL = time.monotonic() + options.wait * 60
    since = time.strftime('%Y-%m-%d %H:%M:%S')
    with tempfile.TemporaryDirectory(prefix='ferestre-linux-', dir=options.folder or '/var/tmp') as folder:
        FOLDER = base.FOLDER = Path(folder)
        flags = ['gcc', '-O2', '-Wall', '-Wextra', '-o']
        subprocess.run([*flags, FOLDER / 'linux_game', ROOT / 'tests/linux_game.c', '-pthread'], check=True)
        for name in 'libvulkan_radeon.so', 'amdvlk64.so', 'something.so':
            shutil.copy(FOLDER / 'linux_game', FOLDER / name)
        if not CARD:
            subprocess.run([*flags, FOLDER / 'vram_no_card.so', ROOT / 'tests/vram_no_card.c', '-shared', '-fPIC'], check=True)
        for name in options.cases or CASES:
            print(f'-- {name}', flush=True)
            began = time.monotonic()
            try:
                CASES[name]()
            except BaseException:
                print('   what the mover said last:', log()[-3000:], sep='\n')
                raise
            finally:
                errors = card.kernel_errors(since) if CARD else []
                if errors:
                    print('GRAPHICS ERRORS', *errors[:20], sep='\n')
            if errors:
                return 3
            print(f'   {time.monotonic() - began:.0f} s', flush=True)
    print('all as it should be')


if __name__ == '__main__':
    sys.exit(main())
