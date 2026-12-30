#!/usr/bin/env python3
"""Desktop detection and descriptor-safe game/performance/compositor sessions."""
import importlib.util
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / 'scripts/game-session.py'
spec = importlib.util.spec_from_file_location('game_session', SCRIPT)
session = importlib.util.module_from_spec(spec)
spec.loader.exec_module(session)
HDR = dict(width=7680, height=2160, refresh=240.0, hdr=True, source='fixture', scale=1.0)
WAYLAND = dict(WAYLAND_DISPLAY='wayland-1', XDG_SESSION_TYPE='wayland', XDG_CURRENT_DESKTOP='KDE')


class CompositorIsolationTests(unittest.TestCase):
    def test_bus_activation_uses_a_private_runtime_before_the_session_starts(self):
        runner_spec = importlib.util.spec_from_file_location('wayland_runner', Path(__file__).with_name('run_wayland_gui.py'))
        runner = importlib.util.module_from_spec(runner_spec)
        runner_spec.loader.exec_module(runner)
        seen = []
        def launch(command, env):
            runtime = Path(env['XDG_RUNTIME_DIR'])
            seen.append(runtime)
            self.assertNotEqual(str(runtime), '/run/user/1000')
            self.assertEqual(runtime.stat().st_mode & 0o777, 0o700)
            self.assertEqual(env['FERESTRE_WAYLAND_SESSION'], '1')
            self.assertEqual(command[0], 'dbus-run-session')
            config = Path(command[1].split('=', 1)[1]).read_text()
            self.assertIn('<listen>unix:tmpdir=' + str(runtime), config)
            self.assertNotIn('<servicedir', config)
            self.assertNotIn('<include', config)
            return 17
        with patch.dict(os.environ, {'XDG_RUNTIME_DIR': '/run/user/1000'}, clear=True), patch.object(runner.subprocess, 'call', launch):
            self.assertEqual(runner.main(), 17)
        self.assertEqual(len(seen), 1)
        self.assertFalse(seen[0].exists())


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    path.chmod(0o755)


class DesktopTests(unittest.TestCase):
    def kde(self, hdr=True):
        return {'outputs': [{'enabled': False, 'hdr': True}, {
            'enabled': True, 'hdr': hdr, 'currentModeId': 'active',
            'modes': [{'id': 'active', 'refreshRate': 240, 'size': {'width': 7680, 'height': 2160}}]}]}

    def gnome(self, color=1):
        identity = ['DP-1', 'vendor', 'product', 'serial']
        return {'type': 'fixture', 'data': [1, [[identity, [
            ['mode', 7680, 2160, 239.975, 1.5, [1.0, 1.5], {'is-current': {'type': 'b', 'data': True}}]
        ], {'color-mode': {'type': 'u', 'data': color}, 'supported-color-modes': [0, 1]}]],
            [[0, 0, 1.5, 0, True, [identity], {}]], {}]}

    def test_kde_uses_enabled_hdr_state_and_current_mode(self):
        self.assertEqual(session.kde_display(self.kde()), dict(HDR, source='KDE', refresh=240))
        self.assertFalse(session.kde_display(self.kde(False))['hdr'])
        self.assertIsNone(session.kde_display({'outputs': [{'enabled': False, 'hdr': True}]}))

    def test_gnome_matches_active_logical_monitors_and_current_color_mode(self):
        result = session.gnome_display(self.gnome())
        self.assertTrue(result['hdr'])
        self.assertEqual(result['refresh'], 239.975)
        self.assertEqual(result['scale'], 1.5)
        self.assertFalse(session.gnome_display(self.gnome(0))['hdr'])
        data = self.gnome(); data['data'][2] = []
        self.assertIsNone(session.gnome_display(data))

    def test_malformed_or_unavailable_desktop_data_is_not_hdr(self):
        for value in (None, {}, [], {'outputs': None}, {'type': 'x', 'data': [1, [], [None], {}]}):
            self.assertIsNone(session.kde_display(value))
            self.assertIsNone(session.gnome_display(value))
        for rate in (0, -1, float('nan'), float('inf'), 1001, '240'):
            self.assertIsNone(session.mode(7680, 2160, rate, True, 'fixture'))
        for scale in (0, -1, float('nan'), float('inf'), 10, '1.5', True):
            self.assertIsNone(session.mode(7680, 2160, 240, True, 'fixture', scale))

    def test_kde_reads_the_active_output_scale(self):
        data = self.kde()
        data['outputs'][1]['scale'] = 1.5
        self.assertEqual(session.kde_display(data)['scale'], 1.5)

    def test_x11_never_enables_wayland_from_a_stale_environment(self):
        calls = []
        self.assertIsNone(session.display(dict(WAYLAND, XDG_SESSION_TYPE='x11'), lambda cmd: calls.append(cmd)))
        self.assertEqual(calls, [])
        self.assertIsNone(session.display({}, lambda cmd: calls.append(cmd)))

    def test_probes_are_read_only_and_desktop_specific(self):
        calls = []
        result = session.display(WAYLAND, lambda cmd: calls.append(cmd) or self.kde())
        self.assertTrue(result['hdr']); self.assertEqual(calls, [['kscreen-doctor', '-j']])
        calls.clear()
        result = session.display(dict(WAYLAND, XDG_CURRENT_DESKTOP='ubuntu:GNOME'), lambda cmd: calls.append(cmd) or self.gnome())
        self.assertTrue(result['hdr']); self.assertEqual(calls[0][-1], 'GetCurrentState')

    def test_performance_uses_cachyos_utility_or_available_gamemode(self):
        available = lambda tool: tool
        self.assertEqual(session.performance('ID="cachyos"\nID_LIKE=arch', available), 'game-performance')
        self.assertEqual(session.performance('ID=arch\nID_LIKE=cachyos', available), 'powerprofilesctl')
        self.assertIsNone(session.performance('ID=ubuntu', lambda _: None))
        self.assertEqual(session.performance('ID=cachyos', lambda t: t if t == 'gamemoderun' else None), 'gamemoderun')


class SelectionTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix='ferestre-session-policy-')
        self.root = Path(self.directory.name)
        self.runtime = self.root / 'runtime'
        self.runtime.mkdir()
        write(self.runtime / 'proton', '#!/bin/sh\n# PROTON_ENABLE_WAYLAND\n')

    def tearDown(self):
        self.directory.cleanup()

    def driver(self, hdr=True):
        path = self.runtime / 'files/lib/wine/x86_64-unix/winewayland.so'
        write(path, 'wp_color_manager_v1' if hdr else 'basic Wayland')
        write(self.runtime / 'files/lib/wine/x86_64-windows/winewayland.drv', 'driver')
        write(self.runtime / 'files/share/default_pfx/drive_c/windows/system32/winewayland.drv', 'driver')

    def test_driver_presence_and_desktop_hdr_do_not_qualify_a_game_for_wayland(self):
        self.driver()
        original = dict(WAYLAND, DISPLAY=':0', PROTON_ENABLE_WAYLAND='1',
                        PROTON_ENABLE_HDR='1', DXVK_HDR='1')
        env, nested, native = session.selection(original, self.runtime, HDR, True)
        self.assertFalse(native)
        self.assertFalse(nested)
        self.assertEqual(env['DISPLAY'], ':0')
        for key in ('PROTON_ENABLE_WAYLAND', 'PROTON_ENABLE_HDR', 'DXVK_HDR'):
            self.assertEqual(env[key], '0')
        self.assertEqual(original['PROTON_ENABLE_WAYLAND'], '1')
        self.assertIn('winewayland.drv=d', env['WINEDLLOVERRIDES'])

    def test_compatibility_cannot_fall_through_to_wayland_without_an_x_display(self):
        self.driver()
        env, _, native = session.selection(dict(WAYLAND,
            WINEDLLOVERRIDES='GameInput=n,b;winex11.drv,winewayland.drv=b;d3d12=n'),
            self.runtime, HDR, False)
        self.assertFalse(native)
        self.assertIn('winewayland.drv=d', env['WINEDLLOVERRIDES'])
        self.assertIn('winex11.drv=b', env['WINEDLLOVERRIDES'])
        self.assertIn('GameInput=n,b', env['WINEDLLOVERRIDES'])
        self.assertIn('d3d12=n', env['WINEDLLOVERRIDES'])
        self.assertNotIn('DISPLAY', env)

    def test_automatic_mode_overrides_unsafe_proton_user_settings_only_for_the_child(self):
        self.driver()
        settings = self.runtime / 'user_settings.py'
        for value in ("'1'", "str(1)"):
            with self.subTest(value=value):
                text = ("user_settings={'PROTON_USE_WAYLAND':" + value + ", 'PROTON_USE_HDR':" + value
                        + ", 'WINE_GRAPHICS_DRIVER': ''.join(['way', 'land'])}")
                write(settings, text)
                env, _, native = session.selection(dict(WAYLAND, DISPLAY=':0'), self.runtime, HDR, False)
                self.assertFalse(native)
                self.assertEqual(env['PROTON_USE_WAYLAND'], '0')
                self.assertEqual(env['PROTON_USE_HDR'], '0')
                self.assertEqual(env['WINE_GRAPHICS_DRIVER'], 'x11')
                self.assertEqual(settings.read_text(), text)

    def test_explicit_gamescope_can_use_hdr_even_when_a_native_driver_exists(self):
        self.driver()
        env, nested, native = session.selection(dict(WAYLAND, DISPLAY=':0',
            PROTON_ENABLE_WAYLAND='1', FERESTRE_GAMESCOPE='1'), self.runtime, HDR, True)
        self.assertFalse(native)
        self.assertTrue(nested)
        self.assertEqual(env['PROTON_ENABLE_WAYLAND'], '0')
        self.assertEqual(env['DXVK_HDR'], '1')

    def test_incomplete_wayland_prefix_template_keeps_the_regular_display(self):
        self.driver()
        (self.runtime / 'files/share/default_pfx/drive_c/windows/system32/winewayland.drv').unlink()
        env, nested, native = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, HDR, True)
        self.assertFalse(native); self.assertFalse(nested)
        self.assertEqual(env['WAYLAND_DISPLAY'], WAYLAND['WAYLAND_DISPLAY'])
        self.assertNotIn('PROTON_USE_XALIA', env)

    def test_capable_runtime_gets_wayland_hdr_and_compositor_refresh(self):
        self.driver()
        env, nested, native = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, HDR, True)
        self.assertFalse(nested); self.assertTrue(native)
        for key in ('PROTON_ENABLE_WAYLAND', 'PROTON_ENABLE_HDR', 'DXVK_HDR'):
            self.assertEqual(env[key], '1')
        self.assertEqual(env['FERESTRE_DESKTOP_MODE'], '7680x2160@240.000000')

    def test_a_window_for_a_kept_game_is_native_and_turns_no_hdr_on(self):
        self.driver()
        kept = dict(WAYLAND, FERESTRE_KEPT_WINDOW='1')
        env, nested, native = session.selection(kept, self.runtime, HDR, True)
        self.assertTrue(native); self.assertFalse(nested)
        self.assertNotIn('PROTON_ENABLE_HDR', env)
        self.assertNotIn('DXVK_HDR', env)
        env, _, _ = session.selection(dict(kept, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, HDR, True)
        self.assertEqual(env['DXVK_HDR'], '1')
        env, _, _ = session.selection(dict(kept, DXVK_HDR='1'), self.runtime, HDR, True)
        self.assertEqual(env['DXVK_HDR'], '1')

    def test_old_runtime_can_opt_into_hdr_compositor(self):
        env, nested, native = session.selection(dict(WAYLAND, FERESTRE_GAMESCOPE='1'), self.runtime, HDR, True)
        self.assertTrue(nested); self.assertFalse(native)
        self.assertNotIn('PROTON_ENABLE_WAYLAND', env)
        self.assertEqual(env['DXVK_HDR'], '1')

    def test_wayland_flag_on_a_runtime_without_the_driver_still_allows_hdr_fallback(self):
        env, nested, native = session.selection(dict(WAYLAND, PROTON_ENABLE_WAYLAND='1', FERESTRE_GAMESCOPE='1'), self.runtime, HDR, True)
        self.assertTrue(nested); self.assertFalse(native)
        self.assertEqual(env['PROTON_ENABLE_WAYLAND'], '0')
        self.assertEqual(env['DXVK_HDR'], '1')

    def test_missing_wayland_driver_never_wraps_a_normal_launch(self):
        env, nested, native = session.selection(WAYLAND, self.runtime, HDR, True)
        self.assertFalse(nested); self.assertFalse(native)
        self.assertNotIn('DXVK_HDR', env)
        self.assertEqual(env['WAYLAND_DISPLAY'], WAYLAND['WAYLAND_DISPLAY'])
        self.assertEqual(env['FERESTRE_DESKTOP_MODE'], '7680x2160@240.000000')

    def test_host_vulkan_handles_hdr_without_protocol_markers_in_wine(self):
        self.driver(hdr=False)
        env, nested, native = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, HDR, True)
        self.assertTrue(native); self.assertFalse(nested)
        self.assertEqual(env['DXVK_HDR'], '1')

    def test_scaled_desktop_requires_fractional_scaling_in_the_driver(self):
        self.driver(hdr=False)
        env, nested, native = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, dict(HDR, scale=1.5), True)
        self.assertFalse(native); self.assertFalse(nested)
        self.assertNotIn('PROTON_ENABLE_WAYLAND', env)
        self.assertNotIn('DXVK_HDR', env)
        driver = self.runtime / 'files/lib/wine/x86_64-unix/winewayland.so'
        write(driver, 'wp_fractional_scale_manager_v1')
        env, nested, native = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, dict(HDR, scale=1.5), True)
        self.assertTrue(native); self.assertFalse(nested)
        self.assertEqual(env['DXVK_HDR'], '1')

    def test_native_defaults_keep_game_overrides_and_disable_incompatible_helpers(self):
        self.driver(hdr=False)
        write(self.runtime / 'proton', '#!/bin/sh\n# legacy runtime\n')
        env, _, native = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1', WINEDLLOVERRIDES='GameInput=b'), self.runtime, HDR, True)
        self.assertTrue(native)
        self.assertIn('GameInput=b', env['WINEDLLOVERRIDES'])
        self.assertIn('winex11.drv=d', env['WINEDLLOVERRIDES'])
        self.assertIn('winewayland.drv=b', env['WINEDLLOVERRIDES'])
        self.assertEqual(env['PROTON_USE_XALIA'], '0')
        self.assertEqual(env['WINE_DISABLE_FULLSCREEN_HACK'], '1')
        self.assertNotIn('DISPLAY', env)

    def test_native_settings_respect_user_helpers_and_driver_modes(self):
        self.driver()
        write(self.runtime / 'proton', '#!/bin/sh\n# legacy runtime\n')
        write(self.runtime / 'user_settings.py', "user_settings={'PROTON_USE_XALIA':'1', 'WINEDLLOVERRIDES':'GameInput=n,b;winewayland.drv=n,b'}")
        env, _, _ = session.selection(dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1'), self.runtime, HDR, True)
        self.assertNotIn('PROTON_USE_XALIA', env)
        self.assertIn('GameInput=n,b', env['WINEDLLOVERRIDES'])
        self.assertIn('winewayland.drv=n,b', env['WINEDLLOVERRIDES'])
        self.assertNotIn('winewayland.drv=b', env['WINEDLLOVERRIDES'])

    def test_missing_runtime_and_compositor_keep_existing_graphics_settings(self):
        env, nested, native = session.selection(WAYLAND, self.runtime, HDR, False)
        self.assertFalse(nested); self.assertFalse(native)
        self.assertNotIn('DXVK_HDR', env)
        self.assertNotIn('PROTON_ENABLE_WAYLAND', env)

    def test_sdr_and_explicit_hdr_opt_out_do_not_force_hdr(self):
        self.driver()
        for key in ('PROTON_ENABLE_HDR', 'PROTON_USE_HDR', 'DXVK_HDR'):
            env, nested, _ = session.selection(dict(WAYLAND, **{key: '0'}), self.runtime, HDR, True)
            self.assertEqual(env[key], '0'); self.assertFalse(nested)
            self.assertNotEqual(env.get('DXVK_HDR'), '1')
        env, nested, _ = session.selection(WAYLAND, self.runtime, dict(HDR, hdr=False), True)
        self.assertNotIn('DXVK_HDR', env); self.assertFalse(nested)

    def test_explicit_driver_and_proton_settings_are_preserved(self):
        self.driver()
        env, _, native = session.selection(dict(WAYLAND, WINE_GRAPHICS_DRIVER='x11'), self.runtime, dict(HDR, hdr=False), True)
        self.assertFalse(native); self.assertEqual(env['WINE_GRAPHICS_DRIVER'], 'x11')
        write(self.runtime / 'user_settings.py', "user_settings = {'PROTON_ENABLE_WAYLAND':'0', 'PROTON_ENABLE_HDR':'0'}\n")
        env, nested, native = session.selection(WAYLAND, self.runtime, HDR, True)
        self.assertFalse(native); self.assertFalse(nested)
        self.assertEqual(env['PROTON_ENABLE_WAYLAND'], '0')
        self.assertEqual(env['PROTON_ENABLE_HDR'], '0')

    def test_user_settings_are_never_executed_by_detection(self):
        marker = self.root / 'executed'
        write(self.runtime / 'user_settings.py', f"open({str(marker)!r}, 'w').write('bad')\nuser_settings={{'DXVK_HDR':'0'}}\n")
        self.assertEqual(session.preferences(self.runtime)['DXVK_HDR'], '0')
        self.assertFalse(marker.exists())

    def test_scaled_gamescope_uses_the_same_canvas_on_larger_displays(self):
        env = dict(WAYLAND, DISPLAY=':0', FERESTRE_GAMESCOPE_RESOLUTION='1280x720')
        for width, height, scaled in ((1024, 768, False), (1920, 1080, False),
                                      (2560, 1440, True), (3840, 2160, True),
                                      (3440, 1440, True), (7680, 2160, True)):
            with self.subTest(width=width, height=height):
                screen = dict(HDR, width=width, height=height)
                chosen, nested, _ = session.selection(env, self.runtime, screen, True)
                self.assertEqual(nested, scaled)
                self.assertNotEqual(chosen.get('DXVK_HDR'), '1')

    def test_a_resolution_of_another_shape_than_the_screen_uses_gamescope(self):
        for chosen, width, height, nested in (
                ('2560x1440', 3440, 1440, True), ('3840x2160', 7680, 2160, True),
                ('1920x1080', 1920, 1200, True), ('1440x1080', 1920, 1080, True),
                ('2560x1440', 3840, 1600, True), ('1920x1080', 2560, 1080, True),
                # The screen's own resolution, one of its shape that is hardly
                # smaller, one within 2 % of it, and one too large for it.
                ('3440x1440', 3440, 1440, False), ('2560x1440', 3840, 2160, False),
                ('2560x1080', 3440, 1440, False), ('3840x2160', 3440, 1440, False),
                ('2560x1440', 2560, 1080, False), ('3840x2160', 5120, 1440, False),
                # What the recipe for Fallout sets.
                ('1280x720', 1680, 1050, False), ('1280x720', 1280, 800, False)):
            with self.subTest(chosen=chosen, width=width, height=height):
                env = dict(WAYLAND, DISPLAY=':0', FERESTRE_GAMESCOPE_RESOLUTION=chosen)
                screen = dict(HDR, width=width, height=height)
                self.assertEqual(session.selection(env, self.runtime, screen, True)[1], nested)

    def test_a_chosen_size_with_use_gamescope_wins_over_native_wayland(self):
        self.driver()
        native = dict(WAYLAND, DISPLAY=':0', FERESTRE_NATIVE_WAYLAND='1', FERESTRE_GAMESCOPE_RESOLUTION='3840x2160')
        wide, asked = dict(HDR, width=7680, height=2160), dict(native, FERESTRE_GAMESCOPE='1')
        for name, env, screen, available, expected in (
                ('size alone', native, wide, True, (False, True)),
                ('size and Use Gamescope', asked, wide, True, (True, False)),
                ('Use Gamescope alone', {k: v for k, v in asked.items() if k != 'FERESTRE_GAMESCOPE_RESOLUTION'},
                 wide, True, (False, True)),
                ('a size that does not apply', asked, dict(HDR, width=3440, height=1440), True, (False, True)),
                ('no Gamescope', asked, wide, False, (False, True)),
                ('1280x720 on a small screen', dict(asked, FERESTRE_GAMESCOPE_RESOLUTION='1280x720'),
                 dict(HDR, width=1680, height=1050), True, (True, False))):
            with self.subTest(name):
                chosen, *paths = session.selection(env, self.runtime, screen, available)
                self.assertEqual(tuple(paths), expected)
                self.assertEqual(chosen['DXVK_HDR'], '1')
                self.assertEqual(session.unused_resolution(env, screen, available, paths[1]) is None, paths[0])

    def test_no_recipe_asks_for_gamescope(self):
        """FERESTRE_GAMESCOPE=1 is taken for the player's choice."""
        for recipe in (Path(__file__).parents[1] / 'titles').glob('*.toml'):
            self.assertNotRegex(recipe.read_text(), r'FERESTRE_GAMESCOPE\s*=\s*[\'"]1', recipe.name)

    def test_scaled_gamescope_has_hdr_where_gamescope_is_asked_for(self):
        env = dict(WAYLAND, DISPLAY=':0', FERESTRE_GAMESCOPE='1', FERESTRE_GAMESCOPE_RESOLUTION='3840x2160')
        screen = dict(HDR, width=7680, height=2160)
        chosen, nested, _ = session.selection(env, self.runtime, screen, True)
        self.assertTrue(nested)
        self.assertEqual(chosen['DXVK_HDR'], '1')
        for settings, screen in ((dict(env, PROTON_ENABLE_HDR='0'), screen), (env, dict(screen, hdr=False))):
            chosen, nested, _ = session.selection(settings, self.runtime, screen, True)
            self.assertTrue(nested)
            self.assertNotEqual(chosen.get('DXVK_HDR'), '1')

    def test_the_log_says_why_a_chosen_size_is_not_used(self):
        env = dict(WAYLAND, FERESTRE_GAMESCOPE_RESOLUTION='2560x1440')
        wide = dict(HDR, width=3440, height=1440)
        for settings, screen, available, native, reason in (
                ({}, dict(HDR, width=3840), True, False, r'fit the screen \(\d+x\d+\)'), ({}, None, True, False, 'not known'),
                (dict(FERESTRE_GAMESCOPE='0'), wide, True, False, 'Never use'),
                (dict(GAMESCOPE_WAYLAND_DISPLAY='nested'), wide, True, False, 'already'),
                ({}, wide, False, False, 'not installed'), ({}, wide, True, True, 'Native Wayland is on')):
            with self.subTest(reason):
                self.assertRegex(session.unused_resolution(dict(env, **settings), screen, available, native), reason)

    def test_scaled_gamescope_can_be_disabled_or_unavailable(self):
        env = dict(WAYLAND, DISPLAY=':0', FERESTRE_GAMESCOPE_RESOLUTION='1280x720')
        for settings, present in ((env, False), (dict(env, FERESTRE_GAMESCOPE='0'), True),
                                  (dict(env, GAMESCOPE_WAYLAND_DISPLAY='nested'), True)):
            with self.subTest(settings=settings, present=present):
                _, nested, _ = session.selection(settings, self.runtime, HDR, present)
                self.assertFalse(nested)

    def test_xrandr_output_prefers_the_active_primary_monitor(self):
        lines = ("DP-1 connected 1920x1080+0+0\n"
                 "DP-2 connected primary 3440x1440+1920+0\n"
                 "HDMI-1 connected\n")
        screen = session.xrandr_display(lines)
        self.assertEqual((screen['width'], screen['height']), (3440, 1440))
        self.assertFalse(screen['hdr'])

    def test_existing_gamescope_session_is_not_nested(self):
        self.driver()
        env, nested, native = session.selection(dict(WAYLAND, GAMESCOPE_WAYLAND_DISPLAY='existing'), self.runtime, HDR, True)
        self.assertFalse(nested); self.assertFalse(native)
        self.assertNotIn('PROTON_ENABLE_WAYLAND', env)


class SessionProcessTests(unittest.TestCase):
    def test_shim_enables_the_session_once_and_preserves_the_licensed_image(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-shim-session-') as directory:
            root = Path(directory)
            runtime = root / 'runtime'
            write(runtime / 'proton', f'#!{sys.executable}\nimport os,sys\nfrom pathlib import Path\n'
                  "if sys.argv[1:3]==['run','reg']:sys.exit(0)\n"
                  "assert os.environ['FERESTRE_DESKTOP_SESSION_READY']=='1'\n"
                  "assert os.environ['PROTON_ENABLE_WAYLAND']=='0'\n"
                  "assert os.environ['DXVK_HDR']=='0'\n"
                  "Path(os.environ['RECEIPT']).write_bytes(os.pread(int(os.environ['IMAGE_FD']),14,0))\n")
            fd = os.memfd_create('licensed-shim-fixture', 0)
            try:
                os.write(fd, b'licensed-image')
                env = dict(os.environ, PROTON_DIR=str(runtime), XODUS_PROTON_DIR=str(runtime),
                           XODUS_GAMES_DIR=str(root / 'games'), STEAM_COMPAT_DATA_PATH=str(root / 'prefix'),
                           FERESTRE_DESKTOP_INTEGRATION='1', FERESTRE_PERFORMANCE_READY='1',
                           XDG_SESSION_TYPE='x11', IMAGE_FD=str(fd),
                           PROTON_ENABLE_WAYLAND='1', DXVK_HDR='1',
                           WINE_DLL_FILE_MAP=f'Game With Spaces.exe={fd}', RECEIPT=str(root / 'receipt'),
                           PROTON_DISABLE_HIDRAW='')
                env.pop('FERESTRE_IMAGE_VIEW', None)
                env.pop('FERESTRE_DESKTOP_SESSION_READY', None)
                subprocess.run([str(SCRIPT.with_name('proton-wine-shim.sh')), 'Game With Spaces.exe'],
                               env=env, pass_fds=(fd,), check=True, timeout=10)
                self.assertEqual((root / 'receipt').read_bytes(), b'licensed-image')
            finally:
                os.close(fd)

    def test_full_hdr_compositor_session_keeps_the_image_descriptor(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-hdr-session-') as directory:
            root = Path(directory)
            write(root / 'bin/kscreen-doctor', f'#!{sys.executable}\nimport json\nprint(json.dumps(' +
                  repr({'outputs': [{'enabled': True, 'hdr': True, 'currentModeId': '1', 'modes': [
                      {'id': '1', 'refreshRate': 240, 'size': {'width': 7680, 'height': 2160}}]}]}) + '))\n')
            write(root / 'bin/gamescope', f'#!{sys.executable}\nimport os,sys\n'
                  "os.closerange(3,1024)\nos.environ['DISPLAY']=':nested-fixture'\n"
                  "os.environ['GAMESCOPE_WAYLAND_DISPLAY']='nested'\n"
                  "args=sys.argv[sys.argv.index('--')+1:];os.execv(args[0],args)\n")
            fd = os.memfd_create('licensed-hdr-fixture', 0)
            try:
                os.write(fd, b'licensed-image')
                env = dict(os.environ, **WAYLAND, FERESTRE_PERFORMANCE_READY='1', FERESTRE_GAMESCOPE='1', WAYLAND_SOCKET='999',
                           PROTON_DIR=str(root / 'runtime'), IMAGE_FD=str(fd),
                           WINE_DLL_FILE_MAP=f'Game.exe={fd}', RECEIPT=str(root / 'receipt'),
                           PATH=str(root / 'bin') + ':' + os.environ['PATH'])
                code = ("import os,json;from pathlib import Path;"
                        "assert os.environ['DISPLAY']==':nested-fixture';"
                        "assert os.environ['WAYLAND_DISPLAY']==os.environ['GAMESCOPE_WAYLAND_DISPLAY']=='nested';"
                        "assert 'WAYLAND_SOCKET' not in os.environ;"
                        "assert os.environ['DXVK_HDR']=='1';"
                        "assert os.environ['ENABLE_GAMESCOPE_WSI']=='1';"
                        "Path(os.environ['RECEIPT']).write_bytes(os.pread(int(os.environ['IMAGE_FD']),14,0))")
                subprocess.run([sys.executable, str(SCRIPT), '--', sys.executable, '-c', code],
                               env=env, pass_fds=(fd,), check=True, timeout=15)
                self.assertEqual((root / 'receipt').read_bytes(), b'licensed-image')
            finally:
                os.close(fd)

    def test_the_bar_is_told_of_a_game_without_an_x11_window(self):
        """The in-game bar finds games by their X11 windows. One on Wine's
        Wayland driver, or in a Gamescope that is itself a Wayland window, has
        none."""
        native = dict(WAYLAND, FERESTRE_NATIVE_WAYLAND='1')
        scaled = dict(WAYLAND, FERESTRE_GAMESCOPE_RESOLUTION='1280x720')
        x11 = dict(FERESTRE_GAMESCOPE_RESOLUTION='1280x720', XDG_SESSION_TYPE='x11', DISPLAY=':fixture')
        cases = {
            'native': (native, True, True),
            'native, with a runtime that cannot': (native, False, False),
            'compatibility': (WAYLAND, True, False),
            'in Gamescope': (scaled, True, True),
            'in Gamescope, which does not start': (dict(scaled, BROKEN='1'), True, False),
            'in Gamescope on X11': (x11, True, False),
            'in Gamescope on X11, where Wayland is asked for': (dict(x11, FERESTRE_NATIVE_WAYLAND='1'), True, False),
        }
        for case, (display, driver, expected) in cases.items():
            with self.subTest(case), tempfile.TemporaryDirectory(prefix='ferestre-bar-session-') as directory:
                root = Path(directory)
                runtime, bar = root / 'runtime', root / 'bar'
                bar.mkdir()
                write(runtime / 'proton', '#!/bin/sh\n# PROTON_ENABLE_WAYLAND\n')
                if driver:
                    write(runtime / 'files/lib/wine/x86_64-unix/winewayland.so', 'driver')
                    write(runtime / 'files/lib/wine/x86_64-windows/winewayland.drv', 'driver')
                    write(runtime / 'files/share/default_pfx/drive_c/windows/system32/winewayland.drv', 'driver')
                write(root / 'bin/kscreen-doctor', f'#!{sys.executable}\nimport json\nprint(json.dumps(' +
                      repr({'outputs': [{'enabled': True, 'hdr': False, 'currentModeId': '1', 'modes': [
                          {'id': '1', 'refreshRate': 60, 'size': {'width': 3840, 'height': 2160}}]}]}) + '))\n')
                write(root / 'bin/xrandr', '#!/bin/sh\necho "DP-1 connected primary 3840x2160+0+0"\n')
                write(root / 'bin/gamescope', f'#!{sys.executable}\nimport os,sys\nfrom pathlib import Path\n'
                      "if os.environ.get('BROKEN'): sys.exit(1)\n"
                      "Path(os.environ['RECEIPT']).write_text(sys.argv[2])\n"
                      "os.environ['DISPLAY']=':nested';os.environ['GAMESCOPE_WAYLAND_DISPLAY']='nested'\n"
                      "args=sys.argv[sys.argv.index('--')+1:];os.execv(args[0],args)\n")
                env = {k: v for k, v in os.environ.items() if k not in (*session.DISPLAY_ENV, *session.FLAGS)}
                env.update(display, FERESTRE_PERFORMANCE_READY='1', PROTON_DIR=str(runtime),
                           FERESTRE_BAR_DIR=str(bar), RECEIPT=str(root / 'backend'),
                           PATH=str(root / 'bin') + ':' + os.environ['PATH'])
                # The game sees it: the launch knows before there is a window.
                code = ("import os,sys;"
                        "sys.exit(10 + os.path.exists(os.environ['FERESTRE_BAR_DIR'] + '/wayland'))")
                result = subprocess.run([sys.executable, str(SCRIPT), '--', sys.executable, '-c', code],
                                        env=env, capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 10 + expected, result.stderr)
                if 'Gamescope' in case and 'not start' not in case:
                    backend = 'sdl' if 'X11' in case else 'wayland'
                    self.assertEqual((root / 'backend').read_text(), backend)
                # A bar that is off has no folder, and one that is gone is no
                # reason not to start.
                env['FERESTRE_BAR_DIR'] = str(root / 'gone')
                result = subprocess.run([sys.executable, str(SCRIPT), '--', 'true'],
                                        env=env, capture_output=True, text=True, timeout=30)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_the_bar_is_told_whose_window_it_is(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-session-bar-') as directory:
            env = {'FERESTRE_BAR_DIR': directory}
            session.no_x11_window(env)
            self.assertEqual((Path(directory) / 'wayland').read_text(), '')
            session.no_x11_window(env, os.getpid())
            started = Path('/proc/self/stat').read_text().rsplit(')', 1)[1].split()[19]
            self.assertEqual((Path(directory) / 'wayland').read_text(), f'{os.getpid()} {started}')
            # A process whose environment is not for this user, as that of a
            # Gamescope with file capabilities.
            gone = subprocess.Popen(['true'])
            gone.wait()
            session.no_x11_window(env, gone.pid)
            self.assertEqual((Path(directory) / 'wayland').read_text(), 'hidden')

    def test_inherited_images_and_stop_channel_survive_game_session(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-session-fds-') as directory:
            root = Path(directory)
            fd = os.memfd_create('licensed-fixture', 0)
            first, second = socket.socketpair()
            try:
                os.write(fd, b'licensed-image')
                os.set_inheritable(first.fileno(), True)
                second.sendall(b'stop-channel')
                code = ("import os,socket,json;from pathlib import Path;"
                        "a=os.pread(int(os.environ['IMAGE_FD']),14,0).decode();"
                        "s=socket.socket(fileno=int(os.environ['FERESTRE_STOP_FD']));"
                        "b=s.recv(12).decode();Path(os.environ['RECEIPT']).write_text(json.dumps([a,b]))")
                env = dict(os.environ, FERESTRE_PERFORMANCE_READY='1', XDG_SESSION_TYPE='x11',
                           IMAGE_FD=str(fd), FERESTRE_STOP_FD=str(first.fileno()),
                           WINE_DLL_FILE_MAP=f'Game.exe={fd}', RECEIPT=str(root / 'receipt'))
                subprocess.run([sys.executable, str(SCRIPT), '--', sys.executable, '-c', code],
                               env=env, pass_fds=(fd, first.fileno()), check=True, timeout=10)
                self.assertEqual(json.loads((root / 'receipt').read_text()), ['licensed-image', 'stop-channel'])
            finally:
                os.close(fd); first.close(); second.close()

    def test_top_level_session_holds_performance_even_without_desktop_integration(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-profile-only-') as directory:
            root = Path(directory)
            write(root / 'game-performance', f'#!{sys.executable}\nimport os,sys\nfrom pathlib import Path\n'
                  "active=Path(os.environ['ACTIVE']);active.touch()\n"
                  "print('ferestre-performance-ready',flush=True)\nsys.stdin.buffer.read()\n"
                  "active.unlink()\n")
            active = root / 'active'
            env = dict(os.environ, PATH=str(root), ACTIVE=str(active),
                       FERESTRE_DESKTOP_INTEGRATION='0', FERESTRE_PERFORMANCE='0')
            env.pop('FERESTRE_PERFORMANCE_READY', None)
            code = ("import os;from pathlib import Path;"
                    "assert Path(os.environ['ACTIVE']).is_file();"
                    "assert 'FERESTRE_DESKTOP_SESSION_READY' not in os.environ;"
                    "raise SystemExit(42)")
            (root / 'powerprofilesctl').symlink_to(root / 'game-performance')
            result = subprocess.run([sys.executable, str(SCRIPT), '--performance-only', '--',
                                     sys.executable, '-c', code],
                                    env=env, capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 42, result.stderr)
            self.assertFalse(active.exists())

    def test_steam_session_observes_only_the_requested_title(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-steam-session-') as directory:
            root = Path(directory)
            def process(pid, args):
                proc = root / str(pid)
                proc.mkdir()
                (proc / 'cmdline').write_bytes(b'\0'.join(args) + b'\0')
                return proc
            process(123, [b'/usr/bin/steam', b'-applaunch', b'1234'])
            process(124, [b'/steam/steamrt64/reaper', b'SteamLaunch', b'AppId=12345'])
            self.assertFalse(session.steam_title_running(1234, root))
            target = process(125, [b'/steam/debian-installation/reaper',
                                   b'SteamLaunch', b'AppId=1234', b'--', b'game'])
            self.assertTrue(session.steam_title_running(1234, root))
            (target / 'cmdline').unlink()
            self.assertFalse(session.steam_title_running(1234, root))

    def test_profile_hold_releases_and_does_not_receive_private_descriptors(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-performance-') as directory:
            root = Path(directory)
            fd = os.memfd_create('private-image', 0)
            tool = root / 'game-performance'
            write(tool, f'#!{sys.executable}\nimport os,sys\nfrom pathlib import Path\n'
                  "try:os.fstat(int(os.environ['PRIVATE_FD']));sys.exit(7)\n"
                  "except OSError:pass\n"
                  "print('ferestre-performance-ready',flush=True)\nsys.stdin.buffer.read()\n"
                  "Path(os.environ['RELEASED']).write_text('released')\n")
            hold = session.PerformanceHold()
            try:
                env = dict(os.environ, PATH=str(root) + ':' + os.environ['PATH'],
                           PRIVATE_FD=str(fd), RELEASED=str(root / 'released'))
                self.assertTrue(hold.start(env))
                process = hold.process
                self.assertIsNone(process.poll())
                hold.close()
                self.assertEqual(process.returncode, 0)
                self.assertEqual((root / 'released').read_text(), 'released')
            finally:
                hold.close(); os.close(fd)

    def test_the_profile_is_let_go_of_while_the_game_is_suspended(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-suspended-') as directory:
            scope = Path(directory)
            events = scope / 'cgroup.events'
            events.write_text('populated 1\nfrozen 0\n')
            child = subprocess.Popen(['sleep', '60'])
            did = []
            hold = type('Hold', (), {'close': lambda self: did.append('released')})()
            groups = {os.getpid(): '/own', child.pid: str(scope)}
            with patch.object(session, 'cgroup_of', groups.get), \
                    patch.object(session, 'start_performance', lambda hold, env: did.append('held')):
                follower = threading.Thread(target=session.follow_scope, args=(child, hold, {}))
                follower.start()
                try:
                    # A plain file is read once a second: no kernel says it changed.
                    for state, expected in (('frozen 1', ['released']), ('frozen 0', ['released', 'held'])):
                        time.sleep(.3)
                        events.write_text('populated 1\n' + state + '\n')
                        deadline = time.monotonic() + 5
                        while did != expected and time.monotonic() < deadline:
                            time.sleep(.05)
                        self.assertEqual(did, expected)
                finally:
                    child.kill(); child.wait(); follower.join(5)
                self.assertFalse(follower.is_alive())

    def test_a_signal_always_reaches_a_game_that_can_be_suspended(self):
        """A thread beside the one that waits took some of them, and the game
        was never told. The kernel chooses, so there must be only one."""
        driver = """
import importlib.util, os, sys, types
spec = importlib.util.spec_from_file_location('session', sys.argv[1])
session = importlib.util.module_from_spec(spec); spec.loader.exec_module(session)
session.start_performance = lambda hold, env: setattr(hold, 'process', hold.process or object())
session.PerformanceHold = lambda: types.SimpleNamespace(process=None, close=lambda: None)
session.cgroup_of = lambda pid: '/own' if pid == os.getpid() else sys.argv[2]
raise SystemExit(session.run(sys.argv[3:], dict(os.environ, FERESTRE_GAME_SCOPE='["env"]'), None, True))
"""
        game = "trap 'exit 7' TERM; echo ready; i=0; while [ $i -lt 600 ]; do sleep .02; i=$((i+1)); done"
        with tempfile.TemporaryDirectory(prefix='ferestre-signals-') as directory:
            events = Path(directory) / 'cgroup.events'
            for number in range(10):
                events.write_text('populated 1\nfrozen 1\n')
                process = subprocess.Popen([sys.executable, '-c', driver, str(SCRIPT), directory, 'sh', '-c', game],
                                           stdout=subprocess.PIPE, text=True)
                try:
                    self.assertEqual(process.stdout.readline(), 'ready\n')
                    if number == 0:
                        time.sleep(.5)
                        self.assertEqual(len(os.listdir(f'/proc/{process.pid}/task')), 1)
                    events.write_text('populated 1\nfrozen 0\n')
                    process.send_signal(signal.SIGTERM)
                    self.assertEqual(process.wait(10), 7)
                finally:
                    process.kill(); process.wait(); process.stdout.close()

    def test_the_games_scope_goes_round_the_command_and_not_to_the_game(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-scope-') as directory:
            root = Path(directory)
            write(root / 'in-scope', '#!/bin/sh\nshift\nIN_SCOPE=1 exec "$@"\n')
            env = dict(os.environ, FERESTRE_PERFORMANCE='0', FERESTRE_DESKTOP_INTEGRATION='0',
                       FERESTRE_GAME_SCOPE=json.dumps([str(root / 'in-scope'), '--']))
            code = "import os;print(os.environ.get('IN_SCOPE'), os.environ.get('FERESTRE_GAME_SCOPE'))"
            result = subprocess.run([sys.executable, str(SCRIPT), '--performance-only', '--',
                                     sys.executable, '-c', code], env=env, capture_output=True, text=True, timeout=10)
            self.assertEqual(result.stdout, '1 None\n', result.stderr)

    def test_partial_profile_output_cannot_stall_game_start_indefinitely(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-profile-timeout-') as directory:
            root = Path(directory)
            write(root / 'game-performance', f'#!{sys.executable}\nimport sys\n'
                  "sys.stdout.write('starting');sys.stdout.flush();sys.stdin.buffer.read()\n")
            hold = session.PerformanceHold()
            try:
                started = time.monotonic()
                self.assertFalse(hold.start(dict(os.environ, PATH=str(root) + ':' + os.environ['PATH'])))
                self.assertLess(time.monotonic() - started, 5)
                self.assertIsNone(hold.process)
            finally:
                hold.close()

    def test_scaled_compositor_requests_fullscreen_and_keeps_a_fixed_render_size(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-scaled-compositor-') as directory:
            root = Path(directory)
            fake = root / 'gamescope'
            write(fake, f'#!{sys.executable}\nimport os,sys\n'
                  "assert sys.argv[1:12] == ['--backend','wayland','-f','-w','1280','-h','720','-S','fit','-F','linear']\n"
                  "assert '--force-windows-fullscreen' not in sys.argv and '--hdr-enabled' not in sys.argv\n"
                  "assert 'WINE_DLL_FILE_MAP' not in os.environ\n"
                  "assert 'FERESTRE_BAR_FRAMES' not in os.environ\n"
                  "assert os.environ['FERESTRE_BAR_DIR'] == '/run/bar'\n"
                  "os.environ['DISPLAY']=':fixture';os.environ['GAMESCOPE_WAYLAND_DISPLAY']='nested'\n"
                  "args=sys.argv[sys.argv.index('--')+1:];os.execv(args[0],args)\n")
            env = dict(os.environ, PATH=str(root) + ':' + os.environ['PATH'],
                       WAYLAND_DISPLAY='fixture-parent', FERESTRE_GAMESCOPE_RESOLUTION='1280x720',
                       WINE_DLL_FILE_MAP='Game.exe=200', FERESTRE_BAR_FRAMES='1',
                       FERESTRE_BAR_DIR='/run/bar')
            hold = session.GamescopeHold()
            try:
                nested = hold.start(env, dict(HDR, width=3840, height=2160))
                self.assertIsNotNone(nested)
                self.assertEqual(nested['DISPLAY'], ':fixture')
                self.assertEqual(nested['WINE_DLL_FILE_MAP'], 'Game.exe=200')
                # The game itself is measured.
                self.assertEqual(nested['FERESTRE_BAR_FRAMES'], '1')
                self.assertEqual(nested['FERESTRE_BAR_DIR'], '/run/bar')
            finally:
                hold.close()

    def test_compositor_keeps_or_stretches_the_shape_of_a_chosen_resolution(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-shape-compositor-') as directory:
            root = Path(directory)
            write(root / 'gamescope', f'#!{sys.executable}\nimport json,os,sys\n'
                  f"json.dump(sys.argv[1:sys.argv.index('--')],open({str(root / 'args')!r},'w'))\n"
                  "os.environ['DISPLAY']=':fixture';os.environ['GAMESCOPE_WAYLAND_DISPLAY']='nested'\n"
                  "args=sys.argv[sys.argv.index('--')+1:];os.execv(args[0],args)\n")
            base = dict(os.environ, PATH=str(root) + ':' + os.environ['PATH'], WAYLAND_DISPLAY='fixture-parent',
                        FERESTRE_GAMESCOPE_RESOLUTION='3840x2160')
            screen = dict(HDR, width=7680, height=2160)
            hdr = dict(FERESTRE_GAMESCOPE='1', DXVK_HDR='1')
            for name, settings, scaler, output in (
                    ('kept', {}, 'fit', None), ('stretched', dict(FERESTRE_STRETCH='1'), 'stretch', None),
                    ('not stretched', dict(FERESTRE_STRETCH='0'), 'fit', None), ('HDR', hdr, 'fit', '7680')):
                with self.subTest(name):
                    hold = session.GamescopeHold()
                    try:
                        self.assertIsNotNone(hold.start(dict(base, **settings), screen))
                    finally:
                        hold.close()
                    args = json.loads((root / 'args').read_text())
                    value = lambda flag: args[args.index(flag) + 1] if flag in args else None
                    self.assertEqual((value('-w'), value('-h'), value('-S'), value('-W')),
                                     ('3840', '2160', scaler, output))
                    self.assertEqual('--hdr-enabled' in args, output is not None)
                    self.assertNotIn('--force-windows-fullscreen', args)

    def test_compositor_handoff_keeps_game_images_outside_its_child(self):
        with tempfile.TemporaryDirectory(prefix='ferestre-compositor-test-') as directory:
            root = Path(directory)
            fake = root / 'gamescope'
            write(fake, f'#!{sys.executable}\nimport os,sys\n'
                  "assert sys.argv[1:5] == ['--backend','wayland','-f','--hdr-enabled']\n"
                  "assert '--force-windows-fullscreen' not in sys.argv\n"
                  "assert 'WINE_DLL_FILE_MAP' not in os.environ\nassert 'FERESTRE_STOP_FD' not in os.environ\n"
                  "os.closerange(3,1024)\nos.environ['DISPLAY']=':fixture'\n"
                  "os.environ['GAMESCOPE_WAYLAND_DISPLAY']='nested'\n"
                  "args=sys.argv[sys.argv.index('--')+1:];os.execv(args[0],args)\n")
            env = dict(os.environ, PATH=str(root) + ':' + os.environ['PATH'],
                       WINE_DLL_FILE_MAP='Game.exe=200', FERESTRE_STOP_FD='201')
            hold = session.GamescopeHold()
            try:
                nested = hold.start(env, HDR)
                self.assertIsNotNone(nested)
                self.assertEqual(nested['DISPLAY'], ':fixture')
                self.assertEqual(nested['WINE_DLL_FILE_MAP'], 'Game.exe=200')
                self.assertEqual(nested['FERESTRE_STOP_FD'], '201')
                self.assertEqual(nested['ENABLE_GAMESCOPE_WSI'], '1')
                process = hold.process; temporary = Path(hold.directory.name)
                self.assertEqual(os.getpgid(process.pid), os.getpgrp())
                hold.close()
                self.assertEqual(process.returncode, 0)
                self.assertFalse(temporary.exists())
            finally:
                hold.close()


if __name__ == '__main__':
    unittest.main()
