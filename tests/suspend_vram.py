#!/usr/bin/env python3
"""Move the graphics memory of stand-in programs out and back: `crates/ferestre-vram`.

    cargo build -p ferestre-vram --features faults --examples
    python3 tests/suspend_vram.py [CASE...] [--mover target/debug/examples/vram_move] [--keep DIR]

It uses the real graphics card, though not the desktop: the programs have no
window. A mistake here can hang the card, and with it the desktop. So it starts
nothing while a game runs or is suspended on this computer, looks again before
each program, and ends at the first graphics error in the kernel's log.

Without a CASE all run. `--list` names them. Needs an AMD card (RX 5000 or
newer), Linux 6.18, a systemd login with cgroup v2, gcc, and libdrm's headers of
Linux 6.18; for `opengl` EGL and OpenGL, for `vulkan` and `video` ffmpeg with
Vulkan and VA-API, for `other-kernels` all of that. About 1 GB on the disk that the temporary folder is on, and
as much graphics memory; `full` takes nearly all of that for a few seconds.
"""
import argparse
import ctypes
import os
from pathlib import Path
import random
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
GROUPS = Path('/sys/fs/cgroup')
CASES = {}
# How often one is tried that can go either way.
TIMES = 12
# The kernel's numbers of two calls that Linux has had since 6.18.
LIST_HANDLES, GEM_OP = 0xc0106459, 0xc0186450


def games():
    """What runs or is suspended here that a mistake of ours could end."""
    found = [str(p) for p in (GROUPS / 'user.slice').rglob('ferestre-game-*')]
    for entry in Path('/proc').glob('[0-9]*'):
        try:
            program = (entry / 'cmdline').read_bytes().split(b'\0')[0].strip().lower()
        except OSError:
            continue
        if program.endswith(b'.exe'):
            found.append(f'{entry.name} {program.decode(errors="replace")}')
    return found


def nobody_plays():
    """Go on only if there is no game, or once there is none, for up to `--wait`."""
    quiet = 0
    while quiet < 2:
        busy = games()
        quiet = 0 if busy else quiet + 1
        if busy and time.monotonic() > WAIT_UNTIL:
            print('a game runs or is suspended here, so nothing more is started:', busy[0])
            sys.exit(75)
        if quiet < 2:
            time.sleep(20 if busy else 1)


def kernel_errors(since):
    log = subprocess.run(['journalctl', '-k', '--since', since, '--no-pager', '-o', 'cat'],
                         capture_output=True, text=True).stdout
    return [line for line in log.splitlines()
            if re.search(r'amdgpu|drm|BUG:|WARNING|Oops|hung task', line)
            # Monitors, a line that programs cause which do nothing special, and one for each address
            # that a copy asked for and that a sparse area of the game has.
            and not re.search(r'link_training|enabling link|DM_MST|Downstream port|dp_link_enc|is non-zero when fini|bo \S+ va 0x\S+ conflict with', line)]


def case(function):
    CASES[function.__name__.replace('_', '-')] = function
    return function


def expect(condition, what):
    if not condition:
        raise AssertionError(what)


class Game:
    """A program in a control group of its own, below the one that moves its memory."""
    count = 0

    def __init__(self, *command, without=None, wrap=(), ready=True, **env):
        nobody_plays()
        Game.count += 1
        self.group = SCOPE / f'game-{Game.count}'
        self.group.mkdir()
        self.name = ' '.join(Path(c).name for c in command[:3])
        self.out = FOLDER / f'{Game.count}.out'
        self.command = command
        self.mover = self.start_mover(command, without, env, wrap)
        self.pid = int(self.mover.stdout.readline().split()[1])
        if ready:
            self.wait_for('ready')

    def start_mover(self, command=(), without=None, env=None, wrap=()):
        def refuse():
            without and refuse_ioctl(without)
        with open(self.out, 'a') as out:
            return subprocess.Popen(
                [*wrap, MOVER, self.group, FOLDER, *command], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=out, text=True, bufsize=1, preexec_fn=refuse,
                env={**os.environ, 'OUT': str(self.out), **{k: str(v) for k, v in (env or {}).items()}})

    def wait_for(self, text, limit=60):
        end = time.monotonic() + limit
        while text not in self.out.read_text():
            expect(time.monotonic() < end and self.state() != 'gone', f'{self.name}: no "{text}": {self.tail()}')
            time.sleep(.02)

    def tail(self):
        return self.out.read_text()[-600:]

    def tell(self, line):
        self.mover.stdin.write(line + '\n')

    def ask(self, line):
        self.tell(line)
        return self.answer()

    def answer(self):
        text = self.mover.stdout.readline()
        expect(text, f'{self.name}: the mover has ended: {self.tail()}')
        word, took, rest = (text.rstrip('\n') + '  ').split(' ', 2)
        return word == 'ok', float(took), rest.strip()

    def do(self, line):
        good, took, text = self.ask(line)
        expect(good, f'{self.name}: {line}: {text}')
        return took, text

    def refused(self, line, reason):
        good, took, text = self.ask(line)
        expect(not good and re.search(reason, text), f'{self.name}: {line}: {good} {text}')
        return took

    def frozen(self):
        return 'frozen 1' in (self.group / 'cgroup.events').read_text()

    def pids(self):
        return [int(pid) for pid in (self.group / 'cgroup.procs').read_text().split()]

    def state(self, pid=None):
        try:
            state = Path(f'/proc/{pid or self.pid}/stat').read_text().rsplit(') ', 1)[1][0]
        except OSError:
            return 'gone'
        return 'gone' if state in 'ZX' else state

    def runs(self):
        return not self.frozen() and self.state() in 'RSD'

    def held(self, *kinds):
        """MB of graphics memory, without what is shared, as the kernel counts them."""
        clients = {}
        for pid in self.pids():
            for info in Path(f'/proc/{pid}/fdinfo').iterdir():
                try:
                    text = info.read_text()
                except OSError:
                    continue
                if 'drm-driver:\tamdgpu' in text:
                    number = {k: int(v) for k, v in re.findall(r'drm-(\S+):\s+(\d+)', text)}
                    clients[number['client-id']] = sum(
                        number[f'resident-{kind}'] - number[f'shared-{kind}'] for kind in kinds or ('vram', 'gtt')) >> 10
        return sum(clients.values())

    def out_and_back(self, hold=.3):
        took, text = self.do('out')
        moved = {k: int(v) for k, v in re.findall(r'(\w+): (\d+)', text)}
        expect(self.frozen() and self.held() < 3, f'{self.name}: {self.held()} MB are left: {text}')
        time.sleep(hold)
        back, _ = self.do('back 0')
        expect(self.runs(), f'{self.name}: it does not run')
        return took, back, moved

    def finish(self):
        """End it, and have it say that it found everything as it should be."""
        if self.state() != 'gone':
            os.kill(self.pid, signal.SIGTERM)
        self.wait_ok()

    def wait_ok(self, limit=120):
        end = time.monotonic() + limit
        while self.state() != 'gone' and time.monotonic() < end:
            time.sleep(.02)
        expect(self.out.read_text().endswith('ok\n'), f'{self.name}: {self.tail()}')

    def end(self):
        (self.group / 'cgroup.kill').write_text('1')
        self.mover.stdin.close()
        self.mover.wait(20)
        while 'populated 1' in (self.group / 'cgroup.events').read_text():
            time.sleep(.01)
        self.group.rmdir()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.end()


def refuse_ioctl(request):
    """Have the kernel say to this process that it does not know one ioctl."""
    def step(code, yes, no, value):
        return struct.pack('HBBI', code, yes, no, value)
    allow, errno_inval = 0x7fff0000, 0x00050000 | 22
    program = b''.join([
        step(0x20, 0, 0, 0), step(0x15, 0, 3, 16),           # is it ioctl
        step(0x20, 0, 0, 24), step(0x15, 0, 1, request),     # with this request
        step(0x06, 0, 0, errno_inval), step(0x06, 0, 0, allow)])
    code = ctypes.create_string_buffer(program, len(program))
    filter_ = struct.pack('HxxxxxxP', len(program) // 8, ctypes.addressof(code))
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(38, 1, 0, 0, 0) or libc.prctl(22, 2, filter_, 0, 0):
        raise OSError(ctypes.get_errno(), 'seccomp')


def build(name, *libraries):
    if not (FOLDER / name).exists():
        subprocess.run(['gcc', '-O2', '-o', FOLDER / name, ROOT / f'tests/{name}.c', *libraries], check=True)


def standin(mode, *args, **kwargs):
    # Its output is the mover's error output, which nothing else uses.
    return Game('/bin/sh', '-c', f'exec "$0" "$@" >>"$OUT" 2>&1', FOLDER / 'vram_buffers', mode,
                *map(str, args), **kwargs)


@case
def moves():
    """Every kind of program that can be moved, five times each."""
    for mode in ('plain', 'processes', 'fork', 'compat', 'exported'):
        with standin(mode) as game:
            runs = [game.out_and_back() for _ in range(5)]
            game.finish()
            moved = runs[0][2]
            expect(len({str(run[2]) for run in runs}) == 1, f'{mode}: not the same each time: {runs}')
            expect((moved['stay'] > 0) == (mode == 'exported'), f'{mode}: {moved}')
            print(f'   {mode}: {moved["bytes"] >> 20} MB, {moved["buffers"]} buffers, out {max(r[0] for r in runs):.2f} s, '
                  f'back {max(r[1] for r in runs):.2f} s, stay {moved["stay"] >> 10} KB')


@case
def many_mappings():
    """A program with 5,000 buffers mapped, as a big game has: they are changed in one go."""
    with standin('plain', BUFFERS=5000) as game:
        for _ in range(3):
            took, back, moved = game.out_and_back()
            expect(moved['buffers'] > 5000 and len(game.pids()) == 1, moved)
            print(f'   {moved["bytes"] >> 20} MB, {moved["buffers"]} buffers: out {took:.2f} s, back {back:.2f} s')
        game.finish()


@case
def refusals():
    """What cannot be moved says why, and goes on."""
    for mode, args, reason in (
            ('leftover', [], 'graphics memory of another'),
            ('outside', [], 'another program uses'),
            ('doorbell', [], 'user queues'),
            ('asks', [], 'busy'),
            ('stuck', [8], 'does not stop')):
        with standin(mode, *args, OUTSIDE=SCOPE / 'supervisor/cgroup.procs') as game:
            took = game.refused('out', reason)
            expect(game.runs(), f'{mode}: it does not run')
            time.sleep(.2)
            if mode == 'outside':
                os.kill(game.pid, signal.SIGKILL)   # its child ends with it
            else:
                game.finish()
            print(f'   {mode}: refused in {took:.2f} s')
    for call, reason in ((LIST_HANDLES, 'cannot list'), (GEM_OP, 'does not tell how')):
        with standin('plain', without=call) as game:
            game.refused('out', reason)
            game.finish()


@case
def children():
    """A program that starts others all the time, each of which ends within 4 ms."""
    with standin('children', BUFFERS=24) as game:
        moved = 0
        for _ in range(100):
            good, _, text = game.ask('out')
            expect(good or 'starting programs' in text, text)
            moved += good
            good and game.do('back 0')
        game.finish()
        expect(moved > 90, f'moved only {moved} of 100 times')


@case
def between_asking_and_mapping():
    """A thread that knows where to map a buffer and has not done so yet."""
    for mode in ('gap', 'again'):
        with standin(mode, 5) as game:
            # It is given a second to go on to the mapping.
            refused = 0
            for _ in range(6):
                good, _, text = game.ask('out')
                expect(good or 'busy' in text, text)
                refused += not good
                if good:
                    game.do('back 0')
            expect(refused > 2, f'only {refused} refused: the test does not force it')
            game.finish()
        with standin(mode, .3) as game:
            waits = [game.out_and_back(hold=0)[0] for _ in range(20)]
            game.finish()
            print(f'   {mode}: 20 moves waited for the thread, the longest took {max(waits):.2f} s')


@case
def every_failure():
    """Each call to the kernel fails once. Before the memory is let go the game
    goes on as before; on the way back it stays held, and comes back after."""
    with standin('plain', BUFFERS=24) as game:
        first = game.out_and_back()[2]
        many = 1000000
        for way, undo in (('out', None), ('back 0', 'out')):
            if undo:
                game.do(undo)
            failed = number = 0
            while True:
                game.do(f'fail {number}')
                good, _, text = game.ask(way)
                came = int(game.do('fail -1')[1]) < 0
                if not came:
                    expect(good, f'{way}: {text}')
                    break
                failed += not good
                if way == 'out':
                    expect(game.frozen() == good and game.runs() != good, f'{way} {number}: {text}')
                    good and game.do('back 0')
                else:
                    expect(game.frozen() != good, f'{way} {number}: {text}')
                    good or game.do('back 0')
                    expect(game.runs(), f'{way} {number}: it does not run')
                    game.do('out')
                number += 1
            print(f'   {way}: {number} calls, {failed} of them make it fail')
        game.ask('back 0')
        last = game.out_and_back()[2]
        expect(first == last, f'it is not the same as at first: {first} {last}')
        game.finish()


@case
def patience():
    """A way back that fails at first is tried again."""
    with standin('plain') as game:
        game.do('out')
        game.do('fail 900')   # while the buffers are made again
        took, _ = game.do('back 10')
        expect(1 < took < 5, f'it took {took} s')
        game.finish()


def is_strict():
    """Whether only an ancestor may trace a program here."""
    scope = Path('/proc/sys/kernel/yama/ptrace_scope')
    return scope.exists() and scope.read_text().strip() != '0'


# The mover and the game in a user namespace that is ours, and so open to us: a
# stand-in for a system where any program may trace any other.
OPEN = ('unshare', '--user', '--map-current-user')


def is_ended(game):
    """All of it, and whoever would have kept its memory."""
    end = time.monotonic() + 5
    while 'populated 1' in (game.group / 'cgroup.events').read_text():
        if time.monotonic() > end:
            return False
        time.sleep(.01)
    return not keepers()


def keepers():
    found = []
    for entry in Path('/proc').glob('[0-9]*'):
        try:
            if (entry / 'comm').read_text() == 'graphics-keeper\n' and SCOPE.name in (entry / 'cgroup').read_text():
                if (entry / 'stat').read_text().rsplit(') ', 1)[1][0] != 'Z':
                    found.append(int(entry.name))
        except OSError:
            pass
    return found


@case
def helper_dies():
    """The one that holds the memory is killed. The game is ended at once, or where the system
    lets another process take it over, that brings it back."""
    if is_strict():
        for _ in range(3):
            with standin('fork') as game:
                game.do('out')
                expect(len(keepers()) == 1, f'{keepers()} wait for our end')
                game.mover.kill()
                game.mover.wait()
                expect(is_ended(game), 'it stands still for ever')
        print('   while it held the memory: 3 of 3 were ended at once')
    for _ in range(3):
        with standin('fork', wrap=OPEN) as game:
            game.do('all-trace')
            game.do('out')
            game.mover.kill()
            game.mover.wait()
            expect(game.frozen(), 'it is not frozen')
            # Whoever thaws it, it does not run without its memory.
            (game.group / 'cgroup.freeze').write_text('0')
            time.sleep(.2)
            expect({game.state(pid) for pid in game.pids()} == {'T'}, 'it runs')
            (game.group / 'cgroup.freeze').write_text('1')
            game.mover = game.start_mover()
            game.do('all-trace')
            expect(game.do('adopt')[1] == 'held', 'nothing to take over')
            game.do('back 0')
            expect(game.runs(), 'it does not run')
            game.out_and_back()
            game.finish()
    print('   where another may take it over: 3 of 3 came back')


@case
def helper_dies_as_it_moves():
    """It is killed at any moment. The game goes on, or can be brought back, or is ended, or known to be lost."""
    for way, takes, strict, careless in (
            *((('out', .4, True, False), ('back 0', .12, True, False)) if is_strict() else ()),
            ('out', .4, False, False), ('back 0', .12, False, False), ('back 0', .12, False, True)):
        came = {}
        for number in range(TIMES):
            with drawing(300, wrap=() if strict else OPEN) as game:
                strict or game.do('all-trace')
                careless and game.do('careless')
                way == 'out' or game.do('out')
                game.tell(way)
                time.sleep(takes * (number + random.random()) / TIMES)
                game.mover.kill()
                game.mover.wait()
                time.sleep(.3)
                game.mover = game.start_mover()
                game.do('all-trace')
                if game.state() == 'gone':
                    what = 'ended'
                else:
                    what = game.do('adopt')[1]
                    what == 'held' and game.do('back 0')
                    if what == 'nothing' and game.frozen():
                        what = 'frozen with all it had'
                        (game.group / 'cgroup.freeze').write_text('0')
                    expect(what == 'shut' or draws(game), f'{way}: {what}, but it does not draw')
                came[what] = came.get(what, 0) + 1
            expect(not keepers(), 'its memory is still kept')
        print(f'   killed in "{way}"{", where another may take over" * (not strict)}{", careless" * careless}: {came}')
    expect(came.get('shut'), 'no address space was shut: the test does not force it')


@case
def game_dies():
    """A game that is ended while it is held is let go of."""
    with standin('plain') as game:
        game.do('out')
        os.kill(game.pid, signal.SIGKILL)
        end = time.monotonic() + 5
        while game.do('over')[1] != 'true' and time.monotonic() < end:
            time.sleep(.05)
        expect(game.do('over')[1] == 'true' and game.state() == 'gone', 'it is still held')
        game.refused('back 0', 'ended')


@case
def full():
    """The game comes back while something else has filled the card."""
    with standin('plain') as game:
        game.do('out')
        with standin('fill', 100) as other:
            took, _ = game.do('back 0')
            expect(game.runs(), 'it does not run')
            print(f'   with {other.held()} MB taken by another: back in {took:.2f} s')
            game.finish()
            other.finish()
    # What had to go to the computer's memory does not stay there.
    with standin('works', 1600) as game:
        time.sleep(.5)
        usual = game.held('vram')
        game.do('out')
        with standin('fill', 700) as other:
            game.do('back 0')
            time.sleep(3)
            full = game.held('vram')
            expect(full < usual * .7, f'{full} of {usual} MB are there: the card was not full')
            other.finish()
        end = time.monotonic() + 20
        while (now := game.held('vram')) < usual * .95:
            expect(time.monotonic() < end, f'only {now} of {usual} MB are on the card again')
            time.sleep(.1)
        print(f'   of {usual} MB {full} were on the full card, and all {time.monotonic() - end + 20:.1f} s after '
              'there was room')
        # Also if it is suspended in the middle of that.
        game.do('out')
        with standin('fill', 100) as other:
            game.do('back 0')
            other.finish()
        time.sleep(1.2)
        game.out_and_back()
        time.sleep(1)
        expect(game.held('vram') >= usual * .95, 'it is not all on the card')
        game.finish()


def open_in(pid):
    """What a process has open: its graphics devices, and MB of files without a name."""
    cards = size = 0
    for entry in Path(f'/proc/{pid}/fd').iterdir():
        try:
            name = os.readlink(entry)
            cards += name.startswith('/dev/dri/')
            size += entry.stat().st_blocks >> 11 if name.endswith('(deleted)') else 0
        except OSError:
            continue
    return cards, size


def buffers(pid, fd):
    """How many buffers a process has on graphics device `fd`, and their bytes."""
    libc = ctypes.CDLL(None, use_errno=True)
    process = os.pidfd_open(pid)
    ours = libc.syscall(438, process, fd, 0)    # pidfd_getfd
    os.close(process)
    expect(ours >= 0, f'the device of {pid} cannot be reached')
    try:
        room = 8192
        entries = ctypes.create_string_buffer(room * 40)
        ask = ctypes.create_string_buffer(struct.pack('QII', ctypes.addressof(entries), room, 0), 16)
        expect(libc.ioctl(ours, ctypes.c_ulong(LIST_HANDLES), ask) == 0, 'no list of buffers')
        count = struct.unpack('QII', ask.raw)[1]
        return count, sum(struct.unpack_from('Q', entries, i * 40 + 8)[0] for i in range(count))
    finally:
        os.close(ours)


def counts(game):
    """What the mover and the game have that could grow with each move."""
    def of(pid):
        proc = Path(f'/proc/{pid}')
        status = dict(re.findall(r'^(\w+):\s+(\S+)', (proc / 'status').read_text(), re.M))
        return dict(descriptors=len(list((proc / 'fd').iterdir())), threads=int(status['Threads']), blocked=status['SigBlk'],
                    mappings=len((proc / 'maps').read_text().splitlines()),
                    children=sum(len((task / 'children').read_text().split()) for task in (proc / 'task').iterdir()),
                    ), int(status['VmRSS'])
    cards = [(pid, int(fd.name)) for pid in game.pids() for fd in Path(f'/proc/{pid}/fd').iterdir()
             if os.readlink(fd).startswith('/dev/dri/')]
    seen = [of(pid) for pid in (game.mover.pid, *game.pids())]
    return dict(has=[has for has, _ in seen], buffers=[buffers(*card) for card in cards], keepers=len(keepers())), \
        [kib for _, kib in seen]


@case
def nothing_grows():
    """50 moves of three programs leave no more descriptors, mappings, threads, children, buffers or memory than 5."""
    for mode in ('plain', 'fork', 'exported'):
        with standin(mode, BUFFERS=60) as game:
            seen = {}
            for number in range(1, 51):
                game.do('out')
                game.do('back 0')
                if number in (5, 50):
                    time.sleep(1.5)     # until it has let go of the card
                    seen[number] = counts(game)
            game.finish()
        expect(seen[5][0] == seen[50][0], f'{mode}: {seen}')
        grown = [after - before for before, after in zip(seen[5][1], seen[50][1])]
        expect(max(grown) < 1024, f'{mode}: KB more memory: {grown}')
        mover = seen[50][0]['has'][0]
        print(f'   {mode}: the mover has {mover["descriptors"]} descriptors, {mover["mappings"]} mappings, {mover["threads"]} thread, '
              f'{mover["children"]} child; {seen[50][0]["buffers"][0]} buffers and bytes; KB from move 5 to 50: {seen[5][1]} to {seen[50][1]}')


@case
def full_for_good():
    """The card stays full after the game is back: its file goes at once, its device when it closes that."""
    with standin('works', 1600) as game:
        game.do('out')
        expect(open_in(game.mover.pid)[1] > 1500, 'there is no file')
        with standin('fill', 700) as other:
            game.do('back 0')
            time.sleep(.5)
            seen = open_in(game.mover.pid)
            expect(seen == (1, 0), f'of the device and of MB of the file are left: {seen}')
            time.sleep(3)
            expect(open_in(game.mover.pid) == (1, 0), 'it has let go of a device that the game has')
            os.kill(game.pid, signal.SIGUSR1)
            time.sleep(3)
            expect(open_in(game.mover.pid) == (0, 0), 'the device that the game has closed is still open')
            other.finish()
        game.finish()


def pictures(name, command, cycles=6, **env):
    """Compare what a program draws in a run with moves to one without."""
    results = []
    for moves in (0, cycles):
        with Game('/bin/sh', '-c', f'{command} && echo ok >>"$OUT"', FOLDER, **env) as game:
            took = [game.out_and_back() for _ in range(moves) if not time.sleep(.3)]
            expect(moves == 0 or game.state() != 'gone', f'{name}: too short for the test')
            game.wait_ok()
            lines = [line for line in game.out.read_text().splitlines() if re.match(r'(\d+,|\d+ )', line)]
            results.append(lines)
    expect(len(results[0]) > 100, f'{name}: only {len(results[0])} pictures')
    wrong = sum(a != b for a, b in zip(*results))
    expect(not wrong and len(results[0]) == len(results[1]), f'{name}: {wrong} pictures differ')
    print(f'   {name}: {len(results[0])} pictures the same, {took[0][2]["bytes"] >> 20} MB, '
          f'out {max(t[0] for t in took):.2f} s, back {max(t[1] for t in took):.2f} s')


def drawing(megabytes, **kwargs):
    build('vram_gl', '-lEGL', '-lGL', '-lm')
    return Game('/bin/sh', '-c', 'exec "$0/vram_gl" 10000000 "$1" >>"$OUT" 2>&1', FOLDER, str(megabytes), **kwargs)


def draws(game):
    before = game.out.stat().st_size
    end = time.monotonic() + 5
    while game.out.stat().st_size < before + 1000 and time.monotonic() < end:
        time.sleep(.02)
    return game.out.stat().st_size >= before + 1000


OPENGL = '"$0/vram_gl" 4000 >>"$OUT" 2>&1'
FFMPEG = 'echo ready >>"$OUT"; ffmpeg -v error -nostdin'
VULKAN = (f'{FFMPEG} -init_hw_device vulkan=v -filter_hw_device v -f lavfi -i testsrc2=s=640x360:d=10 '
          '-vf format=rgba,hwupload,gblur_vulkan=sigma=8,flip_vulkan,hwdownload,format=rgba -f framemd5 - >>"$OUT"')


def takes_normal_memory(text):
    """Of the stand-ins that have 64 MB of it."""
    gone = int(re.search(r'gone=(\d+)', text)[1])
    expect(gone >= 60 << 20, f'only {gone >> 20} MB of its normal memory went: {text[-300:]}')


@case
def comes_and_goes():
    """A game that makes graphics buffers and lets go of them all the time has not lent any of its memory, and is
    not held up by questions about them."""
    with standin('changes', BUFFERS=1500) as game:
        took, text = game.do('out')
        takes_normal_memory(text)
        expect(took < 3, f'with 1500 buffers it took {took:.1f} s')
        game.do('back 0')
        game.finish()
    with standin('changes', BUFFERS=12) as game:
        for _ in range(TIMES):
            _, text = game.do('out')
            takes_normal_memory(text)
            game.do('back 0')
            time.sleep(.1)
        game.finish()
        print(f'   {took:.2f} s with 1500 buffers; {TIMES} times more, each with its normal memory')


@case
def busy():
    """A game that always has work waiting for the card is suspended at once, also again after it came back."""
    def again(game, meanwhile):
        game.tell('out')
        answers, _, _ = select.select([game.mover.stdout], [], [], 15)
        expect(answers, f'{meanwhile}: it is not suspended after 15 s')
        good, took, text = game.answer()
        expect(good, text)
        takes_normal_memory(text)
        return took

    with standin('busy', 1600) as game:
        time.sleep(.5)
        usual = game.held('vram')
        first = again(game, 'the first time')
        game.do('back 0')
        time.sleep(3)       # the mover has nothing more to do
        took = [again(game, 'with room')]
        # Also while part of it is in the computer's memory.
        with standin('fill', 700) as other:
            game.do('back 0')
            time.sleep(3)
            expect(game.held('vram') < usual * .7, 'the card was not full')
            took.append(again(game, 'on a full card'))
            game.do('back 0')
            other.finish()
        end = time.monotonic() + 30
        while (now := game.held('vram')) < usual * .95:
            expect(time.monotonic() < end, f'only {now} of {usual} MB are on the card again')
            time.sleep(.1)
        print(f'   suspended in {first:.2f} s, again in {took[0]:.2f} s, and on a full card in {took[1]:.2f} s; all is on the card '
              f'{time.monotonic() - end + 30:.1f} s after there was room')
        game.finish()


@case
def opengl():
    build('vram_gl', '-lEGL', '-lGL', '-lm')
    pictures('OpenGL', OPENGL)


@case
def vulkan():
    pictures('Vulkan', VULKAN)


@case
def other_kernels():
    """The kernel answers as other versions do. The game comes back, or its memory stays on the card."""
    build('vram_gl', '-lEGL', '-lGL', '-lm')
    build('vram_old_kernel', '-shared', '-fPIC', '-ldl')
    shim = dict(LD_PRELOAD=FOLDER / 'vram_old_kernel')
    log = FOLDER / 'made'
    for name, command, kernels in (('OpenGL', OPENGL, ('', 'addresses', 'alignment')),
                                   ('Vulkan', VULKAN, ('', 'addresses alignment'))):
        made = []
        for old in kernels:
            log.unlink(missing_ok=True)
            pictures(f'{name}, {old or "as it is"}', command, cycles=2, OLD_KERNEL=old, OLD_KERNEL_LOG=log, **shim)
            # Beside those of our own device, which are aligned to 64 KB.
            made.append({int(line.split()[1]) for line in log.read_text().splitlines()} - {4096, 65536})
        expect(made[0] and all(it == made[0] for it in made), f'{name}: made again with other alignments: {made}')
    # What cannot be brought back is not taken out.
    for other, reason in (('garbled', 'something else about a buffer'), ('no-upper', 'cannot map buffer'),
                          ('no-hidden', "would not make the game's buffers again")):
        with drawing(50, OLD_KERNEL=other, **shim) as game:
            time.sleep(.5)
            before = game.held()
            took = game.refused('out', reason)
            expect(game.runs() and draws(game) and game.held() >= before - 1, f'{other}: it lost something')
            print(f'   {other}: left on the card after {took:.2f} s')


@case
def video():
    """A program that has the card decode video is refused, and goes on."""
    film = FOLDER / 'film.mkv'
    subprocess.run(['nice', 'ffmpeg', '-v', 'error', '-nostdin', '-f', 'lavfi', '-i', 'testsrc2=s=1280x720:d=20',
                    '-pix_fmt', 'yuv420p', '-c:v', 'libx264', '-preset', 'ultrafast', film], check=True)
    for way in ('vulkan', 'vaapi'):
        with Game('/bin/sh', '-c', f'{FFMPEG} -re -hwaccel {way} -hwaccel_output_format {way} -i "$0/film.mkv" '
                  '-f null - >>"$OUT" 2>&1 && echo ok >>"$OUT"', FOLDER) as game:
            time.sleep(2)
            game.refused('out', 'video')
            game.wait_ok()


def main():
    global SCOPE, FOLDER, MOVER, WAIT_UNTIL
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('cases', nargs='*', metavar='CASE')
    parser.add_argument('--mover', default=ROOT / 'target/debug/examples/vram_move', type=Path)
    parser.add_argument('--folder', type=Path, help='on a disk; /var/tmp without it')
    parser.add_argument('--wait', type=float, default=0, metavar='MINUTES', help='in all, for games to end')
    parser.add_argument('--list', action='store_true')
    parser.add_argument('--inside', help=argparse.SUPPRESS)
    options = parser.parse_args()
    if options.list:
        return print(*(f'{name}: {(f.__doc__ or "").split(chr(10))[0]}' for name, f in CASES.items()), sep='\n')
    if not options.inside:
        # A control group that we may divide, and none of the desktop's addresses.
        unit = f'ferestre-vram-test-{os.getpid()}'
        env = {k: v for k, v in os.environ.items() if k not in ('DISPLAY', 'WAYLAND_DISPLAY')}
        return subprocess.run(
            ['systemd-run', '--user', '--scope', '--quiet', '--collect', f'--unit={unit}', '-p', 'Delegate=yes',
             '-p', 'CPUWeight=20', '-p', 'IOWeight=20', '--', sys.executable, __file__, *sys.argv[1:],
             '--inside', unit], env={**env, 'VK_LOADER_LAYERS_DISABLE': '~implicit~'}).returncode
    line = Path('/proc/self/cgroup').read_text().strip()
    SCOPE = GROUPS / line.split('::/', 1)[1]
    expect(options.inside in SCOPE.name, 'not in a group of our own')
    (SCOPE / 'supervisor').mkdir()
    (SCOPE / 'supervisor/cgroup.procs').write_text(str(os.getpid()))
    MOVER = options.mover.resolve()
    WAIT_UNTIL = time.monotonic() + options.wait * 60
    since = time.strftime('%Y-%m-%d %H:%M:%S')
    with tempfile.TemporaryDirectory(prefix='ferestre-vram-', dir=options.folder or '/var/tmp') as folder:
        FOLDER = Path(folder)
        build('vram_buffers', '-pthread')
        for name in options.cases or CASES:
            print(f'-- {name}', flush=True)
            try:
                CASES[name]()
            finally:
                errors = kernel_errors(since)
                if errors:
                    print('GRAPHICS ERRORS', *errors[:20], sep='\n')
            if errors:
                return 3
    print('all passed')


if __name__ == '__main__':
    sys.exit(main())
