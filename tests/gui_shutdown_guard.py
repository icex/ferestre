#!/usr/bin/env python3
"""The warning before a shutdown while games are suspended (`--shutdown-guard`).

The games are the stand-ins of tests/gui_suspended_sidebar.py, and who ends the
session is tests/fake_session_end.py: a logind on a bus of its own, with GNOME's
session manager, one like Plasma's or none. What the real desktops do is for
tests/shutdown_desktop.py. No stand-in can be saved to the disk, so this has what the
window does while that is tried, takes long or fails; that it works is for
tests/restart/desktop/end.sh.

    tests/gui_shutdown_guard.py [--binary target/debug/ferestre-gui] [--pictures DIR]
"""
import argparse
import contextlib
import fcntl
import os
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

import gui_smoke as s
from controller_driver import start_window_manager
from gui_friends import write
from gui_suspended_sidebar import Kept, Launch, prepare

REPO = Path(__file__).resolve().parent.parent
FARM, RACER = 'Tiny Farm', 'Made-up Racer'
ANYWAY = 'Shut down or sign out anyway'
SAVE, AGAIN = 'Save to disk and continue', 'Try again and continue'
CLOSE, CLOSE_ONE = 'Close games and continue', 'Close game and continue'


def on_any_drive(text):
    """The window names an SSD, and calls any other drive a disk."""
    return (text or '').replace('SSD', 'disk')


class Game(Launch):
    """One whose control group does what the kernel's would."""

    ended = []

    def __init__(self, home, number, name):
        super().__init__(home, number, name, frozen=True)
        self.name, self.is_over = name, threading.Event()
        for file in ('cgroup.freeze', 'cgroup.kill'):
            write(self.group / file, '')
        self.kernel = threading.Thread(target=self.follow, daemon=True)
        self.kernel.start()

    def follow(self):
        while not self.is_over.wait(.01):
            if (self.group / 'cgroup.kill').read_text().strip() == '1':
                # A real one takes a moment too.
                time.sleep(.3)
                self.ended.append(self.name)
                return self.end()
            if (self.group / 'cgroup.freeze').read_text().strip() == '0':
                self.freeze(False)

    def is_suspended(self):
        return 'frozen 1' in (self.group / 'cgroup.events').read_text()

    def end(self):
        self.is_over.set()
        # Both write the group's files. It may be at the end of the game itself.
        if threading.current_thread() is not self.kernel:
            self.kernel.join()
        if self.process.poll() is None:
            super().end()

    def has_room(self):
        """It runs in a private room, so it can be kept over a restart."""
        started = self.record['run-started']
        write(self.home / f'{self.id}.room', f'{self.process.pid} {started}\n')
        self.write(room={'state': str(self.home / f'{self.id}.room'), 'game': str(self.home), 'runtime': str(self.home),
                         'place': str(self.home / 'state/ferestre/suspended-over-restart')})

    @contextlib.contextmanager
    def is_moving(self):
        """Somebody is at it, and has not ended."""
        with (self.file.parent / 'lock').open('w') as work:
            fcntl.flock(work, fcntl.LOCK_EX)
            self.write(moving=True)
            yield

    def written(self):
        """What there is of its save while that is under way."""
        return self.home / f'state/ferestre/suspended-over-restart/{self.id}.part/game'

    def resume(self):
        """By something else than the window: its group is thawed, and the record says so."""
        write(self.group / 'cgroup.freeze', '0')
        s.wait_for(s.Atspi.get_desktop(0), lambda _: not self.is_suspended(), 'the thaw', time.monotonic() + 5)
        self.write(**{'suspended-at': None})


class Ends:
    """The stand-in for who ends the session, and what it has said."""

    def __init__(self, kind, env):
        self.process = subprocess.Popen([sys.executable, REPO / 'tests/fake_session_end.py', kind], env=env, text=True,
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.lines, self.seen = queue.Queue(), []
        threading.Thread(target=lambda: [self.lines.put(line.strip()) for line in self.process.stdout],
                         daemon=True).start()

    def tell(self, order):
        self.process.stdin.write(order + '\n')
        self.process.stdin.flush()

    def until(self, start, what=None, limit=15):
        """The first line that begins with this, and all before it are done with."""
        deadline = time.monotonic() + limit
        while True:
            try:
                line = self.lines.get(timeout=max(.01, deadline - time.monotonic()))
            except queue.Empty:
                raise s.Failure(f'no {what or start}, only {self.seen[-8:]}') from None
            self.seen.append(line)
            if line.startswith(start):
                return line

    def all(self, *starts):
        """Until there was one that begins with each of these, in the order they came."""
        said, missing = [], list(starts)
        while missing:
            said.append(self.until('', ' and '.join(missing)))
            missing = [start for start in missing if not said[-1].startswith(start)]
        return said

    def is_locked(self):
        """The lock is there again: taken now, or kept since the window asked."""
        self.quiet(1)
        locks = [line for line in self.seen if line.startswith(('lock|block', 'unlock|block'))]
        if not locks[-1].startswith('lock'):
            self.until('lock|block')

    def quiet(self, seconds=1.5):
        """What it says in this time."""
        time.sleep(seconds)
        said = []
        while not self.lines.empty():
            said.append(self.lines.get())
        self.seen += said
        return said


class Test:
    def __init__(self, home, env, pictures):
        self.home, self.env, self.pictures = home, env, pictures
        self.log = home / 'guard.log'
        self.running = []

    def begin(self, kind, *names, rooms=(), **more):
        """Games, some of them in `rooms`, who ends the session, and a guard."""
        self.finish()
        self.games = {name: Game(self.home, number, name) for number, name in enumerate(names)}
        for name in rooms:
            self.games[name].has_room()
        (self.home / 'notified').unlink(missing_ok=True)
        write(self.home / 'config/ferestre/settings.toml',
              f'[suspend-games]\nenabled = true\nover-restart = {str(bool(rooms)).lower()}\n')
        # Those that keep games, one of which does not work.
        for tool in ('room', 'criu'):
            write(self.home / tool, '#!/bin/sh\necho "it does not work" >&2\nexit 1\n', True)
        Game.ended.clear()
        self.ends = Ends(kind, self.env)
        env = dict(self.env, FERESTRE_ROOM_BIN=str(self.home / 'room'), FERESTRE_CRIU_BIN=str(self.home / 'criu'), **more)
        env.pop('SESSION_MANAGER', None)
        if kind == 'plasma':
            env['SESSION_MANAGER'] = self.ends.until('address').split('|', 1)[1]
        self.ends.until('ready')
        self.guard_env = env
        self.guard = self.start()
        return self.ends

    def start(self):
        with self.log.open('ab') as log:
            guard = subprocess.Popen([self.home / 'bin/ferestre-gui', '--shutdown-guard'], env=self.guard_env,
                                     stdout=log, stderr=log)
        self.running.append(guard)
        return guard

    def finish(self):
        for guard in self.running:
            if guard.poll() is None:
                guard.kill()
            guard.wait()
        self.running.clear()
        for game in getattr(self, 'games', {}).values():
            game.end()
        if hasattr(self, 'ends'):
            self.ends.process.stdin.close()
            self.ends.process.wait(10)

    def has_ended(self, guard=None, limit=5):
        try:
            return (guard or self.guard).wait(limit) == 0
        except subprocess.TimeoutExpired:
            return False

    def asked(self):
        """The desktop begins to shut down, and lets the guard ask. Returns its window."""
        self.ends.tell('save')
        self.ends.all('ask', 'unlock|block')
        self.ends.tell('ask')
        return self.window()

    def says(self, *parts, limit=s.TIMEOUT):
        """What the window says once it says all of this."""
        def said(app):
            text = ' '.join(self.texts(frame) for frame in s.find_all(app, role='frame'))
            return text if all(part in text for part in parts) else None
        app = s.find_app(self.guard.pid, time.monotonic() + s.TIMEOUT)
        return s.wait_for(app, said, f'“{" … ".join(parts)}”', time.monotonic() + limit)

    def buttons(self, frame):
        names = [on_any_drive(node.get_name()) for node in s.find_all(frame, role='button')]
        return [name for name in names if name in (SAVE, AGAIN, CLOSE, CLOSE_ONE, ANYWAY, 'Cancel')]

    def window(self):
        app = s.find_app(self.guard.pid, time.monotonic() + s.TIMEOUT)
        return s.wait_for(app, lambda r: next(iter(s.find_all(r, role='frame')), None), 'the window',
                          time.monotonic() + s.TIMEOUT)

    def has_window(self):
        for number in range(s.Atspi.get_desktop(0).get_child_count()):
            app = s.Atspi.get_desktop(0).get_child_at_index(number)
            try:
                if app and app.get_process_id() == self.guard.pid and s.find_all(app, role='frame'):
                    return True
            except Exception:
                pass
        return False

    def texts(self, frame):
        return on_any_drive(' '.join(text for text in s.texts(frame) if text))

    def press(self, frame, name):
        button = s.wait_for(frame, lambda r: next((n for n in s.find_all(r, role='button') if on_any_drive(n.get_name()) == name), None), name,
                            time.monotonic() + s.TIMEOUT)
        s.click(button)

    def picture(self, name):
        if self.pictures:
            time.sleep(.5)
            self.pictures.mkdir(parents=True, exist_ok=True)
            subprocess.run(['import', '-window', 'root', str(self.pictures / f'{name}.png')], check=True)

    # The tests.

    def as_on_plasma(self):
        ends = self.begin('plasma', FARM, RACER)
        ends.until('registered')
        said = ends.all('saved', 'lock|block', 'lock|delay')
        s.check('saved|True' in said, 'the first save, which is for no shutdown, is answered')
        lock = next(line for line in said if line.startswith('lock|block'))
        s.check(lock.split('|')[2:4] == ['shutdown', 'Ferestre'], f'the lock is on a shutdown only, not on sleep: {lock}')
        s.check('2 suspended games' in lock and FARM in lock and RACER in lock, 'and says which games are lost')
        s.check(not self.has_window(), 'no window before a shutdown')
        name = Path(f'/proc/{self.guard.pid}/comm').read_text().strip()
        s.check(name != 'ferestre-gui', f'it is not taken for the window that downloads: {name}')
        second = self.start()
        s.check(self.has_ended(second), 'a second guard ends by itself')
        s.check(ends.quiet(.5) == [], 'and takes nothing')

        ends.tell('save')
        ends.all('ask', 'unlock|block')
        s.check(True, 'the lock is gone before Plasma goes on, or it would refuse the shutdown')
        s.check(not self.has_window(), 'the window waits for its turn')
        ends.tell('ask')
        frame = self.window()
        text = self.texts(frame)
        s.check(all(part in text for part in ('2 games are suspended', FARM, RACER, 'Goes on by itself in ')),
                f'the window names both: {text}')
        s.check('turn on Settings → Suspend games' in text and SAVE not in self.buttons(frame),
                'and how games can be kept from now on, but offers nothing that would not work')
        self.picture('plasma')
        s.check(not any(line.startswith('answered') for line in ends.quiet(1)), 'the shutdown waits')
        self.press(frame, f'Resume {FARM}')
        s.check(ends.until('answered') == 'answered|True', 'Resume cancels the shutdown')
        ends.until('saved')
        ends.tell('cancel')
        # Its text may be the old one at first.
        ends.until('lock|block|shutdown|Ferestre|1 suspended game loses')
        s.check(True, 'the lock is back, and names the game that is left')
        s.check(not self.games[FARM].is_suspended() and self.games[RACER].is_suspended(), 'that game goes on, alone')

        ends.tell('save')
        ends.all('ask', 'unlock|block')
        ends.tell('ask')
        frame = self.window()
        s.check('1 game is suspended' in self.texts(frame), 'the next time, it is about the one that is left')
        self.press(frame, 'Cancel')
        s.check(ends.until('answered') == 'answered|True', 'Cancel cancels')
        ends.until('saved')
        ends.tell('cancel')
        ends.is_locked()

        ends.tell('save')
        ends.all('ask', 'unlock|block')
        ends.tell('ask')
        self.press(self.window(), ANYWAY)
        s.check(ends.until('answered') == 'answered|False', '“anyway” lets it go on')
        ends.until('saved')
        ends.tell('die')
        ends.until('left')
        # Longer than it takes until it tries again.
        said = ends.quiet(11)
        s.check(said == [], f'and no lock comes back: {said}')
        s.check(self.games[RACER].is_suspended(), 'the game is left to the desktop, or to logind')
        ends.tell('back')
        ends.all('registered', 'lock|block')
        s.check(True, 'unless the session goes on: a window did not close, and the player cancelled there')

    def as_on_plasma_and_cancelled_elsewhere(self):
        ends = self.begin('plasma', FARM)
        ends.all('saved', 'lock|block', 'lock|delay')
        ends.tell('save')
        ends.all('ask', 'unlock|block')
        ends.tell('cancel')
        ends.all('saved', 'lock|block')
        s.check(True, 'the lock is back after a shutdown that another program cancelled')
        ends.tell('save')
        ends.all('ask', 'unlock|block')
        ends.tell('ask')
        self.window()
        ends.until('lock|block')
        s.check(True, 'while it asks, nothing goes past it either')
        # `ferestre end` wakes it to save.
        farm = self.games[FARM]
        write(farm.group / 'cgroup.freeze', '0')
        farm.write(**{'closing': True, 'suspended-at': None})
        s.check(ends.quiet(3) == [] and self.has_window(), 'one that is told to end is waited for')
        write(farm.group / 'cgroup.freeze', '1')
        time.sleep(.1)
        farm.freeze(True)
        farm.write(**{'closing': False, 'suspended-at': int(time.time())})
        time.sleep(1.5)
        # From the taskbar.
        self.games[FARM].resume()
        s.check(ends.until('answered') == 'answered|True', 'a game that is brought back otherwise cancels it too')
        s.check(self.has_ended(), 'and with no game left, the guard ends')

    def as_on_gnome(self):
        ends = self.begin('gnome', FARM, RACER)
        s.check(ends.until('registered').endswith('io.github.icex.ferestre'), 'GNOME knows it as Ferestre')
        ends.all('lock|block', 'lock|delay')
        ends.tell('QueryEndSession other')
        s.check(ends.quiet() == [], 'what another program is asked is not for it')
        ends.tell('QueryEndSession')
        s.check(ends.until('') == 'unlock|block', 'the lock is gone first, or GNOME gives up without a word')
        answer = ends.until('response')
        s.check(answer.startswith('response|False|2 suspended games lose what is'), f'GNOME gets our text: {answer}')
        s.check(not self.has_window(), 'GNOME shows its own window')
        ends.tell('CancelEndSession')
        ends.until('lock|block')
        frame = self.window()
        text = self.texts(frame)
        s.check('Nothing was ended' in text and 'Goes on by itself' not in text, f'then ours is there: {text}')
        self.picture('gnome')
        self.press(frame, f'Resume {RACER}')
        s.wait_for(frame, lambda _: not self.games[RACER].is_suspended(), 'the game', time.monotonic() + 5)
        ends.tell('QueryEndSession')
        ends.until('response|False|1 suspended game')
        ends.tell('EndSession')
        s.check(ends.until('response') == 'response|True|', 'and what the player chose there is not held up')

    def a_save_on_gnome(self):
        """After Cancel in GNOME's window. Nothing waits for it, so nothing goes on by itself either."""
        ends = self.begin('gnome', FARM, rooms=(FARM,))
        ends.all('lock|block', 'lock|delay')
        ends.tell('QueryEndSession')
        ends.until('response|False|1 suspended game')
        ends.tell('CancelEndSession')
        frame = self.window()
        save = [on_any_drive(n.get_name()) for n in s.find_all(frame, role='button') if 'Save' in n.get_name()]
        s.check(save == ['Save to disk'] and CLOSE_ONE not in self.buttons(frame), f'it can be saved there: {save}')
        farm = self.games[FARM]
        with farm.is_moving():
            self.press(frame, 'Save to disk')
            self.says(f'Saving {FARM}', 'Do not shut down until this is done')
            (self.home / 'criu').unlink()
            farm.write(moving=False)
        text = self.says('1 game could not be saved', 'Nothing was ended')
        s.check('waits for your answer' not in text and farm.is_suspended(), f'and a failure is told: {text}')

    def with_nobody_to_ask(self):
        ends = self.begin('nobody', FARM, RACER)
        ends.all('lock|block', 'lock|delay')
        s.wait_for(s.Atspi.get_desktop(0), lambda _: (self.home / 'notified').exists(), 'a notification',
                   time.monotonic() + 10)
        told = (self.home / 'notified').read_text()
        s.check('2 suspended games' in told and 'Save before you shut down' in told, 'it is said beforehand')
        s.check(ends.quiet(2) == [], 'the locks are not asked for again and again')
        s.check((self.home / 'notified').read_text() == told, 'and it is said once')
        ends.tell('down true')
        ends.until('unlock|delay')
        s.check(sorted(Game.ended) == [RACER, FARM], f'logind waits until both are ended: {Game.ended}')
        s.check(self.has_ended(), 'and the guard ends with them')

    def a_save_that_fails(self):
        kept = Kept(self.home, 7, 'Paper Orchard')
        ends = self.begin('plasma', FARM, RACER, rooms=(FARM,))
        ends.all('saved', 'lock|block', 'lock|delay')
        frame = self.asked()
        text = self.texts(frame)
        s.check(all(part in text for part in (
            '2 games are suspended', 'Ferestre can save 1 of them to the disk first', 'The other one cannot be saved',
            'Cannot be saved: It was started while keeping games over a restart was off.',
            '1 more suspended game is on the disk already and stays there', 'Saves and goes on by itself in ')),
            f'one game can be saved, one cannot, and one is saved: {text}')
        s.check(self.buttons(frame) == [SAVE, CLOSE, 'Cancel'], f'three choices: {self.buttons(frame)}')
        self.picture('can-be-saved')
        (self.home / 'criu').unlink()
        self.press(frame, SAVE)
        text = self.says('1 game could not be saved', FARM, 'Not saved: What Ferestre ran beside it has ended.')
        s.check('The computer waits for your answer' in text and 'by itself' not in text, f'it asks again: {text}')
        said = ends.quiet(2)
        s.check(not any(line.startswith('answered') for line in said), f'and the shutdown waits: {said}')
        s.check(all(game.is_suspended() for game in self.games.values()) and not Game.ended, 'no game is lost by that')
        self.picture('not-saved')
        frame = self.window()
        s.check(self.buttons(frame) == ['Cancel', CLOSE], f'nothing is offered that cannot work: {self.buttons(frame)}')
        write(self.home / 'criu', '#!/bin/sh\nexit 1\n', True)
        s.wait_for(s.find_app(self.guard.pid, time.monotonic() + s.TIMEOUT), lambda _: self.has_window() and self.buttons(self.window()) == [AGAIN, CLOSE, 'Cancel'],
                   'another try', time.monotonic() + 10)
        s.check('by itself' not in self.texts(self.window()), 'once it could work it can be tried again')
        self.picture('try-again')
        (self.home / 'criu').unlink()
        s.wait_for(s.find_app(self.guard.pid, time.monotonic() + s.TIMEOUT), lambda _: self.has_window() and self.buttons(self.window()) == ['Cancel', CLOSE],
                   'no other try', time.monotonic() + 10)
        frame = self.window()
        self.press(frame, CLOSE)
        s.check('answered|False' in ends.all('answered', 'saved'), 'the player lets them go')
        ends.tell('down true')
        ends.until('unlock|delay')
        s.check(sorted(Game.ended) == [RACER, FARM], 'both are ended')
        s.check(self.has_ended(), 'and the guard ends')
        s.check(kept.dir.is_dir(), 'the game that was on the disk before is still there')
        shutil.rmtree(kept.dir)
        (self.home / f'state/ferestre/game-scopes/{kept.id}.json').unlink()

    def a_kept_game_stays_when_others_are_ended(self):
        ends = self.begin('nobody', FARM, RACER, rooms=(FARM,))
        ends.all('lock|block', 'lock|delay')
        # Suspended, and kept over a restart.
        farm = self.games[FARM]
        copy = Path(farm.record['room']['place']) / farm.id
        write(copy / 'game', 'x')
        farm.write(kept={'yes': {'bytes': 1}})
        ends.until('lock|block|shutdown|Ferestre|1 suspended game loses')
        ends.tell('down true')
        ends.until('unlock|delay')
        s.check(sorted(Game.ended) == [RACER, FARM], f'logind waits until both are ended: {Game.ended}')
        s.check(copy.is_dir(), 'but what is kept on the disk is not deleted')
        shutil.rmtree(copy)

    def a_save_that_takes_long(self):
        ends = self.begin('plasma', FARM, rooms=(FARM,), FERESTRE_SHUTDOWN_SLOW_S='3')
        ends.all('saved', 'lock|block', 'lock|delay')
        farm = self.games[FARM]
        with farm.is_moving():
            frame = self.asked()
            s.check('is suspended' in self.texts(frame) and self.buttons(frame) == [SAVE, CLOSE_ONE, 'Cancel'],
                    'one that is only just being suspended can be saved too')
            self.press(frame, SAVE)
            self.says(f'Saving {FARM}', 'Getting ready')
            ends.until('lock|block', 'lock on whoever goes past the desktop')
            for size in range(1, 6):
                write(farm.written(), 'x' * size * 1_000_000)
                time.sleep(1)
            s.check(CLOSE not in self.buttons(self.window()), 'nothing is said while it goes on')
            self.says('5 MB written')
            self.picture('saving')
            self.says('This takes a while', limit=8)
            self.picture('slow')
            s.check(self.buttons(self.window()) == [CLOSE, 'Cancel'], 'the player decides, and nothing goes on by itself')
            s.check(not any(line.startswith('answered') for line in ends.quiet(1)), 'the shutdown still waits')
            self.press(self.window(), 'Cancel')
            s.check(ends.all('answered', 'saved')[0] == 'answered|True', 'Cancel does not wait for the save')
            ends.tell('cancel')
            time.sleep(1.5)
            s.check(not self.has_window() and self.guard.poll() is None, 'the guard stays with it')
            farm.write(kept={'no': {'why': 'So it was.'}}, moving=False)
        shutil.rmtree(farm.written().parent)
        time.sleep(1.5)
        s.check(farm.is_suspended() and self.guard.poll() is None, 'and the game is as it was')
        frame = self.asked()
        self.press(frame, CLOSE_ONE)
        s.check(ends.until('answered') == 'answered|False', 'the next time it can be closed')

    def a_save_that_nobody_answers_for(self):
        ends = self.begin('plasma', FARM, rooms=(FARM,), FERESTRE_SHUTDOWN_ANSWER_S='4')
        ends.all('saved', 'lock|block', 'lock|delay')
        farm = self.games[FARM]
        with farm.is_moving():
            self.asked()
            self.says(f'Saving {FARM}')
            s.check(True, 'without an answer it is saved, not ended')
            # It is written, but not as it should be.
            copy = farm.written().parent.with_suffix('')
            write(copy / 'game', 'x')
            farm.write(kept={'yes': {'bytes': 1}}, moving=False)
            self.says('Checking what was written')
        self.says('1 game could not be saved', 'Not saved: What was written to the disk could not be read back.')
        s.check(not copy.exists(), 'a save that is no good is not taken for one')
        s.check(not any(line.startswith('answered') for line in ends.quiet(6)), 'and then nothing goes on by itself')
        self.press(self.window(), 'Cancel')
        s.check(ends.until('answered') == 'answered|True', 'Cancel cancels')

    def one_that_comes_too_late_for_the_window(self):
        ends = self.begin('plasma', FARM, RACER)
        ends.all('saved', 'lock|block', 'lock|delay')
        racer = self.games[RACER]
        racer.resume()
        ends.until('lock|block|shutdown|Ferestre|1 suspended game loses')
        frame = self.asked()
        s.check(RACER not in self.texts(frame), 'the window names one game')
        button = next(iter(s.find_all(frame, role='button', name=ANYWAY)))
        ends.quiet(1)
        write(racer.group / 'cgroup.freeze', '1')
        racer.freeze(True)
        racer.write(**{'suspended-at': int(time.time())})
        # Before the window can know of it.
        s.click(button)
        text = self.says('2 games are suspended', RACER)
        said = [line for line in ends.quiet(2) if line.startswith('answered')]
        s.check(said == [] and not Game.ended, f'its button does not end a game that it did not name: {said}, {text}')
        self.press(self.window(), ANYWAY)
        s.check(ends.until('answered') == 'answered|False', 'the next one does')

    def a_game_that_runs_again(self):
        """Without KWin a game that could not be saved cannot be put aside again."""
        ends = self.begin('plasma', FARM, rooms=(FARM,))
        ends.all('saved', 'lock|block', 'lock|delay')
        self.press(self.asked(), SAVE)
        s.check(ends.until('answered', limit=30) == 'answered|True', 'a game that runs again cancels the shutdown')
        s.check(not self.games[FARM].is_suspended() and not Game.ended, 'it goes on')
        s.check('runs again' in (self.home / 'notified').read_text(), 'and the player hears why')
        s.check(self.has_ended(), 'the guard ends with that')

    def killed(self):
        ends = self.begin('nobody', FARM)
        ends.until('lock|delay')
        self.guard.send_signal(signal.SIGKILL)
        s.check(sorted((ends.until('unlock'), ends.until('unlock'))) == ['unlock|block', 'unlock|delay'],
                'a guard that is killed leaves no lock')
        self.guard = self.start()
        ends.until('lock|block', 'lock of the next one')
        self.games[FARM].resume()
        s.check(self.has_ended(), 'it ends with the last suspended game')

    def while_one_is_being_suspended(self):
        ends = self.begin('nobody', FARM, RACER)
        lock = ends.all('lock|block', 'lock|delay')
        s.check(any('2 suspended games' in line for line in lock), 'both are held')
        # Its programs still run, and whoever suspends it is at work.
        racer = self.games[RACER]
        racer.freeze(False)
        with (racer.file.parent / 'lock').open('w') as work:
            fcntl.flock(work, fcntl.LOCK_EX)
            racer.write(**{'suspended-at': None, 'moving': True})
            self.games[FARM].resume()
            said = ends.until('lock|block')
            s.check('1 suspended game' in said and RACER in said, f'one that is being suspended counts too: {said}')
            s.check(not self.has_ended(limit=2), 'and the guard stays for it')
        s.check(self.has_ended(), 'until that has come to nothing')

    def hanging(self):
        ends = self.begin('gnome', FARM)
        ends.all('lock|block', 'lock|delay')
        # A disk that does not answer: nobody writes to this.
        stuck = self.games[FARM].file.with_name('ffffffffffffffff.json')
        os.mkfifo(stuck)
        s.check(ends.until('unlock', limit=20) == 'unlock|block', 'a guard that hangs stops no shutdown for good')
        s.check(self.guard.poll() is None, 'it is still there')
        stuck.open('w').close()
        stuck.unlink()
        ends.until('lock|block')
        s.check(True, 'and has the lock again when it goes on')

    def without_a_window(self):
        ends = self.begin('plasma', FARM)
        ends.all('saved', 'lock|block', 'lock|delay')
        self.guard.kill()
        self.guard.wait()
        for key in ('DISPLAY', 'WAYLAND_DISPLAY'):
            self.guard_env.pop(key, None)
        ends.quiet(.5)
        self.guard = self.start()
        ends.all('saved', 'lock|block', 'lock|delay')
        ends.tell('save')
        ends.all('ask', 'unlock|block')
        ends.tell('ask')
        s.check(ends.until('answered') == 'answered|False', 'where no window can be shown, the shutdown is not held up')


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--binary', default=str(REPO / 'target/debug/ferestre-gui'))
    parser.add_argument('--pictures', type=Path, help='leave pictures of the window here (needs ImageMagick)')
    args = parser.parse_args()
    s.Atspi.init()
    with tempfile.TemporaryDirectory(prefix='ferestre-guard-') as tmp:
        home = Path(tmp)
        env = prepare(home, args.binary)
        # Notifications are written down.
        write(home / 'tools/gdbus', f'#!/bin/sh\ncase "$*" in *Notif*) printf "%s\\n" "$@" >> {home}/notified;; esac\n',
              True)
        env['PATH'] = f"{home / 'tools'}:{env['PATH']}"
        # Never the computer's own logind.
        bus = subprocess.Popen(['dbus-daemon', '--session', '--nofork', '--print-address'], stdout=subprocess.PIPE,
                               text=True, env={**os.environ, 'HOME': str(home)})
        env['DBUS_SYSTEM_BUS_ADDRESS'] = bus.stdout.readline().strip()
        assert env['DBUS_SYSTEM_BUS_ADDRESS']
        env['ICEAUTHORITY'] = str(home / 'iceauthority')
        test, wm = Test(home, env, args.pictures), start_window_manager()
        try:
            for one in (test.as_on_plasma, test.as_on_plasma_and_cancelled_elsewhere, test.as_on_gnome, test.a_save_on_gnome,
                        test.with_nobody_to_ask, test.a_save_that_fails, test.a_kept_game_stays_when_others_are_ended,
                        test.a_save_that_takes_long, test.a_save_that_nobody_answers_for,
                        test.one_that_comes_too_late_for_the_window, test.a_game_that_runs_again,
                        test.killed, test.hanging, test.while_one_is_being_suspended,
                        test.without_a_window):
                print(f'-- {one.__name__}', flush=True)
                one()
            s.check('panicked at' not in test.log.read_text(), 'nothing panicked')
            print('all checks of the warning before a shutdown passed', flush=True)
        except Exception:
            print(test.log.read_text()[-3000:] if test.log.exists() else '', flush=True)
            raise
        finally:
            test.finish()
            for running in (wm, bus):
                running.terminate()
                running.wait(timeout=10)


if __name__ == '__main__':
    main()
