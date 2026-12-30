#!/usr/bin/env python3
"""The AppImage build refuses to produce a package that cannot run.

release.yml publishes whatever packaging/appimage/build-appimage.sh produces, and
the script's self-test is the only check in between that the packaged command
starts at all. These build real AppImages around stand-in launchers, so they
need the pinned appimagetool and type-2 runtime: from the cache when they are
there, otherwise downloaded and checked against the hashes the script pins.

The in-game bar is a stand-in too, but for the frame counter's manifests: each
part has to land where the launcher, the bar and the Vulkan loader look for it.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / 'packaging/appimage/build-appimage.sh'


def executable(path, text):
    path.write_text(text)
    path.chmod(0o755)
    return path


class Builds(unittest.TestCase):
    def build(self, root, launcher, *extra, **more):
        env = {k: v for k, v in os.environ.items()
               if not k.startswith('FERESTRE_') or k in
               ('FERESTRE_CACHE_DIR', 'FERESTRE_APPIMAGETOOL', 'FERESTRE_APPIMAGE_RUNTIME')}
        env.update(NO_COLOR='1', FERESTRE_BUILD_DIR=str(root / 'build'),
                   # An empty string is "autodetect"; a GUI from somebody's own
                   # target/ would change what is being tested.
                   FERESTRE_GUI_BIN=str(executable(root / 'no-gui', '#!/bin/sh\nexit 0\n')),
                   FERESTRE_OVERLAY_BIN='none')
        env.update((name, str(value)) for name, value in more.items())
        return subprocess.run(
            [str(SCRIPT), '--bin', str(launcher), '--version', '9.9.9-test',
             '--out', str(root / 'out'), *extra],
            env=env, cwd=root, capture_output=True, text=True, timeout=600)


class BuildAppImageTests(Builds):
    def test_a_launcher_that_answers_version_builds(self):
        with tempfile.TemporaryDirectory(prefix='ferestre appimage ') as tmp:
            root = Path(tmp)
            launcher = executable(root / 'ferestre',
                                  '#!/bin/sh\n[ "$1" = version ] && echo "ferestre 9.9.9-test"\n')
            result = self.build(root, launcher)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / 'out/ferestre-9.9.9-test-x86_64.AppImage').is_file())

    def test_a_launcher_that_cannot_start_fails_the_build(self):
        with tempfile.TemporaryDirectory(prefix='ferestre appimage ') as tmp:
            root = Path(tmp)
            launcher = executable(root / 'ferestre',
                                  '#!/bin/sh\necho "error while loading shared libraries" >&2\nexit 127\n')
            result = self.build(root, launcher)
            self.assertNotEqual(result.returncode, 0, result.stderr)
            self.assertIn("does not run 'version'", result.stderr)

    def test_a_client_without_its_service_fails_the_build(self):
        with tempfile.TemporaryDirectory(prefix='ferestre appimage ') as tmp:
            root = Path(tmp)
            launcher = executable(root / 'ferestre', '#!/bin/sh\necho ok\n')
            client_dir = root / 'client'
            client_dir.mkdir()
            client = executable(client_dir / 'xodus-cli', '#!/bin/sh\nexit 0\n')
            result = self.build(root, launcher, '--client', str(client), '--skip-self-test')
            self.assertNotEqual(result.returncode, 0, result.stderr)
            self.assertIn('no executable xodus-service beside it', result.stderr)
            self.assertFalse((root / 'out/ferestre-9.9.9-test-x86_64.AppImage').exists())

    def test_a_client_without_its_licence_and_its_source_fails_the_build(self):
        with tempfile.TemporaryDirectory(prefix='ferestre appimage ') as tmp:
            root = Path(tmp)
            launcher = executable(root / 'ferestre', '#!/bin/sh\necho ok\n')
            checkout, programs = root / 'checkout', root / 'programs'
            checkout.mkdir()
            programs.mkdir()
            for name in ('xodus-cli', 'xodus-service'):
                executable(programs / name, f'#!/bin/sh\necho {name}\n')

            def describe(licence):
                (checkout / 'LICENSE').write_text(licence)
                subprocess.run([str(REPO / 'packaging/client-source.sh'), str(checkout),
                                str(programs), 'c' * 40], check=True)

            def pack():
                return self.build(root, launcher, '--client', str(programs / 'xodus-cli'),
                                  '--skip-self-test', '--keep-appdir')

            def refuse(why):
                result = pack()
                self.assertNotEqual(result.returncode, 0, why)
                # The checkout may have moved on since the programs were built.
                self.assertRegex(result.stderr, 'build the client again, .*packaging/client-source.sh', why)
                self.assertFalse(list(root.glob('out/*.AppImage')), why)

            refuse('neither')
            describe('MIT License\n')
            refuse('another licence')
            describe('GNU GENERAL PUBLIC LICENSE\n')
            for name in ('LICENSE', 'SOURCE'):
                (programs / name).rename(root / name)
                refuse(f'no {name}')
                (root / name).rename(programs / name)
            executable(programs / 'xodus-service', '#!/bin/sh\necho a later build\n')
            refuse('the source of an earlier build')

            describe('GNU GENERAL PUBLIC LICENSE\n')
            result = pack()
            self.assertEqual(result.returncode, 0, result.stderr)
            packed = root / 'build/io.github.icex.ferestre.AppDir/usr/lib/ferestre/client'
            self.assertEqual(sorted(p.name for p in packed.iterdir()),
                             ['LICENSE', 'SERVICE_ID', 'SOURCE', 'xodus-cli', 'xodus-service'])
            for name in ('LICENSE', 'SOURCE'):
                self.assertEqual((packed / name).read_bytes(), (programs / name).read_bytes())


class InGameBarTests(Builds):
    """What belongs to the in-game bar."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='ferestre appimage ')
        self.addCleanup(tmp.cleanup)
        self.root = root = Path(tmp.name)
        self.launcher = executable(root / 'ferestre', '#!/bin/sh\necho ok\n')
        (root / 'made').mkdir()
        self.overlay = executable(root / 'made/ferestre-overlay', 'the bar')
        self.chat = executable(root / 'made/ferestre-chat', 'the chat')
        self.view = executable(root / 'made/ferestre-chat-view', 'its window')
        # The manifests are the real ones, the libraries are not.
        self.layer = root / 'made/bar-layer'
        shutil.copytree(REPO / 'native/bar-layer/share', self.layer / 'share')
        for bits in ('64', '32'):
            (self.layer / f'lib{bits}').mkdir()
            (self.layer / f'lib{bits}/libferestre_frames.so').write_text(f'{bits} bits')
        self.libraries = root / 'made/layer-shell'
        self.libraries.mkdir()
        for name in ('libgtk4-layer-shell.so.0', 'libgtk-layer-shell.so.0', 'SOURCES.txt',
                     'gtk-layer-shell-LICENSE_LGPL.txt'):
            (self.libraries / name).write_text(name)
        self.room = executable(root / 'made/ferestre-room', 'keeps games')
        self.criu = root / 'made/criu'
        self.criu.mkdir()
        executable(self.criu / 'criu', 'CRIU')
        for name in ('COPYING', 'SOURCES.txt', 'criu.patch', 'wine.c'):
            (self.criu / name).write_text('GNU GENERAL PUBLIC LICENSE' if name == 'COPYING' else name)
        self.parts = dict(FERESTRE_OVERLAY_BIN=self.overlay, FERESTRE_CHAT_BIN=self.chat,
                          FERESTRE_BAR_LAYER_DIR=self.layer,
                          FERESTRE_LAYER_SHELL_DIR=self.libraries,
                          FERESTRE_ROOM_BIN=self.room, FERESTRE_CRIU_DIR=self.criu)

    def pack(self, **changed):
        """The AppDir of a build with the parts, and what the build said."""
        result = self.build(self.root, self.launcher, '--skip-self-test', '--keep-appdir',
                            **dict(self.parts, **changed))
        self.assertEqual(result.returncode, 0, result.stderr)
        return self.root / 'build/io.github.icex.ferestre.AppDir', result.stderr

    def refuse(self, why, **changed):
        result = self.build(self.root, self.launcher, '--skip-self-test',
                            **dict(self.parts, **changed))
        self.assertNotEqual(result.returncode, 0, result.stderr)
        self.assertIn(why, result.stderr)
        self.assertFalse(list(self.root.glob('out/*.AppImage')))

    def test_every_part_is_where_it_is_looked_for(self):
        appdir, said = self.pack()
        self.assertNotIn('-- no ', said)
        # Each is started from beside the one before.
        for name in ('ferestre', 'ferestre-overlay', 'ferestre-chat', 'ferestre-chat-view', 'ferestre-room'):
            self.assertTrue(os.access(appdir / 'usr/bin' / name, os.X_OK), name)
        tree = appdir / 'usr/lib/ferestre'
        # See CRIU in suspend/restart.rs. Its licence asks for the rest.
        self.assertTrue(os.access(tree / 'criu/criu', os.X_OK))
        self.assertEqual(sorted(p.name for p in (tree / 'criu').iterdir()),
                         ['COPYING', 'SOURCES.txt', 'criu', 'criu.patch', 'wine.c'])
        # Beside the scripts: see layer_dir in ferestre-cli and layer_shell.rs.
        self.assertTrue((tree / 'scripts').is_dir())
        manifests = sorted((tree / 'bar-layer/share/vulkan/implicit_layer.d').iterdir())
        self.assertEqual([m.name for m in manifests],
                         ['ferestre_frames_32.json', 'ferestre_frames_64.json'])
        for manifest in manifests:
            layer = json.loads(manifest.read_text())['layer']
            library = (manifest.parent / layer['library_path']).resolve()
            self.assertEqual(library.read_text(), f"{layer['library_arch']} bits")
            self.assertTrue(library.is_relative_to(tree.resolve()))
        self.assertEqual({p.name for p in (tree / 'layer-shell').iterdir()},
                         {p.name for p in self.libraries.iterdir()})
        # Nothing where the system's loaders would find it by themselves.
        found = {p.name for p in (appdir / 'usr/share').rglob('*')}
        self.assertFalse({n for n in found if 'vulkan' in n or n.endswith('.so.0')}, found)
        docs = appdir / 'usr/share/doc/ferestre'
        for name in ('IN-GAME-BAR.md', 'CHAT.md', 'SUSPEND-GAMES.md'):
            self.assertTrue((docs / name).is_file(), name)

    def test_a_package_may_lack_any_part_and_says_so(self):
        appdir, said = self.pack(FERESTRE_OVERLAY_BIN='none')
        self.assertIn('this AppImage has no in-game bar', said)
        # Its parts are of no use without it.
        self.assertEqual(sorted(p.name for p in (appdir / 'usr/bin').iterdir()),
                         ['ferestre', 'ferestre-gui', 'ferestre-room'])
        for name in ('bar-layer', 'layer-shell'):
            self.assertFalse((appdir / 'usr/lib/ferestre' / name).exists(), name)

        appdir, said = self.pack(FERESTRE_CHAT_BIN='none', FERESTRE_BAR_LAYER_DIR='none',
                                 FERESTRE_LAYER_SHELL_DIR='none')
        for text in ('the in-game bar has no chat', 'shows no frame rate', "needs the system's"):
            self.assertIn(text, said)
        self.assertEqual(sorted(p.name for p in (appdir / 'usr/bin').iterdir()),
                         ['ferestre', 'ferestre-gui', 'ferestre-overlay', 'ferestre-room'])

        appdir, said = self.pack(FERESTRE_CRIU_DIR='none')
        self.assertIn('keeps no suspended game over a restart', said)
        self.assertFalse((appdir / 'usr/bin/ferestre-room').exists())

        shutil.rmtree(self.layer / 'lib32')
        (self.layer / 'share/vulkan/implicit_layer.d/ferestre_frames_32.json').unlink()
        appdir, said = self.pack()
        self.assertIn('no 32-bit frame counter', said)
        self.assertEqual([p.name for p in appdir.rglob('ferestre_frames_*.json')],
                         ['ferestre_frames_64.json'])

    def test_a_part_that_is_named_has_to_be_whole(self):
        self.refuse('not an executable', FERESTRE_OVERLAY_BIN=self.root / 'missing')
        self.refuse('not an executable', FERESTRE_CHAT_BIN=self.root / 'missing')
        self.view.rename(self.root / 'made/elsewhere')
        self.refuse('no executable ferestre-chat-view beside')
        (self.root / 'made/elsewhere').rename(self.view)

        (self.criu / 'COPYING').write_text('another licence')
        self.refuse('only with its licence')
        (self.criu / 'COPYING').write_text('GNU GENERAL PUBLIC LICENSE')

        (self.libraries / 'libgtk-layer-shell.so.0').unlink()
        self.refuse('there is no libgtk-layer-shell.so.0')

        # A manifest without its library, and the other way round.
        library = self.layer / 'lib32/libferestre_frames.so'
        library.unlink()
        self.refuse('the frame counter is not complete')
        library.write_text('32 bits')
        (self.layer / 'share/vulkan/implicit_layer.d/ferestre_frames_32.json').unlink()
        self.refuse('the frame counter is not complete')

    def test_a_chat_with_pretend_devices_is_never_packed(self):
        # The function that only that build uses, as its symbol table has it.
        source = (REPO / 'crates/ferestre-chat/src/view/page.rs').read_text()
        self.assertRegex(source, r'cfg\(feature = "pretend-devices"\)\]\s*'
                                 r'settings\.set_enable_mock_capture_devices\(true\)')
        self.view.write_bytes(b'\0webkit_settings_set_enable_mock_capture_devices\0')
        self.refuse('built for tests, with pretend devices')

    def test_a_chat_with_the_made_up_site_is_never_packed(self):
        source = (REPO / 'crates/ferestre-chat/src/sites.rs').read_text()
        self.assertRegex(source, r'feature = "second-site"\)\)\]\s*Site \{\s*id: "other",\s*name: "Other",\s*'
                                 r'start: "https://other\.example/')
        self.view.write_bytes(b'\0https://other.example/play\0')
        self.refuse('built for tests, with a made-up site')


if __name__ == '__main__':
    unittest.main()
