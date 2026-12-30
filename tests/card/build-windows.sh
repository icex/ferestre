#!/bin/sh
# Builds the Direct3D programs into $1, in the image that Proton is built in.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
for n in 11 12; do
    x86_64-w64-mingw32-g++ -std=c++20 -O2 -static -mconsole -fpermissive -w -I"$here" -o "$1/frames$n.exe" "$here/frames$n.cpp" \
        -ld3d11 -ld3d12 -ldxgi -ldxguid -ld3dcompiler_47 -luser32
done
