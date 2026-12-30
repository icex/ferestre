#!/bin/bash
# up.sh NAME: wait until it answers
for i in $(seq 60); do [ "$(TO=6 /s/lab/v $1 root echo ok 2>/dev/null)" = ok ] && exit 0; sleep 2; done; echo "$1 does not come up"; exit 1
