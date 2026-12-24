#!/usr/bin/env bash
# Build the DLSSNR-AMD Linux package Ferestre hosts, from the commit pinned in
# sources.lock.json (`packages.dlssnr-amd`), with the OptiScaler and ReShade
# pinned there (`hosts`) in place of the versions upstream packs, and with the
# patches in scripts/dlssnr-patches that DLSSNR-AMD needs to fit them. Upstream
# does not pack its own licence; each package gets it as LICENCE_NAME.
#
#   scripts/build-dlssnr.sh <output dir>
#
# Writes into <output dir>, which must be new or empty, exactly:
#   ferestre-dlssnr-<version>-x86_64.tar.gz
#   ferestre-dlssnr-<version>-i686.tar.gz
#   SOURCES.txt
#   SHA256SUMS            (last; lists the three files above)
# Every file in the output dir is in SHA256SUMS, because
# packaging/sign-release.sh refuses to sign a release holding an unlisted file.
# <version> is the lock's `package_version`, Ferestre's own number: a game's
# copy is installed again only when it changes. Inside, DLSSNR-AMD still calls
# itself by upstream's `version`.
#
# The build runs in the image upstream's own release job uses (ubuntu:24.04,
# pinned by digest below) with the same packages and flags, i686 included.
# ${FERESTRE_CONTAINER:-docker} runs it; podman works too. Needs the network
# (upstream's fetch_deps.sh downloads its pinned dependencies) and takes tens
# of minutes. Nothing is bind-mounted: the script and the patches go in on
# stdin and the packages come out with `cp`, so a remote engine (a Docker
# context over ssh) works, and every file the host gets is owned by the host
# user.
#
# Upstream packs its tarball without sorting or fixed times; each one is
# repacked here with sorted names, root ownership and the pinned commit's time,
# without a top-level directory (like upstream's). The compiled PE files are not
# guaranteed byte-identical between builds, so the trust anchor is the SHA-256
# of the published asset pinned in ferestre-core, not a rebuild.
#
# No NVIDIA file is ever packaged: a tarball containing a model is refused.
#
# `--inside` is the container's half and refuses to run anywhere else: it
# installs packages with apt-get and writes under /work.
set -euo pipefail

# Bumped deliberately, never followed: the index digest of ubuntu:24.04 when
# this was last reviewed (2026-11-22).
IMAGE=docker.io/library/ubuntu:24.04@sha256:9c7f200c07e3d4a03e7249d2c16bf66a51120fb876aa2242cf31451412543289
ARCHES=(x86_64 i686)
# NVIDIA's networks and every weight file derived from them, matched on the
# base name without regard to case: CC_SILVER_AARDWOLD.bin, CC_SMALL_FP8.bin,
# dlssnr.bin, dlssnr-small.bin, and what upstream derives at install time
# (CC_SILVER_AARDWOLD_OPTIMIZED.bin, ..._OPTIMIZED_INT4.bin,
# CC_SMALL_FP8_EXPERIMENTAL.bin). Upstream's own check looks only for the
# dlssnr names. A `.bin.sha256` beside one is a hash, not a model, and passes.
MODEL_PATTERN='^(cc_[a-z0-9_]+|dlssnr[-a-z0-9_]*)\.bin$'
# DLSSNR-AMD's licence, at the top of each package.
LICENCE_NAME=DLSSNR-AMD-LICENSE.txt
PACKAGES=(ca-certificates git curl cmake ninja-build mingw-w64 g++-multilib python3 p7zip-full openssl osslsigncode)
# The pins of the two hosts, read from the lock into OPTISCALER_VERSION,
# RESHADE_SHA256 and so on; the container is handed the same.
HOSTS=(optiscaler reshade)
HOST_FIELDS=(version url sha256 repository commit license_url license_sha256)

die() {
    echo "build-dlssnr: $*" >&2
    exit 1
}

# refuse_models <tarball>: fail when any entry is a model file.
refuse_models() {
    local listing name base
    listing=$(tar -tzf "$1") || die "$1 is not a readable tarball"
    while IFS= read -r name; do
        base=${name##*/}
        if [[ ${base,,} =~ $MODEL_PATTERN ]]; then
            die "$1 contains $name; no NVIDIA model may be packaged"
        fi
    done <<<"$listing"
}

# check_version <tarball> <DLL in it> <text>: fail unless the DLL's version
# resource, which is UTF-16, holds the text.
check_version() {
    [[ $(tar -xzOf "$1" "./$2" | tr -d '\0' | LC_ALL=C grep -acF -- "$3") -gt 0 ]] ||
        die "$2 in $1 is not the pinned version: nothing in it says $3"
}

# check_licence <tarball> <file in it> <SHA-256>: fail unless it is that file.
check_licence() {
    [[ $(tar -xzOf "$1" "./$2" | sha256sum) == "$3  -" ]] ||
        die "$2 in $1 is not the licence of the pinned version"
}

# check_hosts <tarball> <arch>: fail unless upstream's build has packed the
# pinned OptiScaler and ReShade, each with its licence.
check_hosts() {
    local bits=64
    [[ $2 != i686 ]] || bits=32
    # The key, and the value right after it.
    check_version "$1" reshade/dxgi.dll "FileVersion$RESHADE_VERSION."
    check_version "$1" "vulkan/ReShade$bits.dll" "FileVersion$RESHADE_VERSION."
    check_licence "$1" reshade/ReShade-LICENSE.md "$RESHADE_LICENSE_SHA256"
    # Upstream packs OptiScaler for 64-bit games only.
    [[ $2 != i686 ]] || return 0
    # OptiScaler names the commit it was built from.
    check_version "$1" optiscaler/release/OptiScaler.dll "(${OPTISCALER_COMMIT:0:8})"
    check_licence "$1" optiscaler/OptiScaler_LICENSE.txt "$OPTISCALER_LICENSE_SHA256"
}

# repack <source tarball> <destination> <unix time> <licence>: the same files
# and DLSSNR-AMD's licence, packed so that equal contents give an equal tarball.
repack() {
    local src=$1 dest=$2 mtime=$3 licence=$4 dir
    dir=$(mktemp -d "${TMPDIR:-/tmp}/ferestre-dlssnr-repack.XXXXXX")
    tar -xzf "$src" -C "$dir" --no-same-owner
    cp -- "$licence" "$dir/$LICENCE_NAME"
    tar --format=gnu --sort=name --owner=0 --group=0 --numeric-owner \
        --mode='u+rwX,go+rX,go-w' --mtime="@$mtime" \
        -C "$dir" -cf - . | gzip -n -9 >"$dest"
    rm -rf -- "$dir"
}

# fetch <url> <SHA-256> <file>: a download that is the pinned file, or nothing.
fetch() {
    # reshade.me does not always answer curl under its own name.
    curl -fsSL --retry 3 -A 'Mozilla/5.0' -o "$3" -- "$1"
    echo "$2  $3" | sha256sum -c --quiet - || die "$1 is not the pinned file"
}

# use_pinned_hosts <new folder>: in upstream's source tree, after its
# fetch_deps.sh, the pinned hosts in place of the ones it fetched. Upstream's
# build takes another OptiScaler from the environment, but ReShade only from
# the folder that script fills.
use_pinned_hosts() {
    local dir=$1 reshade=artifacts/ref/reshade-6.8.0 file
    mkdir -p -- "$dir/reshade"
    fetch "$OPTISCALER_URL" "$OPTISCALER_SHA256" "$dir/optiscaler.7z"
    fetch "$OPTISCALER_LICENSE_URL" "$OPTISCALER_LICENSE_SHA256" "$dir/optiscaler-license"
    export NR_OPTI_ARCHIVE=$dir/optiscaler.7z NR_OPTI_LICENSE=$dir/optiscaler-license
    # ReShade's installer is a zip.
    fetch "$RESHADE_URL" "$RESHADE_SHA256" "$dir/reshade.zip"
    python3 -I -m zipfile -e "$dir/reshade.zip" "$dir/reshade"
    fetch "$RESHADE_LICENSE_URL" "$RESHADE_LICENSE_SHA256" "$dir/reshade/ReShade-LICENSE.md"
    for file in ReShade32.dll ReShade64.dll ReShade-LICENSE.md; do
        [[ -f $reshade/$file ]] ||
            die "upstream's fetch_deps.sh left no $reshade/$file: its build takes ReShade from somewhere else now"
        cp -- "$dir/reshade/$file" "$reshade/$file"
    done
}

# apply_patches <source tree> <folder>: Ferestre's changes to DLSSNR-AMD, in
# the order of their names. One that no longer fits stops the build.
apply_patches() {
    local patch
    for patch in "$2"/*.patch; do
        echo ":: ${patch##*/}"
        git -C "$1" apply -- "$patch" || die "${patch##*/} does not fit DLSSNR-AMD at the pinned commit"
    done
}

# Inside the container: install upstream's build packages, fetch exactly the
# pinned commit, patch it, run upstream's release build with the pinned hosts,
# and leave the packages, upstream's licence, the commit and its time in
# /work/result for the host to copy out.
inside() {
    local src=/work/src result=/work/result arch patches
    patches=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)/dlssnr-patches
    # Set only by main's container command; the engine's own marker file
    # (Docker's /.dockerenv, Podman's /run/.containerenv) on top.
    [[ ${FERESTRE_DLSSNR_INSIDE:-} == 1 && ( -e /.dockerenv || -e /run/.containerenv ) ]] ||
        die "--inside runs only in the build container that scripts/build-dlssnr.sh <output dir> starts"
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends "${PACKAGES[@]}"
    mkdir -p -- "$result"
    git init --quiet "$src"
    git -C "$src" fetch --quiet --depth 1 "$DLSSNR_REPOSITORY" "$DLSSNR_COMMIT"
    git -C "$src" checkout --quiet --detach FETCH_HEAD
    [[ $(git -C "$src" rev-parse HEAD) == "$DLSSNR_COMMIT" ]] ||
        die "fetched $(git -C "$src" rev-parse HEAD), not the pinned $DLSSNR_COMMIT"
    apply_patches "$src" "$patches"
    cd -- "$src"
    bash fetch_deps.sh
    use_pinned_hosts /work/hosts
    bash linux/build/build_vulkan_loader.sh
    for arch in "${ARCHES[@]}"; do
        NR_VERSION=$DLSSNR_VERSION NR_ARCH=$arch NR_SIGN=1 bash linux/build/build_package.sh
        cp -- "linux/package/DLSSNR-AMD-Vulkan-Linux-$DLSSNR_VERSION-$arch.tar.gz" "$result/"
    done
    git show HEAD:LICENSE >"$result/LICENSE"
    git rev-parse HEAD >"$result/commit"
    git show -s --format=%ct HEAD >"$result/mtime"
}

# What the EXIT trap removes. Globals, not locals: the trap runs after main
# has returned, and no path is ever pasted into the trap's text.
CLEANUP_WORK=
CLEANUP_ENGINE=
CLEANUP_CONTAINER=

cleanup() {
    if [[ -n $CLEANUP_WORK ]]; then
        rm -rf -- "$CLEANUP_WORK"
    fi
    if [[ -n $CLEANUP_CONTAINER ]]; then
        "$CLEANUP_ENGINE" rm -f "$CLEANUP_CONTAINER" >/dev/null 2>&1 || true
    fi
}

main() {
    if [[ ${1:-} == --inside && $# -eq 1 ]]; then
        inside
        return
    fi
    [[ $# -eq 1 && -n $1 && $1 != -* ]] || die "usage: scripts/build-dlssnr.sh <output dir>"

    local root pins repository commit version package licence host field name value
    local out work engine container arch built mtime patches
    local -a host_env=()
    root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
    pins=$root/scripts/source-pins.py
    repository=$(python3 "$pins" package dlssnr-amd repository)
    commit=$(python3 "$pins" package dlssnr-amd commit)
    version=$(python3 "$pins" package dlssnr-amd version)
    package=$(python3 "$pins" package dlssnr-amd package_version)
    licence=$(python3 "$pins" package dlssnr-amd license_sha256)
    for host in "${HOSTS[@]}"; do
        for field in "${HOST_FIELDS[@]}"; do
            name=${host^^}_${field^^}
            value=$(python3 "$pins" package dlssnr-amd "$host.$field")
            printf -v "$name" %s "$value"
            host_env+=(-e "$name=$value")
        done
    done

    # Nothing unlisted may ever sit beside the sums.
    if [[ -e $1 && ! -d $1 ]]; then
        die "$1 is not a directory"
    fi
    if [[ -d $1 && -n $(ls -A -- "$1") ]]; then
        die "$1 is not empty"
    fi
    mkdir -p -- "$1"
    out=$(cd -- "$1" && pwd)

    trap cleanup EXIT
    work=$(mktemp -d "${TMPDIR:-/tmp}/ferestre-dlssnr.XXXXXX")
    CLEANUP_WORK=$work
    engine=${FERESTRE_CONTAINER:-docker}
    container=ferestre-dlssnr-$$-$RANDOM
    CLEANUP_ENGINE=$engine
    CLEANUP_CONTAINER=$container
    echo ":: package $package: DLSSNR-AMD $version ($commit) with OptiScaler $OPTISCALER_VERSION" \
        "and ReShade $RESHADE_VERSION, in $IMAGE"
    patches=$(cd -- "$root/scripts" && echo dlssnr-patches/*.patch)
    tar --owner=0 --group=0 -C "$root/scripts" -cf - build-dlssnr.sh dlssnr-patches |
        "$engine" run -i --name "$container" \
            -e FERESTRE_DLSSNR_INSIDE=1 \
            -e DLSSNR_REPOSITORY="$repository" -e DLSSNR_COMMIT="$commit" -e DLSSNR_VERSION="$version" \
            "${host_env[@]}" \
            "$IMAGE" bash -c 'mkdir /build && tar -xf - -C /build && bash /build/build-dlssnr.sh --inside'
    "$engine" cp "$container:/work/result" "$work/result"

    [[ $(cat -- "$work/result/commit") == "$commit" ]] || die "the build did not use the pinned commit"
    mtime=$(cat -- "$work/result/mtime")
    [[ $mtime =~ ^[0-9]+$ ]] || die "no commit time from the build"
    [[ -f $work/result/LICENSE && $(sha256sum <"$work/result/LICENSE") == "$licence  -" ]] ||
        die "the build brought no DLSSNR-AMD licence, or not the pinned one"
    # Both are checked before either is written, so a refused build leaves
    # nothing in the output dir.
    for arch in "${ARCHES[@]}"; do
        built=$work/result/DLSSNR-AMD-Vulkan-Linux-$version-$arch.tar.gz
        [[ -f $built ]] || die "upstream's build wrote no $built"
        refuse_models "$built"
        check_hosts "$built" "$arch"
    done
    for arch in "${ARCHES[@]}"; do
        repack "$work/result/DLSSNR-AMD-Vulkan-Linux-$version-$arch.tar.gz" \
            "$out/ferestre-dlssnr-$package-$arch.tar.gz" "$mtime" "$work/result/LICENSE"
        check_licence "$out/ferestre-dlssnr-$package-$arch.tar.gz" "$LICENCE_NAME" "$licence"
    done

    {
        echo "DLSSNR-AMD package $package for Ferestre"
        echo "DLSSNR-AMD $version (MIT), built from $repository at $commit in $IMAGE; licence: $LICENCE_NAME"
        echo "Ferestre's patches to DLSSNR-AMD, from scripts/ in https://github.com/icex/ferestre: ${patches// /, }"
        echo "OptiScaler $OPTISCALER_VERSION (GPL-3.0), unmodified, from $OPTISCALER_URL; source: $OPTISCALER_REPOSITORY at $OPTISCALER_COMMIT"
        echo "ReShade $RESHADE_VERSION (BSD-3-Clause), unmodified, from $RESHADE_URL; source: $RESHADE_REPOSITORY at $RESHADE_COMMIT"
        echo "The build adds its own signature to every Windows file that has none."
        echo "No NVIDIA file is included: the model is extracted at install time from the person's own nvngx_dlssnr.dll."
    } >"$out/SOURCES.txt"

    # Last write into the output dir: every file in it, SOURCES.txt included.
    (cd "$out" && sha256sum -- * > SHA256SUMS)
    cat -- "$out/SHA256SUMS"
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    main "$@"
fi
