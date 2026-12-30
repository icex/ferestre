#!/usr/bin/env python3
"""Desktop-aware game environment, preserving the client's inherited images.

The performance/profile and optional compositor helpers run beside the game.
They must never sit between Xodus and Proton: both powerprofilesctl and
Gamescope close inherited descriptors when starting their command.
"""
import ast
import json
import math
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time


DISPLAY_ENV = ('DISPLAY', 'WAYLAND_DISPLAY', 'XAUTHORITY', 'GAMESCOPE_WAYLAND_DISPLAY')
FLAGS = ('PROTON_ENABLE_WAYLAND', 'PROTON_USE_WAYLAND', 'WINE_GRAPHICS_DRIVER',
         'PROTON_ENABLE_HDR', 'PROTON_USE_HDR', 'DXVK_HDR', 'WINEDLLOVERRIDES',
         'PROTON_USE_XALIA', 'WINE_USE_EGL', 'WINE_DISABLE_FULLSCREEN_HACK')


def output(arguments):
    try:
        result = subprocess.run(arguments, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                timeout=3, close_fds=True, check=False)
        if result.returncode == 0 and len(result.stdout) <= 1024 * 1024:
            return json.loads(result.stdout)
    except (OSError, subprocess.SubprocessError, ValueError):
        pass
    return None


def mode(width, height, refresh, hdr, source, scale=1.0):
    if (isinstance(width, int) and isinstance(height, int)
            and isinstance(refresh, (int, float)) and not isinstance(refresh, bool)
            and 16 <= width <= 32768 and 16 <= height <= 32768
            and math.isfinite(refresh) and 1 <= refresh <= 1000
            and isinstance(scale, (int, float)) and not isinstance(scale, bool)
            and math.isfinite(scale) and 0.25 <= scale <= 8):
        return dict(width=width, height=height, refresh=refresh, hdr=hdr is True,
                    source=source, scale=scale)
    return None


def kde_display(data):
    if not isinstance(data, dict) or not isinstance(data.get('outputs'), list):
        return None
    active = [o for o in data['outputs'] if isinstance(o, dict)
              and o.get('enabled') is True and o.get('connected') is not False]
    active.sort(key=lambda o: not (o.get('priority') == 1 or o.get('primary') is True))
    for monitor in active:
        modes = monitor.get('modes', [])
        if isinstance(modes, dict):
            modes = list(modes.values())
        if not isinstance(modes, list):
            continue
        for current in modes:
            if not isinstance(current, dict) or current.get('id') != monitor.get('currentModeId'):
                continue
            size = current.get('size', {})
            if isinstance(size, dict):
                return mode(size.get('width'), size.get('height'), current.get('refreshRate'),
                            monitor.get('hdr'), 'KDE', monitor.get('scale', 1.0))
    return None


def unvariant(value):
    if isinstance(value, dict):
        if set(value) == {'type', 'data'}:
            return unvariant(value['data'])
        return {k: unvariant(v) for k, v in value.items()}
    if isinstance(value, list):
        return [unvariant(v) for v in value]
    return value


def gnome_display(data):
    data = unvariant(data)
    if not isinstance(data, list) or len(data) != 4:
        return None
    monitors, logical = data[1:3]
    if not isinstance(monitors, list) or not isinstance(logical, list):
        return None
    active = [m for m in logical if isinstance(m, list) and len(m) == 7 and isinstance(m[5], list)]
    active.sort(key=lambda m: m[4] is not True)
    for logical_monitor in active:
        for spec in logical_monitor[5]:
            for monitor in monitors:
                if not isinstance(monitor, list) or len(monitor) != 3 or monitor[0] != spec:
                    continue
                properties = monitor[2]
                if not isinstance(properties, dict) or properties.get('is-for-lease') is True:
                    continue
                if not isinstance(monitor[1], list):
                    continue
                for current in monitor[1]:
                    if (isinstance(current, list) and len(current) == 7
                            and isinstance(current[6], dict) and current[6].get('is-current') is True):
                        return mode(current[1], current[2], current[3],
                                    properties.get('color-mode') == 1, 'GNOME', logical_monitor[2])
    return None


def display(env, query=output):
    if (not env.get('WAYLAND_DISPLAY')
            or env.get('XDG_SESSION_TYPE', 'wayland').lower() != 'wayland'):
        return None
    desktop = (env.get('XDG_CURRENT_DESKTOP', '') + ':' + env.get('DESKTOP_SESSION', '')).lower()
    if 'kde' in desktop or 'plasma' in desktop:
        return kde_display(query(['kscreen-doctor', '-j']))
    if 'gnome' in desktop:
        return gnome_display(query([
            'busctl', '--user', '--json=short', 'call', 'org.gnome.Mutter.DisplayConfig',
            '/org/gnome/Mutter/DisplayConfig', 'org.gnome.Mutter.DisplayConfig', 'GetCurrentState']))
    return None


def xrandr_display(text):
    outputs = re.findall(r"^\S+ connected (primary )?(\d+)x(\d+)[+-]", text, re.M)
    if outputs:
        _, width, height = next((o for o in outputs if o[0]), outputs[0])
        return mode(int(width), int(height), 60, False, 'XRandR')
    return None


def scaled_resolution(env, screen):
    value = env.get('FERESTRE_GAMESCOPE_RESOLUTION', '')
    match = re.fullmatch(r'([1-9]\d{2,3})x([1-9]\d{2,3})', value)
    if not match or screen is None:
        return None
    width, height = map(int, match.groups())
    if not (640 <= width <= 4096 and 480 <= height <= 2160):
        return None
    if 2 * screen['width'] > 3 * width or 2 * screen['height'] > 3 * height:
        return width, height
    # Of another shape than the screen, and not too large for it: 2560x1440 on
    # 3440x1440 or 3840x1600. There is little to scale, but Gamescope keeps the
    # shape of the picture, with black bars, for any runtime. Up to 2 % the
    # runtime fills the screen, too. 1280x720 is what recipes set for readable
    # controls: a screen that is hardly larger does not need that.
    across, down = screen['width'] * height, screen['height'] * width
    if (width <= screen['width'] and height <= screen['height']
            and 50 * abs(across - down) > max(across, down)
            and ((width, height) != (1280, 720) or env.get('FERESTRE_GAMESCOPE') == '1')):
        return width, height
    return None


def unused_resolution(env, screen, gamescope_available, native):
    """Why the size under Fullscreen scaling is not used, for the launch log."""
    if env.get('GAMESCOPE_WAYLAND_DISPLAY'):
        return 'the game already runs in a Gamescope session'
    if env.get('FERESTRE_GAMESCOPE') == '0':
        return 'Gamescope is set to "Never use Gamescope"'
    if screen is None:
        return 'the size of the screen is not known'
    if scaled_resolution(env, screen) is None:
        return (f"it has to fit the screen ({screen['width']}x{screen['height']}) and be of another shape, "
                'or be less than two thirds as wide or high')
    if not gamescope_available:
        return 'Gamescope is not installed'
    if native:
        return 'Native Wayland is on; choose "Use Gamescope" as well, or turn Native Wayland off'
    return None


def preferences(runtime):
    """Respect Proton's settings file without executing it in the launcher."""
    try:
        tree = ast.parse((runtime / 'user_settings.py').read_text())
    except (OSError, SyntaxError, UnicodeError):
        return {}
    protected = {node.value: '' for node in ast.walk(tree)
                 if isinstance(node, ast.Constant) and node.value in FLAGS}
    for node in ast.walk(tree):
        if isinstance(node, ast.Dict):
            for key, value in zip(node.keys, node.values):
                if isinstance(key, ast.Constant) and key.value in FLAGS:
                    try:
                        protected[key.value] = str(ast.literal_eval(value))
                    except (ValueError, TypeError):
                        pass
    return protected


def wayland_driver(runtime):
    for lib in ('lib', 'lib64'):
        for name in ('winewayland.so', 'winewayland.drv.so'):
            path = runtime / 'files' / lib / 'wine/x86_64-unix' / name
            windows = runtime / 'files' / lib / 'wine'
            prefix = runtime / 'files/share/default_pfx/drive_c/windows'
            complete = ((windows / 'x86_64-windows/winewayland.drv').is_file()
                        and (prefix / 'system32/winewayland.drv').is_file())
            if (windows / 'i386-windows/kernel32.dll').is_file():
                complete = (complete and (windows / 'i386-windows/winewayland.drv').is_file()
                            and (prefix / 'syswow64/winewayland.drv').is_file())
            if path.is_file() and complete:
                return path
    return None


def native_hdr(driver):
    # Wine creates the Wayland Vulkan surface; the host Vulkan WSI implements
    # color management and advertises its HDR formats to DXVK/vkd3d. Those
    # protocols need not be embedded in Wine's own driver binary.
    return driver is not None


def supports_scaling(driver):
    try:
        with driver.open('rb') as file:
            return b'wp_fractional_scale_manager_v1' in file.read(8 * 1024 * 1024)
    except (OSError, AttributeError):
        return False


def enabled(value):
    return value not in ('', '0')


def selection(env, runtime, screen, gamescope_available):
    """Pure selection apart from inspecting the selected runtime's own files."""
    result = dict(env)
    policy = preferences(runtime)
    policy.update(env)
    driver = wayland_driver(runtime)
    hdr = screen is not None and screen['hdr']
    if any(key in policy and not enabled(policy[key])
           for key in ('PROTON_ENABLE_HDR', 'PROTON_USE_HDR', 'DXVK_HDR')):
        hdr = False
    # A driver and an HDR monitor establish capability, not compatibility
    # with this game. In particular, global Proton flags reach every title.
    # Only a tested recipe or a deliberate Ferestre opt-in selects native
    # Wayland; automatic launches retain XWayland.
    # The screen can also come from xrandr, on a desktop without Wayland.
    # A game that is to be kept over a restart needs such a window too (crates/ferestre-core/
    # src/suspend/restart.rs). Nobody chose that for this game, so it turns no HDR on.
    chosen = env.get('FERESTRE_NATIVE_WAYLAND') == '1'
    opted_in = (chosen or env.get('FERESTRE_KEPT_WINDOW') == '1') and bool(env.get('WAYLAND_DISPLAY'))
    native = opted_in and screen is not None and driver is not None
    # Older drivers use Wine's DPI for the Wayland viewport. On a scaled
    # desktop this enlarges/crops child rendering surfaces. Preserve XWayland
    # until the selected runtime can consume the compositor's actual scale.
    if native and screen.get('scale', 1.0) != 1.0 and not supports_scaling(driver):
        native = False
    if any(key in policy and not enabled(policy[key])
           for key in ('PROTON_ENABLE_WAYLAND', 'PROTON_USE_WAYLAND')):
        native = False
    if 'WINE_GRAPHICS_DRIVER' in policy and policy['WINE_GRAPHICS_DRIVER'] != 'wayland':
        native = False
    already_nested = bool(env.get('GAMESCOPE_WAYLAND_DISPLAY'))
    scaled = scaled_resolution(env, screen) if env.get('FERESTRE_GAMESCOPE') != '0' else None
    # Native Wayland can come from the recipe. Gamescope and a size for it are
    # the player's own choice: no recipe sets FERESTRE_GAMESCOPE=1.
    if scaled is not None and env.get('FERESTRE_GAMESCOPE') == '1' and gamescope_available and not already_nested:
        native = False
    use_gamescope = (not native and gamescope_available and not already_nested
                     and (scaled is not None or (hdr and env.get('FERESTRE_GAMESCOPE') == '1')))
    if already_nested:
        native = False
    if use_gamescope:
        native = False
    if not native:
        # Override inherited/global settings in the child only. Removing a
        # variable is insufficient when Proton's user_settings.py sets it.
        for key in ('PROTON_ENABLE_WAYLAND', 'PROTON_USE_WAYLAND'):
            if key in policy:
                result[key] = '0'
        if 'WINE_GRAPHICS_DRIVER' in policy:
            result['WINE_GRAPHICS_DRIVER'] = 'x11'
        # Upstream Wine can fall through to Wayland when X11 is unavailable,
        # and does not consume all Proton-specific driver flags. Make the
        # compatibility choice explicit while retaining unrelated DLL policy.
        overrides = []
        for group in policy.get('WINEDLLOVERRIDES', '').split(';'):
            names, separator, value = group.partition('=')
            names = ','.join(name for name in names.split(',')
                             if name.strip().lower() not in ('winex11.drv', 'winewayland.drv'))
            if names and separator:
                overrides.append(names + '=' + value)
        result['WINEDLLOVERRIDES'] = ';'.join([*overrides, 'winex11.drv=b', 'winewayland.drv=d'])
        if not use_gamescope and not already_nested:
            for key in ('PROTON_ENABLE_HDR', 'PROTON_USE_HDR', 'DXVK_HDR'):
                if key in policy:
                    result[key] = '0'
    if native:
        if not any(k in policy for k in ('PROTON_ENABLE_WAYLAND', 'PROTON_USE_WAYLAND')):
            result['PROTON_ENABLE_WAYLAND'] = '1'
        # Upstream Proton does not consume GE's Wayland flag. Hiding DISPLAY
        # selects Wine's Wayland fallback, without editing the user's prefix.
        try:
            support = (runtime / 'proton').read_text(errors='replace')
        except OSError:
            support = ''
        # Xalia cannot position native Wayland windows. Keep this per-launch;
        # the prefix and desktop graphics settings must remain untouched.
        for key, value in (('PROTON_USE_XALIA', '0'), ('WINE_USE_EGL', '1'),
                           ('WINE_DISABLE_FULLSCREEN_HACK', '1')):
            if key not in policy:
                result[key] = value
        if 'PROTON_ENABLE_WAYLAND' not in support and 'WINE_GRAPHICS_DRIVER' not in policy:
            overrides = policy.get('WINEDLLOVERRIDES', '')
            specified = {name.strip().lower() for group in overrides.split(';')
                         for name in group.split('=', 1)[0].split(',')}
            defaults = [name + '=' + value for name, value in
                        (('winex11.drv', 'd'), ('winewayland.drv', 'b'))
                        if name not in specified]
            result['WINEDLLOVERRIDES'] = ';'.join(filter(None, [overrides, *defaults]))
            result.pop('DISPLAY', None)
    if hdr and ((use_gamescope and env.get('FERESTRE_GAMESCOPE') == '1') or (native and chosen and native_hdr(driver))):
        for key in ('PROTON_ENABLE_HDR', 'DXVK_HDR'):
            if key not in policy:
                result[key] = '1'
    if screen is not None:
        # Consumed by the runtime's overflow workaround; harmless to old builds.
        result.setdefault('FERESTRE_DESKTOP_MODE',
                          f"{screen['width']}x{screen['height']}@{screen['refresh']:.6f}")
    result['FERESTRE_DESKTOP_SESSION_READY'] = '1'
    return result, use_gamescope, native


def performance(os_release, available):
    identity = dict(line.split('=', 1) for line in os_release.splitlines()
                    if '=' in line and not line.lstrip().startswith('#'))
    if identity.get('ID', '').strip().strip('\"\'').lower() == 'cachyos' and available('game-performance'):
        return 'game-performance'
    if available('powerprofilesctl'):
        return 'powerprofilesctl'
    return 'gamemoderun' if available('gamemoderun') else None


def stop_helper(process, group=True):
    try:
        process.wait(timeout=3)
    except subprocess.TimeoutExpired:
        if group:
            os.killpg(process.pid, signal.SIGTERM)
        else:
            process.terminate()
        try:
            process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            if group:
                os.killpg(process.pid, signal.SIGKILL)
            else:
                process.kill()
            process.wait()


class PerformanceHold:
    def __init__(self):
        self.process = None

    def start(self, env, tool='game-performance'):
        import select
        code = "import sys;print('ferestre-performance-ready',flush=True);sys.stdin.buffer.read()"
        try:
            command = [tool]
            if tool == 'powerprofilesctl':
                command += ['launch', '-p', 'performance', '-r', 'Ferestre game session', '--']
            self.process = subprocess.Popen([*command, sys.executable, '-I', '-c', code],
                                            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                            stderr=subprocess.DEVNULL, close_fds=True, start_new_session=True)
            deadline = time.monotonic() + 3
            data = bytearray()
            while len(data) < 4096:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([self.process.stdout], [], [], remaining)[0]:
                    break
                chunk = os.read(self.process.stdout.fileno(), 4096 - len(data))
                if not chunk:
                    break
                data.extend(chunk)
                if b'\nferestre-performance-ready\n' in b'\n' + data:
                    return True
        except OSError:
            pass
        self.close()
        return False

    def close(self):
        if self.process is not None:
            self.process.stdin.close()
            stop_helper(self.process)
            self.process.stdout.close()
            self.process = None


class GamescopeHold:
    def __init__(self):
        self.process = self.connection = self.directory = None

    def start(self, env, screen):
        self.directory = tempfile.TemporaryDirectory(prefix='ferestre-compositor-')
        address = str(Path(self.directory.name) / 'ready')
        try:
            with socket.socket(socket.AF_UNIX) as listener:
                listener.bind(address)
                listener.listen(1)
                listener.settimeout(8)
                resolution = scaled_resolution(env, screen)
                width, height = resolution or (screen['width'], screen['height'])
                # A game that changes the resolution keeps its shape, with
                # black bars. Not with --force-windows-fullscreen: that makes
                # its window as large as the screen of Gamescope, which
                # stretches an 800x600 picture or leaves it in a corner.
                # Gamescope enlarges a smaller window without it, too.
                scaler = ['-S', 'stretch' if enabled(env.get('FERESTRE_STRETCH', '')) else 'fit']
                hdr = (resolution is None
                       or (screen['hdr'] and env.get('FERESTRE_GAMESCOPE') == '1'
                           and env.get('DXVK_HDR') == '1'))
                if hdr:
                    # Without -f the desktop shows Gamescope's own window, and
                    # the game's fullscreen setting only fills that. On a scaled
                    # desktop the window is larger than the screen, too.
                    args = ['gamescope', '--backend', 'wayland', '-f', '--hdr-enabled',
                            '-W', str(screen['width']), '-H', str(screen['height']),
                            '-w', str(width), '-h', str(height), *scaler,
                            '-r', str(round(screen['refresh']))]
                else:
                    backend = 'wayland' if env.get('WAYLAND_DISPLAY') else 'sdl'
                    args = ['gamescope', '--backend', backend, '-f', '-w', str(width), '-h', str(height),
                            *scaler, '-F', 'linear']
                args += ['--', sys.executable, '-I', str(Path(__file__).resolve()), '--report-display', address]
                # Gamescope presents through Vulkan too, a window larger than
                # the game's: with the frame counter layer in it, the in-game
                # bar would show Gamescope's rate. It keeps FERESTRE_BAR_DIR,
                # which tells the bar whose launch its window belongs to.
                isolated = {k: v for k, v in env.items()
                            if k not in ('WINE_DLL_FILE_MAP', 'WINE_PACKAGE_MANIFEST', 'FERESTRE_STOP_FD',
                                         'FERESTRE_BAR_FRAMES')}
                # Keep the compositor in the title's process group so Home,
                # Resume and Stop identify its outer desktop window too.
                self.process = subprocess.Popen(args, env=isolated, close_fds=True)
                self.connection, _ = listener.accept()
            credentials = self.connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
            if struct.unpack('3i', credentials)[1] != os.getuid():
                raise ValueError('unexpected compositor helper owner')
            self.connection.settimeout(3)
            data = bytearray()
            while not data.endswith(b'\n') and len(data) < 65536:
                chunk = self.connection.recv(4096)
                if not chunk:
                    break
                data.extend(chunk)
            context = json.loads(data)
            if (not isinstance(context, dict) or not context.get('DISPLAY')
                    or not context.get('GAMESCOPE_WAYLAND_DISPLAY')):
                raise ValueError('compositor did not report a display')
            result = dict(env)
            for key in DISPLAY_ENV:
                if key in context and isinstance(context[key], str):
                    result[key] = context[key]
            # Gamescope leaves WAYLAND_DISPLAY pointing at its parent. Its
            # WSI layer bypasses that parent only when the game's Wayland
            # locator identifies Gamescope too; otherwise HDR formats vanish.
            result['WAYLAND_DISPLAY'] = result['GAMESCOPE_WAYLAND_DISPLAY']
            result.pop('WAYLAND_SOCKET', None)
            result['ENABLE_GAMESCOPE_WSI'] = '1'
            return result
        except (OSError, ValueError):
            self.close()
            return None

    def close(self):
        if self.connection is not None:
            self.connection.close()
            self.connection = None
        if self.process is not None:
            stop_helper(self.process, group=False)
            self.process = None
        if self.directory is not None:
            self.directory.cleanup()
            self.directory = None


def report_display(address):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(10)
        connection.connect(address)
        context = {k: os.environ[k] for k in DISPLAY_ENV if k in os.environ}
        connection.sendall(json.dumps(context).encode() + b'\n')
        connection.settimeout(None)
        while connection.recv(1):
            pass


def cgroup_of(pid):
    try:
        for line in Path(f'/proc/{pid}/cgroup').read_text().splitlines():
            if line.startswith('0::/'):
                return '/sys/fs/cgroup' + line[3:]
    except OSError:
        pass
    return None


def follow_scope(child, hold, env):
    """Let go of the performance profile while the game is suspended: its
    scope is frozen then (crates/ferestre-core/src/suspend). Returns when the
    child has ended, or there is nothing more to follow.

    Not in a thread. The kernel may give that a signal meant for the game, and
    Python passes one on only in the main thread, which would be waiting."""
    import select
    ended = None
    own, scope = cgroup_of(os.getpid()), None
    # systemd-run goes into the scope just before it becomes the game.
    while scope in (None, own):
        if child.poll() is not None:
            return
        time.sleep(.1)
        scope = cgroup_of(child.pid)
    try:
        with open(scope + '/cgroup.events', encoding='ascii') as events:
            changes, suspended = select.poll(), False
            changes.register(events, select.POLLPRI)
            ended = os.pidfd_open(child.pid)
            changes.register(ended, select.POLLIN)
            while child.poll() is None:
                events.seek(0)
                state = events.read().splitlines()
                if ('frozen 1' in state) != suspended:
                    suspended = not suspended
                    if suspended:
                        hold.close()
                    else:
                        start_performance(hold, env)
                if 'populated 0' in state:
                    return
                changes.poll(1000)
    except (OSError, ValueError, AttributeError) as error:
        print(f'-- the performance profile stays on while the game is suspended: {error}', file=sys.stderr)
    finally:
        if ended is not None:
            os.close(ended)


def start_performance(hold, env, steam=False):
    if not steam and env.get('FERESTRE_PERFORMANCE_READY') == '1':
        return None
    try:
        release = Path('/etc/os-release').read_text()
    except OSError:
        release = ''
    tool = performance(release, shutil.which)
    if tool in ('game-performance', 'powerprofilesctl'):
        if hold.start(env, tool):
            print(f':: performance profile held for this game ({tool})', file=sys.stderr)
            return None
        print(f'-- {tool} could not hold the performance profile', file=sys.stderr)
    if not steam and shutil.which('gamemoderun'):
        print(':: requesting GameMode for this game', file=sys.stderr)
        return 'gamemoderun'
    print('-- performance profile unavailable for this launch', file=sys.stderr)
    return None


def steam_title_running(app_id, proc=Path('/proc')):
    expected = os.fsencode(f'AppId={app_id}')
    for entry in proc.iterdir():
        if not entry.name.isdecimal():
            continue
        try:
            if entry.stat().st_uid != os.getuid():
                continue
            args = (entry / 'cmdline').read_bytes().split(b'\0', 4)
        except OSError:
            continue
        # The reaper is Steam's per-title launch supervisor. Do not follow
        # the Steam client, a different title, or the short forwarding stub.
        if (len(args) >= 3 and os.path.basename(args[0]) == b'reaper'
                and args[1:3] == [b'SteamLaunch', expected]):
            return True
    return False


def run_steam(command, env, app_id):
    hold = PerformanceHold()
    try:
        start_performance(hold, env, steam=True)
        request = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 60
        seen = False
        while True:
            now = time.monotonic()
            if steam_title_running(app_id):
                seen = True
                deadline = now + 3
            elif now >= deadline or (not seen and request.poll() not in (0, None)):
                if not seen:
                    print('-- Steam did not expose a game session; releasing performance hold',
                          file=sys.stderr)
                return 0
            time.sleep(.5)
    finally:
        hold.close()


def no_x11_window(env, gamescope=None):
    """Tell the launch that the game's window is not an X11 one. Not every
    desktop lets the in-game bar find it: the launch then gives the bar up, and
    with it the Xbox button (crates/ferestre-core/src/bar/launch.rs).

    The bar knows the window by its process: one of Wine's, or this Gamescope.
    One with file capabilities hides its environment, and then nothing can."""
    folder = env.get('FERESTRE_BAR_DIR')
    if folder:
        said = ''
        if gamescope is not None:
            process = Path(f'/proc/{gamescope}')
            try:
                (process / 'environ').read_bytes()
                # The 22nd field. The second one can hold brackets and spaces.
                started = (process / 'stat').read_text().rsplit(')', 1)[1].split()[19]
                said = f'{gamescope} {started}'
            except OSError:
                said = 'hidden'
        try:
            (Path(folder) / 'wayland').write_text(said)
        except OSError as error:
            print(f'-- the in-game bar was not told about the display path: {error}', file=sys.stderr)


def run(command, env, screen, performance_only=False):
    runtime = Path(env.get('PROTON_DIR', env.get('XODUS_PROTON_DIR', '')))
    if screen is None and env.get('FERESTRE_GAMESCOPE_RESOLUTION') and env.get('DISPLAY'):
        try:
            result = subprocess.run(['xrandr', '--current'], capture_output=True, text=True, timeout=2, env=env)
            if result.returncode == 0:
                screen = xrandr_display(result.stdout)
        except (OSError, subprocess.SubprocessError):
            pass
    available = bool(shutil.which('gamescope'))
    selected, use_gamescope, native = (dict(env), False, False) if performance_only else (
        selection(env, runtime, screen, available))
    size = env.get('FERESTRE_GAMESCOPE_RESOLUTION')
    if size and not use_gamescope and not performance_only:
        reason = unused_resolution(env, screen, available, native)
        if reason:
            print(f'-- the size under Fullscreen scaling ({size}) is not used: {reason}', file=sys.stderr)
    hold, compositor = PerformanceHold(), GamescopeHold()
    child = None
    scope = json.loads(selected.pop('FERESTRE_GAME_SCOPE', None) or '[]')
    pending = []
    def forward(signum, _):
        pending.append(signum)
        if child is not None and child.poll() is None:
            try:
                child.send_signal(signum)
            except ProcessLookupError:
                pass
    previous = {sig: signal.signal(sig, forward) for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)}
    try:
        wrapper = start_performance(hold, env)
        if use_gamescope:
            nested = compositor.start(selected, screen)
            if nested is not None:
                selected = nested
                if env.get('WAYLAND_DISPLAY'):
                    no_x11_window(env, compositor.process.pid)
                resolution = scaled_resolution(env, screen)
                if resolution is not None:
                    print(f":: scaling {resolution[0]}x{resolution[1]} fullscreen through Gamescope", file=sys.stderr)
                else:
                    print(f":: desktop HDR through Gamescope ({screen['width']}x{screen['height']} at {screen['refresh']:g} Hz)", file=sys.stderr)
            else:
                # No game has started. Keep the previous working display path.
                selected, _, _ = selection(env, runtime, screen, False)
                print('-- Gamescope unavailable; continuing with the regular display path', file=sys.stderr)
        elif native:
            no_x11_window(env)
            print(':: using the selected runtime\'s native Wayland display driver', file=sys.stderr)
        elif not performance_only and not env.get('GAMESCOPE_WAYLAND_DISPLAY'):
            print(':: using the compatibility display path (XWayland on a Wayland desktop); native Wayland requires FERESTRE_NATIVE_WAYLAND=1', file=sys.stderr)
        selected['FERESTRE_PERFORMANCE_READY'] = '1'
        if wrapper:
            command = [wrapper, *command]
        # Everything from here on is the game's, and stands still with it: also
        # this script when the shim runs it again, and the Gamescope it starts.
        command = [*scope, *command]
        if pending:
            return 128 + pending[0]
        # Xodus image descriptors and the GUI Stop channel must reach Proton.
        child = subprocess.Popen(command, env=selected, close_fds=False)
        for signum in pending:
            if child.poll() is None:
                child.send_signal(signum)
        if scope and hold.process is not None:
            follow_scope(child, hold, env)
        code = child.wait()
        return code if code >= 0 else 128 - code
    finally:
        compositor.close()
        hold.close()
        for sig, handler in previous.items():
            signal.signal(sig, handler)


def main():
    if len(sys.argv) == 3 and sys.argv[1] == '--report-display':
        report_display(sys.argv[2])
        return 0
    args = sys.argv[1:]
    env = dict(os.environ)
    if len(args) >= 4 and args[0] == '--steam' and args[1].isascii() and args[1].isdigit() and args[2] == '--':
        return run_steam(args[3:], env, int(args[1]))
    performance_only = bool(args and args[0] == '--performance-only')
    if performance_only:
        args = args[1:]
    if len(args) < 2 or args[0] != '--':
        print('usage: game-session.py [--performance-only | --steam APP_ID] -- command [arguments...]', file=sys.stderr)
        return 2
    return run(args[1:], env, None if performance_only else display(env), performance_only)


if __name__ == '__main__':
    raise SystemExit(main())
