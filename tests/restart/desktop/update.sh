#!/bin/bash
# update.sh MACHINE NAME ID LOG...: every package is updated between suspending a game and resuming it
export BETWEEN='./w $n root "uname -r; pacman -Q glibc mesa llvm-libs systemd | tr \"\n\" \" \"; sed -i s,/2026/11/01/,/2026/12/20/, /etc/pacman.d/mirrorlist; for i in 1 2 3 4 5 6 7 8; do pacman -Syu --noconfirm >/tmp/pac.log 2>&1 && break; done; tail -2 /tmp/pac.log; grep -c ^upgrading /tmp/pac.log"'
export TO=3600; ./cycle.sh $1 $2 $3 1 "${@:4}"; ./w $1 root "uname -r; pacman -Q glibc mesa llvm-libs systemd | tr '\n' ' '"
