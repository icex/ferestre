#!/bin/bash
# In the lab container: vm.sh start NAME BASE | stop NAME | cut NAME (power cut)
cd /s/vm; what=$1 n=$2 base=$3
[ -f key ] || ssh-keygen -q -t ed25519 -N '' -f key
port=$([ $n = arch ] && echo 2222 || echo 2223)
case $what in
start)
 if [ ! -f $n.qcow2 ]; then
  qemu-img create -q -f qcow2 -b /s/img/$base -F qcow2 $n.qcow2 24G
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
 rm -f $n.pid
 nice qemu-system-x86_64 -enable-kvm -cpu host -smp 4 -m ${MEM:-5500} -display none -drive file=$n.qcow2,if=virtio,discard=unmap,detect-zeroes=unmap,cache=none -drive file=$n.iso,if=virtio,format=raw,readonly=on -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:$port-:22 -device virtio-rng-pci -monitor unix:/s/vm/$n.mon,server,nowait -serial file:/s/vm/$n.serial -pidfile $n.pid -daemonize;;
stop) pid=$(cat $n.pid); echo system_powerdown | socat - unix:$n.mon >/dev/null; for i in $(seq 60); do [ -d /proc/$pid ] || exit 0; sleep 1; done; kill -9 $pid;;
cut) kill -9 $(cat $n.pid); sleep 1;;
esac
