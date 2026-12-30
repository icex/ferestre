#!/bin/bash
# Build the program that saves and restores a game's processes (docs/SUSPEND-GAMES.md).
#
#   packaging/criu/build.sh OUT [SOURCES]
#
# It is CRIU with criu.patch and wine.c from this folder, linked statically: it runs
# while the system's libraries are being changed for a game, and is started from any
# folder. OUT gets:
#
#   criu            the program
#   SOURCES.txt     where it comes from
#   COPYING         its licence, the GNU GPL version 2
#   criu.patch, wine.c    what is changed, which that licence asks for
#
# SOURCES keeps CRIU's source for another run, which then needs no network for it.
# The build runs in a container of a fixed image with the packages of a fixed day, so
# that the same bytes come out each time. Needs docker and git, on x86-64.
set -euo pipefail

VERSION=4.3.1
COMMIT=3ce556b7e8291c1bfdca974962f6282d7802b69f
REPOSITORY=https://github.com/checkpoint-restore/criu.git
IMAGE=debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c
PACKAGES_OF=20261220T000000Z
EPOCH=1794500914    # of the commit

HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:?usage: build.sh OUT [SOURCES]}
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/ferestre-criu.XXXXXX")
trap 'rm -rf -- "$WORK"' EXIT
SOURCES=${2:-$WORK/sources}
mkdir -p "$OUT" "$SOURCES" "$WORK/out"

if ! git -C "$SOURCES" cat-file -e "$COMMIT^{commit}" 2>/dev/null; then
    echo ":: fetching CRIU $VERSION"
    git init --quiet "$SOURCES"
    git -C "$SOURCES" fetch --quiet --depth 1 "$REPOSITORY" "$COMMIT"
fi
# The commit's own files, whatever else is in the folder.
mkdir "$WORK/criu"
git -C "$SOURCES" archive "$COMMIT" | tar -xf - -C "$WORK/criu"
git -C "$WORK/criu" apply "$HERE/criu.patch"
cp "$HERE/wine.c" "$WORK/criu/criu/wine.c"

echo ":: building CRIU $VERSION"
cat >"$WORK/build" <<BUILD
set -e
snapshot=http://snapshot.debian.org/archive
rm -f /etc/apt/sources.list.d/*
cat >/etc/apt/sources.list <<LIST
deb [check-valid-until=no] \$snapshot/debian/$PACKAGES_OF trixie main
deb [check-valid-until=no] \$snapshot/debian/$PACKAGES_OF trixie-updates main
deb [check-valid-until=no] \$snapshot/debian-security/$PACKAGES_OF trixie-security main
LIST
export DEBIAN_FRONTEND=noninteractive
apt-get -qq update
apt-get -qq install -y --no-install-recommends gcc gcc-multilib libc6-dev-i386 make pkg-config \
    protobuf-c-compiler protobuf-compiler libprotobuf-dev libprotobuf-c-dev libnl-3-dev \
    libcap-dev uuid-dev libnet1-dev python3 >/dev/null
cd /work/criu
export SOURCE_DATE_EPOCH=$EPOCH KBUILD_BUILD_USER= KBUILD_BUILD_HOST=
# Everything it could load or start from the system is left out.
make -j"\${JOBS:-4}" NO_GNUTLS=1 NO_LZ4=1 WERROR=0 criu >/work/log 2>&1 ||
    { grep -E 'rror|undefined' /work/log | head -40; tail -20 /work/log; exit 1; }
strip criu/criu -o /work/out/criu
cp COPYING /work/out/COPYING
chown -R $(id -u):$(id -g) /work
BUILD
docker run --rm ${DOCKER_OPTIONS:-} -e JOBS="${JOBS:-4}" -v "$WORK:/work" "$IMAGE" bash /work/build

install -m 755 "$WORK/out/criu" "$OUT/criu"
install -m 644 "$WORK/out/COPYING" "$HERE/criu.patch" "$HERE/wine.c" "$OUT/"
cat >"$OUT/SOURCES.txt" <<TEXT
criu: CRIU $VERSION, with criu.patch and wine.c
    $REPOSITORY
    commit $COMMIT

CRIU is under the GNU GPL, version 2 (COPYING), and so are criu.patch and wine.c, which
are beside this file. It is a program of its own, which Ferestre starts. How it was
built: packaging/criu/build.sh in https://github.com/icex/ferestre
TEXT
ls -l "$OUT" | tail -n +2
