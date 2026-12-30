"""Suspended games that cannot go on: part of `tests/suspend_session.py --lost`.

The stand-in game is suspended, and then something is done to what is left of it, or it
does not go on by itself. It has to be started again then, once and by itself, and the
player has to be told. What passes must not lead to that, nor what the player ended.
"""
import fcntl
import json
import os
from pathlib import Path
import random
import signal
import subprocess
import sys
import time

from suspend_session import NAME, ON, PRODUCT, SLUG, wait

STILL = 3
AGAIN = 'could not be resumed, so it was started again. Progress since its last save is lost.'
ROUNDS = 40
KILLED = 12


class Desktop:
    """Shows notifications: it writes down what is asked, and presses the buttons."""

    def __init__(self, session):
        self.session = session
        self.asked, self.press = session.root / 'asked', session.root / 'press'
        self.asked.write_text('')
        self.process = session.start('desktop', [sys.executable, __file__, str(self.asked), str(self.press)])
        wait(lambda: 'here' in self.asked.read_text(), 'the desktop shows notifications')

    def lines(self):
        return [json.loads(line) for line in self.asked.read_text().splitlines()]

    def questions(self):
        return [it for it in self.lines() if 'title' in it]

    def forget(self):
        self.asked.write_text('')
        self.press.unlink(missing_ok=True)
        (self.session.root / 'notified').write_text('')

    def answer(self, key):
        self.press.write_text(key)
        wait(lambda: not self.press.exists(), 'the button is pressed')

    def told(self):
        """What was said without a question: title and text."""
        lines = (self.session.root / 'notified').read_text().splitlines()
        return [' '.join(lines[at + 3:at + 5]) for at, line in enumerate(lines) if line == 'Ferestre']


def show_notifications(asked, press):
    from gi.repository import Gio, GLib
    xml = """<node><interface name="org.freedesktop.Notifications">
      <method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
        <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
      <method name="CloseNotification"><arg type="u" direction="in"/></method>
      <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
      <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
    </interface></node>"""
    last = 0

    def say(what):
        with open(asked, 'a') as out:
            out.write(json.dumps(what) + '\n')

    def called(bus, sender, path, interface, method, given, call):
        nonlocal last
        given = given.unpack()
        if method == 'Notify':
            last += 1
            say({'id': last, 'title': given[3], 'text': given[4], 'buttons': given[5], 'hints': given[6],
                 'stays': given[7] == 0})
            call.return_value(GLib.Variant('(u)', (last,)))
        else:
            say({'closed': given[0]})
            call.return_value(None)

    def pressed():
        if os.path.exists(press):
            key = open(press).read()
            os.unlink(press)
            bus.emit_signal(None, '/org/freedesktop/Notifications', 'org.freedesktop.Notifications', 'ActionInvoked',
                            GLib.Variant('(us)', (last, key)))
        return True

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    bus.register_object('/org/freedesktop/Notifications', Gio.DBusNodeInfo.new_for_xml(xml).interfaces[0], called)
    Gio.bus_own_name_on_connection(bus, 'org.freedesktop.Notifications', 0, lambda *_: say({'here': True}), None)
    GLib.timeout_add(100, pressed)
    GLib.MainLoop().run()


class Lost:
    def __init__(self, check, session, binaries, launch):
        self.check, self.session, self.binaries, self.Launch = check, session, binaries, launch
        self.desktop = Desktop(session)

    def suspended(self, habit='', bar=False, backend='wayland', **env):
        launch = self.Launch(self.session, self.binaries, backend, bar=bar).like(habit)
        (launch.out / 'saved').unlink(missing_ok=True)
        launch.begin(FERESTRE_SUSPEND_STILL_S=str(STILL), **env)
        # So that it is known how it is when it goes on.
        time.sleep(11 if habit.startswith(('hangs', 'is busy', 'waits')) else .5)
        launch.put_aside()
        time.sleep(1.2)
        self.desktop.forget()
        return launch

    def is_started_again(self, launch, what, why, launched_by=None):
        """`launch` has another game now, one, and the player was told so once."""
        old, group = launch.pid, launch.old_group
        wait(lambda: (launch.out / 'pid').read_text() not in ('', str(old)), f'a new game ({what})', limit=40)
        launch.seen()
        record = wait(launch.record, 'its record')
        self.check(f'{what}: it is started again', launch.runs() and launch.pid != old)
        self.check(f'{what}: nothing is left of the old one', not group.exists() and not Path(f'/proc/{old}').exists()
                   and record['suspended-at'] is None and record['lost'] is None, record)
        run = launched_by or launch.process.pid
        self.check(f'{what}: by its launch', record['run'] == run and not launch.files(), record['run'])
        scripts = self.session.kwin('tell(1)', fail=False)
        told = self.desktop.told()
        self.check(f'{what}: the player is told once', scripts == 1 and len(told) == 1
                   and f'{NAME} {AGAIN}' in told[0] and why in told[0], told)

    def ends(self, launch):
        launch.ferestre('end', '--without-saving', SLUG)
        launch.process.wait(20)


def files(launch):
    """The files without a name that its launch holds."""
    found = []
    for fd in Path(f"/proc/{launch.record()['run']}/fd").iterdir():
        try:
            link = os.readlink(fd)
        except OSError:
            continue
        if link.endswith(' (deleted)') and '/#' in link:
            found.append(fd)
    return found


def damage(launch):
    for fd in launch.files():
        with open(fd, 'r+b', 0) as file:
            size = file.seek(0, 2)
            for at in range(0, size, 1 << 20):
                file.seek(at)
                file.write(b'damaged!')


def empty(launch):
    for fd in launch.files():
        os.truncate(fd, 0)


def its_file_is_damaged(lost):
    for what, do, why in (('damaged', damage, 'is damaged'), ('gone', empty, 'can no longer be read')):
        launch = lost.suspended()
        launch.old_group = launch.cgroup()
        assert launch.files()
        do(launch)
        with launch.stranger():
            started = time.monotonic()
            done = launch.ferestre('resume', SLUG)
            took = time.monotonic() - started
            lost.check(f'what is saved is {what}: the resume says so', done.returncode == 0 and AGAIN in done.stderr
                       and why in done.stderr, done.stderr)
        print(f'   measured: {took:.1f} s until the new one runs', flush=True)
        lost.is_started_again(launch, f'what is saved is {what}', why)
        lost.check('and is suspended and resumed as before', launch.put_aside()
                   and launch.ferestre('resume', SLUG).returncode == 0 and launch.runs())
        lost.ends(launch)


def is_woken_from_the_taskbar(lost):
    launch = lost.suspended()
    launch.old_group = launch.cgroup()
    damage(launch)
    lost.session.kwin('game().minimized = false; tell(true)')
    lost.is_started_again(launch, 'brought back from the taskbar', 'is damaged')
    lost.ends(launch)


def kill_its_holder(launch):
    # What would put its memory back without it as well.
    keepers = [pid.name for pid in Path('/proc').iterdir() if pid.name.isdigit()
               and (pid / 'comm').exists() and (pid / 'comm').read_text().startswith('gk')]
    assert keepers and launch.files()
    for pid in keepers:
        os.kill(int(pid), signal.SIGKILL)
    launch.process.kill()
    launch.process.wait()


def its_holder_is_killed(lost):
    launch = lost.suspended(DRI_PRIME='1')
    launch.old_group = launch.cgroup()
    kill_its_holder(launch)
    done = launch.ferestre('resume', SLUG, SDL_AUDIODRIVER='dummy', PROTON_LOG='1')
    lost.check('its launch was killed: the resume says so', done.returncode == 0 and AGAIN in done.stderr, done.stderr)
    launch.seen()
    run = launch.record()['run']
    command = Path(f'/proc/{run}/cmdline').read_bytes().split(b'\0')[1:3]
    lost.check('its launch was killed: there is another like it', command == [b'run', PRODUCT.encode()], command)
    env = Path(f'/proc/{run}/environ').read_bytes().split(b'\0')
    lost.check('its launch was killed: with what the first one was started with, and nothing of the resume',
               b'DRI_PRIME=1' in env and not any(it.startswith((b'SDL_AUDIODRIVER=', b'PROTON_LOG=')) for it in env))
    lost.is_started_again(launch, 'its launch was killed', 'kept its memory was ended', run)
    launch.ferestre('end', '--without-saving', SLUG)
    wait(lambda: not Path(f'/proc/{run}').exists(), 'the new launch ends')


def a_part_of_it_is_killed(lost):
    launch = lost.suspended()
    launch.old_group = launch.cgroup()
    # Its launch looks once a second, and drops what nobody wants.
    helper = next(pid for pid in launch.processes() if pid != launch.pid)
    resume = launch.resume()
    os.kill(helper, signal.SIGKILL)
    said = resume.communicate(timeout=60)[1]
    lost.check('a part of it was killed: the resume says so', resume.returncode == 0, said)
    if AGAIN in said:
        lost.is_started_again(launch, 'a part of it was killed', 'part of it was ended')
    lost.ends(launch)


def is_killed_while_nobody_asks(lost):
    """Suspended and without its launch, it is killed while others look at the list of games. What
    is killed stops being frozen, which looks as if the player had brought it back."""
    ends = {}
    for number in range(KILLED):
        what = ('killed', 'stopped by systemd')[number % 2]
        launch = lost.suspended()
        group = launch.cgroup()
        launch.process.kill()
        launch.process.wait()
        said = lost.session.root / 'said'
        said.write_text('')
        looks = [subprocess.Popen(['sh', '-c', 'while [ ! -e "$1/enough" ]; do "$0" suspended; done >>"$1/said" 2>&1',
                                   str(launch.cli), str(lost.session.root)], env=lost.session.env) for _ in range(4)]
        time.sleep(random.uniform(.1, .5))
        if number % 2:
            # As at a sign-out, where systemd lets it run to end it.
            lost.session.call('systemctl', '--user', 'stop', group.name)
        else:
            (group / 'cgroup.kill').write_text('1')
        wait(lambda: launch.record() is None, 'its record goes')
        time.sleep(2)
        (lost.session.root / 'enough').touch()
        for look in looks:
            look.wait(20)
        (lost.session.root / 'enough').unlink()
        text, record = said.read_text(), launch.record()
        if record:
            launch.ferestre('end', '--without-saving', SLUG)
        how = 'started again' if record or AGAIN in text else f"told {text.count('has ended since')} times"
        ends[what, how] = ends.get((what, how), 0) + 1
    seen = ', '.join(f'{what} {how}: {count}' for (what, how), count in sorted(ends.items()))
    print(f'   measured: {seen}', flush=True)
    lost.check('one that is ended while nobody asks for it is told to be lost once, and not started again',
               {how for _, how in ends} == {'told 1 times'}, seen)


def is_killed_at_any_moment(lost):
    """Whatever dies while it is resumed, a game runs in the end, and only one."""
    ends = {}
    chance = random.Random(7)
    for number in range(ROUNDS):
        launch = lost.suspended()
        old, group = launch.pid, launch.cgroup()
        what = ('launch', 'game', 'all of it', 'resume')[number % 4]
        resume = launch.resume()
        time.sleep(chance.uniform(0, .9))
        if what == 'launch':
            launch.process.kill()
            launch.process.wait()
        elif what == 'game':
            try:
                os.kill(old, signal.SIGKILL)
            except ProcessLookupError:
                pass
        elif what == 'all of it' and group.exists():
            (group / 'cgroup.kill').write_text('1')
        elif what == 'resume':
            resume.kill()
        said = resume.communicate(timeout=90)[1]
        if what == 'resume':
            again = launch.ferestre('resume', SLUG)
            assert again.returncode == 0 or 'is not suspended' in again.stderr, again.stderr

        def games():
            found = []
            for pid in Path('/proc').iterdir():
                try:
                    if pid.name.isdigit() and b'StandIn.exe' in (pid / 'cmdline').read_bytes().split(b'\0')[0]:
                        found.append(int(pid.name))
                except OSError:
                    pass
            return found
        try:
            wait(lambda: [str(pid) for pid in games()] == [(launch.out / 'pid').read_text()] and launch.runs(),
                 'a game runs', limit=30)
            now = games()[0]
            how = 'goes on' if now == old else 'started again'
        except AssertionError:
            told = ' '.join(lost.desktop.told())
            assert not games() and 'was ended while suspended' in told, (what, games(), told, said)
            how = 'was ended before'
        ends[what, how] = ends.get((what, how), 0) + 1
        told = [it for it in lost.desktop.told() if AGAIN in it]
        assert len(told) == (how == 'started again'), (what, how, told, said)
        launch.pid = int((launch.out / 'pid').read_text())
        if games():
            wait(lambda: (r := launch.record()) and r['cgroup'], 'its record names the scope')
            done = launch.ferestre('end', '--without-saving', SLUG)
            assert done.returncode == 0, (what, how, done.stderr, said)
        wait(lambda: not games() and launch.record() is None, 'it ends')
        launch.process.wait(20)
    seen = ', '.join(f'{what} {how}: {count}' for (what, how), count in sorted(ends.items()))
    lost.check(f'{ROUNDS} times killed at any moment of a resume', sum(ends.values()) == ROUNDS)
    print(f'   measured: {seen}', flush=True)


def it_hangs(lost):
    launch = lost.suspended('hangs')
    launch.old_group = launch.cgroup()
    lost.check('one that hangs is resumed', launch.ferestre('resume', SLUG).returncode == 0)
    asked = wait(lost.desktop.questions, 'the player is asked', limit=30)[0]
    lost.check('nobody counts its pictures: the player is asked', asked['stays'] and asked['hints']['urgency'] == 2
               and asked['buttons'] == ['wait', 'Wait', 'again', 'Start again'] and NAME in asked['title'], asked)
    lost.desktop.answer('wait')
    time.sleep(STILL + 1)
    lost.check('it is let alone for longer then', len(lost.desktop.questions()) == 1 and not launch.gone())
    wait(lambda: len(lost.desktop.questions()) == 2, 'and asked again', limit=30)
    lost.desktop.answer('again')
    lost.is_started_again(launch, 'the player does not want to wait', 'lost')
    lost.ends(launch)

    # The windows of an X11 game can be asked whether it hears.
    launch = lost.suspended('hangs draws', bar=True, backend='x11')
    launch.old_group = launch.cgroup()
    launch.ferestre('resume', SLUG)
    lost.is_started_again(launch, 'it draws nothing and does nothing', 'It did nothing any more')
    lost.check('nobody is asked about that', not lost.desktop.questions(), lost.desktop.questions())
    lost.ends(launch)


def is_let_save(lost):
    """One that the player does not wait for has as long to save as when it is stopped."""
    launch = lost.suspended('waits')
    launch.old_group = launch.cgroup()
    launch.ferestre('resume', SLUG)
    wait(lost.desktop.questions, 'the player is asked', limit=30)
    lost.desktop.answer('again')
    lost.is_started_again(launch, 'a game that takes a while to save', 'lost')
    lost.check('it could save before', (launch.out / 'saved').exists())
    lost.ends(launch)


def only_waits_for_the_player(lost):
    """It draws nothing and does nothing, but it lives: a message box, say."""
    for backend in ('x11', 'wayland'):
        launch = lost.suspended('waits draws', bar=True, backend=backend)
        launch.ferestre('resume', SLUG)
        wait(lambda: lost.desktop.questions() or launch.gone(), 'the player is asked', limit=40)
        time.sleep(STILL)
        lost.check(f'a game that waits is not ended without a question ({backend})', not launch.gone()
                   and not (launch.out / 'saved').exists() and not lost.desktop.told()
                   and len(lost.desktop.questions()) == 1, (lost.desktop.lines(), lost.desktop.told()))
        lost.ends(launch)
        lost.check(f'and the question goes with the game ({backend})',
                   any('closed' in it for it in lost.desktop.lines()), lost.desktop.lines())


def it_is_slow(lost):
    launch = lost.suspended(f'is busy {STILL * 4} draws', bar=True)
    pid = launch.pid
    launch.ferestre('resume', SLUG)
    wait(lost.desktop.questions, 'the player is asked', limit=30)
    lost.check('a game that is busy for long is not ended', not launch.gone())
    wait(lambda: any('closed' in it for it in lost.desktop.lines()), 'the question goes', limit=30)
    lost.check('and the question goes as it draws', launch.runs() and int((launch.out / 'pid').read_text()) == pid
               and not lost.desktop.told(), lost.desktop.told())
    lost.ends(launch)


def is_let_alone_behind(lost):
    """A game that is not in front need not draw."""
    launch = lost.suspended('hangs draws', bar=True)
    launch.ferestre('resume', SLUG)
    lost.session.kwin('game().minimized = true; tell(true)')
    time.sleep(STILL * 4)
    lost.check('one that nobody sees is not judged', not launch.gone() and not lost.desktop.questions()
               and not lost.desktop.told(), lost.desktop.lines())
    lost.ends(launch)


def it_crashes(lost):
    launch = lost.suspended('brittle')
    launch.old_group = launch.cgroup()
    launch.ferestre('resume', SLUG)
    lost.is_started_again(launch, 'it crashes as it goes on', 'It crashed as it went on')
    (launch.cgroup() / 'cgroup.kill').write_text('1')
    code = launch.process.wait(30)
    lost.check('a crash after that is one like any other', code != 0 and launch.record() is None
               and len(lost.desktop.told()) == 1, (code, lost.desktop.told()))


def is_closed_by_the_player(lost):
    """Just after a resume. Many games end with an error then, and some do crash."""
    for habit, code in (('sour 1', 1), ('sour 5 closes', 5)):
        launch = lost.suspended(habit)
        launch.ferestre('resume', SLUG)
        time.sleep(2)
        lost.session.kwin('game().closeWindow(); tell(true)')
        ended = launch.process.wait(30)
        time.sleep(1)
        lost.check(f'one that is closed and ends with {code} is not started again', ended == code
                   and (launch.out / 'saved').exists() and launch.gone() and launch.record() is None
                   and not any(AGAIN in it for it in lost.desktop.told()), (ended, lost.desktop.told()))


def the_session_ends(lost):
    """Just after a resume, with KWin still there."""
    launch = lost.suspended('sour 5')
    launch.ferestre('resume', SLUG)
    time.sleep(2)
    lost.session.call('systemctl', '--user', 'stop', 'graphical-session.target')
    try:
        launch.process.wait(30)
        time.sleep(1)
        lost.check('a sign-out does not start it again', launch.gone() and launch.record() is None
                   and not any(AGAIN in it for it in lost.desktop.told()), lost.desktop.told())
    finally:
        lost.session.call('systemctl', '--user', 'start', 'graphical-session.target')


def an_old_question_does_nothing(lost):
    launch = lost.suspended()
    most = launch.cgroup() / 'memory.max'
    most.write_text(str(100 << 20))

    def there():
        closed = [it['closed'] for it in lost.desktop.lines() if 'closed' in it]
        return [it for it in lost.desktop.questions() if it['id'] not in closed]
    for count in (1, 2):
        lost.session.kwin('game().minimized = false; tell(true)')
        wait(lambda: len(lost.desktop.questions()) == count, 'the player is asked', limit=40)
        time.sleep(1)
        assert launch.stands_still()
    lost.check('there is one question, however often it could not go on', len(there()) == 1, lost.desktop.lines())
    most.write_text('max')
    assert launch.ferestre('resume', SLUG).returncode == 0 and launch.runs()
    time.sleep(1)
    lost.check('it goes once the game goes on', not there(), lost.desktop.lines())
    launch.put_aside()
    lost.desktop.answer('again')
    time.sleep(4)
    lost.check('and an answer to it does not touch what was saved since', not launch.gone() and launch.stands_still()
               and launch.files() and not lost.desktop.told(), lost.desktop.told())
    assert launch.ferestre('resume', SLUG).returncode == 0 and launch.verify()
    lost.ends(launch)


def suspending_is_turned_off(lost):
    launch = lost.suspended()
    launch.old_group = launch.cgroup()
    settings = launch.config / 'settings.toml'
    settings.write_text(settings.read_text().replace(ON, ON.replace('true', 'false')))
    damage(launch)
    started = time.monotonic()
    done = launch.ferestre('resume', SLUG)
    took = time.monotonic() - started
    lost.check('with the setting off meanwhile the resume says what it did, and at once', done.returncode == 0
               and AGAIN in done.stderr and took < 40, (took, done.stderr))
    lost.is_started_again(launch, 'with the setting off', 'is damaged')
    refused = launch.ferestre('suspend', SLUG)
    lost.check('and the new one cannot be suspended', refused.returncode == 1 and 'turned off' in refused.stderr,
               refused.stderr)
    launch.process.terminate()
    launch.process.wait(20)


def held_as_it_starts_again(launch):
    """Its launch, stopped at the moment when it has let go of the game. Also whether it is still the old one."""
    file = next((launch.home / '.local/state/ferestre/game-scopes').glob('*.json'))
    damage(launch)
    resume = launch.resume()
    until = time.monotonic() + 40
    while os.path.exists(file):
        assert time.monotonic() < until, 'its record stays'
    os.kill(launch.process.pid, signal.SIGSTOP)
    time.sleep(.05)
    return resume, b'FERESTRE_STARTED_AGAIN' not in Path(f'/proc/{launch.process.pid}/environ').read_bytes()


def is_stopped_as_it_starts_again(lost):
    met = 0
    for _ in range(12):
        launch = lost.suspended()
        resume, is_old = held_as_it_starts_again(launch)
        met += is_old
        launch.process.terminate()
        launch.process.send_signal(signal.SIGCONT)
        resume.communicate(timeout=60)
        launch.process.wait(30)
        time.sleep(.5)
        told = lost.desktop.told()
        assert launch.record() is None and launch.gone() and not any(AGAIN in it for it in told), (is_old, told)
    lost.check('a stop just before the new start is not lost', met >= 2, met)
    print(f'   measured: {met} of 12 came before the new start', flush=True)


def the_player_is_first(lost):
    """Play is pressed while it is started again, and that one wins."""
    claim = lost.session.root / 'games/local-standin-proton/.ferestre-run.lock'

    def is_free():
        with open(claim) as file:
            try:
                return fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB) is None
            except BlockingIOError:
                return False
    for _ in range(10):
        launch = lost.suspended()
        launch.old_group = launch.cgroup()
        old = launch.pid
        resume, is_old = held_as_it_starts_again(launch)
        # A little further, until it has let go of the prefix. Then it takes it again.
        while is_old and not is_free():
            launch.process.send_signal(signal.SIGCONT)
            time.sleep(.0005)
            launch.process.send_signal(signal.SIGSTOP)
            time.sleep(.02)
            is_old = b'FERESTRE_STARTED_AGAIN' not in Path(f'/proc/{launch.process.pid}/environ').read_bytes()
        if is_free():
            break
        launch.process.kill()
        launch.process.wait()
        resume.communicate(timeout=60)
        wait(lambda: launch.gone(), 'it is gone')
    else:
        raise AssertionError('its launch was never held at the right moment')
    first = launch.process
    log = open(lost.session.root / 'run.log', 'ab')
    launch.process = subprocess.Popen([launch.cli, 'run', PRODUCT], env=lost.session.env, stdin=subprocess.DEVNULL,
                                      stdout=log, stderr=log, start_new_session=True)
    wait(lambda: (launch.out / 'pid').read_text() not in ('', str(old)), 'the game of the player')
    first.send_signal(signal.SIGCONT)
    said = resume.communicate(timeout=60)[1]
    code = first.wait(20)
    lost.check('one that the player starts first: the resume says so', resume.returncode == 0 and AGAIN in said, said)
    lost.is_started_again(launch, 'one that the player starts first', 'is damaged')
    lost.check('and the other launch ends without an error', code == 0, code)
    lost.ends(launch)


def memory_is_short(lost):
    launch = lost.suspended()
    most = launch.cgroup() / 'memory.max'
    most.write_text(str(100 << 20))
    done = launch.ferestre('resume', SLUG)
    lost.check('without enough memory it stays suspended', done.returncode == 1 and launch.stands_still()
               and launch.files() and 'free memory' in done.stderr and '--start-again' in done.stderr, done.stderr)
    lost.session.kwin('game().minimized = false; tell(true)')
    asked = wait(lost.desktop.questions, 'the player is asked', limit=30)[0]
    lost.check('and from the taskbar the player is asked', launch.stands_still() and 'free memory' in asked['text']
               and asked['buttons'] == ['retry', 'Try again', 'again', 'Start again without it'], asked)
    most.write_text('max')
    lost.desktop.answer('retry')
    wait(launch.runs, 'it goes on')
    lost.check('trying again helps once there is', launch.verify() and not lost.desktop.told(), lost.desktop.told())
    launch.put_aside()
    lost.desktop.forget()
    launch.old_group = launch.cgroup()
    (launch.cgroup() / 'memory.max').write_text(str(100 << 20))
    done = launch.ferestre('resume', '--start-again', SLUG)
    lost.check('or it is started without what was saved', done.returncode == 0, done.stderr)
    lost.is_started_again(launch, 'the player wants that', 'lost')
    lost.ends(launch)


def the_start_fails_too(lost):
    launch = lost.suspended()
    damage(launch)
    game = lost.session.root / 'games/standin/StandIn.exe'
    game.unlink()
    done = launch.ferestre('resume', SLUG)
    code = launch.process.wait(30)
    told = lost.desktop.told()
    lost.check('one that cannot be started either says why, once', code == 1 and done.returncode == 1 and len(told) == 1
               and 'cannot be started again' in told[0] and 'is its drive mounted' in told[0], (code, told, done.stderr))
    lost.check('and nothing is left of it', launch.record() is None and launch.gone())


def the_player_ends_it(lost):
    for what, do in (('ended', lambda it: it.ferestre('end', '--without-saving', SLUG)),
                     ('asked to close', lambda it: it.ferestre('end', SLUG)),
                     ('stopped', lambda it: it.process.terminate())):
        launch = lost.suspended()
        damage(launch)
        do(launch)
        launch.process.wait(40)
        time.sleep(1)
        lost.check(f'a damaged one that is {what} is not started again', launch.record() is None and launch.gone()
                   and not any(AGAIN in it for it in lost.desktop.told()), lost.desktop.told())


def is_ended_at_any_moment(lost):
    """By the player, while somebody resumes it."""
    rounds, met = 15, 0
    for number in range(rounds):
        launch = lost.suspended()
        lost.desktop.forget()
        resume = subprocess.Popen([launch.cli, 'resume', SLUG], env=lost.session.env, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        time.sleep(random.random() * .4)
        ended = launch.ferestre('end', '--without-saving', SLUG)
        said = resume.communicate(timeout=60)[0]
        met += resume.returncode != 0
        launch.process.wait(30)
        time.sleep(1)       # Another launch would be there by now.
        assert launch.record() is None and launch.gone() and not lost.desktop.told(), (
            number, ended.stderr, said, launch.record(), lost.desktop.told())
    lost.check(f'{rounds} times ended by the player during a resume, and never started again', met, met)


def another_one_stays_suspended(lost):
    launch = lost.suspended()
    launch.describe('other', 'LOCAL-OTHER', 'Other Game', 'local-other')
    log = open(lost.session.root / 'run.log', 'ab')
    other = subprocess.Popen([launch.cli, 'run', 'LOCAL-OTHER'], env=lost.session.env, stdin=subprocess.DEVNULL,
                             stdout=log, stderr=log, start_new_session=True)
    wait((lost.session.root / 'games/other/out/pid').exists, 'the other game runs')
    wait(lambda: launch.ferestre('suspend', 'LOCAL-OTHER').returncode == 0, 'it is suspended')
    launch.old_group = launch.cgroup()
    damage(launch)
    lost.desktop.forget()
    done = launch.ferestre('resume', SLUG)
    lost.check('one of two is started again', done.returncode == 0 and AGAIN in done.stderr, done.stderr)
    lost.check('and the other stays suspended', launch.suspended()[0] == ['Other Game'], launch.suspended())
    launch.ferestre('end', '--without-saving', 'LOCAL-OTHER')
    other.wait(20)
    launch.seen()
    lost.ends(launch)


def how_much_programs_do(lost):
    """Measured for the limits: nothing of it is checked."""
    launch = lost.Launch(lost.session, lost.binaries).like('').begin()
    stat = launch.cgroup() / 'cpu.stat'

    def used():
        return int(stat.read_text().split()[1])
    before, since = used(), time.monotonic()
    time.sleep(10)
    share = (used() - before) / (time.monotonic() - since) / 1e4
    print(f'   measured: a stand-in that draws nothing but beats 50 times a second uses {share:.2f} % of a processor')
    times = []
    for _ in range(8):
        launch.put_aside()
        beat = launch.beat()
        launch.resume()
        group = launch.cgroup() / 'cgroup.events'
        wait(lambda: 'frozen 0' in group.read_text(), 'it is thawed', step=.001)
        thawed = time.monotonic()
        wait(lambda: launch.beat() > beat, 'it goes on', step=.001)
        times.append(1000 * (time.monotonic() - thawed))
    print(f'   measured: its first beat comes {min(times):.0f} to {max(times):.0f} ms after it is thawed', flush=True)
    lost.ends(launch)


def in_the_window(lost, shots):
    """The same with Ferestre's window, which starts and resumes the games, and pictures of it."""
    import suspend_window
    session, desktop = lost.session, lost.desktop
    shots.mkdir(parents=True, exist_ok=True)
    s = suspend_window.accessible(session)
    launch = lost.Launch(session, lost.binaries)
    launch.describe('other', 'LOCAL-OTHER', 'Other Game', 'local-other')
    window = session.start('window', [str(lost.binaries / 'ferestre-gui')])

    def find(test, what, limit=30):
        return s.wait_for(s.find_app(window.pid, time.monotonic() + 20), test, what, time.monotonic() + limit)

    def button(name):
        return lambda root: next(iter(s.find_all(root, role='button', name=name)), None)
    frame = find(lambda root: next(iter(s.find_all(root, role='frame')), None), 'the window')

    def text(part):
        return lambda root: s.find_all(root, name_contains=part)

    def press(name):
        find(button(name), name)
        s.click_named(frame, name)

    def shot(name):
        time.sleep(1)
        suspend_window.screenshot(session, shots / f'{name}.png')

    def front():
        session.kwin("const w = workspace.windowList().filter(w => w.caption.includes('Ferestre'))[0];"
                     'workspace.activeWindow = w; tell(true)')

    def aside():
        launch.put_aside()
        time.sleep(1.5)
        desktop.forget()
        launch.old_group = launch.cgroup()
        front()
        find(button(f'{NAME} · Resume'), 'its card')

    s.select_in_list(frame, 'My Library')
    time.sleep(2)
    press(f'{NAME} · Play')
    launch.seen()
    run = launch.record()['run']
    aside()
    damage(launch)
    shot('1-suspended')
    press(f'{NAME} · Resume')
    lost.is_started_again(launch, 'from the window', 'is damaged', run)
    shot('2-started-again')
    front()
    find(button(f'{NAME} · Return to game'), 'its card')
    shot('3-window-after-it')
    lost.check('no dialog is left to click away', not s.find_all(frame, name_contains='could not')
               and not s.find_all(frame, name_contains='cannot go on'))

    aside()
    most = launch.cgroup() / 'memory.max'
    most.write_text(str(100 << 20))
    press(f'{NAME} · Resume')
    find(text('cannot go on yet'), 'the question')
    lost.check('short of memory: the window asks', launch.stands_still() and not desktop.told())
    shot('4-cannot-go-on-yet')
    most.write_text('max')
    press('Try again')
    wait(launch.runs, 'it goes on')
    lost.check('and trying again helps', launch.verify() and not desktop.told(), desktop.told())
    aside()
    (launch.cgroup() / 'memory.max').write_text(str(100 << 20))
    press(f'{NAME} · Resume')
    find(text('cannot go on yet'), 'the question')
    press('Start again without it')
    lost.is_started_again(launch, 'as asked in the window', 'lost', run)

    aside()
    most = launch.cgroup() / 'memory.max'
    most.write_text(str(100 << 20))
    press(f'{NAME} · Resume')
    find(text('cannot go on yet'), 'the question')
    most.write_text('max')
    assert launch.ferestre('resume', SLUG).returncode == 0 and launch.runs()
    launch.put_aside()
    press('Start again without it')
    find(text('is not suspended as it was'), 'that the question is old')
    lost.check('an old question in the window drops nothing', launch.stands_still() and launch.files())
    press('Later')

    other = session.root / 'games/other/out/beat'
    press('Other Game · Play')
    wait(other.exists, 'the other game')
    find(button('Other Game · Return to game'), 'its card')
    time.sleep(3)
    front()
    game = session.root / 'games/standin/StandIn.exe'
    game.unlink()
    damage(launch)
    press(f'{NAME} · Resume')
    find(text('cannot be started again'), 'why it is not started')
    shot('5-cannot-start-again')
    lost.check('the window says why it cannot be started, and nobody else', launch.record() is None
               and not desktop.told(), desktop.told())

    def counts():
        before = other.read_text()
        time.sleep(1)
        return other.read_text() != before
    wait(counts, 'the other game goes on', limit=30)
    lost.check('and the game that was suspended for it goes on', launch.suspended()[0] == [], launch.suspended())
    launch.ferestre('end', '--without-saving', 'LOCAL-OTHER')
    window.terminate()
    window.wait(10)
    game.write_text('')


TESTS = (how_much_programs_do, its_file_is_damaged, is_woken_from_the_taskbar, its_holder_is_killed,
         a_part_of_it_is_killed, it_hangs, is_let_save, only_waits_for_the_player, it_is_slow, is_let_alone_behind,
         it_crashes, is_closed_by_the_player, the_session_ends, memory_is_short, an_old_question_does_nothing,
         suspending_is_turned_off, is_stopped_as_it_starts_again, the_player_is_first, the_start_fails_too, the_player_ends_it, is_ended_at_any_moment,
         another_one_stays_suspended, is_killed_while_nobody_asks, is_killed_at_any_moment)


def run(check, session, binaries, launch, only=None, shots=None):
    class Own(launch):
        files = files

        def record(self):
            """Its own, where there is another game."""
            for file in (self.home / '.local/state/ferestre/game-scopes').glob('*.json'):
                try:
                    record = json.loads(file.read_text())
                except FileNotFoundError:   # It has just gone.
                    continue
                if record['product-id'] == PRODUCT:
                    return record
            return None

        def processes(self):
            return [int(pid) for list in self.cgroup().rglob('cgroup.procs') for pid in list.read_text().split()]

        def resume(self):
            return subprocess.Popen([self.cli, 'resume', SLUG], env=self.session.env, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    session.env.update(json.loads(wait(lambda: (file := session.root / 'x11').exists() and file.read_text(), 'Xwayland')))
    lost = Lost(check, session, binaries, Own)
    if shots:
        try:
            return in_the_window(lost, shots)
        except BaseException:
            import suspend_window
            suspend_window.screenshot(session, shots / 'failed.png')
            raise
    wanted = only.split(',') if only else [test.__name__ for test in TESTS]
    for test in TESTS:
        if test.__name__ in wanted:
            print(f'-- {test.__name__}', flush=True)
            test(lost)


if __name__ == '__main__':
    show_notifications(*sys.argv[1:])
