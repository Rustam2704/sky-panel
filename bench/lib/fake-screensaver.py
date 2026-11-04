#!/usr/bin/env python3
"""Bench stand-in for org.freedesktop.ScreenSaver (the bench session has no screen locker; plan step 1.7).
Owns the name on the PRIVATE bus, serves /ScreenSaver GetActive, and flips `active` on SIGUSR1 announcing the change with the
signal org.freedesktop.ScreenSaver.ActiveChanged(b) exactly like kscreenlocker. Starts inactive unless argv[1] == "active".
Runs until SIGTERM; dying releases the name (the service-loss case)."""
import signal
import sys
from gi.repository import Gio, GLib

XML = """<node><interface name="org.freedesktop.ScreenSaver">
<method name="GetActive"><arg type="b" direction="out"/></method>
<signal name="ActiveChanged"><arg type="b"/></signal></interface></node>"""
state = {"active": len(sys.argv) > 1 and sys.argv[1] == "active", "conn": None}


def call(_conn, _sender, _path, _iface, method, _params, invocation):
    if method == "GetActive":
        invocation.return_value(GLib.Variant("(b)", (state["active"],)))


def on_bus(conn, _name):
    state["conn"] = conn
    conn.register_object("/ScreenSaver", Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0], call, None, None)


def flip():
    state["active"] = not state["active"]
    state["conn"].emit_signal(None, "/ScreenSaver", "org.freedesktop.ScreenSaver", "ActiveChanged",
                              GLib.Variant("(b)", (state["active"],)))
    print("ActiveChanged", state["active"], flush=True)
    return GLib.SOURCE_CONTINUE


loop = GLib.MainLoop()
Gio.bus_own_name(Gio.BusType.SESSION, "org.freedesktop.ScreenSaver", Gio.BusNameOwnerFlags.NONE, on_bus, None, lambda *_: loop.quit())
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, flip)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
loop.run()
