# The four desktops the in-game overlay is tested on, with Wine and the
# compilers for the overlay and its test game. See tests/run-overlay-sessions.sh.
FROM ubuntu:26.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates dbus dbus-x11 procps python3 python3-gi python3-pil \
        python3-xlib gir1.2-glib-2.0 x11-utils x11-xserver-utils xkb-data \
        libxkbcommon-tools fonts-dejavu-core \
        rustc cargo gcc pkg-config libgtk-4-dev gcc-mingw-w64-x86-64 \
    && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y --no-install-recommends \
        xvfb openbox xfwm4 imagemagick wine wine64 \
        libgtk4-layer-shell0 libgl1-mesa-dri libegl-mesa0 mesa-vulkan-drivers \
    && rm -rf /var/lib/apt/lists/*
RUN apt-get update && apt-get install -y --no-install-recommends \
        xwayland sway grim kwin-wayland libkscreen-bin gnome-shell pipewire \
        gir1.2-gst-plugins-base-1.0 \
    && rm -rf /var/lib/apt/lists/*
# KWin's screenshot interface, what tells X11 programs GNOME's scale, and what
# kscreen-doctor needs to set KWin's.
RUN apt-get update && apt-get install -y --no-install-recommends \
        kwin-common gnome-settings-daemon qt6-wayland \
    && rm -rf /var/lib/apt/lists/*
# A screen locker, a native Wayland window to switch to.
# i3lock looks up its user, whose number is only known when a container starts.
RUN apt-get update && apt-get install -y --no-install-recommends \
        i3lock gir1.2-gtk-4.0 \
    && rm -rf /var/lib/apt/lists/* && chmod 666 /etc/passwd
# For tests/overlay_widgets.py: a screen reader's view, and an everyday font.
RUN apt-get update && apt-get install -y --no-install-recommends \
        at-spi2-core gir1.2-atspi-2.0 fonts-noto-core \
    && rm -rf /var/lib/apt/lists/*
# For tests/overlay_pads.py.
RUN apt-get update && apt-get install -y --no-install-recommends \
        libsdl2-2.0-0 \
    && rm -rf /var/lib/apt/lists/*
# Gamertags can hold emoji and any script. Without these the pictures show a
# box where a desktop shows the character.
RUN apt-get update && apt-get install -y --no-install-recommends \
        fonts-noto-color-emoji fonts-droid-fallback \
    && rm -rf /var/lib/apt/lists/*
# For the runs with a Ferestre runtime's Wine, which starts 32-bit programs with
# the system's loader, and a Sway locker that tells nobody it is there.
RUN dpkg --add-architecture i386 && apt-get update && apt-get install -y --no-install-recommends \
        libc6:i386 libgcc-s1:i386 swaylock \
    && rm -rf /var/lib/apt/lists/*
# Ferestre's window, which the bar's Games has play the next game.
RUN apt-get update && apt-get install -y --no-install-recommends \
        libadwaita-1-dev \
    && rm -rf /var/lib/apt/lists/*
