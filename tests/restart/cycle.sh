#!/bin/bash
# In the lab container: cycle.sh NAME PROGRAM LOG COUNT reboot|cut
n=$1 prog=$2 log=$3 count=$4 how=$5; good=0
v(){ ./v $n player "$@"; }
[ -n "$GOON" ] || v ". ./room.sh; export GAMEENV='$GAMEENV'; end; bin/ferestre-room clean place; rm -rf place/0* game/*.log game/challenge.txt run/seen; start $prog; lines $log 6 180"
for i in $(seq $count); do
  v ". ./room.sh; sleep $((RANDOM%3)); save 2>run/save.err || { cat run/save.err; exit 1; }; cat $log | wc -l > run/seen; ls place" || { echo "$i: save failed"; break; }
  [ -n "$BETWEEN" ] && eval "$BETWEEN"
  if [ $how = cut ]; then ./vm.sh cut $n; ./vm.sh start $n; else old=$(./v $n root cat /proc/sys/kernel/random/boot_id); TO=10 ./v $n root systemctl reboot; for k in $(seq 40); do sleep 2; new=$(TO=5 ./v $n root cat /proc/sys/kernel/random/boot_id 2>/dev/null); [ -n "$new" ] && [ "$new" != "$old" ] && break; done; fi
  ./up.sh $n || break; sleep 2
  v ". ./room.sh; export GAMEENV='$GAMEENV'; s=\$(date +%s%N); resume $prog; echo resumed after \$(( (\$(date +%s%N)-s)/1000000 )) ms; n=\$(cat run/seen); lines $log \$((n+4)) 60 || { tail -5 run/out.log; exit 1; }; python3 verify.py $log" || { echo "$i: resume failed"; break; }
  good=$((good+1)); echo "== $n $prog $how $i good, uptime $(./v $n player cut -d. -f1 /proc/uptime) s"
done; echo "$good of $count good"
