#!/bin/bash
# push.sh NAME: programs and tests into the machine
port=$([ $1 = arch ] && echo 2222 || echo 2223); X="ssh -q -i /s/vm/key -p $port -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null"
rsync -e "$X" /s/target/release/ferestre-room /s/criu-out/criu player@127.0.0.1:/home/player/bin/
rsync -e "$X" /s/lab/*.exe player@127.0.0.1:/home/player/game/
rsync -e "$X" /s/lab/*.sh /s/lab/*.py player@127.0.0.1:/home/player/
