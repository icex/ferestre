#!/bin/bash
# In the lab container: end.sh MACHINE [CASE...]    Plasma shuts down, restarts or signs out while a game is suspended in memory
# only, as the disk was full. The window before that is answered as a player would, and then the game must go on, or be gone.
n=$1; shift; good=0 all=0; J=LOCAL-JUDGE; L=games/$J/judge.log
p(){ ./w $n player ". ./player.sh; $1"; }; r(){ ./w $n root "$@"; }
is(){ all=$((all+1)); if [ "$2" = 0 ]; then good=$((good+1)); echo "GOOD $1"; else echo "BAD $1"; fi; }
id(){ TO=8 r cat /proc/sys/kernel/random/boot_id 2>/dev/null; }
full(){ r "rm -f /home/fill; sync; fallocate -l \$(( \$(df -B1 --output=avail /home | tail -1) - ${1:-1500000000} )) /home/fill"; }
empty(){ r 'rm -f /home/fill; sync'; }
# A game that runs, and is suspended while the disk is full
held(){ p "rm -f seen; window; clear_all; rm -f $L games/$J/challenge.txt; u wait 'Judge · Play' 60 >/dev/null; play Judge; lines $L 6"; full
 p "u press 'More actions for Judge' && sleep 1 && u press Suspend; for i in \$(seq 200); do \$F suspended | grep -q '^$J ' && break; sleep .5; done; sleep 2; said $J; cat $L | wc -l > seen; sync; [ -z \"\$(ls \$K | grep -v 'kept\|used')\" ]" || echo "BAD it was kept"; empty; }
ends(){ p "busctl --user call org.kde.Shutdown /Shutdown org.kde.Shutdown $1 >/dev/null 2>&1 &"; }   # logoutAndReboot, logoutAndShutdown, logout
asks(){ p "g wait 'suspended' 40 | cut -c1-200; g names | grep '^button\|^label' | cut -c1-330"; ./machine.sh shot $n $n-end-$1; }
press(){ p "g press '$1'"; }
again(){ local i now; for i in $(seq ${1:-300}); do now=$(id); [ -n "$now" ] && [ "$now" != "$old" ] && { p desk; return 0; }; sleep 2; done; echo "no restart"; return 1; }
off(){ local i; for i in $(seq 400); do [ -f /s/vm/$n.pid ] || { ./machine.sh start $n; again; return; }; sleep 1; done; echo "it is still on"; return 1; }
out(){ local i; for i in $(seq 90); do p '! pgrep -x plasmashell >/dev/null && ! pgrep -x kwin_wayland >/dev/null' && { sleep 4; r systemctl restart sddm; sleep 5; p desk; return; }; sleep 1; done; echo "it is still signed in"; return 1; }
on(){ p "window; u wait Suspended 30 >/dev/null; said $J; resume Judge; lines $L \$((\$(cat seen)+4)) 120 && python3 verify.py $L && [ \$(grep -c START $L) = 1 ]"; is "$1" $?; }
still(){ p "\$F suspended | grep -q '^$J ' && ! g names 2>/dev/null | grep -q button"; is "$1" $?; }
for c in ${*:-restart shutdown signout cancel close nobody fails refused slow kept off}; do echo "== $c"; old=$(id); case $c in
restart) held; ends logoutAndReboot; asks $c; press 'Save to disk and continue'; ./machine.sh shot $n $n-end-saving; again && on "saved, and it goes on after a restart";;
shutdown) held; ends logoutAndShutdown; asks $c; press 'Save to disk and continue'; off && on "saved, and it goes on after a shutdown";;
signout) held; ends logout; asks $c; press 'Save to disk and continue'; out; [ "$(id)" = "$old" ]; is "the computer stays on" $?; on "saved, and it goes on after a sign-out";;
cancel) held; ends logoutAndReboot; asks $c; press Cancel; sleep 8; [ "$(id)" = "$old" ]; is "Cancel: nothing restarts" $?; still "it is as it was"; on "and goes on";;
close) held; ends logoutAndReboot; asks $c; press 'Close game and continue'; again; p "window; u wait 'Judge · Play' 60; ls \$K; \$F suspended; ! \$F suspended | grep -q '^$J ' && [ -z \"\$(ls \$K | grep -v kept)\" ]"; is "closed: nothing of it is left" $?;;
nobody) held; ends logoutAndReboot; asks $c; again 400 && on "without an answer it is saved and goes on";;
fails) held; ends logoutAndReboot; asks $c; full; press 'Save to disk and continue'; p "g wait 'could not be saved' 90 | cut -c1-600; g names button"; ./machine.sh shot $n $n-end-failed; sleep 20; [ "$(id)" = "$old" ]; is "the disk is full: the computer waits" $?
 p "\$F suspended | grep -q '^$J '"; is "and the game is still there" $?; empty; press 'Try again and continue'; again && on "the second try works";;
refused) # After a save that failed Cancel cancels too, and the next shutdown asks anew
 held; ends logoutAndReboot; asks $c; full; press 'Save to disk and continue'; p "g wait 'could not be saved' 90 | cut -c1-200"; press Cancel; sleep 12; [ "$(id)" = "$old" ]; is "Cancel after a save that failed: nothing restarts" $?; still "the game is as it was"
 empty; ends logoutAndReboot; asks $c; press 'Save to disk and continue'; again && on "the next time it is saved";;
slow) # Longer than Plasma waits for a program that asks nothing, with a restart from a terminal in the middle
 held; ends logoutAndReboot; asks $c; echo 'block_set_io_throttle virtio0 0 0 1500000 0 0 0' | socat - unix:/s/vm/$n.mon >/dev/null; press 'Save to disk and continue'; s=$(date +%s); sleep 60; p "g names label | cut -c1-200; systemctl reboot 2>&1 | cut -c1-300"; ./machine.sh shot $n $n-end-slow
 sleep 90; [ "$(id)" = "$old" ]; is "it waits for a slow save, $(( $(date +%s)-s )) s" $?; echo 'block_set_io_throttle virtio0 0 0 0 0 0 0' | socat - unix:/s/vm/$n.mon >/dev/null; again && on "and it goes on after that";;
kept) p "window; clear_all; rm -f $L games/$J/challenge.txt; u wait 'Judge · Play' 60 >/dev/null; play Judge; lines $L 6; suspend Judge $J; cat $L | wc -l > seen; sync"; ends logoutAndReboot; again 60; is "a game that is on the disk is no reason to ask" $?; on "and goes on";;
off) p "window; clear_all; systemctl --user stop 'ferestre-window*'; pkill -x ferestre-gui; sed -i 's/^over-restart.*/over-restart = false/' .config/ferestre/settings.toml"; held; ends logoutAndReboot; asks $c
 p "g names | grep -q 'turn on Settings' && ! g names button | grep -q Save"; is "with the setting off it says how, and offers nothing" $?; press Cancel; sleep 5; still "Cancel cancels"
 p "\$F end --without-saving $J; systemctl --user stop 'ferestre-window*'; pkill -x ferestre-gui; sed -i 's/^over-restart.*/over-restart = true/' .config/ferestre/settings.toml";;
esac; done; echo "$n: $good of $all good"
