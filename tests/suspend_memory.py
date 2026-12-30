#!/usr/bin/env python3
"""Move the normal memory of a stand-in program to a file and back: `crates/ferestre-vram`.

    cargo build -p ferestre-vram --features faults --examples
    python3 tests/suspend_memory.py [CASE...] [--mover target/debug/examples/vram_move] [--folder DIR]

The program (`tests/memory_kinds.c`) has each kind of memory that a game can have,
and goes on changing it in many threads. It looks at every byte after each move. No
graphics card is used. Without a CASE all run; `--list` names them. Needs gcc, cgroup
v2, and a control group that can be divided: that of a login's systemd, or a container
with `--security-opt writable-cgroups=true --security-opt seccomp=unconfined`. About
2 GB on the disk that the folder is on, more with `speed`, which needs `--release`.
"""
import argparse
import contextlib
import ctypes
import mmap
import os
from pathlib import Path
import random
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
CASES = {}


def case(function):
    CASES[function.__name__.replace('_', '-')] = function
    return function


def expect(condition, what):
    if not condition:
        raise AssertionError(what)


class Game:
    """A program in a control group of its own, below the one that moves its memory."""
    count = 0

    def __init__(self, *command, size=64, threads=8, mode='', wrap=(), all_trace=False, below=None, to=None):
        Game.count += 1
        self.group = (below or SCOPE) / f'game-{Game.count}'
        self.to = to or FOLDER
        self.group.mkdir()
        self.out = FOLDER / f'{Game.count}.out'
        self.out.touch()
        self.checks = 0
        command = command or (FOLDER / 'memory_kinds', self.out, FOLDER, size, threads, *([mode] if mode else []))
        self.mover = self.start_mover(command, wrap)
        self.pid = int(self.mover.stdout.readline().split()[1])
        if all_trace:
            self.do('all-trace')
        self.wait_for('ready')

    def start_mover(self, command=(), wrap=()):
        with open(FOLDER / 'errors', 'a') as errors:
            return subprocess.Popen([*wrap, MOVER, self.group, self.to, *map(str, command)], stdin=subprocess.PIPE,
                                    stdout=subprocess.PIPE, stderr=errors, text=True, bufsize=1,
                                    env={**os.environ, 'XDG_RUNTIME_DIR': str(FOLDER)})

    def said(self):
        text = self.out.read_text()
        expect('BAD' not in text, text[-200:])
        return text

    def wait_for(self, text, limit=400):
        end = time.monotonic() + limit
        while text not in self.said():
            expect(time.monotonic() < end and self.state() != 'gone', f'no "{text}" ({self.state()}): {self.said()[-600:]}')
            time.sleep(.005)

    def check(self):
        """Have it look at every byte."""
        self.checks += 1
        os.kill(self.pid, signal.SIGUSR1)
        self.wait_for(f'ok {self.checks}\n')

    def ask(self, line):
        self.mover.stdin.write(line + '\n')
        text = self.mover.stdout.readline()
        expect(text, f'the mover has ended: {(FOLDER / "errors").read_text()[-900:]}')
        word, took, rest = (text.rstrip('\n') + '  ').split(' ', 2)
        return word == 'ok', float(took), rest.strip()

    def do(self, line):
        good, took, text = self.ask(line)
        expect(good, f'{line}: {text}')
        return took, text

    def go_out(self):
        took, text = self.do('out')
        found = re.search(r'gone=(\d+) written=(\d+)', text)
        gone, written = map(int, found.groups())
        self.text = text
        expect(gone, f'nothing went: {text}')
        return took, gone, written

    def number(self, name):
        return int((self.group / name).read_text())

    def anonymous(self):
        # `memory.stat` can be seconds behind.
        total = 0
        for pid in (self.group / 'cgroup.procs').read_text().split():
            text = Path(f'/proc/{pid}/smaps_rollup').read_text()
            total += int(re.search(r'^Anonymous:\s+(\d+)', text, re.M)[1]) << 10
        return total

    def frozen(self):
        return 'frozen 1' in (self.group / 'cgroup.events').read_text()

    def state(self):
        try:
            state = Path(f'/proc/{self.pid}/stat').read_text().rsplit(') ', 1)[1][0]
        except OSError:
            return 'gone'
        return 'gone' if state in 'ZX' else state

    def keeper_is_done(self, limit=30):
        """Whether what puts the memory back after its holder died has ended."""
        end = time.monotonic() + limit
        while subprocess.run(['pgrep', '-x', 'gk[0-9a-f]*'], stdout=subprocess.DEVNULL).returncode == 0:
            if time.monotonic() > end:
                return False
            time.sleep(.01)
        return True

    def runs(self, limit=5):
        """Now or in a moment: a thread that held it lets go of it only as it ends."""
        end = time.monotonic() + limit
        while self.frozen() or self.state() not in 'RSD':
            if time.monotonic() > end:
                return False
            time.sleep(.005)
        return True

    def empty(self, limit=10):
        end = time.monotonic() + limit
        while 'populated 1' in (self.group / 'cgroup.events').read_text():
            if time.monotonic() > end:
                return False
            time.sleep(.005)
        return True

    def __enter__(self):
        return self

    def __exit__(self, *_):
        (self.group / 'cgroup.kill').write_text('1')
        self.mover.stdin.close()
        self.mover.wait(20)
        expect(self.empty(), 'it does not end')
        self.group.rmdir()


def mb(size):
    return size >> 20


@case
def kinds():
    """Every kind of memory, twenty times, and what is left in memory."""
    with Game(size=256) as game:
        print('  ', game.said().splitlines()[0])
        game.check()
        for number in range(20):
            before = game.anonymous()
            out, gone, written = game.go_out()
            left = game.anonymous()
            expect(game.frozen() and game.state() in 'tT', f'it runs: {game.state()}')
            expect(left < 24 << 20, f'{mb(left)} of {mb(before)} MB are left: {game.text}')
            back, _ = game.do('back 0')
            expect(game.runs(), 'it does not run')
            game.check()
            if number in (0, 19):
                print(f'   {mb(before)} MB, {mb(gone)} went, {mb(written)} written, {mb(left)} left, back to '
                      f'{mb(game.anonymous())}; out {out:.2f} s, back {back:.2f} s')


@case
def many_threads():
    """300 threads, ten times."""
    with Game(threads=300) as game:
        for _ in range(10):
            out, gone, _ = game.go_out()
            back, _ = game.do('back 0')
            game.check()
        print(f'   {mb(gone)} MB: out {out:.2f} s, back {back:.2f} s')


@case
def what_stays():
    """What cannot go says why, and the program goes on with it."""
    for mode, why in ('io-uring', 'reading files into'), ('file-server', '/dev/fuse'), ('filter', 'seccomp'):
        if mode == 'file-server' and not Path('/dev/fuse').exists():
            print('   file-server: SKIPPED without /dev/fuse')
            continue
        with Game(mode=mode) as game:
            good, _, text = game.ask('out')
            expect(not good and why in text and game.runs(), f'{mode}: {good} {text}')
            game.check()
            print(f'   {mode}: {text}')
    # The area that is watched, and all that was there when that began, stays.
    with Game(mode='soft-dirty') as game:
        for _ in range(5):
            good, _, text = game.ask('out')
            good and game.do('back 0')
            game.check()
        print(f'   soft-dirty: {text}')


class Lent(Game):
    """One that has graphics buffers made of memfds. The test has the first of them too."""

    def __init__(self, apart=False):
        super().__init__(*(('unshare', '--mount') if apart else ()), FOLDER / 'memory_kinds',
                         FOLDER / f'{Game.count + 1}.out', FOLDER, 256, 8, 'buffers')
        folder = Path(f'/proc/{self.pid}/fd')
        number, = (int(it.name) for it in folder.iterdir() if os.readlink(it).startswith('/dmabuf:')
                   and 'size:\t4194304\n' in (folder.parent / 'fdinfo' / it.name).read_text())
        process = os.pidfd_open(self.pid)
        ours = ctypes.CDLL(None, use_errno=True).syscall(438, process, number, 0)   # pidfd_getfd
        expect(ours >= 0, os.strerror(ctypes.get_errno()))
        self.buffer = mmap.mmap(ours, 4 << 20)
        os.close(ours)
        os.close(process)
        self.had = self.buffer[4096:]

    def draw(self):
        """The number of the next check, which the program has to see in the buffer and in its file."""
        expect(self.buffer[4096:] == self.had, 'the buffer has changed')
        self.buffer[:4096] = (self.checks + 1).to_bytes(8, 'little') * 512

    def check(self):
        self.draw()
        super().check()

    def __exit__(self, *_):
        # Linux 6.1 breaks its own memory if a buffer is mapped for longer than its file is there.
        self.buffer.close()
        super().__exit__()


@case
def buffers():
    """`/dev/udmabuf` is open, with buffers made of memfds: the program's own memory goes, also what it
    changed in a private mapping of such a memfd, and the buffers stay the same for all who have them."""
    if not os.access('/dev/udmabuf', os.R_OK | os.W_OK):
        return print('   SKIPPED without /dev/udmabuf')
    for apart in False, True:
        if apart and os.getuid():
            print('   with other mounts, as in a sandbox: SKIPPED, needs root')
            continue
        with Lent(apart) as game:
            game.check()
            for _ in range(20):
                before = game.anonymous()
                _, gone, _ = game.go_out()
                left = game.anonymous()
                expect(left < 24 << 20, f'{mb(left)} of {mb(before)} MB are left: {game.text}')
                # As the desktop may, while the program is held.
                game.draw()
                game.do('back 0')
                game.check()
            # As a game that is a Linux program.
            game.do('out-linux')
            left = game.anonymous()
            expect(left < 24 << 20, f'{mb(left)} of {mb(before)} MB are left')
            game.draw()
            game.do('back 0')
            game.check()
            print(f'   {mb(before)} MB, {mb(gone)} went, {mb(left)} left{", with other mounts" if apart else ""}')
    scope = Path('/proc/sys/kernel/yama/ptrace_scope')
    if not scope.exists() or scope.read_text().strip() == '0':
        return
    with Lent() as game:
        game.go_out()
        game.mover.kill()
        expect(game.keeper_is_done(), 'its memory does not come back')
        game.draw()
        (game.group / 'cgroup.freeze').write_text('0')
        game.check()
        print('   and after whoever held it was killed')


@case
def every_failure():
    """Each call fails once. On the way out the program goes on as before or is out all
    the same, on the way back it stays held and comes back after."""
    with Game(size=48) as game:
        for way in 'out', 'back 0':
            failed = number = 0
            # The pieces are many and alike.
            steps = iter([*range(60), *range(60, 400, 7), *range(400, 100000, 97)])
            for number in steps:
                way == 'out' or game.go_out()
                game.do(f'fail {number}')
                good, _, text = game.ask(way)
                came = int(game.do('fail -1')[1]) < 0
                failed += not good
                if way == 'out':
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
            print(f'   {way}: {number} calls or more, {failed} of those tried make it fail')


@case
def helper_dies():
    """Whoever holds the memory is killed at any moment: the program goes on with all that it
    had, stands still with all of it, or is ended. It never runs without."""
    scope = Path('/proc/sys/kernel/yama/ptrace_scope')
    if not scope.exists() or scope.read_text().strip() == '0':
        return print('   SKIPPED: any program may trace any other here: see another-takes-over')
    counts = {'ended': 0, 'goes on': 0, 'all came back': 0}
    for number in range(TIMES):
        with Game(size=192, threads=4) as game:
            at_way_back = number % 2
            out = game.go_out()[0]
            back, _ = game.do('back 0')
            at_way_back and game.go_out()
            game.mover.stdin.write('back 0\n' if at_way_back else 'out\n')
            time.sleep(random.uniform(0, 1.2 * (back if at_way_back else out)))
            game.mover.kill()
            game.mover.wait()
            expect(game.keeper_is_done(), 'its memory does not come back')
            time.sleep(.1)
            game.said()
            if game.state() == 'gone':
                expect(game.empty(), 'something is left of it')
                counts['ended'] += 1
                continue
            stands = game.frozen()
            (game.group / 'cgroup.freeze').write_text('0')
            game.check()
            counts['all came back' if stands else 'goes on'] += 1
    # Where there is no room for it, that is waited for.
    with Game(size=192) as game:
        game.go_out()
        (game.group / 'memory.max').write_text(str(100 << 20))
        game.mover.kill()
        game.mover.wait()
        expect(not game.keeper_is_done(4) and game.frozen(), 'it did not wait for room')
        (game.group / 'memory.max').write_text('max')
        expect(game.keeper_is_done() and game.frozen(), 'it did not come back')
        (game.group / 'cgroup.freeze').write_text('0')
        game.check()
    # It may be woken just then, with signals waiting for it, which it may handle on a stack
    # of their own. Somebody who is impatient wakes it again and again.
    for number in range(TIMES * 2):
        with Game(size=192, mode='signal-stack' if number % 4 > 1 else '') as game:
            game.go_out()
            game.mover.kill()
            number % 2 and time.sleep(random.uniform(0, .3))
            (game.group / 'cgroup.freeze').write_text('0')
            while number % 4 == 3 and not game.keeper_is_done(0):
                time.sleep(.02)
                (game.group / 'cgroup.freeze').write_text('0')
            expect(game.keeper_is_done(), 'it did not come back')
            game.check()
    print(f'   {counts}')


@case
def another_takes_over():
    """The same where any program may trace any other: another one brings all of it back."""
    counts = {'took over': 0, 'went on': 0, 'ended': 0}
    for number in range(TIMES):
        with Game(size=192, threads=4, wrap=('unshare', '--user', '--map-current-user'), all_trace=True) as game:
            at_way_back = number % 2
            out = game.go_out()[0]
            back, _ = game.do('back 0')
            at_way_back and game.go_out()
            game.mover.stdin.write('back 0\n' if at_way_back else 'out\n')
            time.sleep(random.uniform(0, 1.2 * (back if at_way_back else out)))
            game.mover.kill()
            game.mover.wait()
            time.sleep(.1)
            game.mover = game.start_mover()
            game.do('all-trace')
            text = game.do('adopt')[1]
            if text != 'held' and game.state() == 'gone':
                # It died in the moment in which the program gives its memory back.
                expect(game.empty(), 'something is left of it')
                counts['ended'] += 1
                continue
            if text == 'held':
                game.do('back 0')
                counts['took over'] += 1
            else:
                expect(not game.frozen() and game.state() != 'T', f'{text}: {game.state()}')
                counts['went on'] += 1
            expect(game.runs(), f'it does not run: {game.state()}')
            game.check()
    print(f'   {counts}')


@case
def no_leak():
    """200 moves leave nothing behind."""
    with Game(size=64) as game:
        def look():
            mover = Path(f'/proc/{game.mover.pid}')
            status = (mover / 'status').read_text()
            rss = int(re.search(r'VmRSS:\s+(\d+)', status)[1])
            maps = len(Path(f'/proc/{game.pid}/maps').read_text().splitlines())
            disk = os.statvfs(FOLDER)
            return (len(list((mover / 'fd').iterdir())), len(list((mover / 'task').iterdir())), maps, rss,
                    mb(game.anonymous()), mb(disk.f_bavail * disk.f_frsize))
        for number in range(200):
            game.go_out()
            game.do('back 0')
            if number == 19:
                early = look()
        game.check()
        late = look()
        print('   after 20 and 200: descriptors, threads, mappings, KB of the mover, MB of the program, MB free\n  ',
              early, late)
        # Its threads' stacks come and go with it, and may join others.
        expect(late[:2] == early[:2] and late[2] < early[2] + 20 and late[3] < early[3] + 4096
               and late[4] < early[4] + 32, 'it grows')


@case
def room_in_the_group():
    """Where its control group has no room for it, the program stays held, and comes back later."""
    with Game(size=256) as game:
        game.go_out()
        (game.group / 'memory.max').write_text(str(200 << 20))
        good, _, text = game.ask('back 0')
        expect(not good and 'free memory' in text and game.frozen(), text)
        print(f'   {text}')
        (game.group / 'memory.max').write_text('max')
        game.do('back 0')
        game.check()


    # A page can bring a huge one with it.
    with Game(size=64, mode='huge') as game:
        _, gone, written = game.go_out()
        if gone < written + (300 << 20):
            return print('   huge pages: SKIPPED, this system gives none')
        limit = game.number('memory.current') + written + (300 << 20)
        (game.group / 'memory.max').write_text(str(limit))
        good, _, text = game.ask('back 0')
        expect(not good and 'free memory' in text and game.frozen(), f'huge pages do not count: {good} {text}')
        print(f'   {mb(gone)} MB went and {mb(written)} were written: {text}')
        (game.group / 'memory.max').write_text('max')
        game.do('back 0')
        game.check()


class Shared:
    """A control group for several games, with a limit for all of them."""

    def __enter__(self):
        self.group = SCOPE / 'shared'
        self.group.mkdir()
        (self.group / 'cgroup.subtree_control').write_text('+memory')
        # Whoever runs out of it cannot be swapped instead.
        (self.group / 'memory.swap.max').write_text('0')
        return self

    def leave_free(self, size):
        current = int((self.group / 'memory.current').read_text())
        (self.group / 'memory.max').write_text(str(current + size))

    def ended(self):
        """How many programs the system has ended to get memory."""
        return int(re.search(r'^oom_kill (\d+)', (self.group / 'memory.events').read_text(), re.M)[1])

    def __exit__(self, *_):
        (self.group / 'cgroup.kill').write_text('1')
        end = time.monotonic() + 20
        while 'populated 1' in (self.group / 'cgroup.events').read_text() and time.monotonic() < end:
            time.sleep(.01)
        for group in self.group.glob('game-*'):
            group.rmdir()
        self.group.rmdir()


@case
def one_after_the_other():
    """All launches are killed at once, and there is room for one game only: the others wait
    until that one has ended, and none is lost."""
    scope = Path('/proc/sys/kernel/yama/ptrace_scope')
    if not scope.exists() or scope.read_text().strip() == '0':
        return print('   SKIPPED: any program may trace any other here: see another-takes-over')
    with Shared() as shared:
        games = [Game(size=600, below=shared.group) for _ in range(3)]
        moved = [game.go_out() for game in games]
        written = [it[2] for it in moved]
        # With huge pages, what was empty takes room too.
        pages = Path('/sys/kernel/mm/transparent_hugepage/enabled')
        comes = moved[0][1 if pages.exists() and '[always]' in pages.read_text() else 2]
        shared.leave_free(comes * 3 // 2 + (280 << 20))
        for game in games:
            game.mover.kill()
        for left in 2, 1, 0:
            end = time.monotonic() + 60
            while not (back := [game for game in games if game.anonymous() > written[0]]) and time.monotonic() < end:
                time.sleep(.05)
            time.sleep(3)
            back = [game for game in games if game.anonymous() > written[0] // 2]
            expect(shared.ended() == 0 and len(back) == 1 and all(game.frozen() for game in games),
                   f'{shared.ended()} ended, {len(back)} came back')
            game, = back
            (game.group / 'cgroup.freeze').write_text('0')
            game.check()
            (game.group / 'cgroup.kill').write_text('1')
            expect(game.empty(), 'it does not end')
            game.mover.wait()
            games.remove(game)
        print(f'   3 of {mb(written[0])} MB, one after the other')


@case
def another_program_takes_the_room():
    """What was free is taken as the game comes back: it stays held, and nothing is ended."""
    takes = 'import sys; print(flush=True); input(); had = b"x" * (450 << 20); print(flush=True); input()'
    with Shared() as shared:
        with Game(size=2000, below=shared.group) as game:
            _, _, written = game.go_out()
            group = shared.group / 'game-other'
            group.mkdir()
            other = subprocess.Popen(
                [sys.executable, '-c', takes], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                preexec_fn=lambda: (group / 'cgroup.procs').write_text('0'))
            other.stdout.readline()
            shared.leave_free(written + (340 << 20))
            before = game.number('memory.current')
            game.mover.stdin.write('back 0\n')
            end = time.monotonic() + 20
            while game.number('memory.current') < before + (100 << 20) and time.monotonic() < end:
                time.sleep(.001)
            other.stdin.write('\n')
            other.stdin.flush()
            other.stdout.readline()
            answer = game.mover.stdout.readline()
            expect(shared.ended() == 0, f'{shared.ended()} ended: {answer}')
            expect('running out' in answer and game.frozen(), answer)
            print(f'   {mb(game.anonymous())} of {mb(written)} MB were back: {answer.strip()}')
            other.kill()
            other.wait()
            game.do('back 5')
            game.check()


@case
def shortened_file():
    """A file that the program has mapped as a copy is cut while it is suspended. The system
    takes what it had there from a program that runs, too."""
    for dies in False, True:
        with Game(mode='named-file') as game:
            game.go_out()
            os.truncate(FOLDER / 'a named file', 4096)
            if dies:
                game.mover.kill()
                expect(game.keeper_is_done(), 'it does not come back')
                (game.group / 'cgroup.freeze').write_text('0')
            else:
                game.do('back 0')
            game.check()


@case
def damaged_file():
    """What is not as it was written never gets into the program."""
    def flip():
        folder = Path(f'/proc/{game.mover.pid}/fd')
        name, = (it for it in folder.iterdir() if f'{FOLDER}/#' in os.readlink(it))
        with open(name, 'r+b', buffering=0) as file:
            had = os.pread(file.fileno(), 1, 100)[0]
            os.pwrite(file.fileno(), bytes([had ^ 1]), 100)
    with Game() as game:
        game.go_out()
        flip()
        good, _, text = game.ask('back 0')
        expect(not good and 'damaged' in text and game.frozen(), text)
        flip()
        game.do('back 0')
        game.check()
        game.go_out()
        flip()
        game.mover.kill()
        expect(game.empty(60), 'nobody can bring it back, and it was not ended')


@case
def drive_fails():
    """The drive gives errors or does not answer, at any moment. Only as root, with dmsetup."""
    if os.getuid() or not shutil.which('dmsetup') or not Path('/dev/mapper/control').exists():
        return print('   SKIPPED: needs root and dmsetup')

    def run(command):
        return subprocess.run(command, shell=True, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    image, to, name = FOLDER / 'drive', FOLDER / 'mounted', f'memory-test-{os.getpid()}'
    dm = 'dmsetup --noudevsync'
    to.mkdir()
    run(f'truncate -s 4G {image}')
    loop = run(f'losetup -f --show --direct-io=on {image}')
    size = run(f'blockdev --getsz {loop}')

    def becomes(kind):
        where = f'linear {loop} 0' if kind == 'linear' else kind
        run(f'dmsetup suspend --noflush --nolockfs {name}; {dm} reload {name} --table "0 {size} {where}"; {dm} resume {name}')

    def fresh():
        # With a journal, ext4 gives errors for good after one of its own, until it is mounted
        # again. Nobody can bring the program back then: it stays held.
        run(f'umount {to} 2>/dev/null; mkfs.ext4 -q -F -O ^has_journal /dev/mapper/{name} && '
            f'mount -o noinit_itable /dev/mapper/{name} {to}')
    run(f'{dm} create {name} --table "0 {size} linear {loop} 0"; dmsetup mknodes')
    try:
        fresh()
        with Game(size=512, to=to) as game:
            game.go_out()
            becomes('error')
            good, _, text = game.ask('back 2')
            expect(not good and game.frozen(), text)
            becomes('linear')
            game.do('back 2')
            game.check()
            print(f'   errors on the way back: {text}')
        fresh()
        with Game(size=512, to=to) as game:
            game.go_out()
            becomes('error')
            game.mover.kill()
            time.sleep(12)
            expect(game.state() != 'gone', 'it was ended')
            expect(game.frozen(), 'it was let go')
            becomes('linear')
            expect(game.keeper_is_done(60), 'it does not come back')
            (game.group / 'cgroup.freeze').write_text('0')
            game.check()
            print('   errors for 12 s after its holder died: all of it is back')
        fresh()
        with Game(size=1024, to=to) as game:
            game.mover.stdin.write('out\n')
            time.sleep(.3)
            run(f'dmsetup suspend --noflush --nolockfs {name}')
            began = time.monotonic()
            answer = game.mover.stdout.readline()
            waited = time.monotonic() - began
            run(f'{dm} resume {name}')
            expect(answer.startswith('no') and 'does not answer' in answer and waited < 60, f'{waited:.0f} s: {answer}')
            expect(game.runs(), 'it does not run')
            game.check()
            print(f'   it does not answer: the program goes on after {waited:.1f} s')
            game.go_out()
            game.do('back 5')
            game.check()
    finally:
        run(f'umount {to}; {dm} remove {name}; losetup -d {loop}; true')


@case
def swapped():
    """What the system had swapped goes to the file too if it is in compressed memory, and
    stays there if it is on a disk. Skipped without free swap."""
    with Game(size=768) as game:
        game.check()
        try:
            (game.group / 'memory.reclaim').write_text('400M')
        except OSError as error:
            print(f'   not all of it could be swapped: {error}')
        had = game.number('memory.swap.current')
        if had < 100 << 20:
            return print(f'   SKIPPED: only {mb(had)} MB went to the swap')
        for _ in range(3):
            _, gone, _ = game.go_out()
            swap = game.number('memory.swap.current')
            game.do('back 0')
            game.check()
            print(f'   {mb(had)} MB in the swap, {mb(gone)} went, {mb(swap)} still in the swap')
            # What is on a disk, and has anything in it. A drive that is not used says nothing.
            lines = [line.split() for line in Path('/proc/swaps').read_text().splitlines()[1:]]
            if not any(int(used) for name, _, _, used, _ in lines if '/zram' not in name):
                expect(swap < max(had // 4, 20 << 20), 'what is in compressed memory stays')
            had = game.number('memory.swap.current')


@case
def speed():
    """How long 1, 4 and 8 GB take, and what is left of them in memory."""
    for size in SIZES:
        with Game(size=size * 1536, threads=8) as game:   # a third of it is never touched
            game.check()
            game.do('patient')
            for _ in range(2):
                before, had = game.number('memory.current'), game.number('memory.swap.current')
                out, gone, written = game.go_out()
                left, swap = game.number('memory.current'), game.number('memory.swap.current')
                back, _ = game.do('back 0')
                game.check()
                print(f'   {size} GB: memory.current {mb(before)} -> {mb(left)} MB, swap {mb(had)} -> {mb(swap)} MB, '
                      f'gone {mb(gone)}, written {mb(written)}; out {out:.2f} s ({written / out / 1e9:.2f} GB/s), '
                      f'back {back:.2f} s ({written / back / 1e9:.2f} GB/s)', flush=True)


class Windows(Game):
    """A Windows program in Wine, with Wine's server and all in the group."""

    def __init__(self, bits, *arguments, arch=None):
        self.own = FOLDER / f'windows-{Game.count + 1}'
        prefix = self.own / 'prefix'
        prefix.mkdir(parents=True)
        self.says = self.own / 'says'
        self.says.touch()
        env = [f'WINEPREFIX={prefix}', f'LD_LIBRARY_PATH={WINE}/lib/x86_64-linux-gnu:{WINE}/lib/i386-linux-gnu', 'WINEDEBUG=-all',
               f'WINEDLLPATH={WINE}/lib/vkd3d:{WINE}/lib/wine', f'PATH={WINE}/bin:{os.environ["PATH"]}',
               'WINEDLLOVERRIDES=winemenubuilder.exe=d;mscoree=;mshtml=', 'DXVK_LOG_LEVEL=none', 'WINEFSYNC=1', *([f'WINEARCH={arch}'] if arch else [])]
        subprocess.run(['env', *env, 'wine', 'wineboot', '-i'], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(['env', *env, 'wineserver', '-w'], check=True)
        if 'd3d11' in arguments:
            for name in 'd3d11.dll', 'dxgi.dll':
                (prefix / 'drive_c/windows/system32' / name).unlink()
                shutil.copy(WINE / 'lib/wine/dxvk/x86_64-windows' / name, prefix / 'drive_c/windows/system32')
            env[5] += ';d3d11,dxgi=n'
        super().__init__('/usr/bin/env', *env, 'wine', FOLDER / f'kinds{bits}.exe', f'Z:{self.says}', *arguments)

    def said(self):
        text = self.says.read_text()
        expect('BAD' not in text, text[-300:])
        return text

    def check(self):
        """All of it has been looked at since."""
        last = self.said().rsplit('pass ', 1)
        number = int(last[1].split()[0]) if len(last) > 1 else 0
        self.wait_for(f'pass {number + 2}\n', 300)


@contextlib.contextmanager
def display():
    """Without one, a second Windows process does not get through its start."""
    x11 = subprocess.Popen(['Xvfb', ':97'], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    os.environ['DISPLAY'] = ':97'
    try:
        time.sleep(3)
        yield
    finally:
        del os.environ['DISPLAY']
        x11.terminate()
        x11.wait()


def moves_windows(bits, *arguments, arch=None):
    with display(), Windows(bits, *arguments, arch=arch) as game:
        game.check()
        for number in range(TIMES):
            before, group = game.anonymous(), game.number('memory.current')
            out, gone, written = game.go_out()
            left, shared = game.anonymous(), game.number('memory.current')
            back, _ = game.do('back 0')
            game.check()
            if number in (0, TIMES - 1):
                print(f'   {number + 1}: {mb(before)} MB of its own, {mb(gone)} went, {mb(written)} written, {mb(left)} left; '
                      f'memory.current {mb(group)} -> {mb(shared)}; out {out:.2f} s, back {back:.2f} s {game.text}', flush=True)


@case
def windows_64():
    """A 64-bit Windows program with threads and a section that it shares with another."""
    moves_windows(64, 512, 16)


@case
def windows_32():
    """The same with 32-bit code: in a 64-bit Wine it goes, in a 32-bit one it stays."""
    moves_windows(32, 512, 16, arch='wow64')
    with display(), Windows(32, 128, 4) as game:
        good, _, text = game.ask('out')
        expect(not good and '32-bit program' in text and game.runs(), text)
        game.check()


@case
def windows_d3d11():
    """One that draws with Direct3D 11, through Vulkan without a graphics card."""
    moves_windows(64, 128, 4, 'd3d11')


def main():
    global WINE, SCOPE, FOLDER, MOVER, TIMES, SIZES
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('cases', nargs='*', metavar='CASE')
    parser.add_argument('--mover', default=ROOT / 'target/debug/examples/vram_move', type=Path)
    parser.add_argument('--folder', type=Path, help='on a disk; /var/tmp without it')
    parser.add_argument('--times', type=int, default=20, help='for what can go either way')
    parser.add_argument('--sizes', type=int, nargs='+', default=[1], help='GB, for speed')
    parser.add_argument('--wine', type=Path, metavar='FILES', help='the `files` folder of a runtime, for the windows cases, '
                        'which need mingw-w64')
    parser.add_argument('--list', action='store_true')
    parser.add_argument('--inside', action='store_true', help=argparse.SUPPRESS)
    options = parser.parse_args()
    if options.list:
        return print(*(f'{name}: {(f.__doc__ or "").split(chr(10))[0]}' for name, f in CASES.items()), sep='\n')
    own = Path('/sys/fs/cgroup') / Path('/proc/self/cgroup').read_text().strip().split('::/', 1)[1]
    if not options.inside and not Path('/.dockerenv').exists():
        return subprocess.run(
            ['systemd-run', '--user', '--scope', '--quiet', '--collect', '-p', 'Delegate=yes', '-p', 'CPUWeight=20',
             '-p', 'IOWeight=20', '--', sys.executable, __file__, *sys.argv[1:], '--inside']).returncode
    # A group with programs in it cannot be divided.
    supervisor = own / 'supervisor'
    supervisor.mkdir(exist_ok=True)
    for pid in (own / 'cgroup.procs').read_text().split():
        (supervisor / 'cgroup.procs').write_text(pid)
    (own / 'cgroup.subtree_control').write_text('+memory')
    SCOPE, TIMES, SIZES = own, options.times, options.sizes
    MOVER = options.mover.resolve()
    with tempfile.TemporaryDirectory(prefix='ferestre-memory-', dir=options.folder or '/var/tmp') as folder:
        FOLDER = Path(folder)
        subprocess.run(['gcc', '-O2', '-Wall', '-Wextra', '-o', FOLDER / 'memory_kinds', ROOT / 'tests/memory_kinds.c',
                        '-pthread'], check=True)
        WINE = options.wine and options.wine.resolve()
        for bits, kind in ((64, 'x86_64'), (32, 'i686')) if WINE else ():
            subprocess.run([f'{kind}-w64-mingw32-gcc', '-O2', '-o', FOLDER / f'kinds{bits}.exe', ROOT / 'tests/memory_kinds_win.c',
                            '-ld3d11'], check=True)
        for name in options.cases or [name for name in CASES if name != 'speed' and (WINE or 'windows' not in name)]:
            print(f'-- {name}', flush=True)
            began = time.monotonic()
            CASES[name]()
            print(f'   {time.monotonic() - began:.0f} s', flush=True)
    print('all as it should be')


if __name__ == '__main__':
    sys.exit(main())
