#!/usr/bin/env python3
"""The TEST runtime of a preview (packaging/preview/test-runtime.sh).

It is a runtime that GitHub built from the pins and nobody signed, for trying the
in-game bar before a release has it. It must never be mistaken for a release, by
a person or by Ferestre, and never be made from an installed one by accident.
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
PINS = {name: pin['commit'] for name, pin in
        json.loads((REPO / 'sources.lock.json').read_text())['components'].items()}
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
        self.runtime = self.root / f"ferestre-runtime-0.0.20261226+{PINS['proton'][:7]}"
        self.wine = self.runtime / 'files/lib/wine'
        for name in DRIVERS:
            (self.wine / name).parent.mkdir(parents=True, exist_ok=True)
            marker = 'failed to create the in-game bar thread.' if name.endswith('.sys') else 'FERESTRE_BAR_DIR'
            (self.wine / name).write_text(f'{marker} {name}\n')
        (self.runtime / 'proton').write_text('#!/usr/bin/python3\n')
        (self.runtime / 'version').write_text('1798326588\n')
        (self.runtime / 'compatibilitytool.vdf').write_text(VDF)
        self.capabilities = 'files/share/ferestre/capabilities.json'
        path = self.runtime / self.capabilities
        path.parent.mkdir(parents=True)
        path.write_text(json.dumps({'schema': 1, 'capabilities': ['input.bar-suppress']}))
        self.manifest = self.root / 'manifest.json'
        self.built(PINS['proton'])

    def built(self, proton):
        """The manifest of the run, as scripts/runtime-inputs.py writes it."""
        components = {name: {'commit': PINS[name]} for name in ('wine', 'xgameruntime', 'vkd3d-proton')}
        self.manifest.write_text(json.dumps({
            'built_proton': proton, 'run_id': 4242, 'repository': 'icex/ferestre',
            'inputs': {'components': {**components, 'proton': {'commit': proton}}}}))

    def make(self, runtime=None):
        return subprocess.run([str(SCRIPT), str(runtime or self.runtime), str(self.manifest)],
                              capture_output=True, text=True, timeout=60)

    def refused(self, why, runtime=None):
        result = self.make(runtime)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(why, result.stderr)
        self.assertTrue(self.runtime.is_dir(), 'the runtime is left as it was')

    def test_it_is_the_whole_runtime_and_says_what_it_is(self):
        files = lambda folder: {str(p.relative_to(folder)): p.read_bytes()
                                for p in folder.rglob('*') if p.is_file()}
        before = files(self.runtime)
        result = self.make()
        self.assertEqual(result.returncode, 0, result.stderr)
        made = Path(result.stdout.strip())
        self.assertEqual(made, self.root / 'TEST-bar-input')
        after = files(made)
        self.assertEqual(set(after), {*before, 'TEST-bar-input.txt'})
        self.assertEqual({name for name in before if after[name] != before[name]},
                         {'version', 'compatibilitytool.vdf', self.capabilities})
        self.assertEqual(json.loads(after[self.capabilities])['capabilities'], ['input.bar-suppress'])
        note = after['TEST-bar-input.txt'].decode()
        for text in ('not a release', self.runtime.name, 'Run 4242 of icex/ferestre',
                     *(f'{name} commit {PINS[name]}\n'
                       for name in ('proton', 'wine', 'xgameruntime', 'vkd3d-proton'))):
            self.assertIn(text, note)
        # Steam's list too, should somebody put it there.
        tool = after['compatibilitytool.vdf'].decode()
        self.assertIn('"ferestre-TEST-bar-input" //', tool)
        self.assertIn('"display_name" "Ferestre TEST-bar-input, not a release"', tool)

    def test_its_name_has_no_number_for_ferestre_to_compare(self):
        # runtime_order and newer_installed, in ferestre-core's runtime.rs, go
        # by the digits in the folder's name and in the name after the stamp.
        made = Path(self.make().stdout.strip())
        self.assertNotRegex(made.name, r'\d')
        self.assertEqual((made / 'version').read_text(), '1798326588 TEST-bar-input\n')
        # Nor is its archive called what `ferestre install-runtime` looks for.
        preview = (REPO / 'packaging/preview/build-preview.sh').read_text()
        archives = set(re.findall(r'out/(\S+\.tar\.xz)', preview))
        self.assertEqual(archives, {'ferestre-TEST-bar-input-runtime.tar.xz'})

    def test_anything_but_an_unsigned_runtime_is_refused(self):
        # A release, unpacked or installed.
        for name in ('ferestre-runtime-11.0.20261223.1', '11.0.20261223.1'):
            (self.root / name).mkdir()
            self.refused('is not an unpacked, unsigned runtime', self.root / name)

        (self.root / 'TEST-bar-input').mkdir()
        self.refused('is there already')

    def test_a_runtime_of_other_sources_is_refused(self):
        self.built('0' * 40)
        self.refused("is not this runtime's")
        other = self.root / 'ferestre-runtime-0.0.20261226+0000000'
        other.mkdir()
        self.refused('is not built from the pins', other)

    def test_a_runtime_that_does_not_do_it_is_refused(self):
        # Whatever it says about itself, for 64 and for 32 bits.
        for name in DRIVERS:
            text = (self.wine / name).read_text()
            (self.wine / name).write_text('another driver')
            self.refused('it lacks input.bar-suppress')
            (self.wine / name).write_text(text)


if __name__ == '__main__':
    unittest.main()
