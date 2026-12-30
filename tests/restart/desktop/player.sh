# In the machine, as player: . ./player.sh
cd ~; export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus
F=~/app/usr/bin/ferestre; K=~/.local/state/ferestre/suspended-over-restart; [ -f where ] && K=$(cat where)
u(){ bash setup.sh ui "$@"; }
g(){ UI_OF=ferestre-guard u "$@"; }                             # the window before a shutdown
said(){ $F suspended | sed -n "/^$1 /,/^LOCAL/p" | cut -c1-260 | grep -v "^LOCAL" ; $F suspended | grep "^$1 " | cut -c1-200; }
lines(){ local i; for i in $(seq ${3:-150}); do [ "$(cat $1 2>/dev/null | wc -l)" -ge $2 ] && return 0; sleep 1; done; echo "$1 does not get $2 lines"; return 1; }
desk(){ local i; for i in $(seq 120); do systemctl --user show-environment | grep -q '^WAYLAND_DISPLAY=' && [ -S /run/user/1000/pulse/native ] && return 0; sleep 1; done; echo "no desktop"; return 1; }
window(){ desk; pgrep -x ferestre-gui >/dev/null || { sleep 5; u start; }; }
play(){ u press "$1 · Play"; }                                  # NAME
suspend(){ # NAME ID    from the window, and wait until it is on the disk
 local s=$(date +%s) i; u press "More actions for $1" && sleep 1 && u press Suspend || return 1
 for i in $(seq 400); do $F suspended | grep -q "^$2 " && break; sleep .5; done; echo "suspended after $(( $(date +%s)-s )) s"; said $2
 $F suspended | grep -A1 "^$2 " | grep -q "still there after a restart" || { ls $K; tail -3 gui.log | cut -c1-700; return 1; }; }
resume(){ u press "$1 · Resume"; }
stop(){ u press "$1 · Stop"; sleep 1; u press "Stop Game"; u wait "$1 · Play" 60; }
clear_all(){ local id g; for id in $($F suspended | grep -o '^LOCAL-[A-Z]*'); do $F end --without-saving $id; done
 u names button | sed -n 's/^button | \([A-Za-z]*\) · Stop .*/\1/p' | while read g; do stop $g </dev/null; done; }
# From a terminal. The words after the ID go to systemd-run if they begin with -E, and else to ferestre.
session(){ set -a; eval "$(systemctl --user show-environment | grep '^WAYLAND_DISPLAY=\|^DISPLAY=\|^XDG_CURRENT_DESKTOP=\|^XODUS_\|^STEAM_\|^WINEDEBUG=')"; set +a; }
run(){ local id=$1 e= o=; shift; for w; do case $w in -E*) e="$e $w";; *) o="$o $w";; esac; done
 systemctl --user reset-failed 2>/dev/null; systemd-run --user -q --unit=run-$id-$(date +%s%N) -p KillMode=process -p StandardOutput=append:$HOME/run-$id.log -p StandardError=append:$HOME/run-$id.log $e $F run $o $id; }
ends(){ local id i; for id in games/*; do $F end --without-saving ${id#games/} >/dev/null 2>&1; done; pkill -TERM -x ferestre; for i in $(seq 60); do pgrep -f '[C]:\\|[f]erestre-room' >/dev/null || break; sleep .5; done; pkill -9 -x ferestre-room; pkill -9 -x wineserver; sleep 1; rm -rf $K/[0-9a-f]*; true; }
