# In the lab container: . ./lib.sh NAME
n=${1:-arch}; ID=0123456789abcdef
v(){ ./v $n player "$@"; }; r(){ ./v $n root "$@"; }
reboot(){ local old new k; old=$(r cat /proc/sys/kernel/random/boot_id); TO=10 ./v $n root systemctl reboot; for k in $(seq 90); do sleep 2; new=$(TO=5 ./v $n root cat /proc/sys/kernel/random/boot_id 2>/dev/null); [ -n "$new" ] && [ "$new" != "$old" ] && return 0; done; echo "no reboot"; return 1; }
cut(){ ./vm.sh cut $n; ./vm.sh start $n; ./up.sh $n; sleep 2; }
fresh(){ v ". ./room.sh; end; bin/ferestre-room clean place; rm -rf place/0* game/*.log game/challenge.txt run/seen; start $1; lines $2 6 240"; }
savegame(){ v ". ./room.sh; save 2>run/save.err || { cat run/save.err; exit 1; }; cat $1 | wc -l > run/seen"; }
back(){ v ". ./room.sh; resume $1; n=\$(cat run/seen); lines $2 \$((n+4)) 90 || { tail -4 run/out.log | cut -c1-500; exit 1; }; python3 verify.py $2"; }
refused(){ v ". ./room.sh; : > run/out.log; resume $1 >/dev/null; tail -2 run/out.log | cut -c1-300; if [ -s \$S ]; then echo 'WRONG: it was resumed'; end; else echo 'refused, as it should be'; fi"; }
good(){ echo "== $n $*"; }
