"""Whoever ends a session, for tests/gui_shutdown_guard.py: logind on a private
system bus and, if it is asked to, GNOME's session manager on the session bus or
one like Plasma's, which speaks the X session management protocol through the
server's half of libSM.

    fake_session_end.py nobody|gnome|plasma

It prints a line for all that is done to it, and does what it is told on standard
input: see `orders`. Nothing here can shut anything down.
"""
import ctypes
import os
import sys

import gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

LOGIND = Gio.DBusNodeInfo.new_for_xml('''<node><interface name="org.freedesktop.login1.Manager">
<method name="Inhibit"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="s" direction="in"/><arg type="h" direction="out"/></method>
</interface></node>''').interfaces[0]
GNOME = Gio.DBusNodeInfo.new_for_xml('''<node><interface name="org.gnome.SessionManager">
<method name="RegisterClient"><arg type="s" direction="in"/><arg type="s" direction="in"/>
<arg type="o" direction="out"/></method>
</interface><interface name="org.gnome.SessionManager.ClientPrivate">
<method name="EndSessionResponse"><arg type="b" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>''').interfaces
CLIENT, OTHER = '/org/gnome/SessionManager/Client7', '/org/gnome/SessionManager/Client8'


def say(*what):
    print(*what, sep='|', flush=True)


# logind: a lock is held for as long as the other end of a pipe is open.
def inhibit(bus, sender, path, interface, method, arguments, invocation):
    what, who, why, mode = arguments.unpack()
    ours, theirs = os.pipe()
    say('lock', mode, what, who, why)

    def gone(*_):
        os.close(ours)
        say('unlock', mode)
        return False
    GLib.io_add_watch(ours, GLib.PRIORITY_DEFAULT, GLib.IOCondition.HUP, gone)
    files = Gio.UnixFDList.new()
    at = files.append(theirs)
    os.close(theirs)
    invocation.return_value_with_unix_fd_list(GLib.Variant('(h)', (at,)), files)


# GNOME's.
def gnome(bus, sender, path, interface, method, arguments, invocation):
    if method == 'RegisterClient':
        # The accessibility service is one too.
        name = arguments.unpack()[0]
        is_ours = 'ferestre' in name
        if is_ours:
            say('registered', name)
        invocation.return_value(GLib.Variant('(o)', (CLIENT if is_ours else OTHER,)))
    else:
        say('response', *arguments.unpack())
        invocation.return_value(None)


# Plasma's. The declarations are those of SMlib.h and ICElib.h.
P, I = ctypes.c_void_p, ctypes.c_int
NAMES = ('register', 'ask', 'answered', 'save', 'phase2', 'saved', 'close', 'set', 'delete', 'get')
KINDS = {
    'register': ctypes.CFUNCTYPE(I, P, P, P), 'ask': ctypes.CFUNCTYPE(None, P, P, I),
    'answered': ctypes.CFUNCTYPE(None, P, P, I), 'save': ctypes.CFUNCTYPE(None, P, P, I, I, I, I, I),
    'phase2': ctypes.CFUNCTYPE(None, P, P), 'saved': ctypes.CFUNCTYPE(None, P, P, I),
    'close': ctypes.CFUNCTYPE(None, P, P, I, P), 'set': ctypes.CFUNCTYPE(None, P, P, I, P),
    'delete': ctypes.CFUNCTYPE(None, P, P, I, P), 'get': ctypes.CFUNCTYPE(None, P, P)}


class Callbacks(ctypes.Structure):
    _fields_ = [part for name in NAMES for part in ((name, KINDS[name]), (name + '_data', P))]


NEW_CLIENT = ctypes.CFUNCTYPE(I, P, P, ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(Callbacks), ctypes.POINTER(P))
ANY_HOST = ctypes.CFUNCTYPE(I, ctypes.c_char_p)
BROKEN = ctypes.CFUNCTYPE(None, P)


class Plasma:
    def __init__(self):
        self.sm, self.ice = ctypes.CDLL('libSM.so.6'), ctypes.CDLL('libICE.so.6')
        for library, name in ((self.sm, 'SmsGenerateClientID'), (self.ice, 'IceAcceptConnection'),
                              (self.ice, 'IceComposeNetworkIdList'), (self.sm, 'SmsGetIceConnection')):
            getattr(library, name).restype = P
        self.connection = None
        does = {
            'register': self.register, 'ask': lambda c, d, kind: say('ask'),
            'answered': lambda c, d, cancels: say('answered', bool(cancels)),
            'save': lambda *_: None, 'phase2': lambda *_: None,
            'saved': lambda c, d, good: say('saved', bool(good)), 'close': self.closed,
            'set': lambda *_: say('introduced'), 'delete': lambda *_: None, 'get': lambda *_: None}
        self.callbacks = Callbacks(**{name: KINDS[name](does[name]) for name in NAMES})
        self.new, self.any = NEW_CLIENT(self.accept_client), ANY_HOST(lambda _: 1)
        self.broken = BROKEN(lambda _: None)
        why = ctypes.create_string_buffer(256)
        assert self.sm.SmsInitialize(b'Test', b'1', self.new, None, self.any, 256, why), why.value
        self.ice.IceSetIOErrorHandler(self.broken)
        # As ksmserver: nobody from outside.
        self.ice._IceTransNoListen(b'tcp')
        count, listens = I(), ctypes.POINTER(P)()
        assert self.ice.IceListenForConnections(ctypes.byref(count), ctypes.byref(listens), 256, why), why.value
        for number in range(count.value):
            listen = P(listens[number])
            self.ice.IceSetHostBasedAuthProc(listen, self.any)
            GLib.io_add_watch(self.ice.IceGetListenConnectionNumber(listen), GLib.PRIORITY_DEFAULT,
                              GLib.IOCondition.IN, self.accept, listen)
        ids = self.ice.IceComposeNetworkIdList(count, listens)
        say('address', ctypes.string_at(ids).decode())

    def accept(self, _fd, _condition, listen):
        ice = P(self.ice.IceAcceptConnection(listen, ctypes.byref(I())))
        GLib.io_add_watch(self.ice.IceConnectionNumber(ice), GLib.PRIORITY_DEFAULT,
                          GLib.IOCondition.IN | GLib.IOCondition.HUP, self.read, ice)
        return True

    def read(self, _fd, _condition, ice):
        status = self.ice.IceProcessMessages(ice, None, None)
        if status == 1:                     # An IO error: the client is gone.
            if self.connection:             # Without a goodbye.
                say('left')
            self.connection = None
            self.ice.IceSetShutdownNegotiation(ice, 0)
            self.ice.IceCloseConnection(ice)
        return status == 0

    def accept_client(self, connection, _data, mask, callbacks, _why):
        self.connection = P(connection)
        mask[0] = (1 << len(NAMES)) - 1
        ctypes.memmove(callbacks, ctypes.byref(self.callbacks), ctypes.sizeof(Callbacks))
        return 1

    def register(self, connection, _data, _previous):
        self.sm.SmsRegisterClientReply(P(connection), P(self.sm.SmsGenerateClientID(P(connection))))
        # As ksmserver does: a first save, which is not for a shutdown.
        self.sm.SmsSaveYourself(P(connection), 1, 0, 0, 0)
        say('registered', 'plasma')
        return 1

    def closed(self, connection, _data, _count, _why):
        say('left')
        self.connection = None
        self.sm.SmsCleanUp(P(connection))

    def order(self, name):
        if name == 'back':
            Gio.bus_unown_name(self.ends)
            return
        if name == 'die':
            self.ends = Gio.bus_own_name_on_connection(session, 'org.kde.Shutdown', 0, None, None)
            session.call_sync('org.freedesktop.DBus', '/', 'org.freedesktop.DBus', 'GetId', None, None, 0, -1, None)
        do = {'save': lambda c: self.sm.SmsSaveYourself(c, 2, 1, 2, 0), 'ask': self.sm.SmsInteract,
              'cancel': self.sm.SmsShutdownCancelled, 'die': self.sm.SmsDie}[name]
        do(self.connection)


def orders(fd, _condition):
    """`save`, `ask`, `cancel` and `die` are Plasma's, and `back` if the session goes on after
    all that, as when a window does not close. A signal's name with `other`
    behind it is one of GNOME's to another client, `down true|false` is logind's."""
    line = sys.stdin.readline().split()
    if not line:
        loop.quit()
        return False
    if line[0] == 'down':
        system.emit_signal(None, '/org/freedesktop/login1', 'org.freedesktop.login1.Manager', 'PrepareForShutdown',
                           GLib.Variant('(b)', (line[1] == 'true',)))
    elif plasma:
        plasma.order(line[0])
    else:
        session.emit_signal(None, OTHER if line[1:] else CLIENT, 'org.gnome.SessionManager.ClientPrivate', line[0],
                            GLib.Variant('(u)', (0,)) if line[0].endswith('EndSession') and line[0][0] != 'C' else None)
    return True


loop = GLib.MainLoop()
system = Gio.bus_get_sync(Gio.BusType.SYSTEM)
system.register_object('/org/freedesktop/login1', LOGIND, inhibit, None, None)
Gio.bus_own_name_on_connection(system, 'org.freedesktop.login1', 0, None, None)
session, plasma = Gio.bus_get_sync(Gio.BusType.SESSION), None
if sys.argv[1] == 'gnome':
    session.register_object('/org/gnome/SessionManager', GNOME[0], gnome, None, None)
    session.register_object(CLIENT, GNOME[1], gnome, None, None)
    session.register_object(OTHER, GNOME[1], lambda *all: all[-1].return_value(None), None, None)
    Gio.bus_own_name_on_connection(session, 'org.gnome.SessionManager', 0, None, None)
elif sys.argv[1] == 'plasma':
    plasma = Plasma()
GLib.io_add_watch(sys.stdin.fileno(), GLib.PRIORITY_DEFAULT, GLib.IOCondition.IN | GLib.IOCondition.HUP, orders)
GLib.timeout_add(200, lambda: say('ready'))
loop.run()
