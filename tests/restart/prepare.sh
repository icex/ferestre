#!/bin/bash
# In the lab container: prepare.sh NAME IMAGE RUNTIME.tar.xz    a new machine with the tests and a runtime in it
set -e; cd /s/lab
command -v x86_64-w64-mingw32-gcc >/dev/null || DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends gcc-mingw-w64-x86-64 gcc-mingw-w64-i686 g++-mingw-w64-x86-64 >/dev/null 2>&1
if [ ! -f judge.exe ]; then
 for bits in x86_64:64 i686:32; do cc=${bits%:*}-w64-mingw32-gcc; b=${bits#*:}
  $cc -O2 -static -o check$b.exe check.c; $cc -O2 -static -o win$b.exe win.c -lgdi32 -lwinmm -lxinput; done
 x86_64-w64-mingw32-g++ -O2 -static -o judge.exe judge.cpp -ld3d11 -ldxgi -ld3dcompiler -lbcrypt -lgdi32
fi
./vm.sh start $1 $2; ./up.sh $1
kind=${1%%-*}; ./v $1 root bash -s < provision-$kind.sh
./v $1 player 'mkdir -p bin game place run rt'; ./push.sh $1
./v $1 player 'tar -xJf - --strip-components=1 -C rt; ls rt | head -4; cat rt/version' < $3
