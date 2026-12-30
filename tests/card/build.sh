#!/bin/sh
# Builds the programs of this folder into $1, in the image with LLVM. $2 has the
# headers of a Linux 7.4 source tree (include/uapi), $3 those of Mesa (include).
set -eu
here=$(cd "$(dirname "$0")" && pwd); out=$1; uapi=$2; vulkan=$3; mkdir -p "$out"
llvm-mc --triple=amdgcn-amd-amdhsa --mcpu=gfx1201 --filetype=obj -o "$out/mix.o" "$here/mix.s"
llvm-objcopy -O binary --only-section=.text "$out/mix.o" "$out/mix.text"
llvm-objcopy -O binary --only-section=.rodata "$out/mix.o" "$out/mix.rodata"
python3 -I - "$out" <<'P'
import struct, sys
out = sys.argv[1]
code = open(out + "/mix.text", "rb").read()
about = open(out + "/mix.rodata", "rb").read()
words = struct.unpack("<%dI" % (len(code) // 4), code)
three, one, two = struct.unpack_from("<III", about, 44)
with open(out + "/mix-code.h", "w") as to:
    to.write("static const unsigned mix_code[] = { %s };\n" % ", ".join(hex(it) for it in words))
    to.write("#define RSRC1 %#xu\n#define RSRC2 %#xu\n#define RSRC3 %#xu\n" % (one, two, three))
P
# Only the driver's: the system's own go with its C library.
mkdir -p "$out/uapi"; cp -r "$uapi/drm" "$out/uapi/"
cc="gcc -O2 -Wall -Wextra -Wno-missing-field-initializers -D__user= -I$out -I$here -isystem $out/uapi"
$cc -Wno-unknown-pragmas -o "$out/card-state" "$here/card-state.c"
$cc -o "$out/kernel-files" "$here/kernel-files.c"
# The same for `--cpu` only: the long run takes many minutes in one thread.
$cc -O3 -march=x86-64-v3 -fopenmp -o "$out/card-want" "$here/card-state.c"
"$here/../../native/card-notes/build.sh" "$out"
$cc -idirafter /usr/include/libdrm -shared -fPIC -o "$out/card-fake.so" "$here/card-fake.c"
$cc -DSERVER -o "$out/card-fake" "$here/card-fake.c"
for shader in vk-mix.comp vk-draw.vert vk-draw.frag; do
    glslangValidator --quiet -V --target-env vulkan1.3 --vn "$(echo $shader | tr '.-' '__')" -o "$out/$shader.h" "$here/$shader"
done
cat "$out"/vk-mix.comp.h "$out"/vk-draw.*.h >"$out/vk-shaders.h"
$cc -isystem "$vulkan" -o "$out/vk-state" "$here/vk-state.c" -l:libvulkan.so.1
