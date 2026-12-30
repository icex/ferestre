# as root in the machine: provision.sh kde|gnome    a desktop whose player is signed in at the start
set -e
echo 'Server=https://archive.archlinux.org/repos/2026/11/01/$repo/os/$arch' > /etc/pacman.d/mirrorlist
sed -i 's/^#*ParallelDownloads.*/ParallelDownloads = 5/' /etc/pacman.conf
sed -i 's|^#*DisableDownloadTimeout.*||; s|^ParallelDownloads.*|&\nDisableDownloadTimeout|' /etc/pacman.conf
P="python python-gobject at-spi2-core gtk4 libadwaita vulkan-swrast vulkan-icd-loader mesa libxcomposite libxcursor libxi libxrandr libxinerama freetype2 fontconfig ttf-dejavu gnutls imagemagick xz rsync alsa-lib libpulse libnotify pipewire pipewire-pulse wireplumber xorg-xwayland xorg-xrandr gst-plugins-base gst-plugins-good webkitgtk-6.0 gtk4-layer-shell"
case $1 in kde) P="$P plasma-desktop plasma-workspace kwin sddm breeze kscreen plasma-pa";; gnome) P="$P gnome-shell gnome-session gdm gnome-control-center mutter nautilus";; esac
for i in 1 2 3 4 5 6; do pacman -Syu --noconfirm --needed $P >/tmp/pac.log 2>&1 && ok=1 && break; tail -3 /tmp/pac.log; done; [ "$ok" = 1 ]
printf 'ntsync\nvgem\n' > /etc/modules-load.d/test.conf
case $1 in
kde) printf '[Daemon]\nAutolock=false\nLockOnResume=false\n' > /etc/xdg/kscreenlockerrc; mkdir -p /etc/sddm.conf.d; printf '[Autologin]\nUser=player\nSession=plasma\n' > /etc/sddm.conf.d/a.conf; systemctl enable sddm;;
gnome) mkdir -p /etc/dconf/db/local.d /etc/dconf/profile; printf "user-db:user\nsystem-db:local\n" > /etc/dconf/profile/user; printf "[org/gnome/desktop/session]\nidle-delay=uint32 0\n" > /etc/dconf/db/local.d/00-test; dconf update; printf '[daemon]\nAutomaticLoginEnable=True\nAutomaticLogin=player\n' > /etc/gdm/custom.conf; systemctl enable gdm;;
esac
systemctl set-default graphical.target
pacman -Q glibc mesa llvm-libs linux systemd; pacman -Q kwin mutter 2>/dev/null || true
