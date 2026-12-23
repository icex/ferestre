#!/bin/sh
# A stand-in for the Xodus client's friends and achievements commands, for the
# tests of `bar::social`. A test links to it from a folder of its own, and the
# files there say what to answer:
#
#   capabilities   what account-profiles lists; none: a client without the
#                  command
#   friends, list  the answer of that command; "hang" never answers
#   list-wait      seconds that list takes to give the answer it had at first
#   watch          the first lines of the watch; the ones added later follow
#   watch-exit     make the watch end by itself, with this status
#   last           what the watch still says after it was told to stop
#   hang-on-stop   the watch does not stop
#
# Every call goes to "calls".
dir=$(dirname "$0")
echo "$*" >>"$dir/calls"
echo "token XBL3.0 x=1;secret of xuid 2533274800000001" >&2

answer() {
    if [ "$(cat "$dir/$1")" = hang ]; then
        exec sleep 30
    fi
    cat "$dir/$1"
    ! grep -q '"error"' "$dir/$1"
}

case "$1 $3 $4" in
"account-profiles "*)
    [ -e "$dir/capabilities" ] || exit 2
    [ "$(cat "$dir/capabilities")" != locked ] || exit 1
    echo "{\"schema\":1,\"capabilities\":[$(cat "$dir/capabilities")],\"default_profile\":null,\"profiles\":[]}"
    ;;
"--profile friends "*) answer friends ;;
"--profile achievements list")
    if [ -e "$dir/list-wait" ]; then
        cp "$dir/list" "$dir/list-then"
        sleep "$(cat "$dir/list-wait")"
        answer list-then
    else
        answer list
    fi
    ;;
"--profile achievements watch")
    if [ -e "$dir/watch-exit" ]; then
        cat "$dir/watch"
        exit "$(cat "$dir/watch-exit")"
    fi
    # Gone with this shell, even when that is killed.
    tail --pid=$$ -n +1 -f "$dir/watch" &
    cat >/dev/null
    [ ! -e "$dir/hang-on-stop" ] || exec sleep 30
    kill $!
    wait $! 2>/dev/null
    [ ! -e "$dir/last" ] || cat "$dir/last"
    echo '{"event":"stopped"}'
    echo stopped >>"$dir/calls"
    ;;
*) exit 2 ;;
esac
