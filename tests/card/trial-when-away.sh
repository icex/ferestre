#!/bin/bash
# trial-when-away.sh DIR: waits until nobody is at this computer and no game is there, and then runs
# the stages of trial.sh that are still missing, harmless ones first. It ends what it started within a
# second or two when somebody is back, and goes on the next time. DIR/RESULT.txt says how it went.
#
# It starts only if for 5 minutes in a row: every desktop session was locked, no
# game or Wine was there, running or suspended, nothing else had 1 GB of the card, and there was no
# DIR/HOLD (nor $TRIAL_HOLD). To stop it: make DIR/HOLD, or end this script. It never touches a program that it did
# not start. What is kept goes to memory (/dev/shm) and
# the programs are small, so about 3 GB are written to the disk in all.
#
# WAIT_HOURS=72: how long it waits in all. QUIET=300: the seconds above. ONLY_LOOK=1: say what it
# would wait for now, and end. At a fault it writes DIR/STOPPED and does not go on, also if it is started
# again, until that is understood and the file removed. A mistake of the trial can reset the card, which ends the desktop:
# start this only with the person's agreement, and with their work saved.
set -u
here=$(dirname "$(readlink -f "$0")")
dir=$(cd "${1:?DIR}" && pwd)
quiet=${QUIET:-300} until=$((SECONDS + ${WAIT_HOURS:-72} * 3600))
stages=(look files raw-plain raw-look raw-once raw-many raw-numbers vk-plain vk-compute vk-draw vk-many
    d3d11-plain d3d11-anew d3d12-plain d3d12-anew screen away-raw away-more away-maps away-faults away-damaged
    away-vk away-d3d11 away-d3d12 away-window away-screen-d3d11 away-screen-d3d12 away-large)
results=$dir/results; mkdir -p "$results"
exec 9>"$dir/waits"; flock -n 9 || { echo "it waits already"; exit 1; }
export TRIAL_KEEP=/dev/shm/ferestre-card-trial-$UID TRIAL_WAIT=600 TRIAL_MB=${TRIAL_MB:-8}

. "$here/kernel-log.sh"

# Empty: nobody is at it. Otherwise why that cannot be said.
is_back() {
    [ -e "$dir/HOLD" ] || { [ -n "${TRIAL_HOLD:-}" ] && [ -e "$TRIAL_HOLD" ]; } && { echo "there is a HOLD"; return; }
    not_locked
}
# Empty: now. Otherwise what is in the way.
in_the_way() {
    local pid name size
    name=$(is_back); [ -z "$name" ] || { echo "$name"; return; }
    # A suspended game's processes are there too: they stand still. One that has ended (Z) may
    # stay in the list for days, until who started it looks.
    for pid in /proc/[0-9]*; do
        name=$(cat "$pid/comm" 2>/dev/null) || continue
        case $name in
        wineserver* | winedevice.exe | services.exe | wine | wine64* | gamescope* | reaper | ferestre-room* | graphics-keepe* | *.exe)
            grep -q '^State:.*[ZX] ' "$pid/status" 2>/dev/null || { echo "a game or Wine is there ($name)"; return; } ;;
        esac
    done
    name=$(ferestre_games | head -1); [ -z "$name" ] || { echo "a game is there ($name)"; return; }
    # Some end while we look, which must not hide the others. "Total" is also counted
    # if the driver has moved it out to normal memory; the other numbers were seen to be far too large.
    while IFS=: read -r pid _ size; do
        [ "${size//[^0-9]/}" -gt 1048576 ] || continue
        name=$(cat "$(cut -d/ -f1-3 <<<"$pid")/comm" 2>/dev/null)
        case $name in "" | kwin_wayland | kwin_x11 | gnome-shell | Xorg | Xwayland | plasmashell) ;; *) echo "a program has more than 1 GB of the card ($name)"; return ;; esac
    done < <(printf '%s\0' /proc/[0-9]*/fdinfo/* | xargs -0 grep -HsE '^drm-total-vram:.* KiB')
}
if [ -n "${ONLY_LOOK:-}" ]; then now=$(in_the_way); echo "${now:-nothing is in the way}"; exit; fi

missing() { local it; for it in "${stages[@]}"; do [ -e "$results/$it.good" ] || echo "$it"; done; }
tell() { # HOW: writes the result anew, in one go
    { echo "Card trial: $1"; echo "Written $(date '+%F %T'), boot $(uptime -s), $(uname -r)"; echo
      local it state
      for it in "${stages[@]}"; do
          state="not run"; [ -e "$results/$it.good" ] && state=good
          [ -e "$dir/STOPPED" ] && [ "$(cut -d: -f1 "$dir/STOPPED")" = "$it" ] && state="STOPPED: $(cut -d: -f2- "$dir/STOPPED")"
          printf '%-18s %s\n' "$it" "$state"
      done
      echo; echo "How long games stood still, and how big what was kept is:"
      grep -o 'away.*: [0-9]* of.*' "$results/log" 2>/dev/null | tail -60
      echo; echo "Stopped $(cat "$dir/interrupted" 2>/dev/null || echo 0) times because somebody was back. All files: $results"
    } >"$dir/RESULT.new"; mv "$dir/RESULT.new" "$dir/RESULT.txt"; sync "$dir/RESULT.txt"
}
export TRIAL_ID=$$
trial= stage= began=
wrong() { [ -e "$dir/STOPPED" ] || echo "$1: $2" >"$dir/STOPPED"; sync "$dir/STOPPED"; }
# Whether the kernel has complained while a stage ran that was not let to its end, or up to a
# minute later: it takes a while until it says that work stands still.
look_back() {
    local name from to said
    read -r name from to 2>/dev/null <"$dir/cut" || return
    said=$(complaints "$from" $((to + 60)) | head -c 300)
    if [ -n "$said" ]; then wrong "$name" "somebody was back, and the kernel complains: $said"
    elif [ "$(date +%s)" -gt $((to + 70)) ]; then rm -f "$dir/cut"; fi
}
end_ours() {
    [ -n "$trial" ] || return
    # The script first, so that it takes this for no fault; then what has left its group
    # but not its scope: a room, a desktop.
    kill -KILL -- "-$trial" 2>/dev/null
    local mine="ferestre-card-trial-$$-*.scope" i
    for ((i = 0; i < 100; i++)); do
        systemctl --user kill --signal=KILL "$mine" 2>/dev/null
        [ -n "$(systemctl --user list-units --plain --no-legend "$mine" 2>/dev/null)" ] || break
        sleep 0.1
    done
    [ $i -lt 100 ] || wrong "$stage" "its programs cannot be ended"
    trial=
    echo "$stage $began $(date +%s)" >"$dir/cut"; rm -f "$dir/running"
    sleep 1; look_back
}
trap 'end_ours; rm -rf "$TRIAL_KEEP"; how="ended before it was done"; [ -e "$dir/STOPPED" ] && how="STOPPED, something was wrong"; tell "$how"; exit 143' TERM INT HUP
# Only a computer that stood still or was reset leaves this behind.
[ -e "$dir/running" ] && { wrong "$(cat "$dir/running")" "the computer, or this script, ended in the middle of it"; rm -f "$dir/running"; }
log_is_readable || { tell "not begun: the kernel's log cannot be read, so no fault would be seen"; exit 1; }
# While this runs the computer must not go to sleep; while it waits it may.
awake=(); systemd-inhibit --no-ask-password --what=sleep --mode=block true 2>/dev/null &&
    awake=(systemd-inhibit --no-ask-password --what=sleep --mode=block --who="Card trial" --why="Tests on the graphics card")

tell "waiting"
# For how long nothing was in the way. Counted from look to look: the clock also goes on while
# the computer sleeps, and then somebody has just woken it.
calm=0 looked=$SECONDS last=
while next=$(missing | head -1); [ -n "$next" ]; do
    look_back
    [ -e "$dir/STOPPED" ] && { rm -rf "$TRIAL_KEEP"; tell "STOPPED, something was wrong"; exit 1; }
    [ $SECONDS -lt $until ] || { rm -rf "$TRIAL_KEEP"; tell "the time to wait is over"; exit 75; }
    why=$(in_the_way)
    gap=$((SECONDS - looked)) looked=$SECONDS
    if [ -n "$why" ]; then
        [ "$why" = "$last" ] || echo "$(date +%T) waits: $why"
        last=$why calm=0; sleep "${LOOK_EACH:-10}"; continue
    fi
    if [ $gap -ge 0 ] && [ $gap -le 60 ]; then calm=$((calm + gap)); else calm=0; fi
    [ $calm -ge "$quiet" ] || { sleep 2; continue; }
    last=; echo "$(date +%T) $next"
    stage=$next began=$(date +%s)
    rm -f "$dir/cut"; echo "$stage" >"$dir/running"; sync "$dir/running" "$dir"
    setsid "${awake[@]}" "$here/trial.sh" "$dir" "$next" 9>&- & # a group of its own
    waited=$! trial=$waited back=
    while kill -0 $waited 2>/dev/null; do
        back=$(is_back); [ -z "$back" ] || break
        sleep 1
    done
    if [ -n "$back" ]; then
        echo "$(date +%T) stops: $back"; end_ours; wait $waited 2>/dev/null
        echo $(($(cat "$dir/interrupted" 2>/dev/null || echo 0) + 1)) >"$dir/interrupted"
        calm=0
    else
        wait $waited; status=$?; trial=
        # 75: something was in the way after all.
        [ $status = 0 ] || [ $status = 75 ] || wrong "$stage" "ended with $status without a reason"
        [ $status = 0 ] && [ ! -e "$results/$stage.good" ] && wrong "$stage" "ended without a result"
        rm -f "$dir/running"
        [ $status = 75 ] && { calm=0; sleep 5; }
    fi
    looked=$SECONDS
    tell "going on"
done
rm -rf "$TRIAL_KEEP"
tell "ALL GOOD"
