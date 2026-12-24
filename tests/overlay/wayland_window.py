"""A Wayland program's window, for tests/overlay_session.py to switch to. Writes
to the file it is given whether the window is active, each time that changes, and
makes a second one, FILE.shown, once the window is drawn."""
from pathlib import Path
import sys

import gi
gi.require_version('Gtk', '4.0')
from gi.repository import GLib, Gtk


def changed(window, _):
    with open(sys.argv[1], 'a') as file:
        print(window.is_active(), file=file)


Gtk.init()
window = Gtk.Window(title='Ferestre test window', default_width=600, default_height=400)
window.connect('notify::is-active', changed)
window.present()
window.get_frame_clock().connect('after-paint', lambda _: Path(f'{sys.argv[1]}.shown').touch())
GLib.MainLoop().run()
