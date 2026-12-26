#!/usr/bin/env bash
# Runs the in-game bar's widgets on private Sway and X11 sessions: what a
# player can do with them, what the closed bar costs, and a picture of every
# widget in every state. Nothing opens on this desktop, and nothing is reached
# over the network. See tests/overlay_widgets.py.
#
# The checks also start the bar the way `ferestre run` does, with its own workers
# on a stand-in for the Xodus client and a private sound server.
#
#   tests/run-overlay-widgets.sh             the checks and the idle cost
#   tests/run-overlay-widgets.sh checks      only the checks
#   tests/run-overlay-widgets.sh idle        only the idle cost
#   tests/run-overlay-widgets.sh shots       the pictures, in WORK/out/shots
#   tests/run-overlay-widgets.sh friends     those of Friends, in WORK/out/friends
#   tests/run-overlay-widgets.sh games       those of Games, in WORK/out/games
#
# Needs a local Docker, and the image and build of tests/run-overlay-sessions.sh:
# run that first, or SKIP_BUILD=1 with a build in WORK (default
# /var/tmp/ferestre-overlay-test). The pictures are for looking at; only the
# checks and the idle cost can fail. On a busy machine SLOW=3 waits three times
# as long for everything, and GSK_RENDERER=cairo draws without OpenGL, which
# the processor does here.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/var/tmp/ferestre-overlay-test}
IMAGE=${IMAGE:-ferestre-bar-overlay-test}
WHAT=${1:-all}
mkdir -p "$WORK/target" "$WORK/cargo" "$WORK/sdl" "$WORK/out"

inside() {
    nice -n 19 docker run --rm --init --name "ferestre-bar-widgets-$$-$1" --cpus 4 --cpu-shares 64 --memory 8g \
        --shm-size 1g --tmpfs /tmp/.X11-unix:mode=1777 --user "$(id -u):$(id -g)" -e HOME=/tmp \
        -e CHECKS="${CHECKS:-}" -e SLOW="${SLOW:-1}" ${GSK_RENDERER:+-e GSK_RENDERER="$GSK_RENDERER"} -e CARGO_TARGET_DIR=/work/target -e CARGO_HOME=/work/cargo \
        "${gpu[@]}" "${network[@]}" -v "$REPO:/src:ro" -v "$WORK:/work" -w /src "$IMAGE" "${@:2}"
}
gpu=()
for node in /dev/dri/renderD*; do
    [ -e "$node" ] && gpu=(--device "$node" --group-add "$(stat -c %g "$node")") && break
done

network=()
if [ -z "${SKIP_BUILD:-}" ]; then
    nice -n 19 docker build -t "$IMAGE" "$REPO/tests/overlay"
    inside build cargo build --locked -j 4 -p ferestre-overlay -p ferestre-cli -p ferestre-gui
fi
network=(--network none)
inside tone x86_64-w64-mingw32-gcc -O1 -Wall -Werror -o /work/tone.exe tests/bar_audio/tone.c -lwinmm
inside sdl gcc -shared -fPIC -Wall -Werror -o /work/sdl/libSDL2-2.0.so.0 tests/overlay/fake_sdl.c

widgets() {
    local out=$1
    shift
    inside "$out" timeout 3600 python3 tests/overlay_widgets.py "$@" \
        --overlay /work/target/debug/ferestre-overlay --ferestre /work/target/debug/ferestre \
        --sdl /work/sdl --tone /work/tone.exe --out "/work/out/$out"
}
failed=0
case $WHAT in all | checks)
    for session in ${SESSION:-x11 sway}; do
        widgets "widgets-$session" checks --session "$session" || failed=1
    done
    ;;
esac
case $WHAT in all | idle)
    widgets idle-x11 idle --session x11 || failed=1
    widgets idle-sway idle --session sway || failed=1
    ;;
esac
if [ "$WHAT" = friends ]; then
    widgets friends friends --size 1920x1080 || failed=1
fi
if [ "$WHAT" = games ]; then
    for size in 1280x720 2560x1440; do
        widgets games games --size $size || failed=1
    done
fi
if [ "$WHAT" = shots ]; then
    for scene in busy light; do
        for size in 1280x720 1920x1080 3440x1440; do
            widgets shots shots --size $size --scene $scene || failed=1
        done
        # One small screen's worth of space and one large one's.
        widgets shots shots --size 1920x1080 --scale 1.5 --scene $scene || failed=1
        widgets shots shots --size 2880x1620 --scale 1.5 --scene $scene || failed=1
    done
fi
echo "reports: $WORK/out"
exit "$failed"
