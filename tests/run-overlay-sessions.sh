#!/usr/bin/env bash
# Runs the in-game bar over a fullscreen Wine window on KWin, Sway, GNOME Shell
# and X11, each in a container of its own. Nothing opens on this desktop.
#
#   tests/run-overlay-sessions.sh                     all sessions, all variants
#   tests/run-overlay-sessions.sh gnome kwin-mixed    only these
#   tests/run-overlay-sessions.sh --list
#
# Needs a local Docker. WORK (default /var/tmp/ferestre-overlay-test) holds the
# build and, under out/<name>, each run's report.json, logs and screenshots.
# A run known to fail is shown as such and does not fail the script.
# JOBS runs at once (default 2, two CPUs each). SKIP_BUILD=1 keeps the last build.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/var/tmp/ferestre-overlay-test}
IMAGE=${IMAGE:-ferestre-bar-overlay-test}
JOBS=${JOBS:-2}

# name | arguments of tests/overlay_session.py | why it is known to fail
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
kwin-d3d9|--session kwin --game-options d3d9 --cycles 4|an exclusive fullscreen game minimizes itself without the focus
sway-d3d9|--session sway --game-options d3d9 --cycles 4|an exclusive fullscreen game minimizes itself without the focus
gnome-d3d9|--session gnome --game-options d3d9 --cycles 4|an exclusive fullscreen game minimizes itself without the focus
x11-d3d9|--session x11 --game-options d3d9 --cycles 4|an exclusive fullscreen game minimizes itself without the focus
kwin-d3d9-keep|--session kwin --game-options d3d9 --keep-focus --expect-backend x11 --cycles 4
sway-d3d9-keep|--session sway --game-options d3d9 --keep-focus --expect-backend x11 --cycles 4|Sway does not hand the pointer to an X11 panel
gnome-d3d9-keep|--session gnome --game-options d3d9 --keep-focus --cycles 4
x11-d3d9-keep|--session x11 --game-options d3d9 --keep-focus --cycles 4
x11-xfwm4|--session x11 --window-manager xfwm4 --cycles 4
kwin-no-library|--session kwin --overlay-env FERESTRE_LAYER_SHELL_LIBRARY=/missing --expect-backend x11 --cycles 4
sway-no-library|--session sway --overlay-env FERESTRE_LAYER_SHELL_LIBRARY=/missing --expect-backend x11 --cycles 4|Sway does not hand the pointer to an X11 panel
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

if [ -z "${SKIP_BUILD:-}" ]; then
    nice -n 19 docker build -t "$IMAGE" "$REPO/tests/overlay"
    nice -n 19 docker run --rm --init --name "ferestre-bar-overlay-build-$$" "${limits[@]}" --cpus 4 \
        -v "$REPO:/src:ro" -v "$WORK:/work" -e CARGO_TARGET_DIR=/work/target -e CARGO_HOME=/work/cargo \
        -w /src "$IMAGE" sh -ec '
            cargo build --locked -j 4 -p ferestre-overlay
            cargo test --locked -j 4 -p ferestre-overlay
            x86_64-w64-mingw32-gcc -O1 -Wall -Werror -o /work/game.exe tests/overlay/game.c \
                -ld3d9 -lgdi32 -luser32'
fi

one() {
    local name=$1 out=$WORK/out/$1
    rm -rf "$out"
    mkdir -p "$out"
    # shellcheck disable=SC2086 # the arguments are words
    if docker run --rm --init --name "ferestre-bar-overlay-$name-$$" "${limits[@]}" "${gpu[@]}" --cpus 2 \
        --shm-size 1g --tmpfs /tmp/.X11-unix:mode=1777 -v "$REPO:/src:ro" -v "$WORK:/work" "$IMAGE" \
        timeout 900 python3 /src/tests/overlay_session.py --overlay /work/target/debug/ferestre-overlay \
        --game /work/game.exe --out "/work/out/$name" $2 >"$out/output.txt" 2>&1; then
        echo "pass $name${3:+, though it was known to fail: $3}"
    elif [ -n "$3" ]; then
        echo "known failure $name: $3"
    else
        echo "FAIL $name"
        grep -E '^FAIL' "$out/output.txt" | head -20 | sed 's/^/     /' || true
        return 1
    fi
}

failed=0 running=0 found=0
while IFS='|' read -r name arguments known; do
    [ -n "$name" ] || continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    found=$((found + 1))
    if [ "$running" -ge "$JOBS" ]; then
        wait -n || failed=1
        running=$((running - 1))
    fi
    one "$name" "$arguments" "$known" &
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
