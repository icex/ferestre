#!/bin/bash
# In the machine, as player: setup.sh setup | ui ARGS... | log
cd ~; export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus
title(){ # ID NAME EXE ARGS
 mkdir -p games/$1 .config/ferestre/titles; cp exe/$3 games/$1/
 cat > .config/ferestre/titles/$1.toml <<X
schema = 1
[title]
product-id = "$1"
name = "$2"
slug = "$(echo $1 | tr A-Z a-z)"
kind = "local"
[install]
dir = "/home/player/games/$1"
prefix = "/home/player/prefixes/$1"
[launch]
executable = "$3"
args = [$4]
[status]
state = "untested"
summary = "test"
X
}
case $1 in
setup)
 mkdir -p steam client .config/environment.d .config/ferestre
 printf '#!/bin/sh\nexit 1\n' > client/xodus-cli; chmod +x client/xodus-cli
 printf 'XODUS_PROTON_DIR=/home/player/rt\nSTEAM_COMPAT_CLIENT_INSTALL_PATH=/home/player/steam\nXODUS_CLI_DIR=/home/player/client\nGTK_A11Y=atspi\nWINEDEBUG=-all\nhttp_proxy=http://127.0.0.1:9\nhttps_proxy=http://127.0.0.1:9\n' > .config/environment.d/test.conf
 title LOCAL-JUDGE "Judge" judge.exe '"300"'; title LOCAL-ELEVEN "Eleven" game11.exe '"game.log"'; title LOCAL-TWELVE "Twelve" game12.exe '"game.log"'
 title LOCAL-VULKAN "Vulkan" vk.exe '"game.log"'; title LOCAL-PAINT "Paint" probe.exe '"game.log"'
 title LOCAL-ALL "All" go.exe ''; cp exe/{judge,game12,vk,snd,probe}.exe games/LOCAL-ALL/; printf 'judge.exe 100\ngame12.exe d12.log\nvk.exe vk.log\nsnd.exe snd.log\nprobe.exe gdi.log\n' > games/LOCAL-ALL/go.txt;;
ui) shift; set -a; eval "$(systemctl --user show-environment | grep -v '^PATH=\|^BASH')"; exec python3 ui.py "$@";;
esac
