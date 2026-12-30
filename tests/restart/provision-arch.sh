set -e
echo 'Server=https://archive.archlinux.org/repos/2026/11/01/$repo/os/$arch' > /etc/pacman.d/mirrorlist
sed -i 's/^#*ParallelDownloads.*/ParallelDownloads = 5/' /etc/pacman.conf
pacman -Syu --noconfirm --needed python xorg-server-xvfb xorg-xwd vulkan-swrast vulkan-icd-loader mesa libxcomposite libxcursor libxi libxrandr libxinerama freetype2 fontconfig ttf-dejavu gnutls xdotool imagemagick xz rsync alsa-lib libpulse >/tmp/pac.log 2>&1 || { tail -20 /tmp/pac.log; exit 1; }
loginctl enable-linger player; echo ntsync > /etc/modules-load.d/ntsync.conf; modprobe ntsync || true
pacman -Q glibc mesa llvm-libs linux; ls /dev/ntsync
