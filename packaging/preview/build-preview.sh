#!/bin/bash
# Build a preview of Ferestre to try on one's own machine: the AppImage with
# its client, and a TEST runtime to go with it. Installs nothing, signs nothing
# and publishes nothing. packaging/preview/README.md has more.
#
#   packaging/preview/build-preview.sh --out DIR [options]
#
#   --out DIR         a new or empty folder. It gets the AppImage, the archive
#                     of the test runtime, SHA256SUMS, and INSTALL.md with the
#                     commands that install the two and undo that
#   --client DIR      checkout of the Xodus client   (default third_party/xodus-cli)
#   --wine DIR        checkout of Wine               (default third_party/xodus-proton/wine)
#   --runtime FILE    the published runtime's archive, instead of downloading it
#   --version V       default: <workspace version>-bar.<date>.g<commit>
#   --work DIR        sources, downloads and build folders, kept for the next
#                     run; about 7 GB                (default build/preview)
#   --remote HOST:DIR build on another machine over ssh, with DIR as its work
#                     folder. Here only git, ssh and tar are used then
#   --jobs N          processors to use              (default 4)
#
# Everything is built from commits: what is not committed is left out, and said.
# The machine that builds needs bash, git, python3 and a local Docker, with 13 GB
# for the two images that things are built in. All building happens in
# containers, named and tagged after FERESTRE_PREVIEW_PREFIX (default
# ferestre-preview), as this user, with only the work folder mounted.
set -euo pipefail

# The release that the test runtime starts from. sources.lock.json at its tag,
# runtime-<version>, pins the Proton whose build wine-drivers.sh repeats for two drivers.
RUNTIME_VERSION=11.0.20261223.1
RUNTIME_SHA256=58b8252df7417301028459d6d22eefba45c1727907ff68e4e3dfa384a3ada6f2
RUNTIME_URL=https://github.com/icex/ferestre/releases/download/runtime-$RUNTIME_VERSION/ferestre-runtime-$RUNTIME_VERSION.tar.xz

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
PREFIX=${FERESTRE_PREVIEW_PREFIX:-ferestre-preview}
OUT='' CLIENT='' WINE='' RUNTIME='' VERSION='' WORK='' REMOTE='' JOBS=4 COLLECTED=0

step() { echo ":: $*"; }
warn() { echo "-- $*" >&2; }
die() { echo "!! $*" >&2; exit 1; }
usage() { sed -n '2,/^set -/s/^# \{0,1\}//p' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --out)     OUT=${2:?--out needs a folder}; shift 2 ;;
        --client)  CLIENT=${2:?--client needs a folder}; shift 2 ;;
        --wine)    WINE=${2:?--wine needs a folder}; shift 2 ;;
        --runtime) RUNTIME=${2:?--runtime needs a file}; shift 2 ;;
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

# --- the sources: what is committed in the three checkouts -------------------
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
    local commit nested=$WORK/xgameruntime repository
    rm -rf "$SOURCES"
    mkdir "$SOURCES"
    export_commit ferestre "$REPO"
    export_commit client "${CLIENT:-$REPO/third_party/xodus-cli}"
    WINE=${WINE:-$REPO/third_party/xodus-proton/wine}
    export_commit wine "$WINE"
    # Wine does not configure without its xgameruntime, a submodule.
    commit=$(git -C "$WINE" rev-parse HEAD:dlls/xgameruntime)
    if ! git -C "$nested" cat-file -e "$commit^{commit}" 2>/dev/null; then
        repository=$(python3 "$REPO/scripts/source-pins.py" get xgameruntime repository)
        git init --quiet "$nested"
        git -C "$nested" fetch --quiet --depth 1 "$repository" "$commit"
    fi
    git -C "$nested" archive "$commit" | unpack "$SOURCES/wine/dlls/xgameruntime"
}

# --- on another machine ------------------------------------------------------
build_there() {
    local host=${REMOTE%%:*} dir=${REMOTE#*:} prepare
    local options=(--collected --jobs "$JOBS" --version "$VERSION")
    dir=${dir%/}
    there() { ssh "$host" "$(printf '%q ' "$@")"; }
    prepare='mkdir -p "$1" && cd "$1" && { [ -e .ferestre-preview ] || [ -z "$(ls -A)" ]; }'
    prepare+=' && touch .ferestre-preview && rm -rf sources result'
    there bash -c "$prepare" - "$dir" || die "$REMOTE has other files in it, or cannot be used"
    step "copying the sources to $host"
    tar -C "$WORK" -cf - sources | there tar -xmf - -C "$dir"
    if [ -n "$RUNTIME" ]; then
        there tee "$dir/runtime.tar.xz" <"$RUNTIME" >/dev/null
        options+=(--runtime "$dir/runtime.tar.xz")
    fi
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

# The image Proton's own build runs in, made as .github/workflows/runtime.yml
# makes it. Its tag is a hash of its Dockerfile.
sdk_image() {
    local proton repository dir=$WORK/proton-sdk
    proton=$(python3 "$SOURCES/ferestre/scripts/source-pins.py" get proton commit)
    repository=$(python3 "$SOURCES/ferestre/scripts/source-pins.py" get proton repository)
    if [ "$(cat "$dir/commit" 2>/dev/null)" != "$proton" ]; then
        rm -rf "$dir"
        git init --quiet "$dir"
        git -C "$dir" fetch --quiet --depth 1 --filter=blob:none "$repository" "$proton"
        git -C "$dir" checkout --quiet FETCH_HEAD -- Makefile.in contrib/ferestre
        echo "$proton" >"$dir/commit"
    fi
    SDK=ferestre-proton-sdk:$(sha256sum "$dir/contrib/ferestre/Dockerfile.sdk" | cut -c1-16)
    docker image inspect "$SDK" >/dev/null 2>&1 && return
    step "making Proton's build image, $SDK (about 10 GB)"
    run sdk-base "$IMAGE" none make --silent --no-print-directory -C "$dir" SRCDIR=. \
        --file Makefile.in TARGET_ARCH=x86_64 get-steamrt-image
    docker build --quiet --build-arg "BASE_IMAGE=$(tail -n 1 "$WORK/logs/sdk-base.log")" \
        -f "$dir/contrib/ferestre/Dockerfile.sdk" -t "$SDK" "$dir/contrib/ferestre" >/dev/null
}

build_test_runtime() {
    local wine archive=$WORK/download/ferestre-runtime-$RUNTIME_VERSION.tar.xz
    wine=$(commit_of wine)
    sdk_image
    step "building the drivers"
    # A folder for each commit: wine-drivers.sh goes on with what it finds in one.
    find "$WORK" -maxdepth 1 -name 'drivers-*' ! -name "drivers-$wine" -exec rm -rf {} +
    run drivers "$SDK" none packaging/preview/wine-drivers.sh ../wine "$WORK/drivers-$wine" "$WORK/build/drivers"

    mkdir -p "$WORK/download"
    if [ -n "$RUNTIME" ]; then
        cp --reflink=auto "$RUNTIME" "$archive"
    elif ! echo "$RUNTIME_SHA256  $archive" | sha256sum --status -c 2>/dev/null; then
        step "downloading runtime $RUNTIME_VERSION"
        run download "$IMAGE" bridge curl -fsSL --retry 3 -o "$archive" "$RUNTIME_URL"
    fi
    echo "$RUNTIME_SHA256  $archive" | sha256sum --quiet -c ||
        die "$archive is not the published runtime $RUNTIME_VERSION"

    step "putting the drivers into a copy of runtime $RUNTIME_VERSION"
    rm -rf "$WORK/runtime"
    mkdir "$WORK/runtime"
    run test-runtime "$IMAGE" none bash -euc '
        tar -xf "$1" -C "$WORK/runtime"
        packaging/preview/test-runtime.sh "$WORK/runtime/ferestre-runtime-$2" "$WORK/build/drivers" "$3"
        cd "$WORK/runtime"
        tar --sort=name --owner=0 --group=0 --numeric-owner -cf - * |
            xz -T"$JOBS" -2 >"$WORK/out/ferestre-TEST-bar-input-runtime.tar.xz"' \
        - "$archive" "$RUNTIME_VERSION" "Wine commit $wine"
    rm -rf "$WORK/runtime"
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

    build_programs
    build_appimage
    build_test_runtime

    sed -e "s|@VERSION@|$VERSION|g" -e "s|@BASE@|${VERSION%%[-+]*}|g" -e "s|@RUNTIME@|$RUNTIME_VERSION|g" \
        -e "s|@FERESTRE@|$(commit_of ferestre)|" -e "s|@CLIENT@|$(commit_of client)|" \
        -e "s|@WINE@|$(commit_of wine)|" \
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
