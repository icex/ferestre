#!/bin/bash
# push-app.sh NAME: Ferestre itself into the machine, laid out as when it is installed
port=$([ $1 = arch ] && echo 2222 || echo 2223); X="ssh -q -i /s/vm/key -p $port -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null"
A=/s/app; rm -rf $A; mkdir -p $A/usr/bin $A/usr/lib/ferestre
cp /s/target/release/{ferestre,ferestre-room} $A/usr/bin/; cp -r /s/src/scripts /s/src/titles /s/src/sources.lock.json $A/usr/lib/ferestre/; cp -r /s/criu-out $A/usr/lib/ferestre/criu; echo 0.2.0 > $A/usr/lib/ferestre/VERSION
rsync -a --delete -e "$X" $A/ player@127.0.0.1:/home/player/app/
