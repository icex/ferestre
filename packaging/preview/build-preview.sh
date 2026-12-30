#!/bin/bash
# Build a preview of Ferestre to try on one's own machine: the AppImage with
# its client, and a TEST runtime to go with it. Installs nothing, signs nothing
# and publishes nothing. packaging/preview/README.md has more.
#
#   packaging/preview/build-preview.sh --out DIR --run ID [options]
#
#   --out DIR         a new or empty folder. It gets the AppImage, the archive
#                     of the test runtime, SHA256SUMS, and INSTALL.md with the
#                     commands that install the two and undo that
#   --run ID          the run of the Runtime workflow on GitHub that built the
#                     runtime from this checkout's pins. It is downloaded with gh,
#                     750 MB, and checked before anything of it is used
#   --client DIR      checkout of the Xodus client   (default third_party/xodus-cli)
#   --version V       default: <workspace version>-bar.<date>.g<commit>
#   --work DIR        sources, downloads and build folders, kept for the next
#                     run; about 8 GB                (default build/preview)
#   --remote HOST:DIR build on another machine over ssh, with DIR as its work
#                     folder. Here only git, ssh, tar, python3 and gh are
#                     used then
#   --jobs N          processors to use              (default 4)
#
# The programs are built from commits: what is not committed is left out, and
# said. gh has to be signed in to GitHub (gh auth login). The machine that builds
# needs bash, git, python3 and a local Docker, with 3 GB for the image that things
# are built in. All building happens in containers, named and tagged after
# FERESTRE_PREVIEW_PREFIX (default ferestre-preview), as this user, with only the
# work folder mounted.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
PREFIX=${FERESTRE_PREVIEW_PREFIX:-ferestre-preview}
OUT='' CLIENT='' RUN='' VERSION='' WORK='' REMOTE='' JOBS=4 COLLECTED=0

step() { echo ":: $*"; }
warn() { echo "-- $*" >&2; }
die() { echo "!! $*" >&2; exit 1; }
usage() { sed -n '2,/^set -/s/^# \{0,1\}//p' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --out)     OUT=${2:?--out needs a folder}; shift 2 ;;
        --client)  CLIENT=${2:?--client needs a folder}; shift 2 ;;
        --run)     RUN=${2:?--run needs a number}; shift 2 ;;
        --version) VERSION=${2:?--version needs a value}; shift 2 ;;
        --work)    WORK=${2:?--work needs a folder}; shift 2 ;;
        --remote)  REMOTE=${2:?--remote needs HOST:DIR}; shift 2 ;;
        --jobs)    JOBS=${2:?--jobs needs a number}; shift 2 ;;
        # What --remote runs over there: the sources and the runtime are in the work folder.
        --collected) COLLECTED=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
done
[ -n "$OUT" ] || die "say where the preview goes: --out DIR"
[[ $COLLECTED = 1 || $RUN =~ ^[1-9][0-9]*$ ]] || die "say which run of the Runtime workflow built the runtime: --run ID"
[[ $JOBS =~ ^[1-9][0-9]*$ ]] || die "--jobs needs a number, not $JOBS"
[[ -z $VERSION || $VERSION =~ ^[0-9][A-Za-z0-9.+-]*$ ]] || die "not a version: $VERSION"
[[ -z $REMOTE || $REMOTE == ?*:/* ]] || die "--remote needs HOST:/a/folder"

# A folder of this script's own: never one with somebody else's files in it.
own_folder() {
    mkdir -p "$1"
    [ -e "$1/.ferestre-preview" ] || [ -z "$(ls -A "$1")" ] ||
        die "$1 has other files in it; name a new or an empty folder"
    touch "$1/.ferestre-preview"
}
mkdir -p "$OUT"
[ -z "$(ls -A "$OUT")" ] || die "$OUT is not empty"
OUT=$(cd "$OUT" && pwd)
WORK=${WORK:-$REPO/build/preview}
own_folder "$WORK"
WORK=$(cd "$WORK" && pwd)
SOURCES=$WORK/sources
RECEIVED=$WORK/received

commit_of() { sed -n "s/^$1 //p" "$SOURCES/COMMITS"; }

# Before anything is copied or built.
need_docker() {
    command -v docker >/dev/null || die "Docker is needed to build the preview, here or with --remote"
    # With another machine's Docker the folders below would be that machine's.
    docker context inspect --format '{{.Endpoints.docker.Host}}' "${DOCKER_CONTEXT:-$(docker context show)}" |
        grep -q '^unix:' || die "this Docker is on another machine; use --remote, or a local one"
}

# --- the sources: what is committed in the two checkouts ---------------------
# Files get the time of unpacking. git gives them their commit's, and cargo
# goes by time: after a newer commit it would take an older one's for built.
unpack() { tar -xmf - -C "$1"; }

export_commit() { # NAME CHECKOUT
    local top commit
    # In a submodule that is not checked out, git answers for the repository
    # around it.
    top=$(git -C "$2" rev-parse --show-toplevel 2>/dev/null) || die "$2 is not a git checkout"
    [ "$top" = "$(cd "$2" && pwd -P)" ] || die "$2 is not checked out (git submodule update --init)"
    commit=$(git -C "$2" rev-parse HEAD)
    [ -z "$(git -C "$2" status --porcelain --untracked-files=no --ignore-submodules=all)" ] ||
        warn "$2 has changes that are not committed; the preview is built without them"
    step "$1: $commit"
    mkdir "$SOURCES/$1"
    git -C "$2" archive "$commit" | unpack "$SOURCES/$1"
    echo "$1 $commit" >>"$SOURCES/COMMITS"
}

collect() {
    rm -rf "$SOURCES"
    mkdir "$SOURCES"
    export_commit ferestre "$REPO"
    export_commit client "${CLIENT:-$REPO/third_party/xodus-cli}"
    step "fetching and checking the runtime of run $RUN"
    rm -rf "$RECEIVED"
    python3 -I "$SOURCES/ferestre/packaging/preview/fetch-runtime.py" fetch --run "$RUN" \
        --sources "$SOURCES/ferestre" --downloads "$WORK/downloads" --into "$RECEIVED"
}

# --- on another machine ------------------------------------------------------
build_there() {
    local host=${REMOTE%%:*} dir=${REMOTE#*:} prepare
    local options=(--collected --jobs "$JOBS" --version "$VERSION")
    dir=${dir%/}
    there() { ssh "$host" "$(printf '%q ' "$@")"; }
    prepare='mkdir -p "$1" && cd "$1" && { [ -e .ferestre-preview ] || [ -z "$(ls -A)" ]; }'
    prepare+=' && touch .ferestre-preview && rm -rf sources result received'
    there bash -c "$prepare" - "$dir" || die "$REMOTE has other files in it, or cannot be used"
    step "copying the sources and the runtime to $host"
    tar -C "$WORK" -cf - sources received | there tar -xmf - -C "$dir"
    there env "FERESTRE_PREVIEW_PREFIX=$PREFIX" \
        "$dir/sources/ferestre/packaging/preview/build-preview.sh" \
        --work "$dir" --out "$dir/result" "${options[@]}"
    step "copying the preview back"
    there tar -C "$dir/result" -cf - . | tar -xf - -C "$OUT"
    (cd "$OUT" && sha256sum --quiet -c SHA256SUMS) || die "the copy is damaged"
}

# --- in containers -----------------------------------------------------------
# Quiet: each step's output is in a log, and shown if the step fails.
run() { # NAME IMAGE NETWORK command...
    local name=$1 image=$2 network=$3 log=$WORK/logs/$1.log
    shift 3
    docker run --rm --name "$PREFIX-$name" --network "$network" \
        --cpus "$JOBS" --cpu-shares 64 --memory 8g --user "$(id -u):$(id -g)" \
        -e HOME=/tmp -e "JOBS=$JOBS" -e "WORK=$WORK" -e "VERSION=$VERSION" \
        -e "CARGO_HOME=$WORK/cargo" -e "CARGO_BUILD_JOBS=$JOBS" -e "XDG_CACHE_HOME=$WORK/cache" \
        -v "$WORK:$WORK" -w "$SOURCES/ferestre" "$image" nice -n 19 "$@" >"$log" 2>&1 </dev/null || {
        tail -n 40 "$log" >&2
        die "$name failed; all of its output is in $log"
    }
}

build_programs() {
    step "building CRIU"
    # It has a container of its own.
    DOCKER_OPTIONS="--name $PREFIX-criu --cpus $JOBS --cpu-shares 64 --memory 4g" \
        "$SOURCES/ferestre/packaging/criu/build.sh" "$WORK/build/criu" "$WORK/criu" \
        >"$WORK/logs/criu.log" 2>&1 || die "CRIU failed; all of its output is in $WORK/logs/criu.log"
    step "building Ferestre, the in-game bar and the client, as release.yml does"
    run programs "$IMAGE" bridge bash -euxc '
        packaging/layer-shell/build.sh "$WORK/build/layer-shell" "$WORK/layer-shell"
        BAR_LAYER_32=1 native/bar-layer/build.sh "$WORK/build/bar-layer"
        cargo build --locked --release --workspace --target-dir "$WORK/build/ferestre"
        cargo build --locked --release --target-dir "$WORK/build/chat" \
            --manifest-path crates/ferestre-chat/Cargo.toml
        cargo build --locked --release --target-dir "$WORK/build/client" \
            --manifest-path ../client/Cargo.toml -p xodus-cli -p xodus-service
        packaging/client-source.sh ../client "$WORK/build/client/release" "$1"' - "$(commit_of client)"
}

build_appimage() {
    step "packing the AppImage"
    run appimage "$IMAGE" bridge bash -euxc '
        export FERESTRE_BUILD_DIR=$WORK/appdir
        export FERESTRE_GUI_BIN=$WORK/build/ferestre/release/ferestre-gui
        export FERESTRE_OVERLAY_BIN=$WORK/build/ferestre/release/ferestre-overlay
        export FERESTRE_ROOM_BIN=$WORK/build/ferestre/release/ferestre-room
        export FERESTRE_CRIU_DIR=$WORK/build/criu
        export FERESTRE_CHAT_BIN=$WORK/build/chat/release/ferestre-chat
        export FERESTRE_BAR_LAYER_DIR=$WORK/build/bar-layer
        export FERESTRE_LAYER_SHELL_DIR=$WORK/build/layer-shell
        packaging/appimage/build-appimage.sh --bin "$WORK/build/ferestre/release/ferestre" \
            --client "$WORK/build/client/release/xodus-cli" --version "$VERSION" --out "$WORK/out"'
}

build_test_runtime() {
    local archive
    # Again where it was copied to.
    (cd "$RECEIVED" && sha256sum --quiet -c SHA256SUMS) || die "the copy of the runtime is damaged"
    archive=$(echo "$RECEIVED"/ferestre-runtime-*.tar.xz)
    step "making the test runtime from ${archive##*/}"
    rm -rf "$WORK/runtime"
    python3 -I "$SOURCES/ferestre/packaging/preview/fetch-runtime.py" unpack "$archive" "$WORK/runtime"
    run test-runtime "$IMAGE" none bash -euc '
        packaging/preview/test-runtime.sh "$WORK/runtime/$1" "$WORK/received/manifest.json"
        cd "$WORK/runtime"
        tar --sort=name --owner=0 --group=0 --numeric-owner -cf - * |
            xz -T"$JOBS" -2 >"$WORK/out/ferestre-TEST-bar-input-runtime.tar.xz"' - "$(basename "$archive" .tar.xz)"
    rm -rf "$WORK/runtime"
}

build_here() {
    [ -e "$SOURCES/COMMITS" ] && [ -e "$RECEIVED/SHA256SUMS" ] || die "there are no sources or no runtime in $WORK"
    mkdir -p "$WORK/logs" "$WORK/build" "$WORK/cargo" "$WORK/cache"
    rm -rf "$WORK/out"
    mkdir "$WORK/out"
    IMAGE=$PREFIX-build
    step "making the build image, $IMAGE"
    docker build --cpu-shares 64 -t "$IMAGE" "$SOURCES/ferestre/packaging/preview" >"$WORK/logs/image.log" 2>&1 ||
        { tail -n 40 "$WORK/logs/image.log" >&2; die "the build image failed; see $WORK/logs/image.log"; }

    # First, as it is quick to say what is wrong with the runtime.
    build_test_runtime
    build_programs
    build_appimage

    python3 -I "$SOURCES/ferestre/packaging/preview/install-md.py" \
        "$SOURCES/ferestre/packaging/preview/INSTALL.md.in" "$RECEIVED/manifest.json" \
        "$VERSION" "$(commit_of ferestre)" "$(commit_of client)" >"$WORK/out/INSTALL.md"
    (cd "$WORK/out" && sha256sum -- * >"$WORK/SHA256SUMS" && mv "$WORK/SHA256SUMS" .)
    cp "$WORK/out"/* "$OUT/"
}

[ -n "$REMOTE" ] || need_docker
[ "$COLLECTED" = 1 ] || collect
if [ -z "$VERSION" ]; then
    VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$SOURCES/ferestre/Cargo.toml" | head -n 1)
    commit=$(commit_of ferestre)
    VERSION=$VERSION-bar.$(date -u +%Y%m%d).g${commit:0:7}
fi
if [ -n "$REMOTE" ]; then
    build_there
else
    build_here
fi
step "preview $VERSION is in $OUT. Read INSTALL.md there; nothing was installed."
ls -l "$OUT"
