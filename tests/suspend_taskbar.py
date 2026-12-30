"""The icon of a game in Plasma's taskbar: part of `tests/suspend_session.py --taskbar`.

Plasma's real panel runs in the test's session, and what it shows is read from pictures of
it: before a game, playing, suspended, resumed and after it, with windows as games have them.
The games' own pictures are plain colours, so that one can be told from another.
"""
import contextlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

from suspend_native import Native, build
from suspend_session import NAME, PRODUCT, ROOT, SLUG, Launch, wait
from suspend_window import screenshot

OTHER, OTHER_NAME, OTHER_SLUG = 'LOCAL-OTHER', 'Other Game', 'local-other'
# What Ferestre has as pictures of the two games, and what a window brings along itself.
GREEN, ORANGE, RED = (32, 160, 64), (240, 130, 20), (208, 32, 32)
COLOURS = {'green': GREEN, 'orange': ORANGE, 'red': RED}
# Plasma reads new entries a few seconds after they came.
LATER = 25


class Bar:
    """Plasma's panel, and the pictures of it."""

    def __init__(self, session, out):
        self.session, self.out, self.count = session, out, 0
        session.env.update(KDE_FULL_SESSION='true', KDE_SESSION_VERSION='6', XDG_MENU_PREFIX='plasma-')
        # The panel waits for it, and the test's bus starts no services.
        places = ('/usr/lib', '/usr/libexec', '/usr/lib64/libexec', '/usr/lib/x86_64-linux-gnu/libexec')
        session.start('activities', [shutil.which('kactivitymanagerd', path=os.pathsep.join(places))])
        # It tells Plasma of a new desktop entry.
        session.start('kded', ['kded6'])
        session.start('plasma', ['plasmashell', '--no-respawn'])
        wait(lambda: session.kwin('tell(workspace.windowList().some(w => w.dock))'), "Plasma's panel", limit=60)
        time.sleep(3)

    def shows(self):
        """The colours of games in the panel, from left to right."""
        from PIL import Image
        file = self.session.root / 'bar.png'
        screenshot(self.session, file)
        with Image.open(file) as image:
            self.image = image.crop((0, image.height - 60, 640, image.height)).convert('RGB')
        found = {}
        pixels = self.image.load()
        for x in range(self.image.width):
            for y in range(self.image.height):
                for name, colour in COLOURS.items():
                    if all(abs(a - b) < 12 for a, b in zip(pixels[x, y], colour)):
                        found.setdefault(name, []).append(x)
        # Two of the same colour are two icons if there is a gap.
        icons = [(places[0], name) for name, places in found.items() if len(places) > 200]
        return [name for _, name in sorted(icons)]

    def comes_to(self, *colours):
        """Whether it shows these, and still does a while later."""
        with contextlib.suppress(AssertionError):
            wait(lambda: self.shows() == list(colours), 'the panel', limit=LATER, step=.5)
            time.sleep(2)
        return self.shows() == list(colours)

    def keep(self, name):
        self.count += 1
        self.image.resize((self.image.width * 2, self.image.height * 2)).save(self.out / f'{self.count:02}-{name}.png')

    def call(self, code):
        """Have Plasma's own scripting change the panel."""
        done = self.session.call('gdbus', 'call', '--session', '--dest', 'org.kde.plasmashell', '--object-path',
                                 '/PlasmaShell', '--method', 'org.kde.PlasmaShell.evaluateScript', code)
        assert done.returncode == 0, done.stderr


def paint(session):
    """The pictures that Ferestre has of the two games."""
    from PIL import Image
    art = session.root / 'home/.local/state/ferestre/local-art'
    for product, name, size, colour in ((PRODUCT, 'icon.png', (128, 128), GREEN),
                                        (OTHER, 'portrait.jpg', (400, 600), ORANGE)):
        (art / product).mkdir(parents=True, exist_ok=True)
        Image.new('RGB', size, colour).save(art / product / name, quality=95)


def data(session):
    return session.root / 'home/.local/share'


def entry(session, product):
    file = data(session) / f'applications/io.github.icex.ferestre.game.{product}.desktop'
    lines = file.read_text().splitlines() if file.exists() else []
    return dict(line.split('=', 1) for line in lines if '=' in line)


def environment(pid, name):
    values = Path(f'/proc/{pid}/environ').read_text().split('\0')
    return next((value.split('=', 1)[1] for value in values if value.startswith(name + '=')), None)


def scripts(session):
    """How many scripts KWin has."""
    said = session.call('gdbus', 'introspect', '--session', '--dest', 'org.kde.KWin', '--object-path', '/Scripting')
    return said.stdout.count('node Script')


def end(launch):
    os.kill(launch.pid, signal.SIGTERM)
    launch.process.wait(30)


def through_a_suspend(check, bar, launch, what, colour):
    """It has its icon all the time."""
    check(f'{what} has its icon while it is played', bar.comes_to(colour), bar.shows())
    bar.keep(f'{what}-playing')
    done = launch.ferestre('suspend', SLUG)
    check(f'{what} is suspended', done.returncode == 0 and launch.window()['min'], done.stderr)
    check('and has it then', bar.comes_to(colour), bar.shows())
    bar.keep(f'{what}-suspended')
    done = launch.ferestre('resume', SLUG)
    check(f'{what} is resumed', done.returncode == 0 and launch.runs(), done.stderr)
    check('and has it still', bar.comes_to(colour), bar.shows())
    bar.keep(f'{what}-resumed')


def has_its_icon(check, session, binaries, bar, backend):
    launch = Launch(session, binaries, backend)
    check('there is no game in the taskbar', bar.comes_to(), bar.shows())
    bar.keep('before')
    launch.begin()
    through_a_suspend(check, bar, launch, backend, 'green')
    of = entry(session, PRODUCT)
    check('its entry is for the taskbar only', of['NoDisplay'] == 'true' and of['Name'] == NAME, of)
    end(launch)
    check('it goes with the game', bar.comes_to(), bar.shows())


def two_are_two(check, session, binaries, bar, backend):
    """Both have the same program, whose window has the same name."""
    launch = Launch(session, binaries, backend)
    launch.describe('other', OTHER, OTHER_NAME, OTHER_SLUG)
    launch.begin()
    started = session.root / 'games/other/out/pid'
    with open(session.root / 'other.log', 'wb') as out:
        other = subprocess.Popen([launch.cli, 'run', OTHER], env=session.env, stdout=out, stderr=out,
                                 start_new_session=True)
    wait(started.exists, 'the other game')
    check(f'two games with the same program have their own icons ({backend})', bar.comes_to('green', 'orange'),
          bar.shows())
    bar.keep(f'{backend}-two')
    os.kill(int(started.read_text()), signal.SIGTERM)
    other.wait(30)
    end(launch)


def keeps_what_the_window_has(check, session, binaries, bar):
    """The icon of the window is right already."""
    from PIL import Image
    theme = session.root / 'icons/hicolor'
    (theme / '128x128/apps').mkdir(parents=True)
    Image.new('RGB', (128, 128), RED).save(theme / '128x128/apps/standin-own.png')
    shutil.copy('/usr/share/icons/hicolor/index.theme', theme)
    launch = Launch(session, binaries, 'x11')
    game = ("import runpy, sys, gi\ngi.require_version('Gtk', '4.0')\n"
            "from gi.repository import GLib\nGLib.set_prgname('steam_proton')\n"
            "from gi.repository import Gdk, Gtk\nGtk.init()\n"
            f"Gtk.IconTheme.get_for_display(Gdk.Display.get_default()).add_search_path({str(theme.parent)!r})\n"
            "Gtk.Window.set_default_icon_name('standin-own')\n"
            f"sys.argv = ['x', '--game', {str(launch.out.parent)!r}, {NAME!r}]\n"
            f"runpy.run_path({str(ROOT / 'tests/suspend_session.py')!r}, run_name='__main__')\n")
    (session.root / 'own.py').write_text(game)
    proton = session.root / 'runtime/proton'
    proton.write_text(proton.read_text().replace(str(ROOT / 'tests/suspend_session.py'), str(session.root / 'own.py')))
    launch.begin()
    through_a_suspend(check, bar, launch, 'own-icon', 'red')
    check('and Ferestre gives it none', 'Icon' not in entry(session, PRODUCT), entry(session, PRODUCT))
    end(launch)


def is_found_in_a_sandbox(check, session, binaries, bar):
    """Which has an environment of its own, so that Plasma cannot see whose window it is."""
    launch = Native(session, binaries, build(session.root), boxed=True).begin()
    through_a_suspend(check, bar, launch, 'sandbox', 'green')
    of = entry(session, PRODUCT)
    check('its entry says which program it is', of.get('StartupWMClass') == 'native-game', of)
    launch.stop()
    of = entry(session, PRODUCT)
    check('and no longer after the game', of and 'StartupWMClass' not in of, of)


def is_not_taken_for_ferestre(check, session, binaries, bar):
    """An AppImage's folder is in the environment of all that it starts, and Plasma looks there."""
    from PIL import Image
    mount = session.root / 'mount'
    (mount / 'usr/bin').mkdir(parents=True)
    for program in binaries.glob('ferestre*'):
        if program.is_file() and os.access(program, os.X_OK):
            (mount / 'usr/bin' / program.name).symlink_to(program)
    (mount / 'usr/bin/ferestre').unlink()
    shutil.copy(binaries / 'ferestre', mount / 'usr/bin/ferestre')
    Image.new('RGB', (64, 64), RED).save(mount / 'launcher.png')
    (mount / 'launcher.desktop').write_text(
        f'[Desktop Entry]\nType=Application\nName=Launcher\nExec=true\nIcon={mount}/launcher.png\n')
    # By this Ferestre knows that it runs from an image.
    (mount / 'usr/lib/ferestre').mkdir(parents=True)
    (mount / 'usr/lib/ferestre/VERSION').write_text('0.0.0\n')
    image = session.root / 'Ferestre.AppImage'
    image.write_text('')
    launch = Launch(session, binaries)
    launch.cli = mount / 'usr/bin/ferestre'
    launch.begin(APPDIR=str(mount), APPIMAGE=str(image))
    check('a game from an AppImage has its own icon', bar.comes_to('green'), bar.shows())
    bar.keep('appimage')
    check("and not the image's folder in its environment", environment(launch.pid, 'APPDIR') is None,
          environment(launch.pid, 'APPDIR'))
    check('and is started by the AppImage if it is kept in the taskbar',
          entry(session, PRODUCT)['Exec'] == f'{image} run {PRODUCT}', entry(session, PRODUCT))
    end(launch)
    # A folder that the recipe sets is the game's own.
    recipe = launch.config / f'titles/{PRODUCT}.toml'
    recipe.write_text(recipe.read_text() + '[launch.env]\nAPPDIR = "/of-the-game"\n')
    launch.begin(APPDIR=str(mount), APPIMAGE=str(image))
    check('one that the recipe sets stays', environment(launch.pid, 'APPDIR') == '/of-the-game',
          environment(launch.pid, 'APPDIR'))
    end(launch)


def is_no_part_of_the_start(check, session, binaries, bar):
    """The game starts whatever is wrong here, and what a killed launch left is put away."""
    folder, before = data(session) / 'ferestre/taskbar', scripts(session)
    aside = folder.rename(folder.with_name('aside'))
    os.mkfifo(folder)
    launch = Launch(session, binaries).begin()
    check('a game starts where its entry cannot be written', launch.runs())
    end(launch)
    folder.unlink()
    aside.rename(folder)
    check('and leaves no script in KWin', scripts(session) == before, (before, scripts(session)))

    launch.begin()
    check('a game has its icon again', bar.comes_to('green'), bar.shows())
    launch.process.kill()
    launch.process.wait(20)
    with contextlib.suppress(ProcessLookupError):
        os.kill(launch.pid, signal.SIGKILL)
    wait(launch.gone, 'the game is gone')
    check('a killed launch leaves its script', scripts(session) > before, (before, scripts(session)))
    launch = Launch(session, binaries).begin()
    end(launch)
    check('which the next one takes away', scripts(session) == before, (before, scripts(session)))


def can_be_kept_in_the_taskbar(check, session, binaries, bar):
    url = f'applications:io.github.icex.ferestre.game.{PRODUCT}.desktop'
    bar.call("panels().forEach(p => p.widgets().forEach(w => { if (w.type === 'org.kde.plasma.icontasks') {"
             f"w.currentConfigGroup = ['General']; w.writeConfig('launchers', ['{url}']); w.reloadConfig(); }} }}))")
    check('a game that is kept in the taskbar has its icon there', bar.comes_to('green'), bar.shows())
    bar.keep('kept')
    launch = Launch(session, binaries).begin()
    check('and is not there twice as it runs', bar.comes_to('green'), bar.shows())
    bar.keep('kept-playing')
    end(launch)


def leaves_nothing(check, launch, session):
    # What the menu and the search of any desktop would show.
    code = ("import gi; gi.require_version('Gio', '2.0'); from gi.repository import Gio\n"
            "print([a.get_id() for a in Gio.AppInfo.get_all() if a.should_show() and 'ferestre.game' in a.get_id()])")
    shown = launch.session.call(sys.executable, '-c', code, env={'XDG_CURRENT_DESKTOP': 'GNOME'})
    check('no menu shows a game', shown.stdout.strip() == '[]', shown.stdout + shown.stderr)
    done = launch.ferestre('uninstall', SLUG)
    left = [str(file) for file in data(session).rglob(f'*{PRODUCT}*')]
    check('a game that is removed leaves nothing', done.returncode == 0 and not left, (done.stderr, left))
    check('and the other keeps its entry', entry(session, OTHER).get('Name') == OTHER_NAME)


def run(check, session, binaries, out, only):
    x11 = json.loads(wait(lambda: (session.root / 'x11').exists() and (session.root / 'x11').read_text(), 'Xwayland'))
    session.env.update(x11)
    paint(session)
    bar = Bar(session, out)
    tests = [(has_its_icon, 'wayland'), (has_its_icon, 'x11'), (two_are_two, 'wayland'), (two_are_two, 'x11'),
             (keeps_what_the_window_has,), (is_found_in_a_sandbox,), (is_not_taken_for_ferestre,),
             (is_no_part_of_the_start,), (can_be_kept_in_the_taskbar,)]
    for test, *more in tests:
        if not only or test.__name__ in only.split(','):
            try:
                test(check, session, binaries, bar, *more)
            except BaseException:
                bar.shows()
                bar.keep('failed')
                for product in (PRODUCT, OTHER):
                    print(product, entry(session, product))
                raise
    if not only:
        leaves_nothing(check, Launch(session, binaries), session)
