"""A Wayland program's window, for tests/overlay_session.py to switch to. Writes
to the file it is given whether the window is active: when it shows for the first
time, and each time that changes."""
import sys

import gi
gi.require_version('Gtk', '4.0')
from gi.repository import GLib, Gtk


def changed(window, *_):
    with open(sys.argv[1], 'a') as file:
        print(window.is_active(), file=file)


Gtk.init()
window = Gtk.Window(title='Ferestre test window', default_width=600, default_height=400)
window.connect('map', changed)
window.connect('notify::is-active', changed)
window.present()
GLib.MainLoop().run()
