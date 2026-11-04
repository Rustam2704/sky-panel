#!/usr/bin/env python3
"""Bench stand-in for KDE's keyboard layout service (org.kde.keyboard /Layouts org.kde.KeyboardLayouts, kded's keyboard module): the
bench session has none. Owns the name on the PRIVATE bus and answers getLayoutsList (us, ru, ua) and getLayout (0). Runs until SIGTERM."""
import signal
from gi.repository import Gio, GLib

XML = """<node><interface name="org.kde.KeyboardLayouts">
<method name="getLayoutsList"><arg type="a(sss)" direction="out"/></method>
<method name="getLayout"><arg type="u" direction="out"/></method>
<signal name="layoutChanged"><arg type="u"/></signal>
<signal name="layoutListChanged"/></interface></node>"""


def call(_conn, _sender, _path, _iface, method, _params, invocation):
    if method == "getLayoutsList":
        invocation.return_value(GLib.Variant("(a(sss))", ([("us", "English", "English (US)"), ("ru", "Russian", "Russian"), ("ua", "Ukrainian", "Ukrainian")],)))
    elif method == "getLayout":
        invocation.return_value(GLib.Variant("(u)", (0,)))


def on_bus(conn, _name):
    conn.register_object("/Layouts", Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)


loop = GLib.MainLoop()
Gio.bus_own_name(Gio.BusType.SESSION, "org.kde.keyboard", Gio.BusNameOwnerFlags.NONE, on_bus, None, lambda *_: loop.quit())
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
loop.run()
