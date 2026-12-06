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

    Keys.onEscapePressed: event => {
        if (AutostartService.adding) {
            AutostartService.adding = false;
            event.accepted = true;
        }
    }
    Keys.onPressed: event => {
        if (event.key === Qt.Key_Back && AutostartService.adding) {
            AutostartService.adding = false;
            event.accepted = true;
        }
    }

    // Header's search field forwards keys to the content area's view.
    readonly property Item view: AutostartService.adding ? candidatesView : rowsView

    // "—" (no desktop) and 1..N, one list for all rows
    readonly property var desktopChoices: ["—"].concat(
        Array.from({length: AutostartService.state?.desktops || 1}, (_, i) => String(i + 1)))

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
                Keys.onEscapePressed: event => {
                    AutostartService.adding = false;
                    event.accepted = true;
                }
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
                    required property int index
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
                    PC3.Switch {
                        checked: rowDelegate.modelData.at_login
                        enabled: rowDelegate.modelData.can_autostart
                        text: AutostartService.atLoginLabel
                        onToggled: AutostartService.setAtLogin(rowDelegate.index, checked)
                    }
                    PC3.Label {
                        text: AutostartService.desktopLabel
                    }
                    PC3.ComboBox {
                        id: desktopCombo
                        model: root.desktopChoices
                        currentIndex: rowDelegate.modelData.desktop
                        onActivated: index => AutostartService.setDesktop(rowDelegate.index, index)
                    }
                    PC3.ToolButton {
                        icon.name: "list-remove"
                        Accessible.name: "Remove " + rowDelegate.modelData.name
                        onClicked: AutostartService.remove(rowDelegate.index)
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
