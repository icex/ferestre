set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -q >/tmp/apt.log; apt-get install -y -q python3 xvfb x11-utils mesa-vulkan-drivers libgl1-mesa-dri libvulkan1 libxcomposite1 libxcursor1 libxi6 libxrandr2 libxinerama1 libfreetype6 fontconfig fonts-dejavu-core libgnutls30t64 xdotool xz-utils rsync libasound2t64 libpulse0 >>/tmp/apt.log 2>&1 || { tail -20 /tmp/apt.log; exit 1; }
loginctl enable-linger player; echo ntsync > /etc/modules-load.d/ntsync.conf; modprobe ntsync || true
cat > /etc/apparmor.d/ferestre-room <<X
abi <abi/4.0>,
include <tunables/global>
profile ferestre-room /home/player/{bin,app/usr/bin}/ferestre-room flags=(unconfined) {
  userns,
}
X
uname -r; . /etc/os-release; echo $PRETTY_NAME; dpkg-query -W -f '${Package} ${Version}\n' libc6 systemd mesa-vulkan-drivers; ls /dev/ntsync; sysctl kernel.apparmor_restrict_unprivileged_userns
