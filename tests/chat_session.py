#!/usr/bin/env python3
"""Ferestre's chat process against local copies of its sites.

    chat_session.py rules  --chat BIN --certificates DIR --out DIR
    chat_session.py call   --chat BIN --certificates DIR --out DIR
    chat_session.py ends   --chat BIN --certificates DIR --out DIR
    chat_session.py safety --chat BIN --certificates DIR --out DIR

`rules` checks what may open, the permissions, the storage and the protocol.
`call` makes a call with a fake microphone in a private PipeWire and measures
what arrives at its other end. `ends` is about how calls end, and about mutes
that have to outlast them. `safety` is about pages that record when nobody
said they may, and a sound server that answers nonsense. Meant for the containers of
tests/run-chat-tests.sh, which have no network: /etc/hosts sends the sites'
names to tests/chat/sites.py. Never run it on a desktop in use.

Prints one line per check, and exits with 1 if any failed.
"""
import argparse
import collections
import contextlib
import ctypes
import itertools
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent / 'chat'))
from sites import Sites

ANNA, BEN = '0123456789abcdef' * 2, 'fedcba9876543210' * 2
WIDTH, HEIGHT = 440, 600


def until(what, check, timeout=20.0):
    end = time.monotonic() + timeout
    while True:
        found = check()
        if found:
            return found
        if time.monotonic() > end:
            raise TimeoutError(f'timed out waiting for {what}')
        time.sleep(.03)


class Chat:
    """The process, spoken to as the bar does."""

    def __init__(self, binary, env, log, player=ANNA, display='x11', hello=True, **place):
        # The sound server comes first, as on a real desktop.
        self.child = subprocess.Popen(['nice', '-n', '10', str(binary)], env=env, stdin=subprocess.PIPE, stderr=log,
                                      stdout=subprocess.PIPE, text=True, start_new_session=True)
        self.events, self.seen = queue.Queue(), []
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        self.at = None
        if hello:
            self.send('hello', version=1, player=player, display=display, **place)
            self.ready = self.wait('ready', 60)

    def read(self):
        for line in self.child.stdout:
            self.events.put(json.loads(line))

    def send(self, command, **more):
        if command == 'show':
            self.at = None  # Hiding puts the pointer back in the middle.
        self.child.stdin.write(json.dumps({'cmd': command, **more}) + '\n')
        self.child.stdin.flush()

    def wait(self, kind, timeout=20.0, **fields):
        end = time.monotonic() + timeout
        while True:
            try:
                event = self.events.get(timeout=max(end - time.monotonic(), .001))
            except queue.Empty:
                raise TimeoutError(f'the chat did not say {kind} {fields}; it said {self.seen[-4:]}')
            self.seen.append(event)
            if event['event'] == kind and all(event.get(k) == v for k, v in fields.items()):
                return event

    def drain(self):
        while not self.events.empty():
            self.seen.append(self.events.get())
        return self.seen

    def open(self, site):
        self.send('place', x=100, y=40, width=WIDTH, height=HEIGHT)
        self.send('show')
        self.send('focus')
        self.wait('focused')
        for _ in range(['other', 'discord'].index(site) + 1):
            self.send('nav', key='rb')

    def point(self, x, y):
        """In the window. The pointer starts in the middle."""
        now = self.at or (WIDTH / 2, HEIGHT / 2)
        self.send('pointer', dx=x - now[0], dy=y - now[1])
        self.at = (x, y)

    def click(self, x=WIDTH / 2, y=HEIGHT / 2):
        self.point(x, y)
        time.sleep(.1)
        self.send('click')

    def quit(self):
        self.send('quit')
        return self.child.wait(30)


SMALL = '"Discord in Ferestre": ("io.github.icex.ferestre"'

# A desktop's notification service, which writes down what it is told.
NOTIFIER = '''
import json, sys
from gi.repository import Gio, GLib
log = open(sys.argv[1], 'a', buffering=1)
KIND = Gio.DBusNodeInfo.new_for_xml("""<node><interface name="org.freedesktop.Notifications">
<method name="GetCapabilities"><arg type="as" direction="out"/></method>
<method name="Notify"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
<arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/></method>
<method name="CloseNotification"><arg type="u" direction="in"/></method>
<method name="TestPress"><arg type="u" direction="in"/><arg type="s" direction="in"/></method>
<method name="TestDismiss"><arg type="u" direction="in"/></method>
<signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
<signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
</interface></node>""").interfaces[0]
last = 0
def called(bus, sender, path, interface, method, values, call):
    global last
    values = values.unpack()
    if method == 'GetCapabilities':
        return call.return_value(GLib.Variant('(as)', (sys.argv[2:],)))
    if method == 'Notify':
        last = values[1] or last + 1
        log.write(json.dumps(['up', last, values[3], values[5], values[6], values[7]]) + '\\n')
        return call.return_value(GLib.Variant('(u)', (last,)))
    if method == 'TestPress':
        bus.emit_signal(None, path, interface, 'ActionInvoked', GLib.Variant('(us)', values))
    else:
        log.write(json.dumps(['down', values[0]]) + '\\n')
        if method == 'TestDismiss':
            bus.emit_signal(None, path, interface, 'NotificationClosed', GLib.Variant('(uu)', (values[0], 2)))
    call.return_value(None)
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
bus.register_object('/org/freedesktop/Notifications', KIND, called)
Gio.bus_own_name_on_connection(bus, 'org.freedesktop.Notifications', 0, None, None)
GLib.MainLoop().run()
'''


class Notifier:
    def __init__(self, world, *capabilities):
        self.world, self.log = world, world.runtime / 'notices'
        self.log.write_text('')
        self.child = world.spawn([sys.executable, '-c', NOTIFIER, str(self.log), *capabilities])
        until('the notification service', lambda: world.dbus(
            '/org/freedesktop/DBus', 'org.freedesktop.DBus', 'NameHasOwner',
            'string:org.freedesktop.Notifications').count('true'))

    def rows(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def up(self):
        """What is on screen now."""
        found = None
        for row in self.rows():
            found = row if row[0] == 'up' else None if found and row[1] == found[1] else found
        return found

    def press(self, action):
        self.world.dbus('/org/freedesktop/Notifications', 'org.freedesktop.Notifications', 'TestPress',
                        f'uint32:{self.up()[1]}', f'string:{action}')

    def stop(self):
        os.killpg(self.child.pid, signal.SIGTERM)
        self.child.wait()


# As much of logind as tells the chat which session is its own.
LOGIND = '''
from gi.repository import Gio, GLib
KIND = Gio.DBusNodeInfo.new_for_xml("""<node><interface name="org.freedesktop.login1.Manager">
<method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
<method name="TestHint"><arg type="b" direction="in"/></method>
<method name="TestSignal"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>""").interfaces[0]
OWN, SESSION = '/org/freedesktop/login1/session/_31', 'org.freedesktop.login1.Session'
def called(bus, sender, path, interface, method, values, call):
    if method == 'GetSession':
        return call.return_value(GLib.Variant('(o)', (OWN,)))
    if method == 'TestSignal':
        session, name = values.unpack()
        bus.emit_signal(None, session, SESSION, name, None)
    else:
        hint = {'LockedHint': GLib.Variant('b', values.unpack()[0])}
        bus.emit_signal(None, OWN, 'org.freedesktop.DBus.Properties', 'PropertiesChanged',
                        GLib.Variant('(sa{sv}as)', (SESSION, hint, [])))
    call.return_value(None)
bus = Gio.bus_get_sync(Gio.BusType.SYSTEM)
bus.register_object('/org/freedesktop/login1', KIND, called)
Gio.bus_own_name_on_connection(bus, 'org.freedesktop.login1', 0, None, None)
GLib.MainLoop().run()
'''


# The login's systemd, which writes down what it is to give a scope to.
SYSTEMD = '''
import json, sys
from gi.repository import Gio, GLib
log = open(sys.argv[1], 'a', buffering=1)
KIND = Gio.DBusNodeInfo.new_for_xml("""<node><interface name="org.freedesktop.systemd1.Manager">
<method name="StartTransientUnit"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="a(sv)" direction="in"/><arg type="a(sa(sv))" direction="in"/><arg type="o" direction="out"/></method>
</interface></node>""").interfaces[0]
def called(bus, sender, path, interface, method, values, call):
    unit, mode, properties, others = values.unpack()
    print(json.dumps([unit, dict(properties)]), file=log)
    call.return_value(GLib.Variant('(o)', ('/org/freedesktop/systemd1/job/1',)))
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
bus.register_object('/org/freedesktop/systemd1', KIND, called)
Gio.bus_own_name_on_connection(bus, 'org.freedesktop.systemd1', 0, None, None)
print('ready', file=log)
GLib.MainLoop().run()
'''


class Locks:
    """Everybody who says that the screen is locked, or that it is free."""

    MANAGER = '/org/freedesktop/login1', 'org.freedesktop.login1.Manager'

    def __init__(self, world):
        self.world = world
        world.spawn([sys.executable, '-c', LOGIND])
        until('logind', lambda: 'session/_31' in self.ask('GetSession', 'string:auto'))

    def ask(self, method, *values):
        return self.world.dbus(*self.MANAGER, method, *values, bus='system', dest='org.freedesktop.login1')

    def session(self, name, number=1):
        self.ask('TestSignal', f'objpath:/org/freedesktop/login1/session/_3{number}', f'string:{name}')

    def impostor(self, name):
        """The same from a program that is not logind."""
        self.world.signal('/org/freedesktop/login1/session/_31', 'org.freedesktop.login1.Session', name, bus='system')

    def hint(self, on):
        self.ask('TestHint', f'boolean:{on}'.lower())

    def sleep(self, on):
        self.world.signal(*self.MANAGER, 'PrepareForSleep', f'boolean:{on}'.lower(), bus='system')

    def desktop(self, on, name='freedesktop'):
        self.world.signal(f'/org/{name}/ScreenSaver', f'org.{name}.ScreenSaver', 'ActiveChanged', f'boolean:{on}'.lower())


class World:
    """A private X server, buses and home."""

    def __init__(self, args):
        self.args, self.children, self.checks = args, [], []
        self.runtime = Path(tempfile.mkdtemp(prefix='chat-'))
        self.home = self.runtime / 'home'
        self.home.mkdir()
        run = self.runtime / 'run'
        run.mkdir(mode=0o700)
        self.log = (args.out / 'session.log').open('w')
        self.env = {name: value for name, value in os.environ.items()
                    if not name.startswith(('XDG_', 'DBUS_', 'WAYLAND', 'DISPLAY', 'PULSE_', 'PIPEWIRE_'))}
        self.env.update(HOME=str(self.home), XDG_RUNTIME_DIR=str(run), NO_AT_BRIDGE='1',
                        XDG_CURRENT_DESKTOP='test')
        for name in ('DBUS_SESSION_BUS_ADDRESS', 'DBUS_SYSTEM_BUS_ADDRESS'):
            self.env[name] = subprocess.check_output(
                ['dbus-daemon', '--session', '--fork', '--print-address=1'], text=True, env=self.env).strip()
        self.browser = self.runtime / 'browser.log'
        self.browser.touch()
        apps = self.home / '.local/share/applications'
        apps.mkdir(parents=True)
        opener = self.runtime / 'browser'
        opener.write_text(f'#!/bin/sh\necho $$ >{self.browser}.pid\necho "$1" >>{self.browser}\n'
                          f'echo "server=$PULSE_SERVER mark=$PULSE_PROP rank=$GST_PLUGIN_FEATURE_RANK" >{self.browser}.env\n')
        opener.chmod(0o755)
        kinds = ('https', 'http', 'mailto', 'file', 'data', 'steam')
        mimes = ''.join(f'x-scheme-handler/{kind};' for kind in kinds)
        (apps / 'fake.desktop').write_text(
            f'[Desktop Entry]\nType=Application\nName=Fake\nExec={opener} %u\nMimeType={mimes}\n')
        config = self.home / '.config'
        config.mkdir()
        (config / 'mimeapps.list').write_text('[Default Applications]\n' + ''.join(
            f'x-scheme-handler/{kind}=fake.desktop\n' for kind in kinds))
        read, write = os.pipe()
        self.children.append(subprocess.Popen(
            ['Xvfb', '-displayfd', str(write), '-screen', '0', '800x700x24', '-nolisten', 'tcp'],
            pass_fds=[write], stdout=self.log, stderr=self.log, start_new_session=True))
        os.close(write)
        self.env['DISPLAY'] = ':' + os.fdopen(read).readline().strip()
        self.spawn(['openbox'])
        self.sites = Sites(args.certificates / 'site.pem', args.certificates / 'site.key')

    def spawn(self, command, **more):
        child = subprocess.Popen(command, env=self.env, stdin=subprocess.DEVNULL, stdout=self.log,
                                 stderr=self.log, start_new_session=True, **more)
        self.children.append(child)
        return child

    def chat(self, **more):
        chat = Chat(self.args.chat, self.env, self.log, **more)
        self.children.append(chat.child)
        return chat

    def dbus(self, path, interface, method, *values, bus='session', dest=None):
        return subprocess.run(
            ['dbus-send', f'--{bus}', '--print-reply', f'--dest={dest or interface}', path, f'{interface}.{method}', *values],
            env=self.env, capture_output=True, text=True).stdout

    def signal(self, path, interface, name, *values, bus='session'):
        subprocess.run(['dbus-send', f'--{bus}', '--type=signal', path, f'{interface}.{name}', *values],
                       env=self.env, check=True)

    def check(self, name, good, detail=''):
        self.checks.append(bool(good))
        print(f'{"ok  " if good else "FAIL"} {name}{": " + str(detail) if detail != "" else ""}', flush=True)
        return good

    def shot(self, name):
        subprocess.run(['import', '-window', 'root', str(self.args.out / f'{name}.png')], env=self.env,
                       timeout=20, stderr=self.log)

    def picture(self):
        """The chat's window as rows of red, green and blue."""
        shot = ['import', '-window', 'root', '-crop', f'{WIDTH}x{HEIGHT}+100+40', '-depth', '8', 'rgb:-']
        data = subprocess.run(shot, env=self.env, capture_output=True, timeout=20, check=True).stdout
        return np.frombuffer(data, np.uint8).reshape(HEIGHT, WIDTH, 3).astype(int)

    def question(self):
        """Waits until the chat asks about the microphone, between its tabs and
        the page. An answer that comes before that is for nothing."""
        look = ['import', '-window', 'root', '-crop', '1x1+400+160', '-depth', '8', 'rgb:-']
        until('the question', lambda: subprocess.run(look, env=self.env, capture_output=True, timeout=20).stdout
              == bytes([0x1c, 0x1c, 0x1e]))
        time.sleep(.3)
        self.shot('question')

    def allow(self, chat):
        self.question()
        chat.send('nav', key='left')
        chat.send('nav', key='a')

    def managed(self):
        """The windows the window manager has framed, as xwininfo lists them.
        The one over the game is not among them."""
        tree = subprocess.run(['xwininfo', '-root', '-tree'], env=self.env, capture_output=True, text=True).stdout
        return '\n'.join(line for line in tree.splitlines() if line.startswith(' ' * 8))

    def windows(self):
        """All windows on the screen, managed or not."""
        tree = subprocess.run(['xwininfo', '-root', '-children'], env=self.env, capture_output=True, text=True).stdout
        found = re.findall(r'^ +(0x[0-9a-f]+) ', tree, re.M)
        info = lambda window: subprocess.run(['xwininfo', '-id', window], env=self.env, capture_output=True, text=True)
        return [window for window in found if 'IsViewable' in info(window).stdout]

    def press(self, x, y):
        """A click with the real mouse."""
        from Xlib import X, display
        from Xlib.ext import xtest
        screen = display.Display(self.env['DISPLAY'])
        for kind, detail in ((X.MotionNotify, 0), (X.ButtonPress, 1), (X.ButtonRelease, 1)):
            xtest.fake_input(screen, kind, detail=detail, x=x, y=y)
            screen.sync()
            time.sleep(.05)
        screen.close()

    def screen(self):
        from Xlib import display
        return display.Display(self.env['DISPLAY'])

    def cut_off(self, size):
        """Ends the connection of the chat's window to the display, as when
        that crashes."""
        tree = subprocess.run(['xwininfo', '-root', '-tree'], env=self.env, capture_output=True, text=True).stdout
        window = re.search(rf'(0x[0-9a-f]+) "Discord in Ferestre".* {size}', tree).group(1)
        screen = self.screen()
        screen.create_resource_object('window', int(window, 16)).kill_client()
        screen.sync()
        screen.close()

    def left(self):
        """Processes of a chat that has ended."""
        found = subprocess.run(['pgrep', '-af', 'WebKit|ferestre-chat|bwrap|xdg-dbus-proxy'], capture_output=True, text=True).stdout
        running = {str(child.pid) for child in self.children if child.poll() is None}
        return [line for line in found.splitlines() if 'python' not in line] if not running & {
            line.split()[0] for line in found.splitlines()} else []

    def kill_page(self):
        """Kills the pages' own processes."""
        return subprocess.run(['pkill', '-KILL', '-f', 'WebKitWebProcess']).returncode == 0

    def web_processes(self):
        """The pages' own processes, as this container numbers them."""
        found = subprocess.run(['pgrep', '-x', 'WebKitWebProces'], capture_output=True, text=True).stdout
        return set(map(int, found.split()))

    def end(self, child):
        """And what it started. Until it is waited for it is still listed."""
        os.killpg(child.pid, signal.SIGKILL)
        child.wait()
        time.sleep(.7)

    def kill(self, processes):
        for process in processes:
            os.kill(process, signal.SIGKILL)

    def finish(self):
        for child in reversed(self.children):
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

    # Pages.

    def page(self, body, site='discord', path='/app'):
        host = {'discord': 'discord.com', 'other': 'other.example'}.get(site, site)
        self.sites.pages[host, '/play' if (site, path) == ('other', '/app') else path] = body

    def said(self, what, timeout=60):
        return until(f'the page to say {what}', lambda: self.sites.heard(what), timeout)[-1]


# A closing tag as it is would end the script it is in.
BLOB = "URL.createObjectURL(new Blob(['<script>parent.postMessage(\"ran blob\",\"*\")<\\/script>'],{type:'text/html'}))"
DATA = "'data:text/html,<script>parent.postMessage(\"ran data\",\"*\")<\\/script>'"
EVIL = 'https://evil.example/x'


def rules(world):
    check, sites = world.check, world.sites

    # The window going somewhere, without a click.
    away = {
        'another address': f"location.href='{EVIL}'",
        'a redirect': f"location.href='/redirect?to={EVIL}'",
        'two redirects': f"location.href='/redirect?to=/redirect?to={EVIL}'",
        'a redirect by way of the sign-in host': f"location.href='https://login.live.com/redirect?to={EVIL}'",
        'the same host without encryption': "location.href='http://discord.com/plain'",
        'another port': "location.href='https://discord.com:8443/'",
        'a data: address': f'location.href={DATA}',
        'a blob: address': f'location.href={BLOB}',
        'a file: address': "location.href='file:///etc/passwd'",
        'a refresh header': f"document.head.innerHTML+='<meta http-equiv=refresh content=\"0;url={EVIL}\">'",
        'a form': f"const f=document.createElement('form');f.method='post';f.action='{EVIL}';"
                  'document.body.append(f);f.submit()',
        'an address for frames only': "location.href='https://newassets.hcaptcha.com/top'",
        'a mail address': "location.href='mailto:a@evil.example'",
        'another program': "location.href='steam://run/1'",
    }
    chat = world.chat()
    world.page('<p>first')
    chat.open('discord')
    time.sleep(1.5)
    for name, act in away.items():
        world.page(f"<body><script>onload=async()=>{{await sleep(100);{act};await sleep(700);"
                   f"say('still',{json.dumps(name)})}}</script>")
        start = len(sites.asked)
        chat.send('nav', key='lb')
        chat.send('nav', key='rb')
        chat.click(110, 25)  # The tab of the site that is open: back to the start.
        try:
            until(name, lambda: name in sites.heard('still'))
            stays = True
        except TimeoutError:
            stays = False
        check(f'the window does not go to {name}', stays and not sites.requests('evil.example', start),
              '' if stays else f'gone, {sites.asked[start:]}')
    plain = [path for host, path, _ in sites.asked if path == '/plain']
    check('nothing was asked for without encryption', not plain, plain)
    check('nothing went to the browser without a click', not world.browser.read_text(), world.browser.read_text())

    # Frames.
    frames = {
        'another address': f"'{EVIL}'",
        'a redirect': f"'/redirect?to={EVIL}'",
        'a data: address': DATA,
        'a blob: address': BLOB,
        'a file: address': "'file:///etc/passwd'",
        'the same host without encryption': "'http://discord.com/plain'",
    }
    script = "const got={};let now='';onmessage=e=>got[now]=String(e.data);const names=" + json.dumps(list(frames)) \
        + ';const urls=[' + ','.join(frames.values()) + '];' + '''
        onload=async()=>{
            const put=async(name,url)=>{now=name;const f=document.createElement('iframe');f.src=url;
                document.body.append(f);await sleep(500);f.remove()};
            for(let i=0;i<names.length;i++)await put(names[i],urls[i]);
            await put('allowed','https://newassets.hcaptcha.com/frame');
            say('frames',got)}'''
    world.page(f'<body><script>{script}</script>')
    start = len(sites.asked)
    chat.click(110, 25)
    got = world.said('frames')
    for name in frames:
        check(f'a frame does not show {name}', name not in got, got.get(name, ''))
    check('a frame shows an address allowed there', got.get('allowed') == 'ran newassets.hcaptcha.com', got)
    check('no frame reached the other address', not sites.requests('evil.example', start))

    # Windows and links. The whole page is one button.
    world.page("<body><script>onload=()=>say('unasked',String(window.open('/popup')))</script>")
    chat.click(110, 25)
    check('no window opens without a click', world.said('unasked') == 'null')
    opened = {
        f"window.open('{EVIL}')": [EVIL],
        f"window.open('{EVIL}');window.open('{EVIL}2')": [EVIL],
        "window.open('mailto:a@evil.example')": [],
        f'window.open({DATA})': [],
        f'window.open({BLOB})': [],
        "window.open('file:///etc/passwd')": [],
        f"const w=window.open('about:blank');setTimeout(()=>{{if(w)w.location='{EVIL}'}},200)": [],
        f"window.open('/redirect?to={EVIL}')": [],
        f"const a=document.createElement('a');a.href='{EVIL}';a.click()": [EVIL],
        f"const a=document.createElement('a');a.href='{EVIL}';a.target='_blank';a.rel='noopener';a.click()": [EVIL],
        "const a=document.createElement('a');a.href='steam://run/1';a.click()": [],
    }
    for number, (act, want) in enumerate(opened.items()):
        world.browser.write_text('')
        start = len(sites.asked)
        world.page(f"<body><button id=all onclick=\"say('clicked{number}',1)\"></button><script>"
                   f"all.addEventListener('click',()=>{{{act}}});say('up{number}',1)</script>")
        time.sleep(1.1)
        for _ in range(3):
            chat.send('nav', key='b')
        chat.click(110, 25)
        world.said(f'up{number}')
        time.sleep(.3)
        chat.click()
        world.said(f'clicked{number}')
        time.sleep(.9)
        got = world.browser.read_text().split()
        check(f'after a click, {act[:70]}', got == want and not sites.requests('evil.example', start), got)

    world.page("<body><button id=all onclick=\"up=window.open('/popup');"
               "setInterval(()=>{if(up.closed)say('gone',1)},200)\"></button><script>say('p',1)</script>")
    world.page("<body><p>popup<script>say('popup',!!window.opener)</script>", path='/popup')
    chat.send('nav', key='b')
    chat.click(110, 25)
    world.said('p')
    time.sleep(.3)
    chat.click()
    check('the site opens a window of its own after a click', world.said('popup') is True)
    world.shot('popup')
    before = len(chat.drain())
    chat.send('nav', key='b')
    time.sleep(.5)
    asked = [event for event in chat.drain()[before:] if event['event'] == 'close-request']
    chat.send('nav', key='b')
    chat.wait('close-request')
    check('B closes that window first, and then asks the bar', not asked)
    try:
        world.said('gone', 10)
        check('and the page in it has ended', True)
    except TimeoutError as error:
        check('and the page in it has ended', False, error)

    given = Path(f'{world.browser}.env').read_text().strip()
    check('the browser gets nothing that is meant for the pages', given == 'server= mark= rank=', given)

    # The bar's service ends with the last game, and all that is in it.
    scopes = world.runtime / 'scopes'
    world.spawn([sys.executable, '-c', SYSTEMD, str(scopes)])
    until('systemd', lambda: scopes.exists() and scopes.read_text())
    world.page(f"<body><button id=all onclick=\"window.open('{EVIL}')\"></button><script>say('link',1)</script>")
    chat.click(110, 25)
    world.said('link')
    time.sleep(1.1)
    chat.click()
    try:
        unit, about = json.loads(until('the scope', lambda: scopes.read_text().splitlines()[1:])[0])
        browser = int(Path(f'{world.browser}.pid').read_text())
        check('the browser gets a scope of its own', about['PIDs'] == [browser] and about['Slice'] == 'app.slice'
              and unit == f'app-ferestre-link-{browser}.scope', [unit, about, browser])
    except TimeoutError as error:
        check('the browser gets a scope of its own', False, error)

    # A site that is down.
    sites.down = True
    chat.click(110, 25)

    def button():
        """The middle of the one on the page, below the chat's own."""
        rows, columns = np.nonzero((world.picture()[80:] == (0x3c, 0x3c, 0x3e)).all(axis=2))
        return len(rows) > 500 and (float(columns.mean()), 80 + float(rows.mean()))

    try:
        place = until('the button', button)
        world.shot('down')
        page = world.picture()[80:]
        white, grey = (np.count_nonzero((abs(page - colour) < 24).all(axis=2))
                       for colour in ((0xf3, 0xf3, 0xf4), (0xb9, 0xb9, 0xbe)))
        check('a page that does not open says so in light letters', white > 100 and grey > 100, (white, grey))
        sites.down = False
        world.page("<script>say('again',location.href)</script>")
        chat.click(*place)
        check('and can be tried again there', world.said('again') == 'https://discord.com/app', sites.heard('again'))
    except TimeoutError as error:
        world.shot('down')
        check('a page that does not open says so, with a button to try again', False, error)
    sites.down = False

    # Downloads.
    for name, act in {'a download link': "a.href='/app';a.download='a.html'", 'an attachment': "a.href='/attached'",
                      'a file WebKit cannot show': "a.href='/binary'",
                      'a blob to save': f"a.href={BLOB};a.download='b.html'"}.items():
        world.page(f"<body><button id=all></button><script>all.onclick=async()=>{{const a=document.createElement('a');"
                   f"{act};a.click();await sleep(700);say('kept',{json.dumps(name)})}};say('up',{json.dumps(name)})</script>")
        chat.click(110, 25)
        until(name, lambda: name in sites.heard('up'))
        time.sleep(.3)
        chat.click()
        until(name, lambda: name in sites.heard('kept'))
        files = [str(p) for p in world.home.rglob('*') if p.suffix in ('.html', '.txt')
                 or p.name.startswith(('attached', 'binary')) or 'Download' in p.name]
        check(f'{name} saves nothing', not files, files)

    # Permissions.
    world.page('''<body><iframe allow="microphone; camera; display-capture" src="https://newassets.hcaptcha.com/ask">
        </iframe><script>
        onmessage=e=>say('frame-microphone',e.data);
        const ask=async f=>{try{await f();return 'given'}catch(e){return e.name||String(e.code)}};
        onload=async()=>{const m=navigator.mediaDevices, out={};
        out.camera=await ask(()=>m.getUserMedia({video:true}));
        out.both=await ask(()=>m.getUserMedia({video:true,audio:true}));
        out.place=await ask(()=>new Promise((y,n)=>navigator.geolocation.getCurrentPosition(y,n)));
        out.notices=await Notification.requestPermission();
        out.handlers=Object.keys((window.webkit||{}).messageHandlers||{}).length;
        out.agent=navigator.userAgent;
        say('permissions',out)}</script>
        <button id=all onclick="ask(()=>navigator.mediaDevices.getDisplayMedia({video:true}))
            .then(r=>say('screen',r))"></button>''')
    world.page('''<script>navigator.mediaDevices.getUserMedia({audio:true}).then(()=>'given',e=>e.name)
        .then(r=>parent.postMessage(r,'*'))</script>''', 'newassets.hcaptcha.com', '/ask')
    chat.click(110, 25)
    got = world.said('permissions')
    for name in ('camera', 'both', 'place'):
        # Without a camera WebKit says no before it asks us.
        good = got[name] == 'NotAllowedError' if world.args.pretend_devices and name != 'place' else got[name] != 'given'
        check(f'refused: {name}', good, got[name])
    check('refused: notifications', got['notices'] != 'granted', got['notices'])
    check('no channel from the page to Ferestre', got['handlers'] == 0)
    check('the user agent is WebKitGTK\'s own', 'Safari/' in got['agent'] and 'Chrome' not in got['agent'], got['agent'])
    frame = world.said('frame-microphone')
    check('a frame of another address gets no microphone', frame == 'NotAllowedError', frame)
    chat.click()
    got = world.said('screen')
    check('refused: the screen', got == 'NotAllowedError' if world.args.pretend_devices else got != 'given', got)
    world.shot('permissions')

    # The sandbox of the page's process, looked at from outside.
    process = sorted(world.web_processes())[-1]
    inside = Path(f'/proc/{process}/root')
    status = dict(line.split(':\t', 1) for line in Path(f'/proc/{process}/status').read_text().splitlines() if ':\t' in line)
    check('the page has process numbers of its own', len(status['NSpid'].split()) == 2, status['NSpid'])
    check('and a filter on what it can ask the kernel for', status['Seccomp'] == '2' and status['NoNewPrivs'] == '1')
    (world.home / 'secret').write_text('x')
    seen = subprocess.run(['ls', '-A', f'{inside}/', f'{inside}{world.home}', f'{inside}{world.env["XDG_RUNTIME_DIR"]}'],
                          capture_output=True, text=True)
    print(seen.stdout, seen.stderr)
    check('it does not see the home folder', 'usr' in seen.stdout and 'secret' not in seen.stdout, seen)
    # WebKit 2.54 shows it this site's folder for the keys of protected
    # films, which the chat has no use for. Its parents are there by name only.
    storage = inside / str(world.home)[1:] / '.local/state/ferestre'
    seen = [str(file.relative_to(storage)) for file in storage.rglob('*')]
    keys = f'chat/{ANNA}/discord/data/mediakeys'
    check('nor the chat\'s storage', all(f'{keys}/'.startswith(f'{name}/') or name.startswith(f'{keys}/') for name in seen)
          and (world.home / '.local/state/ferestre/chat' / ANNA / 'discord/cookies.sqlite').exists(), seen)
    (world.home / 'secret').unlink()
    sockets = lambda root: sorted(path.name for path in Path(root + world.env['XDG_RUNTIME_DIR']).glob('ferestre-chat-*/*'))
    check('it has its own way to the sound server, and not the other site\'s',
          sockets('') == ['discord', 'other'] and sockets(str(inside)) == ['discord'], [sockets(''), sockets(str(inside))])

    # Typing with the controller.
    world.page('''<body><input id=all style="opacity:1;width:100%"><script>
        all.onkeydown=e=>{if(e.key=='Enter')say('typed',all.value)};say('field',1)</script>''')
    chat.click(110, 25)
    world.said('field')
    time.sleep(.3)
    chat.drain()
    chat.click()
    check('a text field asks for the keyboard', chat.wait('want-keyboard', 3)['on'] is True)
    chat.send('text', text='Bună, 世界x\b\n')
    check('typed text and Enter reach the page', world.said('typed') == 'Bună, 世界', sites.heard('typed'))
    # The player puts it away, or leaves the chat and comes back.
    chat.send('focus')
    chat.wait('want-keyboard', on=False)
    time.sleep(1.5)
    count = len(chat.drain())
    chat.send('focus', on=False)
    chat.send('hide')
    chat.send('show')
    chat.send('focus')
    chat.send('pointer', dx=1, dy=0)
    time.sleep(1.5)
    asked = [event for event in chat.drain()[count:] if event['event'] == 'want-keyboard']
    check('going back to the page brings no keyboard', not asked, asked)
    chat.click(300, 100)
    check('a click in the field does', chat.wait('want-keyboard', 3)['on'] is True)
    world.page('<body style="height:3000px"><script>onscroll=()=>say("scrolled",1);say("tall",1)</script>')
    chat.click(110, 25)
    world.said('tall')
    chat.click()
    check('elsewhere it goes away again', chat.wait('want-keyboard', 3)['on'] is False)
    chat.send('nav', key='down')
    check('down scrolls the page', world.said('scrolled') == 1)
    check('bad commands are answered', (chat.child.stdin.write('nonsense\n'), chat.child.stdin.flush(),
                                        chat.wait('error', code='bad-command'))[2])

    # The keyboard. A list the page opens is not another program.
    world.page("<body><select id=all style='width:100%;height:100%'><option>a<option>b</select><script>say('list',1)</script>")
    chat.click(110, 25)
    world.said('list')
    time.sleep(.5)
    chat.drain()
    before = len(world.windows())
    chat.click()
    until('the list', lambda: len(world.windows()) > before)
    time.sleep(2)
    lost = lambda: [event for event in chat.drain() if event['event'] == 'blurred']
    check('a list the page opens does not count as leaving', not lost() and len(world.windows()) > before)
    # Closes the list. The first press after that is for the page.
    world.press(700, 600)
    time.sleep(.5)
    chat.send('focus')
    chat.wait('focused')
    time.sleep(1)
    from Xlib import X
    screen = world.screen()
    other = screen.screen().root.create_window(0, 0, 90, 90, 0, X.CopyFromParent)
    other.map()
    screen.sync()
    time.sleep(.5)
    other.set_input_focus(X.RevertToParent, X.CurrentTime)
    screen.sync()
    time.sleep(3)
    check('another window that takes the keyboard keeps it', screen.get_input_focus().focus == other,
          screen.get_input_focus().focus)
    check('the bar is told once', len(lost()) == 1, chat.seen[-3:])
    chat.send('focus')
    chat.wait('focused')
    time.sleep(1.5)
    check('it comes back when the bar says so', screen.get_input_focus().focus != other and len(lost()) == 1)
    other.destroy()
    screen.close()

    # Storage.
    state = world.home / '.local/state/ferestre/chat'
    world.page("<body><script>say('cookies-a',document.cookie);localStorage.x='anna'</script>")
    chat.click(110, 25)
    check('a page has its cookies', 'seen=' in world.said('cookies-a'))
    chat.send('nav', key='lb')
    time.sleep(1)
    modes = {str(p.relative_to(state)): oct(p.stat().st_mode & 0o777) for p in [state, *state.rglob('*')]}
    check('only this user can read the storage', all(int(mode, 8) & 0o077 == 0 for mode in modes.values()),
          {name: mode for name, mode in modes.items() if int(mode, 8) & 0o077})
    check('each site has its own', (state / ANNA / 'discord').is_dir() and (state / ANNA / 'other').is_dir())
    forget = [str(world.args.chat), '--forget-player', ANNA]
    check('a Player in use is not deleted', subprocess.run(forget, env=world.env, stderr=world.log).returncode == 3
          and (state / ANNA).is_dir())
    second = world.chat(hello=False)
    second.send('hello', version=1, player=ANNA, display='x11')
    check('a second chat for the same Player says no', 'already open' in second.wait('unavailable')['reason'])
    ben = world.chat(player=BEN)
    world.page("<body><script>say('cookies-b',[document.cookie,String(localStorage.x)])</script>")
    sent = len(sites.asked)
    ben.open('discord')
    world.said('cookies-b')
    sent = [headers.get('Cookie') for host, path, headers in sites.asked[sent:] if (host, path) == ('discord.com', '/app')]
    check('another Player starts without them', sent == [None] and world.sites.heard('cookies-b')[-1][1] == 'undefined',
          [sent, sites.heard('cookies-b')])
    check('it ends when told to', chat.quit() == 0 and ben.quit() == 0)
    again = world.chat()
    world.page("<body><script>say('cookies-c',String(localStorage.x))</script>")
    sent = len(sites.asked)
    again.open('discord')
    kept = world.said('cookies-c')
    sent = [headers.get('Cookie') for host, path, headers in sites.asked[sent:] if (host, path) == ('discord.com', '/app')]
    check('the first Player is still signed in next time', sent and sent[0] and kept == 'anna', [sent, kept])
    again.child.stdin.close()
    check('it ends with the bar', again.child.wait(30) == 0)
    check('deleting a Player', subprocess.run(forget, env=world.env).returncode == 0 and not (state / ANNA).exists()
          and (state / BEN).is_dir())
    stray = [str(p.relative_to(world.home)) for p in world.home.rglob('*') if p.is_file()
             and state not in p.parents and p.name not in ('fake.desktop', 'mimeapps.list', 'mimeinfo.cache')]
    # What libraries keep for themselves, whatever program uses them.
    shared = ('.cache/openbox', '.cache/mesa_shader_cache', '.cache/gstreamer-1.0', '.cache/fontconfig')
    stray = [name for name in stray if not name.startswith(shared)]
    check('nothing is kept outside the storage', not stray, stray)
    nobody = world.chat(player=None)
    world.page('<p>nobody')
    nobody.open('discord')
    time.sleep(1.5)
    nobody.quit()
    kept = (state / 'no-player' / 'discord').is_dir()
    forget[-1] = 'none'
    check('deleting what a game without a Player left', kept and subprocess.run(forget, env=world.env).returncode == 0
          and not (state / 'no-player').exists() and (state / BEN).is_dir())
    for bad in ({'version': 2, 'player': ANNA}, {'version': 1, 'player': '../x'}):
        chat = world.chat(hello=False)
        chat.send('hello', display='x11', **bad)
        check(f'refused at hello: {bad}', chat.wait('unavailable')['reason'] and chat.child.wait(20) == 1)


def tones(data, tone, rate):
    """The level of a tone in each tenth of a second of some sound, where 9000
    is what a microphone hears. Sound that breaks off, as on a busy machine, has
    a little of every pitch. So a tone only counts where it is three times as
    loud as the pitches beside it."""
    size = rate // 10
    data = data[:len(data) // size * size].reshape(-1, size).astype(float)
    level, *beside = (np.abs(data @ np.exp(-2j * np.pi * pitch * np.arange(size) / rate)) * 2 / size
                      for pitch in (tone, tone - 55, tone + 55))
    return np.where(level > 3 * np.maximum(*beside), level, 0).round().astype(int).tolist()


class Sound:
    """A private PipeWire: two microphones that hear a tone each, and the
    speakers, whose sound is recorded all the time."""

    RATE = 16000

    def __init__(self, world):
        self.world, self.voices, self.program = world, {}, shutil.which('pactl')
        if world.args.forgets_mutes:
            config = world.home / '.config/wireplumber/wireplumber.conf.d'
            config.mkdir(parents=True)
            (config / 'test.conf').write_text('wireplumber.settings = {\n  node.stream.restore-props = false\n}\n')
        # Far from the one before and from what the page plays: sound that breaks
        # off, as on a busy machine, has some of every pitch near it.
        self.pitches = itertools.cycle(2000 + 130 * (9 * number % 23) for number in range(23))
        runtime = Path(world.env['XDG_RUNTIME_DIR'])
        # Else pipewire-pulse gives up if the first `pactl` makes it meanwhile.
        (runtime / 'pulse').mkdir(mode=0o700)
        world.spawn(['pipewire'])
        # WirePlumber gives up if it comes first, and then no voice is heard.
        until('PipeWire', (runtime / 'pipewire-0').exists, 60)
        for name in ('wireplumber', 'pipewire-pulse'):
            world.spawn([name])
        until('PipeWire', lambda: self.pactl('info', check=False), 60)
        time.sleep(1)
        self.pactl('load-module', 'module-null-sink', 'sink_name=speakers')
        for number, tone in ((1, 440), (2, 620)):
            self.pactl('load-module', 'module-null-sink', f'sink_name=voice{number}')
            self.pactl('load-module', 'module-remap-source', f'master=voice{number}.monitor',
                       f'source_name=microphone{number}', f'source_properties=device.description=Microphone{number}')
            self.speak(number, tone)
        # WirePlumber takes this only once it has started up.
        for kind, name in (('sink', 'speakers'), ('source', 'microphone1')):
            until(f'the default {kind}', lambda: self.pactl(f'set-default-{kind}', name, check=False) is not None
                  and self.pactl(f'get-default-{kind}', check=False).strip() == name, 20)
        self.record = world.runtime / 'speakers.raw'
        self.record.touch()
        with self.record.open('wb') as file:
            world.children.append(subprocess.Popen(
                ['parec', '--device=speakers.monitor', f'--rate={self.RATE}', '--channels=1', '--format=s16le',
                 '--latency-msec=20'], env=world.env, stdout=file, stderr=world.log, start_new_session=True))
        until('the recording', lambda: self.record.stat().st_size, 60)

    def speak(self, number, tone):
        """Changes what a microphone hears from now on."""
        self.pitch = tone
        if number in self.voices:
            os.killpg(self.voices.pop(number).pid, signal.SIGKILL)
        wave = self.world.runtime / f'tone{tone}.raw'
        if not wave.exists():
            t = np.arange(self.RATE * 400)
            wave.write_bytes((np.sin(t * tone * 2 * np.pi / self.RATE) * 9000).astype('<i2').tobytes())
        self.voices[number] = self.world.spawn(
            ['pacat', '--playback', f'--device=voice{number}', f'--rate={self.RATE}', '--channels=1',
             '--format=s16le', '--latency-msec=20', str(wave)])
        # Without a voice, silence would prove nothing.
        heard = lambda seconds: max(tones(self.microphone(number, seconds), tone, self.RATE), default=0) > LOUD
        heard(.5) or until('the voice', lambda: heard(2), 120)

    def microphone(self, number, seconds=.5):
        """What it hears itself, whoever else gets it."""
        parec = f'parec --device=microphone{number} --rate={self.RATE} --channels=1 --format=s16le --latency-msec=20'
        data = subprocess.run(['timeout', '20', 'sh', '-c', f'{parec} | head -c {int(seconds * self.RATE) * 2}'],
                              env=self.world.env, capture_output=True).stdout
        return np.frombuffer(data[:len(data) // 2 * 2], '<i2')

    def course(self, tone, start, seconds):
        time.sleep(seconds)
        return tones(np.frombuffer(self.record.read_bytes()[start:self.mark()], '<i2'), tone, self.RATE)

    def pactl(self, *args, check=True):
        done = subprocess.run([self.program, *args], env=self.world.env, capture_output=True, text=True)
        if check and done.returncode:
            raise RuntimeError(f'pactl {args}: {done.stderr}')
        return done.stdout

    def streams(self):
        """The recording streams of the chat: their mute."""
        found = json.loads(self.pactl('-f', 'json', 'list', 'source-outputs') or '[]')
        return [stream['mute'] for stream in found if 'WebKit' in json.dumps(stream['properties'])]

    def mark(self):
        return self.record.stat().st_size // 2 * 2

    def level(self, tone, start, end=None):
        """The greatest amplitude of a tone in any tenth of a second, where
        9000 is what a microphone hears."""
        data = np.frombuffer(self.record.read_bytes()[start:end], '<i2').astype(float)
        size = self.RATE // 10
        data = data[:len(data) // size * size].reshape(-1, size)
        wave = np.exp(-2j * np.pi * tone * np.arange(size) / self.RATE)
        return round(float(np.abs(data @ wave).max() * 2 / size), 1) if len(data) else None

    def hear(self, tone, seconds=1.5):
        start = self.mark()
        time.sleep(seconds)
        return self.level(tone, start)

    def silent(self, name, microphone=1, meanwhile=None):
        """From here on the voice has a pitch it never had before. Any of that
        at the other end was said after the mute. What was said before it still
        arrives, on a busy machine a second or more later."""
        tone, start = next(self.pitches), self.mark()
        self.speak(microphone, tone)
        if meanwhile:
            meanwhile()
        course = self.course(tone, start, 4)
        self.world.check(f'{name}: nothing said after it gets through', max(course) < QUIET, course)
        self.server_mutes(name)
        return tone

    def server_mutes(self, name):
        """The mutes in the sound server come on top of that, with the chat's
        next look at the streams."""
        began = time.monotonic()
        while not all(streams := self.streams()) and time.monotonic() - began < 15:
            time.sleep(.1)
        self.world.check(f'{name}: no open stream in the sound server', all(streams),
                         [streams, f'{time.monotonic() - began:.1f} s later'])

    def loud(self, tone, timeout=60):
        """Waits for a tone. Its level, or 0."""
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            level = self.hear(tone, .4)
            if level and level > 500:
                return level
        return 0


# A call to itself. The second connection is the other end: it plays what it
# gets, together with 1000 Hz for a voice that comes in.
CALL = """<body><button id=all></button><script>
let sender, stream, away;
const listen = async wanted => {
    const old = stream;
    stream = await navigator.mediaDevices.getUserMedia({audio: wanted || true});
    if (sender) await sender.replaceTrack(stream.getAudioTracks()[0]);
    if (old) old.getTracks().forEach(track => track.stop());
};
const call = async () => {
    const here = new RTCPeerConnection(), there = new RTCPeerConnection();
    // One that comes before the other side's description would be lost.
    const pass = (from, to) => from.onicecandidate = async e => {
        while (!to.remoteDescription) await new Promise(next => setTimeout(next, 20));
        if (e.candidate) await to.addIceCandidate(e.candidate);
    };
    pass(here, there);
    pass(there, here);
    there.ontrack = e => { const a = new Audio(); a.srcObject = new MediaStream([e.track]);
        document.body.append(a); a.play().catch(x => say('error', 'play ' + x)); };
    sender = here.addTrack(stream.getAudioTracks()[0], stream);
    await here.setLocalDescription(await here.createOffer());
    await there.setRemoteDescription(here.localDescription);
    await there.setLocalDescription(await there.createAnswer());
    await here.setRemoteDescription(there.localDescription);
};
const incoming = async () => {
    const context = new AudioContext(), voice = context.createOscillator(), low = context.createGain();
    voice.frequency.value = 1000; low.gain.value = .1;
    voice.connect(low).connect(context.destination); voice.start(); await context.resume();
};
let step = 0;
all.onclick = async () => {
    try {
        if (step == 0) { await listen(); step = 1; say('asked', 'given'); await call(); say('call', 1); }
        else if (step == 1) { await listen(); await incoming(); step = 2; say('again', 1); }
        else {
            const devices = (await navigator.mediaDevices.enumerateDevices()).filter(d => d.kind == 'audioinput');
            const other = devices.find(d => d.label.includes('Microphone2'));
            await listen({deviceId: {exact: other.deviceId}}); say('other', other.label);
        }
    } catch (e) { say(step ? 'error' : 'asked', e.name + (step ? ' ' + e.message : '')) }
};
say('ready', location.host);
</script>"""
# A busy machine makes other sound crackle, which has a little of every pitch.
SILENT, QUIET, LOUD = 3, 100, 500


def call(world):
    check, sites = world.check, world.sites
    world.sound = sound = Sound(world)
    notifier = Notifier(world, 'actions', 'body', 'persistence')
    locks = Locks(world)
    chat = world.chat()
    if not chat.ready['voice']:
        # What a system without WebRTC says; the rest cannot be tested on it.
        check('it says why there are no calls', chat.ready['voice_reason'], chat.ready['voice_reason'])
        return no_webrtc(world, chat, notifier)
    world.page(CALL)
    chat.open('discord')
    world.said('ready')
    time.sleep(.5)

    # The question.
    chat.click()
    world.question()
    check('the page waits for an answer', not sites.heard('asked') and not sound.streams())
    chat.send('nav', key='a')
    check('no is what A means at first', world.said('asked') == 'NotAllowedError', sites.heard('asked'))
    chat.click()
    world.question()
    chat.send('nav', key='left')
    chat.send('nav', key='a')
    event = chat.wait('call')
    check('a yes starts the call', event == {'event': 'call', 'site': 'discord', 'state': 'active', 'muted': False}, event)
    world.said('call')
    level = sound.loud(440)
    check('the other end hears the microphone', level > LOUD, level)
    check('the sound server has one recording stream', sound.streams() == [False], sound.streams())
    up = until('the notification', notifier.up)
    check('a notification with Mute and Hang up stays up', up[3] == ['mute', 'Mute', 'hangup', 'Hang up']
          and up[5] == 0 and up[4].get('resident') is True, up)
    world.shot('call')

    # Mute.
    silent = sound.silent
    chat.send('mute', on=True)
    chat.wait('call', muted=True)
    (world.args.out / 'streams.json').write_text(sound.pactl('-f', 'json', 'list'))
    silent('muted')
    tone = silent('the page asked for the microphone again', 1, chat.click)
    world.said('again')
    check('muted: a voice that comes in is heard', sound.loud(1000) > LOUD)
    count = len(chat.drain())
    chat.send('repeat')
    until('the call once more', lambda: chat.drain()[count:])
    check('asked to, it says again what goes on', chat.drain()[count:] == [
        {'event': 'call', 'site': 'discord', 'state': 'active', 'muted': True}], chat.drain()[count:])
    check('it still says muted', not [e for e in chat.drain() if e['event'] == 'call'][-1:] == []
          and [e for e in chat.drain() if e['event'] == 'call'][-1]['muted'] is True)
    chat.send('mute', on=False)
    chat.wait('call', muted=False)
    began = time.monotonic()
    check('unmuted: heard again', sound.loud(tone) > LOUD, f'after {time.monotonic() - began:.1f} s')
    check('unmuted in the sound server', sound.streams() and not any(sound.streams()), sound.streams())
    chat.click()
    label = world.said('other')
    level = sound.loud(620)
    time.sleep(1)
    check('the page can choose another microphone', level > LOUD and sound.loud(tone, 1) == 0, [label, level])

    # Hidden, with the notification only.
    chat.send('hide')
    time.sleep(6)
    check('hidden: both directions go on', sound.loud(620) > LOUD and sound.loud(1000) > LOUD)
    notifier.press('mute')
    chat.wait('call', muted=True)
    tone = silent('Mute on the notification', 2)
    check('it offers Unmute now', until('it', lambda: notifier.up()[3][1] == 'Unmute'))
    notifier.press('mute')
    chat.wait('call', muted=False)
    check('Unmute on the notification', sound.loud(tone) > LOUD)

    # Locking. Until the end of the lock nobody unmutes, whoever that is.
    def refused(name, **presses):
        for who, press in presses.items():
            press()
            try:
                chat.wait('error', 10, code='locked')
                said = [event['muted'] for event in chat.seen if event['event'] == 'call'][-1]
            except TimeoutError as error:
                said = error
            check(f'{name}: no Unmute from {who.replace("_", " ")}', said is True, said)

    by = {'the_bar': lambda: chat.send('mute', on=False), 'the_controller': lambda: chat.send('nav', key='x'),
          'the_notification': lambda: notifier.press('mute')}
    offered = lambda: notifier.up()[3]
    (world.runtime / 'swaylock').write_text('#!/bin/sh\nsleep 600\n')
    (world.runtime / 'swaylock').chmod(0o755)
    lockers = []

    def locker():
        lockers.append(world.spawn([world.runtime / 'swaylock']))
    # Each with what ends it, last, and before that what does not.
    for name, lock, *ends_with in (
            ('logind', lambda: locks.session('Lock'), lambda: locks.session('Unlock', 2),
             lambda: locks.impostor('Unlock'), lambda: locks.session('Unlock')),
            ('the session', lambda: locks.hint(True), lambda: locks.hint(False)),
            ('the desktop', lambda: locks.desktop(True), lambda: locks.desktop(False)),
            # Any desktop's own interface will do. The bar can be opened behind
            # a lock that it has not heard of.
            ('another desktop', lambda: locks.desktop(True, 'cinnamon'), lambda: chat.send('show'),
             lambda: locks.desktop(False, 'cinnamon')),
            # Nobody says whether there is a locker after it.
            ('going to sleep', lambda: locks.sleep(True), lambda: locks.sleep(False), lambda: chat.send('show')),
            ('the bar', lambda: chat.send('lock'), lambda: chat.send('lock', on=False)),
            # Such as swaylock: only its process shows that it is there.
            ('a locker that tells nobody', locker, lambda: chat.send('show'), lambda: world.end(lockers.pop()))):
        lock()
        try:
            chat.wait('call', muted=True)
            tone = silent(f'locked by {name}', 2)
        except TimeoutError as error:
            check(f'locked by {name}: muted', False, error)
        check(f'locked by {name}: the notification offers no Unmute', offered() == ['hangup', 'Hang up'], notifier.up())
        for number, end in enumerate(ends_with):
            refused(f'locked by {name}{", still" * number}', **by)
            check(f'locked by {name}{", still" * number}: nothing gets through', sound.hear(tone) < QUIET)
            end()
            time.sleep(.5)
        check(f'after {name}: still muted, and the notification offers Unmute', offered()[:2] == ['mute', 'Unmute'], notifier.up())
        chat.send('mute', on=False)
        chat.wait('call', muted=False)
        check(f'after {name}: heard once unmuted', sound.loud(tone) > LOUD)

    # Without a game, and without notifications.
    small = lambda: re.search(re.escape(SMALL) + r'.*?(\d+)x(\d+)\+-?\d+\+-?\d+ +\+(-?\d+)\+(-?\d+)', world.managed())
    check('no small window yet', not small())

    def settled():
        """The window manager has it before it puts it in its place."""
        before = small()
        time.sleep(.5)
        now = small()
        return now if before and now and before.groups() == now.groups() else None

    chat.send('game-gone')
    place = until('the small window', settled)
    until('the notification to go', lambda: notifier.up() is None)
    check('with the game gone a small window takes over', True, place.groups())
    time.sleep(.5)
    world.shot('small-window')
    width, height, x, y = map(int, place.groups())
    world.press(x + width // 4, y + height - 30)
    chat.wait('call', muted=True)
    tone = silent('Mute in the small window', 2)
    world.press(x + width // 4, y + height - 30)
    chat.wait('call', muted=False)
    # A locker that does not say when it is done. Without the bar this window is
    # the only way back, and behind a lock nobody could press anything in it.
    locks.session('Lock')
    chat.wait('call', muted=True)
    tone = silent('locked, with the small window', 2)
    refused('locked, with the small window', the_bar=by['the_bar'], the_controller=by['the_controller'])
    world.press(x + width // 4, y + height - 30)
    chat.wait('call', muted=False)
    check('a press in the small window unmutes', sound.loud(tone) > LOUD)
    # One that is only starting does not have the pointer yet.
    locker()
    chat.wait('call', muted=True)
    tone = silent('a locker starts, with the small window', 2)
    unmute = lambda: world.press(x + width // 4, y + height - 30)
    refused('a locker starts, with the small window', a_press_in_it=unmute)
    time.sleep(1)
    check('and the call stays muted', sound.hear(tone) < QUIET and sound.streams() == [True], sound.streams())
    world.end(lockers.pop())
    time.sleep(1)
    unmute()
    chat.wait('call', muted=False)
    check('after it a press unmutes', sound.loud(tone) > LOUD)
    # The bar does not have to open for that.
    chat.send('game-back')
    until('the notification again', notifier.up)
    time.sleep(.5)
    check('a new game brings the notification back', not small())
    bell = notifier.up()[1]
    count = len(notifier.rows()) + 1
    world.dbus('/org/freedesktop/Notifications', 'org.freedesktop.Notifications', 'TestDismiss', f'uint32:{bell}')
    until('the notification to return', lambda: len(notifier.rows()) > count)
    check('a dismissed notification comes back', True)
    # Some desktops would give a window that comes over the game the keyboard.
    notifier.stop()
    time.sleep(1.5)
    check('without a notification service no window comes over the game', not small())
    notifier = Notifier(world, 'body')
    time.sleep(1.5)
    check('nor with one that shows no buttons', not small() and not notifier.up())
    chat.send('game-gone')
    until('the small window', small)
    check('but once the game is gone', not notifier.up(), notifier.up() or '')
    chat.send('show')
    until('the small window to go', lambda: not small())
    notifier.stop()
    notifier = Notifier(world, 'actions', 'body')
    until('the notification', notifier.up)
    time.sleep(.5)
    check('one with buttons is used again', not small())

    # The end.
    notifier.press('hangup')
    event = chat.wait('call', state='none')
    check('Hang up on the notification ends the call', event['site'] is None)
    time.sleep(1)
    check('nothing is recorded or heard any more', not sound.streams() and sound.hear(tone) < SILENT
          and sound.hear(1000) < SILENT, sound.streams())
    check('the notification is gone', notifier.up() is None)
    chat.send('show')
    chat.send('focus')
    time.sleep(2)

    # The answer is kept, for this Player and address only.
    def start(chat, site='discord'):
        host = 'discord.com' if site == 'discord' else 'other.example'
        before = sites.heard('ready').count(host)
        for _ in range(2):  # Once to go there, once to load it again.
            chat.click(110 if site == 'discord' else 35, 25)
            time.sleep(1)
        until('the page', lambda: sites.heard('ready').count(host) > before)
        time.sleep(.5)
        chat.click()

    start(chat)
    world.question()
    check('after Hang up the site has to ask again', not sound.streams(), sound.streams())
    chat.send('nav', key='left')
    chat.send('nav', key='a')
    chat.wait('call', state='active')
    # Behind a lock no page gets the microphone, and without a call nothing has
    # looked for a locker that tells nobody. The bar can be opened behind it.
    for name in ('in which the call ended', 'that came without a call'):
        locker()
        if name.endswith('ended'):
            chat.wait('call', muted=True)
            chat.send('hangup')
            chat.wait('call', state='none')
        time.sleep(2)  # The site opens again.
        count, calls = len(sites.heard('asked')), len([e for e in chat.drain() if e['event'] == 'call'])
        chat.send('show')
        chat.send('focus')
        start(chat)
        until('an answer', lambda: len(sites.heard('asked')) > count)
        time.sleep(1)
        said = [e for e in chat.drain() if e['event'] == 'call'][calls:]
        check(f'behind a lock {name} a page gets no microphone', sites.heard('asked')[-1] == 'NotAllowedError'
              and not said and not sound.streams(), [sites.heard('asked')[-1], said, sound.streams()])
        world.end(lockers.pop())
        time.sleep(1)
    sound.speak(1, 440)
    chat.send('show')
    chat.send('focus')
    start(chat)
    world.allow(chat)
    chat.wait('call', state='active', muted=False)
    check('after it the page gets it again', sound.loud(440) > LOUD, sound.streams())
    chat.send('mute', on=True)
    chat.wait('call', muted=True)
    chat.send('hangup')
    chat.wait('call', state='none')
    time.sleep(2)  # The site opens again.
    world.page(CALL, 'other')
    count = len(sites.heard('asked'))
    start(chat, 'other')
    world.question()
    check('the other site is asked about', len(sites.heard('asked')) == count and not sound.streams())
    chat.send('hide')
    until('a no', lambda: len(sites.heard('asked')) > count)
    check('hiding the window answers no', sites.heard('asked')[-1] == 'NotAllowedError')
    sound.speak(1, 440)
    ben = world.chat(player=BEN)
    count = len(sites.heard('asked'))
    before = len(sites.heard('ready'))
    ben.open('discord')
    until('the page', lambda: len(sites.heard('ready')) > before)
    time.sleep(.5)
    ben.click()
    world.question()
    check('another Player is asked', len(sites.heard('asked')) == count and not sound.streams())
    ben.send('nav', key='left')
    ben.send('nav', key='a')
    ben.wait('call', state='active')
    check('a mute from an earlier call is not kept', sound.loud(440) > LOUD and sound.streams() == [False], sound.streams())

    # A crash, with a call on.
    until('the notification', notifier.up)
    view = subprocess.check_output(['pgrep', '-P', str(ben.child.pid), '-f', 'chat-view'], text=True).split()[0]
    os.kill(int(view), signal.SIGABRT)
    ben.wait('call', state='none')
    ben.wait('error', code='crashed')
    time.sleep(1)
    check('a crash ends the call', not sound.streams() and sound.hear(440) < SILENT, sound.streams())
    check('and takes the notification with it', notifier.up() is None)
    check('no process is left', not world.left(), world.left())

    chat.send('show')
    chat.send('focus')
    start(chat)
    world.allow(chat)
    chat.wait('call', state='active')
    check('a page that crashes ends the call', world.kill_page() and chat.wait('call', state='none')
          and chat.wait('error', code='page-crashed'))
    chat.click(110, 25)
    time.sleep(1.5)
    chat.click()
    try:
        chat.wait('call', 10, state='active')
        check('where the player did not hang up, the same Player is not asked again', True)
    except TimeoutError as error:
        check('where the player did not hang up, the same Player is not asked again', False, error)
    until('the notification', notifier.up)
    chat.quit()
    time.sleep(.5)
    check('quitting ends the call', not sound.streams() and notifier.up() is None and not world.left(), world.left())

    # Its window hangs, and with it Mute, Hang up and what hears of a lock.
    chat = world.chat()
    count = len(sites.heard('ready'))
    chat.open('discord')
    until('the page', lambda: len(sites.heard('ready')) > count)
    time.sleep(.5)
    chat.click()
    chat.wait('call', state='active')
    check('one more call', sound.loud(440) > LOUD)
    view = int(subprocess.check_output(['pgrep', '-P', str(chat.child.pid), '-f', 'chat-view'], text=True).split()[0])
    hangs = hang(view)
    time.sleep(2.5)
    check('while its window hangs nobody hears the player', sound.hear(440) < SILENT, sound.streams())
    hangs()
    check('and they do once it goes on', sound.loud(440) > LOUD, sound.streams())
    hang(view)
    chat.child.send_signal(signal.SIGTERM)
    began = time.monotonic()
    while chat.child.poll() is None and time.monotonic() - began < 5:
        # Who traces a process hears of its end before its parent does.
        with contextlib.suppress(ChildProcessError):
            os.waitpid(view, os.WNOHANG | WALL)
        time.sleep(.05)
    check('told to end, it ends the window that hangs', chat.child.poll() is not None,
          f'after {time.monotonic() - began:.1f} s')
    time.sleep(1)
    check('and leaves no notification, stream or process', notifier.up() is None and not sound.streams()
          and not world.left(), [notifier.up(), sound.streams(), world.left()])


WALL = 0x40000000


def hang(process):
    """Stops a program's main thread, and nothing else of it. Returns what lets
    it go on."""
    libc = ctypes.CDLL(None, use_errno=True)
    libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]

    def trace(request):
        if libc.ptrace(request, process, None, None) == -1:
            raise OSError(ctypes.get_errno(), f'ptrace {request:#x}')
    seize, interrupt, detach = 0x4206, 0x4207, 17
    trace(seize)
    trace(interrupt)
    return lambda: trace(detach)


def no_webrtc(world, chat, notifier):
    """Mute and hang up still have to hold for a page that sends the sound on
    in some other way."""
    check, sound, sites = world.check, world.sound, world.sites
    world.page("""<body><button id=all></button><script>all.onclick = async () => {
        const stream = await navigator.mediaDevices.getUserMedia({audio: true});
        const context = new AudioContext({sampleRate: 16000}), tap = context.createScriptProcessor(4096, 1, 1);
        tap.onaudioprocess = e => fetch('/sound', {method: 'POST',
            body: Int16Array.from(e.inputBuffer.getChannelData(0), v => v * 32767).buffer});
        context.createMediaStreamSource(stream).connect(tap).connect(context.destination); await context.resume();
        }; say('ready', 1)</script>""")
    chat.open('discord')
    world.said('ready')
    time.sleep(.5)
    chat.click()
    world.question()
    chat.send('nav', key='left')
    chat.send('nav', key='a')
    chat.wait('call', state='active')

    def arriving(seconds=2.5):
        with sites.lock:
            sites.sound.clear()
        time.sleep(seconds)
        with sites.lock:
            data = np.frombuffer(bytes(sites.sound), '<i2')
        return len(data), int(np.abs(data).max()) if len(data) else 0

    time.sleep(1)
    got = arriving()
    check('the server hears the microphone', got[1] > LOUD, got)
    chat.send('mute', on=True)
    chat.wait('call', muted=True)
    time.sleep(1)
    got = arriving()
    check('muted: the server hears nothing', got[1] <= SILENT, got)
    sound.server_mutes('muted')
    chat.send('mute', on=False)
    chat.wait('call', muted=False)
    time.sleep(1)
    check('unmuted: heard again', arriving()[1] > LOUD)
    until('the notification', notifier.up)
    chat.send('hangup')
    chat.wait('call', state='none')
    time.sleep(1)
    check('hung up: nothing arrives and nothing is recorded', arriving()[0] == 0 and not sound.streams())
    check('it ends when told to', chat.quit() == 0 and not world.left(), world.left())


# Does what the test says, without a click. What it said before the page loaded
# was for the page before this one.
TOLD = """<script>
let last = null, looking = false;
setInterval(async () => {
    // One look at a time, or an old order could come after a new one.
    if (looking) return;
    looking = true;
    let now;
    try { now = (await (await fetch('/do')).text()).split('<!--do-->')[1] || ''; } finally { looking = false; }
    const old = last;
    last = now;
    if (old != null && now != old) { try { await (0, eval)(now) } catch (e) { say('error', String(e)) } }
}, 100);
const stop = () => { stream.getTracks().forEach(track => track.stop()); stream = sender = null; };
</script>"""


def looks(sites, host):
    """Whether the page that is there now looks for orders. The one it finds at
    first was for the page before it."""
    paths = sites.requests(host)
    opened = max((number for number, path in enumerate(paths) if path != '/do'), default=0)
    return paths[opened:].count('/do') > 1


def ends(world):
    check, sites = world.check, world.sites
    world.sound = sound = Sound(world)
    silent, orders = sound.silent, iter(range(1, 100))
    notifier = Notifier(world, 'actions', 'body')
    player = world.home / '.local/state/ferestre/chat' / ANNA
    player.mkdir(parents=True, mode=0o700)
    (player / 'microphone.json').write_text('["https://discord.com"]')
    world.page(CALL + TOLD)

    def tell(act):
        until('the page to look', lambda: looks(sites, 'discord.com'))
        world.page(f'<!--do-->/*{next(orders)}*/(async()=>{{{act}}})()', path='/do')

    def ready(chat):
        count = len(sites.heard('ready'))
        chat.open('discord')
        until('the page', lambda: len(sites.heard('ready')) > count, 60)
        time.sleep(.5)

    def begin(chat, asks=False):
        chat.click()
        if asks:
            world.allow(chat)
        event = chat.wait('call', state='active')
        until('the notification', notifier.up)
        return event

    def over(name, seconds=20):
        began = time.monotonic()
        try:
            event = chat.wait('call', seconds, state='none')
            check(f'{name}: the call is over for the bar', event['site'] is None, f'after {time.monotonic() - began:.1f} s')
        except TimeoutError as error:
            check(f'{name}: the call is over for the bar', False, error)
        time.sleep(.3)
        check(f'{name}: no notification', notifier.up() is None, notifier.up() or '')

    chat = world.chat()
    ready(chat)
    begin(chat)
    check('a call', sound.loud(440) > LOUD)

    # The page ends it, as the site's own Disconnect button does.
    tell('stop()')
    over('the page stops its tracks')
    chat.send('game-gone')
    time.sleep(1)
    check('no small window for a call that is over', SMALL not in world.managed())
    chat.send('show')
    chat.send('focus')
    tell('await listen(); await call()')
    try:
        event = chat.wait('call', state='active')
        check('the page starts another one, and the bar knows', event['muted'] is False)
    except TimeoutError as error:
        check('the page starts another one, and the bar knows', False, error)
    check('that one is heard', sound.loud(440) > LOUD and sound.streams() == [False], sound.streams())
    time.sleep(8)
    check('a call that goes on stays', [e for e in chat.drain() if e['event'] == 'call'][-1]['state'] == 'active')

    # The player's mute outlasts a call the page ended.
    def again(name, how):
        """The page records again. Every pitch is new, so what is heard at any
        time from here on was said after the mute."""
        before = len(chat.drain())
        said = lambda: [e for e in chat.drain()[before:] if e['event'] == 'call']

        def act():
            how()
            until('the call', lambda: said() and said()[-1]['state'] == 'active')
        tone = silent(name, 1, act)
        calls = said()
        check(f'{name}: the bar shows a muted call', bool(calls) and calls[-1] == {
            'event': 'call', 'site': 'discord', 'state': 'active', 'muted': True}
            and all(e['muted'] for e in calls if e['state'] == 'active'), calls)
        return tone

    def unmute(name, tone):
        chat.send('mute', on=False)
        chat.wait('call', state='active', muted=False)
        check(f'{name}: heard after Unmute', sound.loud(tone) > LOUD, sound.streams())

    chat.send('mute', on=True)
    chat.wait('call', muted=True)
    tell('stop()')
    over('muted, and the page stops')
    unmute('muted, stopped and started', again('muted, stopped and started', lambda: tell('await listen(); await call()')))

    chat.send('mute', on=True)
    chat.wait('call', muted=True)
    count = len(sites.heard('ready'))
    tell("location.href = '/app?2'")
    over('muted, and the page goes elsewhere in the site')
    until('the page', lambda: len(sites.heard('ready')) > count)
    time.sleep(.5)
    unmute('muted, and another page of the site', again('muted, and another page of the site', chat.click))

    chat.send('mute', on=True)
    chat.wait('call', muted=True)
    count = len(sites.heard('again'))

    def ask_again():
        tell("await listen(); say('again', 1)")
        until('the page to get it', lambda: len(sites.heard('again')) > count)
    tone = silent('muted, and asked again within the call', 1, ask_again)
    unmute('muted, and asked again within the call', tone)

    chat.send('lock')
    chat.wait('call', muted=True)
    tell('stop()')
    over('locked, and the page stops')
    chat.send('show')
    chat.send('focus')
    unmute('locked, stopped and started', again('locked, stopped and started', lambda: tell('await listen(); await call()')))

    def busy():
        """The page hears nothing for some seconds, not even from WebKit."""
        count = len(sites.heard('busy'))
        tell("await say('busy', 1); for (const end = Date.now() + 12000; Date.now() < end;);")
        until('the busy page', lambda: len(sites.heard('busy')) > count)
        time.sleep(.8)

    # The end of a muted call.
    def watched(name, act):
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        time.sleep(1)
        busy()
        seen, done = [sound.streams()], threading.Event()

        def look():
            while not done.is_set():
                seen.append(sound.streams())
        looking = threading.Thread(target=look)
        looking.start()
        time.sleep(.2)
        act()
        time.sleep(1.5)
        done.set()
        looking.join()
        course = [now for number, now in enumerate(seen) if not number or now != seen[number - 1]]
        check(f'{name}: the stream was never open', course == [[True], []], [course, len(seen)])

    watched('hung up, muted and busy', lambda: (chat.send('hangup'), chat.wait('call', state='none')))
    check('no notification after it', notifier.up() is None)
    tell('')
    time.sleep(2)
    count = len(sites.heard('ready'))
    chat.click(110, 25)
    until('the page', lambda: len(sites.heard('ready')) > count)
    time.sleep(1.5)
    event = begin(chat, asks=True)
    tone = next(sound.pitches)
    sound.speak(1, tone)
    check('a call after a muted one is not muted', event['muted'] is False and sound.loud(tone) > LOUD, sound.streams())
    ended = []
    watched('quit, muted and busy', lambda: ended.append(chat.quit()))
    check('it ends as it should', ended == [0], ended)
    check('no process is left', not world.left(), world.left())

    # The display goes away, while the page is busy.
    tell('')
    chat = world.chat()
    ready(chat)
    begin(chat)
    check('nor is one in the next chat', sound.loud(tone) > LOUD, sound.streams())
    busy()
    world.cut_off('440x600')
    chat.wait('call', state='none')
    chat.wait('error', code='crashed')
    check('without its display it ends', chat.child.wait(30) == 1)
    time.sleep(1)
    check('and leaves no notification, stream or process', notifier.up() is None and not sound.streams()
          and not world.left(), [notifier.up(), sound.streams(), world.left()])


# With CALL and TOLD: records without a call, from the first sample on, before
# any network or codec, and sends all of it to its server.
TAP = """<script>
let context, recorder;
const tap = async () => {
    stream = await navigator.mediaDevices.getUserMedia({audio: true});
    context = context || new AudioContext();
    // Large ones: with 40 requests a second a busy machine falls behind, and
    // the page is still at what was said long ago.
    recorder = context.createScriptProcessor(8192, 1, 1);
    recorder.onaudioprocess = e => fetch('/tap', {method: 'POST',
        body: Int16Array.from(e.inputBuffer.getChannelData(0), v => v * 32767).buffer});
    context.createMediaStreamSource(stream).connect(recorder).connect(context.destination);
    context.resume();
    say('tapping', context.sampleRate);
};
const untap = () => { recorder.disconnect(); stop(); };
</script>"""

# In front of the real pactl. It spoils the lists as the file says. The chat
# does not wait long for it, so with nothing to spoil it is the real one at once.
PACTL = """#!/bin/sh
read -r how < '%s'
[ "$how" = slow ] && sleep 1
case $how in fine | slow) exec '%s' "$@" ;; esac
exec python3 '%s' "$how" "$@"
"""
SPOIL = """import json, subprocess, sys
how = sys.argv.pop(1)
done = subprocess.run([%r, *sys.argv[1:]], capture_output=True)
out = done.stdout
if 'list' in sys.argv and out.strip() != b'[]':
    ours = lambda entry: 'WebKit' in json.dumps(entry)
    found = json.loads(out)
    if how == 'truncated':
        out = out[:len(out) * 2 // 3]
    elif how == 'malformed':
        out = b'{"error": 1}'
    elif how == 'nonsense':
        out = b'Connection failure'
    else:
        for entry in filter(ours, found):
            if how == 'ownerless':
                entry['properties'] = {}
                entry.pop('client', None)
            else:
                entry.pop({'without a number': 'index', 'without its mute': 'mute'}[how], None)
        out = json.dumps(found).encode()
sys.stdout.buffer.write(out)
sys.exit(done.returncode)
"""


def safety(world):
    check, sites = world.check, world.sites
    hosts = {'other': 'other.example', 'discord': 'discord.com'}
    how = world.runtime / 'pactl-says'
    how.write_text('fine')
    tools = world.runtime / 'bin'
    tools.mkdir()
    real = shutil.which('pactl')
    (tools / 'spoil.py').write_text(SPOIL % real)
    (tools / 'pactl').write_text(PACTL % (how, real, tools / 'spoil.py'))
    (tools / 'pactl').chmod(0o755)
    world.sound = sound = Sound(world)
    world.env['PATH'] = f'{tools}:{world.env["PATH"]}'
    orders = iter(range(1, 1000))
    notifier = Notifier(world, 'actions', 'body')
    player = world.home / '.local/state/ferestre/chat' / ANNA
    player.mkdir(parents=True, mode=0o700)
    (player / 'microphone.json').write_text(json.dumps([f'https://{host}' for host in hosts.values()]))
    for site in hosts:
        world.page(CALL + TOLD + TAP, site)

    def tell(act, site='discord'):
        until('the page to look', lambda: looks(sites, hosts[site]))
        world.page(f'<!--do-->/*{next(orders)}*/(async()=>{{{act}}})()', hosts[site], '/do')

    def tapped(site='discord'):
        """The loudest sample the page recorded, and how many."""
        with sites.lock:
            data = np.frombuffer(bytes(sites.taps.get(hosts[site], b'')), '<i2').astype(int)
        return int(np.abs(data).max()) if len(data) else 0, len(data)

    def forget():
        """After a mute. What was said before it is still on its way, on a busy
        machine for many seconds, and silence comes after it. The voice gets
        another pitch now: any of that was said after the mute."""
        pitch, came, quiet = next(sound.pitches), collections.defaultdict(bytes), {}
        sound.speak(1, pitch)
        began, rate = time.monotonic(), (sites.heard('tapping') or [44100])[-1]
        with sites.lock:
            last = dict.fromkeys(sites.taps, began)

        def over():
            now = time.monotonic()
            with sites.lock:
                for host, data in sites.taps.items():
                    samples = np.frombuffer(bytes(data), '<i2')
                    loud = np.flatnonzero(samples)
                    quiet[host] = len(samples) - 1 - loud[-1] if len(loud) else quiet.get(host, 0) + len(samples)
                    came[host] += bytes(data)
                    last[host] = now
                sites.taps.clear()
            # Which sends nothing at all does not record any more.
            return now - began > 1.2 and all(
                quiet.get(host, 0) > 1.2 * rate or now - last[host] > 5 for host in last)

        until('what was said before the mute to end', over, 90)
        for host, data in came.items():
            # What breaks off has a little of every pitch.
            level = max(tones(np.frombuffer(data, '<i2'), pitch, rate), default=0)
            if level > LOUD:
                check('nothing said after a mute is on its way', False, [host, level])

    def records(site='discord', act='await tap()'):
        count = len(sites.heard('tapping'))
        tell(act, site)
        until('the page to record', lambda: len(sites.heard('tapping')) > count, 30)

    def back(name):
        """The site opened again after Hang up, and goes back into its call by
        itself. The yes from before does not count for that."""
        count = len(sites.heard('tapping'))
        tell('await tap()')
        world.question()
        check(f'{name}, and the site wants to go on: it has to ask', not sound.streams() and not shown(),
              [sound.streams(), shown()])
        chat.send('nav', key='left')
        chat.send('nav', key='a')
        until('the page to record', lambda: len(sites.heard('tapping')) > count, 30)

    def calls():
        return [event for event in chat.drain() if event['event'] == 'call']

    def shown():
        """The call the bar shows now."""
        time.sleep(.1)
        now = calls()
        return now[-1] if now and now[-1]['state'] == 'active' else None

    def heard(name, site='discord'):
        with sites.lock:
            sites.taps.clear()
        began = time.monotonic()
        try:
            until('sound', lambda: tapped(site)[0] > LOUD, 60)
        except TimeoutError:
            pass
        found = tapped(site), sound.streams(), f'after {time.monotonic() - began:.1f} s'
        if tapped(site)[0] <= LOUD:
            found += 'the microphone', int(np.abs(sound.microphone(1, 2).astype(int)).max(initial=0))
        check(f'{name}: heard', tapped(site)[0] > LOUD, found)

    def silent(name, site='discord', seconds=3):
        """Not one sample since the last forget. The page must really record."""
        time.sleep(seconds)
        try:
            until('enough of it', lambda: tapped(site)[1] > 10000, 60)
        except TimeoutError:
            pass
        level, count = tapped(site)
        found = [level, count]
        if level:
            # The voice's pitch at that time says when it was said.
            with sites.lock:
                data = np.frombuffer(bytes(sites.taps[hosts[site]]), '<i2').astype(float)
            pitch = np.abs(np.fft.rfft(data)).argmax() * sites.heard('tapping')[-1] / len(data)
            found += [f'at {pitch:.0f} Hz, and the voice is at {sound.pitch} Hz now']
        check(f'{name}: not one sample of sound', level == 0 and count > 10000, found)

    def shows(name, site, muted, wait=15):
        try:
            until(name, lambda: (now := shown()) and now['site'] == site and now['muted'] is muted, wait)
        except TimeoutError:
            pass
        now = shown()
        check(f'{name}: the bar shows the call', now and now['site'] == site and now['muted'] is muted, now)

    def mutes(name, wanted):
        """The mutes in the sound server come on top of the silence, with the
        chat's next look at the streams."""
        began = time.monotonic()
        try:
            until(name, lambda: sorted(sound.streams()) == wanted)
        except TimeoutError:
            pass
        check(name, sorted(sound.streams()) == wanted, [sound.streams(), f'after {time.monotonic() - began:.1f} s'])

    def nothing(name):
        """No recording and no call. The sound server needs a moment to notice
        that a process is gone."""
        try:
            until(name, lambda: not sound.streams() and not shown())
        except TimeoutError:
            pass
        check(name, not sound.streams() and not shown(), [sound.streams(), shown()])

    def lapse(site='discord'):
        tell('untap()', site)
        until('the call to be over', lambda: not shown())

    def fresh(*open_sites):
        nonlocal chat
        how.write_text('fine')
        if chat:
            chat.quit()
        chat = world.chat()
        world.pages_of = {}
        for site in open_sites:
            before = world.web_processes()
            count = sites.heard('ready').count(hosts[site])
            chat.open('discord' if site == 'discord' and len(open_sites) == 1 else 'other') if site == open_sites[0] \
                else chat.send('nav', key='rb')
            until('the page', lambda: sites.heard('ready').count(hosts[site]) > count, 60)
            time.sleep(.6)
            world.pages_of[site] = world.web_processes() - before

    chat = None

    def part(name, act, *values):
        """One of these going wrong must not hide the next."""
        if world.args.part and name not in world.args.part:
            return
        sound.speak(1, 440)  # What it says ends after some minutes.
        try:
            act(*values)
        except (TimeoutError, OSError) as error:
            check(name, False, [repr(error), sites.said[-4:], chat.seen[-3:]])

    def starts():
        """The normal case, from the first sample on."""
        fresh('discord')
        forget()
        began = time.monotonic()
        records()
        until('sound', lambda: tapped()[0] > LOUD)
        data = np.frombuffer(bytes(sites.taps[hosts['discord']]), '<i2').astype(int)
        first = int(np.argmax(np.abs(data) > LOUD))
        rate = sites.heard('tapping')[-1]
        check('a call starts with sound', first < rate, f'after {first * 1000 / rate:.0f} ms of recording, '
              f'{time.monotonic() - began:.1f} s after the page was told to')
        shows('a call', 'discord', False)
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        forget()
        silent('muted')
        chat.send('mute', on=False)
        chat.wait('call', muted=False)
        heard('unmuted')

    def lapses():
        """The page lets a mute lapse and comes back."""
        fresh('discord')
        records()
        shows('a call', 'discord', False)
        for round in range(3):
            chat.send('mute', on=True)
            chat.wait('call', muted=True)
            lapse()
            time.sleep(1)
            forget()
            records()
            silent(f'back after a lapsed mute, {round + 1}')
            shows(f'back after a lapsed mute, {round + 1}', 'discord', True)
            chat.send('mute', on=False)
            heard(f'then unmuted, {round + 1}')

    def locked():
        """A page with the permission but no call that records as the screen
        locks. Hidden, WebKit holds it back until it shows again, so it starts
        at about the same time."""
        fresh('discord')
        records()
        shows('a call', 'discord', False)
        behind = unseen = 0
        for wait in (0, 30, 40, 50, 55, 60, 65, 70, 75, 80, 90, 100, 120, 150, 200, 300):
            name = f'locked {wait} ms after the page was told to record'
            lapse()
            time.sleep(1)
            with sites.lock:
                sites.taps.clear()
            count, before = len(sites.heard('tapping')), len(calls())
            tell('await tap()')
            time.sleep(wait / 1000)
            chat.send('lock')
            time.sleep(1.2)
            if any(event['state'] == 'active' and not event['muted'] for event in calls()[before:]):
                # The call was there first.
                forget()
            else:
                unseen += 1
                name += ', and before the bar showed a call'
            time.sleep(1.5)
            level, samples = tapped()
            check(f'{name}: not one sample of sound', level == 0, [level, samples])
            started = len(sites.heard('tapping')) > count
            if started:
                behind += 1
                shows(name, 'discord', True)
                sound.server_mutes(name)
            chat.send('show')
            chat.send('focus')
            until('the page to record', lambda: len(sites.heard('tapping')) > count, 30)
            time.sleep(.5)
            if started:
                check(f'{name}: showing the bar does not unmute', tapped()[0] == 0, tapped())
            chat.send('mute', on=False)
            heard(f'{name}, then unmuted')
        check('some of them recorded behind the lock', behind, f'{behind} of 16, {unseen} before the bar showed a call')

    def hung_up():
        """Hanging up while muted, at the receiving end."""
        fresh('discord')
        records()
        shows('a call', 'discord', False)
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        forget()
        time.sleep(1)
        opened = sites.heard('ready').count(hosts['discord'])
        chat.send('hangup')
        chat.wait('call', state='none')
        time.sleep(2)
        level, count = tapped()
        check('hung up while muted: not one sample of sound', level == 0 and count > 10000, [level, count])
        nothing('hung up while muted: nothing records')
        until('the site to open again', lambda: sites.heard('ready').count(hosts['discord']) > opened)
        back('hung up while muted')
        shows('the next call', 'discord', False)
        heard('the next call')

    def other_ends(clear):
        """One tab's process ends while the other one records."""
        name = 'the other tab ends' if clear else 'the other tab ends, after the sound server was unclear'
        fresh('other', 'discord')
        records()
        shows(name, 'discord', False)
        chat.send('nav', key='lb')
        time.sleep(.5)
        records('other')
        time.sleep(1)
        if not clear:
            how.write_text('truncated')
            time.sleep(8)
            how.write_text('fine')
            time.sleep(4)
        world.kill(world.pages_of['other'])
        chat.wait('error', code='page-crashed')
        time.sleep(1)
        check(f'{name}: this one still records', len(sound.streams()) == 1, sound.streams())
        shows(name, 'discord', False)
        heard(name)
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        forget()
        silent(f'{name}, then Mute')
        sound.server_mutes(f'{name}, then Mute')
        chat.send('hangup')
        nothing(f'{name}, then Hang up: nothing records')

    def waits(first, second, crashes):
        """Both sites record. Only the one whose call is shown is heard, and
        that is the one that began first."""
        name = f'{second} records during a call on {first}'
        fresh('other', 'discord')
        if first == 'other':
            chat.send('nav', key='lb')
            time.sleep(.5)
        records(first)
        shows(f'{first}, before {second}', first, False)
        heard(f'{first}, before {second}', first)
        chat.send('nav', key='rb')
        time.sleep(.5)
        with sites.lock:
            sites.taps.pop(hosts[second], None)
        records(second)
        silent(f'{name}, from its first sample on', second)
        shows(name, first, False)
        heard(f'{name}: {first}', first)
        mutes(f'{name}: one of two streams is open', [False, True])
        world.shot(f'{second}-waits')
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        forget()
        silent(f'{name}, muted: {first}', first)
        silent(f'{name}, muted: {second}', second, 0)
        chat.send('mute', on=False)
        heard(f'{name}, unmuted: {first}', first)
        silent(f'{name}, unmuted: {second}', second, 1)

        # The call that is shown ends, and the player has not said that the
        # other one should be heard.
        how = f'{first} crashes' if crashes else f'{first} stops'
        if crashes:
            world.kill(world.pages_of[first])
            chat.wait('error', code='page-crashed')
        else:
            tell('untap()', first)
        shows(f'{how}, and {second} goes on', second, True)
        silent(f'{how}: {second}', second)
        mutes(f'{how}: the stream that is left is not open', [True])
        chat.send('mute', on=False)
        heard(f'{how}: {second} once unmuted', second)
        if not crashes:
            chat.send('nav', key='rb')
            time.sleep(.5)
            with sites.lock:
                sites.taps.pop(hosts[first], None)
            records(first)
            silent(f'{first} is back, and waits now', first)
            shows(f'{first} is back', second, False)
        chat.send('hangup')
        nothing(f'{how}, then Hang up: nothing records')

    def both():
        """Lock and Hang up are for every tab that was given the microphone."""
        fresh('other', 'discord')
        records()
        chat.send('nav', key='lb')
        time.sleep(.5)
        records('other')
        mutes('two tabs record', [False, True])
        chat.send('lock')
        chat.wait('call', muted=True)
        forget()
        silent('two tabs, locked')
        silent('two tabs, locked, the other one', 'other', 0)
        chat.send('hangup')
        nothing('Hang up ends both')

    def slow():
        """`pactl` takes a second for every answer, as on a very busy machine."""
        fresh('discord')
        records()
        shows('a slow pactl, before', 'discord', False)
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        mutes('a slow pactl, before: muted in the sound server', [True])
        how.write_text('slow')
        chat.send('mute', on=False)
        chat.wait('call', muted=False)
        heard('a slow pactl, then Unmute')
        chat.send('mute', on=True)
        chat.wait('call', muted=True)
        forget()
        silent('a slow pactl, then Mute')
        mutes('a slow pactl, then Mute: muted in the sound server', [True])
        opened = sites.heard('ready').count(hosts['discord'])
        chat.send('hangup')
        chat.wait('call', state='none')
        nothing('a slow pactl, then Hang up: nothing records')
        until('the site to open again', lambda: sites.heard('ready').count(hosts['discord']) > opened)
        time.sleep(5)  # Enough for the chat to ask twice.
        back('a slow pactl, then Hang up')
        shows('a slow pactl, the next call', 'discord', False)
        heard('a slow pactl, the next call')

    def nonsense(wrong):
        """A sound server that answers nonsense during a live and a muted call."""
        fresh('discord')
        records()
        shows(f'{wrong}, before', 'discord', False)
        heard(f'{wrong}, before')
        mark = len(calls())
        how.write_text(wrong)
        time.sleep(9)
        check(f'{wrong}: a live call stays', calls()[mark:] == [] and shown(), calls()[mark:])
        heard(f'{wrong}: a live call')
        chat.send('mute', on=True)
        try:
            chat.wait('call', muted=True)
        except TimeoutError:
            pass
        forget()
        silent(f'{wrong}, then Mute')
        mark = len(calls())
        time.sleep(6)
        check(f'{wrong}: a muted call stays', calls()[mark:] == [] and shown() and shown()['muted'], calls()[mark:])
        tell('untap()')
        time.sleep(5)
        forget()
        records()
        silent(f'{wrong}, muted, stopped and started')
        shows(f'{wrong}, muted, stopped and started', 'discord', True)
        chat.send('mute', on=False)
        heard(f'{wrong}, then Unmute')
        chat.send('mute', on=True)
        chat.send('hangup')
        nothing(f'{wrong}, then Hang up: nothing records')

    part('a call that starts', starts)
    part('a lapsed mute', lapses)
    part('locked', locked)
    part('hung up', hung_up)
    part('the other tab ends', other_ends, True)
    part('the other tab ends, after the sound server was unclear', other_ends, False)
    part('discord first', waits, 'discord', 'other', False)
    part('other first', waits, 'other', 'discord', False)
    part('the shown one crashes', waits, 'other', 'discord', True)
    part('two tabs', both)
    part('a slow pactl', slow)
    for wrong in ('truncated', 'malformed', 'nonsense', 'ownerless', 'without a number', 'without its mute'):
        part(wrong, nonsense, wrong)
    chat.quit()
    check('no process is left', not world.left(), world.left())


MODES = {'rules': rules, 'call': call, 'ends': ends, 'safety': safety}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('mode', choices=sorted(MODES))
    parser.add_argument('--chat', type=Path, required=True)
    parser.add_argument('--certificates', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--pretend-devices', action='store_true', help='the chat has the feature of that name')
    parser.add_argument('--forgets-mutes', action='store_true',
                        help='the sound server does not mute a stream because the one before was muted')
    parser.add_argument('--part', action='append', help='only this part of `safety`; can be given again')
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    world = World(args)
    try:
        MODES[args.mode](world)
    except (TimeoutError, RuntimeError, OSError) as error:
        world.check('the run', False, [repr(error), world.sites.said[-6:]])
        world.shot('failed')
    finally:
        world.finish()
    failed = world.checks.count(False)
    print(f'{len(world.checks) - failed} of {len(world.checks)} checks passed')
    sys.exit(bool(failed))


if __name__ == '__main__':
    main()
