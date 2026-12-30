#!/usr/bin/env python3
"""The TEST runtime of a preview (packaging/preview/test-runtime.sh).

It is a published runtime with two drivers exchanged, for trying the in-game bar
before a release has them. It must never be mistaken for a release, by a
person or by Ferestre, and never touch the runtime it was made from by accident.
Small stand-in trees: nothing is built, downloaded or installed.
"""
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / 'packaging/preview/test-runtime.sh'
DRIVERS = ('x86_64-unix/winebus.so', 'i386-unix/winebus.so',
           'x86_64-windows/winebus.sys', 'i386-windows/winebus.sys',
           'x86_64-unix/winex11.so', 'i386-unix/winex11.so')
VDF = '''"compatibilitytools"
{
  "compat_tools"
  {
    "ferestre-proton" // Internal name of this tool
    {
      "install_path" "."
      "display_name" "ferestre"
    }
  }
}
'''


class TestRuntimeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='ferestre-preview-', dir='/var/tmp')
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.runtime = self.root / 'ferestre-runtime-11.0.20261223.1'
        self.wine = self.runtime / 'files/lib/wine'
        self.built = self.root / 'built'
        for name in DRIVERS:
            for tree, text in ((self.wine, 'released'), (self.built, 'FERESTRE_BAR_DIR')):
                (tree / name).parent.mkdir(parents=True, exist_ok=True)
                (tree / name).write_text(f'{text} {name}\n')
                (tree / name).chmod(0o555)
        (self.runtime / 'proton').write_text('#!/usr/bin/python3\n')
        (self.runtime / 'version').write_text('1798017703\n')
        (self.runtime / 'compatibilitytool.vdf').write_text(VDF)
        self.manifest = 'files/share/ferestre/capabilities.json'
        self.provides([])

    def provides(self, names):
        path = self.runtime / self.manifest
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({'schema': 1, 'capabilities': names}))

    def make(self, runtime=None):
        return subprocess.run([str(SCRIPT), str(runtime or self.runtime), str(self.built),
                               'Wine commit 0123'], capture_output=True, text=True, timeout=60)

    def test_only_the_drivers_are_exchanged_and_it_says_what_it_is(self):
        result = self.make()
        self.assertEqual(result.returncode, 0, result.stderr)
        made = Path(result.stdout.strip())
        self.assertEqual(made, self.root / 'TEST-bar-input')
        for name in DRIVERS:
            driver = made / 'files/lib/wine' / name
            self.assertEqual(driver.read_text(), f'FERESTRE_BAR_DIR {name}\n')
            self.assertEqual(driver.stat().st_mode & 0o777, 0o555)
        provided = json.loads((made / self.manifest).read_text())['capabilities']
        self.assertEqual(provided, ['input.bar-suppress'])
        self.assertEqual({str(p.relative_to(made)) for p in made.rglob('*') if p.is_file()},
                         {'proton', 'version', 'compatibilitytool.vdf', 'TEST-bar-input.txt',
                          self.manifest, *(f'files/lib/wine/{name}' for name in DRIVERS)})
        note = (made / 'TEST-bar-input.txt').read_text()
        for text in ('not a release', 'ferestre-runtime-11.0.20261223.1', 'Wine commit 0123'):
            self.assertIn(text, note)
        # Steam's list too, should somebody put it there.
        tool = (made / 'compatibilitytool.vdf').read_text()
        self.assertIn('"ferestre-TEST-bar-input" //', tool)
        self.assertIn('"display_name" "Ferestre TEST-bar-input, not a release"', tool)

    def test_its_name_has_no_number_for_ferestre_to_compare(self):
        # runtime_order and newer_installed, in ferestre-core's runtime.rs, go
        # by the digits in the folder's name and in the name after the stamp.
        made = Path(self.make().stdout.strip())
        self.assertNotRegex(made.name, r'\d')
        self.assertEqual((made / 'version').read_text(), '1798017703 TEST-bar-input\n')
        # Nor is its archive called what `ferestre install-runtime` looks for.
        preview = (REPO / 'packaging/preview/build-preview.sh').read_text()
        archives = set(re.findall(r'out/(\S+\.tar\.xz)', preview))
        self.assertEqual(archives, {'ferestre-TEST-bar-input-runtime.tar.xz'})

    def test_anything_unexpected_is_refused(self):
        # Something that is not an unpacked release, such as an installed one.
        installed = self.root / '11.0.20261223.1'
        installed.mkdir()
        self.assertIn('is not an unpacked release', self.make(installed).stderr)

        (self.root / 'TEST-bar-input').mkdir()
        self.assertIn('is there already', self.make().stderr)
        (self.root / 'TEST-bar-input').rmdir()
        self.assertTrue(self.runtime.is_dir())

    def test_a_driver_that_does_not_do_it_is_refused(self):
        for name in DRIVERS:
            (self.built / name).chmod(0o755)
            (self.built / name).write_text('another driver')
        result = self.make()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('does not hold the controller back', result.stderr)

    def test_a_released_driver_is_refused(self):
        released = DRIVERS[-1]
        (self.built / released).chmod(0o755)
        (self.built / released).write_bytes((self.wine / released).read_bytes())
        result = self.make()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f'{released} is the one', result.stderr)

    def test_nothing_the_release_could_do_may_be_gone(self):
        # Released with it, and not in the stand-in tree any more.
        self.provides(['graphics.native-wayland'])
        result = self.make()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("lacks what the release has: ['graphics.native-wayland']", result.stderr)


if __name__ == '__main__':
    unittest.main()
