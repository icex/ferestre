"""The launcher's window with a game that is suspended: run by
suspend_session.py --window DIR, in its private session. Presses the real
buttons through AT-SPI and leaves screenshots in DIR."""
import fcntl
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

# Of the keyboard, by Linux's numbers.
ENTER, RIGHT, END, DOWN = 28, 106, 107, 108
NAME = 'Stand-in Game'
OTHER, OTHER_NAME = 'LOCAL-OTHER', 'Other Game'
PLAYER, PLAYER_NAME = '1' * 32, 'Test Player'
# The client of somebody who is signed in.
CLIENT = f'''#!/bin/sh
case "$1" in
account-profiles) echo '{{"schema": 1, "capabilities": ["store-player-accounts"], "default_profile": "{PLAYER}",
    "profiles": [{{"id": "{PLAYER}", "label": "{PLAYER_NAME}", "signed_in": true, "legacy_saves": true,
    "save_namespace": "{'a' * 64}"}}]}}';;
account) echo '{{"gamertag": "{PLAYER_NAME}", "xuid": "1"}}';;
library) echo '{{"items": []}}';;
migrate-accounts) echo '{{}}';;
*) exit 1;;
esac
'''


def screenshot(session, path):
    from PIL import Image
    import gi
    gi.require_version('Gio', '2.0')
    from gi.repository import Gio, GLib
    # By its address: this process may still have the desktop's own bus.
    flags = Gio.DBusConnectionFlags
    bus = Gio.DBusConnection.new_for_address_sync(
        session.env['DBUS_SESSION_BUS_ADDRESS'], flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
    with tempfile.TemporaryFile(dir=session.root) as file:
        fds = Gio.UnixFDList.new()
        handle = fds.append(file.fileno())
        reply, _ = bus.call_with_unix_fd_list_sync(
            'org.kde.KWin', '/org/kde/KWin/ScreenShot2', 'org.kde.KWin.ScreenShot2', 'CaptureWorkspace',
            GLib.Variant('(a{sv}h)', ({}, handle)), None, Gio.DBusCallFlags.NONE, 10000, fds)
        info = reply.unpack()[0]
        size = info['stride'] * info['height']
        deadline = time.monotonic() + 10
        while os.fstat(file.fileno()).st_size < size and time.monotonic() < deadline:
            time.sleep(.01)
        file.seek(0)
        order = 'RGBA' if info['format'] in (16, 17, 18) else 'BGRA'
        image = Image.frombuffer('RGBA', (info['width'], info['height']), file.read(size), 'raw', order,
                                 info['stride'], 1)
        image.convert('RGB').save(path)


def said_of_the_games(session):
    """After a failure: what each game does now, and what is known of it."""
    def count(out):
        try:
            return int((out / 'beat').read_text())
        except (OSError, ValueError):
            return None
    outs = sorted(session.root.glob('games/*/out'))
    counts = [[count(out) for out in outs]]
    for _ in range(3):
        time.sleep(1)
        counts.append([count(out) for out in outs])
    print('--- the games, a second apart')
    for out, *seen in zip(outs, *counts):
        print(out.parent.name, *seen, 'saved' if (out / 'saved').exists() else '')
    state = session.root / 'home/.local/state/ferestre'
    for file in state.glob('game-scopes/*.json'):
        try:
            record = json.loads(file.read_text())
            events = (Path(record['cgroup']) / 'cgroup.events').read_text().split() if record['cgroup'] else ''
            print('---', json.dumps(record)[:1500], *events)
        except OSError as error:
            print('---', file.name, error)
    for file in state.glob('launches/*.stderr'):
        print(f'--- {file.name}', *file.read_text(errors='replace').splitlines()[-12:], sep='\n')
    print(end='', flush=True)


def accessible(session):
    """What presses the buttons of the window that is started next."""
    env = session.env
    env.update(GTK_A11Y='atspi', GDK_BACKEND='wayland', FERESTRE_APPLICATION_ID='io.github.icex.ferestre.SuspendTest')
    address = f"unix:path={session.run_dir / 'a11y'}"
    config = session.root / 'a11y.conf'
    config.write_text((session.root / 'bus.conf').read_text().replace(env['DBUS_SESSION_BUS_ADDRESS'], address))
    session.start('a11y', ['dbus-daemon', '--nofork', f'--config-file={config}'])
    env['AT_SPI_BUS_ADDRESS'] = address
    until = time.monotonic() + 10
    while not (session.run_dir / 'a11y').exists() and time.monotonic() < until:
        time.sleep(.05)
    registry = next(p for p in ('/usr/lib/at-spi2-registryd', '/usr/libexec/at-spi2-registryd') if Path(p).exists())
    session.start('registry', [registry])
    os.environ.update({key: env[key] for key in ('AT_SPI_BUS_ADDRESS', 'DBUS_SESSION_BUS_ADDRESS', 'XDG_RUNTIME_DIR')})
    import gui_smoke as s
    s.Atspi.init()
    return s


# Computers with these cards (maker, and the graphics version of a newer AMD card) and
# this Linux, and what Settings has to say of a suspended game's graphics memory.
AMD, NVIDIA, INTEL = '0x1002', '0x10de', '0x8086'
COMPUTERS = {
    'amd': ([(AMD, 12)], '6.18.2', 'Goes to the disk, encrypted, which frees the card'),
    'amd-old-linux': ([(AMD, 12)], '6.17.9', 'Freeing it needs Linux 6.18 or newer, and this is 6.17'),
    'amd-old-card': ([(AMD, None)], '6.18.2', 'only an RX 5000 or newer can free it'),
    'nvidia': ([(NVIDIA, None)], '6.18.2', 'Only AMD cards can free it for now'),
    'intel': ([(INTEL, None)], '6.18.2', 'Only AMD cards can free it for now'),
    'amd-and-nvidia': ([(NVIDIA, None), (AMD, 10)], '6.18.2', 'For those on the NVIDIA card'),
}


def stand_in_cards(folder, cards):
    for number, (maker, version) in enumerate(cards):
        device = folder / f'card{number}/device'
        device.mkdir(parents=True)
        (device / 'vendor').write_text(maker)
        (device / 'device').write_text('0x0001')
        if version:
            graphics = device / 'ip_discovery/die/0/GC/0'
            graphics.mkdir(parents=True)
            (graphics / 'major').write_text(str(version))
    return str(folder)


def run(check, session, binaries, shots, Launch):
    shots.mkdir(parents=True, exist_ok=True)
    env = session.env
    s = accessible(session)
    launch = Launch(session, binaries, settings='[suspend-games]\nto = "disk"\n')
    launch.describe('other', OTHER, OTHER_NAME, 'local-other')
    settings = launch.config / 'settings.toml'
    scopes = launch.home / '.local/state/ferestre/game-scopes'
    # What a stop asks through: Wine's taskkill, which the game hears.
    tools = session.root / 'runtime/files/bin'
    for name, text in (('wine', f'kill $(cat {session.root}/games/other/out/pid)'), ('wineserver', 'exit 0')):
        (tools / name).write_text(f'#!/bin/sh\n{text}\n')
        (tools / name).chmod(0o755)
    window = None

    def opened():
        nonlocal window
        window = session.start('window', [str(binaries / 'ferestre-gui')])
        app = s.find_app(window.pid, time.monotonic() + 20)
        return wait(app, lambda root: next(iter(s.find_all(root, role='frame')), None), 'the window')

    def wait(root, test, what, limit=20):
        return s.wait_for(root, test, what, time.monotonic() + limit)

    def button(root, name, role='button'):
        return next(iter(s.find_all(root, role=role, name=name)), None)

    def press(name):
        s.click_named(frame, name)

    def text(part):
        return lambda root: s.find_all(root, name_contains=part)

    def shot(name):
        time.sleep(.6)
        screenshot(session, shots / f'{name}.png')

    def out(folder, file):
        return session.root / 'games' / folder / 'out' / file

    def beats(folder):
        def read():
            try:
                return int(out(folder, 'beat').read_text())
            except (OSError, ValueError):
                return 0
        time.sleep(.2)
        before = read()
        time.sleep(.5)
        return read() > before

    def comes_back(folder, limit=15):
        """Whether it counts, or soon does: it stands still while its memory is read back, however
        long that takes on a busy disk."""
        until = time.monotonic() + limit
        while not beats(folder):
            if time.monotonic() > until:
                return False
        return True

    def in_front(title):
        session.kwin("const w = workspace.windowList().filter(w => w.caption.includes('" + title + "'))[0];"
                     "if (w) { w.minimized = false; workspace.activeWindow = w; } tell(true)")

    def is_in_front(limit=10):
        """Whether the first game has the focus, or soon does."""
        until = time.monotonic() + limit
        while not launch.window()['active']:
            if time.monotonic() > until:
                return False
            time.sleep(.1)
        return True

    frame = opened()
    s.select_in_list(frame, 'Settings')
    # The row, and the switch in it, which is what can be pressed.
    find = lambda root: s.find_all(root, role='switch', name='Suspend games')[1:]
    wait(frame, find, 'the switch')
    check('it is off until it is turned on', 'enabled = true' not in settings.read_text())
    for _ in range(3):          # The page may be drawn anew just then.
        s.click(wait(frame, find, 'the switch')[-1])
        try:
            wait(frame, text('Suspended games are not saved'), 'what it costs', limit=5)
            break
        except s.Failure:
            if 'enabled = true' in settings.read_text():
                raise
    else:
        raise AssertionError('it cannot be turned on')
    shot('1-first-use')
    press('OK')
    wait(frame, text('Memory of suspended games'), 'where the memory goes')
    check('turning it on says what it costs, and where memory goes', 'enabled = true' in settings.read_text().split(
        'suspend-games')[1])
    session.kwin('workspace.windowList().filter(w => w.normalWindow)[0].setMaximize(true, true); tell(true)')
    time.sleep(1)
    shot('2-settings')
    sys.path.insert(0, str(Path(__file__).parent / 'overlay'))
    from wayland_input import KWinInput
    keyboard = KWinInput(str(session.run_dir / 'suspend-test'))

    def key(code):
        keyboard.key(code, True)
        time.sleep(.05)
        keyboard.key(code, False)
        time.sleep(.2)

    def on_choice():
        return any(w.get_state_set().contains(s.Atspi.StateType.FOCUSED)
                   for w in s.find_all(frame, name='Suspended games at a time'))

    def go_to_choice():
        key(RIGHT)      # From the sidebar into the page.
        for _ in range(30):
            if on_choice():
                break
            key(DOWN)
    go_to_choice()
    check('the keyboard reaches how many can be suspended at a time', on_choice())
    for code in (ENTER, END, ENTER):        # The last one is 10.
        key(code)
    wait(frame, lambda _: 'most = 10' in settings.read_text(), 'ten at a time')
    check('how many can be suspended at a time is set there', 'enabled = true' in settings.read_text())
    settings.write_text(settings.read_text().replace('most = 10\n', ''))
    for name, (cards, linux, says) in COMPUTERS.items():
        window.terminate()
        window.wait(10)
        env.update(FERESTRE_DRM_DIR=stand_in_cards(session.root / f'cards-{name}', cards), FERESTRE_KERNEL_RELEASE=linux)
        frame = opened()
        session.kwin('workspace.windowList().filter(w => w.normalWindow)[0].setMaximize(true, true); tell(true)')
        s.select_in_list(frame, 'Settings')
        wait(frame, text(says), f'what it says of {name}')
        time.sleep(1)
        go_to_choice()  # The row above it is in view then.
        shot(f'2-settings-{name}')
    del env['FERESTRE_DRM_DIR'], env['FERESTRE_KERNEL_RELEASE']
    window.terminate()
    window.wait(10)
    frame = opened()
    check('Settings says where graphics memory goes, or why it stays, for each kind of card', True)
    session.kwin('workspace.windowList().filter(w => w.normalWindow)[0].setMaximize(false, false); tell(true)')

    s.select_in_list(frame, 'My Library')
    press('Stand-in Game · Play')
    wait(frame, lambda _: out('standin', 'beat').exists(), 'the game runs')
    launch.seen()
    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'its card')
    shot('3-running-card')

    def details():
        # A redraw closes the menu, and the state may just have changed.
        for _ in range(5):
            press('More actions for Stand-in Game')
            try:
                wait(frame, lambda root: button(root, 'Game details'), 'the menu', limit=2)
                return press('Game details')
            except s.Failure:
                continue
        raise AssertionError('no menu')
    details()
    wait(frame, lambda root: button(root, 'Suspend Stand-in Game'), 'Suspend')
    check('a running game can be suspended from its page', button(frame, 'Return to game Stand-in Game'))
    shot('4-running-page')
    press('Suspend Stand-in Game')
    wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'its card says so')
    check('it stands still', not beats('standin'))
    shot('5-suspended-card')
    s.select_in_list(frame, 'Home')
    wait(frame, text('uspended'), 'Home shows it')
    shot('6-suspended-home')

    window.terminate()
    window.wait(10)
    check('it outlives the window', not beats('standin') and launch.cgroup().exists())
    # Every amount of free memory is little for the window that follows.
    env['FERESTRE_SUSPEND_FREE_TO_PLAY_MB'] = str(1 << 30)
    (session.root / 'client/xodus-cli').write_text(CLIENT)
    frame = opened()
    s.select_in_list(frame, 'My Library')
    wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'a new window finds it')
    details()
    wait(frame, lambda root: button(root, 'End game Stand-in Game'), 'its page')
    shot('7-suspended-page')
    press('Resume Stand-in Game')
    wait(frame, lambda _: beats('standin'), 'it goes on')
    check('a new window resumes it', is_in_front())

    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'a new window can return to it, and stop it')
    press('Other Game · Play')
    press('Other Game · Play')      # The first game is still being suspended.
    wait(frame, lambda root: button(root, 'Play Other Game anyway') or text('Stand-in Game is running')(root),
         'the question about memory')
    check('the first one is suspended without a question', not s.find_all(frame, name_contains='is running')
          and not beats('standin'))
    time.sleep(1)
    check('and two presses are one', len(s.find_all(frame, role='button', name='Play Other Game anyway')) == 1)
    check('it is asked first when little memory is free', not out('other', 'beat').exists())
    shot('9-little-memory')
    press('Cancel')
    wait(frame, lambda _: beats('standin'), 'the first game goes on')
    wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'its card')
    check('Cancel lets the first one go on, and starts nothing', not out('other', 'beat').exists()
          and not launch.window()['min'])

    def moving(product='LOCAL-STANDIN'):
        """The record of a game that stands still while its memory moves."""
        for file in scopes.glob('*.json'):
            record = json.loads(file.read_text())
            if record['product-id'] == product and record['moving']:
                if 'frozen 1' in (Path(record['cgroup']) / 'cgroup.events').read_text():
                    return record
        return None

    def meanwhile(act, product='LOCAL-STANDIN'):
        """Do this once the game stands still, before its suspend is finished."""
        def work():
            until = time.monotonic() + 20
            while time.monotonic() < until:
                record = moving(product)
                if record:
                    with open(scopes / 'lock') as lock:
                        try:
                            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        except OSError:
                            continue
                        if moving(product):
                            act(Path(record['cgroup']))
                            done.set()
                            return
                time.sleep(.002)
        done = threading.Event()
        threading.Thread(target=work, daemon=True).start()
        return done

    in_front('Ferestre')
    done = meanwhile(lambda group: (group / 'cgroup.freeze').write_text('0'))
    press('Other Game · Play')
    wait(frame, text('Stand-in Game was resumed, and goes on. Other Game was not started'), 'that it goes on')
    check('one that is resumed meanwhile goes on, and that is said', done.is_set() and comes_back('standin')
          and not out('other', 'beat').exists())
    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'its card')
    press('Other Game · Play')
    wait(frame, lambda root: button(root, 'Play Other Game anyway'), 'the question about memory')
    press('Play Other Game anyway')
    wait(frame, lambda _: out('other', 'beat').exists(), 'the other game')
    check('another game starts with the first one suspended', comes_back('other') and not beats('standin'))

    # The player goes back to the game that is being suspended for a Resume.
    def back(group):
        (group / 'cgroup.freeze').write_text('0')
        in_front('Other Game')

    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'the card of the suspended one')
    done = meanwhile(back, OTHER)
    press('Stand-in Game · Resume')
    wait(frame, text('Other Game was resumed, and goes on'), 'that it goes on')
    time.sleep(1.5)
    check('and Ferestre does not come up over it', done.is_set() and comes_back('other') and not beats('standin')
          and session.active() == 'Other Game', session.active())

    in_front('Ferestre')
    press('Stand-in Game · End game')
    wait(frame, text('End Stand-in Game?'), 'the question')
    shot('10-end')
    press('End without saving')
    wait(frame, lambda root: button(root, 'Stand-in Game · Play'), 'it has ended')
    check('and the first one ended', launch.gone() and comes_back('other'))
    check('which is no crash', not s.find_all(frame, name_contains='exited with code'))

    def suspend_other():
        done = launch.ferestre('suspend', OTHER)
        assert done.returncode == 0 and not beats('other'), done.stderr

    # Suspended while the window asks whether to stop it: a frozen game would
    # not hear Wine, and what comes after it takes no save.
    press('Other Game · Stop')
    wait(frame, text('Stop Other Game?'), 'the question')
    suspend_other()
    press('Stop Game')
    wait(frame, lambda _: out('other', 'saved').exists(), 'it saves', limit=10)
    wait(frame, lambda root: button(root, 'Other Game · Play'), 'it has ended')
    check('a stop wakes a game that was suspended just then', True)

    def play_other(habit):
        (session.root / 'games/other/habit').write_text(habit)
        for file in ('beat', 'saved'):
            out('other', file).unlink(missing_ok=True)
        press('Other Game · Play')
        wait(frame, lambda _: out('other', 'beat').exists(), 'the other game')
        wait(frame, lambda root: button(root, 'Other Game · Return to game'), 'its card')

    # A game that does not cope with the pause.
    play_other('brittle')
    suspend_other()
    time.sleep(1)
    launch.ferestre('resume', OTHER)
    first = out('other', 'pid').read_text()
    wait(frame, lambda _: out('other', 'pid').read_text() not in ('', first), 'it is started again')
    wait(frame, lambda _: beats('other'), 'it runs')
    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Other Game · Return to game'), 'its card')
    check('a game that crashes as it goes on is started again, and not said to have crashed',
          not s.find_all(frame, name_contains='exited with code'))
    launch.ferestre('end', '--without-saving', OTHER)
    wait(frame, lambda root: button(root, 'Other Game · Play'), 'it has ended')

    # One that is saving is not to be suspended for another: it would be killed.
    play_other('slow 11')       # Less than the 15 seconds after which it is ended.
    time.sleep(2)       # A press just after Play does nothing.
    out('standin', 'beat').unlink(missing_ok=True)
    press('Other Game · Stop')
    wait(frame, text('Stop Other Game?'), 'the question')
    press('Stop Game')
    wait(frame, text('Asked Other Game to close'), 'the stop')
    press('Stand-in Game · Play')
    wait(frame, lambda _: out('standin', 'beat').exists(), 'the first game', limit=9)
    check('a game that is closing is left alone when another one starts', not out('other', 'saved').exists()
          and beats('other') and not s.find_all(frame, name_contains='Other Game is running'))
    wait(frame, lambda root: button(root, 'Other Game · Play'), 'it has closed')
    check('and saves', out('other', 'saved').exists())
    launch.ferestre('end', '--without-saving', 'local-standin')
    wait(frame, lambda root: button(root, 'Stand-in Game · Play'), 'the first game has ended')

    def turn(on):
        head, tail = settings.read_text().split('[suspend-games]')
        before, after = ('false', 'true') if on else ('true', 'false')
        settings.write_text(f'{head}[suspend-games]' + tail.replace(f'enabled = {before}', f'enabled = {after}', 1))

    # Turned off while a game runs that can be suspended, and on again.
    play_other('')
    turn(False)
    time.sleep(2)       # As above.
    press('Stand-in Game · Play')
    wait(frame, text('Other Game is running'), 'the question')
    check('with the setting off nothing is suspended unasked', comes_back('other') and button(frame, 'Play both'))
    shot('8-another-game')
    press('Suspend it and play')
    wait(frame, lambda _: button(frame, 'Play Stand-in Game anyway'), 'the question about memory')
    out('standin', 'beat').unlink(missing_ok=True)
    turn(True)
    press('Play Stand-in Game anyway')
    wait(frame, lambda _: out('standin', 'beat').exists(), 'the first game')
    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Other Game · Resume'), 'the card of the suspended one')
    wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'the card of the running one')
    time.sleep(2)       # As above.
    press('Other Game · Resume')
    wait(frame, lambda _: beats('other'), 'it goes on')
    check('one that is resumed takes the place of the one that runs', not beats('standin'))
    launch.ferestre('resume', 'local-standin')
    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Stand-in Game · Return to game')
         and button(root, 'Other Game · Return to game'), 'both run')
    press('Stand-in Game · Return to game')
    wait(frame, lambda _: launch.window()['active'], 'the first one is in front')
    check('of two that run, the one that is left is suspended', comes_back('standin') and not beats('other'))
    for slug in ('local-standin', 'local-other'):
        launch.ferestre('end', '--without-saving', slug)
    wait(frame, lambda root: button(root, 'Stand-in Game · Play') and button(root, 'Other Game · Play'), 'both have ended')

    def from_the_bar():
        """Another game from the bar's Games, with this one suspended for it."""
        # The bar starts the command line beside it, and gets only what a
        # desktop's session has.
        beside = session.root / 'beside'
        beside.mkdir()
        shutil.copy2(binaries / 'ferestre-overlay', beside)
        known = {name: env[name] for name in ('GTK_A11Y', 'AT_SPI_BUS_ADDRESS', 'FERESTRE_APPLICATION_ID', *launch.env)}
        x11 = json.loads((session.root / 'x11').read_text())
        known.update(x11)
        # On X11, where the bar finds every game's window.
        proton = session.root / 'runtime/proton'
        words = ', '.join(f'{name}={value!r}' for name, value in {**x11, 'GDK_BACKEND': 'x11'}.items())
        proton.write_text(proton.read_text().replace("GDK_BACKEND='wayland'", words))
        export = ' '.join(f'{name}={shlex.quote(value)}' for name, value in known.items())
        for path, run in ((beside / 'ferestre', binaries / 'ferestre'),
                          (session.root / 'no-bar', beside / 'ferestre-overlay')):
            path.write_text(f'#!/bin/sh\nexport {export}\nexec {run} "$@" 2>> {session.root}/overlay.log\n')
            path.chmod(0o755)
        settings.write_text(settings.read_text().replace('[in-game-bar]\nenabled = false', '[in-game-bar]\nenabled = true'))

        def launch_log():
            return (launch.home / '.local/state/ferestre/launches/LOCAL-STANDIN.stderr').read_text(errors='replace')[-900:]

        def bar():
            """The bar's own tree, once it is open."""
            found = [p for p in Path('/proc').glob('[0-9]*') if os.path.realpath(p / 'exe') == str(beside / 'ferestre-overlay')]
            assert found, 'it does not run'
            return s.find_app(int(found[0].name), time.monotonic() + 20)

        def over(game):
            """The bar, opened over a game."""
            in_front(game)
            for _ in range(5):          # At first it may not know the game yet.
                launch.ferestre('bar', 'toggle')
                try:
                    tree = bar()
                    wait(tree, lambda root: button(root, 'Games') or button(root, 'Games', 'toggle button'), 'the bar',
                         limit=3)
                    return tree
                except (AssertionError, s.Failure):
                    time.sleep(1)
            overlay = launch.home / '.local/state/ferestre/overlay.log'
            raise AssertionError('no bar: ' + launch_log() + (overlay.read_text()[-900:] if overlay.exists() else ''))

        def in_session(what):
            tree = over(NAME)
            if not s.find_all(tree, role='button', name=what):
                s.click_named(tree, 'Session')
            s.click_named(tree, what)

        def choose(game, other, asks=False):
            tree = over(game)
            if not s.find_all(tree, role='button', name_contains=other):
                s.click_named(tree, 'Games')
            row = wait(tree, lambda root: next(iter(s.find_all(root, role='button', name_contains=other)), None), other)
            s.click(row)
            if not asks:
                return
            wait(tree, lambda root: s.find_all(root, name=f'Play {other} instead of {game}?'), 'the question')
            time.sleep(.7)              # The second half of a double click is no answer.
            shot(f'13-{other.split()[0].lower()}-from-the-bar')
            s.click_named(tree, 'Suspend and play')

        for file in ('beat', 'pid'):
            out('standin', file).unlink(missing_ok=True)
        out('other', 'beat').unlink(missing_ok=True)
        press('Stand-in Game · Play')
        launch.seen()
        choose(NAME, OTHER_NAME)
        wait(frame, lambda _: button(frame, 'Play Other Game anyway'), 'the window, and its question')
        press('Play Other Game anyway')
        wait(frame, lambda _: out('other', 'beat').exists(), 'the other game')
        check('the bar plays another game, with this one suspended', comes_back('other') and not beats('standin'))
        s.select_in_list(frame, 'Home')
        wait(frame, text('Suspended'), 'the sidebar says so')
        s.select_in_list(frame, 'My Library')
        # Or KWin itself would choose it as the next window.
        session.kwin("workspace.windowList().filter(w => w.caption === 'Ferestre')[0].minimized = true; tell(true)")
        session.active()
        before = len(session.activated)
        # Its memory takes longer to move than the bar stays without a game.
        early = []

        def slow(_):
            time.sleep(12)
            early.append(beats('standin'))
        done = meanwhile(slow, OTHER)
        choose(OTHER_NAME, NAME)
        wait(frame, lambda _: beats('standin'), 'the first one goes on', limit=40)
        time.sleep(1.5)
        session.active()
        seen = session.activated[before:]
        check('and goes back to it the same way', not beats('other') and is_in_front())
        check("without Ferestre's window in between", NAME in seen and 'Ferestre' not in seen, seen)
        check('but not before the memory is out', done.is_set() and early == [False], early)
        launch.ferestre('resume', 'local-other')
        in_front(NAME)
        time.sleep(1)
        choose(NAME, OTHER_NAME)
        wait(frame, lambda _: not beats('standin'), 'the first one is suspended')
        active = "const w = workspace.activeWindow; tell(w ? w.caption : null)"
        wait(frame, lambda _: session.kwin(active) == OTHER_NAME, 'the other one is in front')
        check('of two that run, the one that the bar leaves is suspended', comes_back('other')
              and session.kwin(active) == OTHER_NAME, (session.kwin(active), launch.suspended()))
        launch.ferestre('suspend', 'local-other')
        launch.ferestre('resume', 'local-standin')
        turn(False)
        choose(NAME, OTHER_NAME, asks=True)
        wait(frame, lambda _: beats('other'), 'the other one goes on')
        check('with the setting off the bar asks first', not beats('standin'))
        turn(True)
        launch.ferestre('end', '--without-saving', 'local-other')

        launch.ferestre('resume', 'local-standin')
        in_session('Suspend')
        wait(frame, lambda _: session.active() == 'Ferestre', 'the window after a suspend')
        check("the bar's Suspend alone brings the window back", not beats('standin'))

        # The bar cannot open the window: neither through systemd nor itself.
        notified = session.root / 'notified'
        notified.write_text('')
        broken = session.root / 'bin/systemd-run'
        broken.write_text('#!/bin/sh\nexit 1\n')
        broken.chmod(0o755)
        (beside / 'ferestre').rename(beside / 'gone')
        launch.ferestre('resume', 'local-standin')
        choose(NAME, OTHER_NAME)
        wait(frame, lambda _: 'could not be opened' in notified.read_text(), 'why nothing starts')
        check('without a window for the next game, the first one goes on', comes_back('standin')
              and is_in_front() and f'{NAME} goes on' in notified.read_text(), notified.read_text())
        broken.unlink()
        (beside / 'gone').rename(beside / 'ferestre')
        (tools / 'wine').write_text(f'#!/bin/sh\nkill $(cat {out("standin", "pid")})\n')
        in_session('Stop game')
        s.click_named(bar(), 'Close the game')
        wait(frame, lambda _: session.active() == 'Ferestre', 'the window after a stop')
        check('and so does its Stop', launch.gone())

        # Another program has come up in its prefix.
        time.sleep(2)
        for folder in ('standin', 'other'):
            for file in ('beat', 'pid'):
                out(folder, file).unlink(missing_ok=True)
        launch.begin()
        stranger = launch.stranger()
        stranger.__enter__()
        notified.write_text('')
        choose(NAME, OTHER_NAME)
        wait(frame, lambda _: 'was not started' in notified.read_text(), 'why nothing starts', limit=40)
        time.sleep(3)
        check('a game that is not suspended after all goes on, and the other never starts', comes_back('standin')
              and not out('other', 'beat').exists() and not button(frame, 'Play Other Game anyway')
              and is_in_front(), notified.read_text())
        subprocess.Popen([launch.cli, 'run', OTHER], env=session.env, start_new_session=True, stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wait(frame, lambda _: out('other', 'beat').exists() and beats('other'), 'the other game')
        notified.write_text('')
        time.sleep(2)
        choose(NAME, OTHER_NAME)
        wait(frame, lambda _: 'is not suspended' in notified.read_text(), 'why it is not suspended')
        wait(frame, lambda _: session.kwin(active) == OTHER_NAME, 'the other one is in front')
        time.sleep(1)
        check('where the other one runs already, both do, with that one in front', comes_back('standin')
              and comes_back('other') and session.kwin(active) == OTHER_NAME, session.kwin(active))
        stranger.__exit__(None, None, None)
        for slug in ('local-standin', 'local-other'):
            launch.ferestre('end', '--without-saving', slug)

    # Its launch crashes, and later the game is ended by something else.
    play_other('')
    suspend_other()
    file = next(f for f in (launch.home / '.local/state/ferestre/game-scopes').glob('*.json')
                if json.loads(f.read_text())['product-id'] == OTHER)
    record = json.loads(file.read_text())
    group = Path(record['cgroup'])
    assert group.is_relative_to(session.unit), group
    os.kill(record['run'], signal.SIGKILL)
    wait(frame, text('Other Game is still suspended'), 'what became of it')
    check('a launch that crashes is no crash of a suspended game', not s.find_all(frame, name_contains='killed by')
          and button(frame, 'Other Game · Resume'))
    shot('11-launch-ended')

    # As if it were a Store game, started with this account.
    file.write_text(json.dumps({**record, 'player': PLAYER}))
    app = s.find_app(window.pid, time.monotonic() + 20)
    time.sleep(1.5)
    s.click(wait(frame, lambda root: next(iter(s.find_all(root, role='button', name_contains=PLAYER_NAME)), None),
                 'the account'))
    s.click_named(app, 'Sign out')
    wait(frame, text('before signing out'), 'why not')
    check('its account cannot be signed out', not s.find_all(app, name='Sign out?'))
    shot('12-sign-out')
    s.click(wait(frame, lambda root: next(iter(s.find_all(root, role='button', name_contains=PLAYER_NAME)), None),
                 'the account'))
    s.click_named(app, 'Accounts')
    accounts = wait(app, lambda root: next(iter(s.find_all(root, role='frame', name='Accounts')), None), 'Accounts')
    s.click_named(accounts, f'Sign out {PLAYER_NAME}')
    time.sleep(1)
    check('nor in Accounts', not s.find_all(app, name=f'Sign out {PLAYER_NAME}?'))

    (group / 'cgroup.kill').write_text('1')
    wait(frame, text('has ended since'), 'that it is lost')
    wait(frame, lambda root: button(root, 'Other Game · Play'), 'its card')
    check('and one that is lost without its launch is told', not file.exists())
    if (binaries / 'ferestre-overlay').exists():
        s.click_named(accounts, 'Close')
        from_the_bar()
    else:
        print('not tried: the real in-game bar, which is not built', flush=True)

    def close():
        session.kwin("workspace.windowList().filter(w => w.caption.includes('Ferestre'))[0].closeWindow(); tell(true)")

    def fresh(**changed):
        """A window with these settings, and no games."""
        nonlocal frame
        if window.poll() is None:
            window.terminate()
            window.wait(10)
        for slug in ('local-standin', 'local-other'):
            launch.ferestre('end', '--without-saving', slug)
        env.update({'FERESTRE_SUSPEND_FREE_TO_PLAY_MB': '1', **changed})
        frame = opened()
        s.select_in_list(frame, 'My Library')
        time.sleep(2)       # The cards are drawn anew once the account is known.

    def play_first():
        for folder in ('standin', 'other'):
            for file in ('beat', 'pid', 'saved'):
                out(folder, file).unlink(missing_ok=True)
        wait(frame, lambda root: button(root, 'Stand-in Game · Play'), 'its card')
        time.sleep(1)       # A card may be drawn anew after a start.
        press('Stand-in Game · Play')
        launch.seen()
        in_front('Ferestre')
        wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'its card')
        until = time.monotonic() + 10
        while not launch.record()['cgroup'] and time.monotonic() < until:
            time.sleep(.1)
        time.sleep(1.5)     # The window looks once a second.

    def one_change_at_a_time():
        def slowly(seconds, then=lambda _: None):
            """The memory of the first game takes this long to move."""
            seen = []

            def work(group):
                time.sleep(seconds)
                seen.append((beats('standin'), out('other', 'beat').exists()))
                then(group)
            return meanwhile(work), seen

        # Another suspend is under way when Play is pressed.
        fresh()
        play_first()
        done, seen = slowly(5)
        suspends = threading.Thread(target=launch.ferestre, args=('suspend', 'local-standin'))
        suspends.start()
        wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'its card says so')
        press('Other Game · Play')
        wait(frame, lambda _: out('other', 'beat').exists(), 'the other game')
        suspends.join()
        check('another game waits until the memory of the first is out', done.is_set() and seen == [(False, False)]
              and not beats('standin'), seen)
        fresh()
        play_first()
        details()
        stranger = launch.stranger()

        def goes_on(group):
            stranger.__enter__()        # It cannot be suspended again.
            (group / 'cgroup.freeze').write_text('0')
        done, seen = slowly(4, goes_on)
        press('Suspend Stand-in Game')
        wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'its card says so')
        press('Other Game · Play')
        wait(frame, text('Other Game was not started'), 'why it does not start')
        time.sleep(2)
        check('and does not start if the first one goes on', done.is_set() and comes_back('standin')
              and not out('other', 'beat').exists(), seen)
        stranger.__exit__(None, None, None)

        # The start takes a while, and the player wants the first one after all.
        fresh()
        play_first()
        late = session.root / 'bin/systemd-run'
        starts = session.root / 'starts'
        late.write_text('#!/bin/sh\ncase "$*" in *ferestre-game-*) n=0\n'
                        f'while [ ! -e {starts} ] && [ $n -lt 100 ]; do sleep .1; n=$((n + 1)); done;; esac\n'
                        'exec /usr/bin/systemd-run "$@"\n')
        late.chmod(0o755)
        press('Other Game · Play')
        press_soon = lambda root: button(root, 'Stand-in Game · Resume')
        wait(frame, press_soon, 'the first one is suspended')
        time.sleep(1)
        for left in (2, 1, 0):      # Its card may be drawn anew as it is pressed.
            press('Stand-in Game · Resume')
            try:
                wait(frame, text('Another game is about to start'), 'why not', limit=2.5 if left else 10)
                break
            except s.Failure:
                if not left:
                    raise
                print('   pressed once more', flush=True)
        check('a change of mind has to wait for the game that starts', not out('other', 'beat').exists())
        starts.touch()
        wait(frame, lambda _: out('other', 'beat').exists(), 'the other game')
        late.unlink()
        check('a change of mind waits until the other game runs', not beats('standin'))
        time.sleep(3)
        in_front('Ferestre')
        press('Stand-in Game · Resume')
        wait(frame, lambda _: beats('standin'), 'the first one goes on')
        check('and is then a change like any other', not beats('other'))

        # The window is closed while it changes from one game to the other.
        fresh()
        play_first()
        done, seen = slowly(3)
        press('Other Game · Play')
        wait(frame, lambda _: moving(), 'it stands still')
        close()
        wait(frame, text('Stand-in Game is still running'), 'the question')
        time.sleep(2)
        check('a close stops a change of games, and then says what is there', done.is_set() and comes_back('standin')
              and not s.find_all(frame, name_contains='is suspended. If you') and not out('other', 'beat').exists())
        shot('15-close-in-a-change')
        press('Keep Open')
        time.sleep(1)
        check('and the window stays, with nothing started', window.poll() is None and not out('other', 'beat').exists())

        # With a question open the close only cancels that.
        fresh(FERESTRE_SUSPEND_FREE_TO_PLAY_MB=str(1 << 30))
        play_first()
        press('Other Game · Play')
        wait(frame, lambda root: button(root, 'Play Other Game anyway'), 'the question about memory')
        close()
        wait(frame, lambda _: beats('standin'), 'the first game goes on')
        time.sleep(1)
        check('so it does while the change asks something', window.poll() is None and not out('other', 'beat').exists())

        # The game is suspended while the question is there.
        fresh()
        play_first()
        close()
        wait(frame, text('Stand-in Game is still running'), 'the question')
        launch.ferestre('suspend', 'local-standin')
        wait(frame, text('Stand-in Game is suspended. If you keep it suspended'), 'the new question')
        check('the question follows the games', not s.find_all(frame, name_contains='is still running'))
        press('Cancel')
        launch.ferestre('resume', 'local-standin')
        in_front('Ferestre')
        wait(frame, lambda root: button(root, 'Stand-in Game · Return to game'), 'its card')
        close()
        wait(frame, text('Stand-in Game is still running'), 'the question')
        done, seen = slowly(3)
        suspends = threading.Thread(target=launch.ferestre, args=('suspend', 'local-standin'))
        suspends.start()
        # Not the window's own button, nor a message's.
        answers = button(frame, 'Keep Open').get_parent()
        while not button(answers, 'Close'):
            answers = answers.get_parent()
        s.click(button(answers, 'Close'))
        wait(frame, lambda root: button(root, 'Close game'), 'the new question')
        suspends.join()
        check('a game that is suspended meanwhile is asked about before it ends', window.poll() is None
              and not launch.gone())
        press('Close game')
        window.wait(20)
        check('and ends with the window', launch.gone() and not out('standin', 'saved').exists())

    def sign_out(asked):
        """The desktop closes the windows, and in Plasma says so."""
        from gi.repository import Gio, GLib
        flags = Gio.DBusConnectionFlags
        bus = Gio.DBusConnection.new_for_address_sync(
            env['DBUS_SESSION_BUS_ADDRESS'], flags.AUTHENTICATION_CLIENT | flags.MESSAGE_BUS_CONNECTION, None, None)
        if asked:
            bus.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'RequestName',
                          GLib.Variant('(su)', ('org.kde.Shutdown', 0)), None, Gio.DBusCallFlags.NONE, 5000, None)
            time.sleep(.5)
        began = time.monotonic()
        done = session.call('gdbus', 'call', '--session', '--timeout', '50', '--dest', 'org.kde.KWin', '--object-path',
                            '/Session', '--method', 'org.kde.KWin.Session.closeWaylandWindows')
        took = time.monotonic() - began
        window.wait(20)
        bus.close_sync(None)
        print(f'   measured: KWin had closed all windows after {took:.1f} s', flush=True)
        return 'true' in done.stdout and took < 20

    def signs_out():
        fresh()
        play_first()
        launch.ferestre('suspend', 'local-standin')
        wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'its card')
        check('the question does not hold up a sign-out in Plasma', sign_out(asked=True))
        # The question goes away with the game, which the desktop closes if it is on Wayland.
        proton = session.root / 'runtime/proton'
        proton.write_text(proton.read_text().replace("GDK_BACKEND='x11'", "GDK_BACKEND='wayland'"))
        fresh()
        play_first()
        launch.ferestre('suspend', 'local-standin')
        wait(frame, lambda root: button(root, 'Stand-in Game · Resume'), 'its card')
        check('nor where the desktop only closes the windows', sign_out(asked=False))
        check('and the game saves', launch.gone() and out('standin', 'saved').exists())

    def five_and_another():
        fresh()
        more = [(f'more{n}', f'LOCAL-MORE{n}', f'More {n}', f'local-more{n}') for n in range(4)]
        for folder, product, name, slug in more:
            launch.describe(folder, product, name, slug)
            subprocess.Popen([launch.cli, 'run', product], env=session.env, start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            wait(frame, lambda _: beats(folder), name)
            suspended = lambda _: launch.ferestre('suspend', slug).returncode == 0
            wait(frame, suspended, f'{name} is suspended')
        fresh()     # It reads the games' recipes as it opens.
        play_other('')
        suspend_other()
        play_first()
        assert len(launch.suspended()[0]) == 5, launch.suspended()
        press('Other Game · Resume')
        wait(frame, lambda _: beats('other'), 'it goes on')
        names = launch.suspended()[0]
        check('with five suspended, one that is resumed changes places with the one that runs', not beats('standin')
              and len(names) == 5 and NAME in names and OTHER_NAME not in names, names)
        kept = settings.read_text()
        done = launch.ferestre('suspend', 'local-other')
        check('a sixth one cannot be suspended', done.returncode != 0
              and '5 games are suspended already' in done.stdout + done.stderr, done.stdout + done.stderr)
        settings.write_text(kept.replace('[suspend-games]\n', '[suspend-games]\nmost = 6\n'))
        done = launch.ferestre('suspend', 'local-other')
        check('but it can where Settings allows six', done.returncode == 0 and len(launch.suspended()[0]) == 6,
              done.stdout + done.stderr)
        settings.write_text(kept)
        launch.ferestre('resume', 'local-other')
        wait(frame, lambda _: beats('other'), 'it goes on')
        for *_, slug in more:
            launch.ferestre('end', '--without-saving', slug)

    one_change_at_a_time()
    signs_out()
    five_and_another()
    fresh()

    # Closing the window ends what is suspended, if that is chosen. For the rest see suspend_close.py.
    in_front('Ferestre')
    s.select_in_list(frame, 'My Library')
    wait(frame, lambda root: button(root, 'Other Game · Play'), 'its card')
    time.sleep(2)       # Its last launch may just have ended, and its card is drawn anew.
    play_other('')
    suspend_other()
    out('standin', 'beat').unlink(missing_ok=True)
    (session.root / 'games/standin/out/pid').unlink(missing_ok=True)
    launch.begin().put_aside()
    in_front('Ferestre')
    wait(frame, lambda root: button(root, 'Other Game · Resume') and button(root, 'Stand-in Game · Resume'),
         'the cards of the suspended ones')
    groups = [Path(json.loads(file.read_text())['cgroup']) for file in scopes.glob('*.json')]
    assert len(groups) == 2, groups

    close()
    wait(frame, text('are suspended. If you keep them suspended'), 'the warning')
    shot('14-close')
    press('Cancel')
    time.sleep(1)
    check('a window kept open leaves the suspended games as they are', window.poll() is None
          and all(group.exists() for group in groups) and button(frame, 'Other Game · Resume'))
    close()
    wait(frame, text('are suspended. If you keep them suspended'), 'the warning')
    press('Close games')
    window.wait(20)
    check('closing the window ends both suspended games', not any(
        group.exists() and (group / 'cgroup.procs').read_text() for group in groups))
