/* SPDX-License-Identifier: GPL-2.0-or-later */

pragma Singleton

import QtQuick
import org.kde.plasma.workspace.dbus as DBus

QtObject {
    id: root

    Component.onCompleted: refresh()

    readonly property string serviceName: "org.sky.Autostart"
    readonly property string failedError: "org.sky.Autostart.Error.Failed"
    property var state: null
    property var candidates: []
    property bool adding: false
    property bool available: false
    property bool loading: true
    property int candidateRequest: 0

    readonly property string title: state?.labels?.title || "Autostart"
    readonly property string addTitle: state?.labels?.add_title || "Add application"
    readonly property string atLoginLabel: state?.labels?.at_login || "At login"
    readonly property string desktopLabel: state?.labels?.desktop || "Desktop"
    readonly property string searchLabel: state?.labels?.search || "Search applications"
    readonly property string addLabel: state?.labels?.add || "Add"

    // Reply handling. A D-Bus Failed error means the service is there but refused the
    // change: keep what is shown and re-read the state. Any other error (no owner,
    // timeout) means sky-panel is not answering.
    function call(member, signature, args, onSuccess) {
        const reply = DBus.SessionBus.asyncCall({
            service: serviceName,
            path: "/Autostart",
            iface: "org.sky.Autostart",
            member: member,
            // the plugin wants the argument list as one struct signature
            signature: "(" + signature + ")",
            arguments: args
        });
        reply.finished.connect(() => {
            if (reply.isError) {
                if (member !== "Get" && reply.error.name === failedError) {
                    refresh();
                    return;
                }
                loading = false;
                available = false;
                state = null;
                candidates = [];
                return;
            }
            try {
                onSuccess(JSON.parse(reply.value));
                available = true;
            } catch (error) {
                available = false;
                state = null;
            }
            loading = false;
        });
    }

    function refresh() {
        loading = true;
        call("Get", "", [], value => { state = value; });
    }

    function mutate(member, signature, args) {
        call(member, signature, args, value => {
            state = value;
            if (adding) {
                adding = false;
                candidates = [];
            }
        });
    }

    // Rows are addressed by the stable `id` the state carries, never by their position in the list on screen.
    function setAtLogin(id, on) {
        mutate("SetAtLogin", "sb", [new DBus.string(id), new DBus.bool(on)]);
    }

    function setDesktop(id, desktop) {
        mutate("SetDesktop", "su", [new DBus.string(id), new DBus.uint32(desktop)]);
    }

    function remove(id) {
        mutate("Remove", "s", [new DBus.string(id)]);
    }

    function add(menuId) {
        mutate("Add", "s", [new DBus.string(menuId)]);
    }

    function search(query) {
        const request = ++candidateRequest;
        call("Candidates", "s", [new DBus.string(query)], value => {
            if (request === candidateRequest) {
                candidates = value;
            }
        });
    }

    property DBus.DBusServiceWatcher ownerWatcher: DBus.DBusServiceWatcher {
        watchedService: root.serviceName
        busType: DBus.BusType.Session
        onRegisteredChanged: {
            if (registered) {
                root.refresh();
            } else if (!registered) {
                root.loading = false;
                root.available = false;
                root.state = null;
            }
        }
    }

    property DBus.SignalWatcher changedWatcher: DBus.SignalWatcher {
        service: root.serviceName
        path: "/Autostart"
        iface: "org.sky.Autostart"
        busType: DBus.BusType.Session

        function dbusChanged() {
            root.refresh();
        }
    }
}
