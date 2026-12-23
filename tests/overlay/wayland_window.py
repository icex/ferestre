"""A Wayland program's window, for tests/overlay_session.py to switch to. Writes
to the file it is given whether the window is active: once it is on screen, and
each time that changes. On a busy machine its first picture takes many seconds,
and until then a desktop ignores the switch to it."""
import sys

import gi
gi.require_version('Gtk', '4.0')
from gi.repository import GLib, Gtk


def changed(window, *_):
    with open(sys.argv[1], 'a') as file:
        print(window.is_active(), file=file)


def painted(clock):
    clock.disconnect(waiting)
    changed(window)
    window.connect('notify::is-active', changed)


Gtk.init()
window = Gtk.Window(title='Ferestre test window', default_width=600, default_height=400)
window.present()
waiting = window.get_frame_clock().connect('after-paint', painted)
GLib.MainLoop().run()
