"""When Ferestre's window comes to the front after a game, and when not: run by
suspend_session.py --back, in its private session."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

NAME, PRODUCT = 'Stand-in Game', 'LOCAL-STANDIN'
OTHER, OTHER_NAME = 'LOCAL-OTHER', 'Other Game'
NOTES, BROWSER = 'Notes', 'Browser'
# Of the keyboard, by Linux's numbers.
ESCAPE, BACKSPACE, TAB, ENTER, CTRL, S, F, LEFT = 1, 14, 15, 28, 29, 31, 33, 105
# Another program's window. It must not be taken for a part of the game.
PROGRAM = '''
import gi, sys
gi.require_version('Gtk', '4.0')
from gi.repository import GLib, Gtk
window = Gtk.Window(title=sys.argv[1], default_width=500, default_height=300)
window.set_child(Gtk.Entry())
window.present()
GLib.MainLoop().run()
'''


def run(check, session, binaries, Launch):
    import suspend_window
    s = suspend_window.accessible(session)
    x11 = session.root / 'x11'
    s.wait_for(None, lambda _: x11.exists(), 'Xwayland', time.monotonic() + 20)
    session.env.update(json.loads(x11.read_text()))

    def games_on(backend):
        launch = Launch(session, binaries, backend)
        launch.describe('other', OTHER, OTHER_NAME, 'local-other')
        return launch
    launch = games_on('x11')
    state = launch.home / '.local/state/ferestre'
    window = frame = None

    def wait(test, what, limit=20):
        return s.wait_for(frame, lambda _: test(), what, time.monotonic() + limit)

    def button(name):
        return next(iter(s.find_all(frame, role='button', name=name)), None)

    def opened():
        nonlocal window, frame
        window = session.start('window', [str(binaries / 'ferestre-gui')])
        app = s.find_app(window.pid, time.monotonic() + 20)
        frame = s.wait_for(app, lambda root: next(iter(s.find_all(root, role='frame')), None), 'the window',
                           time.monotonic() + 20)
        s.select_in_list(frame, 'My Library')

    def on_window(title, code):
        session.kwin(f"const w = workspace.windowList().filter(w => w.caption === '{title}')[0];\n{code}\ntell(true)")

    def in_front(title):
        on_window(title, 'w.minimized = false; workspace.activeWindow = w;')
        wait(lambda: session.active() == title, title + ' in front')

    def out(folder, file):
        return session.root / 'games' / folder / 'out' / file

    def press(name, done):
        """A redraw may take the button away just then."""
        for _ in range(4):
            s.click_named(frame, name)
            try:
                return wait(done, name, limit=4)
            except s.Failure:
                continue
        raise AssertionError(f'{name} does nothing')

    def play(name=NAME, folder='standin', behind=NOTES):
        """Start a game, with this window behind it."""
        for file in ('beat', 'pid', 'over', 'left'):
            out(folder, file).unlink(missing_ok=True)
        wait(lambda: button(f'{name} · Play'), 'Play')
        press(f'{name} · Play', lambda: out(folder, 'beat').exists())
        wait(lambda: button(f'{name} · Return to game'), 'its card')
        wait(lambda: session.active() == name, 'the game in front')
        in_front(behind)
        if behind != 'Ferestre':
            on_window('Ferestre', 'w.minimized = true;')
        in_front(name)
        # For the window to hear of it.
        time.sleep(.5)

    def suspends_games(on):
        """With the setting on nothing is asked before another game."""
        settings = launch.config / 'settings.toml'
        text = settings.read_text().split('[suspend-games]')[0]
        settings.write_text(f'{text}[suspend-games]\nenabled = {str(on).lower()}\n')

    def not_now():
        """No report of a crash. The window asks once it is there."""
        in_front('Ferestre')
        s.click_named(frame, 'Not now')

    def ended(name=NAME):
        wait(lambda: button(f'{name} · Play'), 'its launch has ended')

    def kill(folder='standin'):
        """As a crash does, and its Wine's server goes too."""
        pid = int(out(folder, 'pid').read_text())
        server = Path(f'/proc/{pid}/task/{pid}/children').read_text().split()
        for process in (pid, *map(int, server)):
            os.kill(process, signal.SIGKILL)

    def focus():
        return [w.get_name() or w.get_role_name() for w in s.find_all(frame)
                if w.get_state_set().contains(s.Atspi.StateType.FOCUSED)]

    def on(focused, what):
        try:
            wait(lambda: focused in focus(), f'the focus on {focused} {what}', limit=5)
        except s.Failure as error:
            suspend_window.screenshot(session, session.root / 'back.png')
            raise AssertionError(f'{error}; it is on {focus()}') from None

    def comes_back(what, focused):
        wait(lambda: session.active() == 'Ferestre', 'Ferestre in front ' + what, limit=8)
        on(focused, what)
        check(f'the window is in front {what}, with the focus on {focused}', True)

    def stays_away(what, front=NOTES):
        time.sleep(2.5)
        found = session.active()
        check(f'it leaves the focus alone {what}', found == front, found)

    def press_key(*codes):
        """As on a keyboard. A controller's buttons take the same way in the window."""
        for code in codes:
            keyboard.key(code, True)
            time.sleep(.05)
            keyboard.key(code, False)
            time.sleep(.2)

    for name in (BROWSER, NOTES):
        session.start(name, [sys.executable, '-c', PROGRAM, name])
        wait(lambda: session.kwin(f"tell(workspace.windowList().some(w => w.caption === '{name}'))"), name)
    opened()
    sys.path.insert(0, str(Path(__file__).parent / 'overlay'))
    from wayland_input import KWinInput
    keyboard = KWinInput(str(session.run_dir / 'suspend-test'))
    habit, leaves = (session.root / 'games/standin' / name for name in ('habit', 'leaves'))

    for backend in ('x11', 'wayland'):
        print(f'-- games on {backend}', flush=True)
        launch = games_on(backend)
        play()
        on_window(NAME, 'w.closeWindow();')
        comes_back('after a game was closed', f'{NAME} · Play')
        play()
        kill()
        comes_back('after a game crashed', 'Report on GitHub')
        not_now()
        play()
        launch.ferestre('end', 'local-standin')
        comes_back('after a game was stopped', f'{NAME} · Play')

        play()
        done = launch.ferestre('suspend', 'local-standin')
        assert done.returncode == 0, done.stderr
        comes_back('after a game was suspended', f'{NAME} · Resume')
        launch.ferestre('resume', 'local-standin')
        wait(lambda: session.active() == NAME, 'the game again')
        time.sleep(.5)
        on_window(NAME, 'w.closeWindow();')
        comes_back('after a resumed game was closed', f'{NAME} · Play')

        play()
        in_front(NOTES)
        kill()
        ended()
        stays_away('when a game ends behind another program')
        not_now()
        play()
        on_window(NAME, 'w.minimized = true;')
        wait(lambda: session.active() == NOTES, 'the other program')
        kill()
        ended()
        stays_away('when a game ends that was minimised')
        not_now()
        play()
        in_front(NOTES)
        launch.ferestre('suspend', 'local-standin')
        wait(lambda: button(f'{NAME} · Resume'), 'it is suspended')
        stays_away('when a game is suspended behind another program')
        launch.ferestre('end', '--without-saving', 'local-standin')
        ended()
        stays_away('when a suspended game is ended')

        print(f'-- the window and the launch end apart, on {backend}', flush=True)
        leaves.touch()
        play()
        out('standin', 'left').touch()
        ended()
        leaves.unlink()
        stays_away('when a launcher ends and its game goes on', NAME)
        on_window(NAME, 'w.closeWindow();')
        comes_back('once that game was closed', f'{NAME} · Play')

        for pause in (700, 4000):
            habit.write_text(f'launcher {pause}')
            play()
            session.active()
            seen = len(session.activated)
            on_window(NAME, 'w.closeWindow();')
            wait(lambda: session.active() == NAME and len(session.activated) > seen + 1, "the game's own window")
            check(f"the game's own window is in front, {pause} ms after its launcher's", True)
            if pause < 1500:
                check('without Ferestre between them', 'Ferestre' not in session.activated[seen:],
                      session.activated[seen:])
            stays_away('after that', NAME)
            on_window(NAME, 'w.closeWindow();')
            comes_back('once that one was closed too', f'{NAME} · Play')

        habit.write_text('lingers')
        play()
        on_window(NAME, 'w.closeWindow();')
        comes_back('before the launch has ended', f'{NAME} · Return to game')
        in_front(NOTES)
        out('standin', 'over').touch()
        ended()
        stays_away('when the launch ends with another program in use')
        play()
        on_window(NAME, 'w.closeWindow();')
        wait(lambda: session.active() == NOTES, 'the other program')
        in_front(BROWSER)
        stays_away('when another program was chosen just after a game', BROWSER)
        out('standin', 'over').touch()
        ended()
        stays_away('and when its launch ends', BROWSER)

        # Ferestre's window is directly behind the game.
        def steered(what, focused):
            """The player has moved the focus in Ferestre, and the launch ends."""
            on(focused, what)
            time.sleep(2.5)
            on(focused, what)
            out('standin', 'over').touch()
            ended()
            time.sleep(2.5)
            check(f'the focus stays {what}', focused in focus() and session.active() == 'Ferestre', focus())

        def play_and_close():
            play(behind='Ferestre')
            on_window(NAME, 'w.closeWindow();')
            comes_back('when it was behind the game', f'{NAME} · Return to game')
        play_and_close()
        press_key(LEFT)
        steered('on another card', f'{OTHER_NAME} · Play')
        play_and_close()
        suspends_games(False)
        press_key(LEFT, ENTER)
        on('Suspend it and play', 'of the question')
        suspends_games(True)
        press_key(TAB)
        moved = focus()
        assert moved != ['Suspend it and play'], moved
        steered('in a dialog', moved[-1])
        press_key(ESCAPE)
        play_and_close()
        keyboard.key(CTRL, True)
        press_key(F)
        keyboard.key(CTRL, False)
        press_key(S)
        steered('in the search field', focus()[-1])
        press_key(BACKSPACE, ESCAPE)
        habit.unlink()

        play(behind='Ferestre')
        launch.ferestre('suspend', 'local-standin')
        comes_back('when it was behind a game that was suspended', f'{NAME} · Resume')
        launch.ferestre('resume', 'local-standin')
        wait(lambda: session.active() == NAME, 'the game again')
        time.sleep(.5)
        launch.ferestre('suspend', 'local-standin')
        wait(lambda: session.active() == 'Ferestre', 'Ferestre in front')
        press_key(LEFT)
        # A redraw takes the focus away for a moment.
        steered_to = f'{OTHER_NAME} · Play'
        on(steered_to, 'after the key')
        wait(lambda: button(f'{NAME} · Resume'), 'it is suspended')
        time.sleep(2.5)
        check('but not once the player has steered', focus() == [steered_to], focus())
        launch.ferestre('end', '--without-saving', 'local-standin')
        ended()

        # Another program, as soon as the game has lost the focus.
        play()
        suspend = subprocess.Popen([launch.cli, 'suspend', 'local-standin'], env=session.env,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        # It has the focus for less than `wait` takes to look again.
        by = time.monotonic() + 20
        while session.active() != NOTES and time.monotonic() < by:
            time.sleep(.01)
        in_front(BROWSER)
        suspend.wait(20)
        wait(lambda: button(f'{NAME} · Resume'), 'it is suspended')
        stays_away('when another program was chosen just after a suspend', BROWSER)
        launch.ferestre('end', '--without-saving', 'local-standin')
        ended()

    # Two games run, and the one in front ends.
    play()
    on_window('Ferestre', 'w.minimized = false; workspace.activeWindow = w;')
    suspends_games(False)
    press(f'{OTHER_NAME} · Play', lambda: button('Play both'))
    s.click_named(frame, 'Play both')
    suspends_games(True)
    wait(lambda: session.active() == OTHER_NAME, 'the other game')
    on_window('Ferestre', 'w.minimized = true;')
    in_front(NAME)
    in_front(OTHER_NAME)
    time.sleep(.5)
    launch.ferestre('suspend', 'local-other')
    wait(lambda: button(f'{OTHER_NAME} · Resume'), 'it is suspended')
    stays_away('when another game is in front after a suspend', NAME)
    launch.ferestre('resume', 'local-other')
    wait(lambda: session.active() == OTHER_NAME, 'the other game again')
    time.sleep(.5)
    on_window(OTHER_NAME, 'w.closeWindow();')
    ended(OTHER_NAME)
    stays_away('when another game is in front then', NAME)

    # What the bar does to change the game, from here: with the real bar it is
    # in suspend_window.py.
    (state / 'next-game').touch()
    launch.ferestre('suspend', 'local-standin')
    wait(lambda: button(f'{NAME} · Resume'), 'it is suspended')
    stays_away('when the bar suspends a game for the next one')
    session.start('play', [str(binaries / 'ferestre-gui'), '--play', PRODUCT])
    wait(lambda: session.active() == NAME, 'the next game')
    check('and the next game goes on', not (state / 'next-game').exists())

    # A new window finds the game that this one started.
    window.terminate()
    window.wait(10)
    opened()
    wait(lambda: button(f'{NAME} · Return to game'), 'a new window finds it')
    in_front(NOTES)
    in_front(NAME)
    time.sleep(.5)
    on_window(NAME, 'w.closeWindow();')
    comes_back('of a new window after the game was closed', f'{NAME} · Play')

    # Without the window nothing is opened, and nothing of it stays in KWin.
    def scripts():
        return session.call('gdbus', 'introspect', '--session', '--dest', 'org.kde.KWin', '--object-path', '/Scripting',
                            '--only-properties', '--recurse').stdout.count('node /Scripting/Script')
    before = scripts()
    play()
    check('KWin has one script of the window while a game runs', scripts() == before + 1, (before, scripts()))
    in_front('Ferestre')
    on_window('Ferestre', 'w.closeWindow();')
    # The question's button, and not the window's own.
    asks = wait(lambda: s.find_all(frame, name_contains='is still running'), 'the question') and s.find_all(
        frame, role='button', name='Close')
    s.click(asks[-1])
    window.wait(10)
    check('and none once the window has closed', scripts() == before, (before, scripts()))
    in_front(NAME)
    kill()
    time.sleep(3)
    check('no window is opened after a game', session.kwin(
        "tell(!workspace.windowList().some(w => w.caption === 'Ferestre'))"))
