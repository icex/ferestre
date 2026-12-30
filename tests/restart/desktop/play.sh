#!/bin/bash
# play.sh MACHINE NAME ID COUNT LOG...: play it from the window, with no other game there, then cycle.sh
n=$1 name=$2 id=$3; first=$5
all="${*:5}"; ./w $n player ". ./player.sh; window; clear_all; rm -f $all games/$id/challenge.txt; u wait '$name · Play' 60 && play $name; lines $first ${LINES0:-8}"
exec ./cycle.sh "$@"
