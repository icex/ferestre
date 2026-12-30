#!/bin/bash
# in-room-damaged.sh OUT DIR PREFIX RUNTIME COMMAND...: keep a program once, then try to bring back many
# bad copies of the save: cut, changed, of another save, or for another kernel or firmware. Each
# must be refused with nothing left running, or be right. DIR/want has what the program ends with.
set -u
out=$1 dir=$2 prefix=$3 runtime=$4; shift 4
id=0123456789abcdef state=$dir/state place=$dir/place
mkdir -p "$place" "$dir/bin"; rm -rf "$state" "${place:?}/$id"* "$dir/broken" "$dir/other"
printf '#!/bin/sh\nexec cat\n' >"$dir/bin/systemd-creds"; chmod +x "$dir/bin/systemd-creds"; export PATH=$dir/bin:$PATH
unset FERESTRE_CRIU_LOGS
cat >"$dir/about.json" <<Y
{"id":"$id","product-id":"LOCAL-T","name":"Test","prefix":"$prefix","game":"$out","runtime":"$runtime","suspended-at":$(date +%s)}
Y
keep() { rm -f "$state"; "$out/ferestre-room" start "$state" -- "$@" >"$dir/one.out" & g=$!; until [ -s "$state" ]; do sleep 0.1; done; sleep 1.3
    "$out/ferestre-room" save "$state" "$place" "$out/criu" "$dir/about.json" >/dev/null || { echo "BAD: not kept" >&2; exit 1; }; wait $g; }
keep "$@"; mv "$place/$id" "$dir/other"        # another save of the same game: its key and parts are wrong for the next
keep "$@"; cp "$dir/one.out" "$dir/one.was"   # what it writes to must be as it was at each try
good=$place/$id size=$(stat -c %s "$good/game") bad=0 refused=0 back=0
want=$(tail -1 "$dir/want")
try() { # NAME: with $dir/broken/$id as it is now, WRAP before the command
    cat "$dir/one.was" >"$dir/one.out"; rm -f "$state"; local began=$(date +%s%N)
    timeout -s KILL 60 ${WRAP:-} "$out/ferestre-room" resume "$state" "$dir/broken/$id" "$out/criu" "$dir/about.json" >"$dir/try.out" 2>"$dir/said"; local st=$?
    local ms=$((($(date +%s%N) - began) / 1000000)) left; left=$(pgrep -f "^$out/card-state")
    if [ $st = 137 ]; then echo "BAD $1: hangs" >&2; bad=1
    elif [ -e "$state" ]; then
        if [ "$(cat "$dir/one.out" "$dir/try.out" | tail -1)" = "$want" ]; then echo "back $1: right result" >&2; back=$((back + 1)); else echo "BAD $1: came back WRONG: $(cat "$dir/one.out" "$dir/try.out" | tail -1)" >&2; bad=1; fi
    elif [ -n "$left" ]; then echo "BAD $1: refused, but $left is left" >&2; bad=1; pkill -9 -f "^$out/card-state"
    else refused=$((refused + 1)); echo "refused $1 after $ms ms: $(tr '\n' ' ' <"$dir/said" | cut -c1-260)$([ -e "$dir/broken/$id/key" ] || echo ' [save used up]')" >&2; fi
}
copy() { rm -rf "$dir/broken"; mkdir "$dir/broken"; cp -a --reflink=auto "$good" "$dir/broken/$id"; f=$dir/broken/$id; }
for to in 0 100 4095 4096 $((size / 3)) $((size / 2)) $((size - 4096)) $((size - 1)); do copy; truncate -s "$to" "$f/game"; try "cut to $to of $size"; done
copy; cat /dev/zero | head -c 5000 >>"$f/game"; try "longer"
RANDOM=5; for k in $(seq 24); do at=$(((RANDOM * 32768 + RANDOM) % size)); copy
    python3 -I -c 'import sys; f=open(sys.argv[1],"r+b"); f.seek(int(sys.argv[2])); b=f.read(1); f.seek(-1,1); f.write(bytes([b[0]^1]))' "$f/game" $at; try "bit at $at"; done
for at in 0 16 24 32 48 79; do copy; python3 -I -c 'import sys; f=open(sys.argv[1],"r+b"); f.seek(int(sys.argv[2])); b=f.read(1); f.seek(-1,1); f.write(bytes([b[0]^255]))' "$f/game" $at; try "head at $at"; done
copy; cp "$dir/other/key" "$f/key"; try "another save's key"
copy; head -c 31 "$good/key" >"$f/key"; try "a cut key"
copy; : >"$f/key"; try "an empty key"
copy; cp "$dir/other/game" "$f/game"; try "another save's game"
copy; cp "$dir/other/record.json" "$f/record.json"; echo >>"$f/record.json"; try "another record"
copy; sed -i 's/"format": *[0-9]*/"format": 99/' "$f/record.json"; try "another format"
copy; sed -i 's/Linux: [^ ]* /Linux: 7.9.9 /' "$f/record.json"; try "kept on another Linux"
copy; sed -i 's/its firmware: [^ ]*/its firmware: 999/' "$f/record.json"; try "kept with other firmware"
copy; rm "$f/files.json"; try "no list of files"
copy; head -c 300 "$good/files.json" >"$f/files.json"; try "a cut list of files"
# The system itself is another one: as seen by the program that brings it back.
echo "#9 another build" >"$dir/version"; printf '999-NEW' >"$dir/vbios"
vb=$(readlink -f /sys/class/drm/renderD128/device/vbios_version)
as() { printf '#!/bin/bash\nmount --bind %q %q && exec "$@"\n' "$1" "$2" >"$dir/as.sh"; chmod +x "$dir/as.sh"; }
copy; as "$dir/version" /proc/sys/kernel/version; WRAP="unshare -Ucm --keep-caps $dir/as.sh" try "Linux is another build now"
copy; as "$dir/vbios" "$vb"; WRAP="unshare -Ucm --keep-caps $dir/as.sh" try "the card's firmware is another now"
copy; printf 'x' | dd of="$out/other-lib" status=none; try "unchanged copy"
rm -rf "$dir/broken" "$dir/other" "$out/other-lib"
cat "$dir/one.was" >"$dir/one.out"; rm -f "$state"; "$out/ferestre-room" resume "$state" "$good" "$out/criu" "$dir/about.json" || { echo "BAD: the good one does not come back" >&2; bad=1; }
cat "$dir/one.out"
echo "damage: $refused refused, $back came back right, bad=$bad" >&2
exit $bad
