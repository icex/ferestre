#!/usr/bin/env bash
# Tries a preview as its player would: the folder that
# packaging/preview/build-preview.sh made, in containers without a network, an
# account or a real game. Nothing is installed on this machine, and nothing
# opens on its desktop.
#
#   tests/run-preview-tests.sh PREVIEW                everything
#   tests/run-preview-tests.sh PREVIEW install kwin   only these
#   tests/run-preview-tests.sh --list
#
#   install         the commands of INSTALL.md, and which runtime a launch takes
#   bare            Ubuntu 24.04 without GTK, WebKitGTK and the other optional
#                   libraries: the command line, and launches with the bar on
#                   and off
#   bare-unpacked   the same, but without mounting the AppImage
#   kwin            the installed AppImage starts a small Windows program with
#                   the test runtime on Arch's KWin; the bar opens over it, and
#                   its chat a page. What they have loaded is read from /proc
#   sway            the same on Ubuntu 24.04, whose Sway is too old for the chat:
#                   the bar has to say so, and the chat is tried without the bar
#   frames          the frame counter with a Direct3D 9 program
#
# Needs a local Docker, and about 4 GB while a desktop runs. WORK (default
# /var/tmp/ferestre-preview-test) gets each run's output, logs and pictures
# under out/<name>. SKIP_IMAGES=1 keeps the last images. Images and containers
# are named after FERESTRE_PREVIEW_PREFIX (default ferestre-preview).
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-/var/tmp/ferestre-preview-test}
PREFIX=${FERESTRE_PREVIEW_PREFIX:-ferestre-preview}-test

# name | image | script and its arguments
RUNS="
install|arch|preview_install.py
bare|bare|preview_bare.py
bare-unpacked|bare|preview_bare.py --unpacked
kwin|arch|preview_session.py --session kwin
sway|ubuntu|preview_session.py --session sway
frames|arch|preview_session.py --session kwin --frames
"

usage() { sed -n '2,/^set -/s/^# \{0,1\}//p' "$0"; }
case "${1:---help}" in
--list) sed -n 's/|.*//p' <<<"$RUNS"; exit ;;
-h | --help) usage; exit ;;
esac
PREVIEW=$(cd "$1" && pwd)
shift
if [ ! -f "$PREVIEW/INSTALL.md" ]; then
    echo "$PREVIEW is not a preview: it has no INSTALL.md" >&2
    exit 2
fi
for name in "$@"; do
    if ! grep -q "^$name|" <<<"$RUNS"; then
        echo "unknown name $name; see --list" >&2
        exit 2
    fi
done

# As a player's own session: it may mount an AppImage, and WebKit's sandbox may
# make namespaces. Docker allows a container neither by default.
session=(--device /dev/fuse --cap-add SYS_ADMIN -e FUSERMOUNT_PROG=/usr/local/bin/fusermount3-copy
    --security-opt apparmor=unconfined --security-opt seccomp=unconfined --security-opt systempaths=unconfined)
for node in /dev/dri/renderD*; do
    [ -e "$node" ] && session+=(--device "$node" --group-add "$(stat -c %g "$node")") && break
done

failed=0
while IFS='|' read -r name image script; do
    [ -n "$name" ] || continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    out=$WORK/out/$name
    rm -rf "$out"
    mkdir -p "$out"
    if [ -z "${SKIP_IMAGES:-}" ]; then
        nice -n 19 docker build -q -t "$PREFIX-$image" --target "$image" -f "$REPO/tests/preview/Dockerfile" "$REPO/tests" >/dev/null
    fi
    # D-Bus looks its user up, whose number is only known now.
    # shellcheck disable=SC2086 # the script and its arguments are words
    if nice -n 19 docker run --rm --init --name "$PREFIX-$name-$$" --network none --cpus 4 --cpu-shares 64 \
        --memory 8g --shm-size 1g --tmpfs /tmp/.X11-unix:mode=1777 --user "$(id -u):$(id -g)" "${session[@]}" \
        -e HOME=/home/player -e PYTHONDONTWRITEBYTECODE=1 \
        -v "$REPO:/src:ro" -v "$PREVIEW:/preview:ro" -v "$out:/out" -w /home/player "$PREFIX-$image" sh -c '
            getent passwd "$(id -u)" >/dev/null ||
                echo "player:x:$(id -u):$(id -g)::$HOME:/bin/sh" >>/etc/passwd
            script=$1; shift
            exec timeout 1500 python3 "/src/tests/$script" /preview "$@"' sh $script >"$out/output.txt" 2>&1 </dev/null; then
        echo "pass $name"
    else
        echo "FAIL $name"
        { grep -E '^FAIL' "$out/output.txt" || tail -5 "$out/output.txt"; } | head -20 | cut -c1-400 | sed 's/^/     /'
        failed=1
    fi
done <<<"$RUNS"
echo "output: $WORK/out"
exit "$failed"
