#!/bin/bash
# Build the two layer-shell libraries that the AppImage carries.
#
#   packaging/layer-shell/build.sh OUT [SOURCES]
#
# On Wayland the in-game bar (GTK 4) and its chat (GTK 3) need one each, and
# not every distribution has both. A copy the distribution has is used first
# (crates/ferestre-core/src/bar/layer_shell.rs).
#
# SOURCES keeps the sources for another run, which then needs no network.
# Needs git, a C compiler, meson, ninja, wayland-scanner, wayland-protocols
# and the headers of GTK 4, GTK 3 and libwayland. Nothing is changed in the
# sources. OUT, to be installed beside the scripts as layer-shell, gets:
#
#   libgtk4-layer-shell.so.0   libgtk-layer-shell.so.0
#   SOURCES.txt                where they come from, and their licences
#   <library>-LICENSE*.txt     the licences
set -euo pipefail

# name, version, commit, library. The newest release of each: they have to
# know the private structures of the GTK they meet.
LIBRARIES=(
    "gtk4-layer-shell 1.3.0 1c963c51514581c41b9bdae08cdf69171265cdda libgtk4-layer-shell.so.0"
    "gtk-layer-shell 0.10.1 fd88ba666c18ff65ea786bf7b2e270d840030817 libgtk-layer-shell.so.0"
)

OUT=${1:?usage: build.sh OUT [SOURCES]}
WORK=$(mktemp -d "${TMPDIR:-/var/tmp}/ferestre-layer-shell.XXXXXX")
trap 'rm -rf -- "$WORK"' EXIT
SOURCES=${2:-$WORK/sources}
mkdir -p "$OUT" "$SOURCES"

# Quiet, and all of it if it fails.
quietly() {
    "$@" >"$WORK/log" 2>&1 || { cat "$WORK/log" >&2; echo "!! failed: $*" >&2; exit 1; }
}

: >"$WORK/SOURCES.txt"
for entry in "${LIBRARIES[@]}"; do
    read -r name version commit library <<<"$entry"
    repository=https://github.com/wmww/$name.git
    source=$SOURCES/$name
    if ! git -C "$source" cat-file -e "$commit^{commit}" 2>/dev/null; then
        echo ":: fetching $name $version"
        git init --quiet "$source"
        git -C "$source" fetch --quiet --depth 1 "$repository" "$commit"
    fi
    # The commit's own files, whatever else is in the folder.
    mkdir "$WORK/$name"
    git -C "$source" archive "$commit" | tar -xf - -C "$WORK/$name"

    echo ":: building $name $version"
    options=()
    for option in introspection vapi examples docs tests; do
        options+=("-D$option=false")
    done
    quietly meson setup "$WORK/$name/build" "$WORK/$name" --buildtype=release \
        --wrap-mode=nodownload "${options[@]}"
    quietly ninja -C "$WORK/$name/build"
    install -m 644 "$WORK/$name/build/src/$library" "$OUT/$library"
    strip --strip-unneeded "$OUT/$library"
    for licence in "$WORK/$name"/LICENSE*; do
        file=${licence##*/}
        install -m 644 "$licence" "$OUT/$name-${file%.txt}.txt"
    done
    printf '%s: %s %s, unmodified\n    %s\n    commit %s\n' \
        "$library" "$name" "$version" "$repository" "$commit" >>"$WORK/SOURCES.txt"
done
cat >>"$WORK/SOURCES.txt" <<'TEXT'

gtk4-layer-shell is under the MIT licence. gtk-layer-shell is under the GNU
LGPL, version 3 or later, with parts under the MIT licence. To use a library of
your own instead, name it in FERESTRE_LAYER_SHELL_LIBRARY (GTK 4) or
FERESTRE_GTK3_LAYER_SHELL_LIBRARY (GTK 3), or install the distribution's.
TEXT
install -m 644 "$WORK/SOURCES.txt" "$OUT/SOURCES.txt"
ls -l "$OUT" | tail -n +2
