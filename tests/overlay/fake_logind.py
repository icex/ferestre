"""logind on a private system bus, for tests/overlay_checks.py. It has one
session, and says what it is told to on standard input: `Lock`, `Unlock`,
`LockedHint true|false` or `PrepareForSleep true|false`."""
import sys
import threading

import gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

ROOT, SESSION = '/org/freedesktop/login1', '/org/freedesktop/login1/session/_31'
MANAGER = Gio.DBusNodeInfo.new_for_xml('''<node><interface name="org.freedesktop.login1.Manager">
<method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
</interface></node>''').interfaces[0]


def call(bus, sender, path, interface, method, parameters, invocation):
    invocation.return_value(GLib.Variant('(o)', (SESSION,)))


def orders(bus):
    for line in sys.stdin:
        name, *value = line.split()
        on = value == ['true']
        if name == 'LockedHint':
            body = GLib.Variant('(sa{sv}as)', ('org.freedesktop.login1.Session',
                                               {'LockedHint': GLib.Variant('b', on)}, []))
            bus.emit_signal(None, SESSION, 'org.freedesktop.DBus.Properties', 'PropertiesChanged', body)
        elif name == 'PrepareForSleep':
            bus.emit_signal(None, ROOT, 'org.freedesktop.login1.Manager', name, GLib.Variant('(b)', (on,)))
        else:
            bus.emit_signal(None, SESSION, 'org.freedesktop.login1.Session', name, None)
    loop.quit()


def owned(bus, name):
    print('ready', flush=True)
    threading.Thread(target=orders, args=(bus,), daemon=True).start()


loop = GLib.MainLoop()
Gio.bus_own_name(Gio.BusType.SYSTEM, 'org.freedesktop.login1', Gio.BusNameOwnerFlags.NONE,
                 lambda bus, name: bus.register_object(ROOT, MANAGER, call, None, None), owned, None)
loop.run()
