#!/bin/bash
# The trial on a real card, in stages from harmless to risky: trial.sh DIR STAGE...
#
# DIR/out has the built programs, DIR/rt/*/files the Windows runtime (for d3d-*), and
# DIR/results gets everything. A stage runs only if the one before it was good, the
# person is away (the screen is locked), and nothing else tests on the card. After
# each, the kernel's log is read. With anything wrong DIR/STOPPED is written, and no
# stage runs until a person or an agent has understood it and removed that file.
#
# Programs run without a window, session bus, sound or the person's home. Those of `screen`
# and `away-screen-...` have a window, on a desktop of their own that nobody sees.
# TRIAL_KEEP=DIR: what the room keeps goes there, and not to the disk: a folder in /dev/shm.
# TRIAL_MB=64: the size of the programs' largest buffers, and so of what goes to the disk.
# TRIAL_HOLD=FILE: another one that stops the runs, as DIR/HOLD does.
# TRIAL_FAKE=1 is for the container of run-fake.sh: a rehearsal without a card.
set -u
stages=(look files raw-plain raw-look raw-once raw-many raw-numbers vk-plain vk-compute vk-draw vk-many d3d11-plain d3d11-anew d3d12-plain d3d12-anew again large away-raw away-vk away-d3d11 away-d3d12 away-more away-maps away-faults away-damaged screen away-window away-screen-d3d11 away-screen-d3d12 away-large)
dir=$(cd "${1:?DIR}" && pwd); shift
fake=${TRIAL_FAKE:-}
[ $# = 0 ] && { echo "stages: ${stages[*]}"; exit 2; }
if [ -z "$fake" ] && [ -z "${TRIAL_LOCKED:-}" ]; then
    TRIAL_LOCKED=1 exec flock -w "${TRIAL_WAIT:-60}" -E 75 /var/tmp/card.lock "$0" "$dir" "$@"
fi
out=$dir/out results=$dir/results; keep=${TRIAL_KEEP:-$dir}; mkdir -p "$results" "$dir/home" "$dir/store" "$dir/room"
[ -z "${TRIAL_KEEP:-}" ] || { [ -L "$dir/room/place" ] || rm -rf "$dir/room/place"; mkdir -p "$keep/place"; ln -sfn "$keep/place" "$dir/room/place"; }
say() { echo "$(date +%T) $*" | tee -a "$results/log"; sync "$results/log"; }
stop() { say "STOP in $stage: $*"; echo "$stage: $*" >"$dir/STOPPED"; sync; exit 1; }
later() { say "not now: $*"; exit 75; }

. "$(dirname "$(readlink -f "$0")")/kernel-log.sh"
is_away() {
    # HOLD: no more runs now. AGREED: the person said to go on with the screen unlocked.
    [ -e "$dir/HOLD" ] || [ -e "${TRIAL_HOLD:-/nonexistent}" ] && return 1
    [ -e "$dir/AGREED" ] && return
    [ -z "$(not_locked)" ]
}
guard() {
    [ -e "$dir/STOPPED" ] && { say "stopped before: $(cat "$dir/STOPPED")"; exit 1; }
    [ -n "$fake" ] && return
    is_away || later "the person is back"
    # A reset would end these too, and not all take the lock.
    # Short runs of another session leave gaps: wait for one.
    local others i
    for ((i = 0; i < 600; i++)); do
        others=$({ pgrep -r D,R,S,T,t -l '^(gamescope|wineserver)'; ferestre_games; } | head -3 | tr '\n' ' ')
        [ -n "$others" ] || break
        sleep 1
    done
    is_away || later "the person is back"
    [ -z "$others" ] || later "other programs use the card or may: $others"
    local card=/sys/class/drm/renderD128/device used total
    [ "$(cat $card/vendor)" = 0x1002 ] || later "renderD128 is not the AMD card"
    used=$(cat $card/mem_info_vram_used) total=$(cat $card/mem_info_vram_total)
    [ $(((total - used) >> 20)) -gt 3000 ] || later "less than 3 GB of the card are free"
    [ "$(awk '/MemAvailable/ { print int($2 / 1024) }' /proc/meminfo)" -gt 8000 ] || later "less than 8 GB of memory are free"
    [ "$(df --output=avail -m "$dir" | tail -1)" -gt 10000 ] || later "less than 10 GB of the disk are free"
}
kernel_log() {
    [ -n "$fake" ] && return
    complaints "$since" >"$results/$stage.kernel"
    [ ! -s "$results/$stage.kernel" ]
}
run() { # NAME SECONDS COMMAND: with the script of `anew` on standard input
    local name=$1 limit=$2; shift 2
    guard
    local clean=(env -i PATH=/usr/bin:/bin LANG=C.UTF-8 "HOME=$dir/home" MESA_SHADER_CACHE_DISABLE=true)
    if [ -n "$fake" ]; then
        clean+=("LD_PRELOAD=$out/card-fake.so" NO_QUERY=1 ${SOFTWARE:+SOFTWARE=1} "VK_ICD_FILENAMES=${VK_ICD_FILENAMES:-}" "LD_LIBRARY_PATH=${LD_LIBRARY_PATH:-}")
        timeout -k 5 "$limit" "${clean[@]}" "$@"
    else
        clean+=(VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/radeon_icd.json)
        local unit=ferestre-card-trial-${TRIAL_ID:-$$}-$RANDOM
        systemd-run --user --scope --quiet --collect --unit "$unit" -p IOWeight=10 -p CPUWeight=20 -p MemoryMax=8G -p TasksMax=600 \
            nice -n 10 timeout -k 5 "$limit" "${clean[@]}" "$@"
        local status=$?
        systemctl --user stop "$unit.scope" 2>/dev/null
        (exit $status)
    fi >"$results/$name.out" 2>"$results/$name.err"
    local status=$?
    sleep 1
    kernel_log || stop "the kernel complains, see $results/$stage.kernel: $(head -c 300 "$results/$stage.kernel")"
    [ $status = 0 ] || { [ -n "$fake" ] && [[ $name = d3d* ]]; } || stop "$name ended with $status, see $results/$name.err"
}
last() { grep "^$2" "$results/$1.out" | tail -1 | tr -d '\r'; } # Windows ends lines so
same() { # NAME, what must be the same line as in NAME2
    [ -n "$(last "$1" "$3")" ] && [ "$(last "$1" "$3")" = "$(last "$2" "$3")" ] || stop "$1 has another result than $2: '$(last "$1" "$3")', not '$(last "$2" "$3")'"
}
notes=$out/ferestre-card-notes.so
[ -n "$fake" ] && notes+=":$out/card-fake.so"
anew() { # NAME SECONDS SCRIPT "TOOL OPTIONS" COMMAND
    local name=$1 limit=$2 script=$3 options=$4; shift 4
    run "$name" "$limit" "$out/card_anew" "$dir/store" $options -- env "LD_PRELOAD=$notes" "$@" < <(printf "$script")
    local wanted; wanted=$(grep -o 'anew' <<<"$script" | wc -l)
    [ "$(grep -c '^anew: ok' "$results/$name.err")" = "$wanted" ] || stop "$name was not moved $wanted times, see $results/$name.err"
}
# Less than a second each, as a program runs for 6 without the pauses for its moves.
random_script() { local i; for i in $(seq "$1"); do printf 'wait 0.%02d\\nanew\\n' "$((RANDOM % 90 + 10))"; done; }
state=("$out/card-state"); vk=("$out/vk-state")
small="--mb 4 --loops 8 --rounds 100 --every 20"
large="--mb ${TRIAL_MB:-64} --loops 200 --rounds 300 --every 50 --pause 20"
[ -n "$fake" ] && large="--mb 4 --loops 4 --rounds 300 --every 50 --pause 20"
# A desktop of our own that only takes in the pictures of a card-state, and gives them back or not.
# It stays in the group of this script (--foreground), and so ends with it.
beside() { # PATH OPTIONS
    rm -f "$1"
    env -i PATH=/usr/bin:/bin ${fake:+"LD_PRELOAD=$out/card-fake.so"} timeout --foreground 600 "$out/card-state" --desktop "$@" >"$results/$stage.desk" 2>&1 & helper=$!
    trap 'kill $helper 2>/dev/null' EXIT
    local i; for ((i = 0; i < 100; i++)); do [ -S "$1" ] && return; sleep 0.05; done
    stop "no desktop, see $results/$stage.desk"
}
no_more_beside() { kill $helper; wait $helper 2>/dev/null; trap - EXIT; }
away() { # NAME SECONDS "PAUSES" COMMAND: kept in a file, its processes ended, and brought back from it
    local name=$1 limit=$2 pauses=$3; shift 3
    run "$name" "$limit" env ${with:-NONE=} "$here/in-room.sh" "$out" "$dir/room" "$dir/room/compat" "$(ls -d "$dir"/rt/* 2>/dev/null | head -1)" "$pauses" "$@"
    [ "$(grep -c '^away: ok' "$results/$name.err")" = "$(wc -w <<<"$pauses")" ] || stop "$name did not come back each time, see $results/$name.err"
}
pause() { echo "$((RANDOM % $1 + $2)).$((RANDOM % 90 + 10))"; }
reference() { # by the processor, no card
    [ "$(cat "$results/$1.for" 2>/dev/null)" = "$2" ] && grep -q ^final "$results/$1.out" && return
    OMP_NUM_THREADS=8 nice -n 15 "$out/card-want" --cpu $2 >"$results/$1.out" || stop "no hash by the processor"
    echo "$2" >"$results/$1.for"
}
here=$(dirname "$(readlink -f "$0")")
wine=("$here/in-wine.sh" "$(ls -d "$dir"/rt/*/files 2>/dev/null | head -1)" "$dir/pfx")
wine_seen=("$here/in-wine.sh" "$(ls -d "$dir"/rt/*/files 2>/dev/null | head -1)" "$dir/pfx-window")
# KWin has the last picture of a window until it draws something else: this always draws.
beside_it="vkcube --wsi wayland"
frames=2500; [ -n "$fake" ] && frames=500
nap=5; [ -n "$fake" ] && nap=20

for stage; do
    before=
    for ((i = 1; i < ${#stages[@]}; i++)); do [ "${stages[i]}" = "$stage" ] && before=${stages[i - 1]}; done
    [ "$stage" = look ] || [ -n "$before" ] || { echo "no stage $stage"; exit 2; }
    case $stage in away-screen-*) before=screen ;; away-* | screen) before=d3d12-anew ;; esac
    [ -z "$before" ] || [ -e "$results/$before.good" ] || { say "$stage: first $before"; exit 2; }
    since=$(date +%s)
    guard
    say "begin $stage"
    case $stage in
    look)
        { uname -r; date; cat /proc/sys/kernel/yama/ptrace_scope; for f in user_queue vm_fault_stop gpu_recovery sched_jobs; do echo "$f $(cat /sys/module/amdgpu/parameters/$f 2>/dev/null)"; done
          pacman -Q mesa vulkan-radeon linux-cachyos-eac 2>/dev/null; cat /sys/class/drm/renderD128/device/mem_info_vram_{used,total} 2>/dev/null; free -m; df -h "$dir"; } >"$results/look.out" 2>&1
        [ -n "$fake" ] || log_is_readable || stop "the kernel's log cannot be read" ;;
    files)
        # What this kernel counts, and what it calls a file. No work for the card.
        [ -n "$fake" ] || run files 30 "$out/kernel-files"; [ -n "$fake" ] || grep -q "^kernel files: good" "$results/files.out" || stop "the kernel counts otherwise" ;;
    raw-plain)
        # The first work of our own on the card: short, then the real size.
        reference raw-want "--mb 1 --loops 1 --rounds 1"
        run raw-first 30 "${state[@]}" --mb 1 --loops 1 --rounds 1; same raw-first raw-want final
        reference raw-small-want "$small"; run raw-small 60 "${state[@]}" $small; same raw-small raw-small-want final
        reference raw-large-want "$large"; run raw-large 120 "${state[@]}" $large; same raw-large raw-large-want final ;;
    raw-look)
        anew raw-look 90 'wait 1.5\nanew\n' --look "${state[@]}" $large; same raw-look raw-large-want final ;;
    raw-once)
        anew raw-once 90 'wait 1.5\nanew\n' --check "${state[@]}" $large; same raw-once raw-large-want final ;;
    raw-many)
        for i in 1 2 3 4; do anew raw-many-$i 150 "$(random_script 3)" --check "${state[@]}" $large; same raw-many-$i raw-large-want final; done ;;
    raw-numbers)
        # Programs that look at the numbers of their work, unlike RADV.
        anew raw-fence 90 'wait 1.5\nanew\n' '' "${state[@]}" $large --wait fence; same raw-fence raw-large-want final
        anew raw-memory 90 'wait 1.5\nanew\n' '--advance 20000' "${state[@]}" $large --wait memory; same raw-memory raw-large-want final ;;
    vk-plain)
        for i in 1 2; do run vk-plain-$i 180 "${vk[@]}" --draw $large $([ -n "$fake" ] && echo --no-hash); done
        same vk-plain-1 vk-plain-2 final; same vk-plain-1 vk-plain-2 drawn
        run vk-plain-compute 180 "${vk[@]}" $large
        [ -n "$fake" ] || { same vk-plain-1 raw-large-want final; same vk-plain-compute raw-large-want final; } ;;
    vk-compute)
        anew vk-compute 150 'wait 2\nanew\n' --check "${vk[@]}" $large; same vk-compute vk-plain-compute final ;;
    vk-draw)
        anew vk-draw 180 'wait 2.5\nanew\n' --check "${vk[@]}" --draw $large $([ -n "$fake" ] && echo --no-hash)
        same vk-draw vk-plain-1 final; same vk-draw vk-plain-1 drawn ;;
    vk-many)
        for i in 1 2 3; do anew vk-many-$i 200 "wait 1.5\\n$(random_script 3)" --check "${vk[@]}" --draw $large $([ -n "$fake" ] && echo --no-hash)
            same vk-many-$i vk-plain-1 final; same vk-many-$i vk-plain-1 drawn; done ;;
    d3d11-plain | d3d12-plain)
        n=${stage:3:2}
        for i in 1 2; do run d3d$n-plain-$i 240 "${wine[@]}" "$out/frames$n.exe" $frames $nap; done
        same d3d$n-plain-1 d3d$n-plain-2 drawn
        [ -n "$fake" ] || [ "$(last d3d$n-plain-1 final)" = "final good, wrong frames 0 of $frames" ] || stop "$(last d3d$n-plain-1 final)" ;;
    d3d11-anew | d3d12-anew)
        n=${stage:3:2}
        for i in 1 2; do anew d3d$n-anew-$i 300 'wait 6\nanew\nwait 1\nanew\n' --check "${wine[@]}" "$out/frames$n.exe" $frames $nap
            same d3d$n-anew-$i d3d$n-plain-1 drawn; same d3d$n-anew-$i d3d$n-plain-1 final; done ;;
    again)
        # Other sizes, seeds and moments: 20 programs of each kind.
        # What was good stays so, as other programs may come between.
        for i in {1..20}; do
            [ -e "$results/again-$i.done" ] && continue
            RANDOM=$((i * 101))
            size="--mb $((RANDOM % 60 + 5)) --seed $RANDOM --loops 10 --rounds $((RANDOM % 50 + 250)) --every 50 --pause 20"
            reference again-want-$i "$size"
            anew again-raw-$i 150 "$(random_script 5)" --check "${state[@]}" $size; same again-raw-$i again-want-$i final
            run again-plain-$i 180 "${vk[@]}" --draw $size; same again-plain-$i again-want-$i final
            anew again-vk-$i 200 "wait 1\\n$(random_script 4)" --check "${vk[@]}" --draw $size
            same again-vk-$i again-want-$i final; same again-vk-$i again-plain-$i drawn
            n=$((11 + i % 2))
            anew again-d3d$n-$i 300 "wait 6\\n$(random_script 4)" --check "${wine[@]}" "$out/frames$n.exe" $frames $nap
            same again-d3d$n-$i d3d$n-plain-1 drawn; same again-d3d$n-$i d3d$n-plain-1 final
            touch "$results/again-$i.done"; say "again: $i of 20"
        done ;;
    large)
        # As much as the test program takes: 768 MB of the card.
        size="--mb 256 --loops 200 --rounds 200 --every 50 --pause 20"
        run large-plain 180 "${vk[@]}" --draw $size
        anew large-vk 200 'wait 3\nanew\nwait 1\nanew\n' --check "${vk[@]}" --draw $size
        same large-vk large-plain final; same large-vk large-plain drawn ;;
    away-raw | away-vk | away-d3d11 | away-d3d12)
        # 10 times each. What was good stays so.
        mkdir -p "$dir/room/compat"; what=${stage#away-}
        [ -e "$dir/pfx" ] && ln -sfn "$dir/pfx" "$dir/room/compat/pfx"
        for i in {1..10}; do
            [ -e "$results/$stage-$i.done" ] && continue
            RANDOM=$((i * 77)); name=$stage-$i
            case $what in
            raw) away $name 200 "$(pause 3 1)" "${state[@]}" $large; same $name raw-large-want final ;;
            vk) away $name 240 "$(pause 3 1)" "${vk[@]}" --draw $large; same $name vk-plain-1 final; same $name vk-plain-1 drawn ;;
            *) away $name 300 "$(pause 4 5) $(pause 2 1)" "${wine[@]}" "$out/frames${what#d3d}.exe" $frames $nap
                same $name $what-plain-1 drawn; same $name $what-plain-1 final ;;
            esac
            touch "$results/$stage-$i.done"; say "$stage: $i of 10, $(grep -o 'kept in.*MB\|back in.*' "$results/$name.err" | tr '\n' ' ')"
        done ;;
    away-more)
        # Memory that it lends to the card, a context with a priority, and waits with a
        # limit, on a clock that another start of the computer has another one of.
        for i in 1 2 3 4 5; do
            [ -e "$results/more-away-$i.done" ] && continue
            run more-plain 120 "${state[@]}" $large --lent --limits; same more-plain raw-large-want final
            with=AWAY=$((i * 2)) away more-away-$i 200 "$(pause 2 1) 1.5" "${state[@]}" $large --lent --limits
            same more-away-$i raw-large-want final; touch "$results/more-away-$i.done"
        done
        with=BREAK=1 away more-broken 200 1.5 "${state[@]}" $large --lent; same more-broken raw-large-want final
        # What must be refused, and the program goes on.
        with="REFUSED=another.program" away more-refused-other 120 2 "${state[@]}" $large --shares other
        same more-refused-other raw-large-want final
        # Files that it only made for itself are kept.
        for what in sync file; do away more-shares-$what 120 "2 1" "${state[@]}" $large --shares $what; same more-shares-$what raw-large-want final; done ;;
    away-maps)
        # Threads that map buffers as they are stopped, and the driver gives out other places after.
        # Long enough that a quick card is not done before it is kept for the third time.
        size="--mb 8 --loops 20 --rounds 1500 --every 250 --pause 20"; reference maps-want "$size"
        for i in {1..10}; do
            with=FILL=1 away maps-away-$i 120 "1.$((RANDOM % 90 + 10)) 0.3 0.2" "${state[@]}" $size --maps 8 --rest 150
            same maps-away-$i maps-want final
        done ;;
    away-faults)
        # About 35,000 calls each way, nearly all of which look for numbers.
        size="--mb 4 --loops 8 --rounds 1500 --every 500 --pause 20"; reference faults-want "$size"
        # The last of each list is about the last one, a copy of what a buffer holds.
        for way in OUT IN; do last=35241; [ $way = OUT ] && last=35263; for i in {1..6}; do
            list=$(seq $((i * 5 - 5)) $((i * 5 - 1)); seq $((17580 + i * 20)) 3 $((17599 + i * 20)); for n in {1..5}; do echo $((RANDOM * 32768 % 35230)); done; echo $((last - i)))
            with="FAILS_$way=$(echo $list)"; run faults-$way-$i 300 env "$with" "$here/in-room.sh" "$out" "$dir/room" "$dir/room/compat" "$(ls -d "$dir"/rt/* 2>/dev/null | head -1)" 1.2 "${state[@]}" $size --lent
            same faults-$way-$i faults-want final
        done; done ;;
    away-damaged)
        size="--mb 4 --loops 8 --rounds 120 --every 50 --pause 20"; reference damaged-want "$size"; mkdir -p "$dir/room/bin"; cp "$results/damaged-want.out" "$dir/room/want"
        run damaged 900 "$here/in-room-damaged.sh" "$out" "$dir/room" "$dir/room/compat" "$(ls -d "$dir"/rt/* 2>/dev/null | head -1)" "${state[@]}" $size
        same damaged damaged-want final ;;
    screen)
        # Only draws, as each game with a window does: does the desktop give its pictures back?
        for n in 11 12; do
            run screen-d3d$n 300 env -u VK_ICD_FILENAMES IN_WINDOW=1 "BESIDE=$beside_it" "$here/in-desktop.sh" "$dir/room" python3 "$here/lets-go.py" "$dir/room" \
                --times 5 "${wine_seen[@]}" "$out/frames$n.exe" $frames $nap
            [ "$(grep -c '^lets-go: ok' "$results/screen-d3d$n.out")" = 5 ] || stop "the desktop did not give the pictures back, see $results/screen-d3d$n.out"
            same screen-d3d$n d3d$n-plain-1 drawn; same screen-d3d$n d3d$n-plain-1 final
        done ;;
    away-window)
        # Pictures and syncobjs that a desktop had, by the kernel's calls alone.
        size="--mb 8 --loops 20 --rounds 300 --every 50 --pause 20"; reference window-want "$size"
        desk=$dir/room/desk; beside "$desk"
        for i in 1 2 3 4 5; do
            away window-away-$i 120 "3 1.$((RANDOM % 90 + 10))" "${state[@]}" $size --lent --window "$desk" --lets-go 60
            same window-away-$i window-want final; same window-away-$i window-want pictures
        done
        with="REFUSED=another.program" away window-there 120 3 "${state[@]}" $size --window "$desk"
        same window-there window-want final
        no_more_beside; beside "$desk" --keeps
        with="REFUSED=another.program" away window-kept-elsewhere 120 3 "${state[@]}" $size --window "$desk" --lets-go 60
        same window-kept-elsewhere window-want final
        no_more_beside ;;
    away-screen-d3d11 | away-screen-d3d12)
        # The whole way of a game but the restart: a window on a desktop, Wine lets go of it,
        # the game is kept and ended, and new processes go on with a window again.
        n=${stage#away-screen-d3d}; mkdir -p "$dir/room/screen-compat"; ln -sfn "$dir/pfx-window" "$dir/room/screen-compat/pfx"
        for i in 1 2 3 4 5; do
            name=$stage-$i; [ -e "$results/$name.done" ] && continue
            RANDOM=$((i * 131))
            pauses="$(pause 3 5) $(pause 2 2)"
            run $name 400 env -u VK_ICD_FILENAMES IN_WINDOW=1 "BESIDE=$beside_it" "$here/in-desktop.sh" "$dir/room" \
                "$here/in-room.sh" "$out" "$dir/room" "$dir/room/screen-compat" "$(ls -d "$dir"/rt/* 2>/dev/null | head -1)" "$pauses" "${wine_seen[@]}" "$out/frames$n.exe" $frames $nap
            [ "$(grep -c '^away: ok' "$results/$name.err")" = 2 ] || stop "$name did not come back each time, see $results/$name.err"
            same $name d3d$n-plain-1 drawn; same $name d3d$n-plain-1 final
            touch "$results/$name.done"; say "$stage: $i of 5, $(grep -o 'kept in.*MB\|back in.*' "$results/$name.err" | tr '\n' ' ')"
        done ;;
    away-large)
        # As many buffers as a real game had, most with several places.
        size="--mb 32 --loops 20 --rounds 400 --every 100 --pause 100"; [ -n "$fake" ] && size="--mb 4 --loops 4 --rounds 300 --every 100 --pause 100"
        many=20000; [ -n "$fake" ] && many=2000
        reference many-want "$size"
        away many-away 400 "8 3" "${state[@]}" $size --many $many --lent; same many-away many-want final
        say "$stage: $(grep -o 'kept in.*MB\|back in.*' "$results/many-away.err" | tr '\n' ' ')" ;;
    esac
    [ -n "$fake" ] || say "$stage: $(journalctl --since "@$since" -o cat --no-pager -t falco 2>/dev/null | grep -c 'Detected ptrace') warnings of falco"
    touch "$results/$stage.good"
    say "good $stage"
done
