#!/bin/bash
# In the lab container: push.sh NAME [app]    Ferestre as it is installed, the runtime, the programs and the scripts
n=$1; case $n in kde*) port=2224;; gnome*) port=2225;; esac
X="ssh -q -i /s/vm/key -p $port -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null"; to=player@127.0.0.1:/home/player
A=/s/app-$n; rm -rf $A; mkdir -p $A/usr/bin $A/usr/lib/ferestre
cp /s/target/release/{ferestre,ferestre-room,ferestre-gui,ferestre-overlay} $A/usr/bin/; cp -r /s/src/{scripts,titles,sources.lock.json} $A/usr/lib/ferestre/; cp -r /s/criu-out $A/usr/lib/ferestre/criu; echo 0.2.0 > $A/usr/lib/ferestre/VERSION
rsync -rlpt --delete -e "$X" $A/ $to/app/
rsync -rlpt -e "$X" /s/lab/desktop/{ui.py,setup.sh,player.sh,verify.py} $to/; [ "$2" = app ] && exit
rsync -rlpt -e "$X" /s/lab/desktop/*.exe $to/exe/; rsync -rlpt --delete -e "$X" /s/rt/ $to/rt/
$X player@127.0.0.1 'bash setup.sh setup'
