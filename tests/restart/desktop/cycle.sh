#!/bin/bash
# In the lab container: cycle.sh MACHINE NAME ID COUNT LOG...    suspend from the window, restart, resume from the window
n=$1 name=$2 id=$3 count=$4; shift 4; logs=$*; good=0; first=${logs%% *}
p(){ ./w $n player ". ./player.sh; $1"; }
boot(){ ./w $n root cat /proc/sys/kernel/random/boot_id 2>/dev/null; }
restart(){ local old= new k; until [ -n "$old" ]; do old=$(TO=20 boot); done; case $1 in cut) ./machine.sh cut $n; ./machine.sh start $n;; *) TO=15 ./w $n root systemctl reboot;; esac
 for k in $(seq 120); do sleep 2; new=$(TO=6 boot); [ -n "$new" ] && [ "$new" != "$old" ] && return 0; done; echo "no restart"; return 1; }
[ "$ONLY" = restart ] && { restart $HOW; exit; }
for i in $(seq $count); do
  [ "$SKIP" = 1 ] || p "suspend $name $id" || { echo "!! $i: not kept"; break; }; SKIP=
  p "cat $first | wc -l > seen; md5sum $logs > sums; sync seen sums"
  [ -n "$BETWEEN" ] && { eval "$BETWEEN"; }
  restart $HOW || break
  p "md5sum -c --quiet sums && window && u wait 'Suspended' 30 && said $id && resume $name && lines $first \$(( \$(cat seen) + ${GROW:-4} )) 120 && python3 verify.py $logs && $([ -n "$AFTER" ] && echo "$AFTER" || echo true); ls \$K" > out-$n.txt 2>&1; r=$?; cat out-$n.txt
  grep -q RIGHT out-$n.txt && ! grep -q "WRONG\|NOT\|does not get" out-$n.txt || { echo "!! $n $name $i failed"; p "tail -20 .local/state/ferestre/launches/$id.stderr; tail -5 gui.log"; break; }
  good=$((good+1)); echo "== $n $name restart $i right, up for $(./w $n player cut -d. -f1 /proc/uptime) s"
done; echo "$n $name: $good of $count right"
