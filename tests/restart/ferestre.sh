# In the virtual machine, as player: . ./ferestre.sh    Ferestre itself, with a headless KWin
cd ~; export XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus XDG_CURRENT_DESKTOP=KDE WAYLAND_DISPLAY=wayland-9 HOME=/home/player LANG=C.UTF-8
F=~/app/usr/bin/ferestre; T=${T:-LOCAL-CHECK}; mkdir -p ~/egame ~/.config/ferestre/titles ~/steam run
desk(){ systemctl --user reset-failed 2>/dev/null; printf '#!/bin/sh\nenv | grep "^DISPLAY=\\|^XAUTHORITY=" > /home/player/run/desk.env\nexec sleep 1000000\n' > run/desk.sh; chmod +x run/desk.sh; systemctl --user is-active -q kwin9 || rm -f run/desk.env; systemctl --user is-active -q kwin9 || systemd-run --user -q --unit=kwin9 -E XDG_CURRENT_DESKTOP=KDE -E LIBGL_ALWAYS_SOFTWARE=1 kwin_wayland --virtual --width 1280 --height 720 --socket wayland-9 --no-lockscreen --xwayland $HOME/run/desk.sh; for i in $(seq 60); do busctl --user status org.kde.KWin >/dev/null 2>&1 && systemctl --user is-active -q kwin9 && grep -q DISPLAY run/desk.env 2>/dev/null && { . run/desk.env; export DISPLAY XAUTHORITY; return 0; }; sleep .5; done; echo no kwin; journalctl --user -u kwin9 | tail -5; return 1; }
conf(){ cp game/check64.exe egame/; printf '#!/bin/bash\n(export WINEPREFIX=/home/player/epfx/pfx/; exec -a "C:\\\\Game\\\\Window.exe" python3 /home/player/standin.py /home/player/egame/window.log) &\nexec /home/player/run/with-x.sh "$@"\n' > run/window.sh; chmod +x run/window.sh; printf '[suspend-games]\nenabled = true\nover-restart = true\n' > ~/.config/ferestre/settings.toml
cat > ~/.config/ferestre/titles/$T.toml <<X
schema = 1
[title]
product-id = "$T"
name = "Check"
slug = "local-check"
kind = "local"
[install]
dir = "/home/player/egame"
prefix = "/home/player/epfx"
[launch]
executable = "check64.exe"
wrapper = ["/home/player/run/window.sh"]
[launch.env]
WINEDEBUG = "-all"
[status]
state = "untested"
summary = "test"
X
}
play(){ (setsid env XODUS_PROTON_DIR=$HOME/rt STEAM_COMPAT_CLIENT_INSTALL_PATH=$HOME/steam $F run $T >>run/e.log 2>&1 </dev/null) & disown; }
