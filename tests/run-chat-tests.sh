#!/usr/bin/env bash
# Runs ferestre-chat against local copies of its sites, in containers without
# a way to the internet. Nothing opens or sounds on this desktop.
#
#   tests/run-chat-tests.sh                   everything
#   tests/run-chat-tests.sh call-arch rules   only these
#   tests/run-chat-tests.sh --list
#
# Needs a local Docker. WORK (default /var/tmp/ferestre-chat-test) holds the
# builds and, under out/<name>, each run's output, log and screenshots.
# BAR_REPO is the checkout ferestre-overlay is built from (default this one).
# SKIP_BUILD=1 keeps the last build, and SKIP_IMAGES=1 the last images.
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/var/tmp/ferestre-chat-test}
BAR_REPO=${BAR_REPO:-$REPO}
BASE=${BASE:-ferestre-bar-overlay-test}
NETWORK=ferestre-bar-chat-$$

# name | image | script and its arguments
RUNS="
units|ubuntu|units
rules|ubuntu|chat_session.py rules
rules-devices|ubuntu|chat_session.py rules --pretend-devices
rules-arch|arch|chat_session.py rules
call-arch|arch|chat_session.py call
ends-arch|arch|chat_session.py ends
ends-forgets-arch|arch|chat_session.py ends --forgets-mutes
safety-arch|arch|chat_session.py safety
safety-forgets-arch|arch|chat_session.py safety --forgets-mutes
no-webrtc|ubuntu|chat_session.py call
no-webkit|base|chat_missing.py webkit
no-window|ubuntu|chat_missing.py window
no-layer-shell|ubuntu|chat_missing.py layer-shell
no-sandbox|ubuntu|chat_missing.py sandbox
no-sandbox-arch|arch|chat_missing.py sandbox
no-sandbox-container|ubuntu|chat_missing.py sandbox-container
no-bubblewrap|ubuntu|chat_missing.py bubblewrap
focus-kwin|ubuntu|chat_focus.py --session kwin
focus-sway|ubuntu|chat_focus.py --session sway
focus-gnome|ubuntu|chat_focus.py --session gnome
focus-x11|ubuntu|chat_focus.py --session x11
kwin|ubuntu|chat_stack.py --session kwin
sway|ubuntu|chat_stack.py --session sway
gnome|ubuntu|chat_stack.py --session gnome
x11|ubuntu|chat_stack.py --session x11
kwin-mixed|ubuntu|chat_stack.py --session kwin --scales 1,2 --monitor 1
sway-mixed|ubuntu|chat_stack.py --session sway --scales 1,2 --monitor 1
gnome-mixed|ubuntu|chat_stack.py --session gnome --scales 1,2 --monitor 1
"

if [ "${1:-}" = --list ]; then
    sed -n 's/|.*//p' <<<"$RUNS"
    exit
fi
for name in "$@"; do
    if ! grep -q "^$name|" <<<"$RUNS"; then
        echo "unknown name $name; see --list" >&2
        exit 2
    fi
done

image() {
    case $1 in
    base) echo "$BASE" ;;
    *) echo "ferestre-bar-chat-$1" ;;
    esac
}

limits=(--rm --init --cpus 4 --cpu-shares 64 --memory 8g --user "$(id -u):$(id -g)" -e HOME=/tmp)
gpu=()
for node in /dev/dri/renderD*; do
    [ -e "$node" ] && gpu=(--device "$node" --group-add "$(stat -c %g "$node")") && break
done
mkdir -p "$WORK/cargo" "$WORK/out" "$WORK/certs" "$WORK/ubuntu" "$WORK/arch"

# build IMAGE CHECKOUT COMMAND
build() {
    nice -n 19 docker run "${limits[@]}" --name "ferestre-bar-chat-build-$1-$$" -v "$2:/src:ro" -v "$WORK:/work" \
        -e CARGO_HOME=/work/cargo -e CARGO_TARGET_DIR="/work/$1/target" -w /src "$(image "$1")" sh -ec "$3"
}

chat='cargo build --locked -j 4 --manifest-path crates/ferestre-chat/Cargo.toml'
if [ -z "${SKIP_BUILD:-}" ]; then
    if [ -z "${SKIP_IMAGES:-}" ]; then
        # The bar's own tests have made it already, more often than not.
        docker image inspect "$BASE" >/dev/null 2>&1 || nice -n 19 docker build -t "$BASE" "$REPO/tests/overlay"
        nice -n 19 docker build -t "$(image ubuntu)" --build-arg "BASE=$BASE" -f "$REPO/tests/chat/Dockerfile.ubuntu" "$REPO/tests/chat"
        nice -n 19 docker build -t "$(image arch)" -f "$REPO/tests/chat/Dockerfile.arch" "$REPO/tests/chat"
    fi
    build ubuntu "$REPO" "$chat; tests/chat/make-certificates.sh /work/certs
        x86_64-w64-mingw32-gcc -O1 -o /work/game.exe tests/overlay/game.c -ld3d9 -lgdi32 -luser32"
    build ubuntu "$REPO" "CARGO_TARGET_DIR=/work/ubuntu/two-sites $chat --features second-site"
    build arch "$REPO" "CARGO_TARGET_DIR=/work/arch/two-sites $chat --features second-site"
    build arch "$REPO" "$chat"
    build ubuntu "$REPO" "CARGO_TARGET_DIR=/work/ubuntu/devices $chat --features pretend-devices,second-site"
    build ubuntu "$BAR_REPO" 'CARGO_TARGET_DIR=/work/ubuntu/bar cargo build --locked -j 4 -p ferestre-overlay'
fi

hosts=()
for host in other.example discord.com login.live.com newassets.hcaptcha.com evil.example; do
    hosts+=(--add-host "$host:127.0.0.1")
done
# libnice does not make a call over the loopback address alone. This network
# has no way out.
docker network create --internal "$NETWORK" >/dev/null
trap 'docker network rm "$NETWORK" >/dev/null' EXIT

one() {
    local name=$1 image=$2 script=$3 out=$WORK/out/$1 command network=none
    if [ "$script" = units ]; then
        build ubuntu "$REPO" "cd crates/ferestre-chat; cargo fmt --check
            cargo test --locked -j 4; cargo test --locked -j 4 --no-default-features
            cargo clippy --locked -j 4 --all-targets -- -D warnings"
        return
    fi
    local target=$image ca=/etc/ssl/certs/ca-certificates.crt
    [ "$image" = base ] && target=ubuntu
    [ "$image" = arch ] && ca=/etc/ca-certificates/trust-source/anchors/test.pem
    # The bar gets the chat as it is shipped, with Discord alone.
    case $script in
    chat_session.py* | chat_focus.py*) target=$target/two-sites ;;
    *) target=$target/target ;;
    esac
    [[ $script = *--pretend-devices ]] && target=ubuntu/devices
    command="python3 /src/tests/$script --chat /work/$target/debug/ferestre-chat"
    [[ $script = *sandbox* || $script = *bubblewrap ]] && command="xvfb-run -a $command"
    case $script in
    chat_session.py*) command="$command --certificates /work/certs --out /work/out/$name" ;;
    chat_focus.py*) command="dbus-run-session -- $command --certificates /work/certs --out /work/out/$name" ;;
    chat_stack.py*) command="dbus-run-session -- $command --certificates /work/certs --out /work/out/$name \
        --overlay /work/ubuntu/bar/debug/ferestre-overlay --game /work/game.exe" ;;
    esac
    [[ $script = 'chat_session.py '@(call|ends|safety)* ]] && network=$NETWORK
    # WebKit's sandbox needs namespaces of its own, which Docker does not give
    # a container by default. Without them the chat says that it cannot run,
    # and that is what the no-sandbox tests are for.
    local nested=(--security-opt seccomp=unconfined --security-opt apparmor=unconfined
        --security-opt systempaths=unconfined)
    case $script in
    *sandbox-container) nested=(-v /dev/null:/run/.containerenv:ro) ;;
    *sandbox) nested=() ;;
    *bubblewrap) nested+=(-v /dev/null:/usr/bin/bwrap:ro) ;;
    esac
    # shellcheck disable=SC2086 # the arguments are words
    docker run "${limits[@]}" "${gpu[@]}" "${nested[@]}" --name "ferestre-bar-chat-$name-$$" --network "$network" --shm-size 1g \
        --tmpfs /tmp/.X11-unix:mode=1777 "${hosts[@]}" -v "$WORK/certs/ca.pem:$ca:ro" \
        -v "$REPO:/src:ro" -v "$WORK:/work" -e PYTHONDONTWRITEBYTECODE=1 "$(image "$image")" timeout 3600 $command
}

failed=0
while IFS='|' read -r name image script; do
    [ -n "$name" ] || continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    out=$WORK/out/$name
    mkdir -p "$out"
    if one "$name" "$image" "$script" >"$out/output.txt" 2>&1 </dev/null; then
        echo "pass $name"
    else
        echo "FAIL $name"
        { grep -E '^FAIL' "$out/output.txt" || tail -5 "$out/output.txt"; } | head -20 | cut -c1-400 | sed 's/^/     /'
        failed=1
    fi
done <<<"$RUNS"
echo "output: $WORK/out"
exit "$failed"
