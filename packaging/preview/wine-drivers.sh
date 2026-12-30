#!/bin/bash
# Build two of Wine's drivers alone, as the runtime's build does: winebus, for
# controllers, and the Unix side of winex11, for windows and the mouse.
#
#   wine-drivers.sh SOURCE WORK OUT       in the Proton SDK image, without network
#
# SOURCE  a Wine tree with dlls/xgameruntime in it; it is not changed
# WORK    a copy of it and its two build trees, about 1 GB; used again if there
# OUT     gets winebus.so and winex11.so in x86_64-unix, winebus.sys in
#         x86_64-windows, and the same three for i386, as they are in a
#         runtime's files/lib/wine. winex11.drv has nothing of the bar in it
#
# A runtime has a 64-bit and a 32-bit Wine beside each other, so both are
# configured. Steps, options and flags are those of Proton's Makefile.in and
# make/*.mk. GStreamer, FFmpeg, vkd3d and the speech libraries are left out:
# Proton builds them first, and these drivers use none of them.
set -euo pipefail

SOURCE=${1:?usage: wine-drivers.sh SOURCE WORK OUT}
WORK=${2:?usage: wine-drivers.sh SOURCE WORK OUT}
OUT=${3:?usage: wine-drivers.sh SOURCE WORK OUT}
JOBS=${JOBS:-4}
mkdir -p "$WORK" "$OUT"
WORK=$(cd "$WORK" && pwd)
OUT=$(cd "$OUT" && pwd)
# This name, and the relative path to it below, are Proton's: they end up in
# messages, and with them an unchanged driver comes out as in the release.
SRC=$WORK/src-wine

step() { echo ":: $*"; }
# Quiet, and the end of the log if it fails.
logged() { # LOG command...
    local log=$WORK/$1.log
    shift
    "$@" >"$log" 2>&1 || {
        tail -n 60 "$log" >&2
        echo "!! $* failed; all of it is in $log" >&2
        exit 1
    }
}

common="-O2 -fwrapv -fno-strict-aliasing -ggdb -ffunction-sections -fdata-sections"
common="$common -fno-omit-frame-pointer -ffile-prefix-map=$SRC=. -Wl,--exclude-libs=libstdc++.a"
cflags_x86_64="-Wno-discarded-qualifiers -mcmodel=small -march=nocona -mtune=core-avx2 -mfpmath=sse $common"
cflags_i386="-Wno-discarded-qualifiers -mstackrealign -march=nocona -mtune=core-avx2 -mfpmath=sse $common"

# What Proton gives configure and make for one of the two.
environment() { # ARCH
    local host=x86_64-linux-gnu lib=x86_64-linux-gnu mingw=x86_64-w64-mingw32 flags=$cflags_x86_64 pe
    if [ "$1" = i386 ]; then
        host=i686-linux-gnu lib=i386-linux-gnu mingw=i686-w64-mingw32 flags=$cflags_i386
    fi
    ENVIRONMENT=(
        "STRIP=strip" "AR=$host-ar" "RANLIB=$host-ranlib" "CC=$host-gcc" "CXX=$host-g++" "LD=$host-ld"
        "RC=$mingw-windres" "WIDL=$mingw-widl"
        "PKG_CONFIG=x86_64-linux-gnu-pkg-config" "PKG_CONFIG_PATH="
        "PKG_CONFIG_LIBDIR=/usr/lib/$lib/pkgconfig:/usr/share/pkgconfig"
        "CFLAGS=$flags" "CPPFLAGS=$flags" "CXXFLAGS=-std=c++17 $flags" "LDFLAGS="
        "CROSSCFLAGS=$flags" "CROSSLDFLAGS="
    )
    for pe in i386:i686 x86_64:x86_64; do
        mingw=${pe#*:}-w64-mingw32 pe=${pe%:*}
        flags=cflags_$pe
        ENVIRONMENT+=(
            "${pe}_AR=$mingw-ar" "${pe}_RANLIB=$mingw-ranlib" "${pe}_CC=$mingw-gcc" "${pe}_CXX=$mingw-g++"
            "${pe}_LD=$mingw-ld" "${pe}_CFLAGS=${!flags}" "${pe}_CPPFLAGS=${!flags}"
            "${pe}_CXXFLAGS=-std=c++17 ${!flags}" "${pe}_LDFLAGS="
        )
    done
}

configure() { # ARCH options...
    local arch=$1 host=x86_64-linux-gnu
    shift
    [ "$arch" = i386 ] && host=i686-linux-gnu
    mkdir -p "$WORK/$arch"
    [ -e "$WORK/$arch/configured" ] && return
    step "configuring Wine for $arch"
    environment "$arch"
    rm -f "$WORK/$arch/config.cache"
    (cd "$WORK/$arch" && logged "configure-$arch" env "${ENVIRONMENT[@]}" ../src-wine/configure -C \
        --host="$host" --enable-werror --with-mingw=gcc --disable-tests --with-wayland \
        --without-gstreamer --without-ffmpeg "${ENVIRONMENT[@]}" "$@")
    # Without one of these winebus would lose a way to reach controllers, or
    # winex11 something that the release has.
    for has in HAVE_LIBUDEV_H HAVE_UDEV SONAME_LIBSDL2 HAVE_LINUX_HIDRAW_H HAVE_LINUX_INPUT_H \
        HAVE_X11_EXTENSIONS_XINPUT2_H SONAME_LIB{XI,XCURSOR,XEXT,XFIXES,XINERAMA,XRANDR,XRENDER,XCOMPOSITE,XXF86VM}; do
        grep -q "^#define $has " "$WORK/$arch/include/config.h" ||
            { echo "!! Wine for $arch was configured without $has" >&2; exit 1; }
    done
    touch "$WORK/$arch/configured"
}

build() { # ARCH target...
    local arch=$1
    shift
    environment "$arch"
    (cd "$WORK/$arch" && logged "make-$arch" env "${ENVIRONMENT[@]}" make -j"$JOBS" "$@")
}

if [ ! -e "$SRC/configure" ]; then
    step "preparing the source"
    [ -e "$SOURCE/dlls/xgameruntime/Makefile.in" ] ||
        { echo "!! $SOURCE/dlls/xgameruntime is empty; Wine does not configure without it" >&2; exit 1; }
    rm -rf "$SRC"
    mkdir -p "$SRC"
    tar -C "$SOURCE" --exclude=.git -cf - . | tar -C "$SRC" -xf -
    (
        cd "$SRC"
        XDG_CACHE_HOME=$WORK logged vulkan dlls/winevulkan/make_vulkan -x vk.xml -X video.xml
        # Proton ignores its failure too.
        tools/make_specfiles >"$WORK/specfiles.log" 2>&1 || true
        logged requests tools/make_requests
        logged autoreconf autoreconf -fi
    )
fi

configure x86_64 --enable-archs=x86_64 --enable-win64
step "building the 64-bit drivers and Wine's own tools"
build x86_64 __tooldeps__ dlls/winebus.sys/all dlls/winex11.drv/all
configure i386 --with-wine-tools="$WORK/x86_64"
step "building the 32-bit drivers"
build i386 dlls/winebus.sys/all dlls/winex11.drv/all

for arch in x86_64 i386; do
    for file in unix/winebus.so windows/winebus.sys unix/winex11.so; do
        case $file in
            unix/winebus.so) built=$WORK/$arch/dlls/winebus.sys/winebus.so ;;
            unix/winex11.so) built=$WORK/$arch/dlls/winex11.drv/winex11.so ;;
            *) built=$WORK/$arch/dlls/winebus.sys/$arch-windows/winebus.sys ;;
        esac
        mkdir -p "$OUT/$arch-${file%/*}"
        rm -f "$OUT/$arch-$file"
        # As Proton installs them.
        objcopy -p --strip-debug --set-section-flags .text=contents,alloc,load,readonly,code \
            "$built" "$OUT/$arch-$file"
        chmod 555 "$OUT/$arch-$file"
    done
done
step "built:"
(cd "$OUT" && sha256sum -- */win*)
