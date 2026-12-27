#!/bin/bash
# Build a preview of Ferestre to try on one's own machine: the AppImage with
# its client, and a TEST runtime to go with it. Installs nothing, signs nothing
# and publishes nothing. packaging/preview/README.md has more.
#
#   packaging/preview/build-preview.sh --out DIR --runtime DIR --manifest FILE [options]
#
#   --out DIR         a new or empty folder. It gets the AppImage, the archive
#                     of the test runtime, SHA256SUMS, and INSTALL.md with the
#                     commands that install the two and undo that
#   --runtime DIR     the runtime that the Runtime workflow built from the pins,
#                     unpacked: ferestre-runtime-0.0.<date>+<commit>. It is copied
#   --manifest FILE   the manifest.json of the same run
#   --client DIR      checkout of the Xodus client   (default third_party/xodus-cli)
#   --version V       default: <workspace version>-bar.<date>.g<commit>
#   --work DIR        sources, downloads and build folders, kept for the next
#                     run; about 7 GB                (default build/preview)
#   --remote HOST:DIR build on another machine over ssh, with DIR as its work
#                     folder. Here only git, ssh and tar are used then
#   --jobs N          processors to use              (default 4)
#
# The programs are built from commits: what is not committed is left out, and
# said. The machine that builds needs bash, git, python3 and a local Docker, with
# 3 GB for the image that things are built in. All building happens in containers,
# named and tagged after FERESTRE_PREVIEW_PREFIX (default ferestre-preview), as
# this user, with only the work folder mounted.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
PREFIX=${FERESTRE_PREVIEW_PREFIX:-ferestre-preview}
OUT='' CLIENT='' RUNTIME='' MANIFEST='' VERSION='' WORK='' REMOTE='' JOBS=4 COLLECTED=0

step() { echo ":: $*"; }
warn() { echo "-- $*" >&2; }
die() { echo "!! $*" >&2; exit 1; }
usage() { sed -n '2,/^set -/s/^# \{0,1\}//p' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --out)     OUT=${2:?--out needs a folder}; shift 2 ;;
        --client)  CLIENT=${2:?--client needs a folder}; shift 2 ;;
        --runtime) RUNTIME=${2:?--runtime needs a folder}; shift 2 ;;
        --manifest) MANIFEST=${2:?--manifest needs a file}; shift 2 ;;
        --version) VERSION=${2:?--version needs a value}; shift 2 ;;
        --work)    WORK=${2:?--work needs a folder}; shift 2 ;;
        --remote)  REMOTE=${2:?--remote needs HOST:DIR}; shift 2 ;;
        --jobs)    JOBS=${2:?--jobs needs a number}; shift 2 ;;
        # What --remote runs over there: the sources are in the work folder.
        --collected) COLLECTED=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown option: $1 (see --help)" ;;
    esac
done
[ -n "$OUT" ] || die "say where the preview goes: --out DIR"
[ -f "$RUNTIME/proton" ] || die "say where the unpacked runtime is: --runtime DIR"
[ -f "$MANIFEST" ] || die "say where the manifest.json of its run is: --manifest FILE"
RUNTIME=$(cd "$RUNTIME" && pwd)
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
}

# --- on another machine ------------------------------------------------------
build_there() {
    local host=${REMOTE%%:*} dir=${REMOTE#*:} prepare
    local options=(--collected --jobs "$JOBS" --version "$VERSION")
    dir=${dir%/}
    there() { ssh "$host" "$(printf '%q ' "$@")"; }
    prepare='mkdir -p "$1" && cd "$1" && { [ -e .ferestre-preview ] || [ -z "$(ls -A)" ]; }'
    prepare+=' && touch .ferestre-preview && rm -rf sources result received && mkdir received'
    there bash -c "$prepare" - "$dir" || die "$REMOTE has other files in it, or cannot be used"
    step "copying the sources to $host"
    tar -C "$WORK" -cf - sources | there tar -xmf - -C "$dir"
    step "copying the runtime to $host"
    tar -C "${RUNTIME%/*}" -cf - "${RUNTIME##*/}" | there tar -xf - -C "$dir/received"
    there tee "$dir/received/manifest.json" <"$MANIFEST" >/dev/null
    options+=(--runtime "$dir/received/${RUNTIME##*/}" --manifest "$dir/received/manifest.json")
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
        export FERESTRE_CHAT_BIN=$WORK/build/chat/release/ferestre-chat
        export FERESTRE_BAR_LAYER_DIR=$WORK/build/bar-layer
        export FERESTRE_LAYER_SHELL_DIR=$WORK/build/layer-shell
        packaging/appimage/build-appimage.sh --bin "$WORK/build/ferestre/release/ferestre" \
            --client "$WORK/build/client/release/xodus-cli" --version "$VERSION" --out "$WORK/out"'
}

build_test_runtime() {
    local name=${RUNTIME##*/}
    step "making the test runtime from $name"
    rm -rf "$WORK/runtime"
    mkdir "$WORK/runtime"
    cp -a --reflink=auto "$RUNTIME" "$WORK/runtime/"
    cp "$MANIFEST" "$WORK/manifest.json"
    run test-runtime "$IMAGE" none bash -euc '
        packaging/preview/test-runtime.sh "$WORK/runtime/$1" "$WORK/manifest.json"
        cd "$WORK/runtime"
        tar --sort=name --owner=0 --group=0 --numeric-owner -cf - * |
            xz -T"$JOBS" -2 >"$WORK/out/ferestre-TEST-bar-input-runtime.tar.xz"' - "$name"
    rm -rf "$WORK/runtime"
}

# A field of the runtime's manifest.
built_from() {
    python3 -c 'import json, sys; m = json.load(open(sys.argv[1])); print(m["inputs"]["components"][sys.argv[2]]["commit"] if sys.argv[2:] else m["run_id"])' \
        "$WORK/manifest.json" "$@"
}

build_here() {
    [ -e "$SOURCES/COMMITS" ] || die "there are no sources in $WORK"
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

    sed -e "s|@VERSION@|$VERSION|g" -e "s|@BASE@|${VERSION%%[-+]*}|g" \
        -e "s|@FERESTRE@|$(commit_of ferestre)|" -e "s|@CLIENT@|$(commit_of client)|" \
        -e "s|@RUN@|$(built_from)|" -e "s|@PROTON@|$(built_from proton)|" -e "s|@WINE@|$(built_from wine)|" \
        "$SOURCES/ferestre/packaging/preview/INSTALL.md.in" >"$WORK/out/INSTALL.md"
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
