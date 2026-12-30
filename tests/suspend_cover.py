"""What is on the screen while games are suspended and resumed: run by
suspend_session.py --cover, in its private session.

Everything KWin shows is recorded, through its own screencast and PipeWire. In the
recording the desktop is magenta, and no picture may show that, or nothing but black,
between two games: two frames at most.

COVER_ONLY: some of 'x11 wayland window'. COVER_PART: only 'late', 'pads', 'dark' or
'left' of what goes wrong. COVER_ROUNDS: how often for 'late'."""
import contextlib
import fcntl
import json
import mmap
import os
from pathlib import Path
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
NAME, OTHER, OTHER_NAME = 'Stand-in Game', 'LOCAL-OTHER', 'Other Game'
SLUG, OTHER_SLUG = 'local-standin', 'local-other'
ESCAPE, A_KEY = 1, 30
# How many frames in a row may show what they must not.
MOST = 2

DESKTOP = '''
import gi, sys
gi.require_version('Gtk', '4.0')
from gi.repository import Gdk, GLib, Gtk
css = Gtk.CssProvider()
css.load_from_data(b'window, entry { background: #ff00ff; color: #ff00ff; border-radius: 0; }')
Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), css, 900)
window = Gtk.Window(title='Desktop', decorated=False)
entry = Gtk.Entry(hexpand=True, vexpand=True)
entry.connect('changed', lambda e: open(sys.argv[1], 'w').write(e.get_text()))
window.set_child(entry)
window.maximize()
window.present()
GLib.MainLoop().run()
'''


FERESTRE = '''
import gi
gi.require_version('Gtk', '4.0')
from gi.repository import GLib, Gtk
GLib.set_prgname('io.github.icex.ferestre')
window = Gtk.Window(title='Ferestre', default_width=600, default_height=400)
window.present()
GLib.MainLoop().run()
'''


def paint(file, kind):
    """A made-up game's picture."""
    from PIL import Image, ImageDraw, ImageFilter
    import random
    luck = random.Random(kind)
    sky, low, land = {'blue': ((22, 44, 104), (120, 176, 224), (10, 34, 62)),
                      'red': ((74, 16, 22), (246, 150, 60), (52, 14, 18))}[kind]
    width, height = 1280, 720
    image = Image.new('RGB', (width, height))
    draw = ImageDraw.Draw(image)
    for y in range(height):
        part = y / height
        draw.line((0, y, width, y), tuple(round(a + (b - a) * part) for a, b in zip(sky, low)))
    draw.ellipse((880, 130, 1010, 260), fill=(255, 246, 214))
    image = image.filter(ImageFilter.GaussianBlur(3))
    draw = ImageDraw.Draw(image)
    for layer in range(4):
        base = 330 + layer * 85
        colour = tuple(round(a + (b - a) * (3 - layer) / 6) for a, b in zip(land, low))
        points, x = [(0, height)], 0
        while x < width + 90:
            points.append((x, base + luck.randint(-70, 40)))
            x += luck.randint(50, 130)
        draw.polygon(points + [(width, height)], fill=colour)
    draw.rounded_rectangle((40, 40, 330, 58), 9, fill=(20, 20, 24))
    draw.rounded_rectangle((42, 42, 250, 56), 7, fill=(214, 60, 58) if kind == 'blue' else (90, 200, 120))
    draw.rounded_rectangle((1080, 610, 1240, 680), 10, outline=(240, 240, 240), width=3)
    image.save(file)


class Pad:
    """A controller for the picture, in place of SDL's: see overlay/fake_sdl.c."""

    def __init__(self, session):
        folder, file = session.root / 'sdl', session.root / 'pad'
        folder.mkdir()
        subprocess.run(['gcc', '-shared', '-fPIC', '-o', folder / 'libSDL2-2.0.so.0',
                        ROOT / 'tests/overlay/fake_sdl.c'], check=True)
        file.write_bytes(struct.pack('=32B8hiiI', *[0] * 40, 1, 1, 0))
        with open(file, 'r+b') as opened:
            self.memory = mmap.mmap(opened.fileno(), 0)
        self.env = f'LD_LIBRARY_PATH={folder} FERESTRE_TEST_PAD={file}'

    def looks(self):
        return struct.unpack_from('=I', self.memory, 56)[0]

    def b(self):
        # It has to be seen up first.
        before, until = self.looks(), time.monotonic() + 5
        while self.looks() < before + 3 and time.monotonic() < until:
            time.sleep(.02)
        self.memory[1] = 1
        time.sleep(.3)
        self.memory[1] = 0


class Recorder:
    """What KWin shows on its screen, frame by frame, as small pictures with times."""
    SIZE = (320, 180)

    def __init__(self, session, folder):
        sys.path.insert(0, str(Path(__file__).parent / 'overlay'))
        import gi
        gi.require_version('Gst', '1.0')
        from gi.repository import Gst
        from wayland_input import Wayland, text, word
        self.folder, self.frames, self.full = folder, [], []
        # They take much memory, so only between `begin` and `end`.
        self.is_on = False
        self.lock = threading.Lock()
        os.environ.update(XDG_RUNTIME_DIR=str(session.run_dir), PIPEWIRE_RUNTIME_DIR=str(session.run_dir))
        wayland = self.wayland = Wayland(str(session.run_dir / session.env['WAYLAND_DISPLAY']))
        output = wayland.bind('wl_output', 1)
        real = None
        while real is None:
            target, size = struct.unpack('=II', wayland.receive(8))
            body = wayland.receive((size >> 16) - 8)
            if target == output and size & 0xffff == 1:
                real = struct.unpack_from('=II', body, 4)
        cast = wayland.bind('zkde_screencast_unstable_v1', 1)
        stream = wayland.new()
        wayland.send(cast, 0, word(stream) + word(output) + word(1))
        node = None
        while node is None:
            target, size = struct.unpack('=II', wayland.receive(8))
            body = wayland.receive((size >> 16) - 8)
            if target == stream:
                assert size & 0xffff == 1, ('no recording', size & 0xffff, body)
                node = struct.unpack('=I', body)[0]
            assert target != 1 or size & 0xffff, body
        # Only the plugins that are needed: to look through all of them takes a minute.
        plugins = session.root / 'gst'
        plugins.mkdir()
        for name in ('pipewire', 'videoconvertscale', 'coreelements', 'app'):
            for folder_ in ('/usr/lib/gstreamer-1.0', '/usr/lib/x86_64-linux-gnu/gstreamer-1.0'):
                if (file := Path(folder_) / f'libgst{name}.so').exists():
                    (plugins / file.name).symlink_to(file)
        os.environ.update(GST_PLUGIN_SYSTEM_PATH=str(plugins), GST_REGISTRY=str(plugins / 'registry'))
        Gst.init(None)
        width, height = self.SIZE
        self.gst = Gst
        self.pipe = Gst.parse_launch(
            f'pipewiresrc path={node} do-timestamp=true always-copy=true '
            # Or KWin makes its screen as small as the pictures.
            f'! video/x-raw,width={real[0]},height={real[1]} ! videoconvert ! tee name=t '
            f't. ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=0 ! videoscale ! video/x-raw,format=RGB,width={width},height={height} '
            '! appsink name=small emit-signals=true sync=false max-buffers=0 '
            't. ! queue max-size-buffers=0 max-size-bytes=0 max-size-time=0 ! video/x-raw,format=RGB '
            '! appsink name=full emit-signals=true sync=false max-buffers=0')
        for name, frames in (('small', self.frames), ('full', self.full)):
            self.pipe.get_by_name(name).connect('new-sample', self.take, frames)
        self.pipe.set_state(Gst.State.PLAYING)

    def take(self, sink, frames):
        sample = sink.emit('pull-sample')
        buffer, caps = sample.get_buffer(), sample.get_caps().get_structure(0)
        size = caps.get_value('width'), caps.get_value('height')
        if buffer.get_flags() & self.gst.BufferFlags.CORRUPTED:
            # KWin had nothing to put in it: it shows what it held some frames ago.
            return self.gst.FlowReturn.OK
        with self.lock:
            if not self.is_on:
                return self.gst.FlowReturn.OK
            frames.append((time.monotonic(), size, buffer.extract_dup(0, buffer.get_size())))
        return self.gst.FlowReturn.OK

    def begin(self):
        with self.lock:
            self.frames.clear()
            self.full.clear()
            self.is_on = True

    def end(self, name):
        """Stop, and return what was seen since `begin`: a letter and a time for each
        frame. The pictures go to the folder."""
        time.sleep(.6)
        with self.lock:
            frames, full, self.is_on = list(self.frames), list(self.full), False
            self.frames.clear()
            self.full.clear()
        seen = [(kind(size, data), at) for at, size, data in frames]
        if self.folder:
            keep(self.folder / name, full)
            began = frames[0][0] if frames else 0
            lines = [f'{at - began:.3f} {what}' for what, at in seen]
            (self.folder / name / 'frames.txt').write_text('\n'.join(lines) + '\n')
        return seen

    def close(self):
        self.pipe.set_state(self.gst.State.NULL)


def kind(size, data):
    """D: some of the desktop. K: nothing but black. A, B: one of the games, or its
    picture. ?: something else."""
    import numpy
    width, height = size
    row = len(data) // height
    image = numpy.frombuffer(data, numpy.uint8).reshape(height, row)[:, :width * 3].reshape(height, width, 3)
    image = image.astype(int)
    red, green, blue = image[..., 0], image[..., 1], image[..., 2]
    # A wash of it counts too.
    if ((red - green > 60) & (blue - green > 60)).mean() > .02:
        return 'D'
    if (image.max(axis=2) < 14).mean() > .97:
        return 'K'
    warm = (red - blue).mean()
    return 'A' if warm < -2 else 'B' if warm > 2 else '?'


def keep(folder, frames):
    """The frames as pictures: each that is new, and how long it lasts, for ffmpeg."""
    from PIL import Image
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    lines = []
    for number, (at, (width, height), data) in enumerate(frames):
        name = f'{number:04}.jpg'
        image = Image.frombuffer('RGB', (width, height), data, 'raw', 'RGB', len(data) // height, 1)
        image.save(folder / name, quality=88)
        following = frames[number + 1][0] if number + 1 < len(frames) else at + 1
        lines += [f"file '{name}'", f'duration {following - at:.3f}']
    (folder / 'list.txt').write_text('\n'.join(lines) + '\n')


def order(seen):
    """What was seen, one after the other: 'DAB'. Without what is neither."""
    letters = [what for what, _ in seen if what != '?']
    return ''.join(what for n, what in enumerate(letters) if not n or letters[n - 1] != what)


def lasts(seen, *what):
    """The longest time any of this was on the screen in one go, in frames and in seconds. KWin sends a frame only
    when something changes, so neither says it alone."""
    most, count, since = (0, 0), 0, None
    for letter, at in seen + [('', seen[-1][1])]:
        if letter in what:
            since = at if since is None else since
            count += 1
        elif since is not None:
            most, count, since = max(most, (count, round(at - since, 3))), 0, None
    return most


def is_steady(seen):
    """Neither the desktop nor black, but for two frames."""
    count, seconds = lasts(seen, 'D', 'K')
    return count <= MOST and seconds <= .1


def since(seen, what):
    """From where this is there for the first time."""
    first = next((n for n, (letter, _) in enumerate(seen) if letter == what), None)
    return [] if first is None else seen[first:]


def run(check, session, binaries, Launch, folder):
    import suspend_session
    wait = suspend_session.wait
    x11 = json.loads(wait(lambda: (session.root / 'x11').exists() and (session.root / 'x11').read_text(), 'Xwayland'))
    # It is drawn without a graphics card here, by a computer that may have much else to do.
    session.env.update(x11, FERESTRE_COVER_PATIENCE_MS='8000')
    # The cover gets only what it needs of the environment.
    pad = Pad(session)
    suspend_session.script(session.root / 'bin/overlay', f"""#!/bin/sh
export {pad.env} LIBGL_ALWAYS_SOFTWARE=1 GSK_RENDERER={os.environ.get('COVER_RENDERER', 'cairo')} GTK_A11Y=none
exec {binaries}/ferestre-overlay "$@"
""")
    typed = session.root / 'typed'
    session.start('desktop-window', [sys.executable, '-c', DESKTOP, str(typed)], env={'GDK_BACKEND': 'wayland'})
    wait(lambda: session.active() == 'Desktop', 'the desktop')
    recorder = Recorder(session, folder)
    from wayland_input import KWinInput
    keys = KWinInput(str(session.run_dir / 'suspend-test'))

    class Game:
        def __init__(self, launch, slug, product, name, folder):
            self.launch, self.slug, self.product, self.name = launch, slug, product, name
            self.folder = session.root / 'games' / folder
            self.process = None

        def start(self):
            for old in ('pid', 'beat'):
                (self.folder / 'out' / old).unlink(missing_ok=True)
            log = open(session.root / 'run.log', 'ab')
            self.process = subprocess.Popen([self.launch.cli, 'run', self.product], env=session.env,
                                            stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
            wait(lambda: session.active() == self.name, f'{self.name} in front')
            wait(lambda: any(r['product-id'] == self.product and r['cgroup'] for r in records()), 'its record')
            time.sleep(1)
            return self

        def do(self, what):
            return subprocess.Popen([self.launch.cli, what, self.slug], env=session.env, stdin=subprocess.DEVNULL,
                                    stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)

        def end(self):
            launch.ferestre('end', '--without-saving', self.slug)
            self.process.wait(20)

    def records():
        return [json.loads(file.read_text()) for file in state.glob('game-scopes/*.json')]

    chosen = session.root / 'chosen-for-pictures'
    chosen.mkdir()

    def pictures():
        """Wherever one may be."""
        return [file for folder in (state / 'game-scopes', session.run_dir, chosen) for file in folder.glob('*.picture*')]

    def cover():
        done = subprocess.run(['pgrep', '-f', 'ferestre-overlay --cover'], stdout=subprocess.PIPE, text=True)
        return [int(pid) for pid in done.stdout.split()]

    def cover_windows():
        """Whether the picture is on the screen, as KWin has it."""
        return session.kwin(f'const own = {json.dumps(cover())}; '
                            'tell(Array.from(workspace.stackingOrder).filter(w => own.includes(w.pid)).length)')

    def done(process, code=0):
        error = process.communicate(timeout=60)[1]
        assert process.returncode == code, error
        return error

    def warm():
        """What the bar and Ferestre's window do: a connection that waits, so that its process is there."""
        goes()
        ours, theirs = socket.socketpair()
        with open(session.root / 'cover.log', 'ab') as log:
            process = subprocess.Popen([session.env['FERESTRE_OVERLAY'], '--cover'], stdin=theirs, stdout=log,
                                       stderr=log, env=session.env)
        theirs.close()
        wait((session.run_dir / 'ferestre/cover.sock').exists, 'its socket')
        time.sleep(.7)
        return ours, process

    def rest(warmed):
        """Its window goes, and so does the process once nobody is connected."""
        warmed[0].close()
        warmed[1].wait(20)

    def goes():
        wait(lambda: not cover(), 'the picture goes')

    def held(process, seconds):
        """A suspend takes this much longer, once the game is hidden."""
        text = ''
        while 'Moving its memory' not in text:
            line = process.stderr.readline()
            assert line, text
            text += line
        process.send_signal(signal.SIGSTOP)
        time.sleep(seconds)
        process.send_signal(signal.SIGCONT)

    @contextlib.contextmanager
    def locked():
        """No resume goes on meanwhile."""
        with open(state / 'game-scopes/lock') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield

    def tap(code):
        keys.key(code, True)
        keys.key(code, False)

    def ask(what):
        """As Ferestre's window asks."""
        stream = socket.socket(socket.AF_UNIX)
        stream.connect(str(session.run_dir / 'ferestre/cover.sock'))
        stream.sendall(json.dumps(what).encode() + b'\n')
        return stream

    def games(backend):
        launch = Launch(session, binaries, backend)
        session.env['FERESTRE_OVERLAY'] = str(session.root / 'bin/overlay')
        launch.describe('other', OTHER, OTHER_NAME, OTHER_SLUG)
        for name, colour in (('standin', 'blue'), ('other', 'red')):
            paint(session.root / f'{colour}.png', colour)
            (session.root / 'games' / name / 'paints').write_text(str(session.root / f'{colour}.png'))
        return launch

    def through_the_window():
        """The bar asks Ferestre's window for the next game. That comes to the front too, behind the picture."""
        launch = games('wayland')
        change = launch.home / '.local/state/ferestre/next-game'
        a = Game(launch, SLUG, 'LOCAL-STANDIN', NAME, 'standin')
        b = Game(launch, OTHER_SLUG, OTHER, OTHER_NAME, 'other')
        # It is the desktop too. The stand-in reads this file as well, and has nothing that this names.
        style = launch.home / '.config/gtk-4.0/gtk.css'
        style.parent.mkdir(parents=True, exist_ok=True)
        style.write_text('toolbarview, toolbarview * { background: #ff00ff; color: #ff00ff; }')
        env = {**session.env, 'GDK_BACKEND': 'wayland', 'FERESTRE_APPLICATION_ID': 'io.github.icex.ferestre.SuspendTest'}
        log = open(session.root / 'window.log', 'ab')

        def play(product=None):
            return subprocess.Popen([str(binaries / 'ferestre-gui')] + (['--play', product] if product else []), env=env,
                                    stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        window = play()
        wait(lambda: session.active() not in ('Desktop', '', None), "Ferestre's window", limit=60)
        title = session.active()
        time.sleep(3)
        a.start()
        warmed = warm()

        def goes_to(one, product, name, what):
            recorder.begin()
            change.touch()
            process = one.do('suspend')
            held(process, 1)
            done(process)
            play(product)
            wait(lambda: session.active() == name, f'{name} in front', limit=60)
            time.sleep(2)
            seen = since(recorder.end(f'window-{what}'), 'A' if one is a else 'B')
            check(f"(window) {what}: neither the desktop nor Ferestre's window between them",
                  order(seen) == ('AB' if one is a else 'BA') and is_steady(seen), (order(seen), lasts(seen, 'D', 'K')))
        goes_to(a, OTHER, OTHER_NAME, 'to-a-new-game')
        wait(lambda: any(r['product-id'] == OTHER and r['cgroup'] for r in records()), 'its record')
        time.sleep(2)
        goes_to(b, 'LOCAL-STANDIN', NAME, 'back-to-the-first')

        recorder.begin()
        done(a.do('suspend'))
        seen = recorder.end('window-suspend')
        check("(window) after a suspend Ferestre's window is there", order(seen) == 'AD' and session.active() == title,
              (order(seen), session.active(), title))
        recorder.begin()
        play('LOCAL-STANDIN')
        wait(lambda: session.active() == NAME, 'the game', limit=60)
        time.sleep(2)
        seen = since(recorder.end('window-resume'), 'A')
        check('(window) its Resume brings the game back behind its picture', order(seen) == 'A' and is_steady(seen),
              (order(seen), lasts(seen, 'D', 'K')))
        # It has a connection too.
        window.kill()
        window.wait()
        rest(warmed)

    def typed_in(game):
        file = game.folder / 'out/typed'
        text = file.read_text() if file.exists() else ''
        file.unlink(missing_ok=True)
        return text

    def until_gone(limit=15.0):
        began = time.monotonic()
        wait(lambda: not cover_windows(), 'the picture goes', limit)
        return round(time.monotonic() - began, 2)

    def is_suspended(game):
        found = next((r for r in records() if r['product-id'] == game.product), None)
        return bool(found and found['suspended-at'] and not found['moving'])

    def comes_late(backend, a):
        """The suspend waits no longer, and goes on just as the picture comes."""
        rounds, before, wrong = int(os.environ.get('COVER_ROUNDS', 3)), session.env['FERESTRE_COVER_PATIENCE_MS'], []
        warmed, takes = warm(), []
        record = next(r for r in records() if r['product-id'] == a.product)
        for _ in range(4):
            began = time.monotonic()
            stream = ask({'Leaves': [{'id': record['id'], 'product_id': a.product, 'name': NAME}, None]})
            said = stream.makefile().readline()
            assert 'true' in said, said
            takes.append((time.monotonic() - began) * 1000)
            stream.close()
            until_gone()
        usual = sorted(takes)[1]
        # Its window is on its way for the last part of that.
        for patience in [round(usual * part) for part in (.5, .6, .7, .8, .9, 1)]:
            session.env['FERESTRE_COVER_PATIENCE_MS'] = str(patience)
            for _ in range(rounds):
                process = a.do('suspend')
                error = process.communicate(timeout=60)[1]
                time.sleep(.8)
                if process.returncode or not is_suspended(a) or session.active() == NAME:
                    wrong.append((patience, process.returncode, session.active(), error[-200:]))
                if is_suspended(a):
                    done(a.do('resume'))
                until_gone()
                wait(lambda: session.active() == NAME, 'the game again')
        session.env['FERESTRE_COVER_PATIENCE_MS'] = before
        rest(warmed)
        check(f'({backend}) a picture that is too late does not bring the game back, {6 * rounds} times', not wrong,
              (round(usual), wrong))

    def reads_pads(backend, a):
        """Pictures one after the other, each before the last one's controllers were looked at."""
        warmed = warm()
        done(a.do('suspend'))
        record = next(r for r in records() if r['product-id'] == a.product)
        whose = {'id': record['id'], 'product_id': record['product-id'], 'name': record['name']}
        for seconds in (.3, .3, .3, .3, 4.2):
            stream = ask({'Comes': whose})
            time.sleep(seconds)
            stream.close()
            time.sleep(.3)
        check(f'({backend}) the controllers are read by one thread, however quickly the pictures change',
              warmed[1].poll() is None, warmed[1].poll())
        done(a.do('resume'))
        until_gone()
        rest(warmed)

    def in_the_dark(backend, a, b):
        """Games that draw nothing but black, which run behind their picture."""
        from PIL import Image
        Image.new('RGB', (1280, 720)).save(session.root / 'black.png')
        (b.folder / 'paints').write_text(str(session.root / 'black.png'))
        ferestre = session.start('ferestre-window', [sys.executable, '-c', FERESTRE], env={'GDK_BACKEND': 'wayland'})
        wait(lambda: session.active() == 'Ferestre', "a stand-in for Ferestre's window")
        session.kwin('const w = game(); workspace.activeWindow = w; tell(1)')
        change = state / 'next-game'
        warmed = warm()
        change.touch()
        done(a.do('suspend'))
        starts = ask({'Starts': {'id': None, 'product_id': OTHER, 'name': OTHER_NAME}})
        change.unlink()
        typed_in(b)
        b.start()
        time.sleep(1.5)
        there = cover_windows()
        tap(ESCAPE)
        time.sleep(.3)
        # As the docs say: it has the keyboard, and B is what takes the picture away.
        keys_, still = typed_in(b), cover_windows()
        calls = subprocess.Popen(['dbus-monitor', '--session', "interface='org.kde.KWin.ScreenShot2'"], env=session.env,
                                 stdout=subprocess.PIPE, text=True)
        pad.b()
        until_gone(3)
        time.sleep(1)
        check(f'({backend}) B hides the picture of a new game, which stays in front', there and still
              and session.active() == OTHER_NAME and keys_ == 'Escape ', (there, still, session.active(), keys_))
        calls.kill()
        calls.communicate()
        calls = subprocess.Popen(['dbus-monitor', '--session', "interface='org.kde.KWin.ScreenShot2'"], env=session.env,
                                 stdout=subprocess.PIPE, text=True)
        time.sleep(3)
        calls.terminate()
        count = calls.communicate()[0].count('CaptureWindow')
        check(f'({backend}) and nobody looks at the game any more', count == 0, count)
        starts.close()

        done(b.do('suspend'))
        until_gone()
        with locked():
            process = b.do('resume')
            time.sleep(1)
            there = cover_windows()
        done(process)
        seconds = until_gone()
        check(f'({backend}) a dark game that goes on is not hidden for long', there and seconds < 4
              and session.active() == OTHER_NAME, (there, seconds, session.active()))

        # The mouse is the picture's in any case.
        done(b.do('suspend'))
        until_gone()
        with locked():
            process = b.do('resume')
            time.sleep(4)
            there = cover_windows()
            keys.absolute(600, 300, (1280, 720))
            keys.button(True)
            keys.button(False)
            wait(lambda: not cover_windows(), 'a click takes it away', limit=3)
        done(process)
        wait(lambda: session.active() == OTHER_NAME, 'the game after the click')
        check(f'({backend}) a click hides the picture too, and the game comes back', there, there)
        b.end()
        ferestre.kill()
        ferestre.wait()
        rest(warmed)
        done(a.do('resume'))
        wait(lambda: session.active() == NAME, 'the first game')

    def left_behind(backend, a):
        """What writes the picture down dies meanwhile, or is late, or whoever suspends dies."""
        scopes = state / 'game-scopes'

        def as_it_writes(pid, sign):
            hit = []

            def watch():
                until = time.monotonic() + 20
                while not hit and time.monotonic() < until:
                    if list(scopes.glob('*.picture-new')):
                        os.kill(pid, sign)
                        hit.append(True)
            thread = threading.Thread(target=watch)
            thread.start()
            done(a.do('suspend'))
            thread.join()
            return bool(hit)
        hit = as_it_writes(warm()[1].pid, signal.SIGKILL)
        done(a.do('resume'))
        check(f'({backend}) half a picture does not stay', not pictures(), (hit, pictures()))
        goes()
        warmed = warm()
        hit = as_it_writes(warmed[1].pid, signal.SIGSTOP)
        done(a.do('resume'))
        os.kill(warmed[1].pid, signal.SIGCONT)
        rest(warmed)
        check(f'({backend}) nor one that is written once the game goes on', not pictures(), (hit, pictures()))
        wrong = []
        for number in range(8):
            warmed = warm()
            process = a.do('suspend')
            wait(lambda: pictures() or process.poll() is not None, 'the picture')
            time.sleep(number * .03)
            process.kill()
            process.wait()
            rest(warmed)
            if not is_suspended(a) and launch.runs() and pictures():
                wrong.append((number, pictures()))
            subprocess.run([launch.cli, 'resume', a.slug], env=session.env, capture_output=True)
            # Killed between two steps, it may have left the game running without the focus. The player clicks it then.
            session.kwin('const w = game(); workspace.activeWindow = w; tell(1)')
            wait(lambda: session.active() == NAME, 'the game again')
            goes()
        check(f'({backend}) nor one whose suspend was killed', not wrong and not pictures(), (wrong, pictures()))

    def goes_wrong(backend, a, b):
        paints = (a.folder / 'paints').exists()
        if not paints:
            (a.folder / 'paints').write_text(str(session.root / 'blue.png'))
            a.start()
        parts = {'late': lambda: comes_late(backend, a), 'pads': lambda: reads_pads(backend, a),
                 'dark': lambda: in_the_dark(backend, a, b), 'left': lambda: left_behind(backend, a)}
        for name, part in parts.items():
            if os.environ.get('COVER_PART', name) == name:
                part()
        a.end()

    only = os.environ.get('COVER_ONLY', '').split()
    state = session.root / 'home/.local/state/ferestre'
    for backend in only or ('x11', 'wayland', 'window'):
        if backend == 'window':
            through_the_window()
            continue
        launch = games(backend)
        state = launch.home / '.local/state/ferestre'
        a = Game(launch, SLUG, 'LOCAL-STANDIN', NAME, 'standin')
        b = Game(launch, OTHER_SLUG, OTHER, OTHER_NAME, 'other')
        a.start()
        if 'COVER_PART' in os.environ:
            goes_wrong(backend, a, b)
            continue

        def suspends(name, seconds=0):
            warmed = warm()
            recorder.begin()
            process = a.do('suspend')
            if seconds:
                held(process, seconds)
            error = done(process)
            seen = recorder.end(f'{backend}-{name}')
            rest(warmed)
            check(f'({backend}) {name}: the picture is there until the desktop is', order(seen) == 'AD'
                  and lasts(seen, 'A')[1] > seconds, (order(seen), lasts(seen, 'A'), error))

        def resumes(name, seconds=0):
            warmed = warm()
            recorder.begin()
            with locked():
                process = a.do('resume')
                time.sleep(seconds)
            done(process)
            time.sleep(1)
            seen = recorder.end(f'{backend}-{name}')
            rest(warmed)
            check(f'({backend}) {name}: it comes back behind its picture, never to black',
                  order(seen) in ('DA', 'A') and is_steady(since(seen, 'A')), (order(seen), lasts(seen, 'D', 'K')))
            check(f'({backend}) {name}: it has the focus, and its picture is gone',
                  session.active() == NAME and not pictures() and launch.runs(), (session.active(), pictures()))

        suspends('suspend')
        check(f'({backend}) the picture is kept, for the player alone', len(pictures()) == 1
              and pictures()[0].parent == state / 'game-scopes'
              and pictures()[0].stat().st_mode & 0o777 == 0o600, pictures())
        resumes('resume')
        # It goes where the rest of the game goes, or into memory.
        in_memory = subprocess.run(['stat', '-f', '-c', '%T', session.run_dir], capture_output=True,
                                   text=True).stdout.strip() == 'tmpfs'
        for to, folder in ((chosen, chosen), ('ram', session.run_dir if in_memory else None)):
            assert launch.ferestre('suspend-to', str(to)).returncode == 0
            what = 'chosen-folder' if to == chosen else 'memory-only'
            suspends(f'{what}-suspend')
            wait(lambda: not list(chosen.glob('*.picture-new')), 'it is written')
            check(f'({backend}) {what}: the picture goes with the game', [it.parent for it in pictures()]
                  == ([folder] if folder else []) and all(it.stat().st_mode & 0o777 == 0o600 for it in pictures()),
                  (pictures(), in_memory))
            # The place that is set now does not matter to it.
            assert launch.ferestre('suspend-to', 'disk').returncode == 0
            if folder:
                resumes(f'{what}-resume')
            else:
                done(a.do('resume'))
                until_gone()
        assert launch.ferestre('suspend-to', 'default').returncode == 0
        assert launch.ferestre('suspend-to', 'disk').returncode == 0
        suspends('long-suspend', 9)
        resumes('long-resume', 4)

        # From one to the other, and back. What asks for the next one says first that there is one.
        change = state / 'next-game'
        if backend == 'wayland':
            # With its artwork, or with its name alone.
            art = state / 'local-art' / OTHER
            art.mkdir(parents=True)
            shutil.copy(session.root / 'red.png', art / 'hero.png')
        warmed = warm()
        recorder.begin()
        change.touch()
        process = a.do('suspend')
        held(process, 1.5)
        done(process)
        time.sleep(1)
        starts = ask({'Starts': {'id': None, 'product_id': OTHER, 'name': OTHER_NAME}})
        change.unlink()
        b.start()
        time.sleep(1)
        seen = since(recorder.end(f'{backend}-switch-to-new'), 'A')
        starts.close()
        check(f'({backend}) to a game that starts, without the desktop between them',
              order(seen) == 'AB' and is_steady(seen), (order(seen), lasts(seen, 'D', 'K')))

        def switch(one, other, first):
            change.touch()
            process = one.do('suspend')
            held(process, first)
            done(process)
            process = other.do('resume')
            change.unlink()
            return process

        recorder.begin()
        done(switch(b, a, 1.5))
        time.sleep(1.5)
        seen = recorder.end(f'{backend}-switch-back')
        check(f'({backend}) back to the first, without the desktop between them',
              order(seen) == 'BA' and is_steady(seen), (order(seen), lasts(seen, 'D', 'K')))
        check(f'({backend}) which has the focus', session.active() == NAME, session.active())

        recorder.begin()
        for one, other in ((a, b), (b, a), (a, b)):
            done(switch(one, other, 0))
        time.sleep(1.5)
        seen = recorder.end(f'{backend}-quick-changes')
        check(f'({backend}) quick changes end with the last game, without the desktop between them',
              order(seen) == 'ABAB' and is_steady(seen) and session.active() == OTHER_NAME,
              (order(seen), lasts(seen, 'D', 'K'), session.active()))
        rest(warmed)

        # Without it the desktop is there in between, and the recording shows that.
        settings = launch.config / 'settings.toml'
        before = settings.read_text()
        settings.write_text(before + 'picture = false\n')
        recorder.begin()
        done(switch(b, a, 1))
        time.sleep(1)
        seen = recorder.end(f'{backend}-switched-off')
        check(f'({backend}) with the setting off there is no picture', 'D' in order(seen) and not is_steady(seen)
              and not cover() and not pictures(), (order(seen), lasts(seen, 'D', 'K'), cover()))
        done(switch(a, b, 0))
        settings.write_text(before)

        # What goes wrong.
        warmed = warm()
        recorder.begin()
        with locked():
            process = a.do('resume')
            time.sleep(1.5)
            group = next(r['cgroup'] for r in records() if r['product-id'] == 'LOCAL-STANDIN')
            Path(group, 'cgroup.kill').write_text('1')
        error = process.communicate(timeout=60)[1]
        there = cover_windows()
        wait(lambda: session.active() == NAME, 'the game again')
        seconds = until_gone()
        seen = recorder.end(f'{backend}-game-is-gone')
        check(f'({backend}) a game that cannot come back keeps its picture until it is started again',
              process.returncode == 0 and 'was started again' in error and order(seen) == 'BA' and is_steady(seen),
              (order(seen), lasts(seen, 'D', 'K'), there, seconds, error))
        check(f'({backend}) and leaves none', not pictures() and session.active() == NAME, pictures())
        rest(warmed)

        # It cannot be started again either.
        b.end()
        wait(lambda: any(r['product-id'] == a.product and r['cgroup'] for r in records()), 'its record')
        done(a.do('suspend'))
        exe = a.folder / 'StandIn.exe'
        kept = exe.read_bytes()
        exe.unlink()
        warmed = warm()
        with locked():
            process = a.do('resume')
            wait(cover_windows, 'its picture')
            group = next(r['cgroup'] for r in records() if r['product-id'] == a.product)
            Path(group, 'cgroup.kill').write_text('1')
        error = process.communicate(timeout=60)[1]
        seconds = until_gone(5)
        check(f'({backend}) one that cannot be started again takes its picture with it', process.returncode == 1
              and session.active() == 'Desktop' and not pictures(), (seconds, session.active(), pictures(), error))
        a.process.wait(20)
        rest(warmed)
        exe.write_bytes(kept)
        a = Game(launch, SLUG, 'LOCAL-STANDIN', NAME, 'standin')
        a.start()
        warmed = warm()
        process = a.do('suspend')
        while 'Moving its memory' not in process.stderr.readline():
            pass
        process.kill()
        process.wait()
        wait(lambda: session.active() == 'Desktop', 'the desktop after a crash', limit=5)
        rest(warmed)
        check(f'({backend}) whoever suspends a game takes the picture along when it crashes', True)
        done(a.do('resume'))
        wait(lambda: session.active() == NAME, 'the game after the crash')

        warmed = warm()
        process = a.do('suspend')
        while 'Moving its memory' not in process.stderr.readline():
            pass
        process.send_signal(signal.SIGSTOP)
        # The desktop's own text stays from one round to the next.
        before = typed.read_text() if typed.exists() else ''
        typed.unlink(missing_ok=True)
        time.sleep(.5)
        tap(ESCAPE)
        tap(A_KEY)
        time.sleep(1)
        there = bool(cover_windows())
        check(f'({backend}) what is typed over the picture goes nowhere, and Escape does nothing at first',
              there and not typed.exists(), there)
        time.sleep(2)
        tap(ESCAPE)
        wait(lambda: not cover_windows(), 'Escape takes it away', limit=3)
        tap(A_KEY)
        wait(lambda: typed.exists() and typed.read_text(), 'the desktop has the keyboard', limit=5)
        check(f'({backend}) later it takes the picture away, and the desktop has the keyboard',
              typed.read_text() == before + 'a', (before, typed.read_text()))
        process.send_signal(signal.SIGCONT)
        done(process)
        rest(warmed)
        done(a.do('resume'))
        wait(lambda: session.active() == NAME, 'the game after Escape')

        warmed = warm()
        process = a.do('suspend')
        while 'Moving its memory' not in process.stderr.readline():
            pass
        process.send_signal(signal.SIGSTOP)
        os.kill(warmed[1].pid, signal.SIGKILL)
        time.sleep(.5)
        there = cover_windows()
        process.send_signal(signal.SIGCONT)
        done(process)
        check(f'({backend}) a picture that crashes is gone, and the game is suspended', not there
              and records()[0]['suspended-at'] and not records()[0]['moving'], (there, records()))
        goes()
        done(a.do('resume'))
        a.end()

        # A window among others gets none.
        (a.folder / 'paints').unlink()
        a.start()
        warmed = warm()
        process = a.do('suspend')
        while 'Moving its memory' not in process.stderr.readline():
            pass
        there = cover_windows()
        done(process)
        check(f'({backend}) a game in a window among others has no picture', not there and not pictures(),
              (there, pictures()))
        rest(warmed)
        a.end()
        goes_wrong(backend, a, b)
    recorder.close()
