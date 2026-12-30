#!/bin/bash
# In the lab container: machine.sh start NAME | stop NAME | cut NAME     a machine with a screen
cd /s/vm; what=$1 n=$2
[ -f key ] || ssh-keygen -q -t ed25519 -N '' -f key
case $n in kde*) port=2224;; gnome*) port=2225;; esac
case $what in
start)
 if [ ! -f $n.qcow2 ]; then
  qemu-img create -q -f qcow2 -b ${BASE:-/s/img/arch.qcow2} -F qcow2 $n.qcow2 28G
  K=$(cat key.pub); mkdir -p seed-$n; printf "instance-id: $n\nlocal-hostname: $n\n" > seed-$n/meta-data
  cat > seed-$n/user-data <<X
#cloud-config
users:
  - name: player
    uid: 1000
    shell: /bin/bash
    lock_passwd: true
    ssh_authorized_keys: ["$K"]
  - name: root
    ssh_authorized_keys: ["$K"]
disable_root: false
package_update: false
X
  genisoimage -quiet -V cidata -J -r -o $n.iso seed-$n
 fi
 rm -f $n.pid $n.qmp
 nice qemu-system-x86_64 -enable-kvm -cpu host -smp 4 -m ${MEM:-3300} -display none -vga none -device virtio-vga,xres=1280,yres=720 -device virtio-tablet-pci -device virtio-keyboard-pci -audiodev none,id=a -device intel-hda -device hda-duplex,audiodev=a \
  -drive file=$n.qcow2,if=virtio,discard=unmap,detect-zeroes=unmap,cache=${CACHE:-unsafe} -drive file=$n.iso,if=virtio,format=raw,readonly=on -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:$port-:22 -device virtio-rng-pci $MORE -monitor unix:/s/vm/$n.mon,server,nowait -qmp unix:/s/vm/$n.qmp,server,nowait -serial file:/s/vm/$n.serial -pidfile $n.pid -daemonize;;
stop) pid=$(cat $n.pid); /s/lab/desktop/w $n root systemctl poweroff; for i in $(seq 60); do [ -f $n.pid ] || exit 0; sleep 1; done; kill -9 $pid; sleep 2;;
cut) kill -9 $(cat $n.pid); sleep 2;;
shot) p=/dev/shm/$3.ppm; echo "screendump $p" | socat - unix:$n.mon >/dev/null; for i in $(seq 40); do sleep .5; python3 -c "from PIL import Image;Image.open('$p').save('/s/shots/$3.png')" 2>/dev/null && break; done; rm -f $p;;
esac
