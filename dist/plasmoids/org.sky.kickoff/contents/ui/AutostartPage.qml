/* SPDX-License-Identifier: GPL-2.0-or-later */

pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PC3
import org.kde.plasma.private.kicker as Kicker

EmptyPage {
    id: root

    implicitWidth: KickoffSingleton.gridCellSize * kickoff.minimumGridRowCount
    implicitHeight: KickoffSingleton.gridCellSize * kickoff.minimumGridRowCount

    Component.onCompleted: {
        AutostartService.adding = false;
        AutostartService.refresh();
    }

    // A handler of one key accepts it unless told otherwise: with nothing being added, Escape is the launcher's own and closes it.
    Keys.onEscapePressed: event => {
        event.accepted = AutostartService.adding;
        AutostartService.adding = false;
    }
    Keys.onPressed: event => {
        if (event.key === Qt.Key_Back && AutostartService.adding) {
            AutostartService.adding = false;
            event.accepted = true;
        }
    }

    // An item that is hidden keeps the keyboard: the list of rows takes it from the search field.
    Connections {
        target: AutostartService
        function onAddingChanged(): void {
            if (!AutostartService.adding && root.activeFocus) {
                rowsView.forceActiveFocus();
            }
        }
    }

    // Header's search field forwards keys to the content area's view.
    readonly property Item view: AutostartService.adding ? candidatesView : rowsView

    // Column widths shared by the header and every row, so the switches and the desktop boxes line up.
    readonly property real atLoginWidth: Math.max(atLoginHeader.implicitWidth, switchProbe.implicitWidth)
    readonly property real desktopWidth: Math.max(desktopHeader.implicitWidth, Kirigami.Units.gridUnit * 4)
    readonly property real removeWidth: Kirigami.Units.iconSizes.small + Kirigami.Units.smallSpacing * 4

    // "—" (no desktop) and 1..N; a row whose desktop is above KWin's count still shows its own number
    function desktopChoices(desktop: int): var {
        const count = Math.max(AutostartService.state?.desktops || 1, desktop);
        return ["—"].concat(Array.from({length: count}, (_, i) => String(i + 1)));
    }

    PC3.Switch { id: switchProbe; visible: false }

    contentItem: Item {
        PC3.Label {
            anchors.centerIn: parent
            visible: !AutostartService.available && !AutostartService.loading
            text: "sky-panel is not running"
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: Kirigami.Units.smallSpacing
            spacing: Kirigami.Units.smallSpacing
            visible: AutostartService.available

            RowLayout {
                Layout.fillWidth: true
                visible: AutostartService.adding
                PC3.ToolButton {
                    icon.name: "go-previous"
                    Accessible.name: "Back"
                    onClicked: AutostartService.adding = false
                }
                PC3.Label {
                    Layout.fillWidth: true
                    text: AutostartService.addTitle
                    font.bold: true
                }
            }

            PC3.TextField {
                id: searchField
                Layout.fillWidth: true
                visible: AutostartService.adding
                placeholderText: AutostartService.searchLabel
                onTextChanged: {
                    if (AutostartService.adding) {
                        AutostartService.search(text);
                    }
                }
            }

            RowLayout {
                Layout.fillWidth: true
                visible: !AutostartService.adding && (AutostartService.state?.rows?.length ?? 0) > 0
                spacing: Kirigami.Units.smallSpacing
                Item { Layout.fillWidth: true }
                PC3.Label {
                    id: atLoginHeader
                    Layout.preferredWidth: root.atLoginWidth
                    horizontalAlignment: Text.AlignHCenter
                    text: AutostartService.atLoginLabel
                    opacity: 0.7
                }
                PC3.Label {
                    id: desktopHeader
                    Layout.preferredWidth: root.desktopWidth
                    horizontalAlignment: Text.AlignHCenter
                    text: AutostartService.desktopLabel
                    opacity: 0.7
                }
                Item { Layout.preferredWidth: root.removeWidth }
            }

            ListView {
                id: rowsView
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: !AutostartService.adding
                clip: true
                spacing: Kirigami.Units.smallSpacing
                model: AutostartService.state?.rows || []

                delegate: RowLayout {
                    id: rowDelegate
                    required property var modelData
                    width: rowsView.width
                    spacing: Kirigami.Units.smallSpacing

                    Kicker.SimpleFavoritesModel {
                        id: launchModel
                        favorites: rowDelegate.modelData.menu_id
                            ? ["applications:" + rowDelegate.modelData.menu_id] : []
                    }

                    PC3.ToolButton {
                        Layout.fillWidth: true
                        enabled: !!rowDelegate.modelData.menu_id
                        text: rowDelegate.modelData.name
                        display: PC3.AbstractButton.TextBesideIcon
                        icon.name: rowDelegate.modelData.icon || "application-x-executable"
                        onClicked: {
                            if (launchModel.trigger(0, "", null) && kickoff.hideOnWindowDeactivate) {
                                kickoff.expanded = false;
                            }
                        }
                    }
                    Item {
                        Layout.preferredWidth: root.atLoginWidth
                        implicitHeight: atLoginSwitch.implicitHeight
                        PC3.Switch {
                            id: atLoginSwitch
                            anchors.centerIn: parent
                            checked: rowDelegate.modelData.at_login
                            enabled: rowDelegate.modelData.can_autostart
                            Accessible.name: AutostartService.atLoginLabel + " " + rowDelegate.modelData.name
                            onToggled: AutostartService.setAtLogin(rowDelegate.modelData.id, checked)
                        }
                    }
                    PC3.ComboBox {
                        Layout.preferredWidth: root.desktopWidth
                        model: root.desktopChoices(rowDelegate.modelData.desktop)
                        currentIndex: rowDelegate.modelData.desktop
                        Accessible.name: AutostartService.desktopLabel + " " + rowDelegate.modelData.name
                        onActivated: index => AutostartService.setDesktop(rowDelegate.modelData.id, index)
                    }
                    PC3.ToolButton {
                        Layout.preferredWidth: root.removeWidth
                        icon.name: "list-remove"
                        Accessible.name: "Remove " + rowDelegate.modelData.name
                        onClicked: AutostartService.remove(rowDelegate.modelData.id)
                    }
                }
            }

            ListView {
                id: candidatesView
                Layout.fillWidth: true
                Layout.fillHeight: true
                visible: AutostartService.adding
                clip: true
                spacing: Kirigami.Units.smallSpacing
                model: AutostartService.candidates
                delegate: PC3.ItemDelegate {
                    id: candidateDelegate
                    required property var modelData
                    width: candidatesView.width
                    text: modelData.name
                    icon.name: modelData.icon || "application-x-executable"
                    onClicked: AutostartService.add(modelData.menu_id)
                }
            }

            PC3.Button {
                Layout.fillWidth: true
                visible: !AutostartService.adding
                text: AutostartService.addLabel
                icon.name: "list-add"
                onClicked: {
                    AutostartService.adding = true;
                    searchField.text = "";
                    AutostartService.search("");
                    searchField.forceActiveFocus();
                }
            }
        }
    }
}
