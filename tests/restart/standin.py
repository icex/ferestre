"""A stand-in for a game with a window, for ferestre-room: Python and libX11, no Wine. It lets go of
its window when it is asked to, as Ferestre's Wine does (crates/ferestre-room/src/window.rs), and
counts on. standin.py LOG"""
import ctypes, hashlib, os, sys, time
x = ctypes.CDLL('libX11.so.6')
x.XOpenDisplay.restype = ctypes.c_void_p
x.XDefaultRootWindow.restype = x.XCreateSimpleWindow.restype = x.XInternAtom.restype = ctypes.c_ulong
D, W = ctypes.c_void_p, ctypes.c_ulong
folder, last = os.environ.get('FERESTRE_AWAY_DIR'), bytes.fromhex(os.environ.get('FERESTRE_AWAY_KEY', ''))
away, log = False, open(sys.argv[1], 'a')


def opened():
    while not (display := x.XOpenDisplay(None)):
        time.sleep(.2)
    window = x.XCreateSimpleWindow(D(display), W(x.XDefaultRootWindow(D(display))), 0, 0, 400, 300, 0, W(0), W(0x336699))
    x.XStoreName(D(display), W(window), b'Stand-in')
    pid = ctypes.c_long(int(os.environ.get('OUTSIDE', os.getpid())))
    x.XChangeProperty(D(display), W(window), W(x.XInternAtom(D(display), b'_NET_WM_PID', 0)), W(6), 32, 0,
                      ctypes.byref(pid), 1)
    x.XMapWindow(D(display), W(window))
    x.XFlush(D(display))
    return display


def asked():
    """Whether the last request wants it to be away."""
    global last, away
    try:
        value = bytes.fromhex(open(folder + '/ask').read())
    except (OSError, ValueError):
        return away
    step, count = value, 0
    while step != last and count < 65536:
        step, count = hashlib.sha256(step).digest(), count + 1
    if step == last:
        away, last = away ^ (count % 2 == 1), value
    return away


def answer(state):
    if folder:
        name = f'display.{os.getpid()}'
        with open(f'{folder}/.{name}', 'w') as f:
            f.write(state + '\n')
        os.rename(f'{folder}/.{name}', f'{folder}/{name}')


memory = bytearray(os.urandom(1 << 20) * 64)
sum_ = hashlib.sha256(memory).digest()
display = opened()
answer('here')
for n in range(1 << 30):
    if folder and asked() != (display is None):
        if display:
            x.XCloseDisplay(D(display))
            display = None
            answer('away')
        else:
            display = opened()
            answer('here')
    if n % 5 == 0:
        bad = int(n % 25 == 0 and hashlib.sha256(memory).digest() != sum_)
        log.write(f'{n // 5} {"away" if display is None else "here"} bad {bad}\n')
        log.flush()
    time.sleep(.2)
