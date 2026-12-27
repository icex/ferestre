#!/bin/bash
# Turn an unpacked, unsigned runtime that a run on GitHub built from the pins
# into the TEST runtime of a preview: the same files under another name.
#
#   test-runtime.sh RUNTIME MANIFEST     prints the test runtime's folder
#
# RUNTIME is what `fetch-runtime.py unpack` wrote, and MANIFEST the manifest.json
# that its `fetch` put beside the archive: that is where the two are checked, and
# not here. RUNTIME is renamed to its new name, so it must never be an installed
# one.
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
RUNTIME=$(cd "${1:?usage: test-runtime.sh RUNTIME MANIFEST}" && pwd)
MANIFEST=${2:?usage: test-runtime.sh RUNTIME MANIFEST}
DEST=$(dirname "$RUNTIME")/$NAME

die() { echo "!! $*" >&2; exit 1; }

BASE=${RUNTIME##*/}
[[ $BASE == ferestre-runtime-0.0.*+* ]] || die "$RUNTIME is not an unpacked, unsigned runtime of a run on GitHub"
[ ! -e "$DEST" ] || die "$DEST is there already"

# The pinned Proton, which pins the rest; and the manifest is this runtime's.
pinned=$(python3 "$REPO/scripts/source-pins.py" get proton commit)
commits=$(python3 -I - "$MANIFEST" "$pinned" "${BASE##*+}" <<'PY'
import json
import sys

path, pinned, short = sys.argv[1:]
manifest = json.load(open(path))
built = manifest["built_proton"]
if not built.startswith(short):
    sys.exit(f"!! {path} is not this runtime's: it is about Proton {built}")
if built != pinned:
    sys.exit(f"!! this runtime is not built from the pins: Proton {built}, not {pinned}")
print(f"Run {manifest['run_id']} of {manifest['repository']}")
for name, component in sorted(manifest["inputs"]["components"].items()):
    print(f"{name} commit {component['commit']}")
PY
)

# Measured on this tree, and not taken from what it says about itself.
"$REPO/scripts/write-capabilities.sh" "$RUNTIME" >&2
grep -q '"input.bar-suppress"' "$RUNTIME/files/share/ferestre/capabilities.json" ||
    die "$BASE does not keep controllers and the mouse from the game: it lacks input.bar-suppress"
mv "$RUNTIME" "$DEST"

# What Steam and the launcher call it.
stamp=$(cut -d' ' -f1 "$DEST/version")
printf '%s %s\n' "$stamp" "$NAME" >"$DEST/version"
sed -i -e 's|^\( *\)"ferestre-proton"|\1"ferestre-'$NAME'"|' \
    -e 's|"display_name" "ferestre"|"display_name" "Ferestre '$NAME', not a release"|' \
    "$DEST/compatibilitytool.vdf"
[ "$(grep -c "$NAME" "$DEST/compatibilitytool.vdf")" = 2 ] || die "compatibilitytool.vdf is not as expected"
cat >"$DEST/$NAME.txt" <<TEXT
This is a TEST runtime for Ferestre's in-game bar, and not a release. It is all
of $BASE, which GitHub built and nobody signed:

$commits

Remove it by removing this folder, after setting each game that uses it back to
the default runtime.
TEXT
echo "$DEST"
