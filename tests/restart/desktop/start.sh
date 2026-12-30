#!/bin/bash
# In the lab container: start.sh NAME [RUNTIME.tar.xz]    a new machine with a desktop, Ferestre and the programs; NAME begins with kde or gnome
set -e; cd /s/lab/desktop; n=$1; d=gnome; [[ $n != kde* ]] || d=kde; ls *.exe >/dev/null 2>&1 || ./build.sh
[ -d /s/rt ] || { mkdir /s/rt; tar -xJf $2 --strip-components=1 -C /s/rt; }
./machine.sh start $n; up(){ until [ "$(TO=6 ./w $n root echo ok 2>/dev/null)" = ok ]; do sleep 2; done; }; up
./w $n root cloud-init status --wait >/dev/null || true
scp -q -i /s/vm/key -P $([[ $n = kde* ]] && echo 2224 || echo 2225) -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null provision.sh root@127.0.0.1:
TO=7200 ./w $n root bash provision.sh $d; ./w $n root loginctl enable-linger player
./push.sh $n; ./machine.sh stop $n; ./machine.sh start $n; up
./w $n player '. ./player.sh; window; u press Settings; sleep 2; u press "Suspend games"; sleep 2; u press "Keep suspended games after a restart (experimental)"; sleep 5; u press OK; u press "Back to Home"; cat .config/ferestre/settings.toml'
