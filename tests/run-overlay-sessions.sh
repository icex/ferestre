#!/usr/bin/env bash
# Runs the in-game bar over a fullscreen Wine window on KWin, Sway, GNOME Shell
# and X11, each in a container of its own. Nothing opens on this desktop. The
# wayland runs are over a game with a Wayland window (tests/overlay_wayland.py).
#
#   tests/run-overlay-sessions.sh                     all sessions, all variants
#   tests/run-overlay-sessions.sh gnome kwin-mixed    only these
#   tests/run-overlay-sessions.sh --list
#
# Needs a local Docker. WORK (default /var/tmp/ferestre-overlay-test) holds the
# build and, under out/<name>, each run's report.json, logs and screenshots.
# A run with --known-failure passes only if exactly the checks listed for it in
# tests/overlay/known-failures.json fail.
# JOBS runs at once (default 2, two CPUs each). SKIP_BUILD=1 keeps the last build.
# On a busy machine SLOW=2 waits twice as long for each thing to happen.
# RUNTIME is an unpacked Ferestre runtime (the folder with files/bin/wine). The
# runs that end in -runtime start the game with its Wine, and are left out
# without one. It lets go of the pointer and the focus at other times than the
# distribution's Wine, so a change to how the bar takes them needs these runs.
# wayland-gamescope needs a graphics card.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/var/tmp/ferestre-overlay-test}
IMAGE=${IMAGE:-ferestre-bar-overlay-test}
# With a KWin that tells its windows, which Ubuntu's does not.
ARCH_IMAGE=${ARCH_IMAGE:-ferestre-bar-overlay-arch}
JOBS=${JOBS:-2}

# name | arguments of tests/overlay_session.py
RUNS="
kwin|--session kwin --extras
sway|--session sway --extras
gnome|--session gnome --extras
x11|--session x11 --extras
kwin-mixed|--session kwin --scales 1,2 --monitor 1 --cycles 4
sway-mixed|--session sway --scales 1,2 --monitor 1 --cycles 4
gnome-mixed|--session gnome --scales 1,2 --monitor 1 --cycles 4
kwin-fractional|--session kwin --scales 1,1.5 --monitor 1 --cycles 4
sway-fractional|--session sway --scales 1,1.5 --monitor 1 --cycles 4
gnome-fractional|--session gnome --scales 1,1.5 --monitor 1 --cycles 4
x11-two-outputs|--session x11 --scales 1,1 --monitor 1 --cycles 4
x11-double|--session x11 --scales 2 --overlay-env GDK_SCALE=2 --cycles 4
kwin-look|--session kwin --game-options look --cycles 4
sway-look|--session sway --game-options look --cycles 4
gnome-look|--session gnome --game-options look --cycles 4
x11-look|--session x11 --game-options look --cycles 4
kwin-d3d9|--session kwin --game-options d3d9 --cycles 1 --known-failure kwin-d3d9
sway-d3d9|--session sway --game-options d3d9 --cycles 1 --known-failure sway-d3d9
gnome-d3d9|--session gnome --game-options d3d9 --cycles 1 --known-failure gnome-d3d9
x11-d3d9|--session x11 --game-options d3d9 --cycles 1 --known-failure x11-d3d9
kwin-d3d9-keep|--session kwin --game-options d3d9 --keep-focus --expect-backend x11 --cycles 4
sway-d3d9-keep|--session sway --game-options d3d9 --keep-focus --expect-backend x11 --cycles 1 --known-failure sway-d3d9-keep
gnome-d3d9-keep|--session gnome --game-options d3d9 --keep-focus --cycles 4
x11-d3d9-keep|--session x11 --game-options d3d9 --keep-focus --cycles 4
x11-xfwm4|--session x11 --window-manager xfwm4 --cycles 4
kwin-no-library|--session kwin --overlay-env FERESTRE_LAYER_SHELL_LIBRARY=/missing --expect-backend x11 --cycles 4
sway-no-library|--session sway --overlay-env FERESTRE_LAYER_SHELL_LIBRARY=/missing --expect-unavailable library
kwin-runtime|--session kwin --extras --wine /runtime/files/bin/wine
sway-runtime|--session sway --extras --wine /runtime/files/bin/wine
gnome-runtime|--session gnome --extras --wine /runtime/files/bin/wine
x11-runtime|--session x11 --extras --wine /runtime/files/bin/wine
wayland-wine|--window wine
wayland-gamescope|--window gamescope
wayland-none|--window none
"

if [ "${1:-}" = --list ]; then
    sed -n 's/|.*//p' <<<"$RUNS"
    exit
fi

mkdir -p "$WORK/target" "$WORK/cargo" "$WORK/out"
limits=(--cpu-shares 64 --memory 8g --user "$(id -u):$(id -g)" -e HOME=/tmp)
gpu=()
for node in /dev/dri/renderD*; do
    [ -e "$node" ] && gpu=(--device "$node" --group-add "$(stat -c %g "$node")") && break
done
# Gamescope looks for the card itself, too.
cards=()
for node in /dev/dri/card* /dev/dri/renderD*; do
    [ -e "$node" ] && cards+=(--device "$node" --group-add "$(stat -c %g "$node")")
done

runtime=()
[ -z "${RUNTIME:-}" ] || runtime=(-v "$RUNTIME:/runtime:ro")

if [ -z "${SKIP_BUILD:-}" ]; then
    nice -n 19 docker build -t "$IMAGE" "$REPO/tests/overlay"
    nice -n 19 docker run --rm --init --name "ferestre-bar-overlay-build-$$" "${limits[@]}" --cpus 4 \
        -v "$REPO:/src:ro" -v "$WORK:/work" -e CARGO_TARGET_DIR=/work/target -e CARGO_HOME=/work/cargo \
        -w /src "$IMAGE" sh -ec '
            cargo build --locked -j 4 -p ferestre-overlay
            cargo test --locked -j 4 -p ferestre-overlay
            x86_64-w64-mingw32-gcc -O1 -Wall -Werror -o /work/game.exe tests/overlay/game.c \
                -ld3d9 -lgdi32 -luser32'
    if [ $# -eq 0 ] || [[ " $* " = *" wayland-"[wg]* ]]; then
        nice -n 19 docker build -t "$ARCH_IMAGE" -f "$REPO/tests/overlay/Dockerfile.arch" "$REPO/tests/overlay"
        nice -n 19 docker run --rm --init --name "ferestre-bar-overlay-build-arch-$$" "${limits[@]}" --cpus 4 \
            -v "$REPO:/src:ro" -v "$WORK:/work" -e CARGO_TARGET_DIR=/work/target-arch -e CARGO_HOME=/work/cargo \
            -w /src "$ARCH_IMAGE" cargo build --locked -j 4 -p ferestre-overlay
    fi
fi

one() {
    local name=$1 out=$WORK/out/$1 image=$IMAGE target=target test=overlay_session devices=("${gpu[@]}")
    case $name in
    wayland-none) test=overlay_wayland ;;
    wayland-*) test=overlay_wayland image=$ARCH_IMAGE target=target-arch devices=("${cards[@]}") ;;
    esac
    rm -rf "$out"
    mkdir -p "$out"
    # shellcheck disable=SC2086 # the arguments are words
    if docker run --rm --init --name "ferestre-bar-overlay-$name-$$" "${limits[@]}" "${devices[@]}" "${runtime[@]}" --cpus 2 \
        --shm-size 1g --tmpfs /tmp/.X11-unix:mode=1777 -e SLOW="${SLOW:-1}" -v "$REPO:/src:ro" -v "$WORK:/work" "$image" \
        timeout 900 python3 "/src/tests/$test.py" --overlay "/work/$target/debug/ferestre-overlay" \
        --game /work/game.exe --out "/work/out/$name" $2 >"$out/output.txt" 2>&1; then
        case $2 in
        *--known-failure*) echo "known failure $name" ;;
        *) echo "pass $name" ;;
        esac
    else
        echo "FAIL $name"
        # Without a check that failed, the run itself did.
        { grep -E '^FAIL' "$out/output.txt" || tail -5 "$out/output.txt"; } | head -20 | sed 's/^/     /'
        return 1
    fi
}

failed=0 running=0 found=0
while IFS='|' read -r name arguments; do
    [ -n "$name" ] || continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    found=$((found + 1))
    if [[ $name = *-runtime ]] && [ -z "${RUNTIME:-}" ]; then
        echo "left out $name: RUNTIME is not set"
        continue
    fi
    if [ "$name" = wayland-gamescope ] && [ ${#cards[@]} -eq 0 ]; then
        echo "left out $name: there is no graphics card"
        continue
    fi
    if [ "$running" -ge "$JOBS" ]; then
        wait -n || failed=1
        running=$((running - 1))
    fi
    one "$name" "$arguments" &
    running=$((running + 1))
done <<<"$RUNS"
while [ "$running" -gt 0 ]; do
    wait -n || failed=1
    running=$((running - 1))
done
if [ "$found" -eq 0 ] || { [ $# -gt 0 ] && [ "$found" -ne $# ]; }; then
    echo "unknown name; see --list" >&2
    exit 2
fi
echo "reports: $WORK/out"
exit "$failed"
