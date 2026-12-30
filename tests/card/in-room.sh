#!/bin/bash
# in-room.sh OUT DIR PREFIX RUNTIME "SECONDS..." COMMAND...: runs COMMAND in a room of
# ferestre-room, and after each of SECONDS keeps it in a file, which ends it, sees that
# all of its processes are gone, and brings it back from that file alone.
# OUT has ferestre-room, criu and ferestre-card-notes.so; PREFIX is a folder with `pfx`.
#
# REFUSED=TEXT: it must not be kept, for this reason, and go on. AWAY=SECONDS: how long nothing
# of it is there. BREAK=1: first it is brought back from a damaged copy of the file, and by a
# program that is killed on the way, neither of which may leave anything running or spoil the file.
#
# FILL=1: a second program is on the card while it comes back and after, and has taken the
# places that the driver had given it. FAILS_OUT="N...", FAILS_IN="N...": with ferestre-room-faults
# (`--features faults`) call N for the card fails as it is kept, or brought back. It must go on
# as before, or leave nothing running and the file as it was.
#
# The key of the save goes to a file and not to the login's systemd: these are only tests.
set -u
out=$1 dir=$2 prefix=$3 runtime=$4 pauses=$5; shift 5
id=0123456789abcdef state=$dir/state place=$dir/place
mkdir -p "$place" "$dir/bin" "$prefix/pfx/drive_c/users"; rm -rf "$state" "${place:?}/$id"*
cat >"$dir/bin/systemd-creds" <<'X'
#!/bin/sh
exec cat
X
chmod +x "$dir/bin/systemd-creds"
export PATH=$dir/bin:$PATH
# The last tries' logs, for whoever looks for a fault.
mkdir -p "$dir/logs"; rm -f "$dir"/logs/*; export FERESTRE_CRIU_LOGS=$dir/logs
cat >"$dir/about.json" <<X
{"id":"$id","product-id":"LOCAL-T","name":"Test","prefix":"$prefix","game":"$out","runtime":"$runtime","suspended-at":$(date +%s)}
X
now() { date +%s%N; }
ms() { echo $((($(now) - $1) / 1000000)); }
below() { local it; for it in $(cat /proc/"$1"/task/*/children 2>/dev/null); do echo "$it"; below "$it"; done; }
wait_for_state() { local i; for ((i = 0; i < 600; i++)); do [ -s "$state" ] && return; kill -0 "$1" 2>/dev/null || return 1; sleep 0.1; done; return 1; }

"$out/ferestre-room" start "$state" -- "$@" & game=$!
wait_for_state $game || { echo "away: no room" >&2; exit 1; }
for pause in $pauses; do
    sleep "$pause"
    read -r first _ <"$state"; all="$first $(below "$first")"
    [ "$(wc -w <<<"$all")" -gt 2 ] || { echo "away: it had ended before it was kept" >&2; exit 3; }
    for n in ${FAILS_OUT:-}; do
        if FAIL_OUT=$n "$out/ferestre-room-faults" save "$state" "$place" "$out/criu" "$dir/about.json" >/dev/null 2>"$dir/said"; then
            echo "out $n: SAVED $(tr '\n' ' ' <"$dir/said")" >&2; swallowed=1; break; fi
        echo "out $n: $(tr '\n' ' ' <"$dir/said")" >&2
        [ -z "$(ls -d "$place/$id"* 2>/dev/null)" ] || { echo "out $n: LEFT $(ls "$place")" >&2; exit 1; }
        sleep 0.05; for it in $all; do [[ $(ps -o stat= -p "$it") = T* ]] && { echo "out $n: STANDS STILL" >&2; exit 1; }; done
    done
    began=$(now)
    [ -n "${swallowed:-}" ] && size=0 || size=$("$out/ferestre-room" save "$state" "$place" "$out/criu" "$dir/about.json" 2>"$dir/said") || {
        cat "$dir/said" >&2
        if [ -n "${REFUSED:-}" ] && grep -q "$REFUSED" "$dir/said"; then echo "away: ok, refused" >&2; continue; fi
        echo "away: NOT KEPT" >&2; kill -9 "$first"; exit 1; }
    cat "$dir/said" >&2
    [ -z "${REFUSED:-}" ] || { echo "away: KEPT, though it must not be" >&2; exit 1; }
    took=$(ms "$began")
    wait $game
    for ((i = 0; i < 100; i++)); do
        left=; for it in $all; do [ -e /proc/"$it" ] && left+=" $it"; done
        [ -z "$left" ] && break; sleep 0.05
    done
    [ -z "$left" ] || { echo "away: still there:$left" >&2; exit 1; }
    echo "away: kept in $took ms, $((size >> 20)) MB; $(wc -w <<<"$all") processes gone" >&2
    sleep "${AWAY:-0}"
    if [ -n "${FILL:-}" ]; then "$out/card-state" --mb 4 --loops 8 --rounds 200 --every 50 --pause 20 --maps 6 >>"$dir/filler" 2>&1 & sleep 0.4; fi
    if [ -n "${BREAK:-}" ]; then
        broken=$dir/broken/$id; rm -rf "$dir/broken"; mkdir -p "$dir/broken"; cp -a "$place/$id" "$broken"
        # In the middle of it is what was on the card.
        printf 'x' | dd of="$broken/game" bs=1 seek=$((size / 2)) conv=notrunc status=none
        rm -f "$state"
        "$out/ferestre-room" resume "$state" "$broken" "$out/criu" "$dir/about.json" 2>"$dir/said" & game=$!
        wait $game && { echo "away: BACK from a damaged file" >&2; exit 1; }
        cat "$dir/said" >&2
        grep -q "damaged" "$dir/said" && [ ! -e "$state" ] || { echo "away: the damage was not seen" >&2; exit 1; }
        rm -rf "$dir/broken"
        seen=
        for after in 0.05 0.08 0.11 0.14 0.17; do
            setsid "$out/ferestre-room" resume "$state" "$place/$id" "$out/criu" "$dir/about.json" 2>/dev/null & game=$!
            sleep $after; [ -d "$place/$id" ] || { echo "away: killed too late" >&2; wait $game; exit $?; }
            left=$(below $game); seen+="after $after s: $(wc -w <<<"$left") "; kill -9 $game; wait $game 2>/dev/null; sleep 0.5
            # The room's first may stay, and what stands still in it; none may run.
            for it in $left; do
                [[ $(ps -o stat= -p "$it") = [RD]* ]] && { echo "away: something runs on" >&2; exit 1; }
                kill -9 "$it" 2>/dev/null
            done
            sleep 0.2
        done
        echo "away: neither a damaged copy nor 5 kills on the way did any harm ($seen)" >&2
    fi
    rm -f "$state"; sum=$( [ -n "${FAILS_IN:-}" ] && sha256sum "$place/$id/game")
    for n in ${FAILS_IN:-}; do
        rm -f "$state"
        if FAIL_IN=$n timeout 60 "$out/ferestre-room-faults" resume "$state" "$place/$id" "$out/criu" "$dir/about.json" 2>"$dir/said"; then
            echo "in $n: BACK $(tr '\n' ' ' <"$dir/said")" >&2; echo "away: ok, back" >&2; exit 0; fi
        echo "in $n: $(tr '\n' ' ' <"$dir/said")" >&2
        [ ! -e "$state" ] || { echo "in $n: RUNS (or did not end) " >&2; exit 1; }
        [ "$(sha256sum "$place/$id/game")" = "$sum" ] || { echo "in $n: THE SAVE CHANGED" >&2; exit 1; }
        pgrep -f "^$out/card-state" >/dev/null && { echo "in $n: SOMETHING IS LEFT" >&2; exit 1; }
    done
    rm -f "$state"; began=$(now)
    "$out/ferestre-room" resume "$state" "$place/$id" "$out/criu" "$dir/about.json" & game=$!
    wait_for_state $game || { echo "away: NOT BACK" >&2; exit 1; }
    echo "away: ok, back in $(ms "$began") ms" >&2
done
wait $game
