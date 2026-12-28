#!/usr/bin/env python3
"""tests/check_runtime_media.py against made-up runtimes of tiny real libraries.

Each has what the check follows, 64-bit and 32-bit, and then one thing wrong.
Needs a C compiler that can make 32-bit objects; no 32-bit libc.
"""
import importlib.util
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('check_runtime_media', REPO / 'tests/check_runtime_media.py')
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


def library(path, needs=(), bits=64, soname=None):
    """A library with no code, that needs others by name."""
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temporary:
        source = Path(temporary) / 'empty.c'
        source.write_text('int nothing;\n')
        cc = ['cc', f'-m{bits}', '-shared', '-fPIC', '-nostdlib', '-Wl,--no-as-needed']
        stubs = []
        for name in needs:
            stubs.append(Path(temporary) / name)
            subprocess.run([*cc, f'-Wl,-soname,{name}', '-o', stubs[-1], source], check=True)
        subprocess.run([*cc, f'-Wl,-soname,{soname or path.name}', '-o', path, source, *stubs], check=True)


class RuntimeMedia(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary = tempfile.TemporaryDirectory(prefix='ferestre-runtime-media-')
        cls.good = Path(cls.temporary.name) / 'good'
        for arch, bits in (('x86_64', 64), ('i386', 32)):
            libs = cls.good / f'files/lib/{arch}-linux-gnu'
            for name in check.PLUGINS:
                needs = ['libgstreamer-1.0.so.0', 'libc.so.6']
                needs += {'vpx': ['libvpx.so.9'], 'opus': ['libopus.so.0']}.get(name, [])
                library(libs / f'gstreamer-1.0/libgst{name}.so', needs, bits)
            library(libs / 'libgstreamer-1.0.so.0', ['libglib-2.0.so.0'], bits)
            library(libs / 'libvpx.so.9', ['libm.so.6'], bits)
            library(libs / 'libbz2.so.1.0', ['libc.so.6'], bits)
            library(cls.good / f'files/lib/wine/{arch}-unix/winegstreamer.so',
                    ['ntdll.so', 'libgstreamer-1.0.so.0'], bits)
        for name in check.LICENSES.values():
            (cls.good / name).write_text('Redistribution and use in source and binary forms\n')

    @classmethod
    def tearDownClass(cls):
        cls.temporary.cleanup()

    def setUp(self):
        self.runtime = Path(self.temporary.name) / 'runtime'
        shutil.copytree(self.good, self.runtime)
        self.addCleanup(shutil.rmtree, self.runtime)
        self.libs = self.runtime / 'files/lib/x86_64-linux-gnu'

    def test_a_complete_runtime_passes(self):
        self.assertEqual(check.problems(self.runtime), [])

    def test_a_missing_codec_library_is_named_for_its_architecture(self):
        (self.runtime / 'files/lib/i386-linux-gnu/libvpx.so.9').unlink()
        self.assertEqual(check.problems(self.runtime),
                         ['i386: libvpx.so.9, which libgstvpx.so needs, is not in the runtime'])

    def test_a_library_that_is_needed_only_through_another_is_followed(self):
        library(self.libs / 'libvpx.so.9', ['libsomething.so.3'])
        self.assertEqual(check.problems(self.runtime),
                         ['x86_64: libsomething.so.3, which libvpx.so.9 needs, is not in the runtime'])

    def test_a_missing_plugin_is_an_error(self):
        (self.libs / 'gstreamer-1.0/libgstmatroska.so').unlink()
        self.assertEqual(check.problems(self.runtime),
                         ['x86_64: libgstmatroska.so, which the runtime needs, is not in the runtime'])

    def test_the_name_steams_ffmpeg_asks_for_is_required(self):
        (self.libs / 'libbz2.so.1.0').unlink()
        self.assertEqual(check.problems(self.runtime),
                         ["x86_64: libbz2.so.1.0, which Steam's FFmpeg needs, is not in the runtime"])

    def test_a_library_of_the_other_architecture_or_version_is_refused(self):
        shutil.copy(self.runtime / 'files/lib/i386-linux-gnu/libvpx.so.9', self.libs / 'libvpx.so.9')
        self.assertEqual(check.problems(self.runtime), ['x86_64: libvpx.so.9 is ELF32, not ELF64'])
        library(self.libs / 'libvpx.so.9', soname='libvpx.so.11')
        self.assertEqual(check.problems(self.runtime), ['x86_64: libvpx.so.9 calls itself libvpx.so.11'])

    def test_ffmpeg_is_not_shipped(self):
        library(self.libs / 'libavcodec.so.58')
        self.assertEqual(check.problems(self.runtime),
                         ['x86_64: libavcodec.so.58 is FFmpeg, which the runtime must not ship'])

    def test_the_licences_go_along(self):
        (self.runtime / 'LICENSE.LIBVPX').unlink()
        self.assertEqual(check.problems(self.runtime), ['LICENSE.LIBVPX, the licence of libvpx.so.9, is missing'])


if __name__ == '__main__':
    unittest.main()
