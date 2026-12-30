#!/bin/bash
# start.sh WORK: a container for the virtual machines, with the images in WORK/img and these files in WORK/lab
set -e
work=$1 here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$work"/{img,vm,lab}; cp -r "$here"/* "$work/lab/"; cd "$work/img"
image(){ [ -f "$1" ] || { curl -fsSL -o "$1.part" "$3"; echo "$2  $1.part" | sha256sum -c; mv "$1.part" "$1"; }; }
image arch.qcow2 794eb4889b39e1f0ed7d5ae998b2a1ed2137db8cf8c3476cf2962c7437ecb003 \
 https://geo.mirror.pkgbuild.com/images/v20261101.620452/Arch-Linux-x86_64-cloudimg-20261101.620452.qcow2
image ubuntu.img 3deac6366b7ab3a2f0c60e96292362ec707ea245c8a5d3cbdff02f5afaa6f1c0 \
 https://cloud-images.ubuntu.com/releases/26.04/release/ubuntu-26.04-server-cloudimg-amd64.img
docker run -d --name ferestre-restart --device /dev/kvm --cpus 4 --memory 8g -v "$work":/s -w /s/lab debian:13 sleep infinity
docker exec ferestre-restart sh -c 'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends qemu-system-x86 qemu-utils openssh-client genisoimage rsync socat >/dev/null'
