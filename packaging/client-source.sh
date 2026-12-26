#!/bin/bash
# Put the Xodus client's licence, and where its source is, beside its programs.
# The client is GPL-3.0: a package that has it needs both, and is not built
# without them.
#
#   packaging/client-source.sh CHECKOUT PROGRAMS [COMMIT]
#
# CHECKOUT is what xodus-cli and xodus-service in the folder PROGRAMS were built
# from. Run this right after that build: nothing here can tell if CHECKOUT has
# moved on since. COMMIT is for a CHECKOUT that is only an export. PROGRAMS gets:
#
#   LICENSE   CHECKOUT's own
#   SOURCE    the repository and the commit, and the checksums of LICENSE and the
#             programs, so that it is not taken for the source of a later build
set -euo pipefail

CHECKOUT=${1:?usage: client-source.sh CHECKOUT PROGRAMS [COMMIT]}
PROGRAMS=${2:?usage: client-source.sh CHECKOUT PROGRAMS [COMMIT]}
# --git-dir, because in a submodule that is not checked out git answers for the
# repository around it. -dirty is for changes that no commit has.
COMMIT=${3:-$(git --git-dir="$CHECKOUT/.git" --work-tree="$CHECKOUT" \
    describe --always --abbrev=40 --dirty --exclude='*')}
case $COMMIT in *-dirty)
    echo "warning: $CHECKOUT has uncommitted changes, so SOURCE does not name the exact source" >&2 ;;
esac
REPOSITORY=$(python3 "$(dirname "$0")/../scripts/source-pins.py" get xodus repository)

install -m 644 "$CHECKOUT/LICENSE" "$PROGRAMS/LICENSE"
cd "$PROGRAMS"
CHECKSUMS=$(sha256sum LICENSE xodus-cli xodus-service)
printf 'Repository: %s\nCommit: %s\n\n%s\n' "${REPOSITORY%.git}" "$COMMIT" "$CHECKSUMS" >SOURCE
