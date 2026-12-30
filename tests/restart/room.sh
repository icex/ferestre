# In the virtual machine, as player: . ./room.sh
cd ~; H=$HOME; R=$H/bin/ferestre-room; P=$H/place; S=$H/run/state; mkdir -p run place bin game
GAME=${GAME:-$H/game} PFX=${PFX:-$H/pfx} RT=${RT:-$H/rt}
about(){ python3 - "$@" > run/about.json <<X
import json,time
print(json.dumps({"id":"${ID:-0123456789abcdef}","product-id":"LOCAL-T","name":"Test","prefix":"$PFX","game":"$GAME","runtime":"$RT","suspended-at":int(time.time())}))
X
}
cat > run/with-x.sh <<'X'
#!/bin/bash
# the game's own X server is in the room with it
Xvfb :7 -screen 0 800x600x24 -nolisten tcp -ac -extension MIT-SHM >/dev/null 2>&1 &
sleep 1; export DISPLAY=:7
exec "$@"
X
chmod +x run/with-x.sh
envs(){ echo env -i PATH=/usr/bin:/bin HOME=$H USER=player LANG=C.UTF-8 XDG_RUNTIME_DIR=/run/user/1000 DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent STEAM_COMPAT_DATA_PATH=$PFX STEAM_COMPAT_CLIENT_INSTALL_PATH=$H/steam WINEDEBUG=-all DXVK_LOG_PATH=none $GAMEENV $(cat gameenv 2>/dev/null); }
cmd(){ echo $(cat with 2>/dev/null || echo $H/run/with-x.sh) python3 $RT/proton waitforexitandrun $GAME/$*; }
export GAMEENV; start(){ mkdir -p $PFX steam; rm -f $S; (cd $GAME; exec setsid $(envs) $R start $S -- $(cmd "$@") >$H/run/out.log 2>&1 </dev/null) & disown; }
save(){ about; local s=$(date +%s%N); $R save $S $P $H/bin/criu run/about.json; local r=$?; echo "save: $r in $(( ($(date +%s%N)-s)/1000000 )) ms"; return $r; }
resume(){ about; rm -f $S; (cd $GAME; exec setsid $(envs) $R resume $S $P/${ID:-0123456789abcdef} $H/bin/criu $H/run/about.json -- $(cmd "$@") >>$H/run/out.log 2>&1 </dev/null) & disown; for i in $(seq 300); do [ -s $S ] && return 0; sleep .1; done; echo "no room"; tail -5 run/out.log; return 1; }
end(){ [ -s $S ] && kill -9 $(cut -d" " -f1 $S); rm -f $S; sleep .5; }
lines(){ local f=$1 n=$2 i; for i in $(seq ${3:-120}); do [ "$(cat $f 2>/dev/null | wc -l)" -ge $n ] && return 0; sleep 1; done; echo "$f does not get $n lines"; return 1; }
bad(){ awk '/bad [^0]|tid [^0]/' "$@" | wc -l; }
