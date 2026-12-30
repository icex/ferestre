#!/bin/bash
# In the lab container: later.sh MACHINE [CASE...]    a kept game that cannot come back just then, or must come back
# although something is another. Without Ferestre's window.
n=$1; shift; good=0 all=0; J=LOCAL-JUDGE; L=games/$J/judge.log; T=.config/ferestre/titles/$J.toml
p(){ ./w $n player ". ./player.sh; session; $1"; }; r(){ ./w $n root "$@"; }
is(){ all=$((all+1)); if [ "$2" = 0 ]; then good=$((good+1)); echo "GOOD $1"; else echo "BAD $1"; fi; }
new(){ p "ends; rm -f $L games/$J/challenge.txt run-$J.log; run $J $1; lines $L 5 200"; }
susp(){ p "\$F suspend $J 2>&1 | tail -n 1; \$F suspended | grep -A1 '^$J ' | cut -c1-250; cat $L | wc -l > seen; sync; \$F suspended | grep -q 'still there after a restart'"; }
# Suspended without being kept, or on another desktop than Plasma not at all
says(){ p "\$F suspend $J > s.txt 2>&1; \$F suspended >> s.txt; cut -c1-300 s.txt; grep -q '$1' s.txt"; }
kept(){ new && susp || { echo "BAD it is not kept"; return 1; }; }
restart(){ ONLY=restart ./cycle.sh $n; p desk; sleep 3; }
# Nothing starts, it says why, and it is still there. $1 what it says, $2 how it is started
stays(){ p "rm -f run-$J.log; run $J $2; for i in \$(seq 60); do grep -q 'cannot go on yet' run-$J.log && break; sleep 1; done; grep 'cannot go on yet' run-$J.log | cut -c1-400; sleep 3; \$F suspended; grep -q 'cannot go on yet.*$1' run-$J.log && [ \$(grep -c START $L) = 1 ] && ! pgrep -f '[j]udge.exe 300' >/dev/null && \$F suspended | grep -A1 '^$J  Judge  suspended' | grep -q 'goes on where you were'"; }
goes(){ p "rm -f run-$J.log; run $J $1; lines $L \$((\$(cat seen)+4)) 120 && python3 verify.py $L || { tail -n 5 run-$J.log | cut -c1-400; false; }"; }
anew(){ p "rm -f run-$J.log; run $J; for i in \$(seq 90); do [ \$(grep -c START $L) = 2 ] && break; sleep 1; done; sleep 3; grep 'could not be' run-$J.log | cut -c1-300; grep -q 'could not be.*$1' run-$J.log && [ \$(grep -c START $L) = 2 ]"; }
both(){ stays "$1" "$2"; is "$3: it is kept" $?; }          # TEXT HOW NAME
drive(){ r "mkdir -p /mnt/$1; [ -f /root/$1 ] || { truncate -s 3G /root/$1; mkfs.ext4 -q /root/$1; }; mountpoint -q /mnt/$1 || mount /root/$1 /mnt/$1; chown player /mnt/$1"; }
# Off and on again, with these parts more
again(){ r sync; ./machine.sh stop $n; MORE=$1 ./machine.sh start $n; until [ "$(TO=6 ./w $n root echo ok 2>/dev/null)" = ok ]; do sleep 2; done; p desk; }
U="prefixes/$J/pfx/drive_c/users/steamuser"
for c in ${*:-start creds slow prefix memory linked exfat scaled oldrt killed folder}; do echo "== $c"; case $c in
start) kept; restart; both Steam --steam "started by Steam"; both Gamescope "-EGAMESCOPE_WAYLAND_DISPLAY=gamescope-0" "in Gamescope"
 both 'desktop with Wayland' "-EWAYLAND_DISPLAY=" "without a desktop"; goes; is "it goes on after all that" $?;;
creds) kept; restart; r 'systemctl mask --now systemd-creds.socket 2>&1 | tail -n 1'; both 'for keys does not answer' '' "no service for keys"; r 'systemctl unmask systemd-creds.socket; systemctl start systemd-creds.socket' 2>/dev/null; goes; is "it goes on once there is one" $?;;
slow) kept; restart; p 'mkdir -p slow; printf "#!/bin/sh\nsleep 3\nexec /usr/bin/systemd-creds \"\$@\"\n" > slow/systemd-creds; chmod +x slow/systemd-creds'; goes "-EPATH=/home/player/slow:/usr/bin:/bin"; is "a slow service for keys" $?;;
prefix) drive usb; p "ends; cp $T t.keep; rm -rf /mnt/usb/p; sed -i 's|^prefix = .*|prefix = \"/mnt/usb/p\"|' $T"; kept; restart; both 'drive connected' '' "the prefix's drive is not there"; p '[ -z "$(ls /mnt/usb)" ]'; is "and no new prefix is made" $?
 drive usb; goes; is "it goes on once it is there" $?; p "ends; cp t.keep $T";;
memory) # a resume from memory that has no room: the copy on the disk must stay
 p "ends; sed -i 's|^over-restart.*|&\nfolder = \"/home/player/susp\"|' .config/ferestre/settings.toml; mkdir -p susp; echo /home/player/susp/suspended-over-restart > where; \$F suspend-to disk | head -n 2; sed -i 's/\"300\"/\"900\"/' $T"; kept
 p "free=\$(awk '/MemAvail/{print int(\$2/1024)}' /proc/meminfo); systemd-run --user -q --unit=eat python3 -c \"import time; a=bytearray((\$free-250)<<20); a[::4096]=b'x'*len(a[::4096]); time.sleep(9999)\"; sleep 6; timeout 150 \$F resume $J 2>&1 | tail -n 2; \$F suspended; ls \$K; \$F suspended | grep -q 'still there after a restart' && ls \$K/*/key"; is "without room it stays, on the disk too" $?
 restart; goes; is "it goes on after a restart" $?; p "ends; rm where; sed -i '/^folder/d' .config/ferestre/settings.toml; sed -i 's/\"900\"/\"300\"/' $T";;
linked) p "ends; rm -rf prefixes/$J sync"; new; p "ends; mkdir -p sync; rm -rf '$U/Saved Games'; ln -s /home/player/sync '$U/Saved Games'; echo level3 > sync/a.sav"; kept; restart; p 'mv sync away; mkdir sync'; stays "saved progress.*drive connected"; is "the linked folder's drive is not there: it is kept" $?
 p 'rmdir sync; mv away sync'; goes; is "it goes on once it is there" $?; p "\$F suspended"; kept; restart; p 'echo level9-from-another-computer > sync/a.sav'; anew 'progress is newer'; is "newer progress behind a link" $?; p "ends; rm '$U/Saved Games'";;
exfat) r 'pacman -S --noconfirm --needed exfatprogs >/dev/null 2>&1; mkdir -p /mnt/ex; umount /mnt/ex 2>/dev/null; rm -f /root/ex; truncate -s 1G /root/ex; mkfs.exfat -q /root/ex; mount -o uid=1000,gid=1000 /root/ex /mnt/ex && findmnt -no FSTYPE /mnt/ex'
 p "ends; cp $T t.keep; cp games/$J/judge.exe /mnt/ex/; head -c 20000000 /dev/urandom > /mnt/ex/big.pak; mv games/$J g.keep; ln -s /mnt/ex games/$J; sed -i 's|^dir = .*|dir = \"/mnt/ex\"|' $T"; kept; p "stat -c '%i %n' /mnt/ex/*"; restart; r 'mount -o uid=1000,gid=1000 /root/ex /mnt/ex; ls /mnt/ex /mnt/ex/* >/dev/null'; p "stat -c '%i %n' /mnt/ex/*"; goes; is "a large file on exFAT" $?
 kept; restart; r 'mount -o uid=1000,gid=1000 /root/ex /mnt/ex'; p 'sleep 3; echo x >> /mnt/ex/big.pak'; anew 'game has been changed'; is "and one that was changed" $?; p "ends; rm games/$J; mv g.keep games/$J; cp t.keep $T";;
card) kept; again "-device virtio-gpu-pci"; r 'ls /dev/dri'; goes; is "a second graphics card" $?; p ends; again;;
scaled) r 'pacman -S --noconfirm --needed gamescope >/dev/null 2>&1; pacman -Q gamescope'; new "-EFERESTRE_GAMESCOPE_RESOLUTION=800x600"; p "grep 'Gamescope\|outlast' run-$J.log | cut -c1-200; grep -q 'scaling 800x600 fullscreen through Gamescope' run-$J.log && pgrep gamescope >/dev/null && ! pgrep -x ferestre-room"; is "the player's Gamescope comes first" $?
 says 'Its launch settings show it through Gamescope'; is "and it says that it is not kept" $?; p "\$F resume $J";;
oldrt) p "ends; W=rt/files/lib/wine/x86_64-unix/winewayland.so; cp -a \$W driver.keep; sed -i 's/FERESTRE_AWAY_DIR/FERESTRE_AWAX_DIR/' \$W"; new; p "grep 'outlast\|display' run-$J.log | cut -c1-200; id=\$(pgrep -f '[j]udge.exe 300' | tail -n 1); [ \"\$id\" ] && ! pgrep -x ferestre-room && ! tr '\0' '\n' < /proc/\$id/environ | grep '^FERESTRE_KEPT\|^PROTON_USE_WOW64\|^LD_PRELOAD=.*card'"; is "a runtime that cannot let go: started as always" $?
 says 'Its runtime cannot do that yet'; is "and it says so" $?; p "ends; mv driver.keep rt/files/lib/wine/x86_64-unix/winewayland.so";;
killed) # the helper that brings a game back ends in the middle, as if there were no memory left
 K9='for i in $(seq 3000); do ls $K/*/tries >/dev/null 2>&1 && break; sleep .02; done; sleep ${LATER:-0}; pkill -9 -x ferestre-room; echo "killed: $?"; for i in $(seq 100); do pgrep -x ferestre >/dev/null || break; sleep .2; done'
 kept; restart; p "rm -f run-$J.log; run $J; ""$K9""; tail -n 2 run-$J.log | cut -c1-400; \$F suspended; grep -q 'cannot go on yet' run-$J.log && [ \$(grep -c START $L) = 1 ] && ls \$K/*/key && ! pgrep -f '[j]udge.exe 300\|[f]erestre-room'"; is "the helper is killed: it is kept, and nothing of the try is left" $?
 goes; is "it goes on the next time" $?
 kept; restart; for i in 1 2; do p "rm -f run-$J.log; rm -f \$K/*/tries.seen; n=\$(cat \$K/*/tries 2>/dev/null | wc -c); run $J; for i in \$(seq 3000); do [ \$(cat \$K/*/tries 2>/dev/null | wc -c) != \$n ] && break; sleep .02; done; pkill -9 -x ferestre-room; sleep 8; tail -n 3 run-$J.log | cut -c1-400"; done
 p "for i in \$(seq 90); do [ \$(grep -c START $L) = 2 ] && break; sleep 1; done; sleep 3; ls \$K; [ \$(grep -c START $L) = 2 ] && grep -q 'could not be' run-$J.log && [ -z \"\$(ls \$K | grep -v kept)\" ]"; is "killed twice: the game starts from its last save, and the copy is gone" $?;;
folder) # another program with a view of its own, a folder of the room's name in it, and the prefix of the game
 p "ends; unshare -rm sh -c 'mount -t tmpfs t /tmp; mkdir /tmp/.ferestre-room; exec env WINEPREFIX=/home/player/prefixes/$J/pfx bash -c \"exec -a C:\\\\\\\\judge.exe sleep 60\"' & sleep 2; pgrep -af '[C]:.*judge'; rm -f $L; run $J; lines $L 3 100"; is "a folder of the room's name is no room of ours" $?; p "pkill sleep; ends";;
esac; done; echo "$n: $good of $all good"
