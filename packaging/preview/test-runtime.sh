#!/bin/bash
# Turn an unpacked published runtime into the TEST runtime of a preview: the
# same files, but for the drivers that wine-drivers.sh built.
#
#   test-runtime.sh RUNTIME DRIVERS NOTE     prints the test runtime's folder
#
# RUNTIME is renamed to its new name, so it has to be a copy of its own and
# never an installed one. NOTE is a line saying what the drivers were built from.
#
# The name has no digit on purpose. Ferestre goes by the numbers in a runtime's
# name (runtime_order in crates/ferestre-core/src/runtime.rs), so any released
# one is newer than this. It is used only where somebody chooses it, and
# `ferestre install-runtime` never takes it for the current version. Nor could
# it pass for a release: those are signed, and are called ferestre-runtime-*.
set -euo pipefail

NAME=TEST-bar-input
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
RUNTIME=$(cd "${1:?usage: test-runtime.sh RUNTIME DRIVERS NOTE}" && pwd)
DRIVERS=$(cd "${2:?usage: test-runtime.sh RUNTIME DRIVERS NOTE}" && pwd)
NOTE=${3:?usage: test-runtime.sh RUNTIME DRIVERS NOTE}
DEST=$(dirname "$RUNTIME")/$NAME
MANIFEST=files/share/ferestre/capabilities.json

die() { echo "!! $*" >&2; exit 1; }

BASE=${RUNTIME##*/}
[[ $BASE == ferestre-runtime-* ]] || die "$RUNTIME is not an unpacked release of the runtime"
[ ! -e "$DEST" ] || die "$DEST is there already"
[ -f "$RUNTIME/$MANIFEST" ] || die "$BASE does not say what it can do"
mv "$RUNTIME" "$DEST"
cp "$DEST/$MANIFEST" "$DEST/$MANIFEST.base"

for file in {x86_64,i386}-unix/{winebus,winex11}.so {x86_64,i386}-windows/winebus.sys; do
    old=$DEST/files/lib/wine/$file
    [ -f "$old" ] || die "$BASE has no $file"
    ! cmp -s "$old" "$DRIVERS/$file" || die "$file is the one $BASE has already"
    rm -f "$old"
    install -m 555 "$DRIVERS/$file" "$old"
done

# What Steam and the launcher call it.
stamp=$(cut -d' ' -f1 "$DEST/version")
printf '%s %s\n' "$stamp" "$NAME" >"$DEST/version"
sed -i -e 's|^\( *\)"ferestre-proton"|\1"ferestre-'$NAME'"|' \
    -e 's|"display_name" "ferestre"|"display_name" "Ferestre '$NAME', not a release"|' \
    "$DEST/compatibilitytool.vdf"
[ "$(grep -c "$NAME" "$DEST/compatibilitytool.vdf")" = 2 ] || die "compatibilitytool.vdf is not as expected"
cat >"$DEST/$NAME.txt" <<TEXT
This is a TEST runtime for Ferestre's in-game bar, and not a release. It is
$BASE with other drivers for controllers and for X11:
$NOTE

files/lib/wine/{x86_64,i386}-unix/winebus.so
files/lib/wine/{x86_64,i386}-windows/winebus.sys
files/lib/wine/{x86_64,i386}-unix/winex11.so

Everything else is as released. Remove it by removing this folder, after
setting each game that uses it back to the default runtime.
TEXT

# Measured on this tree, and nothing the release could do may be gone.
"$REPO/scripts/write-capabilities.sh" "$DEST" >&2
python3 -I - "$DEST/$MANIFEST.base" "$DEST/$MANIFEST" <<'PY' >&2
import json
import sys

before, after = (set(json.load(open(path))["capabilities"]) for path in sys.argv[1:])
if "input.bar-suppress" not in after:
    sys.exit("!! the new driver does not hold the controller back")
if before - after:
    sys.exit(f"!! this runtime lacks what the release has: {sorted(before - after)}")
print(f":: new in the test runtime: {', '.join(sorted(after - before))}")
PY
rm -f "$DEST/$MANIFEST.base"
echo "$DEST"
