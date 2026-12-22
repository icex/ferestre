#!/bin/sh
# Stand in for a plain `wine` binary, but run the game through Proton.
#
# `xodus-cli run` expects a wine executable and invokes it as `<wine> <exe>`,
# so this adapts that to `proton run <exe>` and sets up the compat environment
# Proton needs. Going through Proton gets DXVK/vkd3d installed into the prefix,
# ntsync, the shader cache and the media stack configured the way they expect,
# instead of hand-copying DLLs and setting GST_PLUGIN_PATH by hand.
#
# The decrypted images arrive as inherited file descriptors named in
# WINE_DLL_FILE_MAP, so nothing in this path may close them: `exec` keeps them,
# and Proton's run_proc() is patched with close_fds=False.

. "$(dirname "$0")/xodus-env.sh"

if [ "${FERESTRE_DESKTOP_INTEGRATION:-0}" = "1" ] && [ "${FERESTRE_DESKTOP_SESSION_READY:-0}" != "1" ]; then
    exec python3 "$(dirname "$0")/game-session.py" -- "$0" "$@"
fi

PROTON_DIR="${PROTON_DIR:-$XODUS_PROTON_DIR}"
[ -x "$PROTON_DIR/proton" ] || { echo "!! no Xodus Proton at '$PROTON_DIR' (set XODUS_PROTON_DIR)" >&2; exit 1; }

# The desktop wrapper may be disabled, but every Ferestre-managed title
# reaches this shim before Proton initializes the prefix. Keep explicit
# renderer choices (including 0). An inconclusive probe leaves Proton alone.
if [ -z "${PROTON_USE_WINED3D+x}${PROTON_USE_WINED3D11+x}" ]; then
    case ",${STEAM_COMPAT_CONFIG:-}," in
        *,wined3d,*|*,wined3d11,*) ;;
        *)
            probe_status=0
            timeout -k 1s 3s python3 -I "$(dirname "$0")/vulkan-probe.py" "$PROTON_DIR" "${1-}" >/dev/null 2>&1 ||
                probe_status=$?
            case "$probe_status" in
                10) reason="Vulkan loader unavailable" ;;
                11) reason="no Vulkan device" ;;
                12) reason="no Vulkan adapter meets the basic requirements of this runtime's DXVK" ;;
                13) reason="only software Vulkan devices found" ;;
                *) reason="" ;;
            esac
            if [ -n "$reason" ]; then
                export PROTON_USE_WINED3D=1
                echo ":: $reason; defaulting to WineD3D (OpenGL)" >&2
            fi
            ;;
    esac
fi

export STEAM_COMPAT_DATA_PATH="${STEAM_COMPAT_DATA_PATH:-$XODUS_GAMES_DIR/gdk-proton}"
export STEAM_COMPAT_CLIENT_INSTALL_PATH="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-${XODUS_STEAM_DIR:-$HOME/.steam/steam}}"

# Persist compiled pipelines; a UE5 title compiles thousands on first run.
# PROTON_NO_MEDIACONV=1 drops every MEDIACONV_* variable so GStreamer decodes
# the game's own video files instead of Proton's placeholder. Left OFF: removing
# the blank-media fallback as well makes video_conv_state_create() fail outright
# and the game then dies on a null dereference.
export PROTON_NO_MEDIACONV="${PROTON_NO_MEDIACONV:-0}"

# Use the system ffmpeg rather than Steam's.
#
# Steam ships an ffmpeg with no H.264 decoder and downloads that codec on
# demand; Proton puts that directory ahead of everything else on the library
# path. Launched outside Steam the download never happens, so winedmo cannot
# find an H.264 decoder and substitutes MEDIACONV_BLANK_VIDEO_FILE -- the
# colour bars seen in place of the game's loading-screen movies.
export PROTON_PREFER_SYSTEM_FFMPEG="${PROTON_PREFER_SYSTEM_FFMPEG:-1}"

# Play the game's own video rather than Proton's placeholder by demoting the
# converter elements by rank, so decodebin hands files to the real demuxer and
# decoder. REAL_VIDEO=0 restores the placeholder behaviour.
if [ "${REAL_VIDEO:-1}" != "0" ]; then
    export GST_PLUGIN_FEATURE_RANK="protonvideoconverter:NONE,protonaudioconverter:NONE,protonaudioconverterbin:NONE,protondemuxer:NONE"
fi

export VKD3D_SHADER_CACHE_PATH="${VKD3D_SHADER_CACHE_PATH:-$XODUS_GAMES_DIR/shadercache}"
export DXVK_STATE_CACHE_PATH="${DXVK_STATE_CACHE_PATH:-$XODUS_GAMES_DIR/shadercache}"
mkdir -p "$STEAM_COMPAT_DATA_PATH" "$VKD3D_SHADER_CACHE_PATH"

# A package bootstrapper can launch its game from a subdirectory. Windows
# carries the package identity into that child; Wine otherwise searches only
# beside the child's executable and reports APPMODEL_ERROR_NO_PACKAGE.
if [ -z "${WINE_PACKAGE_MANIFEST:-}" ]; then
    package_root=${FERESTRE_PACKAGE_ROOT:-$PWD}
    for manifest in "$package_root/appxmanifest.xml" "$package_root/AppxManifest.xml" \
                    "$package_root/MicrosoftGame.config" "$package_root/MicrosoftGame.Config"; do
        if [ -f "$manifest" ]; then
            WINE_PACKAGE_MANIFEST="Z:$(printf '%s' "$manifest" | sed 's,/,\\,g')"
            export WINE_PACKAGE_MANIFEST
            break
        fi
    done
fi

# PlayStation pads through SDL, as Xbox-style gamepads. Wine prefers raw HID
# for DualShock 4 and DualSense, and a raw-HID pad is never an XInput device,
# so a GDK title -- which sees gamepads only through XInput and GameInput --
# finds no controller at all (issue 10: a Bluetooth DualShock 4 did nothing in
# Minecraft Dungeons II without Steam). This is the list Valve's own proton
# script uses for the same purpose, not "1", which would also take hidraw away
# from wheels and flight sticks. Exported before the `reg add` below, so the
# Wine session that call may start already has it.
#
# Only a default, for when nobody has said anything about hidraw. winebus reads
# PROTON_DISABLE_HIDRAW first and a match there wins outright, so exporting it
# beside someone's PROTON_ENABLE_HIDRAW -- the usual way to get DualSense
# haptics and PlayStation prompts in a title that reads Sony HID itself --
# would quietly undo theirs. Either name counts wherever it is set: exported,
# from a recipe's [launch.env] (even empty), or in Proton's user_settings.py,
# which Proton applies only for names the environment lacks, so a default
# exported here would beat that file too.
#
# SDL is the only route left once hidraw is gone: winebus dlopens the host's
# libSDL2-2.0.so.0, the runtime does not ship one, and its evdev bus hands
# every pad but Steam's virtual one to another backend. Without SDL2 a
# DualShock 4 or DualSense reaches nothing at all, so say so.
sony_hidraw_preference() {
    [ -n "${PROTON_DISABLE_HIDRAW+x}" ] || [ -n "${PROTON_ENABLE_HIDRAW+x}" ] ||
        grep -Eqs '^[^#]*PROTON_(DIS|EN)ABLE_HIDRAW' "$PROTON_DIR/user_settings.py"
}
host_has_sdl2() {
    # What winebus can load from: this library path (Proton only puts its own
    # files/lib, which has no SDL2, in front of it), then the loader's cache.
    # No cache to ask -- no ldconfig, or none written -- is no evidence of a
    # missing library, so that stays quiet.
    ( set -f; IFS=:
      for dir in ${LD_LIBRARY_PATH:-}; do
          [ -n "$dir" ] && [ -e "$dir/libSDL2-2.0.so.0" ] && exit 0
      done
      exit 1 ) && return 0
    sdl2_cache=$(PATH="$PATH:/sbin:/usr/sbin" ldconfig -p 2>/dev/null) || return 0
    printf '%s\n' "$sdl2_cache" | grep -q 'libSDL2-2\.0\.so\.0 (.*x86-64'
}
if ! sony_hidraw_preference; then
    export PROTON_DISABLE_HIDRAW="0x054C/0x05C4,0x054C/0x09CC,0x054C/0x0BA0,0x054C/0x0CE6,0x054C/0x0DF2"
    host_has_sdl2 ||
        echo "-- PlayStation pads go through SDL2 and libSDL2-2.0.so.0 was not found: a DualShock 4 or DualSense will not reach the title. Install SDL2 (sdl2-compat on Arch and Fedora, libsdl2-2.0-0 on Debian and Ubuntu); see docs/DEPENDENCIES.md" >&2
fi

# Before loading gameplatformservices.dll, PlayFab Party (and anything else
# built on the GDK's loader for it) waits for Microsoft Gaming Services'
# watchdog for up to HKLM\Microsoft\GamingServices\ServiceRetryTimeout, 60 s
# when unset. Wine has no Gaming Services, so every such wait ran out: Goat
# Simulator 3 took minutes to load a world with online features on, and its
# Quit Game never returned. With 0 the lookup fails at once and the title
# carries on. Written once per prefix, by Proton so that a new prefix is
# created first; a value already there, whatever it is, is left alone.
# Not for a game Ferestre did not install (FERESTRE_LOCAL_GAME=1): it is no
# GDK title, and its prefix may be Steam's own compatdata/<appid>.
SYSTEM_REG="$STEAM_COMPAT_DATA_PATH/pfx/system.reg"
if [ "${FERESTRE_LOCAL_GAME:-}" != 1 ] && ! awk '/^\[/ { in_key = ($0 ~ /^\[Microsoft\\\\GamingServices\]/) }
          in_key && /^"ServiceRetryTimeout"=/ { found = 1 }
          END { exit !found }' "$SYSTEM_REG" 2>/dev/null; then
    env -u WINE_DLL_FILE_MAP -u WINE_PACKAGE_MANIFEST \
        "$PROTON_DIR/proton" run reg add 'HKLM\Microsoft\GamingServices' \
        /v ServiceRetryTimeout /t REG_DWORD /d 0 /f >/dev/null 2>&1 ||
        echo "-- could not set ServiceRetryTimeout in the prefix; titles using Party may wait 60 s for Gaming Services" >&2
fi

# EAC's Linux module locates the game by its installed path. Give it the
# licensed images at those paths in a private mount namespace, while keeping
# the package's original bootstrapper and EAC module in the launch chain.
# Publishers also use title-specific bootstrapper names and may put the EAC
# directory next to a nested executable. Xodus runs this shim from the package
# root, with the executable as a Wine Z: path.
uses_easy_anti_cheat() {
    entry_point=$(printf '%s' "$1" | tr '\\\\' '/')
    entry_name=$(printf '%s' "${entry_point##*/}" | LC_ALL=C tr 'A-Z' 'a-z')
    case "$entry_name" in
        start_protected_game.exe|easyanticheat_launcher.exe|*_eac.exe)
            return 0 ;;
    esac
    case "$entry_point" in
        [Zz]:/*) entry_point=${entry_point#??} ;;
    esac
    entry_dir=$(dirname -- "$entry_point")
    for eac_dir in ./[Ee][Aa][Ss][Yy][Aa][Nn][Tt][Ii][Cc][Hh][Ee][Aa][Tt] \
            "$entry_dir"/[Ee][Aa][Ss][Yy][Aa][Nn][Tt][Ii][Cc][Hh][Ee][Aa][Tt]; do
        [ ! -d "$eac_dir" ] || return 0
    done
    return 1
}

if [ -z "${FERESTRE_IMAGE_VIEW+x}" ] && [ -n "${WINE_DLL_FILE_MAP:-}" ] &&
        uses_easy_anti_cheat "${1:-}"; then
    echo ":: using the private image view for Easy Anti-Cheat" >&2
    FERESTRE_IMAGE_VIEW=real-path
fi

# Steam starts a game with `waitforexitandrun`, and GE-Proton since 11-12 sets
# up OptiScaler and the FSR, DLSS and XeSS upgrades for that verb only: with
# `run` those launch settings did nothing. A local game is started the same
# way. Store titles keep `run`: they use Ferestre's runtime, which has none of
# that setup.
#
# The verb first waits for everything else in the prefix to end, without a
# limit, so a store launcher left open would hold the game back for good. Give
# a session that is closing a moment, then start beside one that stays.
#
# GE-Proton's per-game fixes come with the verb. They stay off, as they were
# with `run`: it guesses the game from the last number in the prefix's path,
# which is wrong for most local games and an error when there is none.
verb=run
if [ "${FERESTRE_LOCAL_GAME:-}" = 1 ]; then
    if [ "${FERESTRE_IMAGE_VIEW:-}" = "real-path" ] ||
            python3 "$(dirname "$0")/wine-prefix-wait.py"; then
        verb=waitforexitandrun
        export PROTONFIXES_DISABLE="${PROTONFIXES_DISABLE-1}"
    else
        echo "-- another program is still running in this game's prefix; Proton's upscaler settings may not apply to this launch" >&2
    fi
fi

if [ "${FERESTRE_IMAGE_VIEW:-}" = "real-path" ]; then
    exec python3 "$(dirname "$0")/real-path-image-view.py" -- "$PROTON_DIR/proton" "$verb" "$@"
fi

exec "$PROTON_DIR/proton" "$verb" "$@"
