#!/bin/bash
# in-desktop.sh DIR COMMAND...: runs COMMAND beside a KWin that nobody sees, which draws
# into memory (--virtual) with this computer's card, as the user's own desktop does. Its
# /tmp, D-Bus, home and settings are its own: a second KWin deletes the first one's X11 sockets
# in a shared /tmp. COMMAND gets WAYLAND_DISPLAY. SOFTWARE=1: it draws with the processor.
# GNOME=1: GNOME's (mutter) instead of KWin. BESIDE=COMMAND: that has a window there too.
set -u
dir=$(cd "$1" && pwd); shift
run=$dir/screen; rm -rf "$run"; mkdir -p "$run/tmp" "$run/home"; chmod 700 "$run"
# A copy has no right to a higher priority, which a sandbox does not give. KWin goes by its name.
if [ -n "${GNOME:-}" ]; then
    screen=("$(command -v mutter)" --wayland --headless --no-x11 --virtual-monitor 1280x720 --wayland-display screen-0)
else
    cp "$(command -v kwin_wayland)" "$run/kwin_wayland"
    screen=("$run/kwin_wayland" --virtual --width 1280 --height 720 --socket screen-0 --no-lockscreen --no-global-shortcuts)
fi
own=(env -i PATH=/usr/bin:/bin LANG=C.UTF-8 "HOME=$run/home" "XDG_RUNTIME_DIR=$run" DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent XDG_CURRENT_DESKTOP=KDE)
[ -n "${SOFTWARE:-}" ] && own+=(KWIN_COMPOSE=Q LIBGL_ALWAYS_SOFTWARE=1)
"${own[@]}" bwrap --dev-bind / / --bind "$run/tmp" /tmp --die-with-parent \
    dbus-run-session -- "${screen[@]}" \
    >"$dir/screen.log" 2>&1 & desktop=$!
end() { kill ${beside:-} "$desktop" 2>/dev/null; wait "$desktop" 2>/dev/null; }
trap end EXIT; trap 'exit 143' TERM INT
for ((i = 0; i < 150; i++)); do [ -S "$run/screen-0" ] && break; kill -0 "$desktop" 2>/dev/null || break; sleep 0.1; done
[ -S "$run/screen-0" ] || { echo "no desktop:" >&2; tail -n 20 "$dir/screen.log" >&2; exit 1; }
sleep 1
export XDG_RUNTIME_DIR=$run WAYLAND_DISPLAY=$run/screen-0
if [ -n "${BESIDE:-}" ]; then $BESIDE >"$dir/beside.log" 2>&1 & beside=$!; fi
"$@"
status=$?
# It must have been there to the end.
kill -0 "$desktop" 2>/dev/null || { echo "the desktop has ended:" >&2; tail -n 20 "$dir/screen.log" >&2; exit 1; }
exit $status
