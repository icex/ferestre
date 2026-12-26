#!/usr/bin/env python3
"""scripts/build-dlssnr.sh's own logic, without a container or the network.

The script runs `main` only when executed, so these tests source it and call
its functions on small local tarballs.
"""
import hashlib
import io
import json
from pathlib import Path
import os
import shutil
import subprocess
import tarfile
import tempfile
import time
import unittest
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'scripts/build-dlssnr.sh'
PATCHES = ROOT / 'scripts/dlssnr-patches'

# Pins of no real release, so that a version the script takes from anywhere
# but the lock shows.
OPTISCALER_LICENCE, RESHADE_LICENCE = b'OptiScaler licence', b'ReShade licence'
# DLSSNR-AMD's own, which its build does not pack.
LICENCE, LICENCE_NAME = b'MIT License\n\nCopyright (c) someone\n', 'DLSSNR-AMD-LICENSE.txt'
PACKAGE_VERSION = '0.0.9.77'
HOSTS = {
    'optiscaler': {
        'version': 'nightly-20300102',
        'url': 'https://example.invalid/nightly-20300102/OptiScaler_20300102_cccccccc.7z',
        'sha256': '1' * 64,
        'repository': 'https://github.com/example/optiscaler.git',
        'commit': 'c' * 40,
        'license': 'LICENSE',
        'license_sha256': hashlib.sha256(OPTISCALER_LICENCE).hexdigest(),
    },
    'reshade': {
        'version': '7.8.9',
        'url': 'https://example.invalid/ReShade_7.8.9.exe',
        'sha256': '2' * 64,
        'repository': 'https://github.com/example/reshade.git',
        'commit': 'd' * 40,
        'license': 'LICENSE.md',
        'license_sha256': hashlib.sha256(RESHADE_LICENCE).hexdigest(),
    },
}


def call(*args, cwd=None, **env):
    return subprocess.run(['bash', '-c', 'source "$1"; shift; "$@"', 'test', str(SCRIPT), *args],
                          capture_output=True, text=True, cwd=cwd, env=dict(os.environ, **env))


def dll(key, value):
    """What the script reads of a DLL: a string of its version resource."""
    return b'MZ\x90\0' + f'{key}\0\0{value}\0'.encode('utf-16le')


def package(arch, files=None):
    """The files of a package that has the hosts pinned above."""
    reshade = dll('FileVersion', '7.8.9.2251')
    packed = {'install.sh': b'#!/bin/sh\n', 'reshade/dxgi.dll': reshade, 'reshade/ReShade-LICENSE.md': RESHADE_LICENCE}
    if arch == 'x86_64':
        packed.update({'vulkan/ReShade64.dll': reshade,
                       'optiscaler/release/OptiScaler.dll': dll('ProductVersion', '10.0.0-dev (cccccccc) (20300102)'),
                       'optiscaler/OptiScaler_LICENSE.txt': OPTISCALER_LICENCE})
    else:
        packed['vulkan/ReShade32.dll'] = reshade
    return dict(packed, **(files or {}))


def make_tarball(path, files, mtime):
    with tarfile.open(path, 'w:gz') as tar:
        for name, data in files.items():
            info = tarfile.TarInfo('./' + name)
            info.size = len(data)
            info.mtime = mtime
            info.uid = 1234
            info.uname = 'builder'
            tar.addfile(info, io.BytesIO(data))


class BuildDlssnrTests(unittest.TestCase):
    def test_a_tarball_with_a_model_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            # The networks, and the weights upstream derives from them at
            # install time, which a stray build could pack.
            for model in ('CC_SILVER_AARDWOLD.bin', 'CC_SMALL_FP8.bin', 'dlssnr.bin', 'dlssnr-small.bin',
                          'CC_SILVER_AARDWOLD_OPTIMIZED.bin', 'CC_SILVER_AARDWOLD_OPTIMIZED_INT4.bin',
                          'CC_SMALL_FP8_EXPERIMENTAL.bin', 'cc_small_fp8.BIN'):
                with self.subTest(model=model):
                    path = Path(tmp) / 'pkg.tar.gz'
                    make_tarball(path, {'install.sh': b'#!/bin/sh\n', 'dlssnr-amd/' + model: b'x'}, 1)
                    result = call('refuse_models', str(path))
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('no NVIDIA model', result.stderr)

    def test_hash_files_beside_a_model_name_are_not_models(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'pkg.tar.gz'
            make_tarball(path, {'install.sh': b'', 'optimized/CC_SILVER_AARDWOLD_OPTIMIZED.bin.sha256': b'',
                                'model-tools/CC_SILVER_AARDWOLD.bin.sha256': b''}, 1)
            result = call('refuse_models', str(path))
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_the_container_half_refuses_to_run_on_the_host(self):
        # Without the container's marker it must stop before apt-get or /work.
        env = {k: v for k, v in os.environ.items() if k != 'FERESTRE_DLSSNR_INSIDE'}
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = Path(tmp) / 'bin'
            bin_dir.mkdir()
            trap = bin_dir / 'apt-get'
            trap.write_text('#!/bin/sh\ntouch "$0.ran"\nexit 1\n')
            trap.chmod(0o755)
            env['PATH'] = f'{bin_dir}:{env["PATH"]}'
            for marker in (None, '1'):
                with self.subTest(marker=marker):
                    if marker:
                        env['FERESTRE_DLSSNR_INSIDE'] = marker
                    if marker and (Path('/.dockerenv').exists() or Path('/run/.containerenv').exists()):
                        self.skipTest('this test runs inside a container')
                    result = subprocess.run(['bash', str(SCRIPT), '--inside'], capture_output=True,
                                            text=True, env=env)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('only in the build container', result.stderr)
                    self.assertFalse((bin_dir / 'apt-get.ran').exists())

    def test_equal_contents_repack_to_an_equal_tarball_without_a_top_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            files = {'install.sh': b'#!/bin/sh\n', 'dlssnr-amd/a.txt': b'a', 'reshade/b.dll': b'b'}
            make_tarball(tmp / 'one.tar.gz', files, 1000)
            make_tarball(tmp / 'two.tar.gz', dict(reversed(list(files.items()))), 2000)
            (tmp / 'LICENSE').write_bytes(LICENCE)
            for name in ('one', 'two'):
                result = call('repack', str(tmp / f'{name}.tar.gz'), str(tmp / f'{name}.out.tar.gz'), '1794517079',
                              str(tmp / 'LICENSE'))
                self.assertEqual(result.returncode, 0, result.stderr)
                time.sleep(1.1)  # a gzip timestamp would differ
            one = (tmp / 'one.out.tar.gz').read_bytes()
            self.assertEqual(hashlib.sha256(one).digest(),
                             hashlib.sha256((tmp / 'two.out.tar.gz').read_bytes()).digest())
            with tarfile.open(tmp / 'one.out.tar.gz') as tar:
                members = tar.getmembers()
                self.assertEqual(tar.extractfile('./' + LICENCE_NAME).read(), LICENCE)
            names = [m.name for m in members]
            self.assertEqual(names, sorted(names))
            self.assertIn('./install.sh', names)
            for member in members:
                self.assertEqual((member.uid, member.gid, member.mtime), (0, 0, 1794517079), member.name)

    def test_a_non_empty_output_dir_is_refused_before_anything_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / 'stale').write_text('x')
            env = dict(os.environ, FERESTRE_CONTAINER='/bin/false')
            result = subprocess.run(['bash', str(SCRIPT), tmp], capture_output=True, text=True, env=env)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('not empty', result.stderr)
            self.assertEqual(sorted(p.name for p in Path(tmp).iterdir()), ['stale'])

    def run_with_fake_engine(self, tmp, files, commit=None, tmpdir=None, licence=LICENCE):
        """main(), with the made-up pins, against an engine whose `run` only
        reads the script and whose `cp` hands back prepared upstream tarballs."""
        tmp = Path(tmp)
        lock = json.loads((ROOT / 'sources.lock.json').read_text())
        pin = lock['packages']['dlssnr-amd']
        pin.update(package_version=PACKAGE_VERSION, hosts=HOSTS,
                   license_sha256=hashlib.sha256(LICENCE).hexdigest())
        root = tmp / 'root'
        (root / 'scripts').mkdir(parents=True)
        for name in ('build-dlssnr.sh', 'source-pins.py'):
            shutil.copy(ROOT / 'scripts' / name, root / 'scripts' / name)
        shutil.copytree(PATCHES, root / 'scripts/dlssnr-patches')
        (root / 'sources.lock.json').write_text(json.dumps(lock))
        result = tmp / 'result'
        result.mkdir()
        for arch in ('x86_64', 'i686'):
            make_tarball(result / f'DLSSNR-AMD-Vulkan-Linux-{pin["version"]}-{arch}.tar.gz', package(arch, files), 5)
        (result / 'commit').write_text((commit or pin['commit']) + '\n')
        if licence is not None:
            (result / 'LICENSE').write_bytes(licence)
        (result / 'mtime').write_text('1794517079\n')
        engine = tmp / 'engine'
        engine.write_text('#!/bin/bash\n'
                          'echo "$*" >> "$FAKE_LOG"\n'
                          'case $1 in\n'
                          '  run) cat > "$FAKE_SCRIPT" ;;\n'
                          '  cp) cp -r "$FAKE_RESULT" "$3" ;;\n'
                          'esac\n')
        engine.chmod(0o755)
        env = dict(os.environ, FERESTRE_CONTAINER=str(engine), FAKE_RESULT=str(result),
                   FAKE_LOG=str(tmp / 'log'), FAKE_SCRIPT=str(tmp / 'script'), TMPDIR=str(tmpdir or tmp))
        out = tmp / 'out'
        run = subprocess.run(['bash', str(root / 'scripts/build-dlssnr.sh'), str(out)], capture_output=True,
                             text=True, env=env)
        return run, out, tmp

    def test_the_output_is_exactly_two_tarballs_the_sources_and_sums_of_all_three(self):
        with tempfile.TemporaryDirectory() as tmp:
            run, out, tmp = self.run_with_fake_engine(tmp, {})
            self.assertEqual(run.returncode, 0, run.stderr)
            names = [f'ferestre-dlssnr-{PACKAGE_VERSION}-i686.tar.gz',
                     f'ferestre-dlssnr-{PACKAGE_VERSION}-x86_64.tar.gz', 'SOURCES.txt']
            self.assertEqual(sorted(p.name for p in out.iterdir()), sorted(names + ['SHA256SUMS']))
            listed = [line.split()[1] for line in (out / 'SHA256SUMS').read_text().splitlines()]
            self.assertEqual(sorted(listed), sorted(names))
            subprocess.run(['sha256sum', '--strict', '-c', 'SHA256SUMS'], cwd=out, check=True,
                           capture_output=True)
            # Each package has DLSSNR-AMD's licence beside the files upstream packed.
            for arch in ('x86_64', 'i686'):
                with tarfile.open(out / f'ferestre-dlssnr-{PACKAGE_VERSION}-{arch}.tar.gz') as built:
                    packed = {m.name.removeprefix('./'): built.extractfile(m).read() for m in built if m.isfile()}
                self.assertEqual(packed, {**package(arch), LICENCE_NAME: LICENCE})
            sources = (out / 'SOURCES.txt').read_text()
            self.assertIn(LICENCE_NAME, sources)
            self.assertIn(f'package {PACKAGE_VERSION}', sources)
            self.assertIn('9503f6b180df45305b38fbd21cd9f705164f2ab1', sources)
            self.assertIn('OptiScaler nightly-20300102 (GPL-3.0)', sources)
            self.assertIn('ReShade 7.8.9 (BSD-3-Clause)', sources)
            for host in HOSTS.values():
                for part in (host['url'], host['repository'], host['commit']):
                    self.assertIn(part, sources)
            # The pinned image ran the script it was handed, and nothing was bind-mounted.
            log = (tmp / 'log').read_text()
            self.assertIn(' -e FERESTRE_DLSSNR_INSIDE=1 ', log)
            # DLSSNR-AMD keeps upstream's version, and the hosts are the pinned ones.
            self.assertIn(' -e DLSSNR_VERSION=0.0.9 ', log)
            for name, host in HOSTS.items():
                for key in ('url', 'sha256', 'license_sha256'):
                    self.assertIn(f' -e {name.upper()}_{key.upper()}={host[key]} ', log)
            self.assertIn(' -e RESHADE_LICENSE_URL=https://raw.githubusercontent.com/example/reshade/'
                          + 'd' * 40 + '/LICENSE.md ', log)
            self.assertRegex(log, r'run -i --name \S+ .*docker\.io/library/ubuntu:24\.04@sha256:[0-9a-f]{64} ')
            self.assertNotRegex(log, r'(^|\s)(-v|--volume|--mount)(\s|=)')
            patches = sorted(p.name for p in PATCHES.iterdir())
            with tarfile.open(tmp / 'script') as given:
                files = {m.name: given.extractfile(m).read() for m in given if m.isfile()}
            self.assertEqual(files, {'build-dlssnr.sh': SCRIPT.read_bytes(),
                                     **{'dlssnr-patches/' + name: (PATCHES / name).read_bytes() for name in patches}})
            # The sources name each change to DLSSNR-AMD, on a line the release notes take over.
            named = [line for line in sources.splitlines() if 'https:' in line and "Ferestre's patches" in line]
            self.assertEqual(len(named), 1, sources)
            self.assertTrue(named[0].endswith(': ' + ', '.join('dlssnr-patches/' + name for name in patches if name.endswith('.patch'))), named)
            # The temporary work dir is gone; only what the test made is left.
            self.assertEqual(sorted(p.name for p in tmp.iterdir()),
                             ['engine', 'log', 'out', 'result', 'root', 'script'])

    def test_cleanup_survives_a_quote_in_the_temporary_dir(self):
        with tempfile.TemporaryDirectory() as tmp:
            odd = Path(tmp) / "it's here"
            odd.mkdir()
            run, out, tmp = self.run_with_fake_engine(tmp, {}, tmpdir=odd)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(list(odd.iterdir()), [])
            self.assertRegex((tmp / 'log').read_text(), r'(?m)^rm -f ferestre-dlssnr-\d+-\d+$')

    def test_a_model_in_upstreams_tarball_leaves_the_output_empty(self):
        with tempfile.TemporaryDirectory() as tmp:
            run, out, _ = self.run_with_fake_engine(tmp, {'dlssnr-amd/CC_SMALL_FP8.bin': b'x'})
            self.assertNotEqual(run.returncode, 0)
            self.assertIn('no NVIDIA model', run.stderr)
            self.assertEqual(list(out.iterdir()), [])

    def test_a_build_of_another_commit_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            run, out, _ = self.run_with_fake_engine(tmp, {}, commit='a' * 40)
            self.assertNotEqual(run.returncode, 0)
            self.assertIn('pinned commit', run.stderr)
            self.assertEqual(list(out.iterdir()), [])

    def test_a_build_without_dlssnr_amds_licence_is_refused(self):
        for licence in (None, b'', b'another'):
            with self.subTest(licence=licence), tempfile.TemporaryDirectory() as tmp:
                run, out, _ = self.run_with_fake_engine(tmp, {}, licence=licence)
                self.assertNotEqual(run.returncode, 0)
                self.assertIn('DLSSNR-AMD licence', run.stderr)
                self.assertEqual(list(out.iterdir()), [])

    def test_a_package_with_another_optiscaler_or_reshade_is_refused(self):
        env = {f'{name.upper()}_{key.upper()}': host[key] for name, host in HOSTS.items()
               for key in ('version', 'commit', 'license_sha256')}
        old_reshade = dll('FileVersion', '6.8.0.2155')
        old_optiscaler = dll('ProductVersion', '10.0.0-dev (e7e3872d) (20261030_104415)')
        with tempfile.TemporaryDirectory() as tmp:
            path = str(Path(tmp) / 'pkg.tar.gz')
            for arch in ('x86_64', 'i686'):
                make_tarball(path, package(arch), 1)
                result = call('check_hosts', path, arch, **env)
                self.assertEqual(result.returncode, 0, result.stderr)
            for arch, name, data in (('x86_64', 'reshade/dxgi.dll', old_reshade),
                                     ('x86_64', 'vulkan/ReShade64.dll', old_reshade),
                                     ('x86_64', 'optiscaler/release/OptiScaler.dll', old_optiscaler),
                                     ('x86_64', 'optiscaler/OptiScaler_LICENSE.txt', b'another'),
                                     ('i686', 'reshade/dxgi.dll', old_reshade),
                                     ('i686', 'vulkan/ReShade32.dll', old_reshade),
                                     ('i686', 'reshade/ReShade-LICENSE.md', b'another')):
                for missing in (False, True):
                    with self.subTest(arch=arch, name=name, missing=missing):
                        files = package(arch, {name: data})
                        if missing:
                            del files[name]
                        make_tarball(path, files, 1)
                        result = call('check_hosts', path, arch, **env)
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(f'build-dlssnr: {name} in ', result.stderr)
        # And nothing of such a build is written.
        with tempfile.TemporaryDirectory() as tmp:
            run, out, _ = self.run_with_fake_engine(tmp, {'reshade/dxgi.dll': old_reshade})
            self.assertNotEqual(run.returncode, 0)
            self.assertEqual(list(out.iterdir()), [])

    def test_the_pinned_hosts_replace_what_upstream_fetched(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            with zipfile.ZipFile(tmp / 'reshade.exe', 'w') as installer:
                installer.writestr('ReShade32.dll', 'new 32')
                installer.writestr('ReShade64.dll', 'new 64')
            (tmp / 'optiscaler.7z').write_bytes(b'archive')
            (tmp / 'optiscaler-licence').write_bytes(OPTISCALER_LICENCE)
            (tmp / 'reshade-licence').write_bytes(RESHADE_LICENCE)
            env = {}
            for name, file in (('OPTISCALER', 'optiscaler.7z'), ('OPTISCALER_LICENSE', 'optiscaler-licence'),
                               ('RESHADE', 'reshade.exe'), ('RESHADE_LICENSE', 'reshade-licence')):
                env[name + '_URL'] = (tmp / file).as_uri()
                env[name + '_SHA256'] = hashlib.sha256((tmp / file).read_bytes()).hexdigest()
            source = tmp / 'source'
            fetched = source / 'artifacts/ref/reshade-6.8.0'
            fetched.mkdir(parents=True)
            files = {'ReShade32.dll': b'new 32', 'ReShade64.dll': b'new 64', 'ReShade-LICENSE.md': RESHADE_LICENCE}

            def swap(work, **changed):
                for name in files:
                    (fetched / name).write_bytes(b'old')
                return call('eval', 'use_pinned_hosts "$WORK" && env', cwd=source, WORK=str(tmp / work),
                            **dict(env, **changed))

            result = swap('good')
            self.assertEqual(result.returncode, 0, result.stderr)
            for name, data in files.items():
                self.assertEqual((fetched / name).read_bytes(), data, name)
            given = dict(line.split('=', 1) for line in result.stdout.splitlines() if line.startswith('NR_OPTI_'))
            self.assertEqual(Path(given['NR_OPTI_ARCHIVE']).read_bytes(), b'archive')
            self.assertEqual(Path(given['NR_OPTI_LICENSE']).read_bytes(), OPTISCALER_LICENCE)
            # A download that is not the pinned file stops the build.
            for name in ('OPTISCALER', 'OPTISCALER_LICENSE', 'RESHADE', 'RESHADE_LICENSE'):
                with self.subTest(changed=name):
                    result = swap('changed-' + name, **{name + '_SHA256': '0' * 64})
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('is not the pinned file', result.stderr)
            # So does an upstream that takes ReShade from somewhere else.
            for name in files:
                with self.subTest(moved=name):
                    for other in files:
                        (fetched / other).write_bytes(b'old')
                    (fetched / name).unlink()
                    result = call('use_pinned_hosts', str(tmp / ('moved-' + name)), cwd=source, **env)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(f'left no artifacts/ref/reshade-6.8.0/{name}', result.stderr)

    def test_patches_go_in_by_name_and_one_that_does_not_fit_stops_the_build(self):
        def patch(old, new):
            return f'Why.\n\n--- a/code\n+++ b/code\n@@ -1 +1 @@\n-{old}\n+{new}\n'
        with tempfile.TemporaryDirectory() as tmp:
            source, patches = Path(tmp) / 'source', Path(tmp) / 'patches'
            source.mkdir()
            patches.mkdir()
            subprocess.run(['git', 'init', '--quiet', str(source)], check=True)
            (source / 'code').write_text('one\n')
            (patches / '0002-b.patch').write_text(patch('two', 'three'))
            (patches / '0001-a.patch').write_text(patch('one', 'two'))
            result = call('apply_patches', str(source), str(patches))
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual((source / 'code').read_text(), 'three\n')
            result = call('apply_patches', str(source), str(patches))
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('0001-a.patch does not fit', result.stderr)
            self.assertEqual((source / 'code').read_text(), 'three\n')

    def test_the_build_runs_upstreams_release_steps_at_the_pin(self):
        text = SCRIPT.read_text()
        for needle in ('"$pins" package dlssnr-amd repository', 'package dlssnr-amd commit',
                       'package dlssnr-amd version', 'package dlssnr-amd package_version',
                       'apply_patches "$src" "$patches"\n    cd -- "$src"\n',
                       'bash fetch_deps.sh\n    use_pinned_hosts /work/hosts\n',
                       'git show HEAD:LICENSE >"$result/LICENSE"',
                       'bash linux/build/build_vulkan_loader.sh',
                       'NR_VERSION=$DLSSNR_VERSION NR_ARCH=$arch NR_SIGN=1 bash linux/build/build_package.sh',
                       'ARCHES=(x86_64 i686)', '${FERESTRE_CONTAINER:-docker}'):
            self.assertIn(needle, text)
        self.assertRegex(text, r'\nIMAGE=docker\.io/library/ubuntu:24\.04@sha256:[0-9a-f]{64}\n')


if __name__ == '__main__':
    unittest.main()
