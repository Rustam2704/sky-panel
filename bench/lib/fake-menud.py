#!/usr/bin/env python3
"""Bench stand-in for sky-menud's bus face (plan step 2.4b; the real daemon needs GTK, layer-shell and the netq state).
Owns org.sky.Menu on the PRIVATE bus (/Menu, interface org.sky.Menu: Toggle(s,d), ToggleAt(s,d,d), Close()) and keeps the file
$XDG_RUNTIME_DIR/sky-menu-open exactly as sky-menud does (sky-menud:49-65, 111-115): a menu that opens writes "<x> <y>" (-1 for a missing
coordinate), opening the same menu again closes it (the file is unlinked only when a menu was open), another name switches (the file is
rewritten), Close() closes the open menu. Every call is one line on stdout. SIGTERM ends it; kill -9 leaves the file behind (the
service-loss case: sky-menud cannot unlink it either)."""
import os
import signal
import sys
from gi.repository import Gio, GLib

OPEN = os.path.join(os.environ.get("XDG_RUNTIME_DIR", "/tmp"), "sky-menu-open")
XML = """<node><interface name="org.sky.Menu"><method name="Toggle">
<arg name="name" type="s" direction="in"/><arg name="x" type="d" direction="in"/></method>
<method name="ToggleAt"><arg name="name" type="s" direction="in"/><arg name="x" type="d" direction="in"/><arg name="y" type="d" direction="in"/></method>
<method name="Close"/></interface></node>"""
MENUS = {"audio", "power", "session", "time", "weather", "wifi", "info", "calendar"}
active = None


def say(text):
    print(text, flush=True)


def close():
    global active
    was = active is not None
    active = None
    if was and os.path.lexists(OPEN):
        os.unlink(OPEN)
    return was


def toggle(name, x, y):
    global active
    if active == name:
        close()
        say(f"toggle {name} -> closed")
        return
    active = name
    with open(OPEN, "w") as f:
        f.write(f"{x if x is not None else -1} {y if y is not None else -1}")
    say(f"toggle {name} -> open at {x} {y}")


def call(_conn, _sender, _path, _iface, method, params, invocation):
    if method == "Close":
        say(f"Close was_open={close()}")
        invocation.return_value(None)
        return
    values = params.unpack()
    name = values[0]
    if name not in MENUS:
        invocation.return_dbus_error("org.sky.Menu.Unknown", "Unknown panel menu")
        return
    toggle(name, values[1], values[2] if method == "ToggleAt" else None)
    invocation.return_value(None)


def on_bus(conn, _name):
    conn.register_object("/Menu", Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)


def on_name(_conn, _name):
    say("name acquired")


loop = GLib.MainLoop()
Gio.bus_own_name(Gio.BusType.SESSION, "org.sky.Menu", Gio.BusNameOwnerFlags.NONE, on_bus, on_name, lambda *_: loop.quit())
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
loop.run()
if "--leave-file" not in sys.argv:
    close()
