#!/bin/bash
# In the lab container: refuse.sh MACHINE [CASE...]    what is wrong with a save after a restart, as a player meets it
n=$1; shift; good=0 all=0; L=games/LOCAL-JUDGE/judge.log
p(){ ./w $n player ". ./player.sh; $1"; }
kept(){ p "rm -f $L games/LOCAL-JUDGE/{challenge.txt,mod.txt}; window; clear_all; u wait 'Judge · Play' 60 >/dev/null; play Judge; lines $L 5; suspend Judge LOCAL-JUDGE" | grep "still there\|NOT\|lost"; ONLY=restart ./cycle.sh $n; p "window; u wait Suspended 30 >/dev/null; said LOCAL-JUDGE"; }
is(){ all=$((all+1)); if [ "$2" = 0 ]; then good=$((good+1)); echo "GOOD $1"; else echo "BAD $1"; fi; }
# It is started again by itself, once, says why, and nothing of the save is left.
anew(){ p "resume Judge; for i in \$(seq 90); do [ \$(grep -c START $L) = 2 ] && break; sleep 1; done"; ./machine.sh shot $n $n-$3; p "sleep 6; tail -4 .local/state/ferestre/launches/LOCAL-JUDGE.stderr | grep 'could not be'; ls \$K; \$F suspended; [ \$(grep -c START $L) = 2 ] && [ \$(pgrep -fc '[j]udge.exe 300') -ge 1 ] && ! \$F suspended | grep -q LOCAL-JUDGE && grep -q '$1' .local/state/ferestre/launches/LOCAL-JUDGE.stderr && [ -z \"\$(ls \$K | grep -v kept)\" ]"; is "$2" $?; }
# It is kept, nothing is started, and it says why.
stays(){ p "resume Judge; u wait 'cannot go on yet' 30 | cut -c1-600"; ./machine.sh shot $n $n-$4; p " \$F suspended; $2 ! pgrep -f '[j]udge.exe 300' >/dev/null && [ \$(grep -c START $L) = 1 ] && \$F suspended | grep -q LOCAL-JUDGE && grep 'cannot go on yet.*$1' .local/state/ferestre/launches/LOCAL-JUDGE.stderr"; is "$3" $?; }
goes(){ p "u names button | grep '· Close\|| OK' ; c=\$(cat $L | wc -l); resume Judge; lines $L \$((c+4)) 120 && python3 verify.py $L"; is "$1" $?; }
for c in ${*:-damaged newer updated memory drive}; do echo "== $c"; case $c in
damaged) kept; p "f=\$(ls \$K/*/game); python3 -c \"f=open('\$f','r+b');f.seek(90000000);b=f.read(1);f.seek(-1,1);f.write(bytes([b[0]^1]))\""; anew 'damaged' "a damaged save" damaged;;
newer) kept; p "echo >> prefixes/LOCAL-JUDGE/pfx/user.reg"; anew 'newer' "newer progress" newer;;
updated) kept; p "echo x > games/LOCAL-JUDGE/mod.txt"; anew 'game was\|been changed\|updated' "the game was changed" updated;;
memory) kept; p "free=\$(awk '/MemAvail/{print int(\$2/1024)}' /proc/meminfo); systemd-run --user -q --unit=eat python3 -c \"import time; a=bytearray((\$free-330)<<20); a[::4096]=b'x'*len(a[::4096]); time.sleep(9999)\"; sleep 4; free -m | sed -n 2p"; stays 'of memory to go on' '' "too little memory: it is kept" memory; p "systemctl --user stop eat; sleep 2"; goes "it goes on once there is memory";;
drive) ./w $n root 'mkdir -p /mnt/games; [ -f /root/drive ] || { truncate -s 5G /root/drive; mkfs.ext4 -q /root/drive; }; mountpoint -q /mnt/games || mount /root/drive /mnt/games; chown player /mnt/games'
 p "[ -f where ] || { sed -i 's|^over-restart.*|&\nfolder = \"/mnt/games\"|' .config/ferestre/settings.toml; echo /mnt/games/suspended-over-restart > where; }; cat .config/ferestre/settings.toml; \$F end --without-saving LOCAL-JUDGE; systemctl --user stop 'ferestre-window*'; pkill -x ferestre-gui"
 kept; p 'ls $K'; stays 'drive connected' '' "its drive is not there: it is kept" drive; ./w $n root 'mount /root/drive /mnt/games'; goes "it goes on once the drive is there"
 p "clear_all; rm where; sed -i '/^folder/d' .config/ferestre/settings.toml; systemctl --user stop 'ferestre-window*'; pkill -x ferestre-gui";;
esac; done; echo "$n: $good of $all good"
