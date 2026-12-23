#!/usr/bin/env python3
"""A preview's AppImage on a system with none of the optional libraries.

There is no GTK, WebKitGTK, layer-shell or PulseAudio here, so neither the
window, the client nor the in-game bar can start. The command line has to work,
and so do launches, with the bar switched on and off. Proton, Wine and the game
are the stand-ins of tests/test_bar_launch.py.

    preview_bare.py PREVIEW [--unpacked]

--unpacked runs the AppImage as where there is no FUSE. For a container of
tests/run-preview-tests.sh.
"""
import os
from pathlib import Path
import subprocess
import sys
import time
import unittest

[IMAGE] = Path(sys.argv[1]).resolve().glob('*.AppImage')
os.environ['FERESTRE_BINARY'] = str(IMAGE)
if '--unpacked' in sys.argv:
    os.environ['APPIMAGE_EXTRACT_AND_RUN'] = '1'

import test_bar_launch as stand_ins  # noqa: E402 - it reads FERESTRE_BINARY

LIBRARIES = ('libgtk-4.so', 'libadwaita-1.so', 'libgtk-3.so', 'libwebkit2gtk-4.1.so', 'layer-shell.so', 'libpulse.so')


class Bare(stand_ins.BarLaunch):
    def setUp(self):
        super().setUp()
        cache = subprocess.check_output(['/sbin/ldconfig', '-p'], text=True)
        self.assertEqual([name for name in LIBRARIES if name in cache], [], 'this system is not bare')
        # What the image brings, and not this checkout.
        del self.env['FERESTRE_OVERLAY'], self.env['XODUS_REPO_DIR']

    def test_the_command_line(self):
        for command, code in (('version', 0), ('titles', 0), ('doctor', 1)):
            done = subprocess.run([IMAGE, command], env=self.env, capture_output=True, text=True, timeout=120)
            self.assertEqual(done.returncode, code, done.stderr)
            self.assertTrue(done.stdout.strip())
            self.assertNotIn('error while loading shared libraries', done.stderr)

    def test_a_launch_with_the_bar_on(self):
        run = self.launch(program=IMAGE)
        seen = self.seen(run)
        self.until(lambda: 'the in-game bar is not there' in self.errors(), 60)
        time.sleep(3)
        self.assertTrue(self.running(seen['pid']), 'the game goes on')
        # The frame counter needs none of them. The game gets the image's.
        self.assertEqual(seen['env'].get('FERESTRE_BAR_FRAMES'), '1')
        self.assertTrue(seen['env']['XDG_DATA_DIRS'].endswith('/usr/lib/ferestre/bar-layer/share'), seen['env'])
        self.end_game()
        self.assertEqual(run.wait(60), 0, self.errors())

    def test_a_launch_with_the_bar_off(self):
        self.turn(False)
        run = self.launch(program=IMAGE)
        self.assertNotIn('FERESTRE_BAR_DIR', self.seen(run)['env'])
        self.end_game()
        self.assertEqual(run.wait(60), 0, self.errors())
        self.assertNotIn('in-game bar', self.errors())


if __name__ == '__main__':
    # Not the tests that the stand-ins come with.
    names = [name for name in vars(Bare) if name.startswith('test_')]
    done = unittest.TextTestRunner(verbosity=2).run(unittest.TestSuite(map(Bare, names)))
    sys.exit(not done.wasSuccessful())
