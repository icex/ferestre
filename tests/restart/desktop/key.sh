#!/bin/bash
# In the lab container: key.sh MACHINE KEY...    press them on its keyboard, as QEMU names them (esc, alt-tab, meta_l)
m=/s/vm/$1.mon; shift; for k; do echo "sendkey $k" | socat - unix:$m >/dev/null; sleep 1; done
