#!/usr/bin/env python3
"""A chat program for tests/overlay_widgets.py: it speaks the bar's protocol,
shows a plain window where it is told to, and does what the test asks for
through a fifo. Nothing here talks to a chat service.

FERESTRE_TEST_CHAT is a directory: `heard` gets every line from the bar, and
each line written to the fifo `say` is sent to the bar. `die` ends it.
"""
import json
import os
from pathlib import Path
import sys
import threading

HERE = Path(os.environ['FERESTRE_TEST_CHAT'])
X11 = os.environ.get('FERESTRE_TEST_CHAT_WINDOW') == 'x11'


class Window:
    """Only on X11: as good as any for whether clicks and keys arrive."""

    def __init__(self):
        from Xlib import X, display
        self.X, self.d = X, display.Display()
        screen = self.d.screen()
        self.window = screen.root.create_window(
            0, 0, 10, 10, 0, screen.root_depth, background_pixel=0x2f3136, override_redirect=True,
            event_mask=X.KeyPressMask | X.ButtonPressMask | X.ButtonReleaseMask)
        self.d.sync()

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
            self.window.unmap()
        self.d.sync()

    def focus(self):
        self.window.set_input_focus(self.X.RevertToParent, self.X.CurrentTime)
        self.d.sync()

    def watch(self, heard):
        def loop():
            from Xlib import display
            # A connection of its own, so that nothing has to be shared.
            d = display.Display()
            window = d.create_resource_object('window', self.window.id)
            window.change_attributes(event_mask=self.X.KeyPressMask)
            d.sync()
            while True:
                event = d.next_event()
                if event.type == self.X.KeyPress:
                    heard({'window': 'key', 'detail': event.detail})

        def clicks():
            while True:
                event = self.d.next_event()
                if event.type == self.X.ButtonPress:
                    heard({'window': 'click', 'at': [event.event_x, event.event_y]})
                    self.focus()
                    say({'event': 'focused'})

        threading.Thread(target=loop, daemon=True).start()
        threading.Thread(target=clicks, daemon=True).start()


def say(line):
    print(json.dumps(line), flush=True)


def main():
    log = (HERE / 'heard').open('a', buffering=1)

    def heard(line):
        log.write(json.dumps(line) + '\n')

    window = Window() if X11 else None
    if window:
        window.watch(heard)

    def orders():
        while True:
            with (HERE / 'say').open() as fifo:
                for line in fifo:
                    if line.strip() == 'die':
                        os._exit(3)
                    print(line.strip(), flush=True)

    threading.Thread(target=orders, daemon=True).start()
    for text in sys.stdin:
        line = json.loads(text)
        heard(line)
        cmd = line['cmd']
        if cmd == 'hello' and not (HERE / 'slow').exists():
            say({'event': 'ready', 'version': 1, 'voice': True})
        elif cmd == 'quit':
            return
        elif cmd == 'focus' and line['on']:
            if window:
                window.focus()
            say({'event': 'focused'})
        elif window and cmd == 'place':
            window.place(line)
        elif window and cmd in ('show', 'hide'):
            window.show(cmd == 'show')
    # The bar is gone.


main()
