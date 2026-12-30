#!/bin/bash
# Tries card_anew with the stand-in of card-fake.c, in a container only: it makes
# /dev/dri/renderD128 an ordinary file. Start that with
#   --cap-add SYS_PTRACE --mount type=tmpfs,destination=/dev/dri,tmpfs-size=6g
# $1 has the built programs, card_anew too.
set -u
out=$1; dir=${2:-/work}; mkdir -p "$dir"; bad=0
[ -c /dev/dri/renderD128 ] && { echo "there is a card here: not this one"; exit 1; }
"$out/card-fake" 2>"$dir/driver.log" & driver=$!
until [ -S /dev/card-fake ]; do sleep 0.05; done
all="--mb 4 --loops 4 --rounds 120 --seed 5"
want=$("$out/card-state" --cpu $all | tail -1)
want_shown=$("$out/card-state" --cpu $all | grep ^pictures)
was_as_wanted() { # moved each time, or refused for that reason
    if [ "$1" = same ]; then [ "$(grep -c '^anew: ok' "$3")" = "$(grep -o anew <<<"$2" | wc -l)" ]; else grep -q "$1" "$3"; fi
}
try() { # NAME, whether it is to be the same, the times, tool's options, program's options
    local name=$1 good=$2 script=$3 tool=$4 program=$5 got
    printf "$script" | timeout "${LIMIT:-120}" "$out/card_anew" "$dir" $tool -- \
        env CARD_FAKE_RAW=1 LD_PRELOAD="$out/ferestre-card-notes.so:$out/card-fake.so" "$out/card-state" $all --pause 10 $program \
        >"$dir/$name.out" 2>"$dir/$name.err"
    got=$(tail -1 "$dir/$name.out")
    if [[ $program = *--window* ]] && ! grep -qx "$want_shown" "$dir/$name.out"; then got="wrong pictures"; fi
    if [ "$got" = "$want" ] && was_as_wanted "$good" "$script" "$dir/$name.err"; then echo "ok   $name: $got"
    else echo "BAD  $name: $got, not $want"; tail -n 25 "$dir/$name.err" "$dir/$name.out"; bad=1; fi
}
export LD_PRELOAD=$out/card-fake.so
try plain same '' "" ""
try look same 'wait 0.5\nanew\n' "--look" ""
try once same 'wait 0.7\nanew\n' "--check" ""
for i in 1 2 3 4 5; do
    try "several-$i" same "wait 0.$((RANDOM % 900 + 100))\nanew\nwait 0.2\nanew\nwait 0.1\nanew\n" "--check" ""
done
try by-fence same 'wait 0.7\nanew\n' "" "--wait fence"
try by-memory-advanced same 'wait 0.7\nanew\n' "--advance 5000" "--wait memory"
# It has the addresses that older versions used for their own copies and for empty work, and a sparse range beside them.
try addresses-taken same 'wait 0.7\nanew\nwait 0.2\nanew\n' "--check --advance 5000" "--low-at 0x400000000000"
# Sparse ranges that it has changed by another descriptor of the same card file.
try ranges-by-copy same 'wait 0.7\nanew\nwait 0.2\nanew\n' "--check" "--by-copy"
try lent same 'wait 0.7\nanew\nwait 0.2\nanew\n' "--check" "--lent"
# A window: its pictures are kept once it has let go, and not while the desktop has them.
desk=/tmp/card-desk; "$out/card-state" --desktop $desk >"$dir/desk.out" 2>&1 & desktop=$!
"$out/card-state" --desktop $desk-keeps --keeps >"$dir/desk-keeps.out" 2>&1 & keeper=$!
until [ -S $desk ] && [ -S $desk-keeps ]; do sleep 0.05; done
try window-plain same '' "" "--window $desk"
try window-let-go same 'wait 1.5\nanew\n' "--check" "--window $desk --lets-go 20 --pause 30"
for ((i = 1; i <= ${WINDOWS:-3}; i++)); do try window-more-$i same "wait 1.$((RANDOM % 90 + 10))\nanew\nwait 0.1\nanew\n" "--check" "--window $desk --lets-go 15 --lent --pause 30"; done
try window-there "shared with another program" 'wait 0.7\nanew\n' "" "--window $desk"
try window-kept-elsewhere "shared with another program" 'wait 1.5\nanew\n' "" "--window $desk-keeps --lets-go 20 --pause 30"
# What it has only made a file of is its own; what came from another card file is not.
try own-sync same 'wait 0.7\nanew\nwait 0.1\nanew\n' "" "--shares sync"
try own-file same 'wait 0.7\nanew\nwait 0.1\nanew\n' "" "--shares file"
# Pieces of mappings that were taken apart, of which the kernel maps none from the middle of a buffer.
try pieces same 'wait 0.7\nanew\nwait 0.2\nanew\n' "--check" "--many 300"
# FAULTS=1, which takes ten minutes: the calls of the half that takes all out fail, one each time, and the program goes on
# as if nothing had been, and can still be moved. A round goes by with each, so it needs many.
if [ -n "${FAULTS:-}" ]; then
some=$all wanted=$want; all+=" --rounds 4000"; want=$("$out/card-state" --cpu $all | tail -1)
LIMIT=3000 try faults same 'wait 0.7\nfaults\nwait 0.1\nanew\n' "--check" "--many 20 --lent --pause 20"
grep "^faults:" "$dir/faults.err" || { echo "BAD  faults: nothing failed"; bad=1; }
all=$some want=$wanted
fi
# What could not be built again later is refused now, and the program goes on.
try closed-buffer "whose buffer it has closed" 'wait 0.7\nanew\n' "" "--leaves buffer"
try gone-memory "cannot lend" 'wait 0.7\nanew\n' "" "--leaves memory"
try other-sync "came from another program" 'wait 0.7\nanew\n' "" "--shares other"
kill $desktop $keeper
[ -n "${MANY:-}" ] && all+=" --many $MANY" && try many same 'wait 12\nanew\n' "" "--pause 100"
kill -0 $driver
python3 -I - <<'P'
import socket, struct
line = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET); line.connect("/dev/card-fake")
line.send(struct.pack("iiQQ", 0, 0, 1, 0))
P
unset LD_PRELOAD
wait $driver || { echo "BAD  the driver saw faults"; bad=1; }
cat "$dir/driver.log"
# A card with less memory than the program has buffers for it: the rest is in the computer's memory, there too when it comes
# back. In the second run nothing can be moved from the card by then. In the third there is too little of both to come back,
# which is said before the program loses anything.
small() { # NAME, MB of the card's memory, of the computer's for it, then as for `try` from its second on
    local name=$1 card=$2 shared=$3; shift 3
    rm -f /dev/card-fake
    CARD_FAKE_VRAM=$card CARD_FAKE_GTT=$shared "$out/card-fake" 2>"$dir/driver-$name.log" & driver=$!
    until [ -S /dev/card-fake ]; do sleep 0.05; done
    [ -z "${STUCK:-}" ] || { sleep "$STUCK"; kill -USR1 $driver; } &
    LD_PRELOAD=$out/card-fake.so try "$name" "$@"
    kill $driver; wait $driver 2>/dev/null
    if grep fault "$dir/driver-$name.log"; then echo "BAD  $name: the driver saw faults"; bad=1; fi
}
small more-than-the-card 12 1024 same 'wait 0.7\nanew\nwait 0.2\nanew\n' "--check" ""
STUCK=1.5 small nothing-leaves-the-card 12 1024 same 'wait 2.5\nanew\nwait 0.2\nanew\n' "--check" "--pause 40"
small more-than-both 12 130 "have to be free" 'wait 0.7\nanew\n' "" ""
# Without the library nobody knows the sparse ranges: refused, and the program goes on.
rm -f /dev/card-fake
"$out/card-fake" 2>"$dir/driver2.log" & driver=$!
until [ -S /dev/card-fake ]; do sleep 0.05; done
printf 'wait 0.7\nanew\n' | LD_PRELOAD=$out/card-fake.so timeout 120 "$out/card_anew" "$dir" -- "$out/card-state" $all --pause 10 \
    >"$dir/without-notes.out" 2>"$dir/without-notes.err"
kill $driver; wait $driver 2>/dev/null
if grep -q "without the library that notes" "$dir/without-notes.err" && [ "$(tail -1 "$dir/without-notes.out")" = "$want" ]
then echo "ok   without notes it is refused"; else echo "BAD  without notes:"; cat "$dir"/without-notes.*; bad=1; fi
grep -h "^note" "$dir"/*.out | sort | uniq -c | head
exit $bad
