#!/bin/bash
# The first real restart: does a suspended game come back after it, on this computer and its card?
#
#   real-restart.sh before    starts two small test programs, suspends them, and says when to restart
#   real-restart.sh after     brings them back, and says GOOD or what failed
#   real-restart.sh clean     removes all that this test has made, but for its results
#
# Run it in a terminal on your own desktop, without sudo. It uses the Ferestre of the preview and
# the runtime TEST-restart from this folder, with settings, games and Windows folders of its own in
# `real` beside this file. Your Ferestre, its games, settings and accounts are not used.
#
# For its rehearsal: REAL_RESTART_ANY_CARD=1 goes on without an AMD card.
set -u
export LC_ALL=C.UTF-8
here=$(dirname "$(readlink -f "$0")")
preview=${REAL_RESTART_PREVIEW:-/var/tmp/bar/preview-27}
d=$here/real mark=.ferestre-real-restart log=$here/real/log
frames=${REAL_RESTART_FRAMES:-2500} nap=10 all=(11 12)
command=${1:-}

say() { echo "$*"; [ ! -d "$log" ] || echo "$(date '+%F %T') $*" >>"$log/said.txt"; }
stop() { echo; say "STOPPED: $*"; exit 1; }
name() { echo "Direct3D $1"; }
boot() { cat /proc/sys/kernel/random/boot_id; }

# --- Ferestre of the preview, with everything of its own ----------------------------------------
own=()
surroundings() {
    own=("HOME=$d/home" "XDG_CONFIG_HOME=$d/home/config" "XDG_STATE_HOME=$d/home/state" "XDG_DATA_HOME=$d/home/data"
        "XDG_CACHE_HOME=$d/home/cache" "XODUS_PROTON_DIR=$here/runtime/TEST-restart" "XODUS_CLI_DIR=$d/client"
        "STEAM_COMPAT_CLIENT_INSTALL_PATH=$d/steam" "FERESTRE_CRIU_LOGS=$log/criu" "PATH=/usr/local/bin:/usr/bin:/bin"
        http_proxy=http://127.0.0.1:9 https_proxy=http://127.0.0.1:9 LC_ALL=C.UTF-8)
    local it
    for it in XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS WAYLAND_DISPLAY DISPLAY XAUTHORITY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE USER LOGNAME; do
        [ -z "${!it:-}" ] || own+=("$it=${!it}")
    done
}
# Nothing of this terminal or of the login gets through: they may have settings for other games.
ferestre() { env -i "${own[@]}" "$d/ferestre.AppImage" "$@"; }
said_of() { echo "$d/games/$1/frames.log"; }    # what the program itself says
unit() { echo "ferestre-real-restart-$1"; }
start() { # NUMBER LOG    as a service of the login, so that this terminal can be closed
    systemctl --user reset-failed "$(unit "$1")" 2>/dev/null
    systemd-run --user -q --collect --unit="$(unit "$1")" -p KillMode=process -p "StandardOutput=append:$2" -p "StandardError=append:$2" \
        /usr/bin/env -i "${own[@]}" "$d/ferestre.AppImage" run "LOCAL-RESTART-$1"
}
runs() { systemctl --user -q is-active "$(unit "$1")"; }
ended() { local i; for ((i = 0; i < $2; i++)); do runs "$1" || return 0; sleep 1; done; return 1; }  # NUMBER SECONDS
drawn() { sed -n 's/^drawn \([0-9a-f]*\).*/\1/p' "$1" | tail -n 1; }
is_kept() { # NUMBER
    ferestre suspended >"$log/suspended.txt" 2>>"$log/errors.txt"
    grep -A2 "^LOCAL-RESTART-$1 " "$log/suspended.txt" | grep -q "$2"
}
end_ours() {
    local n i
    [ -x "$d/ferestre.AppImage" ] || return 0
    for n in "${all[@]}"; do ferestre end --without-saving "LOCAL-RESTART-$n" >>"$log/errors.txt" 2>&1; done
    for n in "${all[@]}"; do runs "$n" && systemctl --user kill --signal=TERM "$(unit "$n")" 2>/dev/null; ended "$n" 30; done
}
# What went wrong, in words of Ferestre's own.
reason() { grep -h '^-- \|^!! \|^FAILED\|WRONG\|REMOVED' "$1" 2>/dev/null | grep -v 'videos may be\|performance profile\|fsync' | tail -n 4 | cut -c1-500; }

# --- whether this is a good moment --------------------------------------------------------------
# What of the player's games is there: starting, running or put aside. Only looks, and leaves out
# what this test has started itself.
real_games() {
    local state=${XDG_STATE_HOME:-$HOME/.local/state}/ferestre config=${XDG_CONFIG_HOME:-$HOME/.config}/ferestre it id
    for it in $(systemctl --user list-units --plain --no-legend 'ferestre-game-*' 2>/dev/null | awk '{ print $1 }'); do
        id=${it#ferestre-game-}; id=${id%.*}
        [ -e "$d/home/state/ferestre/game-scopes/$id.json" ] || echo "Ferestre has a game: $it"
    done
    for it in "$state"/game-scopes/*.json; do [ ! -e "$it" ] || echo "Ferestre has a game that runs or is suspended"; done
    it=$(sed -n 's/^folder *= *"\(.*\)"/\1/p' "$config/settings.toml" 2>/dev/null | head -n 1)
    for it in "$state"/suspended-over-restart/*/key ${it:+"$it"/suspended-over-restart/*/key}; do [ ! -e "$it" ] || echo "Ferestre has a suspended game on the disk"; done
    for it in $(pgrep -u "$UID" -x 'wineserver|wineserver64|gamescope|gamescope-wl') $(pgrep -u "$UID" -x 'ferestre|xodus-cli') $(pgrep -u "$UID" -f 'SteamLaunch AppId=[0-9]'); do
        tr '\0' '\n' <"/proc/$it/environ" 2>/dev/null | grep -qxF "HOME=$d/home" && continue
        case $(cat "/proc/$it/comm" 2>/dev/null) in ferestre | xodus-cli) tr '\0' ' ' <"/proc/$it/cmdline" 2>/dev/null | grep -q ' \(run\|launch\) ' || continue ;; esac
        [ ! -r "/proc/$it/cmdline" ] || echo "a game or Windows program runs: $(tr '\0' ' ' <"/proc/$it/cmdline" | cut -c1-100)"
    done
}
card_is_free() { [ ! -e /var/tmp/card.lock ] || flock -n /var/tmp/card.lock true; }
amd() { grep -lsx 0x1002 /sys/class/drm/renderD*/device/vendor 2>/dev/null | head -n 1; }
# All that the graphics driver says since $1 (seconds since 1970) that is a fault.
# shellcheck source=/dev/null
[ ! -r "$here/kernel-log.sh" ] || . "$here/kernel-log.sh"
facts() {
    echo "start of the computer: $(boot)"; echo "Linux: $(uname -r)"; date
    cat /etc/os-release | grep PRETTY; systemctl --version | head -n 1
    "$d/ferestre.AppImage" version 2>/dev/null; cat "$here/runtime/TEST-restart/version"
    for it in /sys/class/drm/renderD*/device; do echo "card: $(cat "$it/vendor" "$it/device" 2>/dev/null | tr '\n' ' ')"; done
    command -v pacman >/dev/null && pacman -Q mesa vulkan-radeon kwin linux-firmware-amdgpu 2>/dev/null
    free -m; df -m "$here"
}
good_moment() {
    [ "$(id -u)" != 0 ] || stop "Run this without sudo, as yourself."
    [ -n "${WAYLAND_DISPLAY:-}" ] && [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] ||
        stop "Run this in a terminal on your desktop (with Wayland)."
    local games; games=$(real_games | sort -u)
    [ -z "$games" ] || stop "Close or end your games first, also suspended ones. There is:
$games"
    card_is_free || stop "Another test uses the graphics card just now. Try again in some minutes."
}
archive() { # the results in one file that stays after `clean`
    local to; to=$here/results/real-restart-$(date +%Y%m%d-%H%M%S)
    mkdir -p "$to"; cp -r "$log/." "$to/"; cp -r "$d/home/state/ferestre/launches" "$to/" 2>/dev/null
    journalctl --user -u 'ferestre-real-restart-*' --no-pager >"$to/services.txt" 2>/dev/null
    journalctl _TRANSPORT=kernel --since "@$(cat "$d/began")" --no-pager 2>/dev/null | grep -i 'amdgpu\|\[drm\|oom\|out of memory' >"$to/kernel.txt"
    tar -C "$here/results" -cJf "$to.tar.xz" "${to##*/}" && echo "All logs: $to.tar.xz"
}

before() {
    [ ! -e "$d/ready" ] || [ "$(boot)" = "$(cat "$d/boot")" ] || stop "The computer has been restarted already. Now run
    $here/${0##*/} after
To begin anew, run \"$here/${0##*/} clean\" first."
    [ ! -e "$d/ready" ] || stop "All is ready already: restart the computer, then run
    $here/${0##*/} after
To begin anew, run \"$here/${0##*/} clean\" first."
    [ ! -e "$d" ] || { echo "Removing what is left of an earlier try..."; surroundings; end_ours; remove; }
    good_moment
    [ -n "$(amd)" ] || [ -n "${REAL_RESTART_ANY_CARD:-}" ] || stop "This test needs an AMD graphics card."
    # With the one that runs already replaced, a restart would start another, which cannot take the save.
    [ -d "/usr/lib/modules/$(uname -r)" ] || stop "Linux was updated since the computer was started. Restart once, then run this again."
    local free; free=$(df --output=avail -m "$here" | tail -n 1)
    [ "$free" -ge 10240 ] || stop "This needs 10 GB of free disk, and there are $((free / 1024)) GB."
    local image; image=$preview/$(sed -n 's/^[0-9a-f]*  \(ferestre-.*-x86_64\.AppImage\)$/\1/p' "$preview/SHA256SUMS" 2>/dev/null | head -n 1)
    [ -f "$image" ] || stop "The preview is not in $preview."
    (cd "$preview" && sha256sum --quiet --ignore-missing -c SHA256SUMS) || stop "The preview in $preview is damaged."
    [ -x "$here/runtime/TEST-restart/proton" ] || stop "The runtime is not in $here/runtime."

    echo "Save your work in other programs: this test uses the graphics card in a new way, and a fault in it"
    echo "could reset the screen. Two small windows with turning squares will open, twice. Leave them alone."
    echo "It takes about four minutes."; echo
    mkdir -p "$log/criu" "$d"/home/{config,state,data,cache} "$d"/{client,steam}; touch "$d/$mark"; date +%s >"$d/began"
    cp "$image" "$d/ferestre.AppImage"; chmod +x "$d/ferestre.AppImage"
    printf '#!/bin/sh\nexit 1\n' >"$d/client/xodus-cli"; chmod +x "$d/client/xodus-cli"
    mkdir -p "$d/home/config/ferestre/titles"
    printf '[in-game-bar]\nenabled = false\n\n[suspend-games]\nenabled = true\nover-restart = true\n' >"$d/home/config/ferestre/settings.toml"
    surroundings; facts >"$log/facts-before.txt" 2>&1
    local n i shown
    # One that was started meanwhile
    alone() { local games; games=$(real_games | sort -u); [ -z "$games" ] || { end_ours; stop "A game was started meanwhile. Close it and run this again.
$games"; }; }
    for n in "${all[@]}"; do
        mkdir -p "$d/games/$n"; cp "$here/programs/frames$n.exe" "$d/games/$n/"
        cat >"$d/home/config/ferestre/titles/LOCAL-RESTART-$n.toml" <<T
schema = 1
[title]
product-id = "LOCAL-RESTART-$n"
name = "Restart test, Direct3D $n"
slug = "local-restart-$n"
kind = "local"
[install]
dir = "$d/games/$n"
prefix = "$d/prefixes/$n"
[launch]
executable = "frames$n.exe"
args = ["$frames", "$nap"]
[launch.env]
FRAMES_WINDOW = "1"
FRAMES_LOG = "frames.log"
[status]
state = "untested"
summary = "The test of a real restart"
T
    done

    for n in "${all[@]}"; do
        say "$(name "$n"): a first run, to know what the pictures must be..."
        alone; start "$n" "$log/first-$n.txt"
        ended "$n" 400 || { end_ours; stop "The first run does not end. See $log/first-$n.txt"; }
        shown=$(drawn "$(said_of "$n")")
        [ -n "$shown" ] && grep -q '^final good' "$(said_of "$n")" ||
            stop "The program does not run right even without a restart. See $log/first-$n.txt
$(reason "$(said_of "$n")"; reason "$log/first-$n.txt")"
        mv "$(said_of "$n")" "$log/first-$n-pictures.txt"
        echo "$n $shown" >>"$d/expected"
    done
    for n in "${all[@]}"; do
        say "$(name "$n"): starting it again, and suspending it in the middle..."
        alone; start "$n" "$log/before-$n.txt"
        for ((i = 0; i < 180; i++)); do grep -q '^frame [0-9]*: all right' "$(said_of "$n")" 2>/dev/null && break; runs "$n" || [ $i -lt 5 ] || break; sleep 1; done
        grep -q '^frame [0-9]*: all right' "$(said_of "$n")" || { end_ours; stop "It did not start. See $log/before-$n.txt"; }
        ferestre suspend "LOCAL-RESTART-$n" >"$log/suspend-$n.txt" 2>&1; echo "ended with $?" >>"$log/suspend-$n.txt"
        is_kept "$n" 'still there after a restart' || {
            say "$(name "$n") was not kept on the disk:"; tail -n 5 "$log/suspend-$n.txt"; grep -A2 "LOCAL-RESTART-$n " "$log/suspended.txt"
            end_ours; archive; stop "There is no need to restart. Run \"$here/${0##*/} clean\" when the logs are read."; }
        grep -q '^final' "$(said_of "$n")" && { end_ours; stop "It ended before it was suspended. Run this again."; }
        say "$(name "$n"): suspended, and on the disk."
    done
    local bad=; declare -F complaints >/dev/null && bad=$(complaints "$(cat "$d/began")" | head -n 3)
    [ -z "$bad" ] || { echo "$bad" >"$log/kernel-before.txt"; end_ours; archive; stop "The graphics driver reports a fault. Do not go on with this test:
$bad"; }
    boot >"$d/boot"; uname -r >"$d/linux"; date +%s >"$d/ready"; sync
    echo
    say "READY. Now restart the computer as you always do (do not update it first)."
    echo "After that, open a terminal and run:"; echo; echo "    $here/${0##*/} after"; echo
}

after() {
    [ -e "$d/ready" ] || stop "First run \"$here/${0##*/} before\", then restart."
    [ "$(boot)" != "$(cat "$d/boot")" ] || stop "The computer has not been restarted yet. Restart it, then run this again."
    good_moment; surroundings
    facts >"$log/facts-after.txt" 2>&1
    [ "$(uname -r)" = "$(cat "$d/linux")" ] || stop "Another Linux version runs now ($(uname -r)). Restart and choose $(cat "$d/linux") in the
boot menu, then run this again. What was kept is still there."
    local n want got text bad from good=0 later=0 result=$log/RESULT.txt
    : >"$result"
    for n in "${all[@]}"; do
        want=$(awk -v n="$n" '$1 == n { print $2 }' "$d/expected"); text=$log/after-$n.txt
        if [ -e "$d/done-$n" ]; then tee -a "$result" <"$d/done-$n"; grep -q ': GOOD' "$d/done-$n" && good=$((good + 1)); continue; fi
        if [ -e "$d/from-$n" ] && { runs "$n" || grep -q '^final' "$(said_of "$n")"; }; then
            # This script was interrupted, and the program was not: it came back, and cannot do so twice.
            say "$(name "$n"): it was brought back before. Waiting for its end..."
        else
            mv "$text" "$text.$(date +%s)" 2>/dev/null; date +%s >"$d/from-$n"
            if ! is_kept "$n" 'goes on where'; then echo "$(name "$n"): Ferestre says: $(grep -A1 "^LOCAL-RESTART-$n " "$log/suspended.txt" | sed -n '2s/^ *//p' | grep . || echo "it is not on the disk any more.")" | tee -a "$log/said.txt"; fi
            say "$(name "$n"): bringing it back..."
            start "$n" "$text" || { rm -f "$d/from-$n"; stop "It could not be started. What was kept is still there: run this again."; }
        fi
        from=$(cat "$d/from-$n")
        ended "$n" 400 || { ferestre end --without-saving "LOCAL-RESTART-$n" >/dev/null 2>&1; runs "$n" && systemctl --user kill --signal=TERM "$(unit "$n")"; echo "-- it did not end within 400 s" >>"$text"; }
        got=$(drawn "$(said_of "$n")"); bad=; cp "$(said_of "$n")" "$log/after-$n-pictures.txt"
        declare -F complaints >/dev/null && bad=$(complaints "$from" | head -n 3)
        if grep -q 'cannot go on yet' "$text"; then
            later=1; echo "$(name "$n"): NOT YET. $(grep -h 'cannot go on yet' "$text" | tail -n 1 | sed 's/^!! *//; s/ To start it from its last save.*//')" | tee -a "$result"
            continue
        elif [ "$(grep -c '^D3D1[12] device' "$(said_of "$n")")" != 1 ]; then
            echo "$(name "$n"): FAILED, it was started from the beginning. $(reason "$text")" >"$d/done-$n"
        elif [ -z "$got" ]; then
            echo "$(name "$n"): FAILED, it did not go on to its end. $(reason "$(said_of "$n")"; reason "$text")" >"$d/done-$n"
        elif [ "$got" != "$want" ] || ! grep -q '^final good' "$(said_of "$n")"; then
            echo "$(name "$n"): FAILED, the pictures are not the right ones ($got, not $want). $(reason "$(said_of "$n")")" >"$d/done-$n"
        elif [ -n "$bad" ]; then
            echo "$(name "$n"): FAILED, the graphics driver reports a fault: $bad" >"$d/done-$n"
        else
            echo "$(name "$n"): GOOD. All $frames pictures are right, those before the restart and those after it." >"$d/done-$n"; good=$((good + 1))
        fi
        tee -a "$result" <"$d/done-$n"
    done
    declare -F log_is_readable >/dev/null && log_is_readable || echo "(The kernel's log cannot be read here, so nobody has looked for faults of the driver.)" | tee -a "$result"
    echo
    if [ $good = ${#all[@]} ]; then say "GOOD: suspended games come back after a restart on this computer."
    elif [ $later = 1 ]; then say "NOT FINISHED: do what it says above, then run \"$here/${0##*/} after\" again."
    else say "FAILED: see above."; fi | tee -a "$result"
    archive; [ $later = 1 ] || echo "To remove the test: $here/${0##*/} clean"
    [ $good = ${#all[@]} ]
}

remove() {
    # Only a folder that this test has made.
    [ -e "$d/$mark" ] || [ -z "$(ls -A "$d" 2>/dev/null)" ] || stop "$d is not this test's folder."
    rm -rf "${d:?}"
}
clean() {
    [ -e "$d" ] || { echo "There is nothing to remove."; exit 0; }
    surroundings; end_ours
    local n; for n in "${all[@]}"; do ! runs "$n" || stop "$(name "$n") does not end. Try again after a restart."; done
    remove; echo "Removed. Results stay in $here/results."
}

case $command in
before | after | clean)
    exec 9>"$here/.real-restart.lock"; flock -n 9 || stop "This test runs already in another terminal."
    "$command" 9>&- ;;
*) sed -n '2,/^set -/s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
