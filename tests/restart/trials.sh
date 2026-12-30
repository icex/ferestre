#!/bin/bash
# trials.sh NAME WHAT...
. ./lib.sh $1; shift; P=check64.exe L=game/check.log
for what in "$@"; do echo "#### $what"; case $what in
cuts) # the power goes while it is written
 for i in $(seq ${CUTS:-6}); do
  fresh $P $L || continue
  v ". ./room.sh; about; setsid $([ $i = 1 ] && echo env) bin/ferestre-room save run/state place bin/criu run/about.json >run/save.out 2>&1 </dev/null & sleep 0.1"
  ms=$((RANDOM % ${WITHIN:-25000})); sleep $(printf %d.%03d $((ms/1000)) $((ms%1000)))
  st=$(TO=5 ./v $n player 'ls place | tr "\n" " "; du -sm place | cut -f1'); cut
  there=$(v "ls place | tr '\n' ' '; bin/ferestre-room clean place; ls place | tr '\n' ' '")
  echo "cut after $ms ms: before [$st] after it, and cleaned [$there]"
  if v "[ -e place/$ID ]"; then v "cat game/check.log | wc -l > run/seen"; back $P $L && good "cut during the save $i good: a whole save" || echo "!! $i WRONG"; else good "cut during the save $i good: none"; fi
 done;;
cutting) # the same, just as the memory is written: the machine itself pulls its plug
 fresh $P $L; savegame $L; for i in $(seq ${CUTS:-8}); do
  fresh $P $L || continue
  ms=$((RANDOM % ${WITHIN:-7000})); old=$(r cat /proc/sys/kernel/random/boot_id)
  r "cat > /root/cut.sh; setsid bash /root/cut.sh $ms >/dev/null 2>&1 </dev/null &" <<'X'
rm -rf /home/player/place/0*; sync
while ! ls -d /home/player/place/*.part; do sleep .02; done; sleep $(printf %d.%03d $(($1/1000)) $(($1%1000)))
echo b > /proc/sysrq-trigger
X
  TO=180 v ". ./room.sh; about; $(echo bin/ferestre-room) save run/state place bin/criu run/about.json 2>&1; ls -la place place/0*; sleep 30"
  for k in $(seq 60); do sleep 1; new=$(TO=5 r cat /proc/sys/kernel/random/boot_id 2>/dev/null); [ -n "$new" ] && [ "$new" != "$old" ] && break; done; ./up.sh $n; sleep 2; [ "$new" != "$old" ] || { echo "!! $i was not cut"; r 'pkill -f cut.sh'; continue; }
  echo "cut $ms ms into the writing: there is [$(v "du -sm place/*/ | tr '\n' ' '")], cleaned [$(v "bin/ferestre-room clean place; ls place | tr '\n' ' '")]"
  if v "[ -e place/$ID ]"; then v "cat game/check.log | wc -l > run/seen"; back $P $L && good "cut in the writing $i good: a whole save" || echo "!! $i WRONG"; else good "cut in the writing $i good: none"; fi
 done;;
update) # everything of the system is updated in between, and the runtime goes
 fresh $P $L; savegame $L; r 'pacman -Q glibc linux mesa systemd llvm-libs | tr "\n" " "; echo; sed -i "s#repos/2026/../..#repos/${TO_DAY:-2026/12/20}#" /etc/pacman.d/mirrorlist; pacman -Syu --noconfirm >/tmp/up.log 2>&1; tail -1 /tmp/up.log; pacman -Q glibc linux mesa systemd llvm-libs | tr "\n" " "; echo; echo ntsync > /etc/modules-load.d/ntsync.conf'
 v 'mv rt rt.was; cp -a --reflink=auto rt.was rt; chmod u+w rt/files/lib/wine/x86_64-unix/ntdll.so; printf X >> rt/files/lib/wine/x86_64-unix/ntdll.so; rm rt/files/lib/wine/x86_64-windows/kernelbase.dll; echo new > rt/version'
 reboot; r uname -r; back $P $L && good "after a full update good"; savegame $L && reboot && back $P $L && good "a second time after the update good"; v '. ./room.sh; end; rm -rf rt; mv rt.was rt; strings -n 4 /proc/version >/dev/null; true';;
wrong) # each of these must be refused
 fresh $P $L; savegame $L || { echo "!! nothing was kept"; continue; }; v 'rm -rf run/keep run/pfx.keep; cp -a --reflink=auto place run/keep; cp -a game/check.log run/check.log.keep; cp -a --reflink=auto pfx run/pfx.keep'
 again(){ v ". ./room.sh; end; rm -rf place pfx; cp -a --reflink=auto run/keep place; cp -a --reflink=auto run/pfx.keep pfx; cp -a run/check.log.keep game/check.log; rm -f game/new.pak"; }
 try(){ # WHAT COMMAND REASON
  again; v "$2"; echo "-- $1"; said=$(refused $P); echo "$said"; case "$said" in *WRONG*) ;; *"$3"*) good "$1: refused good";; *) echo "!! not because: $3";; esac; }
 try "one byte of the memory" "python3 -c \"f=open('place/$ID/game','r+b');f.seek(100000000);b=f.read(1);f.seek(-1,1);f.write(bytes([b[0]^1]))\"" "damaged"
 try "the end is missing" "truncate -s -5000000 place/$ID/game" "damaged"
 try "the record" "sed -i 's/\"name\": \"Test\"/\"name\": \"Best\"/' place/$ID/record.json" "another one's"
 try "another key" "head -c 400 /dev/urandom > place/$ID/key" "key of the kept game"
 try "a new file of the game" "echo x > game/new.pak" "game has been changed"
 try "newer progress" "echo x > pfx/pfx/drive_c/users/steamuser/save.dat" "progress is newer"
 try "the registry" "echo >> pfx/pfx/user.reg" "progress is newer"
 try "another processor" "sed -i 's/\"processor\": \"/\"processor\": \"X/' place/$ID/record.json" "another processor"
 try "another format" "sed -i 's/\"format\": 1/\"format\": 2/' place/$ID/record.json" "Another version"
 try "a damaged copy of an old file" "f=\$(ls -S place/kept | sed -n 3p); chmod u+w place/kept/\$f; printf X | dd of=place/kept/\$f conv=notrunc 2>/dev/null; mv rt rt.was; cp -a --reflink=auto rt.was rt; find rt -type f -size +1M -exec sh -c 'printf X >> \"\$1\"' _ {} \\;" "is damaged"; v 'rm -rf rt; mv rt.was rt'
 again; reboot; back $P $L && good "and as it was it goes on good";;
moved) # the game and its prefix are elsewhere now
 fresh $P $L; savegame $L; reboot
 v "mkdir -p other; mv game other/game2; mv pfx other/pfx2; export GAME=\$HOME/other/game2 PFX=\$HOME/other/pfx2; . ./room.sh; resume $P; lines \$GAME/check.log \$((\$(cat run/seen)+4)) 60; python3 verify.py \$GAME/check.log; end; mkdir -p game; rmdir game; mv other/game2 game; mv other/pfx2 pfx" && good "moved good";;
image) # a program that ran from an AppImage, mounted below /tmp, which is gone
 r 'mkdir -p /tmp/.mount_FereAB; mount -t tmpfs t /tmp/.mount_FereAB; cp /usr/bin/bash /tmp/.mount_FereAB/sh2; mkdir /tmp/.mount_FereAB/lib; cp /usr/lib/libreadline.so.8 /tmp/.mount_FereAB/lib/; chmod -R a+rX /tmp/.mount_FereAB'
 v 'printf "#!/bin/bash\n/home/player/run/with-x.sh \"\$@\"; true\n" > inner.sh; printf "#!/bin/bash\nLD_LIBRARY_PATH=/tmp/.mount_FereAB/lib exec /tmp/.mount_FereAB/sh2 /home/player/inner.sh \"\$@\"\n" > image.sh; chmod +x image.sh inner.sh; echo /home/player/image.sh > with; cat image.sh inner.sh; echo APPDIR=/tmp/.mount_FereAB > gameenv'
 fresh $P $L; v 'ps -ef | grep "[.]mount_FereAB"'; savegame $L; reboot; v 'ls -d /tmp/.mount* 2>&1 | head -2'; back $P $L && good "from an AppImage that is gone good"; savegame $L && reboot && back $P $L && good "and again good"; v 'rm -f with gameenv';;
ferestre) # the whole of it, by Ferestre's own commands
 L=egame/check.log
 r 'pacman -S --noconfirm --needed kwin xorg-xwayland libnotify >/tmp/kwin.log 2>&1 || apt-get install -y -q kwin-wayland xwayland libnotify-bin >/tmp/kwin.log 2>&1; tail -1 /tmp/kwin.log; echo vgem > /etc/modules-load.d/vgem.conf; modprobe vgem'; ./push.sh $n; ./push-app.sh $n
 E='. ./room.sh; . ./ferestre.sh' K='~/.local/state/ferestre/suspended-over-restart'; more(){ v "$E; n=\$(cat $L | wc -l); lines $L \$((n+3)) ${1:-120} && python3 verify.py $L && for i in \$(seq 60); do tail -1 egame/window.log | grep -q here && break; sleep 1; done; tail -1 egame/window.log; tail -1 egame/window.log | grep -q here && ! grep 'bad 1' egame/window.log"; }
 v "$E; pkill ferestre; pkill -9 ferestre-room; sleep 1; rm -rf epfx egame ~/.local/state/ferestre run/e.log; mkdir -p egame; systemctl --user stop kwin9; conf; desk; bin/ferestre-room check && echo room ok; play; lines $L 6 240 || tail -20 run/e.log"
 v "$E; \$F suspend \$T; echo \"suspend: \$?\"; \$F suspended; a=\$(cat $L | wc -l); sleep 4; [ \$a = \$(cat $L | wc -l) ] && echo stands still; ls ~/.local/state/ferestre/suspended-over-restart"
 v "$E; \$F resume \$T; echo \"resume: \$?\"; ls ~/.local/state/ferestre/suspended-over-restart"; more && good "from memory good"
 for i in 1 2; do
  v "$E; \$F suspend \$T; echo \"suspend: \$?\"; md5sum epfx/pfx/*.reg $L > run/sums"; reboot
  v "$E; md5sum -c run/sums; \$F suspended; desk; play"; more && good "ferestre over restart $i good" || v "tail -30 run/e.log; journalctl --user -b | tail -20"
 done
 anew(){ v "$E; desk; play; sleep 5; lines $L \$((\$(cat $L | wc -l)+6)) 240; tail -1 $L | cut -c1-60; [ \$(tail -1 $L | cut -d' ' -f1) -lt 60 ] && grep -aq '$1' run/e.log && \$F suspended" && good "$2"; }
 v "$E; \$F suspend \$T >/dev/null 2>&1; echo \"suspend: \$?\""; reboot; v "$E; desk; echo >> epfx/pfx/user.reg; : > run/e.log"
 anew 'saved progress is newer' "newer progress: started anew good"; v "$E; ls $K; desk; \$F suspend \$T 2>&1 | tail -4; ls $K"; reboot
 v "$E; desk; : > run/e.log; f=\$(ls -td $K/*/ | grep -v 'kept\|used' | head -1); python3 -c \"f=open('\${f}game','r+b');f.seek(90000000);b=f.read(1);f.seek(-1,1);f.write(bytes([b[0]^1]))\""
 anew 'is damaged' "a damaged save: started anew good"; v "$E; for i in 1 2; do \$F end --without-saving \$T; done; bin/ferestre-room clean $K; ls -R $K | head; du -sm $K"
 v "$E; systemctl --user stop kwin9; sleep 3; ps -ef | grep -c '[c]heck64'";;
esac; done
