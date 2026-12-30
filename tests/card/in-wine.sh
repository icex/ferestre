#!/bin/sh
# in-wine.sh FILES PREFIX PROGRAM ARGUMENTS: runs a Windows program with the `files` of a
# runtime, in a prefix of its own (made if it is not there), without any window: with
# Wine's display driver "null" no display is asked for. Its log is on standard output.
# IN_WINDOW=1: with Wine's Wayland driver, on the desktop of in-desktop.sh; another PREFIX then.
set -eu
files=$1; export WINEPREFIX=$2; shift 2
export LD_LIBRARY_PATH=$files/lib/x86_64-linux-gnu:$files/lib/i386-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
export WINEDEBUG=${WINEDEBUG:--all} WINEFSYNC=1 PATH=$files/bin:$PATH DXVK_LOG_LEVEL=${DXVK_LOG_LEVEL:-warn} DXVK_LOG_PATH=none VKD3D_DEBUG=${VKD3D_DEBUG:-err}
export WINEDLLPATH=$files/lib/vkd3d:$files/lib/wine
# As Ferestre starts games: no program of the 32-bit kind, which nobody can keep in a file.
export WINEARCH=wow64
export WINEDLLOVERRIDES='winemenubuilder.exe=d;mscoree=;mshtml=;d3d11,dxgi,d3d12,d3d12core=n'
export DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent PULSE_SERVER=none DXVK_STATE_CACHE=0 VKD3D_SHADER_CACHE_PATH=0
unset DISPLAY
driver=null
if [ -n "${IN_WINDOW:-}" ]; then driver=wayland FRAMES_WINDOW=1; export FRAMES_WINDOW; else unset WAYLAND_DISPLAY; fi
if [ ! -e "$WINEPREFIX/ready" ]; then
    mkdir -p "$WINEPREFIX"
    (
        unset LD_PRELOAD
        wine wineboot -i >/dev/null 2>&1
        wine reg add 'HKCU\Software\Wine\Drivers' /v Graphics /d $driver /f >/dev/null 2>&1
        wineserver -w
    )
    to=$WINEPREFIX/drive_c/windows/system32
    for dll in dxvk/x86_64-windows/d3d11 dxvk/x86_64-windows/dxgi vkd3d-proton/x86_64-windows/d3d12 vkd3d-proton/x86_64-windows/d3d12core; do
        rm -f "$to/${dll##*/}.dll"
        cp "$files/lib/wine/$dll.dll" "$to/"
    done
    touch "$WINEPREFIX/ready"
fi
exec wine "$@"
