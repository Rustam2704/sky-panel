#!/usr/bin/env python3
"""Bench stand-in receiver for the two KWin-script reports of the panel identity contract (plan step 5.1).
Owns org.sky.PopupState (/PopupState Set(s), what the sky-popups KWin script reports) and org.sky.WallpaperState (/SkyWallpaper Set(s),
what star-time's sky-wallpaper-state.js reports) on the PRIVATE bus and appends every call as one JSON line
{"t": <epoch>, "kind": "popup"|"wallpaper", "payload": <parsed argument>} to argv[1]. Runs until SIGTERM."""
import json
import signal
import sys
import time
from gi.repository import Gio, GLib

OUT = sys.argv[1]
SERVICES = (("org.sky.PopupState", "/PopupState", "popup"), ("org.sky.WallpaperState", "/SkyWallpaper", "wallpaper"))


def xml(iface):
    return f'<node><interface name="{iface}"><method name="Set"><arg type="s" direction="in"/></method></interface></node>'


def handler(kind):
    def call(_conn, _sender, _path, _iface, method, params, invocation):
        if method == "Set":
            with open(OUT, "a", encoding="utf-8") as sink:
                sink.write(json.dumps({"t": time.time(), "kind": kind, "payload": json.loads(params.unpack()[0])}) + "\n")
        invocation.return_value(None)
    return call


def own(name, path, kind):
    def on_bus(conn, _name):
        conn.register_object(path, Gio.DBusNodeInfo.new_for_xml(xml(name)).interfaces[0], handler(kind), None, None)
    Gio.bus_own_name(Gio.BusType.SESSION, name, Gio.BusNameOwnerFlags.NONE, on_bus, None, lambda *_: loop.quit())


loop = GLib.MainLoop()
for service in SERVICES:
    own(*service)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
loop.run()
