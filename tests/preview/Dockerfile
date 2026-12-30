# Where tests/run-preview-tests.sh tries a preview: one image per target, with
# tests/ as the context.
#
# An AppImage is mounted by fusermount3. An Ubuntu host confines that program by
# its path, in containers too, so there is a copy of it. The tests name it in
# FUSERMOUNT_PROG.

# The small Windows program of the overlay tests, without a console window.
FROM ubuntu:24.04 AS game
RUN apt-get update && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64
COPY overlay/game.c /
RUN x86_64-w64-mingw32-gcc -O1 -Wall -Werror -mwindows -o /game.exe /game.c -ld3d9 -lgdi32 -luser32

# The oldest system a release is for, with nothing of docs/DEPENDENCIES.md.
FROM ubuntu:24.04 AS bare
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends python3 fuse3 procps \
    && rm -rf /var/lib/apt/lists/*
RUN install -m 4755 /usr/bin/fusermount3 /usr/local/bin/fusermount3-copy \
    && chmod 666 /etc/passwd && mkdir -m 777 /home/player

# The same with what that page asks for, and Sway. There is no layer-shell
# library for GTK 4 in Ubuntu 24.04, and the one for GTK 3 is left out.
FROM bare AS ubuntu
RUN dpkg --add-architecture i386 && apt-get update && apt-get install -y --no-install-recommends \
        libadwaita-1-0 libgtk-4-1 libwebkit2gtk-4.1-0 libc6:i386 libstdc++6:i386 libsdl2-2.0-0 \
        sway xwayland grim dbus python3-gi gir1.2-glib-2.0 python3-pil python3-xlib \
        libxkbcommon-tools xkb-data fonts-dejavu-core libgl1-mesa-dri libegl-mesa0 \
        mesa-vulkan-drivers xz-utils \
    && rm -rf /var/lib/apt/lists/*
RUN dbus-uuidgen --ensure=/etc/machine-id
COPY --from=game /game.exe /

# Arch with KDE's KWin. Here only the GTK 3 library is missing.
FROM archlinux:latest AS arch
RUN pacman -Syu --noconfirm --needed \
        libadwaita webkit2gtk-4.1 gtk4-layer-shell lib32-glibc lib32-gcc-libs sdl2-compat \
        kwin qt6-wayland xorg-xwayland dbus python-gobject python-pillow python-xlib \
        libxkbcommon-x11 ttf-dejavu mesa vulkan-swrast vulkan-icd-loader procps-ng fuse3 zsh \
    && pacman -Scc --noconfirm
RUN install -m 4755 /usr/bin/fusermount3 /usr/local/bin/fusermount3-copy \
    && chmod 666 /etc/passwd && mkdir -m 777 /home/player \
    && dbus-uuidgen --ensure=/etc/machine-id
COPY --from=game /game.exe /
