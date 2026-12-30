#!/bin/bash
# Build the notes of what a game asks of an AMD card, and test them.
#
#   native/card-notes/build.sh OUT [test]
#
# OUT gets ferestre-card-notes.so, 64-bit: a 32-bit program's card is never kept, and
# under Wine 32-bit games have the 64-bit driver too. Needs a C compiler; links only libc.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:?usage: build.sh OUT [test]}
CC=${CC:-cc}
mkdir -p "$OUT"
FLAGS=(-std=gnu11 -O2 -g0 -Wall -Wextra -Werror)
"$CC" "${FLAGS[@]}" -fPIC -shared -fvisibility=hidden -Wl,-soname,ferestre-card-notes.so -Wl,-z,defs -Wl,-z,now \
    -Wl,-z,relro -Wl,-z,nodelete -s -o "$OUT/ferestre-card-notes.so" "$HERE/card_notes.c"
echo ":: $OUT/ferestre-card-notes.so ($(stat -c %s "$OUT/ferestre-card-notes.so") bytes)"
[ "${2:-}" = test ] || exit 0
work=$(mktemp -d "${TMPDIR:-/var/tmp}/ferestre-card-notes.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
"$CC" "${FLAGS[@]}" -fPIC -shared -DKERNEL -o "$work/kernel.so" "$HERE/test.c"
"$CC" "${FLAGS[@]}" -o "$work/test" "$HERE/test.c" "$work/kernel.so" -lpthread
LD_PRELOAD="$(realpath "$OUT")/ferestre-card-notes.so" "$work/test"
