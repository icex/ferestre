"""Games that are Linux programs: part of `tests/suspend_session.py --native`.

The recipe's wrapper runs `suspend_native.c` in place of Wine: as it is, and in a
sandbox of its own as such wrappers make them, with bubblewrap. That one has its own
process numbers and an empty environment, and reaches the desktop through a helper.
All that is done to a Windows game is done to it here, but that its memory stays where
it is.
"""
import contextlib
import json
import math
import os
from pathlib import Path
import signal
import struct
import subprocess
import time
import wave

from suspend_session import NAME, PRODUCT, ROOT, SLUG, Launch, script, wait

PROTOCOLS = Path('/usr/share/wayland-protocols')
OTHER, OTHER_SLUG = 'Other Game', 'local-other'
RATE = 48000
# Nothing of the launch is left in it but what is named here.
SANDBOX = '''exec {context} context "$XDG_RUNTIME_DIR/sandbox-wayland" \\
    bwrap --unshare-all --clearenv --new-session --die-with-parent --ro-bind / / --dev /dev --proc /proc \\
    --bind {out} {out} --setenv XDG_RUNTIME_DIR "$XDG_RUNTIME_DIR" --setenv WAYLAND_DISPLAY sandbox-wayland \\
    --setenv PATH "$PATH" --setenv MEGABYTES "$MEGABYTES" ${{FULLSCREEN:+--setenv FULLSCREEN 1}} \\
    '''


def build(root):
    """The game, copies of it under other names, and what makes the sandbox's connection."""
    out = root / 'native'
    out.mkdir()
    made = {}
    for name, path in (('xdg-shell', 'stable/xdg-shell/xdg-shell.xml'),
                       ('security-context-v1', 'staging/security-context/security-context-v1.xml')):
        for kind, file in (('client-header', f'{name}-client-protocol.h'), ('private-code', f'{name}.c')):
            subprocess.run(['wayland-scanner', kind, PROTOCOLS / path, out / file], check=True)
        made[name] = out / f'{name}.c'

    def compiled(name, source, protocols, packages):
        flags = subprocess.run(['pkg-config', '--cflags', '--libs', *packages], capture_output=True, text=True, check=True)
        subprocess.run(['cc', '-O2', '-Wall', '-Wextra', '-Werror', '-o', out / name, f'-I{out}', source, *protocols,
                        *flags.stdout.split(), '-lm'], check=True)
        return out / name
    tests = ROOT / 'tests'
    game = compiled('native-game', tests / 'suspend_native.c', [made['xdg-shell']], ['wayland-client', 'libpipewire-0.3'])
    context = compiled('context', tests / 'overlay/native.c', made.values(), ['wayland-client', 'x11'])
    for name in ('firefox', 'zenity'):
        (out / name).write_bytes(game.read_bytes())
        (out / name).chmod(0o755)
    return game, context


class Native(Launch):
    """`ferestre run` of the native game."""

    def __init__(self, session, binaries, programs, boxed, body='', **more):
        self.game, self.context = programs
        self.boxed, self.body = boxed, body
        super().__init__(session, binaries, **more)

    def describe(self, folder, product, name, slug):
        super().describe(folder, product, name, slug)
        if product != PRODUCT:
            return
        for left in 'verify', 'verified', 'saved', 'deaf':
            (self.out / left).unlink(missing_ok=True)
        beside = self.out / 'beside'
        beside.mkdir(exist_ok=True)
        # What it can start: a browser that has a window too.
        game = f'{self.game} {self.out} "{name}" {self.game.parent / "firefox"} {beside} Website'
        sandbox = SANDBOX.format(context=self.context, out=self.out) if self.boxed else 'exec '
        wrapper = self.session.root / 'bin/native-wrapper'
        script(wrapper, "#!/bin/sh\n# Wine's command line is not for this game.\n"
               f'export MEGABYTES=200\n{self.body}\n{sandbox}{game}\n')
        recipe = self.config / f'titles/{product}.toml'
        recipe.write_text(recipe.read_text().replace('[launch]\n', f'[launch]\nwrapper = ["{wrapper}"]\n'))

    def find(self, program='native-game'):
        """The number out here of a program of the launch's."""
        for entry in Path('/proc').iterdir():
            with contextlib.suppress(OSError):
                if entry.name.isdecimal() and (entry / 'exe').readlink().name == program:
                    if ') Z ' not in (entry / 'stat').read_text():
                        return int(entry.name)
        return None

    def seen(self):
        wait(lambda: (self.out / 'pid').exists() and self.beat() > 5, 'the game runs')
        self.pid = wait(self.find, 'its process')
        wait(self.window, 'its window')

    def number(self, name):
        try:
            return int((self.out / name).read_text())
        except (OSError, ValueError):
            return 0

    def grows(self, name):
        before = self.number(name)
        try:
            return wait(lambda: self.number(name) > before + 3, f'{name} grows', limit=5)
        except AssertionError:
            return False

    def lacks(self):
        """What it does not do of what a game does that runs, draws and plays, in front."""
        window = self.window()
        does = {'runs': self.runs(), 'draws': self.grows('drawn'), 'plays': self.grows('played'),
                'is in front': window['active'] and not window['min']}
        return [what for what, so in does.items() if not so]

    def processes(self):
        return [int(pid) for pid in (self.cgroup() / 'cgroup.procs').read_text().split()]

    def suspend(self, *more):
        return self.ferestre('suspend', SLUG, *more)

    def resume(self):
        return self.ferestre('resume', SLUG)

    def stop(self):
        """As Stop does."""
        self.process.send_signal(signal.SIGTERM)
        self.process.wait(40)


def is_suspended_and_resumed(check, session, binaries, programs, boxed):
    where = '(in a sandbox)' if boxed else '(native)'
    game = Native(session, binaries, programs, boxed).begin()
    numbers = [line for line in Path(f'/proc/{game.pid}/status').read_text().splitlines() if line.startswith('NSpid')]
    check(f'the game runs as it should {where}', not (lacks := game.lacks()) and len(numbers[0].split()) == (3 if boxed else 2),
          (lacks, numbers))
    for number in (1, 2):
        done = game.suspend()
        check(f'it is suspended {where} ({number})', done.returncode == 0, done.stderr)
        played = game.number('played')
        check(f'it stands still, minimised {where} ({number})', game.stands_still() and game.window()['min']
              and game.number('played') == played)
        names, _ = game.suspended()
        check(f'it is listed {where} ({number})', names == [NAME], names)
        time.sleep(1)
        done = game.resume()
        check(f'it goes on in front, draws and plays {where} ({number})', done.returncode == 0
              and not (lacks := game.lacks()), (done.stderr, done.returncode or lacks))
        check(f'with its memory as it was {where} ({number})', game.verify())
    return game


def give_it_a_speaker(session):
    """One that nobody hears."""
    done = session.call('pw-cli', 'create-node', 'adapter',
                        '{ factory.name=support.null-audio-sink node.name=speaker media.class=Audio/Sink '
                        'object.linger=true audio.position=[MONO] priority.session=1000 }')
    assert done.returncode == 0, done.stderr


def loudness(samples, tone):
    """How much of a tone is in them."""
    parts = [(math.sin(2 * math.pi * tone * i / RATE), math.cos(2 * math.pi * tone * i / RATE))
             for i in range(len(samples))]
    return 2 * math.hypot(sum(s * a for s, (a, _) in zip(samples, parts)),
                          sum(s * b for s, (_, b) in zip(samples, parts))) / len(samples)


@contextlib.contextmanager
def what_is_heard(session):
    """Another program plays a tone of 1000 Hz. Gives a list that has, once this is over, how loud that
    and the game's tone were, for each twentieth of a second."""
    tone, heard = session.root / 'tone.wav', session.root / 'heard.wav'
    with wave.open(str(tone), 'wb') as out:
        out.setparams((1, 2, RATE, 0, 'NONE', ''))
        out.writeframes(b''.join(struct.pack('<h', int(8000 * math.sin(2 * math.pi * 1000 * i / RATE)))
                                 for i in range(RATE * 60)))
    player = session.start('player', ['pw-play', str(tone)])
    recorder = session.start('recorder', ['pw-record', '-P', '{ stream.capture.sink=true }', '--channels', '1',
                                          '--rate', str(RATE), '--format', 's16', str(heard)])
    found = []
    try:
        time.sleep(1.5)
        yield found
        time.sleep(.5)
    finally:
        recorder.send_signal(signal.SIGINT)
        recorder.wait(10)
        player.kill()
        player.wait()
    with wave.open(str(heard)) as file:
        samples = struct.unpack(f'<{file.getnframes()}h', file.readframes(file.getnframes()))
    size = RATE // 20
    # Without the beginning, in which the two have just come.
    found += [(loudness(samples[at:at + size], 1000), loudness(samples[at:at + size], 440))
              for at in range(RATE, len(samples) - size, size)]


def leaves_the_sound_of_others_alone(check, session, binaries, programs, boxed):
    """PipeWire has each program make its part of the sound in time. This one makes none meanwhile."""
    game = Native(session, binaries, programs, boxed).begin()
    with what_is_heard(session) as heard:
        assert game.suspend().returncode == 0
        time.sleep(3)
        assert game.resume().returncode == 0
        time.sleep(1)
    others = [other for other, _ in heard]
    gaps = sum(1 for other in others if other < 6000)
    print(f'   measured: {gaps} of {len(others)} twentieths of a second without the other sound, '
          f'at least {min(others):.0f} of 8000; the game was silent for {sum(1 for _, own in heard if own < 800)}',
          flush=True)
    check('another program is heard while the game stands still', gaps <= 1, [int(other) for other in others])
    check('the game is not, and is again afterwards', sum(1 for _, own in heard if own < 800) > 40 and heard[-1][1] > 4000,
          [int(own) for _, own in heard])
    game.stop()


def is_listed_with_its_memory(check, session, binaries, programs, boxed):
    game = Native(session, binaries, programs, boxed).begin()
    done = game.suspend()
    record = game.record()
    memory = record['memory'].get('moved', {})
    check('its normal memory goes to the disk, most of its 200 MB', memory.get('bytes', 0) > 190 << 20 and done.returncode == 0,
          (record, done.stderr))
    check('it uses no graphics card, and the list says so', 'stays' in record['graphics'], record)
    listed = game.ferestre('suspended')
    check('nobody is told that it is a Linux program', 'Linux' not in listed.stdout + listed.stderr + done.stderr,
          (listed.stdout, listed.stderr, done.stderr))
    check('it is in the folder for suspended games', game.written_to())
    for _ in range(3):
        assert game.resume().returncode == 0
        check('it goes on with all of it', game.verify() and not (lacks := game.lacks()), lacks)
        assert game.suspend().returncode == 0
        check('and it goes there again', 'moved' in game.record()['memory'], game.record())
    game.resume()
    check('nothing is left in the folder', not game.written_to(), game.written_to())
    game.stop()


def changes_places_with_another(check, session, binaries, programs, boxed):
    """Playing another game and coming back, which is what suspending is for."""
    game = Native(session, binaries, programs, boxed)
    game.describe('other', 'LOCAL-OTHER', OTHER, OTHER_SLUG)
    game.begin()
    assert game.suspend().returncode == 0
    started = session.root / 'games/other/out/pid'
    with open(session.root / 'other.log', 'wb') as out:
        other = subprocess.Popen([game.cli, 'run', 'LOCAL-OTHER'], env=session.env, stdout=out, stderr=out,
                                 start_new_session=True)
    look = 'tell(workspace.windowList().filter(w => w.normalWindow).map(w => [w.caption, w.minimized, w.active]))'

    def shown():
        return {name: (not hidden, active) for name, hidden, active in session.kwin(look)}
    wait(lambda: started.exists() and OTHER in shown(), 'the other game')
    check('another game runs beside the suspended one', game.stands_still() and shown()[NAME] == (False, False), shown())
    for title, name in ((OTHER_SLUG, OTHER), (SLUG, NAME), (OTHER_SLUG, OTHER)):
        # The game that runs makes way for the one that comes back.
        leaves = SLUG if title == OTHER_SLUG else OTHER_SLUG
        if name in game.suspended()[0]:
            assert game.ferestre('suspend', leaves).returncode == 0
            done = game.ferestre('resume', title)
            check(f'{name} comes back in place of the other one', done.returncode == 0 and shown()[name] == (True, True)
                  and len(game.suspended()[0]) == 1, (done.stderr, shown()))
        else:
            assert game.ferestre('suspend', title).returncode == 0
            assert game.resume().returncode == 0
            check('the first game is back', not (lacks := game.lacks()), lacks)
    os.kill(int(started.read_text()), signal.SIGCONT)
    game.ferestre('end', '--without-saving', OTHER_SLUG)
    other.wait(30)
    game.ferestre('end', '--without-saving', SLUG)
    game.process.wait(30)


def ends_as_the_player_wants(check, session, binaries, programs, boxed):
    game = Native(session, binaries, programs, boxed).begin()
    group = game.cgroup()
    assert game.suspend().returncode == 0
    done = game.ferestre('end', '--without-saving', SLUG)
    game.process.wait(30)
    check('ended while suspended: nothing is left of it', done.returncode == 0 and not group.exists()
          and not (game.out / 'saved').exists() and game.record() is None, done.stderr)

    game = Native(session, binaries, programs, boxed).begin()
    group = game.cgroup()
    assert game.suspend().returncode == 0
    done = game.ferestre('end', SLUG)
    game.process.wait(30)
    check('resumed and closed: it saves', done.returncode == 0 and (game.out / 'saved').exists() and not group.exists(),
          done.stderr)

    game = Native(session, binaries, programs, boxed).begin()
    group = game.cgroup()
    game.stop()
    check('Stop closes its window, and it saves', (game.out / 'saved').exists() and not group.exists())

    game = Native(session, binaries, programs, boxed).begin()
    group = game.cgroup()
    (game.out / 'deaf').touch()
    game.process.send_signal(signal.SIGTERM)
    time.sleep(1)
    assert game.beat() and group.exists()
    game.process.send_signal(signal.SIGTERM)
    start = time.monotonic()
    game.process.wait(30)
    check('one that does not close is ended by a second Stop', time.monotonic() - start < 5 and not group.exists())


def wakes_from_the_taskbar(check, session, binaries, programs, boxed):
    game = Native(session, binaries, programs, boxed).begin()
    assert game.suspend().returncode == 0
    session.kwin('workspace.activeWindow = game(); tell(true)')
    check('choosing its window wakes it', not (lacks := game.lacks()), lacks)
    wait(lambda: game.record()['suspended-at'] is None, 'its launch puts the record right')
    assert game.suspend().returncode == 0
    session.kwin('game().closeWindow(); tell(true)')
    game.process.wait(30)
    check('closed from the taskbar while it stands still, it saves', (game.out / 'saved').exists())


def cannot_hide_the_window(check, session, binaries, programs, boxed):
    """A failed early hide must not be mistaken for the player waking the game."""
    game = Native(session, binaries, programs, boxed).begin()
    path = session.run_dir / f"ferestre-game-{game.record()['id']}.scope-hide.js"
    path.mkdir()
    try:
        done = game.suspend()
    finally:
        path.rmdir()
    check('KWin could not hide the window and the game still runs',
          done.returncode == 1 and f'writing {path}' in done.stderr
          and 'its window came back' not in done.stderr and game.runs(), done.stderr)
    done = game.suspend()
    check('it can be suspended once the script can be written',
          done.returncode == 0 and game.stands_still(), done.stderr)
    game.resume()
    game.stop()


def refuses_with_a_browser(check, session, binaries, programs, boxed):
    """It would stop with the game, and may have work of the player's in it."""
    game = Native(session, binaries, programs, boxed).begin()
    os.kill(game.pid, signal.SIGUSR1)
    wait(lambda: session.kwin("tell(workspace.windowList().some(w => w.caption === 'Website'))"), 'the browser')
    done = game.suspend()
    check('with a browser beside it the game is not suspended', done.returncode == 1 and 'Close firefox first' in done.stderr
          and game.runs(), done.stderr)
    os.kill(game.find('firefox'), signal.SIGTERM)
    wait(lambda: not game.find('firefox'), 'the browser ends')
    done = game.suspend()
    check('without it, it is', done.returncode == 0 and game.stands_still(), done.stderr)
    game.resume()
    if boxed:       # The browser would end with the sandbox.
        game.stop()
        return
    os.kill(game.pid, signal.SIGUSR1)
    wait(lambda: session.kwin("tell(workspace.windowList().some(w => w.caption === 'Website'))"), 'the browser')
    start = time.monotonic()
    game.stop()
    browser = game.find('firefox')
    check('Stop closes the game, which saves, and leaves the browser', (game.out / 'saved').exists() and browser
          and not game.find() and time.monotonic() - start < 10, (browser, time.monotonic() - start))
    os.kill(browser, signal.SIGTERM)
    wait(lambda: not game.find('firefox'), 'the browser ends')


def says_what_it_waits_for(check, session, binaries, programs, boxed):
    """A game that starts, and a program that may be none."""
    game = Native(session, binaries, programs, boxed, body='while [ ! -e "$HOME/goes-on" ]; do sleep .05; done')
    (game.home / 'goes-on').unlink(missing_ok=True)
    with open(session.root / 'run.log', 'ab') as log:
        game.process = subprocess.Popen([game.cli, 'run', PRODUCT], env=session.env, stdin=subprocess.DEVNULL,
                                        stdout=log, stderr=log, start_new_session=True)
    wait(lambda: (r := game.record()) and r['cgroup'], 'its record')
    done = game.suspend()
    check('a game without a window yet is still starting', done.returncode == 1 and 'still starting' in done.stderr,
          done.stderr)
    (game.home / 'goes-on').touch()
    game.seen()
    done = game.suspend()
    check('once it has one it is suspended', done.returncode == 0, done.stderr)
    game.resume()
    game.stop()


def is_killed_while_suspended(check, session, binaries, programs, boxed):
    """In a sandbox what is around it stays: that cannot go on, and the game is started again."""
    log = session.root / 'run.log'
    ended = 'was ended while suspended'
    # Its launch looks once a second, and drops what nobody wants: the resume can be too late.
    for _ in range(5 if boxed else 1):
        game = Native(session, binaries, programs, boxed).begin()
        assert game.suspend().returncode == 0
        before, was = game.pid, len(log.read_text())
        (game.out / 'pid').unlink()
        os.kill(before, signal.SIGKILL)
        if not boxed:
            game.process.wait(30)
            said = log.read_text()[was:]
            check('killed while suspended, with nothing left of it: the player is told', ended in said
                  and game.record() is None, said)
            return
        if game.resume().returncode == 0:
            break
        game.process.wait(30)
        assert ended in log.read_text()[was:]
    wait(lambda: (game.out / 'pid').exists() and game.find() not in (None, before), 'it starts again', limit=40)
    game.seen()
    check('killed while suspended: it is started again', not (lacks := game.lacks()), lacks)
    said = log.read_text()[was:]
    check('and the player is told', 'was started again' in said, said)
    game.stop()


def outlives_its_launch(check, session, binaries, programs, boxed):
    game = Native(session, binaries, programs, boxed).begin()
    assert game.suspend().returncode == 0
    game.process.kill()
    game.process.wait()
    check('it stays suspended without its launch', game.stands_still() and game.suspended()[0] == [NAME])
    done = game.resume()
    check('and goes on', done.returncode == 0 and not (lacks := game.lacks()), done.stderr)
    game.ferestre('end', '--without-saving', SLUG)
    wait(lambda: not game.find(), 'it ends')
    game.suspended()


def is_told_the_time(check, session, binaries, programs, boxed):
    """What cannot be kept from a game: its clocks have gone on."""
    game = Native(session, binaries, programs, boxed).begin()
    assert game.suspend().returncode == 0
    time.sleep(3)
    game.resume()
    game.runs()
    jumps = [int(jump) for jump in (game.out / 'jumps').read_text().split()]
    check('the game sees the pause as one jump of its clock', len(jumps) == 1 and jumps[0] >= 3000, jumps)
    game.stop()


def has_its_picture(check, session, binaries, programs, boxed):
    """Over a game that fills its screen, as it goes, and none once it is back."""
    script(session.root / 'bin/overlay', f"""#!/bin/sh
export LIBGL_ALWAYS_SOFTWARE=1 GSK_RENDERER=cairo GTK_A11Y=none
exec {binaries}/ferestre-overlay "$@"
""")
    game = Native(session, binaries, programs, boxed, body='export FULLSCREEN=1')
    # It is drawn without a graphics card here.
    session.env.update(FERESTRE_OVERLAY=str(session.root / 'bin/overlay'), FERESTRE_COVER_PATIENCE_MS='8000')
    game.begin()

    def covers():
        done = subprocess.run(['pgrep', '-f', 'ferestre-overlay --cover'], stdout=subprocess.PIPE, text=True)
        return [int(pid) for pid in done.stdout.split()]

    def shows_it(what):
        """Do `what`, and whether the picture was over the game meanwhile."""
        done = subprocess.Popen([game.cli, what, SLUG], env=session.env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        seen = False
        while done.poll() is None:
            seen |= session.kwin(f'const own = {json.dumps(covers())}; '
                                 'tell(Array.from(workspace.stackingOrder).some(w => own.includes(w.pid)))')
        return seen, done.returncode, done.stderr.read()
    seen, code, error = shows_it('suspend')
    picture = game.record()['picture']
    check('its picture is over it as it is suspended, and is kept', seen and code == 0 and picture
          and Path(picture).stat().st_size > 0, (seen, picture, error))
    _, code, error = shows_it('resume')
    # It has little memory, so it may be back before a picture is there.
    gone = 'const own = {}; tell(!Array.from(workspace.stackingOrder).some(w => own.includes(w.pid)))'
    wait(lambda: session.kwin(gone.format(json.dumps(covers()))), 'the picture goes', limit=10)
    check('it comes back, and the picture is gone', code == 0 and not (lacks := game.lacks())
          and not Path(picture).exists() and game.record()['picture'] is None, error)
    game.stop()


def is_shown_to_run(check, session, binaries, programs):
    """In the window: a sandbox takes from the game all that it was known by there."""
    import suspend_window
    s = suspend_window.accessible(session)
    game = Native(session, binaries, programs, True)
    window = session.start('window', [str(binaries / 'ferestre-gui')])
    app = s.find_app(window.pid, time.monotonic() + 20)
    frame = s.wait_for(app, lambda root: next(iter(s.find_all(root, role='frame')), None), 'the window',
                       time.monotonic() + 20)
    s.select_in_list(frame, 'My Library')
    s.click_named(frame, f'{NAME} · Play')
    # What the row in the sidebar says is on the card too.
    s.wait_for(frame, lambda root: s.find_all(root, name='Starting'), 'its card', time.monotonic() + 20)
    game.seen()
    started = time.monotonic()
    s.wait_for(frame, lambda root: s.find_all(root, name='Running'), 'its card says that it runs',
               time.monotonic() + 20)
    check('the card of a game in a sandbox says that it runs', True)
    print(f'   measured: {time.monotonic() - started:.1f} s after its window', flush=True)
    game.ferestre('end', '--without-saving', SLUG)
    window.terminate()
    window.wait(10)


TESTS = (has_its_picture, leaves_the_sound_of_others_alone, is_listed_with_its_memory, changes_places_with_another,
         ends_as_the_player_wants, wakes_from_the_taskbar, refuses_with_a_browser, cannot_hide_the_window,
         says_what_it_waits_for,
         is_killed_while_suspended, outlives_its_launch, is_told_the_time)


def run(check, session, binaries, only=None):
    give_it_a_speaker(session)
    programs = build(session.root)
    wanted = only and only.split(',')
    for boxed in (False, True):
        print(f'-- {"in a sandbox" if boxed else "on its own"}', flush=True)
        if not wanted:
            is_suspended_and_resumed(check, session, binaries, programs, boxed).stop()
        for test in TESTS:
            if not wanted or test.__name__ in wanted:
                test(check, session, binaries, programs, boxed)
    if not wanted or is_shown_to_run.__name__ in wanted:
        is_shown_to_run(check, session, binaries, programs)
