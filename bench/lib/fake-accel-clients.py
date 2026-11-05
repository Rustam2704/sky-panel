#!/usr/bin/env python3
"""Bench recorder clients of KDE's global shortcut service (plan steps 2.1b/2.6): the bench KWin hosts the REAL org.kde.kglobalaccel; the stock
components the panel's clicks invoke do not exist in the bench (no plasmashell / kmix), so this script registers them the way KGlobalAccel
does (doRegister of the action id [component, action, component friendly, action friendly]) and prints one line for every
globalShortcutPressed the service emits on their component paths:
  plasmashell  "activate application launcher"      (the apple: invokeShortcut)
  kmix         "increase_volume" / "decrease_volume" (the wheel over audio)
Output (stdout, one line each, flushed): `registered <component> <action>` / `pressed <component> <action>`. SIGTERM ends it."""
import signal
import sys
from gi.repository import Gio, GLib

ACTIONS = {
    "plasmashell": ("Plasma", ["activate application launcher"]),
    "kmix": ("Volume", ["increase_volume", "decrease_volume"]),
}
conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
manager = Gio.DBusProxy.new_sync(conn, Gio.DBusProxyFlags.NONE, None, "org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel", None)


def on_signal(_c, _sender, path, _iface, _name, params, *_):
    component, action, _ts = params.unpack()
    print(f"pressed {component} {action}", flush=True)


for component, (friendly, actions) in ACTIONS.items():
    for action in actions:
        manager.call_sync("doRegister", GLib.Variant("(as)", ([component, action, friendly, action],)), Gio.DBusCallFlags.NONE, 5000, None)
        print(f"registered {component} {action}", flush=True)
    path = manager.call_sync("getComponent", GLib.Variant("(s)", (component,)), Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
    conn.signal_subscribe("org.kde.kglobalaccel", "org.kde.kglobalaccel.Component", "globalShortcutPressed", path, None, Gio.DBusSignalFlags.NONE, on_signal, None)
    print(f"component {component} {path}", flush=True)

loop = GLib.MainLoop()
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
loop.run()
