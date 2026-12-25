#!/usr/bin/env python3
"""A stand-in for the desktop's GlobalShortcuts portal, on a private bus.

    fake_shortcuts_portal.py STATE

STATE is a folder. The shortcuts the "desktop" knows are in STATE/shortcuts,
as JSON {id: keys}; every call is a line of STATE/calls. The test tells it what
to do by lines on standard input:

    answer N       what the next BindShortcuts gets: 0 granted, 1 refused,
                   2 GNOME's word for a cancelled question
    menu no        Ferestre has no entry in the application menu
    quiet yes      as GNOME: nothing is listed to a session that has not bound,
                   and it cannot open the settings either
    press ID       the player presses the shortcut. As on KDE only a session
                   that bound it hears that
    keys ID KEYS   the player changes its keys, or takes them away

It prints "ready" once it has its name.
"""
import json
from pathlib import Path
import sys

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

DESKTOP = "/org/freedesktop/portal/desktop"
XML = """
<node>
  <interface name="org.freedesktop.portal.GlobalShortcuts">
    <method name="CreateSession">
      <arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
    <method name="BindShortcuts">
      <arg type="o" direction="in"/><arg type="a(sa{sv})" direction="in"/>
      <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
      <arg type="o" direction="out"/></method>
    <method name="ListShortcuts">
      <arg type="o" direction="in"/><arg type="a{sv}" direction="in"/>
      <arg type="o" direction="out"/></method>
    <method name="ConfigureShortcuts">
      <arg type="o" direction="in"/><arg type="s" direction="in"/>
      <arg type="a{sv}" direction="in"/></method>
    <signal name="Activated">
      <arg type="o"/><arg type="s"/><arg type="t"/><arg type="a{sv}"/></signal>
    <signal name="ShortcutsChanged"><arg type="o"/><arg type="a(sa{sv})"/></signal>
    <property name="version" type="u" access="read"/>
  </interface>
  <interface name="org.freedesktop.host.portal.Registry">
    <method name="Register">
      <arg type="s" direction="in"/><arg type="a{sv}" direction="in"/></method>
  </interface>
</node>
"""


class Portal:
    def __init__(self, bus, state):
        self.bus, self.state = bus, state
        self.answer = 0
        self.in_menu = True
        self.quiet = False
        self.sessions = {}
        self.bound = set()
        for interface in Gio.DBusNodeInfo.new_for_xml(XML).interfaces:
            bus.register_object(DESKTOP, interface, self.call, lambda *a: GLib.Variant("u", 2), None)

    def known(self):
        path = self.state / "shortcuts"
        return json.loads(path.read_text()) if path.exists() else {}

    def listed(self):
        return GLib.Variant("a(sa{sv})", [
            (id, {"description": GLib.Variant("s", id),
                  "trigger_description": GLib.Variant("s", keys)})
            for id, keys in self.known().items()])

    def note(self, method, *about):
        with (self.state / "calls").open("a") as f:
            print(json.dumps([method, *about]), file=f)

    def call(self, bus, sender, path, interface, method, parameters, invocation):
        args = parameters.unpack()
        if method == "Register":
            self.note(method, args[0])
            return invocation.return_value(None)
        if method == "ConfigureShortcuts":
            if self.quiet and args[0] not in self.bound:
                return invocation.return_dbus_error("org.freedesktop.DBus.Error.InvalidArgs",
                                                    "Session not bound")
            self.note(method)
            return invocation.return_value(None)
        if method == "CreateSession" and not self.in_menu:
            return invocation.return_dbus_error("org.freedesktop.portal.Error.NotAllowed",
                                                "An app id is required")
        options = args[-1]
        client = sender.lstrip(":").replace(".", "_")
        request = f"{DESKTOP}/request/{client}/{options['handle_token']}"
        code, results = 0, {}
        if method == "CreateSession":
            session = f"{DESKTOP}/session/{client}/{options['session_handle_token']}"
            self.sessions[session] = sender
            results["session_handle"] = GLib.Variant("s", session)
            self.note(method)
        elif args[0] not in self.sessions:
            return invocation.return_dbus_error("org.freedesktop.portal.Error.NotFound", "session")
        elif method == "ListShortcuts":
            self.note(method)
            if not self.quiet or args[0] in self.bound:
                results["shortcuts"] = self.listed()
            else:
                results["shortcuts"] = GLib.Variant("a(sa{sv})", [])
        else:
            self.note(method, args[1])
            code = self.answer
            if code == 0:
                self.bound.add(args[0])
                known = self.known()
                for id, about in args[1]:
                    # The player is asked only about one that is not known.
                    known.setdefault(id, about["preferred_trigger"].replace("LOGO", "Meta").title())
                (self.state / "shortcuts").write_text(json.dumps(known))
                results["shortcuts"] = self.listed()
        invocation.return_value(GLib.Variant("(o)", (request,)))
        bus.emit_signal(sender, request, "org.freedesktop.portal.Request", "Response",
                        GLib.Variant("(ua{sv})", (code, results)))

    def signal(self, name, about):
        for session, sender in self.sessions.items():
            if name == "Activated" and session not in self.bound:
                continue
            self.bus.emit_signal(sender, DESKTOP, "org.freedesktop.portal.GlobalShortcuts", name,
                                 GLib.Variant.new_tuple(GLib.Variant("o", session), *about))

    def told(self, source, _condition):
        line = source.readline()
        if not line:
            loop.quit()
            return False
        words = line.decode().split()
        if words[0] == "answer":
            self.answer = int(words[1])
        elif words[0] == "menu":
            self.in_menu = words[1] == "yes"
        elif words[0] == "quiet":
            self.quiet = words[1] == "yes"
        elif words[0] == "press":
            self.signal("Activated", (GLib.Variant("s", words[1]), GLib.Variant("t", 0),
                                      GLib.Variant("a{sv}", {})))
        elif words[0] == "keys":
            known = self.known()
            known[words[1]] = " ".join(words[2:])
            (self.state / "shortcuts").write_text(json.dumps(known))
            self.signal("ShortcutsChanged", (self.listed(),))
        return True


loop = GLib.MainLoop()


def main():
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    portal = Portal(bus, Path(sys.argv[1]))
    # GTK may have started the desktop's own portal by now, which gives way.
    Gio.bus_own_name_on_connection(bus, "org.freedesktop.portal.Desktop",
                                   Gio.BusNameOwnerFlags.REPLACE,
                                   lambda *a: print("ready", flush=True), None)
    # Unbuffered, so that no line waits where the main loop does not see it.
    source = open(0, "rb", buffering=0)
    GLib.io_add_watch(0, GLib.IO_IN | GLib.IO_HUP, lambda _fd, c: portal.told(source, c))
    loop.run()


if __name__ == "__main__":
    main()
