"""A fullscreen X11 window with a picture, in place of a game, for
tests/overlay_widgets.py. It writes down every key, button and motion it gets.

    scene.py light|busy|FILE X,Y,WIDTH,HEIGHT LOG [TITLE]

With FERESTRE_TEST_MINIMIZES set it minimizes itself when it loses the focus,
as games in exclusive fullscreen do. With FERESTRE_TEST_WINDOW it is a window
of that size.
"""
import os
import random
import sys

from PIL import Image, ImageDraw
from Xlib import X, Xatom, Xutil, display, protocol


def picture(kind, width, height):
    """Nothing from a real game: hills under a sky, a lot of loud shapes, or
    the picture in a file."""
    if os.path.isfile(kind):
        return Image.open(kind).convert('RGB').resize((width, height))
    draw_random = random.Random(7)
    image = Image.new('RGB', (width, height))
    draw = ImageDraw.Draw(image)
    if kind == 'light':
        for y in range(height):
            share = y / height
            draw.line((0, y, width, y), (225 + int(25 * share), 236 + int(12 * share), 250))
        for row, colour in enumerate(((214, 226, 236), (232, 238, 243), (250, 251, 252))):
            points = [(0, height)]
            for x in range(0, width + 80, 80):
                points.append((x, height * (.45 + .16 * row) + draw_random.randint(-60, 60)))
            draw.polygon([*points, (width, height)], colour)
        return image
    for _ in range(width * height // 1500):
        x, y = draw_random.randrange(width), draw_random.randrange(height)
        size = draw_random.randint(8, 110)
        colour = tuple(draw_random.randrange(256) for _ in range(3))
        shape = draw_random.choice((draw.ellipse, draw.rectangle))
        shape((x, y, x + size, y + size * draw_random.uniform(.3, 1.4)), colour)
    return image


def main():
    kind, place, path = sys.argv[1:4]
    x, y, width, height = map(int, place.split(','))
    log = open(path, 'a', buffering=1)
    d = display.Display()
    screen = d.screen()
    window = screen.root.create_window(
        x, y, width, height, 0, screen.root_depth,
        event_mask=X.KeyPressMask | X.KeyReleaseMask | X.ButtonPressMask | X.ButtonReleaseMask
        | X.PointerMotionMask | X.StructureNotifyMask | X.FocusChangeMask | X.ExposureMask)
    window.set_wm_name(sys.argv[4] if len(sys.argv) > 4 else 'Test game')
    atom = d.intern_atom
    window.change_property(atom('_NET_WM_PID'), Xatom.CARDINAL, 32, [os.getpid()])
    window.set_wm_client_machine(os.uname().nodename)
    window.set_wm_protocols([atom('WM_DELETE_WINDOW')])
    if os.environ.get('FERESTRE_TEST_WINDOW'):
        # Of no other size: Sway would fill the screen with it.
        window.set_wm_normal_hints(flags=Xutil.PMinSize | Xutil.PMaxSize, min_width=width, max_width=width,
                                   min_height=height, max_height=height)
    else:
        window.change_property(atom('_NET_WM_STATE'), Xatom.ATOM, 32, [atom('_NET_WM_STATE_FULLSCREEN')])
    pixels = window.create_pixmap(width, height, screen.root_depth)
    context = pixels.create_gc()
    image = picture(kind, width, height)
    for top in range(0, height, 40):
        strip = image.crop((0, top, width, min(height, top + 40)))
        pixels.put_pil_image(context, 0, top, strip)
    window.change_attributes(background_pixmap=pixels)
    window.map()
    d.sync()
    log.write('ready\n')
    names = {X.KeyPress: 'key-down', X.KeyRelease: 'key-up', X.ButtonPress: 'button-down',
             X.ButtonRelease: 'button-up', X.MotionNotify: 'move', X.FocusIn: 'focus-in', X.FocusOut: 'focus-out'}
    while True:
        event = d.next_event()
        if event.type in names:
            detail = event.detail if event.type not in (X.MotionNotify,) else f'{event.root_x},{event.root_y}'
            log.write(f'{names[event.type]} {detail}\n')
        # A grab moves the focus too, but only for its own time.
        if (event.type == X.FocusOut and event.mode in (X.NotifyNormal, X.NotifyWhileGrabbed)
                and event.detail != X.NotifyPointer and os.environ.get('FERESTRE_TEST_MINIMIZES')):
            state = protocol.event.ClientMessage(
                window=window, client_type=atom('WM_CHANGE_STATE'), data=(32, [Xutil.IconicState, 0, 0, 0, 0]))
            screen.root.send_event(state, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
            d.flush()
            log.write('minimized\n')


main()
