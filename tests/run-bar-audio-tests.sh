#!/usr/bin/env bash
# Checks that the in-game bar's volume control changes the game's streams and
# no others, on a private PipeWire in a container. Nothing is heard, and the
# sound server of this machine is not reached.
#
#   tests/run-bar-audio-tests.sh
#
# Needs a local Docker and the image of tests/overlay/Dockerfile, which
# tests/run-overlay-sessions.sh makes. WORK (default
# /var/tmp/ferestre-bar-audio-test) holds the build. The crates must have been
# fetched there once: FETCH=1 lets the build use the network, the tests never do.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/var/tmp/ferestre-bar-audio-test}
IMAGE=${IMAGE:-ferestre-bar-overlay-test}

mkdir -p "$WORK/target" "$WORK/cargo"
limits=(--rm --init --cpus 4 --cpu-shares 64 --memory 8g --user "$(id -u):$(id -g)" -e HOME=/tmp
    -v "$REPO:/src:ro" -v "$WORK:/work" -w /src)
network=none offline=--offline
if [ -n "${FETCH:-}" ]; then
    network=bridge offline=
fi

# shellcheck disable=SC2086 # empty means no argument
nice -n 19 docker run --name "ferestre-bar-audio-build-$$" "${limits[@]}" --network $network \
    -e CARGO_TARGET_DIR=/work/target -e CARGO_HOME=/work/cargo "$IMAGE" sh -ec "
        cargo build --locked $offline -j 4 -p ferestre-core --example bar_audio
        x86_64-w64-mingw32-gcc -O1 -Wall -Werror -o /work/tone.exe tests/bar_audio/tone.c -lwinmm
        x86_64-w64-mingw32-gcc -O1 -Wall -Werror -o /work/starter.exe tests/bar_audio/starter.c"

# As root and with these rights for the sandbox that bubblewrap makes in it.
docker run --name "ferestre-bar-audio-$$" "${limits[@]}" --network none --user 0 --cap-add SYS_ADMIN \
    --security-opt seccomp=unconfined --security-opt apparmor=unconfined --security-opt systempaths=unconfined "$IMAGE" \
    timeout 300 python3 /src/tests/bar_audio_session.py \
    --control /work/target/debug/examples/bar_audio --game /work/tone.exe \
    --starter /work/starter.exe

# Without libpulse the bar says so.
said=$(docker run --name "ferestre-bar-audio-none-$$" "${limits[@]}" --network none \
    -v /dev/null:/usr/lib/x86_64-linux-gnu/libpulse.so.0:ro "$IMAGE" \
    sh -c '(sleep 1) | /work/target/debug/examples/bar_audio /tmp $$')
case $said in
*Unavailable*libpulse*) echo "ok    a missing libpulse is reported" ;;
*)
    echo "FAIL  a missing libpulse is reported: $said"
    exit 1
    ;;
esac
