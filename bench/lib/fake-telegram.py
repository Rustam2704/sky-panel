#!/usr/bin/env python3
"""Bench stand-in for Telegram Desktop's bus face (plan step 2.2g-presence): on the PRIVATE session bus it owns the well-known name
org.telegram.desktop (the Telegram PROCESS, unless --no-name) and emits com.canonical.Unity.LauncherEntry.Update the way Telegram does
(path /com/canonical/unity/launcherentry/1, uri application://org.telegram.desktop.desktop, {count-visible: b, count: x}).
Commands, one per line, read from the fifo given as argv (opened read-write so it never blocks):
  update <0|1> <count>   emit an Update      release   give the bus name back (the process stays)      quit   exit
Every command is answered with one line on stdout. SIGTERM / SIGKILL = the process is gone (connection closed)."""
import os
import signal
import sys
from gi.repository import Gio, GLib

NAME = "org.telegram.desktop"
args = [a for a in sys.argv[1:] if not a.startswith("--")]
own = "--no-name" not in sys.argv[1:]
conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
owner = Gio.bus_own_name_on_connection(conn, NAME, Gio.BusNameOwnerFlags.NONE, None, None) if own else 0
print(f"up unique={conn.get_unique_name()} name={'yes' if own else 'no'}", flush=True)
loop = GLib.MainLoop()


def update(visible, count):
    props = {"count-visible": GLib.Variant("b", visible), "count": GLib.Variant("x", count)}
    conn.emit_signal(None, "/com/canonical/unity/launcherentry/1", "com.canonical.Unity.LauncherEntry", "Update",
                     GLib.Variant("(sa{sv})", ("application://org.telegram.desktop.desktop", props)))


def command(line):
    global owner
    words = line.split()
    if not words:
        return
    if words[0] == "update" and len(words) == 3:
        update(words[1] == "1", int(words[2]))
        print(f"update visible={words[1]} count={words[2]}", flush=True)
    elif words[0] == "release" and owner:
        Gio.bus_unown_name(owner)
        owner = 0
        print("released", flush=True)
    elif words[0] == "quit":
        print("quit", flush=True)
        loop.quit()


if args:
    fd = os.open(args[0], os.O_RDWR)
    chan = GLib.IOChannel.unix_new(fd)
    buf = {"data": b""}

    def readable(source, _cond):
        buf["data"] += os.read(fd, 4096)
        while b"\n" in buf["data"]:
            line, buf["data"] = buf["data"].split(b"\n", 1)
            command(line.decode())
        return True

    GLib.io_add_watch(chan, GLib.PRIORITY_DEFAULT, GLib.IOCondition.IN, readable)
signal.signal(signal.SIGTERM, lambda *_: loop.quit())
loop.run()
