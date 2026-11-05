#!/usr/bin/env python3
"""Bench stand-in receiver for the two KWin-script reports of the panel identity contract (plan step 5.1).
Owns org.sky.WallpaperState (/SkyWallpaper Set(s), what star-time's sky-wallpaper-state.js reports) on the PRIVATE bus and records every
call of org.sky.PopupState.Set(s) (/PopupState, what the sky-popups KWin script reports) as one JSON line
{"t": <epoch>, "kind": "popup"|"wallpaper", "payload": <parsed argument>} to argv[1]. Runs until SIGTERM.
Since step 2.4b the Rust panel OWNS org.sky.PopupState (it answers the script itself), so the popup reports are not received here but
watched with `dbus-monitor` (method calls to org.sky.PopupState.Set); the real receiver answers them."""
import json
import signal
import subprocess
import sys
import threading
import time
from gi.repository import Gio, GLib

OUT = sys.argv[1]
SERVICES = (("org.sky.WallpaperState", "/SkyWallpaper", "wallpaper"),)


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


def watch_popup_reports():
    """`dbus-monitor` on the private bus (the same tool the clicks scenario uses): every call of org.sky.PopupState.Set becomes a "popup"
    line. The argument is the line after the call header: `   string "<json>"` (printed raw, so the text between the first and the last quote)."""
    proc = subprocess.Popen(["dbus-monitor", "--session", "type='method_call',interface='org.sky.PopupState',member='Set'"],
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, bufsize=1)

    def read():
        waiting = False
        for line in proc.stdout:
            if line.startswith("method call") and "member=Set" in line:
                waiting = True
            elif waiting and line.lstrip().startswith("string "):
                waiting = False
                text = line[line.index('"') + 1:line.rindex('"')]
                try:
                    payload = json.loads(text)
                except ValueError:
                    continue
                with open(OUT, "a", encoding="utf-8") as sink:
                    sink.write(json.dumps({"t": time.time(), "kind": "popup", "payload": payload}) + "\n")

    threading.Thread(target=read, daemon=True).start()
    return proc


monitor = watch_popup_reports()
loop = GLib.MainLoop()
for service in SERVICES:
    own(*service)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
loop.run()
monitor.terminate()
