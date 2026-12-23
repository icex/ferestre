#!/usr/bin/env python3
"""ferestre-chat where something it needs is not there. It must say so in one
line and end, and never crash.

    chat_missing.py webkit|window|layer-shell|sandbox|sandbox-container|bubblewrap --chat BIN

`webkit` is for a system without WebKitGTK, `window` tries the program without
ferestre-chat-view beside it, and `layer-shell` without that library. `sandbox` is for a system that lets nobody
make a sandbox, where WebKit ends the program, and `sandbox-container` for one
where WebKit would go on without it. `bubblewrap` is a system without that.
Meant for
the containers of tests/run-chat-tests.sh.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

EXPECTED = {'webkit': 'WebKitGTK', 'window': 'ferestre-chat-view', 'layer-shell': 'layer',
            'sandbox': 'does not let Bubblewrap', 'sandbox-container': 'does not let Bubblewrap',
            'bubblewrap': 'Bubblewrap is not installed'}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('what', choices=EXPECTED)
    parser.add_argument('--chat', type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='chat-missing-') as folder:
        chat = args.chat
        if args.what == 'window':
            chat = Path(shutil.copy(chat, folder))
        env = dict(os.environ, HOME=folder, XDG_STATE_HOME=f'{folder}/state')
        if args.what == 'layer-shell':
            env['FERESTRE_GTK3_LAYER_SHELL_LIBRARY'] = '/missing'
        display = 'x11' if args.what in ('sandbox', 'sandbox-container', 'bubblewrap') else 'layer'
        env['XDG_RUNTIME_DIR'] = folder
        hello = {'cmd': 'hello', 'version': 1, 'player': '0' * 32, 'display': display, 'output': None}
        run = subprocess.run([chat], input=json.dumps(hello) + '\n', env=env, capture_output=True, text=True,
                             timeout=40)
    print(run.stdout, run.stderr, run.returncode)
    left = subprocess.run(['pgrep', '-af', 'WebKit|chat-view|bwrap'], capture_output=True, text=True).stdout
    print('left:', left)
    events = [json.loads(line) for line in run.stdout.splitlines()]
    good = (len(events) == 1 and events[0]['event'] == 'unavailable'
            and EXPECTED[args.what].lower() in events[0]['reason'].lower()
            and run.returncode in (0, 1) and 'panicked' not in run.stderr and not left)
    print('ok  ' if good else 'FAIL', args.what)
    sys.exit(not good)


if __name__ == '__main__':
    main()
