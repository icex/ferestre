#!/usr/bin/env python3
"""A chat program for tests/overlay_widgets.py: it speaks the bar's protocol,
shows a plain window where it is told to, and does what the test asks for
through a fifo. Nothing here talks to a chat service.

FERESTRE_TEST_CHAT is a directory: `heard` gets every line from the bar, and
each line written to the fifo `say` is sent to the bar. `die` ends it.
"""
import ctypes
import json
import os
from pathlib import Path
import sys
import threading
import time

HERE = Path(os.environ['FERESTRE_TEST_CHAT'])
SESSION = os.environ.get('FERESTRE_TEST_CHAT_WINDOW')
LAYER_SHELL = 'libgtk4-layer-shell.so.0'


def note(line):
    """For whoever looks into a failure."""
    with (HERE / 'journal').open('a') as journal:
        journal.write(f'{time.monotonic():.3f} chat: {line}\n')


def say(line):
    note(f'says {json.dumps(line)}')
    print(json.dumps(line), flush=True)


class X11Window:
    """As good as any for whether clicks and keys arrive."""

    def __init__(self, heard):
        from Xlib import X, display
        self.X, self.d, self.heard = X, display.Display(), heard
        screen = self.d.screen()
        self.window = screen.root.create_window(
            0, 0, 10, 10, 0, screen.root_depth, background_pixel=0x2f3136, override_redirect=True,
            event_mask=X.KeyPressMask | X.ButtonPressMask | X.ButtonReleaseMask)
        self.d.sync()
        self.focused = False
        threading.Thread(target=self.watch, daemon=True).start()
        threading.Thread(target=self.clicks, daemon=True).start()

    def run(self, orders):
        orders(lambda act, *values: act(*values))

    def place(self, line):
        corner = line.get('output') or {}
        self.window.configure(x=line['x'] + corner.get('x', 0), y=line['y'] + corner.get('y', 0),
                              width=line['width'], height=line['height'], stack_mode=self.X.Above)
        self.d.sync()

    def show(self, on):
        if on:
            self.window.map()
            self.window.configure(stack_mode=self.X.Above)
        else:
            self.focused = False
            self.window.unmap()
        self.d.sync()

    def focus(self, on):
        self.focused = on
        if on:
            self.window.set_input_focus(self.X.RevertToParent, self.X.CurrentTime)
            if SESSION == 'gnome':
                threading.Thread(target=self.be_noticed, daemon=True).start()
        self.d.sync()

    def be_noticed(self):
        """As the real one: GNOME counts a window that takes the focus only if
        it knew that window before."""
        from Xlib import display
        time.sleep(.25)
        d = display.Display()
        if self.focused:
            d.set_input_focus(self.X.PointerRoot, self.X.RevertToPointerRoot, self.X.CurrentTime)
            d.set_input_focus(self.window.id, self.X.RevertToParent, self.X.CurrentTime)
        d.sync()
        d.close()

    def watch(self):
        from Xlib import display
        # A connection of its own, so that nothing has to be shared.
        d = display.Display()
        window = d.create_resource_object('window', self.window.id)
        window.change_attributes(event_mask=self.X.KeyPressMask | self.X.FocusChangeMask)
        d.sync()
        while True:
            event = d.next_event()
            if event.type == self.X.KeyPress:
                self.heard({'window': 'key', 'detail': event.detail})
            elif event.type == self.X.FocusOut and event.mode != self.X.NotifyGrab:
                time.sleep(.1)
                if self.focused and d.get_input_focus().focus != window:
                    self.focused = False
                    say({'event': 'blurred'})

    def clicks(self):
        while True:
            event = self.d.next_event()
            if event.type == self.X.ButtonPress:
                self.heard({'window': 'click', 'at': [event.event_x, event.event_y]})
                self.focus(True)
                say({'event': 'focused'})


class LayerWindow:
    """On the overlay layer, as the real one."""

    def __init__(self, heard):
        import gi
        gi.require_version('Gtk', '4.0')
        from gi.repository import Gdk, GLib, Gtk
        self.GLib = GLib
        Gtk.init()
        self.shell = ctypes.CDLL(LAYER_SHELL)
        self.window = Gtk.Window(css_classes=['test-chat'])
        style = Gtk.CssProvider()
        style.load_from_data('window.test-chat { background: #2f3136; }', -1)
        Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(), style, 800)
        self.at = ctypes.c_void_p(hash(self.window))
        self.shell.gtk_layer_init_for_window(self.at)
        self.shell.gtk_layer_set_layer(self.at, 3)
        self.shell.gtk_layer_set_exclusive_zone(self.at, -1)
        for edge in (0, 2):  # Left and top.
            self.shell.gtk_layer_set_anchor(self.at, edge, 1)
        self.focused, self.came = False, False
        self.window.connect('notify::is-active', self.changed)

    def run(self, orders):
        def later(act, *values):
            self.GLib.idle_add(lambda: act(*values) and False)
        loop = self.GLib.MainLoop()
        threading.Thread(target=lambda: (orders(later), loop.quit()), daemon=True).start()
        loop.run()

    def place(self, line):
        self.shell.gtk_layer_set_margin(self.at, 0, line['x'])
        self.shell.gtk_layer_set_margin(self.at, 2, line['y'])
        self.window.set_default_size(line['width'], line['height'])

    def show(self, on):
        self.window.set_visible(on)
        if not on:
            self.focus(False)

    def focus(self, on):
        self.focused, self.came = on, on and self.window.is_active()
        self.shell.gtk_layer_set_keyboard_mode(self.at, int(on))

    def changed(self, *_):
        self.came = self.came or self.window.is_active()

        def look():
            if self.focused and self.came and not self.window.is_active():
                self.focus(False)
                say({'event': 'blurred'})
        self.GLib.timeout_add(100, look)


def main():
    kind = {'x11': X11Window, 'gnome': X11Window, 'kwin': LayerWindow, 'sway': LayerWindow}.get(SESSION)
    if kind is LayerWindow and LAYER_SHELL not in os.environ.get('LD_PRELOAD', ''):
        # It has to be there before the Wayland library.
        os.environ.update(LD_PRELOAD=LAYER_SHELL, GDK_BACKEND='wayland')
        os.execv(sys.executable, [sys.executable, *sys.argv])
    log = (HERE / 'heard').open('a', buffering=1)

    def heard(line):
        note(json.dumps(line))
        log.write(json.dumps(line) + '\n')

    window = kind(heard) if kind else None
    call = ['{"event": "call", "site": null, "state": "none", "muted": false}']

    def from_test():
        while True:
            with (HERE / 'say').open() as fifo:
                for line in fifo:
                    note(f'is told to say {line.strip()}')
                    if line.strip() == 'die':
                        os._exit(3)
                    if '"call"' in line:
                        call[0] = line.strip()
                    print(line.strip(), flush=True)

    def from_bar(do):
        for text in sys.stdin:
            line = json.loads(text)
            heard(line)
            cmd = line['cmd']
            if cmd == 'hello' and not (HERE / 'slow').exists():
                say({'event': 'ready', 'version': 1, 'voice': True})
            elif cmd == 'quit':
                return
            elif cmd == 'repeat':
                print(call[0], flush=True)
            elif cmd == 'focus':
                if window:
                    do(window.focus, line['on'])
                if line['on']:
                    say({'event': 'focused'})
            elif window and cmd == 'place':
                do(window.place, line)
            elif window and cmd in ('show', 'hide'):
                do(window.show, cmd == 'show')
        # The bar is gone.

    threading.Thread(target=from_test, daemon=True).start()
    if window:
        window.run(from_bar)
    else:
        from_bar(None)


main()
