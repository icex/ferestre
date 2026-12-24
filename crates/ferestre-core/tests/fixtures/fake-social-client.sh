#!/bin/sh
# A stand-in for the Xodus client's friends and achievements commands, for the
# tests of `bar::social` and tests/overlay_checks.py. A test links to it from a
# folder of its own, and the files there say what to answer:
#
#   capabilities   what account-profiles lists; none: a client without the
#                  command
#   profiles       the Players it lists; none: nobody
#   default        which of them is its own account, as JSON; none: no one
#   friends, list  the answer of that command; "hang" never answers
#   list-wait      seconds that list takes to give the answer it had at first
#   watch          the first lines of the watch; the ones added later follow
#   watch-exit     make the watch end by itself, with this status
#   last           what the watch still says after it was told to stop
#   hang-on-stop   the watch does not stop
#
# The `social` commands are fake-social-v2.py's, which says how to steer them. A
# test that wants them lists "social-v2" in `capabilities`. With the client's test
# program in FERESTRE_TEST_XODUS the client answers them itself, see
# real-social-client.py.
#
# friends-PLAYER, list-TITLE and watch-TITLE are for that one alone.
#
# Every call goes to "calls".
dir=$(dirname "$0")
echo "$*" >>"$dir/calls"
echo "token XBL3.0 x=1;secret of xuid 2533274800000001" >&2

# The file for one of them, or the one for all.
of() {
    if [ -e "$dir/$1-$2" ]; then
        echo "$1-$2"
    else
        echo "$1"
    fi
}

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
    profiles=$(cat "$dir/profiles" 2>/dev/null)
    printf '{"schema":1,"capabilities":[%s],"default_profile":%s,"profiles":[%s]}\n' \
        "$(cat "$dir/capabilities")" "$(cat "$dir/default" 2>/dev/null || echo null)" "$profiles"
    ;;
"--profile social "*)
    social=fake-social-v2.py
    [ -z "$FERESTRE_TEST_XODUS" ] || social=real-social-client.py
    exec "$(dirname "$(readlink -f "$0")")/$social" "$dir" "$@"
    ;;
"--profile friends "*) answer "$(of friends "$2")" ;;
"--profile achievements list")
    if [ -e "$dir/list-wait" ]; then
        cp "$dir/list" "$dir/list-then"
        sleep "$(cat "$dir/list-wait")"
        answer list-then
    else
        answer "$(of list "$7")"
    fi
    ;;
"--profile achievements watch")
    if [ -e "$dir/watch-exit" ]; then
        cat "$dir/watch"
        exit "$(cat "$dir/watch-exit")"
    fi
    # Gone with this shell, even when that is killed.
    tail --pid=$$ -n +1 -f "$dir/$(of watch "$7")" &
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
