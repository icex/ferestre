"""The graphics memory of a suspended game, on the real card: run by
suspend_session.py --graphics, in its private session.

The stand-in game has a program beside it that draws with OpenGL and prints a
hash of every picture (vram_gl.c), and vkcube with a window if that is there.
The real `ferestre` suspends and resumes it. Every picture must be the one that
the program draws without that.

With --proton DIR --exe "FILE ARGUMENTS" a Windows program does it instead, with
Notepad beside it for a window. It writes "number hash" for each picture to its
output; {frames} in its arguments is how many. DIR is copied, not written to.

A mistake here can hang the card, and with it the desktop. Nothing starts or
moves while a game runs or is suspended on this computer outside of this
session, and the first graphics error in the kernel's log ends it.
"""
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import threading
import time

import suspend_session
import suspend_vram

ROOT = Path(__file__).resolve().parents[1]
NAME, SLUG = 'Stand-in Game', 'local-standin'
OTHER, OTHER_NAME, OTHER_SLUG = 'LOCAL-OTHER', 'Other Game', 'local-other'
CYCLES = 20
SINCE = time.strftime('%Y-%m-%d %H:%M:%S')


def others():
    """The games outside of this session."""
    unit = next(part for part in Path('/proc/self/cgroup').read_text().split('/') if part.startswith('ferestre-suspend-test'))

    def is_ours(found):
        group = found
        if found[0].isdigit():
            try:
                group = Path(f'/proc/{found.split()[0]}/cgroup').read_text()
            except OSError:
                return True
        return unit in group
    return [found for found in suspend_vram.games() if not is_ours(found)]


def nobody_plays():
    found = others()
    if found:
        raise AssertionError(f'a game runs or is suspended on this computer: {found[0]}')
    errors = suspend_vram.kernel_errors(SINCE)
    if errors:
        raise AssertionError('GRAPHICS ERRORS: ' + '\n'.join(errors[:20]))


def wait(test, what, limit=30):
    end = time.monotonic() + limit
    while not (found := test()):
        assert time.monotonic() < end, 'timed out: ' + what
        time.sleep(.01)
    return found


class Drawing:
    """A launch of the stand-in that draws."""

    def __init__(self, session, launch, program):
        self.session, self.launch, self.program = session, launch, program
        self.folder = session.root / 'games/standin'

    def begin(self, **env):
        nobody_plays()
        (self.folder / 'draws').write_text(self.program.format(frames=10000000))
        self.launch.begin(**env)
        wait(lambda: len(self.pictures()) > 20, 'it draws')
        return self

    def pictures(self):
        text = (self.launch.out / 'pictures').read_text() if (self.launch.out / 'pictures').exists() else ''
        # The last line may not be whole.
        return re.findall(r'^\d+ [0-9a-f]+(?=\n)', text, re.M)

    def draws(self):
        before = len(self.pictures())
        try:
            wait(lambda: len(self.pictures()) > before + 5, 'it draws', 10)
        except AssertionError:
            return False
        return True

    def held(self):
        """MB that the game has on the card and nobody else has, as the kernel counts them."""
        clients = {}
        for pid in (self.launch.cgroup() / 'cgroup.procs').read_text().split():
            if Path(f'/proc/{pid}/comm').read_text().startswith(('gamescope', 'Xwayland')):
                continue
            for info in Path(f'/proc/{pid}/fdinfo').iterdir():
                text = info.read_text()
                if 'drm-driver:\tamdgpu' in text:
                    number = {k: int(v) for k, v in re.findall(r'drm-(\S+):\s+(\d+)', text)}
                    clients[number['client-id']] = sum(
                        number[f'resident-{kind}'] - number[f'shared-{kind}'] for kind in ('vram', 'gtt')) >> 10
        return sum(clients.values())

    def suspend(self):
        nobody_plays()
        start = time.monotonic()
        done = self.launch.ferestre('suspend', SLUG)
        took = time.monotonic() - start
        assert done.returncode == 0 and self.launch.stands_still(), done.stderr
        return took, done.stderr

    def resume(self):
        nobody_plays()
        before = len(self.pictures())
        start = time.monotonic()
        done = self.launch.ferestre('resume', SLUG)
        assert done.returncode == 0, done.stderr
        wait(lambda: len(self.pictures()) > before, 'it draws again')
        return time.monotonic() - start

    def moved(self):
        """What the record says, in MB, or why it stays."""
        graphics = self.launch.record()['graphics']
        return graphics['moved']['bytes'] >> 20 if 'moved' in graphics else graphics['stays']['why']

    def are_right(self, check, what):
        """Compare the pictures so far with those of a run without Ferestre."""
        drawn = self.pictures()
        nobody_plays()
        env = {**self.session.env, 'WINEPREFIX': ''}
        plain = subprocess.run(['/bin/sh', '-c', 'exec ' + self.program.format(frames=len(drawn))], env=env,
                               capture_output=True, text=True, timeout=600).stdout
        plain = re.findall(r'^\d+ [0-9a-f]+(?=\n)', plain, re.M)
        wrong = sum(a != b for a, b in zip(drawn, plain))
        check(f'{what}: all {len(drawn)} pictures are the same', len(plain) == len(drawn) and not wrong,
              (len(plain), len(drawn), wrong))

    def end(self):
        if self.launch.process.poll() is None:
            os.kill(self.launch.pid, signal.SIGTERM)
            self.launch.process.wait(30)
        else:
            # Nobody else ends what is left of it.
            done = self.launch.ferestre('end', '--without-saving', SLUG)
            assert done.returncode == 0, done.stderr


def keepers(session):
    """The processes that keep the memory of a game, of this session."""
    found = []
    for entry in Path('/proc').glob('[0-9]*'):
        try:
            if (entry / 'comm').read_text() == 'graphics-keeper\n' and session.unit.name in (entry / 'cgroup').read_text():
                found.append(int(entry.name))
        except OSError:
            pass
    return found


def many_times(check, game, what, cycles=CYCLES):
    out, back = [], []
    for number in range(cycles):
        took, said = game.suspend()
        left, moved = game.held(), game.moved()
        assert isinstance(moved, int) and moved > 20 and left < 3, (what, number, moved, left, said)
        assert 'graphics memory on the disk' in said, said
        out.append(took)
        back.append(game.resume())
        assert game.launch.record()['graphics'] is None
        time.sleep(.2)
    check(f'{what}: suspended and resumed {cycles} times, {moved} MB on the disk each time', game.draws())
    print(f'   measured: `suspend` {min(out):.2f} to {max(out):.2f} s, `resume` until the next picture '
          f'{min(back):.2f} to {max(back):.2f} s', flush=True)


def by_every_way(check, game):
    launch, session = game.launch, game.session
    _, said = game.suspend()
    suspend_session.strangers_keep_out(check, launch, 'while its graphics are on the disk', *keepers(session))
    rows = json.loads(launch.ferestre('--json', 'suspended').stdout)['suspended']
    check('`ferestre suspended` says what is on the disk', rows[0]['graphics_memory']['moved']['bytes'] > 20 << 20
          and 'on the disk' in launch.ferestre('suspended').stdout, rows)
    session.kwin('game().minimized = false; workspace.activeWindow = game(); tell(true)')
    check('brought back from the taskbar, it goes on with its graphics', game.draws() and launch.runs())
    wait(lambda: launch.record()['suspended-at'] is None, 'its record is right')
    game.suspend()
    again = subprocess.Popen([launch.cli, 'resume', SLUG], env=session.env, stderr=subprocess.DEVNULL)
    done = launch.ferestre('resume', SLUG)
    again.wait(30)
    check('two who resume it at once do no harm', game.draws(), done.stderr)


def if_somebody_dies(check, game):
    launch, session = game.launch, game.session
    for number in range(10):
        nobody_plays()
        asker = subprocess.Popen([launch.cli, 'suspend', SLUG], env=session.env, stderr=subprocess.DEVNULL)
        time.sleep(.35 + number * .03)
        asker.kill()
        asker.wait()
        # What it asked for is finished by the launch.
        time.sleep(1)
        asker = subprocess.Popen([launch.cli, 'resume', SLUG], env=session.env, stderr=subprocess.DEVNULL)
        time.sleep(.01 + number * .01)
        asker.kill()
        asker.wait()
        time.sleep(.5)
        if 'frozen 1' in (launch.cgroup() / 'cgroup.events').read_text():
            game.resume()
        assert game.draws(), number
    check('whoever suspends or resumes it may be killed at any moment, 10 times', True)


def its_launch_dies(check, game):
    launch, session = game.begin().launch, game.session
    game.suspend()
    launch.process.kill()
    launch.process.wait()
    if suspend_vram.is_strict():
        # Nobody else may bring them back.
        wait(lambda: launch.gone() and not Path(launch.record()['cgroup']).exists(), 'all of it is ended', 5)
        listed, said = launch.suspended()
        check('`ferestre run` is killed while it has the graphics: the game is ended at once, and that is said',
              listed == [] and 'What it had not saved is lost' in said and not keepers(session), (listed, said))
        return
    keeps = keepers(session)
    check('`ferestre run` is killed, and its graphics are kept', len(keeps) == 1 and game.held() < 3, keeps)
    game.resume()
    check('another process brings it back', game.draws() and not keepers(session))
    game.end()


def its_script_dies(check, game):
    """What served the launch has ended, and `ferestre run` would too."""
    launch = game.begin().launch
    group = launch.cgroup()
    game.suspend()
    helper = int(Path(f'/proc/{launch.process.pid}/task/{launch.process.pid}/children').read_text().split()[0])
    assert 'game-session' in Path(f'/proc/{helper}/cmdline').read_text()
    os.kill(helper, signal.SIGKILL)
    time.sleep(20)
    check('`ferestre run` stays for as long as only it can bring the graphics back', launch.process.poll() is None
          and launch.stands_still())
    game.resume()
    launch.process.wait(20)
    check('and ends once they are back, with the game going on', game.draws())
    (group / 'cgroup.kill').write_text('1')


def resumed_at_once(check, game):
    """Whoever suspends it dies, and somebody resumes it while its launch still works on that."""
    launch, session = game.launch, game.session
    met = 0
    for number in range(12):
        nobody_plays()
        asker = subprocess.Popen([launch.cli, 'suspend', SLUG], env=session.env, stderr=subprocess.DEVNULL)
        wait(lambda: launch.record()['moving'] or asker.poll() is not None, 'it is being suspended')
        time.sleep(number * .02)
        asker.kill()
        asker.wait()
        met += 'frozen 0' in (launch.cgroup() / 'cgroup.events').read_text()
        done = launch.ferestre('resume', SLUG)
        time.sleep(.8)
        record = launch.record()
        assert done.returncode == 0 and game.draws() and not record['moving'] and record['suspended-at'] is None \
            and not launch.window()['min'], (number, done.stderr, record)
    check(f'a resume just after whoever suspends it died brings it back, 12 times, {met} before it was frozen', met > 2)


def without_its_socket(check, game):
    launch = game.launch
    game.suspend()
    env = {k: v for k, v in game.session.env.items() if k != 'XDG_RUNTIME_DIR'}
    done = subprocess.run([launch.cli, 'resume', SLUG], env=env, capture_output=True, text=True)
    check('from another environment it goes on too', done.returncode == 0 and game.draws(), done.stderr)
    game.suspend()
    socket = Path(launch.record()['socket'])
    socket.rename(socket.with_suffix('.away'))
    done = launch.ferestre('resume', SLUG)
    check('it stays suspended while its launch cannot be asked, and that is said', done.returncode == 1
          and 'stays suspended' in done.stderr and launch.stands_still(), done.stderr)
    socket.with_suffix('.away').rename(socket)
    game.resume()
    check('and comes back when it can', game.draws())


def killed_as_it_comes_back(check, session, binaries, Launch, program):
    """`ferestre run` is killed at any moment of a resume."""
    came = []
    for number in range(8):
        game = Drawing(session, Launch(session, binaries), program).begin()
        launch = game.launch
        game.suspend()
        asker = subprocess.Popen([launch.cli, 'resume', SLUG], env=session.env, stderr=subprocess.DEVNULL)
        time.sleep(.03 + number * .04)
        launch.process.kill()
        launch.process.wait()
        asker.wait(60)
        time.sleep(.3)
        if not launch.gone() and 'frozen 1' in (launch.cgroup() / 'cgroup.events').read_text():
            done = launch.ferestre('resume', SLUG)
            assert done.returncode == 0 or 'cannot go on' in done.stderr, done.stderr
        if launch.gone():
            came.append('lost')
        else:
            assert game.draws(), number
            came.append('back')
            game.end()
        assert not keepers(session)
    check(f'`ferestre run` is killed as it comes back: it goes on, or is lost and that is said ({came})', True)


def with_the_mouse_over_it(check, session, binaries, Launch):
    """KWin ends a Wayland window that does not read what the mouse does, here far
    more than a real one. So it must be away while the memory is moved."""
    have = subprocess.run(['pkg-config', '--cflags', '--libs', 'gtk4', 'epoxy'], capture_output=True, text=True)
    if have.returncode:
        return print("not tried: the mouse over a window, which needs GTK's and epoxy's headers", flush=True)
    program = session.root / 'vram_window'
    subprocess.run(['gcc', '-O2', '-o', program, ROOT / 'tests/vram_window.c', *have.stdout.split()], check=True)
    sys.path.insert(0, str(ROOT / 'tests/overlay'))
    from wayland_input import KWinInput, fixed
    game = Drawing(session, Launch(session, binaries),
                   f"env GSK_RENDERER=gl bash -c 'exec -a C:/Game/Window.exe {program} 6000 512'").begin()
    launch = game.launch
    window = "workspace.windowList().filter(w => w.caption === 'Many buffers')[0]"
    wait(lambda: session.kwin(f'tell(!!{window})'), 'its window')
    session.kwin(f'const w = {window}; w.frameGeometry = {{x: 0, y: 0, width: 1280, height: 720}}; '
                 'workspace.activeWindow = w; tell(true)')
    pointer, over, moves = KWinInput(str(session.run_dir / 'suspend-test')), threading.Event(), [0]

    def move():
        while not over.is_set():
            for at in range(100):
                pointer.wl.send(pointer.fake, 9, fixed(500 + at) + fixed(400 + moves[0] % 7))
            moves[0] += 100
            pointer.wl.sync()
            time.sleep(.0005)
    mouse = threading.Thread(target=move)
    mouse.start()
    try:
        began, before = time.monotonic(), moves[0]
        for number in range(3):
            took, _ = game.suspend()
            hidden = session.kwin(f'const w = {window}; tell(w ? w.minimized : null)')
            assert hidden is True and game.moved() > 2900, (number, hidden, game.moved())
            if number == 1:
                session.kwin(f'const w = {window}; w.minimized = false; workspace.activeWindow = w; tell(true)')
                wait(lambda: launch.record()['suspended-at'] is None, 'it is back from the taskbar')
            else:
                back = game.resume()
            assert game.draws() and session.kwin(f'const w = {window}; tell(!!w && !w.minimized && w.active)'), number
            print(f'   measured: {game.held()} MB, `suspend` {took:.1f} s, `resume` {back:.1f} s', flush=True)
        rate = (moves[0] - before) / (time.monotonic() - began)
    finally:
        over.set()
        mouse.join()
    check(f'a Wayland window goes on that the mouse moved over all the time, {rate:.0f} times a second', True)
    game.end()


def woken_without_its_launch(check, game):
    """Where another process may take it over."""
    launch = game.launch
    game.suspend()
    launch.process.kill()
    launch.process.wait()
    before = len(game.pictures())
    game.session.kwin('game().minimized = false; workspace.activeWindow = game(); tell(true)')
    time.sleep(1)
    check('from the taskbar without its launch, it does not run without its graphics', len(game.pictures()) == before)
    launch.ferestre('suspended')
    check('until the next Ferestre brings them back', game.draws())


def if_all_is_lost(check, game):
    """Also what should have ended the game with its launch, or kept its graphics."""
    launch = game.launch
    game.suspend()
    for pid in keepers(game.session):
        os.kill(pid, signal.SIGKILL)
    launch.process.kill()
    launch.process.wait()
    assert launch.stands_still()
    done = launch.ferestre('resume', SLUG)
    check('a game whose graphics are lost is ended, and that is said', done.returncode == 1 and launch.gone()
          and 'What it had not saved is lost' in done.stderr, done.stderr)


def stays_while_it_cannot_come_back(check, game):
    """The file is damaged for a while, as a stand-in for too little memory."""
    launch, session = game.launch, game.session
    (session.root / 'notified').write_text('')
    game.suspend()
    fds = Path(f'/proc/{launch.process.pid}/fd')
    file = next(fd for fd in fds.iterdir() if 'game-scopes/#' in os.readlink(fd))
    with open(file, 'r+b', buffering=0) as data:
        was = data.read(4096)
        data.seek(0)
        data.write(bytes(4096))
        done = launch.ferestre('resume', SLUG)
        check('it stays suspended if its graphics cannot come back', done.returncode == 1 and launch.stands_still()
              and launch.window()['min'] and 'stays suspended' in done.stderr, done.stderr)
        before = len(game.pictures())
        session.kwin('game().minimized = false; workspace.activeWindow = game(); tell(true)')
        wait(lambda: 'cannot go on yet' in (session.root / 'notified').read_text(), 'the player is told')
        wait(lambda: launch.window()['min'], 'its window is away again')
        check('also from the taskbar, and the player is told', launch.stands_still() and len(game.pictures()) == before)
        data.seek(0)
        data.write(was)
    game.resume()
    check('and comes back later', game.draws())


def ends(check, game):
    launch = game.launch
    game.suspend()
    done = launch.ferestre('end', SLUG)
    launch.process.wait(30)
    check('a suspended game closes with a save', done.returncode == 0 and (launch.out / 'saved').exists(), done.stderr)
    game.begin()
    game.suspend()
    done = launch.ferestre('end', '--without-saving', SLUG)
    code = launch.process.wait(30)
    wait(lambda: not keepers(game.session), 'nobody keeps its memory')
    check('or ends at once, and nothing of it is left', done.returncode == 0 and code == 0 and launch.gone(),
          (done.stderr, code))
    game.begin()
    game.suspend()
    os.kill(launch.process.pid, signal.SIGTERM)
    launch.process.wait(60)
    check('Stop has it save too', launch.gone() and (launch.out / 'saved').exists())


def two(check, game):
    launch, session = game.launch, game.session
    launch.describe('other', OTHER, OTHER_NAME, OTHER_SLUG)
    folder = session.root / 'games/other'
    (folder / 'draws').write_text((game.folder / 'draws').read_text())
    game.begin()
    with open(session.root / 'other.log', 'wb') as out:
        other = subprocess.Popen([launch.cli, 'run', OTHER], env=session.env, stdout=out, stderr=out,
                                 start_new_session=True)

    def lines():
        file = folder / 'out/pictures'
        return file.read_text().count('\n') if file.exists() else 0
    wait(lambda: lines() > 20, 'the other game draws')
    wait(lambda: session.kwin(f"tell(workspace.windowList().some(w => w.caption === '{OTHER_NAME}'))"), 'its window')
    for first, second in ((SLUG, OTHER_SLUG), (OTHER_SLUG, SLUG)):
        for title in (first, second):
            nobody_plays()
            done = launch.ferestre('suspend', title)
            assert done.returncode == 0 and 'on the disk' in done.stderr, done.stderr
        assert len(keepers(session)) == 2
        for title in (first, second):
            done = launch.ferestre('resume', title)
            assert done.returncode == 0, done.stderr
    before = lines()
    check('two games are suspended at once and come back in either order', game.draws()
          and wait(lambda: lines() > before + 5, 'the other draws'))
    os.kill(int((folder / 'out/pid').read_text()), signal.SIGTERM)
    other.wait(30)


def in_gamescope(check, session, binaries, Launch, program):
    game = Drawing(session, Launch(session, binaries, 'x11'), program)
    game.begin(FERESTRE_GAMESCOPE_RESOLUTION='640x480')
    names = [Path(f'/proc/{pid}/comm').read_text() for pid in (game.launch.cgroup() / 'cgroup.procs').read_text().split()]
    assert any(name.startswith('gamescope') for name in names), names
    many_times(check, game, 'in Gamescope', 5)
    game.end()


def with_a_window(check, session, binaries, Launch):
    """vkcube, whose window's pictures the desktop has too."""
    if not shutil.which('vkcube'):
        return print('not tried: a window drawn by the card, which needs vkcube', flush=True)
    for system in ('xcb', 'wayland'):
        nobody_plays()
        launch = Launch(session, binaries, 'wayland')
        # Under a Windows program's name, or it is not the game's own window.
        (session.root / 'games/standin/draws').write_text(
            f"bash -c 'exec -a C:/Game/Cube.exe vkcube --wsi {system} --suppress_popups'")
        launch.begin()
        game = Drawing(session, launch, '')
        is_there = "tell(workspace.windowList().some(w => w.caption.toLowerCase().includes('cube') && !w.minimized))"
        wait(lambda: session.kwin(is_there), 'its window')
        cube = next(pid for pid in (launch.cgroup() / 'cgroup.procs').read_text().split()
                    if Path(f'/proc/{pid}/comm').read_text() == 'vkcube\n')

        def turns():
            """How often it waited in a second: a few times for each picture."""
            def count():
                return sum(int(re.search(r'^voluntary_ctxt_switches:\s+(\d+)', task.read_text(), re.M)[1])
                           for task in Path(f'/proc/{cube}/task').glob('*/status'))
            before = count()
            time.sleep(1)
            return count() - before
        time.sleep(1)
        usual = turns()
        for _ in range(5):
            game.suspend()
            assert isinstance(game.moved(), int), game.moved()
            # The window's pictures stay, and nothing else.
            stay = launch.record()['graphics']['moved']['stay'] / (1 << 20)
            assert game.held() <= stay + 1 and stay < 10, (game.moved(), game.held(), stay)
            done = launch.ferestre('resume', SLUG)
            assert done.returncode == 0 and session.kwin(is_there), done.stderr
            time.sleep(.5)
        now = turns()
        check(f'a window drawn by the card goes on ({system}, 5 times)', now > usual / 2 > 10, (usual, now))
        print(f'   measured: {usual} turns a second before, {now} after', flush=True)
        print(f'   measured: {stay:.1f} MB of pictures stay on the card', flush=True)
        game.end()


def windows(check, session, binaries, Launch, options):
    """Ferestre starts it as it starts a local game. A command prompt stands in
    for that, which opens the window and then runs the program."""
    launch = Launch(session, binaries)
    proton = session.root / 'proton'
    subprocess.run(['cp', '-a', '--reflink=auto', os.path.realpath(options.proton), proton], check=True)
    exe, *arguments = options.exe.split()
    game = Drawing(session, launch, '')
    shutil.copy(exe, game.folder / 'Draws.exe')
    shutil.copy(next(proton.glob('files/lib*/wine/x86_64-windows/cmd.exe')), game.folder / 'StandIn.exe')

    def begin(frames):
        nobody_plays()
        (game.folder / 'out/pictures').unlink(missing_ok=True)
        line = ' '.join(arguments).format(frames=frames)
        (game.folder / 'go.bat').write_text(f'start notepad.exe\r\nDraws.exe {line} > out\\pictures 2> out\\errors\r\n')
        with open(session.root / 'run.log', 'ab') as log:
            launch.process = subprocess.Popen(
                [launch.cli, 'run', 'LOCAL-STANDIN'], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                env={**session.env, 'XODUS_PROTON_DIR': str(proton)}, start_new_session=True)
        wait(lambda: len(game.pictures()) > 20, 'it draws', 180)

    recipe = launch.config / 'titles/LOCAL-STANDIN.toml'
    recipe.write_text(recipe.read_text().replace('executable = "StandIn.exe"',
                                                 'executable = "StandIn.exe"\nargs = ["/c", "go.bat"]'))
    begin(10000000)
    drawing = [pid for pid in Path(launch.record()['cgroup'], 'cgroup.procs').read_text().split()
               if Path(f'/proc/{pid}/comm').read_text().startswith('Draws')]
    launch.pid = int(drawing[0])
    launch.stands_still = lambda: (before := len(game.pictures()), time.sleep(.5), len(game.pictures()) == before)[2]
    spaces = [os.readlink(f'/proc/{pid}/ns/user') for pid in (launch.pid, 'self')]
    print(f'   its processes are in a user namespace of their own: {spaces[0] != spaces[1]}', flush=True)
    wait(lambda: session.kwin("tell(workspace.windowList().some(w => w.caption.includes('Notepad')))"), 'its window')
    many_times(check, game, 'a Windows program under Proton')
    drawn = game.pictures()
    launch.ferestre('end', '--without-saving', SLUG)
    launch.process.wait(60)
    wrong = (game.folder / 'out/errors').read_text()
    begin(len(drawn))
    launch.process.wait(600)
    plain = game.pictures()
    same = sum(a == b for a, b in zip(drawn, plain))
    check(f'all {len(drawn)} pictures are the same as without that', same == len(drawn) == len(plain)
          and 'wrong' not in wrong and 'changed' not in wrong, (same, len(drawn), len(plain), wrong[-500:]))


def run(check, session, binaries, Launch, options):
    x11 = session.root / 'x11'
    wait(x11.exists, 'Xwayland')
    session.env.update(json.loads(x11.read_text()))
    if options.proton:
        return windows(check, session, binaries, Launch, options)
    draws = session.root / 'vram_gl'
    subprocess.run(['gcc', '-O2', '-o', draws, ROOT / 'tests/vram_gl.c', '-lEGL', '-lGL', '-lm'], check=True)
    program = f'{draws} {{frames}}'
    game = Drawing(session, Launch(session, binaries), program).begin()
    many_times(check, game, 'a game that draws')
    by_every_way(check, game)
    stays_while_it_cannot_come_back(check, game)
    game.are_right(check, 'after all that')
    resumed_at_once(check, game)
    without_its_socket(check, game)
    if_somebody_dies(check, game)
    game.are_right(check, 'and after that')
    game.end()
    its_launch_dies(check, Drawing(session, Launch(session, binaries), program))
    its_script_dies(check, Drawing(session, Launch(session, binaries), program))
    if not suspend_vram.is_strict():
        game = Drawing(session, Launch(session, binaries), program)
        woken_without_its_launch(check, game.begin())
        game.end()
    killed_as_it_comes_back(check, session, binaries, Launch, f'{program} 1000')
    game = Drawing(session, Launch(session, binaries), program)
    if_all_is_lost(check, game.begin())
    game = Drawing(session, Launch(session, binaries), program)
    ends(check, game.begin())
    game = Drawing(session, Launch(session, binaries), program)
    two(check, game)
    game.end()
    in_gamescope(check, session, binaries, Launch, program)
    with_a_window(check, session, binaries, Launch)
    with_the_mouse_over_it(check, session, binaries, Launch)
    nobody_plays()
    check("the kernel's log has no graphics error", True)
