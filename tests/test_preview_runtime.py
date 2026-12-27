#!/usr/bin/env python3
"""The runtime of a preview (packaging/preview): where it is from, and its name.

fetch-runtime.py takes it only from a run of our own Runtime workflow that built
these pins. Every way a run or a download can be another one is tried against
GitHub's answers for a real run (tests/fixtures/runtime-inputs/preview.json).

test-runtime.sh makes the TEST runtime of it. It is a runtime that GitHub built from the pins and nobody signed, for trying the
in-game bar before a release has it. It must never be mistaken for a release, by
a person or by Ferestre, and never be made from an installed one by accident.
Small stand-in trees: nothing is built, downloaded or installed.
"""
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

REPO = Path(__file__).resolve().parents[1]
PREVIEW = REPO / 'packaging/preview'
SCRIPT = PREVIEW / 'test-runtime.sh'
RECORDED = json.loads((REPO / 'tests/fixtures/runtime-inputs/preview.json').read_text())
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


def python(script, *args, **more):
    return subprocess.run([sys.executable, '-I', str(PREVIEW / script), *map(str, args)],
                          capture_output=True, text=True, timeout=60, **more)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def zipped(files):
    data = io.BytesIO()
    with zipfile.ZipFile(data, 'w') as z:
        for name, content in files.items():
            z.writestr(name, content)
    return data.getvalue()


# Answers with the files of $GH_ANSWERS, and only what fetch-runtime.py may ask.
GH = """#!/bin/sh
[ -e "$GH_ANSWERS" ] || { echo 'To get started, please run:  gh auth login' >&2; exit 4; }
[ "$1 $2 $3" = 'api --hostname github.com' ] || exit 1
echo "$4" >>"$GH_ANSWERS/asked"
case "$4" in
repos/icex/ferestre/actions/runs/52020253355) cat "$GH_ANSWERS/run" ;;
repos/icex/ferestre/actions/runs/52020253355/artifacts\\?per_page=100) cat "$GH_ANSWERS/artifacts" ;;
repos/icex/ferestre/actions/artifacts/*/zip) id=${4%/zip}; cat "$GH_ANSWERS/${id##*/}" ;;
*) echo 'gh: Not Found (HTTP 404)' >&2; exit 1 ;;
esac
"""


class FetchTests(unittest.TestCase):
    """The recorded run, with small stand-ins for its two downloads."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='ferestre-preview-', dir='/var/tmp')
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.answers = self.root / 'answers'
        self.sources = self.root / 'sources'
        for folder in (self.answers, self.sources / 'scripts', self.root / 'bin'):
            folder.mkdir(parents=True)
        for name in ('sources.lock.json', 'scripts/build-runtime.sh'):
            shutil.copy(REPO / name, self.sources / name)
        (self.root / 'bin/gh').write_text(GH)
        (self.root / 'bin/gh').chmod(0o755)

        self.run_, artifacts = copy.deepcopy(RECORDED['run']), copy.deepcopy(RECORDED['artifacts'])
        self.package = next(a for a in artifacts if a['name'].startswith('ferestre-runtime-'))
        self.dist = next(a for a in artifacts if a['name'].startswith('runtime-dist-'))
        # Whatever is pinned today.
        self.package['name'] = f"ferestre-runtime-0.0.20261226+{PINS['proton'][:7]}"
        self.archive = self.package['name'] + '.tar.xz'
        lines = subprocess.run([sys.executable, str(REPO / 'scripts/runtime-inputs.py'), 'digest', '--json'],
                               capture_output=True, text=True, check=True).stdout.strip()
        inputs, digest = lines.rsplit('\n', 1)
        self.manifest = {
            'schema': 'ferestre-runtime-dist/1', 'digest': digest, 'inputs': json.loads(inputs),
            'head_sha': self.run_['head_sha'], 'ref': 'refs/heads/' + self.run_['head_branch'],
            'event': self.run_['event'], 'run_id': self.run_['id'], 'repository': 'icex/ferestre',
            'built_proton': PINS['proton'], 'dist_sha256': sha256(b'a dist')}
        self.package_files = {self.archive: b'a runtime',
                              'SHA256SUMS': f"{sha256(b'a runtime')}  ./{self.archive}\n"}
        self.tries = 0

    def upload(self):
        """What GitHub has, with the right digests."""
        for art, files in ((self.package, self.package_files),
                           (self.dist, {'dist.tar.zst': b'a dist', 'manifest.json': json.dumps(self.manifest)})):
            data = zipped(files)
            (self.answers / str(art['id'])).write_bytes(data)
            art['digest'] = 'sha256:' + sha256(data)

    def fetch(self, run=RECORDED['run']['id'], downloads=None):
        """A run of its own, with new downloads unless they are named."""
        self.tries += 1
        self.into = self.root / f'into{self.tries}'
        (self.answers / 'run').write_text(json.dumps(self.run_))
        (self.answers / 'artifacts').write_text(json.dumps({'artifacts': [self.package, self.dist]}))
        env = {**os.environ, 'PATH': f"{self.root / 'bin'}:{os.environ['PATH']}", 'GH_ANSWERS': str(self.answers)}
        return python('fetch-runtime.py', 'fetch', '--run', run, '--sources', self.sources, '--downloads',
                      downloads or self.root / f'downloads{self.tries}', '--into', self.into, env=env)

    def refused(self, why, **options):
        result = self.fetch(**options)
        self.assertNotEqual(result.returncode, 0, why)
        self.assertIn(why, result.stderr)
        self.assertNotIn('Traceback', result.stderr)
        self.assertFalse((self.into / 'SHA256SUMS').exists())

    def test_the_run_that_built_these_sources_is_taken(self):
        self.upload()
        result = self.fetch(downloads=self.root / 'kept')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.into / self.archive).read_bytes(), b'a runtime')
        self.assertEqual(json.loads((self.into / 'manifest.json').read_text()), self.manifest)
        subprocess.run(['sha256sum', '--quiet', '-c', 'SHA256SUMS'], cwd=self.into, check=True)

        # Again: what is there is checked and not downloaded again.
        (self.answers / 'asked').unlink()
        self.assertEqual(self.fetch(downloads=self.root / 'kept').returncode, 0)
        self.assertNotIn('/zip', (self.answers / 'asked').read_text())
        with open(self.root / f"kept/{self.package['id']}.zip", 'ab') as f:
            f.write(b'x')
        self.refused('GitHub recorded sha256:', downloads=self.root / 'kept')

        # On main the dist is named after the inputs.
        self.run_.update(event='push', head_branch='main')
        self.manifest.update(event='push', ref='refs/heads/main')
        self.dist['name'] = 'runtime-dist-' + self.manifest['digest']
        self.upload()
        self.assertEqual(self.fetch().returncode, 0)

    def test_another_run_is_refused(self):
        self.upload()
        good = self.run_
        for why, change in {
                'GitHub answered with run 7': {'id': 7},
                'its repository is someone/ferestre': {'repository': {'full_name': 'someone/ferestre'}},
                'its head_repository is someone/ferestre': {'head_repository': {'full_name': 'someone/ferestre'}},
                'its head_repository is None': {'head_repository': None},
                'its head repository is a fork': {'head_repository': {'full_name': 'icex/ferestre', 'fork': True}},
                'it is of .github/workflows/rust.yml': {'path': '.github/workflows/rust.yml'},
                'it is a pull_request run': {'event': 'pull_request'},
                'it did not succeed: completed, failure': {'conclusion': 'failure'},
                'it did not succeed: in_progress, None': {'status': 'in_progress', 'conclusion': None},
                'is of another run': {'head_sha': '1' * 40}}.items():
            self.run_ = {**good, **change}
            self.refused(why)
        self.run_ = good
        self.refused('GitHub did not answer for runs/7: gh: Not Found', run=7)

    def test_a_download_that_github_does_not_vouch_for_is_refused(self):
        for name in ('package', 'dist'):
            for why, change in {'GitHub recorded sha256:000': {'digest': 'sha256:' + '0' * 64},
                                'GitHub recorded no SHA-256': {'digest': None},
                                'it has expired': {'expired': True},
                                'is of another run': {'workflow_run': {'id': 7}},
                                'it has 0 artefacts': {'name': 'something-else'}}.items():
                self.upload()
                good = getattr(self, name)
                setattr(self, name, {**good, **change})
                self.refused(why)
                setattr(self, name, good)
        # A release has its tag's version.
        self.package['name'] = 'ferestre-runtime-11.0.20261223.1'
        self.refused('it has 0 artefacts that are an unsigned runtime')

    def test_a_runtime_of_other_sources_is_refused(self):
        lock, script = self.sources / 'sources.lock.json', self.sources / 'scripts/build-runtime.sh'
        self.upload()
        for path, old, new in ((lock, PINS['wine'], '0' * 40), (script, 'make', 'make -k')):
            good = path.read_text()
            self.assertIn(old, good)
            path.write_text(good.replace(old, new))
            self.refused('is not right for these sources')
            path.write_text(good)

        good = self.manifest
        for change in ({'built_proton': '0' * 40}, {'run_id': 7}, {'head_sha': '0' * 40},
                       {'ref': 'refs/heads/other'}, {'dist_sha256': '0' * 64}):
            self.manifest = {**good, **change}
            self.upload()
            self.refused('is not right for these sources')
        self.manifest = good
        self.package['name'] = 'ferestre-runtime-0.0.20261226+0000000'
        self.upload()
        self.refused('is not of Proton')

    def test_other_files_in_the_downloads_are_refused(self):
        self.package_files['SHA256SUMS'] = f"{'0' * 64}  ./{self.archive}\n"
        self.upload()
        self.refused('is not what its SHA256SUMS says')
        self.package_files['../more'] = b''
        self.upload()
        self.refused('has ferestre-runtime-0.0.')

    def test_without_a_login_it_says_so(self):
        env = {**os.environ, 'PATH': f"{self.root / 'bin'}:{os.environ['PATH']}", 'GH_ANSWERS': '/nonexistent'}
        result = python('fetch-runtime.py', 'fetch', '--run', '1', '--sources', self.sources,
                        '--downloads', self.root / 'd', '--into', self.root / 'i', env=env)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('gh is not signed in to GitHub', result.stderr)
        self.assertIn('gh auth login', result.stderr)

    def test_a_preview_is_not_made_from_a_folder_or_a_file(self):
        for args, why in ((['--runtime', '/x'], 'unknown option: --runtime'), (['--run', '1;id'], 'say which run'),
                          ([], 'say which run')):
            result = subprocess.run([str(PREVIEW / 'build-preview.sh'), '--out', str(self.root / 'out'), *args],
                                    capture_output=True, text=True, timeout=60)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(why, result.stderr)


class UnpackTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='ferestre-preview-', dir='/var/tmp')
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def unpack(self, *entries):
        """Entries are (name, type, link or mode); all are under a folder top."""
        archive = self.root / 'top.tar.xz'
        with tarfile.open(archive, 'w:xz') as tar:
            for name, kind, extra in (('top', tarfile.DIRTYPE, 0o755), *entries):
                member = tarfile.TarInfo(name)
                member.type = kind
                if isinstance(extra, str):
                    member.linkname = extra
                else:
                    member.mode = extra
                member.size = 3 if kind == tarfile.REGTYPE else 0
                tar.addfile(member, io.BytesIO(b'abc'))
        shutil.rmtree(self.root / 'into', ignore_errors=True)
        return python('fetch-runtime.py', 'unpack', archive, self.root / 'into')

    def test_files_modes_and_links_stay_as_they_are(self):
        result = self.unpack(('top/d', tarfile.DIRTYPE, 0o755), ('top/d/f', tarfile.REGTYPE, 0o555),
                             ('top/l', tarfile.SYMTYPE, './d//../d/f'), ('top/none', tarfile.SYMTYPE, 'missing'),
                             ('top/d/up', tarfile.SYMTYPE, '..'))
        self.assertEqual(result.returncode, 0, result.stderr)
        top = self.root / 'into/top'
        self.assertEqual((top / 'd/f').stat().st_mode & 0o777, 0o555)
        self.assertEqual([os.readlink(top / name) for name in ('l', 'none', 'd/up')],
                         ['./d//../d/f', 'missing', '..'])
        self.assertEqual((top / 'l').read_bytes(), b'abc')

    def test_nothing_goes_outside(self):
        outside = self.root / 'outside'
        outside.mkdir()
        file, link, folder = tarfile.REGTYPE, tarfile.SYMTYPE, tarfile.DIRTYPE
        for entries in ([('top/../../outside/f', file, 0o644)], [('../outside/f', file, 0o644)],
                        [(f'{outside}/f', file, 0o644)], [('other', file, 0o644)],
                        [('top/..', folder, 0o755), ('top/../f', file, 0o644)],
                        [('top/a', link, '../../outside'), ('top/a/f', file, 0o644)],
                        [('top/a', link, '../../outside')], [('top/a', link, str(outside))],
                        # Each of the two looks as if it stayed inside.
                        [('top/a', link, '.'), ('top/b', link, 'a/a/../../../outside')],
                        [('top/a', link, 'b'), ('top/a', file, 0o644)],
                        [('top/a', tarfile.LNKTYPE, '../outside/f')], [('top/a', tarfile.FIFOTYPE, 0o644)],
                        [('top/a', file, 0o4755)]):
            result = self.unpack(*entries)
            self.assertNotEqual(result.returncode, 0, entries)
            self.assertIn('!! ', result.stderr)
            self.assertNotIn('Traceback', result.stderr)
            self.assertEqual(list(outside.iterdir()), [])


class InstallTextTests(unittest.TestCase):
    def fill(self, version='0.2.0-bar.20261227.gabcdef0', run=4242, wine=PINS['wine']):
        with tempfile.TemporaryDirectory(prefix='ferestre-preview-', dir='/var/tmp') as tmp:
            manifest = Path(tmp) / 'manifest.json'
            manifest.write_text(json.dumps({'run_id': run, 'inputs': {'components': {
                'proton': {'commit': PINS['proton']}, 'wine': {'commit': wine}}}}))
            return python('install-md.py', PREVIEW / 'INSTALL.md.in', manifest, version, 'a' * 40, 'b' * 40)

    def test_it_has_the_versions_and_the_commits(self):
        text = self.fill().stdout
        for part in ('Ferestre 0.2.0-bar.20261227.gabcdef0: a preview', 'any release newer than 0.2.0,', 'run 4242 of',
                     'a' * 40, 'b' * 40, 'Proton ' + PINS['proton'], 'Wine ' + PINS['wine']):
            self.assertIn(part, text)
        self.assertNotRegex(text, '@[A-Z]+@')

    def test_anything_else_is_refused(self):
        for value in ({'version': '1|e id'}, {'version': '1\n'}, {'run': '1/e id'}, {'run': -1},
                      {'wine': 'a' * 39}, {'wine': 'a' * 40 + '\n'}, {'wine': '|e id #'}):
            result = self.fill(**value)
            self.assertNotEqual(result.returncode, 0, value)
            self.assertIn('not a value for', result.stderr)
            self.assertEqual(result.stdout, '')


if __name__ == '__main__':
    unittest.main()
