#!/usr/bin/env python3
"""Bench stand-in for the StatusNotifier side (plan step 4.1): the watcher (org.kde.StatusNotifierWatcher, which plasmashell's system tray owns
on a real desktop) and any number of tray items, all on the PRIVATE bus. Commands arrive one per line on the FIFO given as argv[1]:
  add <n> <id>      item n (own bus name org.sky.bench.sni<n>, object /Item<n>) with that `Id`; announces itself on the watcher
  remove <n>        the item releases its name; the watcher announces the loss (StatusNotifierItemUnregistered)
  quit
Every call an item receives is one stdout line: `item<n> Activate x y`, `item<n> SecondaryActivate x y`, `item<n> ContextMenu x y`,
`item<n> Scroll d o`, `item<n> ProvideXdgActivationToken <token>`. The watcher logs `watcher host <name>` for RegisterStatusNotifierHost."""
import os
import sys
from gi.repository import Gio, GLib

WATCHER_XML = """<node><interface name="org.kde.StatusNotifierWatcher">
<method name="RegisterStatusNotifierItem"><arg name="service" type="s" direction="in"/></method>
<method name="RegisterStatusNotifierHost"><arg name="service" type="s" direction="in"/></method>
<property name="RegisteredStatusNotifierItems" type="as" access="read"/>
<property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
<property name="ProtocolVersion" type="i" access="read"/>
<signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
<signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
<signal name="StatusNotifierHostRegistered"/>
</interface></node>"""
ITEM_XML = """<node><interface name="org.kde.StatusNotifierItem">
<method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
<method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
<method name="ProvideXdgActivationToken"><arg type="s" direction="in"/></method>
<property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/><property name="Title" type="s" access="read"/>
<property name="Status" type="s" access="read"/><property name="WindowId" type="u" access="read"/><property name="IconName" type="s" access="read"/>
<property name="IconPixmap" type="a(iiay)" access="read"/><property name="ItemIsMenu" type="b" access="read"/><property name="Menu" type="o" access="read"/>
<property name="IconThemePath" type="s" access="read"/>
<signal name="NewIcon"/><signal name="NewTitle"/><signal name="NewStatus"><arg type="s"/></signal>
</interface></node>"""


def say(text):
    print(text, flush=True)


conn = Gio.bus_get_sync(Gio.BusType.SESSION, None)
items = {}      # n -> (service string, registration id of the object, owner id of the name)
registered = []
hosts = []


def pixmap(n):
    argb = bytes([255, 40 * n % 256, 160, 220]) * (22 * 22)
    return GLib.Variant("a(iiay)", [(22, 22, list(argb))])


def watcher_call(_c, sender, _p, _i, method, params, inv):
    if method == "RegisterStatusNotifierHost":
        hosts.append(params.unpack()[0])
        say(f"watcher host {hosts[-1]}")
        conn.emit_signal(None, "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher", "StatusNotifierHostRegistered", None)
    inv.return_value(None)


def watcher_prop(_c, _s, _p, _i, name):
    if name == "RegisteredStatusNotifierItems":
        return GLib.Variant("as", registered)
    if name == "IsStatusNotifierHostRegistered":
        return GLib.Variant("b", bool(hosts))
    return GLib.Variant("i", 0)


def add(n, ident):
    name, path = f"org.sky.bench.sni{n}", f"/Item{n}"

    def call(_c, _s, _p, _i, method, params, inv):
        say(f"item{n} {method} " + " ".join(str(v) for v in params.unpack()))
        inv.return_value(None)

    def prop(_c, _s, _p, _i, p):
        table = {"Category": GLib.Variant("s", "ApplicationStatus"), "Id": GLib.Variant("s", ident), "Title": GLib.Variant("s", f"Bench item {n}"),
                 "Status": GLib.Variant("s", "Active"), "WindowId": GLib.Variant("u", 0), "IconName": GLib.Variant("s", ""), "IconPixmap": pixmap(n),
                 "ItemIsMenu": GLib.Variant("b", False), "Menu": GLib.Variant("o", "/NO_DBUSMENU"), "IconThemePath": GLib.Variant("s", "")}
        return table.get(p)

    reg = conn.register_object(path, Gio.DBusNodeInfo.new_for_xml(ITEM_XML).interfaces[0], call, prop, None)

    def acquired(_c, _n):
        service = f"{name}{path}"
        registered.append(service)
        items[n] = (service, reg, owner)
        say(f"item{n} added id={ident}")
        conn.emit_signal(None, "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher", "StatusNotifierItemRegistered", GLib.Variant("(s)", (service,)))

    owner = Gio.bus_own_name_on_connection(conn, name, Gio.BusNameOwnerFlags.NONE, acquired, None)


def remove(n):
    service, reg, owner = items.pop(n)
    registered.remove(service)
    conn.unregister_object(reg)
    Gio.bus_unown_name(owner)
    say(f"item{n} removed")
    conn.emit_signal(None, "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher", "StatusNotifierItemUnregistered", GLib.Variant("(s)", (service,)))


def command(line):
    parts = line.split()
    if not parts:
        return
    if parts[0] == "add":
        add(int(parts[1]), parts[2])
    elif parts[0] == "remove":
        remove(int(parts[1]))
    elif parts[0] == "quit":
        loop.quit()


def on_fifo(channel, _cond):
    line = channel.readline()
    if line:
        command(line)
    return True


conn.register_object("/StatusNotifierWatcher", Gio.DBusNodeInfo.new_for_xml(WATCHER_XML).interfaces[0], watcher_call, watcher_prop, None)
Gio.bus_own_name_on_connection(conn, "org.kde.StatusNotifierWatcher", Gio.BusNameOwnerFlags.NONE, lambda *_: say("watcher ready"), None)
fd = os.open(sys.argv[1], os.O_RDWR | os.O_NONBLOCK)
channel = GLib.IOChannel.unix_new(fd)
channel.set_encoding(None)
channel.set_flags(GLib.IOFlags.NONBLOCK)
channel.set_encoding("utf-8")
GLib.io_add_watch(channel, GLib.PRIORITY_DEFAULT, GLib.IOCondition.IN, on_fifo)
loop = GLib.MainLoop()
loop.run()
