#!/bin/bash
# As run-fake.sh, with Mesa's own driver in the program: run-radv.sh OUT DIR ANSWERS ICD [FILES PREFIX],
# where FILES is that folder of a Windows runtime.
# Nothing is drawn or computed, but each call that the driver makes must be a right one:
# with a number, an address or a point missing the stand-in answers with an error.
set -u
out=$1; dir=$2; bad=0; export VK_ICD_FILENAMES=$4 LD_LIBRARY_PATH=$(dirname "$4") MESA_SHADER_CACHE_DISABLE=true
[ -c /dev/dri/renderD128 ] && { echo "there is a card here: not this one"; exit 1; }
"$out/card-fake" "$3" 2>"$dir/radv-driver.log" & driver=$!
until [ -S /dev/card-fake ]; do sleep 0.05; done
export LD_PRELOAD=$out/card-fake.so
try() { # NAME SCRIPT TOOL-OPTIONS PROGRAM-OPTIONS
    local before=$(wc -l <"$dir/radv-driver.log")
    printf "$2" | timeout 170 "$out/card_anew" "$dir" $3 -- env LD_PRELOAD="$out/ferestre-card-notes.so:$out/card-fake.so" \
        "$out/vk-state" --no-hash --mb 4 --every 40 --pause 20 $4 >"$dir/$1.out" 2>"$dir/$1.err"
    local status=$? wrong
    wrong=$(tail -n +$((before + 1)) "$dir/radv-driver.log" | grep -v 'call 0x45: 22')
    if [ $status = 0 ] && grep -q ^final "$dir/$1.out"; then echo "ok   $1, $(grep -c '^anew: ok' "$dir/$1.err") times anew"
    else echo "BAD  $1"; bad=1; tail -n 30 "$dir/$1.err" "$dir/$1.out"; fi
    [ -n "$wrong" ] && sort <<<"$wrong" | uniq -c | head -12
}
try radv-compute 'wait 1.5\nanew\nwait 0.5\nanew\n' "--check" "--rounds 160"
try radv-draw 'wait 1.7\nanew\nwait 0.4\nanew\nwait 0.3\nanew\n' "--check" "--rounds 160 --draw"
windows() { # NAME PROGRAM SCRIPT
    local before=$(wc -l <"$dir/radv-driver.log")
    printf "$3" | timeout 200 "$out/card_anew" "$dir" --check -- env NO_QUERY=1 LD_PRELOAD="$out/ferestre-card-notes.so:$out/card-fake.so" \
        "$(dirname "$0")/in-wine.sh" "$files" "$prefix" "$out/$2" 500 20 >"$dir/$1.out" 2>"$dir/$1.err"
    # The pictures are wrong, as nothing draws: but all must have been made, with no error.
    if grep -q '^final .* of 500' "$dir/$1.out" && ! grep -q 'FAILED\|REMOVED\|err:' "$dir/$1.out" "$dir/$1.err"
    then echo "ok   $1, $(grep -c '^anew: ok' "$dir/$1.err") times anew"
    else echo "BAD  $1"; bad=1; tail -n 30 "$dir/$1.err" "$dir/$1.out"; fi
    tail -n +$((before + 1)) "$dir/radv-driver.log" | grep -v 'call 0x45: 22' | sort | uniq -c | head -12
}
if [ $# -gt 4 ]; then
    files=$5 prefix=$6
    windows radv-d3d11 frames11.exe 'wait 6\nanew\nwait 1\nanew\n'
    windows radv-d3d12 frames12.exe 'wait 6\nanew\nwait 1\nanew\n'
fi
unset LD_PRELOAD; kill $driver
exit $bad
