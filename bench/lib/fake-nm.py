#!/usr/bin/env python3
"""Bench stand-in for NetworkManager on a PRIVATE "system" bus (DBUS_SYSTEM_BUS_ADDRESS of the bench): the objects, properties
and methods the panel's network menu reads and calls (rust/sky-panel/src/data/wifi_menu/live.rs). One Wi-Fi device, three
access points — "Bench Home" (saved, WPA2), "Bench Cafe" (new, WPA2), "Bench Open" (new, open) — and one saved profile.
Every call is one line on stdout (the key of AddAndActivateConnection included: bench only, a made-up key)."""
import os
import sys
from gi.repository import Gio, GLib

NM = "org.freedesktop.NetworkManager"
ROOT = "/org/freedesktop/NetworkManager"
DEV = ROOT + "/Devices/1"
APS = {ROOT + "/AccessPoint/1": ("Bench Home", 90, 0x188), ROOT + "/AccessPoint/2": ("Bench Cafe", 80, 0x188), ROOT + "/AccessPoint/3": ("Bench Open", 60, 0)}
# FAKE_NM_MORE=<n>: n more open networks, each weaker than the one before (a list long enough to be scrolled)
for _n in range(int(os.environ.get("FAKE_NM_MORE", "0"))):
    APS[ROOT + f"/AccessPoint/{4 + _n}"] = (f"Bench Far {_n + 1}", 50 - _n, 0)
PROFILE = ROOT + "/Settings/1"
state = {"WirelessEnabled": True, "WwanEnabled": True}


def say(text):
    print(text, flush=True)


XML = """<node>
<interface name="org.freedesktop.NetworkManager">
 <property name="WirelessEnabled" type="b" access="readwrite"/><property name="WirelessHardwareEnabled" type="b" access="read"/>
 <property name="WwanEnabled" type="b" access="readwrite"/><property name="Version" type="s" access="read"/>
 <property name="ActiveConnections" type="ao" access="read"/>
 <method name="GetDevices"><arg type="ao" direction="out"/></method>
 <method name="ActivateConnection"><arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="out"/></method>
 <method name="AddAndActivateConnection"><arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="out"/><arg type="o" direction="out"/></method>
 <method name="AddAndActivateConnection2"><arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/><arg type="o" direction="out"/><arg type="a{sv}" direction="out"/></method>
 <method name="DeactivateConnection"><arg type="o" direction="in"/></method>
</interface>
<interface name="org.freedesktop.NetworkManager.Device">
 <property name="DeviceType" type="u" access="read"/><property name="Managed" type="b" access="read"/>
 <property name="AvailableConnections" type="ao" access="read"/><property name="StateReason" type="(uu)" access="read"/>
 <property name="Ip4Config" type="o" access="read"/><property name="State" type="u" access="read"/>
 <property name="Interface" type="s" access="read"/><property name="HwAddress" type="s" access="read"/>
 <method name="Disconnect"/>
</interface>
<interface name="org.freedesktop.NetworkManager.Device.Wireless">
 <property name="LastScan" type="x" access="read"/><property name="Bitrate" type="u" access="read"/><property name="WirelessCapabilities" type="u" access="read"/>
 <method name="GetAccessPoints"><arg type="ao" direction="out"/></method>
 <method name="RequestScan"><arg type="a{sv}" direction="in"/></method>
</interface>
<interface name="org.freedesktop.NetworkManager.AccessPoint">
 <property name="Ssid" type="ay" access="read"/><property name="Strength" type="y" access="read"/><property name="Flags" type="u" access="read"/>
 <property name="WpaFlags" type="u" access="read"/><property name="RsnFlags" type="u" access="read"/><property name="Mode" type="u" access="read"/>
 <property name="HwAddress" type="s" access="read"/><property name="Frequency" type="u" access="read"/>
</interface>
<interface name="org.freedesktop.NetworkManager.Settings"><method name="ListConnections"><arg type="ao" direction="out"/></method></interface>
<interface name="org.freedesktop.NetworkManager.Settings.Connection"><method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method></interface>
</node>"""
INFO = {i.name: i for i in Gio.DBusNodeInfo.new_for_xml(XML).interfaces}


def prop(path, iface, name):
    short = iface.rsplit(".", 1)[-1]
    if short == "NetworkManager":
        return {"WirelessEnabled": GLib.Variant("b", state["WirelessEnabled"]), "WirelessHardwareEnabled": GLib.Variant("b", True),
                "WwanEnabled": GLib.Variant("b", state["WwanEnabled"]), "Version": GLib.Variant("s", "1.58.1"),
                "ActiveConnections": GLib.Variant("ao", [])}[name]
    if short == "Device":
        return {"DeviceType": GLib.Variant("u", 2), "Managed": GLib.Variant("b", True), "AvailableConnections": GLib.Variant("ao", [PROFILE]),
                "StateReason": GLib.Variant("(uu)", (30, 0)), "Ip4Config": GLib.Variant("o", "/"), "State": GLib.Variant("u", 30),
                "Interface": GLib.Variant("s", "wlbench0"), "HwAddress": GLib.Variant("s", "02:00:00:00:00:01")}[name]
    if short == "Wireless":
        return {"LastScan": GLib.Variant("x", -1), "Bitrate": GLib.Variant("u", 0), "WirelessCapabilities": GLib.Variant("u", 0x40)}[name]
    ssid, strength, rsn = APS[path]
    return {"Ssid": GLib.Variant("ay", ssid.encode()), "Strength": GLib.Variant("y", strength), "Flags": GLib.Variant("u", 1 if rsn else 0),
            "WpaFlags": GLib.Variant("u", 0), "RsnFlags": GLib.Variant("u", rsn), "Mode": GLib.Variant("u", 2),
            "HwAddress": GLib.Variant("s", "02:00:00:00:01:%02x" % int(path.rsplit("/", 1)[1])), "Frequency": GLib.Variant("u", 5180)}[name]


def call(_bus, _sender, path, iface, method, params, invocation):
    args = params.unpack()
    if method == "GetDevices":
        invocation.return_value(GLib.Variant("(ao)", ([DEV],)))
    elif method == "GetAccessPoints":
        invocation.return_value(GLib.Variant("(ao)", (list(APS),)))
    elif method == "ListConnections":
        invocation.return_value(GLib.Variant("(ao)", ([PROFILE],)))
    elif method == "GetSettings":
        invocation.return_value(GLib.Variant("(a{sa{sv}})", ({
            "connection": {"id": GLib.Variant("s", "Bench Home"), "uuid": GLib.Variant("s", "11111111-1111-4111-8111-111111111111"),
                           "type": GLib.Variant("s", "802-11-wireless"), "timestamp": GLib.Variant("t", 1700000000)},
            "802-11-wireless": {"ssid": GLib.Variant("ay", b"Bench Home"), "mode": GLib.Variant("s", "infrastructure")},
            "802-11-wireless-security": {"key-mgmt": GLib.Variant("s", "wpa-psk")}},)))
    elif method == "ActivateConnection":
        say(f"ActivateConnection connection={args[0]} device={args[1]} ap={args[2]}")
        invocation.return_value(GLib.Variant("(o)", (ROOT + "/ActiveConnection/7",)))
    elif method in ("AddAndActivateConnection", "AddAndActivateConnection2"):
        settings = args[0]
        security = settings.get("802-11-wireless-security", {})
        say(f"{method} ssid={bytes(settings['802-11-wireless']['ssid']).decode()} key-mgmt={security.get('key-mgmt', '-')} "
            f"psk={security.get('psk', '-')} device={args[1]} ap={args[2]}"
            + (f" persist={args[3].get('persist', '-')}" if method == "AddAndActivateConnection2" else ""))
        out = (ROOT + "/Settings/9", ROOT + "/ActiveConnection/9")
        invocation.return_value(GLib.Variant("(oo)", out) if method == "AddAndActivateConnection" else GLib.Variant("(ooa{sv})", out + ({},)))
    elif method == "RequestScan":
        say("RequestScan")
        invocation.return_value(None)
    elif method in ("Disconnect", "DeactivateConnection"):
        say(f"{method} {path} {args}")
        invocation.return_value(None)
    else:
        invocation.return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method)


def get(_bus, _sender, path, iface, name):
    return prop(path, iface, name)


def put(_bus, _sender, _path, _iface, name, value):
    state[name] = value.unpack()
    say(f"Set {name}={state[name]}")
    return True


def main():
    bus = Gio.DBusConnection.new_for_address_sync(os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
                                                  Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
    objects = [(ROOT, "org.freedesktop.NetworkManager"), (DEV, "org.freedesktop.NetworkManager.Device"),
               (DEV, "org.freedesktop.NetworkManager.Device.Wireless"), (ROOT + "/Settings", "org.freedesktop.NetworkManager.Settings"),
               (PROFILE, "org.freedesktop.NetworkManager.Settings.Connection")] + [(ap, "org.freedesktop.NetworkManager.AccessPoint") for ap in APS]
    for path, iface in objects:
        bus.register_object(path, INFO[iface], call, get, put)
    Gio.bus_own_name_on_connection(bus, NM, Gio.BusNameOwnerFlags.NONE, lambda *_: say("fake-nm ready"), lambda *_: sys.exit("fake-nm: name lost"))
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
