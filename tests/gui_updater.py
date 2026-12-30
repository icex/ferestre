#!/usr/bin/env python3
"""Offline GTK wiring: update banner, what is new, failure, cancellation and rollback.

Runs with a private home, copied GUI and sibling CLI fixtures. No release key,
real AppImage, credentials, game files or production window is touched.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import time

import gui_smoke as s
from controller_driver import Driver, focus, start_window_manager
from gui_controller import SDL


def write(path, text, executable=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    # Whole or not at all: somebody may be reading it.
    part = path.with_name(path.name + ".new")
    part.write_text(text)
    if executable:
        part.chmod(0o755)
    part.replace(path)


# What `check-app-updates` says is new. The first is no markup and stays as it is.
NOTES = [
    {'version': '0.1.16', 'items': ['Saves <b>R&D</b> &amp; more', 'The screen stays on']},
    {'version': '0.1.15', 'items': ['An older change']},
]
UP, DOWN, ENTER, ESCAPE = 0xff52, 0xff54, 0xff0d, 0xff1b
PAD_A, PAD_UP, PAD_DOWN, PAD_LEFT, PAD_RIGHT = 0, 11, 12, 13, 14


def deadline():
    return time.monotonic() + s.TIMEOUT


CLI = r'''#!/usr/bin/env python3
import hashlib,json,os,select,sys,time
from pathlib import Path
h=Path(os.environ['HOME'])
with (h/'calls').open('a') as f: f.write(' '.join(sys.argv[1:])+'\n')
cmd=sys.argv[1]
mode=(h/'mode').read_text()
if cmd=='check-app-updates':
    if mode=='offline': sys.exit(1)
    print((h/'update-state.json').read_text());sys.exit(0)
if cmd=='self-update':
    (h/'started').touch()
    if '--expected-appimage-sha256' in sys.argv:
        expected=sys.argv[sys.argv.index('--expected-appimage-sha256')+1]
        if hashlib.sha256((h/'fixture.AppImage').read_bytes()).hexdigest()!=expected:
            sys.stderr.write('!! The AppImage was replaced; restart Ferestre before updating\n');sys.exit(1)
    if mode=='cancel':
        select.select([sys.stdin],[],[],20)
        sys.stdin.buffer.read(1)
        (h/'cancelled').touch();sys.exit(130)
    if mode=='fail':
        sys.stderr.write('!! The signature does not match; the previous Ferestre was kept\n');sys.exit(1)
    status=json.loads((h/'update-state.json').read_text())
    applied=None
    if mode.startswith('restart-'):
        target=h/'fixture.AppImage';backup=h/'.fixture.AppImage.123-1.previous'
        original=target.read_bytes();new=(h/'cannot-start.AppImage').read_bytes()
        backup.write_bytes(original);backup.chmod(0o755)
        target.write_bytes(new);target.chmod(0o755)
        applied={'target':str(target),'backup':str(backup),'installed_sha256':hashlib.sha256(new).hexdigest(),'previous_sha256':hashlib.sha256(original).hexdigest()}
    status['launcher']=None;status['runtime']=None
    (h/'update-state.new').write_text(json.dumps(status));(h/'update-state.new').replace(h/'update-state.json')
    print(json.dumps({'schema':1,'updated':['Ferestre 0.1.16','Runtime 11.0.20261103.1'],'appimage':applied}))
    sys.exit(0)
print('{}')
'''


class Window:
    def __init__(self, binary, home, mode):
        self.home = home
        home.mkdir(parents=True, mode=0o700)
        self.binary = home / 'usr/bin/ferestre-gui'
        self.binary.parent.mkdir(parents=True)
        shutil.copy2(binary, self.binary)
        write(home / 'usr/bin/ferestre', CLI, True)
        write(home / 'mode', mode)
        write(home / 'usr/lib/ferestre/VERSION', '0.1.15\n')
        write(home / 'config/gtk-4.0/settings.ini', '[Settings]\ngtk-enable-animations=false\n')
        write(home / 'runtime/proton', '#!/bin/sh\nexit 0\n', True)
        write(home / 'runtime/version', '11.0.20261023.1\n')
        (home / 'recipes').mkdir()
        shutil.copy2('titles/capabilities.toml', home / 'recipes/capabilities.toml')
        write(home / 'client/xodus-cli', '#!/usr/bin/env python3\nimport json,sys\nif sys.argv[1:2]==["account-profiles"]:\n print(json.dumps({"schema":1,"capabilities":["store-player-accounts"],"profiles":[],"default_profile":None}))\nelse: sys.exit(1)\n', True)
        status = {'schema': 1, 'launcher': {'component': 'launcher', 'version': '0.1.16', 'tag': 'v0.1.16', 'asset': 'ferestre-0.1.16-x86_64.AppImage', 'url': 'https://github.com/icex/ferestre/releases/download/v0.1.16/ferestre-0.1.16-x86_64.AppImage', 'signature_url': '', 'sha256': '00' * 32}, 'runtime': {'component': 'runtime', 'version': '11.0.20261103.1', 'tag': 'runtime-11.0.20261103.1', 'asset': '', 'url': '', 'signature_url': '', 'sha256': '00' * 32}, 'appimage': str(home / 'fixture.AppImage'), 'launcher_unavailable': None}
        # 'fail' answers as versions up to 0.1.37 do: without the field.
        if mode == 'success':
            status['notes'] = NOTES
        if mode in ('long', 'controller'):
            status['notes'] = [{'version': '0.1.16', 'items': [f'Change number {n}' for n in range(60)]}]
        if mode == 'runtime':
            status.update(launcher=None, notes=[])
        if mode == 'managed-runtime':
            status.update(appimage=None, launcher_unavailable='Use the package manager')
        if mode == 'unsupported':
            status['notes'] = NOTES[:1]
            status.update(runtime=None, appimage=None, launcher_unavailable='Use the package manager')
        if mode == 'current':
            status.update(runtime=None, launcher=None)
        write(home / 'update-state.json', json.dumps(status))
        fixture = bytearray(32)
        fixture[:4] = b'\x7fELF'
        fixture[8:11] = b'AI\x02'
        (home / 'fixture.AppImage').write_bytes(fixture)
        (home / 'fixture.AppImage').chmod(0o755)
        self.original = bytes(fixture)
        if mode.startswith('restart-'):
            broken = home / 'cannot-start.AppImage'
            source = '#include <stdio.h>\n#include <stdlib.h>\nint main(void) { char p[4096]; snprintf(p,sizeof(p),"%s/restarted",getenv("HOME")); FILE *f=fopen(p,"w"); if(!f)return 2; fputs((getenv("APPIMAGE")||getenv("APPDIR")||getenv("FERESTRE_PACKAGE_VERSION")||getenv("XODUS_CLI_DIR"))?"stale":"clean",f); fclose(f); return 0; }'
            command = ['cc', '-x', 'c', '-', '-o', str(broken)]
            if mode == 'restart-failure':
                command.append('-Wl,--dynamic-linker,/ferestre-updater-fixture-missing-loader')
            subprocess.run(command, input=source, text=True, check=True)
            content = bytearray(broken.read_bytes())
            content[8:11] = b'AI\x02'
            broken.write_bytes(content)
        env = dict(os.environ)
        for name in ('APPIMAGE', 'APPDIR', 'FERESTRE_PACKAGE_VERSION', 'FERESTRE_SCRIPTS_DIR'):
            env.pop(name, None)
        env.update(APPDIR=str(home), APPIMAGE=str(home / 'fixture.AppImage'), HOME=str(home), XDG_CONFIG_HOME=str(home / 'config'), XDG_CACHE_HOME=str(home / 'cache'), XDG_STATE_HOME=str(home / 'state'), XDG_DATA_HOME=str(home / 'data'), XODUS_CLI_DIR=str(home / 'client'), XODUS_GAMES_DIR=str(home / 'games'), XODUS_STEAM_DIR=str(home / 'steam'), XODUS_PROTON_DIR=str(home / 'runtime'), FERESTRE_TITLES=str(home / 'recipes'), GTK_A11Y='atspi', FERESTRE_APPLICATION_ID='io.github.icex.ferestre.Update' + mode.replace('-', ''))
        for name in ('HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'http_proxy', 'https_proxy', 'all_proxy'):
            env[name] = 'http://127.0.0.1:9'
        env['NO_PROXY'] = env['no_proxy'] = ''
        if mode == 'controller':
            write(home / 'sdl.c', SDL)
            (home / 'lib').mkdir()
            subprocess.run(['cc', '-shared', '-fPIC', str(home / 'sdl.c'), '-o', str(home / 'lib/libSDL2-2.0.so.0')], check=True)
            env.update(LD_LIBRARY_PATH=str(home / 'lib'), FERESTRE_TEST_PAD_FILE=str(home / 'pad'))
            self.pad()
        self.log = home / 'gui.log'
        with self.log.open('wb') as log:
            self.gui = subprocess.Popen([self.binary], env=env, stdout=subprocess.DEVNULL, stderr=log)
        try:
            self.app = s.find_app(self.gui.pid, deadline())
            self.frame = s.wait_for(self.app, lambda root: next(iter(s.find_all(root, role='frame')), None), 'the update fixture window', deadline())
        except BaseException:
            self.gui.terminate()
            self.gui.wait(timeout=5)
            raise

    def calls(self, command):
        if not (self.home / 'calls').exists():
            return []
        return [line for line in (self.home / 'calls').read_text().splitlines() if line.split()[0] == command]

    def wait_text(self, text):
        return s.wait_for(self.frame, lambda root: any(text in t for t in s.texts(root)), text, deadline())

    def pad(self, buttons=0, kind=7):
        (self.home / 'pad-next').write_bytes(struct.pack('<Hhhhh2xii', buttons, 0, 0, 0, 0, kind, 1))
        (self.home / 'pad-next').replace(self.home / 'pad')

    def key(self, keysym):
        s.Atspi.generate_keyboard_event(keysym, None, s.Atspi.KeySynthType.SYM)

    def popup(self):
        # A notification is an alert too.
        return next((n for n in s.find_all(self.frame, role='dialog') if {'Later', 'Close'} & set(names(n))), None)

    def open_popup(self, button='Update…'):
        self.click_button(button)
        return s.wait_for(self.frame, lambda _: self.popup(), 'the popup', deadline())

    def wait_closed(self):
        s.wait_for(self.frame, lambda _: not self.popup(), 'the popup to close', deadline())

    def answer(self, name):
        s.click_named(self.popup(), name)
        self.wait_closed()

    def click_button(self, name):
        try:
            button = s.wait_for(self.frame, lambda root: next((n for n in s.find_all(root, role='button', name=name) if n.get_state_set().contains(s.Atspi.StateType.SENSITIVE)), None), f'enabled {name} button', deadline())
        except BaseException:
            print('UI text:', s.texts(self.frame), flush=True)
            print('UI buttons:', [(n.get_name(), n.get_state_set().get_states()) for n in s.find_all(self.frame, role='button')], flush=True)
            raise
        s.click(button)

    def close(self):
        if self.gui.poll() is None:
            s.click_named(self.frame, 'Close')
            s.check(self.gui.wait(timeout=s.TIMEOUT) == 0, 'the fixture window closes cleanly')
        s.check('panicked at' not in self.log.read_text(), 'the update UI did not panic')

    def stop(self):
        if self.gui.poll() is None:
            self.gui.terminate()
            self.gui.wait(timeout=5)


def names(node):
    return [n.get_name() for n in s.find_all(node, role='button')]


def check_popup(window):
    """What the popup says, and that only Update updates."""
    popup = window.open_popup()
    said = s.texts(popup)
    order = ["What's new", '0.1.16', *NOTES[0]['items'], '0.1.15', *NOTES[1]['items']]
    s.check([text for text in said if text in order] == order, 'the popup lists what is new, the newest version first', popup)
    s.check('Ferestre 0.1.16 and runtime 11.0.20261103.1 are available' in said, 'the popup is titled with what is available', popup)
    s.check({'Later', 'Update'} <= set(names(popup)), 'the popup asks', popup)
    s.check(not any('package manager' in text for text in said), 'this installation needs no package manager', popup)
    window.answer('Later')
    window.open_popup()
    window.key(ESCAPE)
    window.wait_closed()
    time.sleep(.5)
    s.check(not window.calls('self-update'), 'Later and Escape update nothing')


def check_long(window, controller=None):
    """The arrow keys, or the D-pad, read a list that is longer than the window."""
    if controller:
        controller.seek('Update…')
        controller.pulse(PAD_A)
        popup = s.wait_for(window.frame, lambda _: window.popup(), 'the popup', deadline())
        up, down, accept = (lambda bit=bit: controller.pulse(bit) for bit in (PAD_UP, PAD_DOWN, PAD_A))
    else:
        popup = window.open_popup()
        up, down, accept = (lambda key=key: window.key(key) for key in (UP, DOWN, ENTER))
    last = s.wait_for(popup, lambda root: next(iter(s.find_all(root, name='Change number 59')), None), 'the last change', deadline())
    button = next(iter(s.find_all(popup, role='button', name='Update')))

    def top(node):
        return node.get_component_iface().get_extents(s.Atspi.CoordType.WINDOW).y
    before, buttons = top(last), top(button)
    s.check(before > buttons, 'a long list does not fit at once')
    s.check(0 < buttons < 900, 'the buttons stay in the window')
    until = deadline()
    while top(last) >= buttons and time.monotonic() < until:
        down()
        time.sleep(.2)
    s.check(top(last) < buttons and top(button) == buttons, 'Down scrolls to the last change, and the buttons stay')
    while top(last) < before and time.monotonic() < until:
        up()
        time.sleep(.2)
    s.check(top(last) == before, 'Up scrolls back')
    s.check(window.popup() is not None and not window.calls('self-update'), 'reading does not answer')
    if controller:
        controller.press(PAD_LEFT, lambda _: focus(window.popup()).get_name() == 'Later', 'Left to reach Later')
        controller.press(PAD_RIGHT, lambda _: focus(window.popup()).get_name() == 'Update', 'Right to reach Update')
    accept()
    window.wait_closed()
    s.wait_for(window.frame, lambda _: (window.home / 'started').exists(), 'the default answer to be Update', deadline())
    window.wait_text('Updated Ferestre 0.1.16')


def check_newer_meanwhile(window):
    """A check that ends while the popup is open does not change what it offers."""
    status = json.loads((window.home / 'update-state.json').read_text())
    status['launcher']['version'] = '0.1.17'
    write(window.home / 'update-state.json', json.dumps(status))
    s.select_in_list(window.frame, 'Runtime')
    s.click_named(window.frame, 'Check for Updates')
    window.wait_text('Ferestre 0.1.17 and runtime')
    said = s.texts(window.popup())
    s.check(any('Ferestre 0.1.16 and runtime' in text for text in said) and not any('0.1.17' in text for text in said), 'the popup stays as it was', window.popup())


def check_managed(window):
    """A package manager updates Ferestre: its popup only informs."""
    window.wait_text('package manager')
    popup = window.open_popup("What's new")
    said = s.texts(popup)
    s.check('Ferestre 0.1.16 is available' in said and NOTES[0]['items'][1] in said, 'the popup says what is new', popup)
    s.check('0.1.16' not in said, 'one version needs no heading', popup)
    s.check(any('Update Ferestre with your package manager' in text for text in said), 'the popup says how to update', popup)
    window.answer('Close')
    s.check(not any(name.startswith('Update') for name in names(window.frame)), 'package installations are not overwritten')


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--binary', default='target/debug/ferestre-gui')
    parser.add_argument('--keep', action='store_true')
    args = parser.parse_args()
    # Ferestre does not replace its AppImage as root, so nothing would start here.
    if os.geteuid() == 0:
        raise SystemExit('run this as an ordinary user, not as root')
    binary = Path(args.binary).resolve()
    root = Path(tempfile.mkdtemp(prefix='ferestre-updater-gui-'))
    s.Atspi.init()
    windows, managers = [], []
    try:
        for mode in ('success', 'fail', 'long', 'controller', 'stale-window', 'cancel', 'restart-failure', 'restart-success', 'newer-meanwhile', 'runtime', 'managed-runtime', 'unsupported', 'current', 'offline'):
            print('update UI:', mode, flush=True)
            manager = start_window_manager() if mode == 'controller' else None
            if manager:
                managers.append(manager)
            window = Window(binary, root / mode, mode)
            windows.append(window)
            if mode == 'offline':
                s.wait_for(window.frame, lambda _: bool(window.calls('check-app-updates')), 'offline check to start', deadline())
                time.sleep(.5)
                s.check(not window.calls('self-update'), 'offline startup never starts an update')
            elif mode == 'current':
                s.wait_for(window.frame, lambda _: bool(window.calls('check-app-updates')), 'startup version check', deadline())
                time.sleep(.5)
                s.check(not s.find_all(window.frame, role='button', name='Update…'), 'up-to-date installations have no update action')
                s.select_in_list(window.frame, 'Runtime')
                s.click_named(window.frame, 'Check for Updates')
                s.wait_for(window.frame, lambda _: len(window.calls('check-app-updates')) == 2, 'manual check bypasses the periodic cache', deadline())
            elif mode == 'unsupported':
                check_managed(window)
            elif mode == 'long':
                check_long(window)
            elif mode == 'controller':
                check_long(window, Driver(window.frame, window.pad))
            elif mode == 'runtime':
                window.wait_text('Runtime 11.0.20261103.1 is available')
                popup = window.open_popup()
                said = s.texts(popup)
                s.check(not any("What's new" in text or 'release notes' in text for text in said), 'a runtime has no list of changes and no heading for one', popup)
                window.answer('Later')
            elif mode == 'managed-runtime':
                popup = window.open_popup()
                s.check(any('Only the runtime is updated here' in text for text in s.texts(popup)), 'the popup says what Update does not do', popup)
                window.answer('Update')
                s.wait_for(window.frame, lambda _: bool(window.calls('self-update')), 'the runtime update', deadline())
                s.check('--minimum-launcher' not in window.calls('self-update')[0], 'the launcher is left to the package manager')
                window.wait_text('Updated')
            else:
                window.wait_text('Ferestre 0.1.16 and runtime 11.0.20261103.1 are available')
                s.check(not window.calls('self-update'), 'checking online does not install anything')
                if mode == 'success':
                    check_popup(window)
                popup = window.open_popup()
                if mode == 'fail':
                    s.check('The release notes list no changes.' in s.texts(popup), 'missing notes are said, and nothing else is missing', popup)
                if mode == 'newer-meanwhile':
                    check_newer_meanwhile(window)
                if mode == 'stale-window':
                    external = window.original + b'independent replacement'
                    (window.home / 'fixture.AppImage').write_bytes(external)
                window.answer('Update')
                s.wait_for(window.frame, lambda _: (window.home / 'started').exists(), 'Update starts the component updater', deadline())
                if mode == 'stale-window':
                    window.wait_text('restart Ferestre before updating')
                    s.check((window.home / 'fixture.AppImage').read_bytes() == external, 'a stale window does not overwrite an independent replacement')
                elif mode == 'cancel':
                    s.click_named(window.frame, 'Stop Download')
                    s.wait_for(window.frame, lambda _: (window.home / 'cancelled').exists(), 'cancellation reaches the updater', deadline())
                    window.wait_text('previous Ferestre was kept')
                elif mode == 'fail':
                    window.wait_text('signature does not match')
                    s.check((window.home / 'fixture.AppImage').read_bytes() == window.original, 'failed verification leaves the previous app intact')
                elif mode == 'restart-success':
                    until = deadline()
                    while not (window.home / 'restarted').exists() and time.monotonic() < until:
                        time.sleep(.05)
                    s.check((window.home / 'restarted').read_text() == 'clean', 'it restarts into the installed image with fresh package locators')
                    s.check(window.gui.wait(timeout=s.TIMEOUT) == 0, 'the restarted executable exits successfully')
                elif mode == 'restart-failure':
                    window.wait_text('previous version was restored')
                    s.check((window.home / 'fixture.AppImage').read_bytes() == window.original, 'failed restart restores the exact previous image')
                else:
                    window.wait_text('Updated Ferestre 0.1.16 and Runtime 11.0.20261103.1')
                    s.wait_for(window.frame, lambda root: not s.find_all(root, role='button', name='Update…'), 'the completed update hides its banner', deadline())
                s.check(len(window.calls('self-update')) == 1, 'a single click performs one combined update')
                call = window.calls('self-update')[0]
                s.check('--minimum-launcher 0.1.16' in call and '--minimum-runtime 11.0.20261103.1' in call and '--expected-appimage-sha256' in call, 'the action is bound to its offered versions and original AppImage')
            window.close()
            if manager:
                manager.terminate()
                manager.wait(timeout=5)
        print('all secure updater GUI checks passed', flush=True)
    finally:
        for window in windows:
            window.stop()
        for manager in managers:
            if manager.poll() is None:
                manager.terminate()
        if args.keep:
            print('kept', root)
        else:
            shutil.rmtree(root)


if __name__ == '__main__':
    main()
