#!/usr/bin/env python3
"""An X11 screen locker that tells nobody, for tests/overlay_checks.py.

    locker.py grab      takes the keyboard and the pointer, and has no window
    locker.py window    the same, and hides the screen; it does not raise its
                        window again as i3lock does, so what comes over it
                        stays there
    locker.py corner    no locker, but a window over the lower left quarter

Says `there` once it has all of it, and `key N` for each key it gets. Killing
it is the only way out.
"""
import sys
import time

from Xlib import X, display


def main():
    kind = sys.argv[1]
    d = display.Display()
    screen = d.screen()
    width, height = screen.width_in_pixels, screen.height_in_pixels
    if kind != 'grab':
        place = (0, 0, width, height) if kind == 'window' else (0, height // 2, width // 2, height - height // 2)
        window = screen.root.create_window(*place, 0, screen.root_depth, background_pixel=0x00aa00,
                                           override_redirect=True)
        window.map()
        d.sync()
    if kind != 'corner':
        for grab in (lambda: screen.root.grab_keyboard(False, X.GrabModeAsync, X.GrabModeAsync, X.CurrentTime),
                     lambda: screen.root.grab_pointer(False, 0, X.GrabModeAsync, X.GrabModeAsync, 0, 0, X.CurrentTime)):
            # As lockers do, for a while: a key may still be down.
            for _ in range(100):
                if grab() == X.GrabSuccess:
                    break
                time.sleep(.02)
            else:
                sys.exit('somebody else has the input')
    print('there', flush=True)
    while True:
        event = d.next_event()
        if event.type == X.KeyPress:
            print(f'key {event.detail}', flush=True)


main()
