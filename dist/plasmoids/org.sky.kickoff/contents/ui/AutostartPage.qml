/* SPDX-License-Identifier: GPL-2.0-or-later */

pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Layouts
import QtQuick.Shapes
import org.kde.kirigami as Kirigami
import org.kde.plasma.components as PC3
import org.kde.plasma.private.kicker as Kicker

EmptyPage {
    id: root

    implicitWidth: KickoffSingleton.gridCellSize * kickoff.minimumGridRowCount
        + kickoff.backgroundMetrics.leftPadding + kickoff.backgroundMetrics.rightPadding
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

    // An item that is hidden keeps the keyboard: the tiles take it from the search field.
    Connections {
        target: AutostartService
        function onAddingChanged(): void {
            if (!AutostartService.adding && root.activeFocus) {
                tiles.forceActiveFocus();
            }
        }
    }

    // Header's search field forwards keys to the content area's view.
    readonly property Item view: AutostartService.adding ? candidatesView : tiles

    function openAddPage() {
        AutostartService.adding = true;
        searchField.text = "";
        AutostartService.search("");
        searchField.forceActiveFocus();
    }

    contentItem: Item {
        PC3.Label {
            anchors.centerIn: parent
            visible: !AutostartService.available && !AutostartService.loading
            text: "sky-panel is not running"
        }

        // The applications as tiles. One index says which tile the pointer or the keyboard is on; the card belongs to that tile.
        FocusScope {
            id: tiles

            readonly property var rows: AutostartService.state?.rows ?? []
            readonly property int count: rows.length + 1 // the last one is "add"
            readonly property real cell: KickoffSingleton.gridCellSize
            readonly property int columns: Math.max(1, Math.floor(flick.width / cell))
            readonly property int desktops: AutostartService.state?.desktops ?? 1

            property int current: -1
            property bool byKeys: false
            readonly property var currentRow: rows[current] ?? null

            anchors.fill: parent
            focus: true
            visible: AutostartService.available && !AutostartService.adding

            onCountChanged: {
                if (current >= count) {
                    current = byKeys ? count - 1 : -1;
                }
            }
            onCurrentChanged: wheel.turned = 0
            onVisibleChanged: release()
            onActiveFocusChanged: {
                if (!activeFocus && byKeys) {
                    release();
                } else if (activeFocus && current < 0) {
                    moveTo(0);
                }
            }

            function release() {
                current = -1;
                byKeys = false;
            }

            function moveTo(index: int) {
                byKeys = true;
                current = index;
                const top = Math.floor(index / columns) * cell;
                flick.contentY = Math.max(Math.min(flick.contentY, top), top + cell - flick.height);
            }

            function tileAt(x: real, y: real): int {
                const column = Math.floor((x - flick.x) / cell);
                const inView = y >= flick.y && y < flick.y + flick.height;
                if (column < 0 || column >= columns || !inView) {
                    return -1;
                }
                const index = Math.floor((y - flick.y + flick.contentY) / cell) * columns + column;
                return index < count ? index : -1;
            }

            function toggle() {
                if (currentRow?.can_autostart) {
                    AutostartService.setAtLogin(currentRow.id, !AutostartService.atLogin(currentRow));
                }
            }

            function chooseDesktop(desktop: int) {
                if (currentRow && desktop >= 0 && desktop <= desktops && desktop !== AutostartService.desktopOf(currentRow)) {
                    AutostartService.setDesktop(currentRow.id, desktop);
                }
            }

            function launch() {
                if (currentRow?.menu_id && launchModel.trigger(0, "", null) && kickoff.hideOnWindowDeactivate) {
                    kickoff.expanded = false;
                }
            }

            function removeCurrent() {
                if (currentRow) {
                    AutostartService.remove(currentRow.id);
                }
            }

            Kicker.SimpleFavoritesModel {
                id: launchModel
                favorites: tiles.currentRow?.menu_id ? ["applications:" + tiles.currentRow.menu_id] : []
            }

            // The only reader of the pointer: tile and card are one area to it, so the way from one to the other closes nothing.
            HoverHandler {
                id: pointer
                property point last: Qt.point(-1, -1)

                onHoveredChanged: {
                    if (!hovered) {
                        last = Qt.point(-1, -1);
                        if (!tiles.byKeys) {
                            tiles.current = -1;
                        }
                    }
                }
                onPointChanged: {
                    const at = point.position;
                    // the tiles moved under a resting pointer (keyboard, scrolling): that is not the pointer's choice
                    if (!hovered || (at.x === last.x && at.y === last.y)) {
                        return;
                    }
                    last = at;
                    tiles.byKeys = false;
                    if (card.visible && card.contains(card.mapFromItem(tiles, at))) {
                        return;
                    }
                    tiles.current = tiles.tileAt(at.x, at.y);
                    if (tiles.current >= 0 && !tiles.activeFocus && !kickoff.searchField?.activeFocus) {
                        tiles.forceActiveFocus(Qt.MouseFocusReason);
                    }
                }
            }

            WheelHandler {
                id: wheel
                // what is left of a notch, of the tile the wheel turned over
                property real turned: 0
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: event => {
                    if (!tiles.currentRow) {
                        flick.contentY = Math.max(0, Math.min(flick.contentHeight - flick.height, flick.contentY - event.angleDelta.y / 2));
                        return;
                    }
                    turned += event.angleDelta.y;
                    const notches = Math.trunc(turned / 120);
                    if (notches !== 0) {
                        turned -= notches * 120;
                        tiles.chooseDesktop(Math.max(0, Math.min(tiles.desktops, AutostartService.desktopOf(tiles.currentRow) - notches)));
                    }
                }
            }

            Keys.onPressed: event => {
                // keys the search field hands over: only Down, which comes into the grid
                if (!activeFocus) {
                    if (event.key === Qt.Key_Down) {
                        forceActiveFocus(Qt.TabFocusReason);
                        event.accepted = true;
                    }
                    return;
                }
                const column = current % columns;
                const lastRow = Math.floor((count - 1) / columns);
                let target = current;
                switch (event.key) {
                    case Qt.Key_Left: if (column > 0) target = current - 1; break;
                    case Qt.Key_Right: if (column < columns - 1) target = Math.min(current + 1, count - 1); break;
                    case Qt.Key_Up: if (current >= columns) target = current - columns; break;
                    case Qt.Key_Down: if (Math.floor(current / columns) < lastRow) target = Math.min(current + columns, count - 1); break;
                    case Qt.Key_Home: target = 0; break;
                    case Qt.Key_End: target = count - 1; break;
                    case Qt.Key_Space:
                        if (currentRow) {
                            toggle();
                        } else {
                            root.openAddPage();
                        }
                        event.accepted = true;
                        return;
                    case Qt.Key_Return:
                    case Qt.Key_Enter:
                        if (currentRow) {
                            launch();
                        } else {
                            root.openAddPage();
                        }
                        event.accepted = true;
                        return;
                    case Qt.Key_Delete:
                        removeCurrent();
                        event.accepted = true;
                        return;
                    default:
                        if (currentRow && event.key >= Qt.Key_0 && event.key <= Qt.Key_9 && !(event.modifiers & (Qt.ControlModifier | Qt.AltModifier | Qt.MetaModifier))) {
                            chooseDesktop(event.key - Qt.Key_0);
                            event.accepted = true;
                        }
                        return;
                }
                if (target !== current) {
                    moveTo(target);
                    event.accepted = true;
                }
            }

            Flickable {
                id: flick
                anchors {
                    fill: parent
                    leftMargin: kickoff.backgroundMetrics.leftPadding
                    rightMargin: kickoff.backgroundMetrics.rightPadding
                    topMargin: KickoffSingleton.listItemMetrics.margins.top
                    bottomMargin: foot.height + Kirigami.Units.smallSpacing * 2
                }
                clip: true
                interactive: false
                boundsBehavior: Flickable.StopAtBounds
                contentHeight: Math.ceil(tiles.count / tiles.columns) * tiles.cell

                PC3.ScrollBar.vertical: PC3.ScrollBar {
                    parent: tiles
                    z: 1
                    anchors {
                        top: flick.top
                        bottom: flick.bottom
                        right: parent.right
                    }
                }

                Repeater {
                    model: tiles.count
                    delegate: Tile {}
                }
            }

            component Tile: Item {
                id: tile

                required property int index
                readonly property var row: tiles.rows[index] ?? null
                readonly property bool isAdd: index === tiles.count - 1
                readonly property bool isCurrent: tiles.current === index
                readonly property bool lit: row !== null && AutostartService.atLogin(row)
                readonly property int desktop: row ? AutostartService.desktopOf(row) : 0

                x: (index % tiles.columns) * tiles.cell
                y: Math.floor(index / tiles.columns) * tiles.cell
                width: tiles.cell
                height: tiles.cell

                Accessible.role: isAdd ? Accessible.Button : Accessible.CheckBox
                Accessible.name: isAdd ? AutostartService.addLabel : (row?.name ?? "")
                Accessible.checkable: !isAdd
                Accessible.checked: lit
                Accessible.onPressAction: press(Qt.LeftButton)

                function press(button: int) {
                    tiles.current = index;
                    tiles.forceActiveFocus(Qt.MouseFocusReason);
                    if (isAdd) {
                        root.openAddPage();
                    } else if (button === Qt.MiddleButton) {
                        tiles.launch();
                    } else {
                        tiles.toggle();
                    }
                }

                Rectangle {
                    id: plate
                    anchors.fill: parent
                    anchors.margins: Kirigami.Units.smallSpacing
                    visible: !tile.isAdd
                    radius: Kirigami.Units.cornerRadius
                    color: tile.isCurrent ? Qt.alpha(Kirigami.Theme.textColor, 0.16)
                        : tile.lit ? Qt.alpha(Kirigami.Theme.highlightColor, 0.16) : "transparent"
                    border.color: tile.lit ? Qt.alpha(Kirigami.Theme.highlightColor, tile.isCurrent ? 0.9 : 0.55)
                        : Qt.alpha(Kirigami.Theme.textColor, tile.isCurrent ? 0.45 : 0.18)
                }

                Shape {
                    anchors.fill: plate
                    visible: tile.isAdd
                    preferredRendererType: Shape.CurveRenderer
                    ShapePath {
                        strokeColor: Qt.alpha(Kirigami.Theme.textColor, tile.isCurrent ? 0.8 : 0.35)
                        strokeWidth: 1
                        strokeStyle: ShapePath.DashLine
                        dashPattern: [4, 4]
                        fillColor: Qt.alpha(Kirigami.Theme.textColor, tile.isCurrent ? 0.1 : 0)
                        PathRectangle {
                            x: 0.5
                            y: 0.5
                            width: plate.width - 1
                            height: plate.height - 1
                            radius: Kirigami.Units.cornerRadius
                        }
                    }
                }

                Kirigami.Icon {
                    anchors.centerIn: plate
                    width: tile.isAdd ? Kirigami.Units.iconSizes.smallMedium : Kirigami.Units.iconSizes.large
                    height: width
                    animated: false
                    source: tile.isAdd ? "list-add" : (tile.row?.icon || "application-x-executable")
                    opacity: tile.isAdd ? (tile.isCurrent ? 1 : 0.7) : tile.lit ? 1 : tile.isCurrent ? 0.65 : 0.4
                }

                // starts at login
                Rectangle {
                    anchors {
                        horizontalCenter: plate.horizontalCenter
                        bottom: plate.bottom
                        bottomMargin: Kirigami.Units.smallSpacing / 2
                    }
                    visible: tile.lit
                    width: Math.round(plate.width / 4)
                    height: 3
                    radius: 1.5
                    color: Kirigami.Theme.highlightColor
                }

                // its desktop; an application that is off shows only a chosen one
                DesktopMark {
                    anchors {
                        right: plate.right
                        bottom: plate.bottom
                        margins: Kirigami.Units.smallSpacing / 2
                    }
                    width: Kirigami.Units.gridUnit
                    height: Kirigami.Units.gridUnit
                    visible: tile.row !== null && (tile.lit || tile.desktop > 0)
                    desktop: tile.desktop
                    chosen: tile.lit
                }

                MouseArea {
                    anchors.fill: plate
                    acceptedButtons: Qt.LeftButton | Qt.MiddleButton
                    onClicked: mouse => tile.press(mouse.button)
                }

                Rectangle {
                    anchors {
                        horizontalCenter: plate.right
                        verticalCenter: plate.top
                        horizontalCenterOffset: -Kirigami.Units.smallSpacing
                        verticalCenterOffset: Kirigami.Units.smallSpacing
                    }
                    visible: tile.isCurrent && !tile.isAdd
                    width: Kirigami.Units.gridUnit
                    height: width
                    radius: width / 2
                    color: Kirigami.Theme.backgroundColor
                    border.color: Qt.alpha(Kirigami.Theme.textColor, 0.45)
                    Accessible.role: Accessible.Button
                    Accessible.name: AutostartService.removeLabel + " " + (tile.row?.name ?? "")

                    Kirigami.Icon {
                        anchors.centerIn: parent
                        width: Math.round(parent.width * 0.6)
                        height: width
                        roundToIconSize: false
                        source: "window-close-symbolic"
                        isMask: true
                    }
                    MouseArea {
                        anchors.fill: parent
                        onClicked: {
                            tiles.removeCurrent();
                            // the next tile slides under the pointer: it waits for the pointer to move
                            tiles.release();
                        }
                    }
                }
            }

            // A desktop as the bar writes it: its digit, a dot for "any".
            component DesktopMark: Item {
                id: mark
                required property int desktop
                required property bool chosen
                readonly property color ink: chosen ? Kirigami.Theme.highlightColor : Qt.alpha(Kirigami.Theme.textColor, 0.7)

                Rectangle {
                    anchors.centerIn: parent
                    visible: mark.desktop === 0
                    width: 6
                    height: 6
                    radius: 3
                    color: mark.ink
                }
                Text {
                    anchors.centerIn: parent
                    visible: mark.desktop > 0
                    text: mark.desktop
                    color: mark.ink
                    font.family: "Diablo"
                    font.pixelSize: Kirigami.Units.gridUnit
                }
            }

            Rectangle {
                id: card

                readonly property var row: tiles.currentRow
                readonly property real tileX: flick.x + (tiles.current % tiles.columns) * tiles.cell
                readonly property real tileY: flick.y + Math.floor(tiles.current / tiles.columns) * tiles.cell - flick.contentY
                readonly property bool below: tileY + tiles.cell + height <= tiles.height

                visible: row !== null
                width: Math.min(tiles.width, cardContent.implicitWidth + Kirigami.Units.largeSpacing * 2)
                height: cardContent.implicitHeight + Kirigami.Units.largeSpacing * 2
                x: Math.max(flick.x + Kirigami.Units.smallSpacing, Math.min(flick.x + tiles.columns * tiles.cell - Kirigami.Units.smallSpacing - width, tileX + (tiles.cell - width) / 2))
                y: below ? tileY + tiles.cell : tileY - height
                radius: Kirigami.Units.cornerRadius
                color: Qt.tint(Kirigami.Theme.backgroundColor, Qt.alpha(Kirigami.Theme.textColor, 0.08))
                border.color: Qt.alpha(Kirigami.Theme.textColor, 0.3)

                // a press between the digits is not one on the tile behind
                MouseArea {
                    anchors.fill: parent
                    acceptedButtons: Qt.AllButtons
                }

                ColumnLayout {
                    id: cardContent
                    anchors.fill: parent
                    anchors.margins: Kirigami.Units.largeSpacing
                    spacing: Kirigami.Units.smallSpacing

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: Kirigami.Units.largeSpacing * 2
                        PC3.Label {
                            Layout.fillWidth: true
                            Layout.maximumWidth: tiles.width / 2
                            text: card.row?.name ?? ""
                            textFormat: Text.PlainText
                            elide: Text.ElideRight
                        }
                        PC3.Label {
                            text: card.row && AutostartService.desktopOf(card.row) === 0 ? AutostartService.anyLabel : AutostartService.desktopLabel
                            opacity: 0.6
                        }
                    }

                    Grid {
                        columns: Math.max(1, Math.floor((tiles.width - Kirigami.Units.largeSpacing * 2) / (Kirigami.Units.gridUnit * 1.5)))
                        Repeater {
                            // a desktop above KWin's count is still shown as the chosen one
                            model: card.row ? Math.max(tiles.desktops, AutostartService.desktopOf(card.row)) + 1 : 0
                            delegate: Rectangle {
                                id: choice
                                required property int index
                                readonly property bool chosen: card.row !== null && AutostartService.desktopOf(card.row) === index
                                width: Kirigami.Units.gridUnit * 1.5
                                height: width
                                radius: Kirigami.Units.cornerRadius
                                color: chosen ? Qt.alpha(Kirigami.Theme.highlightColor, 0.3)
                                    : choiceHover.hovered ? Qt.alpha(Kirigami.Theme.textColor, 0.14) : "transparent"
                                Accessible.role: Accessible.RadioButton
                                Accessible.name: index === 0 ? AutostartService.anyLabel : AutostartService.desktopLabel + " " + index
                                Accessible.checked: chosen

                                DesktopMark {
                                    anchors.fill: parent
                                    desktop: choice.index
                                    chosen: choice.chosen
                                }
                                HoverHandler {
                                    id: choiceHover
                                }
                                MouseArea {
                                    anchors.fill: parent
                                    onClicked: tiles.chooseDesktop(choice.index)
                                }
                            }
                        }
                    }

                    PC3.Label {
                        Layout.fillWidth: true
                        text: card.row?.can_autostart ? AutostartService.launchLabel : AutostartService.missingLabel
                        visible: text !== ""
                        font: Kirigami.Theme.smallFont
                        elide: Text.ElideRight
                        opacity: 0.6
                    }
                }
            }

            PC3.Label {
                id: foot
                z: -1
                anchors {
                    left: flick.left
                    leftMargin: Kirigami.Units.smallSpacing
                    right: flick.right
                    bottom: parent.bottom
                    bottomMargin: Kirigami.Units.smallSpacing
                }
                text: AutostartService.hintLabel
                font: Kirigami.Theme.smallFont
                elide: Text.ElideRight
                opacity: 0.6
            }
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: Kirigami.Units.smallSpacing
            spacing: Kirigami.Units.smallSpacing
            visible: AutostartService.available && AutostartService.adding

            RowLayout {
                Layout.fillWidth: true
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
                placeholderText: AutostartService.searchLabel
                onTextChanged: {
                    if (AutostartService.adding) {
                        AutostartService.search(text);
                    }
                }
            }

            ListView {
                id: candidatesView
                Layout.fillWidth: true
                Layout.fillHeight: true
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
        }
    }
}
