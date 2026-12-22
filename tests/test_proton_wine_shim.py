#!/usr/bin/env python3
"""Package identity survives a bootstrapper launching from a subdirectory."""
import fcntl
import os
import runpy
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import unittest

SHIM = Path(__file__).resolve().parents[1] / 'scripts/proton-wine-shim.sh'

class PackageManifestTests(unittest.TestCase):
    def test_manifest_is_inherited_and_an_explicit_override_is_preserved(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            root = Path(tmp)
            proton = root / 'runtime'
            proton.mkdir()
            launcher = proton / 'proton'
            launcher.write_text('#!/bin/sh\nprintf "%s" "$WINE_PACKAGE_MANIFEST"\n')
            launcher.chmod(0o755)
            game = root / 'Game package'
            game.mkdir()
            manifest = game / 'MicrosoftGame.Config'
            manifest.write_text('<Game/>')
            env = {k:v for k,v in os.environ.items() if k not in
                   ['WINE_PACKAGE_MANIFEST', 'FERESTRE_IMAGE_VIEW']}
            env.update(PROTON_DIR=str(proton), STEAM_COMPAT_DATA_PATH=str(root/'prefix'),
                       XODUS_GAMES_DIR=str(root/'games'))
            result = subprocess.run([str(SHIM), 'child\\Game.exe'], env=env, cwd=game,
                                    check=True, capture_output=True, text=True)
            self.assertEqual(result.stdout, 'Z:'+str(manifest).replace('/', chr(92)))
            env['WINE_PACKAGE_MANIFEST'] = 'Z:\\explicit\\appxmanifest.xml'
            result = subprocess.run([str(SHIM), 'child\\Game.exe'], env=env, cwd=game,
                                    check=True, capture_output=True, text=True)
            self.assertEqual(result.stdout, env['WINE_PACKAGE_MANIFEST'])

class GamingServicesWaitTests(unittest.TestCase):
    """Party waits up to ServiceRetryTimeout for Gaming Services, which Wine lacks."""

    def run_shim(self, root, system_reg=None, extra_env=None):
        proton = root / 'runtime'
        proton.mkdir()
        calls = root / 'calls'
        launcher = proton / 'proton'
        launcher.write_text('#!/bin/sh\n'
                            'printf "%s|%s|%s\\n" "$*" "${WINE_DLL_FILE_MAP-unset}" '
                            '"${WINE_PACKAGE_MANIFEST-unset}" >> "$CALLS"\n')
        launcher.chmod(0o755)
        prefix = root / 'prefix'
        if system_reg is not None:
            (prefix / 'pfx').mkdir(parents=True)
            (prefix / 'pfx/system.reg').write_text(system_reg)
        env = {k: v for k, v in os.environ.items()
               if k not in ['FERESTRE_IMAGE_VIEW', 'FERESTRE_LOCAL_GAME']}
        env.update(PROTON_DIR=str(proton), STEAM_COMPAT_DATA_PATH=str(prefix),
                   XODUS_GAMES_DIR=str(root/'games'), CALLS=str(calls),
                   WINE_DLL_FILE_MAP='Game.exe=3', WINE_PACKAGE_MANIFEST='Z:\\Game.config')
        env.update(extra_env or {})
        subprocess.run([str(SHIM), 'Game.exe'], env=env, cwd=root, check=True,
                       capture_output=True, text=True)
        return calls.read_text().splitlines()

    def test_a_new_prefix_gets_the_timeout_before_the_game_starts(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls = self.run_shim(Path(tmp))
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0], 'run reg add HKLM\\Microsoft\\GamingServices '
                                   '/v ServiceRetryTimeout /t REG_DWORD /d 0 /f|unset|unset')
        # The game itself still gets the decrypted images and its identity.
        self.assertEqual(calls[1], 'run Game.exe|Game.exe=3|Z:\\Game.config')

    def test_a_prefix_that_has_a_value_is_not_touched(self):
        reg = ('WINE REGISTRY Version 2\n\n'
               '[Microsoft\\\\GamingServices] 1791675534\n#time=1dd\n'
               '"ServiceRetryTimeout"=dword:00002710\n')
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls = self.run_shim(Path(tmp), reg)
        self.assertEqual(calls, ['run Game.exe|Game.exe=3|Z:\\Game.config'])

    def test_the_same_value_name_under_another_key_does_not_count(self):
        reg = ('WINE REGISTRY Version 2\n\n'
               '[Microsoft\\\\GamingServicesNot] 1\n"ServiceRetryTimeout"=dword:00000000\n'
               '[Software\\\\Microsoft\\\\GamingServices] 1\n"ServiceRetryTimeout"=dword:00000000\n')
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls = self.run_shim(Path(tmp), reg)
        self.assertEqual(len(calls), 2)
        self.assertTrue(calls[0].startswith('run reg add HKLM\\Microsoft\\GamingServices '))

    def test_a_local_game_prefix_is_not_given_the_gaming_services_value(self):
        # A local game's prefix may be Steam's own compatdata/<appid>; the
        # value is for GDK titles, so it is not written there.
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls = self.run_shim(Path(tmp), extra_env={'FERESTRE_LOCAL_GAME': '1'})
        self.assertEqual(calls, ['waitforexitandrun Game.exe|Game.exe=3|Z:\\Game.config'])

class LocalGameVerbTests(unittest.TestCase):
    """GE-Proton sets up OptiScaler and the FSR, DLSS and XeSS upgrades only for
    `waitforexitandrun`, the verb Steam starts games with."""

    def run_shim(self, root, **extra):
        proton = root / 'runtime'
        proton.mkdir()
        launcher = proton / 'proton'
        launcher.write_text('#!/bin/sh\nprintf "%s|%s" "$*" "${PROTONFIXES_DISABLE-unset}"\n')
        launcher.chmod(0o755)
        prefix = root / 'prefix/pfx'
        prefix.mkdir(parents=True, exist_ok=True)
        (prefix / 'system.reg').write_text('[Microsoft\\\\GamingServices] 1\n'
                                           '"ServiceRetryTimeout"=dword:00000000\n')
        env = {k: v for k, v in os.environ.items()
               if k not in ['FERESTRE_IMAGE_VIEW', 'FERESTRE_LOCAL_GAME',
                            'PROTONFIXES_DISABLE', 'WINEPREFIX']}
        env.update(PROTON_DIR=str(proton), STEAM_COMPAT_DATA_PATH=str(root/'prefix'),
                   XODUS_GAMES_DIR=str(root/'games'), FERESTRE_PREFIX_WAIT='0.3')
        env.update(extra)
        return subprocess.run([str(SHIM), 'Game.exe', '-dx12'], env=env, cwd=root, check=True,
                              capture_output=True, text=True, timeout=30)

    def hold_prefix(self, root):
        """A lock held the way a wineserver for the fixture prefix holds it."""
        prefix = root / 'prefix/pfx'
        info = prefix.stat()
        base = Path(f'/tmp/.wine-{os.getuid()}')
        base.mkdir(mode=0o700, exist_ok=True)
        server = base / f'server-{info.st_dev:x}-{info.st_ino:x}'
        server.mkdir(mode=0o700)
        self.addCleanup(shutil.rmtree, server, True)
        fd = os.open(server / 'lock', os.O_RDWR | os.O_CREAT, 0o600)
        self.addCleanup(os.close, fd)
        fcntl.fcntl(fd, fcntl.F_OFD_SETLK,
                    struct.pack('hhqqi4x', fcntl.F_WRLCK, os.SEEK_SET, 0, 1, 0))

    def test_a_local_game_starts_as_steam_starts_one(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            result = self.run_shim(Path(tmp), FERESTRE_LOCAL_GAME='1')
        # Per-game fixes stay off: GE-Proton takes the game's id from the
        # prefix's path and fails on one without a number in it.
        self.assertEqual(result.stdout, 'waitforexitandrun Game.exe -dx12|1')

    def test_a_choice_about_protonfixes_is_kept(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            result = self.run_shim(Path(tmp), FERESTRE_LOCAL_GAME='1', PROTONFIXES_DISABLE='0')
        self.assertEqual(result.stdout, 'waitforexitandrun Game.exe -dx12|0')

    def test_a_store_title_is_started_as_before(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            result = self.run_shim(Path(tmp))
        self.assertEqual(result.stdout, 'run Game.exe -dx12|unset')

    def test_a_prefix_in_use_does_not_hold_the_game_back(self):
        # `waitforexitandrun` waits for the prefix's other programs without a
        # limit: a store's launcher left open would keep the game from starting.
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            root = Path(tmp)
            (root / 'prefix/pfx').mkdir(parents=True)
            self.hold_prefix(root)
            result = self.run_shim(root, FERESTRE_LOCAL_GAME='1')
        self.assertEqual(result.stdout, 'run Game.exe -dx12|unset')
        self.assertIn('still running in this game\'s prefix', result.stderr)


class PlayStationPadTests(unittest.TestCase):
    """Sony pads go through SDL so a GDK title sees them as XInput gamepads (issue 10)."""
    SONY = '0x054C/0x05C4,0x054C/0x09CC,0x054C/0x0BA0,0x054C/0x0CE6,0x054C/0x0DF2'
    SDL2_CACHE = ('2 libs found in cache `/etc/ld.so.cache\'\n'
                  '\tlibSDL2-2.0.so.0 (libc6,x86-64) => /usr/lib/libSDL2-2.0.so.0\n'
                  '\tlibc.so.6 (libc6,x86-64) => /usr/lib/libc.so.6\n')
    NO_SDL2_CACHE = ('2 libs found in cache `/etc/ld.so.cache\'\n'
                     '\tlibSDL2-2.0.so.0 (libc6) => /usr/lib32/libSDL2-2.0.so.0\n'
                     '\tlibc.so.6 (libc6,x86-64) => /usr/lib/libc.so.6\n')

    def run_shim(self, root, ldconfig=SDL2_CACHE, user_settings=None, **extra):
        """Run the shim against a stand-in Proton and loader cache.

        `ldconfig` is what `ldconfig -p` prints, or None for an ldconfig that
        fails. Returns the calls Proton saw and the shim's stderr."""
        proton = root / 'runtime'
        proton.mkdir()
        calls = root / 'calls'
        launcher = proton / 'proton'
        launcher.write_text('#!/bin/sh\n'
                            'printf "%s|%s|%s\\n" "$*" "${PROTON_DISABLE_HIDRAW-unset}" '
                            '"${PROTON_ENABLE_HIDRAW-unset}" >> "$CALLS"\n')
        launcher.chmod(0o755)
        if user_settings is not None:
            (proton / 'user_settings.py').write_text(user_settings)
        tools = root / 'bin'
        tools.mkdir()
        (tools / 'cache').write_text(ldconfig or '')
        (tools / 'ldconfig').write_text('#!/bin/sh\n' + (
            'cat "$(dirname "$0")/cache"\n' if ldconfig is not None else 'exit 1\n'))
        (tools / 'ldconfig').chmod(0o755)
        env = {k: v for k, v in os.environ.items()
               if k not in ['FERESTRE_IMAGE_VIEW', 'PROTON_DISABLE_HIDRAW',
                            'PROTON_ENABLE_HIDRAW', 'LD_LIBRARY_PATH']}
        env.update(PROTON_DIR=str(proton), STEAM_COMPAT_DATA_PATH=str(root/'prefix'),
                   XODUS_GAMES_DIR=str(root/'games'), CALLS=str(calls),
                   PATH=str(tools) + os.pathsep + os.environ['PATH'], **extra)
        result = subprocess.run([str(SHIM), 'Game.exe'], env=env, cwd=root, check=True,
                                capture_output=True, text=True)
        return calls.read_text().splitlines(), result.stderr

    def disable_hidraw(self, calls):
        return [c.split('|')[1] for c in calls]

    def test_sony_pads_default_to_sdl_for_the_session_and_the_game(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls, stderr = self.run_shim(Path(tmp))
        # The prefix's reg add may start the Wine session the game then joins.
        self.assertEqual(self.disable_hidraw(calls), [self.SONY, self.SONY])
        self.assertNotIn('SDL2', stderr)

    def test_an_explicit_value_is_kept_even_empty_or_zero(self):
        for value in ['0', '', '0x054C/0x09CC']:
            with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
                calls, _ = self.run_shim(Path(tmp), PROTON_DISABLE_HIDRAW=value)
            self.assertEqual(calls[-1], 'run Game.exe|' + value + '|unset', value)

    def test_asking_for_hidraw_is_not_overridden(self):
        # winebus checks PROTON_DISABLE_HIDRAW before PROTON_ENABLE_HIDRAW, so a
        # default exported beside it would silently cancel it.
        for value in ['1', '0x054C/0x0CE6', '']:
            with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
                calls, _ = self.run_shim(Path(tmp), PROTON_ENABLE_HIDRAW=value)
            self.assertEqual(self.disable_hidraw(calls), ['unset', 'unset'], value)
            self.assertEqual(calls[-1], 'run Game.exe|unset|' + value, value)

    def test_a_preference_in_protons_user_settings_counts(self):
        # Proton applies user_settings.py only for names the environment lacks.
        settings = 'user_settings = {\n    "PROTON_ENABLE_HIDRAW": "1",\n}\n'
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls, _ = self.run_shim(Path(tmp), user_settings=settings)
        self.assertEqual(self.disable_hidraw(calls), ['unset', 'unset'])
        # A commented-out line is not a preference.
        settings = 'user_settings = {\n#    "PROTON_ENABLE_HIDRAW": "1",\n}\n'
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls, _ = self.run_shim(Path(tmp), user_settings=settings)
        self.assertEqual(self.disable_hidraw(calls), [self.SONY, self.SONY])

    def test_a_missing_sdl2_is_reported_when_the_default_applies(self):
        # A 32-bit SDL2 is no use to the 64-bit winebus.
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            calls, stderr = self.run_shim(Path(tmp), ldconfig=self.NO_SDL2_CACHE)
        self.assertEqual(self.disable_hidraw(calls), [self.SONY, self.SONY])
        self.assertIn('libSDL2-2.0.so.0 was not found', stderr)

    def test_sdl2_on_the_library_path_counts(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            libs = Path(tmp) / 'steam runtime'
            libs.mkdir()
            (libs / 'libSDL2-2.0.so.0').write_text('')
            _, stderr = self.run_shim(Path(tmp), ldconfig=self.NO_SDL2_CACHE,
                                      LD_LIBRARY_PATH='/nonexistent::' + str(libs))
        self.assertNotIn('SDL2', stderr)

    def test_no_warning_without_a_cache_or_without_the_default(self):
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            _, stderr = self.run_shim(Path(tmp), ldconfig=None)
        self.assertNotIn('SDL2', stderr)
        with tempfile.TemporaryDirectory(prefix='ferestre shim ') as tmp:
            _, stderr = self.run_shim(Path(tmp), ldconfig=self.NO_SDL2_CACHE,
                                      PROTON_ENABLE_HIDRAW='1')
        self.assertNotIn('SDL2', stderr)

class RendererDefaultTests(unittest.TestCase):
    def run_shim(self, local=False, desktop=False, settings='', probe_timeout=False, **extra):
        with tempfile.TemporaryDirectory(prefix='ferestre renderer ') as tmp:
            root = Path(tmp)
            runtime = root / 'runtime'
            runtime.mkdir()
            launcher = runtime / 'proton'
            launcher.write_text('#!/bin/sh\nprintf "%s|%s\\n" "$*" "${PROTON_USE_WINED3D-unset}" >> "$CALLS"\n')
            launcher.chmod(0o755)
            (runtime / 'user_settings.py').write_text(settings)
            env = dict(os.environ)
            for key in ('PROTON_USE_WINED3D', 'PROTON_USE_WINED3D11', 'STEAM_COMPAT_CONFIG',
                        'DISPLAY', 'WAYLAND_DISPLAY', 'GAMESCOPE_WAYLAND_DISPLAY',
                        'VK_ICD_FILENAMES', 'VK_ADD_DRIVER_FILES', 'FERESTRE_IMAGE_VIEW',
                        'FERESTRE_DESKTOP_SESSION_READY'):
                env.pop(key, None)
            env.update(HOME=str(root), PROTON_DIR=str(runtime), CALLS=str(root / 'calls'),
                       XODUS_GAMES_DIR=str(root / 'games'), STEAM_COMPAT_DATA_PATH=str(root / 'prefix'),
                       VK_DRIVER_FILES=str(root / 'missing-icd.json'),
                       VK_ICD_FILENAMES=str(root / 'missing-icd.json'),
                       FERESTRE_LOCAL_GAME='1' if local else '0',
                       FERESTRE_DESKTOP_INTEGRATION='1' if desktop else '0',
                       FERESTRE_PERFORMANCE_READY='1')
            env.update(extra)
            if probe_timeout:
                tools = root / 'tools'
                tools.mkdir()
                timeout = tools / 'timeout'
                timeout.write_text('#!/bin/sh\nprintf "partial probe output\\n"\nexit 124\n')
                timeout.chmod(0o755)
                env['PATH'] = str(tools) + os.pathsep + env['PATH']
            result = subprocess.run([str(SHIM), 'Game.exe'], env=env, cwd=root,
                                    check=True, capture_output=True, text=True, timeout=10)
            return (root / 'calls').read_text().splitlines(), result.stderr

    def test_no_vulkan_defaults_both_store_and_local_games_to_wined3d(self):
        for local in (False, True):
            for desktop in (False, True):
                with self.subTest(local=local, desktop=desktop):
                    calls, stderr = self.run_shim(local=local, desktop=desktop)
                    verb = 'waitforexitandrun' if local else 'run'
                    self.assertEqual(calls[-1], f'{verb} Game.exe|1')
                    self.assertTrue(all(call.endswith('|1') for call in calls))
                    self.assertIn('defaulting to WineD3D', stderr)

    def test_explicit_renderer_setting_is_preserved(self):
        for value in ('0', '1', ''):
            with self.subTest(value=value):
                calls, stderr = self.run_shim(PROTON_USE_WINED3D=value)
                self.assertEqual(calls[-1], 'run Game.exe|' + value)
                self.assertNotIn('defaulting to WineD3D', stderr)

    def test_proton_settings_and_legacy_alias_take_precedence(self):
        for config in ({'settings': 'user_settings = {"PROTON_USE_WINED3D": "0"}\n'},
                       {'PROTON_USE_WINED3D11': '0'},
                       {'STEAM_COMPAT_CONFIG': 'wined3d,esync'}):
            with self.subTest(config=config):
                calls, stderr = self.run_shim(**config)
                self.assertEqual(calls[-1], 'run Game.exe|unset')
                self.assertNotIn('defaulting to WineD3D', stderr)


    def test_inconclusive_probe_does_not_change_backends(self):
        calls, stderr = self.run_shim(probe_timeout=True)
        self.assertEqual(calls[-1], 'run Game.exe|unset')
        self.assertNotIn('defaulting to WineD3D', stderr)


class VulkanBaselineTests(unittest.TestCase):
    probe = runpy.run_path(str(SHIM.with_name('vulkan-probe.py')))

    def test_adapter_policy_matches_dxvk_hardware_preference(self):
        apply = self.probe['fallback_reason']
        vk_1_2, vk_1_3 = (1 << 22) | (2 << 12), (1 << 22) | (3 << 12)
        broadwell, modern, software = (vk_1_3, 1, False), (vk_1_3, 2, True), (vk_1_3, 4, True)
        for devices, selected, modern_dxvk, fallback in (
            ([], False, False, True),
            ([(vk_1_2, 1, True)], False, False, False),
            ([(vk_1_2, 1, True)], False, True, True),
            ([broadwell, software], False, True, True),
            ([broadwell, modern], False, True, False),
            ([software], False, True, True),
            ([software], False, False, False),
            ([software], True, True, False),
            ([broadwell, software], True, True, False),
        ):
            with self.subTest(devices=devices, selected=selected, modern_dxvk=modern_dxvk):
                self.assertEqual(bool(apply(devices, selected, modern_dxvk)), fallback)

    def test_feature_floor_uses_the_bundled_dxvk_revision_not_the_runtime_date(self):
        with tempfile.TemporaryDirectory(prefix='ferestre renderer ') as tmp:
            runtime = Path(tmp)
            check = self.probe['has_modern_dxvk']
            (runtime / 'version').write_text('1796193418\n')
            self.assertFalse(check(runtime), 'an arbitrary Proton timestamp is not sufficient')
            revision = runtime / 'files/lib/wine/dxvk/version'
            revision.parent.mkdir(parents=True)
            revision.write_text('unknown dxvk\n')
            self.assertFalse(check(runtime))
            revision.write_text(' 6227b633e8d528952873c4c146773663964fcb31 dxvk (6227b63)\n')
            self.assertTrue(check(runtime))
            revision.write_text(' 1b94ee227660bbd649a3bbd355454155ef52a60d dxvk (1b94ee2)\n')
            self.assertTrue(check(runtime))

    def test_only_real_dxvk_adapter_settings_bypass_the_baseline(self):
        with tempfile.TemporaryDirectory(prefix='ferestre renderer ') as tmp:
            root = Path(tmp)
            config = root / 'dxvk.conf'
            check = self.probe['adapter_selected']
            config.write_text('# dxvk.deviceFilter = AMD\ndxvk.hud = fps\n')
            self.assertFalse(check({'DXVK_CONFIG': 'dxvk.hud = fps'}, root, 'Game.exe'))
            self.assertFalse(check({'DXVK_CONFIG_FILE': str(config)}, root, 'Game.exe'))
            self.assertTrue(check({'DXVK_CONFIG': 'dxvk.hud = fps; dxvk.deviceFilter = llvmpipe'}, root, 'Game.exe'))
            self.assertTrue(check({'DXVK_FILTER_DEVICE_UUID': 'abc'}, root, 'Game.exe'))
            config.write_text('dxvk.deviceFilter = llvmpipe\n')
            self.assertTrue(check({}, root, 'Game.exe'))
            self.assertFalse(check({'DXVK_CONFIG': 'dxvk.deviceFilter = ""'}, root, 'Game.exe'))
            config.write_text('[Game.exe]\ndxvk.deviceFilter = llvmpipe\n[Other.exe]\ndxvk.deviceFilter = ""\n')
            self.assertTrue(check({}, root, 'Game.exe'))
            self.assertFalse(check({}, root, 'Other.exe'))


if __name__ == '__main__':
    unittest.main()
