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
    // What was asked for and not answered yet, `id -> {at_login, desktop}`: the page shows it at once, and the next notch of
    // the wheel counts from it. Dropped when the last of the calls under way is answered; from then on the state speaks.
    property var wanted: ({})
    property int changesUnderWay: 0

    readonly property string title: state?.labels?.title || "Autostart"
    readonly property string addTitle: state?.labels?.add_title || "Add application"
    readonly property string atLoginLabel: state?.labels?.at_login || "At login"
    readonly property string desktopLabel: state?.labels?.desktop || "Desktop"
    readonly property string searchLabel: state?.labels?.search || "Search applications"
    readonly property string addLabel: state?.labels?.add || "Add"
    readonly property string anyLabel: state?.labels?.any || "any desktop"
    readonly property string hintLabel: state?.labels?.hint || ""
    readonly property string launchLabel: state?.labels?.launch || ""
    readonly property string missingLabel: state?.labels?.missing || ""
    readonly property string removeLabel: state?.labels?.remove || "Remove"

    function atLogin(row) {
        return wanted[row.id]?.at_login ?? row.at_login;
    }

    function desktopOf(row) {
        return wanted[row.id]?.desktop ?? row.desktop;
    }

    // Reply handling. A D-Bus Failed error means the service is there but refused the
    // change: keep what is shown and re-read the state. Any other error (no owner,
    // timeout) means sky-panel is not answering.
    function call(member, signature, args, onSuccess, onAnswered = null) {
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
            handle(member, reply, onSuccess);
            onAnswered?.();
        });
    }

    function handle(member, reply, onSuccess) {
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
    }

    function refresh() {
        loading = true;
        call("Get", "", [], value => { state = value; });
    }

    function mutate(member, signature, args, onAnswered = null) {
        call(member, signature, args, value => {
            state = value;
            if (adding) {
                adding = false;
                candidates = [];
            }
        }, onAnswered);
    }

    function change(id, field, value, member, signature, args) {
        wanted = Object.assign({}, wanted, {[id]: Object.assign({}, wanted[id], {[field]: value})});
        changesUnderWay++;
        mutate(member, signature, args, () => {
            if (--changesUnderWay === 0) {
                wanted = {};
            }
        });
    }

    // Rows are addressed by the stable `id` the state carries, never by their position in the list on screen.
    function setAtLogin(id, on) {
        change(id, "at_login", on, "SetAtLogin", "sb", [new DBus.string(id), new DBus.bool(on)]);
    }

    function setDesktop(id, desktop) {
        change(id, "desktop", desktop, "SetDesktop", "su", [new DBus.string(id), new DBus.uint32(desktop)]);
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
