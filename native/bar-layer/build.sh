#!/bin/bash
# Build the frame counter layer and lay it out as it is installed.
#
#   native/bar-layer/build.sh OUT        # 64-bit, and 32-bit if this gcc can
#   BAR_LAYER_32=0 ...                   # 64-bit only
#   BAR_LAYER_32=1 ...                   # fail without 32-bit
#
# Needs a C compiler and the Vulkan headers (libvulkan-dev, vulkan-headers).
# The result links only libc. OUT gets:
#
#   lib64/libferestre_frames.so   lib32/libferestre_frames.so
#   share/vulkan/implicit_layer.d/ferestre_frames_{64,32}.json
#
# Install OUT as a private directory, such as usr/lib/ferestre/bar-layer, not
# into /usr/share/vulkan: only a launch that asks for it should find it.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:?usage: build.sh OUT}
CC=${CC:-cc}
WANT_32=${BAR_LAYER_32:-auto}
MANIFESTS=share/vulkan/implicit_layer.d

build() { # BITS [extra flags]
    local bits=$1 lib
    shift
    lib=$OUT/lib$bits/libferestre_frames.so
    mkdir -p "$OUT/lib$bits" "$OUT/$MANIFESTS"
    # nodelete: the loader unloads layers with the last instance, and a game
    # may make another one.
    "$CC" -std=gnu11 -O2 -g0 -Wall -Wextra -Werror -fPIC -shared -fvisibility=hidden \
        "$@" -Wl,-soname,libferestre_frames.so -Wl,-z,defs -Wl,-z,now -Wl,-z,relro \
        -Wl,-z,nodelete -s -o "$lib" "$HERE/frames_layer.c"
    install -m 644 "$HERE/$MANIFESTS/ferestre_frames_$bits.json" "$OUT/$MANIFESTS/"
    echo ":: $lib ($(stat -c %s "$lib") bytes)"
}

build 64 -m64
if [ "$WANT_32" = 0 ]; then
    exit 0
fi
# The Vulkan headers do not depend on the word size, but a multilib gcc keeps
# its own path to the 32-bit C library.
if echo 'int main(void) { return 0; }' |
    "$CC" -m32 -x c -shared -fPIC -include stdlib.h -o /dev/null - 2>/dev/null; then
    # psabi: a note that old compilers aligned 64-bit atomics differently.
    build 32 -m32 -march=i686 -msse2 -Wno-psabi
elif [ "$WANT_32" = 1 ]; then
    echo "!! $CC cannot build for 32-bit (gcc-multilib, lib32-glibc)" >&2
    exit 1
else
    echo "-- no 32-bit C library: 32-bit games will have no frame counter" >&2
fi
