# Read by trial.sh and trial-when-away.sh: what the kernel says of the card, and who is there.
# shellcheck shell=bash

# What this kernel says each time a screen wakes, in whole lines: nothing of these is
# about work on the card.
screen_wakes='(perform_link_training_with_retries: Link\([0-9]+\) training attempt [0-9]+ of [0-9]+ failed @ .*|enabling link [0-9]+ failed: [0-9]+|REG_WAIT timeout [0-9]+us \* [0-9]+ tries - dcn[0-9a-z_]+ line:[0-9]+)$'

# FROM [TO], in seconds since 1970, in whatever start of the computer. Every line counts: a page
# fault, a ring that stands still, a reset, or an address that was taken.
complaints() {
    journalctl _TRANSPORT=kernel --since "@$1" ${2:+--until "@$2"} -o short-precise --no-pager 2>/dev/null | grep -v -E "$screen_wakes" |
        grep -i -E 'amdgpu|\[drm' | grep -i -E 'fault|timeout|timed out|reset|hang|hung|error|fail|conflict|lost|wedged|invalid|illegal'
}
# Whoever may not read it is told of no fault, and must not take that for none.
log_is_readable() { [ -n "$(journalctl _TRANSPORT=kernel -b -n 1 --no-pager -o cat 2>/dev/null)" ]; }

# Empty if every desktop session of this computer is locked. Otherwise why that cannot be said.
not_locked() {
    local id seen=0
    for id in $(loginctl list-sessions --no-legend | awk '{ print $1 }'); do
        case $(loginctl show-session "$id" -p Type --value) in wayland | x11) ;; *) continue ;; esac
        # The screen where one signs in is one too, and nobody's.
        [ "$(loginctl show-session "$id" -p Class --value)" = greeter ] && continue
        seen=1
        [ "$(loginctl show-session "$id" -p LockedHint --value)" = yes ] || { echo "the screen is not locked"; return; }
    done
    [ $seen = 1 ] || echo "no desktop session, so nobody can say that it is locked"
}

# What Ferestre has started and not ended, also what is suspended or needs no Wine.
ferestre_games() { systemctl --user list-units --plain --no-legend 'ferestre-game-*' 2>/dev/null | awk '{ print $1 }'; }
