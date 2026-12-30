#!/bin/bash
# In the lab container: build.sh    the programs that stand for games
set -e; cd /s/lab/desktop
apt-get install -y -qq --no-install-recommends gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64 python3-pil libvulkan-dev >/dev/null
C="x86_64-w64-mingw32-gcc -O2 -w -static -mwindows"
x86_64-w64-mingw32-g++ -O2 -static -o judge.exe ../judge.cpp -ld3d11 -ldxgi -ld3dcompiler -lbcrypt -lgdi32
for n in game11 game12; do x86_64-w64-mingw32-g++ -std=c++20 -O2 -static -mwindows -fpermissive -w -o $n.exe $n.cpp -ld3d11 -ld3d12 -ldxgi -ldxguid -ld3dcompiler_47 -lgdi32 -luser32; done
$C -o probe.exe probe.c -lgdi32 -luser32; $C -o snd.exe snd.c -lole32 -lm; $C -o go.exe go.c
mkdir -p inc; cp -r /usr/include/vulkan /usr/include/vk_video inc/
{ echo 'LIBRARY vulkan-1.dll'; echo EXPORTS; grep -oE '\bvk[A-Z][A-Za-z0-9]* *\(' vk.c | tr -d ' (' | sort -u; } > vk.def
x86_64-w64-mingw32-dlltool -d vk.def -l libvk.a; $C -Iinc -o vk.exe vk.c libvk.a -lgdi32 -luser32
ls *.exe
