"""A pointer and keyboard for a private KWin or Sway session.

A very small Wayland client: it binds the compositor's own testing or remote
control protocol and sends events through it, so they take the same way
through the compositor as a real device's. KWin offers org_kde_kwin_fake_input,
Sway the wlroots virtual pointer and the virtual keyboard.
"""
import os
import socket
import struct
import subprocess
import tempfile
import time

LEFT = 0x110
LEFT_CTRL = 29
LEFT_SHIFT = 42


def fixed(value):
    return struct.pack('=i', round(value * 256))


def word(value):
    return struct.pack('=I', value)


def text(value):
    data = value.encode() + b'\0'
    return word(len(data)) + data + b'\0' * (-len(data) % 4)


class Wayland:
    """One connection. Events are read and dropped, except the registry's."""

    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(path)
        self.last = 1
        self.globals = {}
        self.registry = self.new()
        self.send(1, 1, word(self.registry))
        self.sync()

    def new(self):
        self.last += 1
        return self.last

    def send(self, target, opcode, body=b'', fds=()):
        data = struct.pack('=II', target, (len(body) + 8) << 16 | opcode) + body
        if fds:
            socket.send_fds(self.sock, [data], fds)
        else:
            self.sock.sendall(data)

    def receive(self, size):
        data = b''
        while len(data) < size:
            part = self.sock.recv(size - len(data))
            if not part:
                raise RuntimeError('the compositor closed the connection')
            data += part
        return data

    def sync(self):
        callback = self.new()
        self.send(1, 0, word(callback))
        while True:
            target, size = struct.unpack('=II', self.receive(8))
            body = self.receive((size >> 16) - 8)
            if target == callback:
                return
            if target == 1 and size & 0xffff == 0:
                raise RuntimeError(f'protocol error: {body[12:]!r}')
            if target == self.registry and size & 0xffff == 0:
                name, length = struct.unpack_from('=II', body)
                self.globals[body[8:8 + length - 1].decode()] = name

    def bind(self, interface, version):
        if interface not in self.globals:
            raise RuntimeError(f'the compositor has no {interface}')
        made = self.new()
        self.send(self.registry, 0, word(self.globals[interface]) + text(interface)
                  + word(version) + word(made))
        return made


class KWinInput:
    def __init__(self, path):
        self.wl = Wayland(path)
        self.fake = self.wl.bind('org_kde_kwin_fake_input', 4)
        self.wl.send(self.fake, 0, text('test') + text('test'))
        self.wl.sync()

    def absolute(self, x, y, size):
        self.wl.send(self.fake, 9, fixed(x) + fixed(y))
        self.wl.sync()

    def relative(self, dx, dy):
        self.wl.send(self.fake, 1, fixed(dx) + fixed(dy))
        self.wl.sync()

    def button(self, down):
        self.wl.send(self.fake, 2, word(LEFT) + word(down))
        self.wl.sync()

    def key(self, code, down):
        self.wl.send(self.fake, 10, word(code) + word(down))
        self.wl.sync()


class WlrootsInput:
    def __init__(self, path):
        self.wl = Wayland(path)
        seat = self.wl.bind('wl_seat', 1)
        manager = self.wl.bind('zwlr_virtual_pointer_manager_v1', 1)
        self.pointer = self.wl.new()
        self.wl.send(manager, 0, word(seat) + word(self.pointer))
        manager = self.wl.bind('zwp_virtual_keyboard_manager_v1', 1)
        self.keyboard = self.wl.new()
        self.wl.send(manager, 0, word(seat) + word(self.keyboard))
        keymap = subprocess.check_output(['xkbcli', 'compile-keymap', '--layout', 'us']) + b'\0'
        with tempfile.TemporaryFile() as file:
            file.write(keymap)
            file.flush()
            self.wl.send(self.keyboard, 0, word(1) + word(len(keymap)), [file.fileno()])
        self.wl.sync()

    @staticmethod
    def now():
        return word(time.monotonic_ns() // 1_000_000 & 0xffffffff)

    def frame(self):
        self.wl.send(self.pointer, 4)
        self.wl.sync()

    def absolute(self, x, y, size):
        self.wl.send(self.pointer, 1, self.now() + word(round(x)) + word(round(y))
                     + word(size[0]) + word(size[1]))
        self.frame()

    def relative(self, dx, dy):
        self.wl.send(self.pointer, 0, self.now() + fixed(dx) + fixed(dy))
        self.frame()

    def button(self, down):
        self.wl.send(self.pointer, 2, self.now() + word(LEFT) + word(down))
        self.frame()

    def key(self, code, down):
        self.wl.send(self.keyboard, 1, self.now() + word(code) + word(down))
        held = {LEFT_CTRL: 4, LEFT_SHIFT: 1}.get(code)
        if held:
            # Sway leaves it to the program to say what a virtual key holds.
            self.wl.send(self.keyboard, 2, word(held * down) + word(0) * 3)
        self.wl.sync()
