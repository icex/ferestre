# Where a preview's programs are built: Ubuntu 24.04, as on the runners of
# release.yml, so that a preview needs no newer glibc or GTK than a release.
FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
# What release.yml installs for its jobs.
RUN apt-get update && apt-get install -y --no-install-recommends \
        libgtk-4-dev libadwaita-1-dev \
        libgtk-3-dev libwebkit2gtk-4.1-dev protobuf-compiler \
        gcc-multilib libvulkan-dev \
        meson ninja-build wayland-protocols libwayland-dev \
    && rm -rf /var/lib/apt/lists/*
# What the runners have from the start.
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential cmake pkg-config libssl-dev \
        ca-certificates curl git file python3 xz-utils zstd rustup \
    && rm -rf /var/lib/apt/lists/*
# Ubuntu's own Rust is too old.
ENV RUSTUP_HOME=/opt/rustup
RUN rustup toolchain install stable --profile minimal --no-self-update \
    && rustup default stable && chmod -R a+rX /opt/rustup
