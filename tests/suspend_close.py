"""Ferestre is closed and opened again with games suspended: run by
suspend_session.py --close, in its private session. The window runs as the desktop
starts it, in a service of its own, and its real buttons are pressed.

With --images OLD,NEW both are AppImages: a window of the first one leaves its games
to a window of the second, which has taken its place on the disk."""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import threading
import time

import suspend_native
from suspend_window import CLIENT, ENTER, NAME, OTHER, OTHER_NAME, accessible, screenshot

ESCAPE = 1
NODE = Path('/dev/dri/renderD128')
TESTS_DIR = Path(__file__).resolve().parent
KEEP, END_ONE, END_ALL = 'Keep suspended', 'Close game', 'Close games'
FOLDERS = {NAME: 'standin', OTHER_NAME: 'other'}


def processes(word):
    """Those with this in their command line."""
    found = {}
    for entry in Path('/proc').iterdir():
        if entry.name.isdigit():
            try:
                line = (entry / 'cmdline').read_bytes().replace(b'\0', b' ').decode(errors='replace')
            except OSError:
                continue
            if word in line:
                found[int(entry.name)] = line.strip()
    return found


def group_of(pid):
    try:
        return Path(f'/proc/{pid}/cgroup').read_text().strip().rsplit('/', 1)[-1]
    except OSError:
        return ''


def is_there(pid):
    """One that has ended can stay on the list for a while."""
    try:
        return ') Z ' not in Path(f'/proc/{pid}/stat').read_text()
    except OSError:
        return False


class Desktop:
    """The session, its games and the window."""

    def __init__(self, check, session, binaries, shots, Launch):
        self.check, self.session, self.binaries, self.shots = check, session, binaries, shots
        self.s = accessible(session)
        self.launch = Launch(session, binaries, settings='[suspend-games]\nenabled = true\nto = "disk"\n')
        self.launch.describe('other', OTHER, OTHER_NAME, 'local-other')
        self.settings = self.launch.config / 'settings.toml'
        (session.root / 'client/xodus-cli').write_text(CLIENT)
        tools = session.root / 'runtime/files/bin'
        # What a stop asks through: Wine's taskkill, which each game hears by its prefix.
        (tools / 'wine').write_text(f'''#!/bin/sh
[ "$1" = taskkill ] || exit 0
for folder in {session.root}/games/*; do
    case "$(tr '\\0' '\\n' < /proc/$(cat $folder/out/pid)/environ | grep ^WINEPREFIX=)" in
    WINEPREFIX=$WINEPREFIX) kill -TERM $(cat $folder/out/pid);; esac
done
''')
        (tools / 'wineserver').write_text('#!/bin/sh\nexit 0\n')
        for tool in ('wine', 'wineserver'):
            (tools / tool).chmod(0o755)
        # A lock on sleep that ends with what it runs, as the real one does.
        inhibit = session.root / 'bin/systemd-inhibit'
        inhibit.write_text('#!/bin/sh\nwhile [ "${1#--}" != "$1" ]; do shift; done\nexec "$@"\n')
        self.scopes = self.launch.home / '.local/state/ferestre/game-scopes'
        # What a service needs here, for the guard before a shutdown to be one as well.
        for unit in ('basic.target', 'shutdown.target'):
            (session.root / 'units' / unit).write_text('[Unit]\nDefaultDependencies=no\n')
        session.call('systemctl', '--user', 'daemon-reload')
        self.count, self.keyboard, self.program = 0, None, binaries / 'ferestre-gui'
        self.loaded = None      # See `Loaded`.

    # The window.

    def open(self, program=None):
        """As Plasma does: in a service that lasts as long as anything in it."""
        self.count += 1
        self.unit = f'app-io.github.icex.ferestre@{self.count:032x}.service'
        command = ['systemd-run', '--user', '--quiet', '--collect', '--service-type=simple', '--slice=app.slice',
                   '--property=ExitType=cgroup', '--property=PartOf=graphical-session.target',
                   f'--unit={self.unit}']
        for stream in ('StandardOutput', 'StandardError'):
            command.append(f'--property={stream}=append:{self.session.root}/window.log')
        command += [f'--setenv={name}' for name in self.session.env]
        done = self.session.call(*command, '--', program or self.program)
        assert done.returncode == 0, done.stderr
        self.pid = int(self.session.call('systemctl', '--user', 'show', '--value', '--property=MainPID',
                                         self.unit).stdout)
        until = time.monotonic() + 30
        while 'ferestre-gui' not in os.readlink(f'/proc/{self.pid}/exe') and time.monotonic() < until:
            time.sleep(.02)
        app = self.s.find_app(self.pid, time.monotonic() + 30)
        self.frame = self.s.wait_for(app, lambda root: next(iter(self.s.find_all(root, role='frame')), None),
                                     'the window', time.monotonic() + 30)
        self.s.select_in_list(self.frame, 'My Library')
        time.sleep(2)       # The cards are drawn anew once the account is known.
        return self

    def wait(self, test, what, limit=30):
        return self.s.wait_for(self.frame, test, what, time.monotonic() + limit)

    def button(self, name):
        return next(iter(self.s.find_all(self.frame, role='button', name=name)), None)

    def has(self, name):
        return self.wait(lambda _: self.button(name), name)

    def text(self, part):
        return self.wait(lambda root: self.s.find_all(root, name_contains=part), part)

    def press(self, name):
        self.has(name)
        self.s.click_named(self.frame, name)

    def in_front(self, title='Ferestre'):
        self.session.kwin("const w = workspace.windowList().filter(w => w.caption.includes('" + title + "'))[0];"
                          "if (w) { w.minimized = false; workspace.activeWindow = w; } tell(true)")

    def key(self, code):
        if not self.keyboard:
            sys.path.insert(0, str(Path(__file__).parent / 'overlay'))
            from wayland_input import KWinInput
            self.keyboard = KWinInput(str(self.session.run_dir / 'suspend-test'))
        self.in_front()
        time.sleep(.5)
        self.keyboard.key(code, True)
        time.sleep(.05)
        self.keyboard.key(code, False)
        time.sleep(.3)

    def ask_to_close(self):
        self.session.kwin("workspace.windowList().filter(w => w.caption.includes('Ferestre'))[0].closeWindow();"
                          "tell(true)")

    def is_open(self):
        return is_there(self.pid)

    def has_closed(self, limit=20):
        until = time.monotonic() + limit
        while self.is_open() and time.monotonic() < until:
            time.sleep(.05)
        return not self.is_open()

    def kill(self, how=signal.SIGKILL):
        os.kill(self.pid, how)
        assert self.has_closed(), 'the window stays'

    def stop_unit(self):
        """What a system monitor's "Quit application" does, or the system as memory runs out."""
        self.session.call('systemctl', '--user', 'stop', self.unit)

    def shot(self, name):
        time.sleep(.5)
        if self.shots:
            screenshot(self.session, self.shots / f'{name}.png')

    # The games.

    def out(self, name, file):
        return self.session.root / 'games' / FOLDERS[name] / 'out' / file

    def beat(self, name):
        try:
            return int(self.out(name, 'beat').read_text())
        except (OSError, ValueError):
            return 0

    def runs(self, name):
        time.sleep(.2)
        before = self.beat(name)
        time.sleep(.6)
        return self.beat(name) > before

    def is_good(self, name):
        """The checksum of what the game holds in memory."""
        self.out(name, 'verified').unlink(missing_ok=True)
        self.out(name, 'verify').touch()
        self.wait_for(lambda: self.out(name, 'verified').exists(), 'the memory is checked')
        good = self.out(name, 'verified').read_text() == 'good'
        return good and (not self.loaded or self.loaded.is_good(name))

    def wait_for(self, test, what, limit=20):
        until = time.monotonic() + limit
        while not test():
            assert time.monotonic() < until, f'not within {limit} s: {what}'
            time.sleep(.05)

    def records(self):
        found = [json.loads(file.read_text()) for file in self.scopes.glob('*.json')]
        return {record['name']: record for record in found}

    def is_frozen(self, name):
        record = self.records().get(name)
        events = record and Path(record['cgroup'] or '/none') / 'cgroup.events'
        return bool(events) and events.exists() and 'frozen 1' in events.read_text()

    def play(self, name):
        for file in ('beat', 'pid', 'saved'):
            self.out(name, file).unlink(missing_ok=True)
        self.in_front()
        self.press(f'{name} · Play')
        self.wait_for(lambda: self.beat(name) > 5, f'{name} runs')
        self.in_front()
        if not self.loaded or name != NAME:
            # For the window a Linux program in a sandbox goes on starting: it knows a game by its Windows program.
            self.has(f'{name} · Return to game')
        self.wait_for(lambda: self.records()[name]['cgroup'], 'its record')
        if self.loaded:
            self.loaded.is_ready(name)
        time.sleep(1.5)     # The window looks once a second.

    def suspend_both(self):
        """The first by playing the second one, as a player does, and that by a command."""
        self.play(NAME)
        self.play(OTHER_NAME)
        done = self.launch.ferestre('suspend', OTHER)
        assert done.returncode == 0, done.stderr
        self.are_suspended('to begin with')
        self.in_front()
        self.has(f'{NAME} · Resume')
        self.has(f'{OTHER_NAME} · Resume')
        time.sleep(1.5)

    def are_suspended(self, when):
        for name in (NAME, OTHER_NAME):
            assert self.is_frozen(name) and not self.runs(name), f'{name} is not suspended {when}'
        return True

    def end_all(self):
        for slug in ('local-standin', 'local-other'):
            self.launch.ferestre('end', '--without-saving', slug)
        if self.is_open():
            self.kill(signal.SIGTERM)
        self.wait_for(lambda: not processes('StandIn.exe') and not processes('native-game'), 'the games have ended')

    def come_back(self, when):
        """Both, one in place of the other, with what they had."""
        self.press(f'{OTHER_NAME} · Resume')
        self.wait(lambda _: self.runs(OTHER_NAME), f'{OTHER_NAME} goes on')
        self.check(f'{when}: Resume brings one back with all its memory', self.is_good(OTHER_NAME))
        self.in_front()
        self.press(f'{NAME} · Resume')
        self.wait(lambda _: self.runs(NAME), f'{NAME} goes on')
        self.check(f'{when}: the other one takes its place, with all its memory', self.is_good(NAME)
                   and self.is_frozen(OTHER_NAME))

    def end_with_a_save(self, when):
        """One by Resume and close, the one that runs by Stop."""
        self.in_front()
        self.press(f'{OTHER_NAME} · End game')
        self.press('Resume and close it')
        self.wait_for(lambda: self.out(OTHER_NAME, 'saved').exists(), 'it saves')
        self.in_front()
        self.has(f'{OTHER_NAME} · Play')
        self.press(f'{NAME} · Stop')
        self.press('Stop Game')
        self.wait_for(lambda: self.out(NAME, 'saved').exists(), 'it saves')
        self.has(f'{NAME} · Play')
        self.check(f'{when}: Resume and close, and Stop, let the games save', not self.records(), self.records())


def what_is_left(d):
    """All of Ferestre's that runs, by the unit it is in."""
    left = {}
    for pid, line in processes('ferestre').items():
        group = group_of(pid)
        if group.startswith(('app-', 'ferestre-')) and is_there(pid):
            left.setdefault(group, []).append(line[:70])
    return left


def asks_and_keeps(d):
    d.open().suspend_both()
    d.ask_to_close()
    d.text('are suspended')
    d.shot('close-1-question')
    focused = [w.get_name() for w in d.s.find_all(d.frame, role='button')
               if w.get_state_set().contains(d.s.Atspi.StateType.FOCUSED)]
    d.check('the question has three answers, and suggests to keep the games', focused == [KEEP]
            and d.button('Cancel') and d.button(END_ALL), focused)
    d.press('Cancel')
    time.sleep(1)
    d.check('Cancel changes nothing', d.is_open() and d.are_suspended('after Cancel'))
    d.ask_to_close()
    d.text('are suspended')
    d.key(ESCAPE)
    time.sleep(1)
    d.check('nor does Escape', d.is_open() and d.are_suspended('after Escape') and not d.button(KEEP))
    before = d.records()
    d.ask_to_close()
    d.text('are suspended')
    d.key(ENTER)
    d.check('Enter keeps them, and the window closes', d.has_closed() and d.are_suspended('after Enter'))
    time.sleep(3)
    d.check('their records and pictures are as before', d.records() == before)
    left = what_is_left(d)
    d.check('the guard before a shutdown is there, in a service of its own', any(
        group.startswith('app-') and 'guard' in ' '.join(lines) for group, lines in left.items()), left)
    d.check('nothing of the window is left', d.unit not in left and not processes('ferestre-overlay'), left)
    names, _ = d.launch.suspended()
    d.check('`ferestre suspended` lists them', sorted(names) == sorted(FOLDERS), names)

    d.open()
    d.has(f'{NAME} · Resume')
    d.has(f'{OTHER_NAME} · Resume')
    d.shot('close-2-opened-again')
    d.check('a new window shows both as suspended', d.are_suspended('in a new window'))
    about = [w.get_description() for w in d.s.find_all(d.frame, role='button')]
    signs = [text for text in about if text and text.startswith('Resume · ')]
    d.check('also in the sidebar', all(any(f'{name} · Suspended' in sign for sign in signs) for name in FOLDERS), signs)
    for _ in range(5):          # A redraw closes the menu.
        d.press(f'More actions for {NAME}')
        try:
            d.wait(lambda _: d.button('Game details'), 'the menu', limit=2)
            break
        except d.s.Failure:
            continue
    d.press('Game details')
    d.has(f'End game {NAME}')
    texts = ' '.join(text for text in d.s.texts(d.frame) if text)
    freed = 'on the disk' in texts or 'of memory' in texts
    d.shot('close-3-page')
    d.check('its page says where its memory is', freed and 'uspended' in texts, texts[-1500:])
    d.key(1)        # Escape
    d.wait(lambda _: not d.button(f'End game {NAME}'), 'the page is closed')
    time.sleep(1)
    kept = d.settings.read_text()
    d.settings.write_text(kept.replace('[suspend-games]\n', '[suspend-games]\nmost = 2\n'))
    d.come_back('opened again')
    d.end_with_a_save('opened again')
    # The limit counts the ones of an earlier window.
    d.settings.write_text(kept.replace('[suspend-games]\n', '[suspend-games]\nmost = 1\n'))
    d.play(NAME)
    assert d.launch.ferestre('suspend', 'local-standin').returncode == 0
    d.in_front()
    d.has(f'{NAME} · Resume')
    d.ask_to_close()
    d.text('is suspended')
    d.press(KEEP)
    d.has_closed()
    d.open().has(f'{NAME} · Resume')
    d.play(OTHER_NAME)
    done = d.launch.ferestre('suspend', OTHER)
    d.check('a game of an earlier window counts for how many can be suspended', done.returncode != 0
            and '1 game is suspended already' in done.stderr, done.stderr)
    d.settings.write_text(kept)
    d.end_all()


def ends_them_if_told(d):
    d.open().suspend_both()
    d.ask_to_close()
    d.text('are suspended')
    d.press(END_ALL)
    assert d.has_closed(), 'the window stays'
    # Their launches clear up behind them.
    d.wait_for(lambda: not processes('StandIn.exe') and not d.records(), 'both have ended')
    d.check('"Close games" ends them with the window', True)
    d.open().play(NAME)
    assert d.launch.ferestre('suspend', 'local-standin').returncode == 0
    d.has(f'{NAME} · Resume')
    time.sleep(1.5)
    d.ask_to_close()
    d.text('is suspended')
    d.shot('close-4-one')
    d.press(END_ONE)
    assert d.has_closed(), 'the window stays'
    d.wait_for(lambda: not processes('StandIn.exe') and not d.records(), 'it has ended')
    d.check('or the one that there is', True)


def leaves_what_runs(d):
    d.open().play(NAME)
    d.ask_to_close()
    d.text(f'{NAME} is still running')
    d.check('a game that runs is asked about as before', d.button('Keep Open') and d.button('Close')
            and not d.button(KEEP))
    # Not the window's own button, nor a message's.
    answers = d.button('Keep Open').get_parent()
    while not d.s.find_all(answers, role='button', name='Close'):
        answers = answers.get_parent()
    d.s.click(d.s.find_all(answers, role='button', name='Close')[0])
    d.check('and goes on', d.has_closed() and d.runs(NAME))
    assert d.launch.ferestre('suspend', 'local-standin').returncode == 0
    d.check('it can still be suspended', d.is_frozen(NAME))
    d.open().has(f'{NAME} · Resume')
    d.play(OTHER_NAME)
    d.ask_to_close()
    d.text(f'{OTHER_NAME} is still running')
    d.text(f'{NAME} is suspended')
    d.shot('close-5-both')
    d.press(KEEP)
    d.check('with one of each, one goes on and one stays suspended', d.has_closed() and d.runs(OTHER_NAME)
            and d.is_frozen(NAME) and not d.runs(NAME))
    d.end_all()


def outlives_a_crash(d):
    for how, stops in ((signal.SIGKILL, True), (signal.SIGTERM, False)):
        d.open().suspend_both()
        groups = {group_of(it['run']) for it in d.records().values()}
        d.check('what serves a game is not in the unit of the window', d.unit not in groups and len(groups) == 2, groups)
        d.kill(how)
        if stops:
            d.stop_unit()
        time.sleep(2)
        name = how.name + (', and its unit stopped' if stops else '')
        d.check(f'after {name} both are still suspended, with their launches', d.are_suspended(name)
                and all(is_there(it['run']) for it in d.records().values()))
        d.open()
        d.come_back(f'after {name}')
        d.end_all()


def opens_at_once(d):
    """Again and again, as soon as the last window has gone."""
    d.open().suspend_both()
    for _ in range(4):
        d.ask_to_close()
        d.text('are suspended')
        d.press(KEEP)
        assert d.has_closed(), 'the window stays'
        d.open().has(f'{NAME} · Resume')
        d.are_suspended('in the next window')
    d.come_back('closed and opened four times')
    d.end_all()


def warns_without_a_window(d):
    """logind and Plasma are stand-ins: tests/fake_session_end.py."""
    session, root = d.session, d.session.root
    address = f"unix:path={session.run_dir / 'system'}"
    (root / 'system.conf').write_text(
        (root / 'bus.conf').read_text().replace(session.env['DBUS_SESSION_BUS_ADDRESS'], address))
    session.start('system-bus', ['dbus-daemon', '--nofork', f"--config-file={root / 'system.conf'}"])
    d.wait_for((session.run_dir / 'system').exists, 'a system bus')
    before = dict(session.env)
    session.env['DBUS_SYSTEM_BUS_ADDRESS'] = address
    ends = subprocess.Popen([sys.executable, Path(__file__).parent / 'fake_session_end.py', 'plasma'], text=True,
                            env=session.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    said = []
    threading.Thread(target=lambda: said.extend(line.strip() for line in ends.stdout), daemon=True).start()

    def tell(order):
        ends.stdin.write(order + '\n')
        ends.stdin.flush()

    def heard(start):
        return [line for line in said if line.startswith(start)]
    d.wait_for(lambda: heard('ready'), 'the stand-ins')
    session.env['SESSION_MANAGER'] = heard('address')[0].split('|', 1)[1]
    session.call('systemctl', '--user', 'set-environment', f"SESSION_MANAGER={session.env['SESSION_MANAGER']}",
                 f'DBUS_SYSTEM_BUS_ADDRESS={address}', f"AT_SPI_BUS_ADDRESS={session.env['AT_SPI_BUS_ADDRESS']}")
    try:
        d.open().suspend_both()
        d.ask_to_close()
        d.text('are suspended')
        d.press(KEEP)
        assert d.has_closed()
        d.wait_for(lambda: heard('registered') and heard('lock|block'), 'the guard')
        time.sleep(2)
        held = len(heard('lock|block')) - len(heard('unlock|block'))
        d.check('with no window a shutdown is still held up, and both games named', held == 1
                and all(name in heard('lock|block')[-1] for name in FOLDERS), said)
        guard = next(pid for pid in processes('--shutdown-guard') if 'ferestre-gui' in os.readlink(f'/proc/{pid}/exe'))
        tell('save')
        time.sleep(1)
        tell('ask')
        app = d.s.find_app(guard, time.monotonic() + 20)
        frame = d.s.wait_for(app, lambda root: next(iter(d.s.find_all(root, role='frame')), None), 'its window',
                             time.monotonic() + 20)
        d.s.wait_for(frame, lambda root: d.s.find_all(root, name_contains='2 games are suspended'), 'its question',
                     time.monotonic() + 20)
        d.shot('close-6-shutdown')
        d.s.click_named(frame, f'Resume {NAME}')
        d.wait_for(lambda: d.runs(NAME), 'it goes on')
        d.check('and the player is asked, and can go back to a game', d.is_good(NAME) and d.is_frozen(OTHER_NAME)
                and any('True' in line for line in heard('answered')), said)
        d.end_all()
        d.wait_for(lambda: not processes('--shutdown-guard'), 'the guard has ended', limit=10)
        d.check('it ends with the last suspended game', True)
    finally:
        session.call('systemctl', '--user', 'unset-environment', 'SESSION_MANAGER', 'DBUS_SYSTEM_BUS_ADDRESS',
                     'AT_SPI_BUS_ADDRESS')
        session.env.clear()
        session.env.update(before)
        ends.kill()


def is_served(mount):
    """Read: what is known of a file is still told when nobody serves it."""
    try:
        return bool((Path(mount) / 'AppRun').read_bytes())
    except OSError:
        return False


def mounts():
    """Of AppImages. Not one that was stopped by force with the window's unit: nobody serves that."""
    found = [line.split()[1] for line in Path('/proc/self/mounts').read_text().splitlines() if '/.mount_' in line]
    return [mount for mount in found if is_served(mount)]


def from_an_image_to_the_next(d, old, new):
    """`old` is the AppImage that suspends them, `new` the one that has replaced it."""
    image = d.session.root / 'bin/ferestre.AppImage'

    def install(which):
        # As the updater does: another file by the same name.
        part = image.with_suffix('.part')
        shutil.copy(which, part)
        part.chmod(0o755)
        part.rename(image)

    def goes_on(when):
        install(new)
        d.are_suspended(when)
        d.open(image)
        d.has(f'{NAME} · Resume')
        d.has(f'{OTHER_NAME} · Resume')
        d.come_back(when)
        d.end_with_a_save(when)

    def keep():
        d.ask_to_close()
        d.text('are suspended')
        d.press(KEEP)
        d.check('the window closes', d.has_closed())

    # The window of the old one would end them, so it is told to end instead.
    install(old)
    d.open(image).suspend_both()
    d.kill(signal.SIGTERM)
    time.sleep(3)
    install(new)
    d.open(image).has(f'{NAME} · Resume')
    keep()
    goes_on('left by the old AppImage, and kept by the new one')
    d.kill(signal.SIGTERM)

    # What the old one ran beside them is lost with its unit, and the mount that it has noted.
    install(old)
    d.open(image).suspend_both()
    d.kill(signal.SIGTERM)
    d.session.call('systemctl', '--user', 'kill', '--signal=KILL', d.unit)
    d.wait_for(lambda: d.unit not in what_is_left(d), 'the unit of the old window has ended')
    done = d.launch.ferestre('resume', 'local-standin')
    d.wait_for(lambda: d.runs(NAME), 'it was started again', limit=40)
    d.check('a game that the old AppImage has lost is started again', 'started again' in done.stderr, done.stderr)
    d.end_all()

    install(new)
    d.open(image).suspend_both()
    keep()
    time.sleep(3)
    # The lock on sleep looks for its owner every five seconds.
    d.wait_for(lambda: d.unit not in what_is_left(d), 'the rest of the window has ended')
    left = what_is_left(d)
    d.check('nothing of the window is left, nor of its AppImage', d.unit not in left, left)
    goes_on('kept by the new AppImage, which was replaced')
    d.kill(signal.SIGTERM)

    d.open(image).suspend_both()
    d.kill()
    d.stop_unit()
    time.sleep(2)
    goes_on('with the window killed and its AppImage unmounted')
    d.kill(signal.SIGTERM)

    # What puts the memory back then runs from the AppImage of the launch.
    d.open(image).suspend_both()
    keep()
    for record in d.records().values():
        d.check('its memory is in a file', 'moved' in record['memory'], record['memory'])
        os.kill(record['run'], signal.SIGKILL)
    install(new)
    time.sleep(3)
    d.are_suspended('with their launches killed')
    d.open(image)
    d.come_back('with their launches killed')
    d.end_all()

    # As at a sign-out, where only suspended games are left.
    d.open(image).suspend_both()
    keep()
    began = time.monotonic()
    d.session.call('systemctl', '--user', 'stop', 'graphical-session.target')
    d.wait_for(lambda: not processes('StandIn.exe') and not any(
        group.startswith('ferestre-') for group in what_is_left(d)), 'all has ended', limit=60)
    d.check('they end with the desktop, and what serves them too', True)
    print(f'   measured: {time.monotonic() - began:.1f} s until then', flush=True)
    try:
        d.wait_for(lambda: not mounts(), 'no AppImage is mounted', limit=30)
    except AssertionError:
        pass
    d.check('no AppImage stays mounted once its games have ended', not mounts(), mounts())


class Loaded:
    """Both games with what a real one has beside its window: graphics buffers of a stand-in for the driver
    (vram_no_card.c), much normal memory in many mappings and threads (linux_game.c), and, in the one that
    counts as a Windows game, every kind of memory with buffers of /dev/udmabuf (memory_kinds.c). The other one is a
    Linux program in a sandbox. Each program looks at every byte when it is asked."""

    def __init__(self, d):
        self.d, self.sums = d, {}
        self.folder = folder = d.session.root / 'loaded'
        folder.mkdir()
        flags = ['gcc', '-O2', '-Wall', '-Wextra', '-o']
        for name, *more in (('linux_game', '-pthread'), ('memory_kinds', '-pthread'), ('vram_no_card', '-shared', '-fPIC')):
            subprocess.run([*flags, folder / name, TESTS_DIR / f'{name}.c', *more], check=True)
        shutil.copy(folder / 'linux_game', folder / 'libvulkan_radeon.so')
        # Ferestre's own calls for the card go to the stand-in too.
        d.session.env['LD_PRELOAD'] = str(folder / 'vram_no_card')
        for name, slug in FOLDERS.items():
            # The desktop, which has the pictures of the window. It is there for one start of a game.
            serve = f'while true; do rm -f {folder}/{slug}; {folder}/linux_game desktop {folder}/{slug}; done'
            d.session.start(f'desktop-{slug}', ['setpriv', '--pdeathsig', 'KILL', 'sh', '-c', serve], env={'CARD': str(NODE)})
        suspend_native.give_it_a_speaker(d.session)
        game, context = suspend_native.build(d.session.root)
        root, out = d.session.root, d.out(NAME, '')
        inside = self.programs(NAME) + f'exec {game} {out} "{NAME}" /nothing {out} Website\n'
        self.script('in-the-sandbox', inside)
        sandbox = suspend_native.SANDBOX.format(context=context, out=out).rstrip().rstrip('\\')
        self.script('wrapper', f'export MEGABYTES=150\n{sandbox} --share-net --bind {folder} {folder} '
                    f'--dev-bind {NODE} {NODE} {folder}/in-the-sandbox\n')
        recipe = d.launch.config / f'titles/{suspend_native.PRODUCT}.toml'
        recipe.write_text(recipe.read_text().replace('[launch]\n', f'[launch]\nwrapper = ["{folder}/wrapper"]\n'))
        other = root / 'games' / FOLDERS[OTHER_NAME]
        self.script('beside', self.programs(OTHER_NAME, with_buffers=True) + 'wait\n')
        (other / 'draws').write_text(f'setpriv --pdeathsig KILL {folder}/beside\n')

    def script(self, name, text):
        suspend_native.script(self.folder / name, '#!/bin/sh\n' + text)

    def programs(self, name, with_buffers=False):
        folder, says = self.folder, self.d.out(name, '')
        text = (f': > {says}/linux_game\nLD_PRELOAD={folder}/vram_no_card CARD={NODE} DESKTOP={folder}/{FOLDERS[name]} '
                f'setpriv --pdeathsig KILL {folder}/linux_game {says}/linux_game {folder}/libvulkan_radeon.so 150 60 '
                '10000 200 &\n')
        if with_buffers:
            text += (f': > {says}/memory_kinds\nsetpriv --pdeathsig KILL {folder}/memory_kinds {says}/memory_kinds {says} 64 8 '
                     'own-buffers &\n')
        return text

    def said(self, name, program):
        try:
            return self.d.out(name, program).read_text().splitlines()
        except OSError:
            return []

    def of(self, name):
        return ['linux_game', 'memory_kinds'] if name == OTHER_NAME else ['linux_game']

    def is_ready(self, name):
        for program in self.of(name):
            self.d.wait_for(lambda: any(line.startswith('ready') for line in self.said(name, program)),
                            f'{program} of {name} is ready: {self.said(name, program)[-1:]}', limit=60)
        self.sums.pop(name, None)
        assert self.is_good(name)

    def is_good(self, name):
        """Each byte in each program, and the same checksum of all of it as at the start."""
        group = Path(self.d.records()[name]['cgroup']) / 'cgroup.procs'
        for program in self.of(name):
            before = len(self.said(name, program))
            pids = [int(pid) for pid in group.read_text().split()
                    if os.path.basename(os.readlink(f'/proc/{pid}/exe')) == program]
            # The first is the one that looks. Another is its child.
            os.kill(min(pids), signal.SIGUSR1)
            self.d.wait_for(lambda: len(self.said(name, program)) > before, f'{program} of {name} looks', limit=60)
            line = self.said(name, program)[-1]
            if not line.startswith('ok '):
                print(f'   {name}, {program}: {line}', flush=True)
                return False
            if program == 'linux_game':
                found = line.split()[2:]
                if self.sums.setdefault(name, found) != found:
                    print(f'   {name}: checksums {found}, not {self.sums[name]}', flush=True)
                    return False
        return True

    def are_out(self, when):
        """The graphics and the normal memory of both."""
        sizes = {}
        for name, record in self.d.records().items():
            graphics, memory = record['graphics'].get('moved', {}), record['memory'].get('moved', {})
            sizes[name] = graphics.get('bytes', 0) >> 20, memory.get('bytes', 0) >> 20
        self.d.check(f'{when}: the graphics and the normal memory of both is on the disk', len(sizes) == 2 and all(
            graphics > 80 and normal > 250 for graphics, normal in sizes.values()), self.d.records())
        on_card = NODE.stat().st_blocks >> 11
        self.d.check(f'{when}: only the pictures of their windows are left on the card', on_card < 40, on_card)
        print(f'   measured: graphics and normal memory in MB: {sizes}, and {on_card} MB stay on the card', flush=True)


def stays_out_while_closed(d, old=None, new=None):
    """Two games whose graphics and normal memory is out on the disk, while the window is closed, killed with its
    service, and replaced, if it is an AppImage."""
    image = d.session.root / 'bin/ferestre.AppImage'
    program = image if new else None

    def install(which):
        if which:
            part = image.with_suffix('.part')
            shutil.copy(which, part)
            part.chmod(0o755)
            part.rename(image)

    def both_out(when):
        d.suspend_both()
        d.loaded.are_out(when)

    def put_aside(when):
        """The one that runs, so that both are out again."""
        done = d.launch.ferestre('suspend', 'local-standin')
        assert done.returncode == 0, done.stderr
        time.sleep(1.5)
        d.loaded.are_out(when)

    install(new)
    d.open(program)
    both_out('suspended')
    before = d.records()
    d.ask_to_close()
    d.text('are suspended')
    d.press(KEEP)
    assert d.has_closed(), 'the window stays'
    install(new)
    time.sleep(6)
    left = what_is_left(d)
    d.check('kept: nothing of the window is left, and both stand still', d.unit not in left and d.records() == before
            and d.are_suspended('with the window closed'), left)
    d.open(program)
    d.come_back('kept' + (' and replaced' if new else ''))

    for how, stops in ((signal.SIGKILL, True), (signal.SIGTERM, True), (signal.SIGKILL, False)):
        when = how.name + (', service stopped' if stops else '') + (', replaced' if new else '')
        put_aside(when)
        if stops and how == signal.SIGTERM:
            d.stop_unit()       # The service first, as a system monitor or the desktop does.
            assert d.has_closed(), 'the window stays'
        else:
            d.kill(how)
            stops and d.stop_unit()
        install(new)
        time.sleep(3)
        d.check(f'{when}: both still stand still, with their launches', d.are_suspended(when)
                and all(is_there(it['run']) for it in d.records().values()))
        d.open(program)
        d.come_back(when)
    d.end_with_a_save('at the end')

    # Nobody else can bring graphics memory back: such a game is over, and only that one.
    both_out('once more')
    d.ask_to_close()
    d.text('are suspended')
    d.press(KEEP)
    assert d.has_closed(), 'the window stays'
    os.kill(d.records()[NAME]['run'], signal.SIGKILL)
    d.wait_for(lambda: not processes('native-game'), 'it has ended')
    time.sleep(2)
    d.check('one whose launch is killed is over, and the other one stays', d.is_frozen(OTHER_NAME) and not d.runs(OTHER_NAME))
    d.open(program)
    d.has(f'{NAME} · Play')
    d.press(f'{OTHER_NAME} · Resume')
    d.wait(lambda _: d.runs(OTHER_NAME), f'{OTHER_NAME} goes on')
    d.check('which comes back with all its memory', d.is_good(OTHER_NAME))
    d.end_all()

    if old:
        # What the last version has taken off the card, the new one brings back.
        install(old)
        d.open(program).suspend_both()
        moved = {name: 'moved' in record['graphics'] for name, record in d.records().items()}
        d.check('the old AppImage moves the graphics memory of the Windows game', moved[OTHER_NAME], d.records())
        d.kill(signal.SIGTERM)
        time.sleep(3)
        install(new)
        d.open(program)
        d.come_back('left by the old AppImage')
        d.end_with_a_save('left by the old AppImage')


TESTS = (asks_and_keeps, ends_them_if_told, leaves_what_runs, outlives_a_crash, opens_at_once,
         warns_without_a_window)


def run(check, session, binaries, Launch, options):
    shots = Path(options.close)
    shots.mkdir(parents=True, exist_ok=True)
    d = Desktop(check, session, binaries, shots, Launch)
    try:
        if options.no_card:
            d.loaded = Loaded(d)
            return stays_out_while_closed(d, *(Path(image).resolve() for image in (options.images or '').split(',') if image))
        if options.images:
            return from_an_image_to_the_next(d, *(Path(image).resolve() for image in options.images.split(',')))
        chosen = options.only.split(',') if options.only else [test.__name__ for test in TESTS]
        for name in chosen:
            globals()[name](d)
    except BaseException:
        screenshot(session, shots / 'failed.png')
        print(f'   left: {what_is_left(d)}\n   records: {list(d.records())}', flush=True)
        for log in ('window.log',):
            if (session.root / log).exists():
                print(*(session.root / log).read_text(errors='replace').splitlines()[-15:], sep='\n', flush=True)
        raise
