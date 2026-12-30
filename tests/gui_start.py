#!/usr/bin/env python3
"""The options with which the window opens, in a new window and in one that is open."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile
import time

import gui_launch
import gui_smoke as s
from gui_updater import write, deadline

REPO = Path(__file__).resolve().parent.parent


def dispatch(tmp):
    """Which program the shipped AppRun starts, and with what."""
    app = Path(tmp) / 'AppDir'
    for name in ('ferestre', 'ferestre-gui'):
        write(app / 'usr/bin' / name, f'#!/bin/sh\necho {name} "$@"\n', True)
    run = app / 'AppRun'
    run.write_bytes((REPO / 'packaging/appimage/AppRun').read_bytes())
    run.chmod(0o755)
    for args, expected in (
            ([], 'ferestre-gui'), (['--fullscreen'], 'ferestre-gui --fullscreen'),
            (['--page', 'library', '--windowed'], 'ferestre-gui --page library --windowed'),
            (['--page=home'], 'ferestre-gui --page=home'), (['--play', 'A'], 'ferestre-gui --play A'),
            (['--maximized'], 'ferestre-gui --maximized'),
            (['run', 'A'], 'ferestre run A'), (['--help'], 'ferestre --help'), (['--json', 'env'], 'ferestre --json env'),
            (['--install'], 'ferestre --install')):
        said = subprocess.run([run, *args], capture_output=True, text=True).stdout.strip()
        s.check(said == expected, f'AppRun {args}: {said}')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', default='target/debug/ferestre-gui')
    binary = Path(parser.parse_args().binary).resolve()
    s.Atspi.init()
    started = []
    frame = None
    with tempfile.TemporaryDirectory(prefix='ferestre-start-ui-') as tmp:
        dispatch(tmp)
        h = Path(tmp)
        ids, _, _, env = gui_launch.prepare(h, binary)
        saved = h / 'config/ferestre/window.json'

        def kept(key):
            return json.loads(saved.read_text()).get(key) if saved.exists() else None

        def start(*args):
            with (h / 'start.log').open('ab') as out:
                process = subprocess.Popen([h / 'bin/ferestre-gui', *args], env=env, stdout=out, stderr=out)
            started.append(process)
            return process

        def window(process):
            app = s.find_app(process.pid, deadline())
            return s.wait_for(app, lambda r: next(iter(s.find_all(r, role='frame')), None), 'window', deadline())

        def is_full(frame, full):
            name = 'Exit fullscreen' if full else 'Enter fullscreen'
            s.wait_for(frame, lambda r: s.find_all(r, role='button', name=name), name, deadline())

        def close(process):
            process.terminate()
            process.wait(timeout=10)

        def answer(*args):
            return subprocess.run([h / 'bin/ferestre-gui', *args], env=env, capture_output=True, text=True, timeout=30)

        # Nothing leaves full screen without a window manager.
        with (h / 'wm.log').open('w') as out:
            started.append(subprocess.Popen(['openbox', '--sm-disable'], env=env, stdout=out, stderr=out))
        time.sleep(1)
        try:
            for wrong in (['--fullscreen', '--windowed'], ['--page', 'nowhere'], ['--what']):
                said = answer(*wrong)
                s.check(said.returncode == 1 and said.stderr.startswith('!! '), f'{wrong} is refused: {said.stderr}')
            s.check('--fullscreen' in answer('--help').stdout, 'the help names the options')
            s.check(answer('--version').returncode == 0, 'it says its version')

            write(saved, json.dumps({'fullscreen': False, 'size': [1000, 640]}))
            first = start('--fullscreen', '--page', 'settings')
            frame = window(first)
            is_full(frame, True)
            s.wait_for(frame, lambda r: any('Runtime' in t for t in s.texts(r)), 'the settings', deadline())
            time.sleep(2.5)
            s.check(kept('fullscreen') is False, f"full screen is for this time only: {kept('fullscreen')}")

            second = start('--windowed', '--page=installed')
            s.check(second.wait(timeout=20) == 0, 'the second one only says what is wanted')
            is_full(frame, False)
            s.wait_for(frame, lambda r: any('Launch Game 1' in t for t in s.texts(r)), 'the installed games', deadline())
            frames = s.find_all(s.find_app(first.pid, deadline()), role='frame')
            s.check(len(frames) == 1, 'there is one window')
            # As a streaming server or a shortcut does it, each time.
            for _ in range(2):
                s.check(start().wait(timeout=20) == 0, 'a plain second start ends by itself')
                time.sleep(1)
                frames = s.find_all(s.find_app(first.pid, deadline()), role='frame')
                s.check(len(frames) == 1, f'it opens no second window: {len(frames)}')
            # What follows soon after counts as the window's, not the person's.
            time.sleep(2.5)

            s.click_named(frame, 'Enter fullscreen')
            is_full(frame, True)
            time.sleep(1)
            s.check(kept('fullscreen') is True, 'the button is remembered as before')
            s.check(start('--fullscreen').wait(timeout=20) == 0, 'asked for what it is already')
            s.click_named(frame, 'Exit fullscreen')
            is_full(frame, False)
            time.sleep(1)
            s.check(kept('fullscreen') is False, 'the button counts after that too')
            close(first)

            write(saved, json.dumps({'fullscreen': True, 'size': [1000, 640]}))
            third = start('--windowed')
            frame = window(third)
            is_full(frame, False)
            time.sleep(1)
            s.check(kept('fullscreen') is True, 'a normal window once keeps what was saved')
            close(third)

            fourth = start('--page', 'installed', '--play', ids[0])
            frame = window(fourth)
            is_full(frame, True)
            by = time.monotonic() + 20
            while not (h / f'launch-{ids[0]}').exists():
                s.check(time.monotonic() < by, 'the title is played')
                time.sleep(.05)
            s.check('panicked at' not in (h / 'start.log').read_text(), 'nothing panicked')
            print('all start checks passed', flush=True)
        except Exception:
            log = h / 'start.log'
            print(log.read_text() if log.exists() else '', flush=True)
            if frame is not None:
                s.dump(frame, 'start failure')
            raise
        finally:
            for file in h.glob('launch-*'):
                (h / file.name.replace('launch-', 'ready-')).touch()
                (h / file.name.replace('launch-', 'end-')).touch()
            for process in started:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)
            # What stands in for the game still writes to the folder.
            time.sleep(1)


if __name__ == '__main__':
    main()
