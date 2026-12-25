/*
 * SPDX-FileCopyrightText: 2021 Noah Davis <noahadvs@gmail.com>
 * SPDX-License-Identifier: LGPL-2.0-or-later
 */

pragma ComponentBehavior: Bound

import QtQuick
import QtQml.Models
import QtQuick.Layouts
import QtQuick.Templates as T
import org.kde.plasma.private.kicker as Kicker
import org.kde.kirigami as Kirigami
import org.kde.ksvg as KSvg
import org.kde.plasma.plasmoid
import org.kde.plasma.extras as PlasmaExtras

BasePage {
    id: root

    property real flashFavorite: 0

    // Flash favorites when adding one.
    SequentialAnimation {
        id: flashFavoriteAnimation
        loops: 2
        alwaysRunToEnd: true

        NumberAnimation {
            target: root
            property: "flashFavorite"
            from: 0
            to: 1
            duration: Kirigami.Units.veryLongDuration
            easing.type: Easing.OutCubic
        }
        NumberAnimation {
            target: root
            property: "flashFavorite"
            to: 0
            duration: Kirigami.Units.veryLongDuration
            easing.type: Easing.OutCubic
        }
    }

    Connections {
        target: kickoff.rootModel.favoritesModel
        function onFavoriteAdded() : void {
            flashFavoriteAnimation.restart();
        }
    }

    sideBarComponent: KickoffListView {
        id: sideBar
        focus: true // needed for Loaders
        model: sideBar.rowsModel
        isSidebar: true
        // needed otherwise app displayed at top-level will show a first character as group.
        section.property: ""

        // The sidebar shows the rows of rootModel plus one extra row, Autostart, directly
        // after "All Applications". A DelegateModel over rootModel carries the extra row
        // as an item that is not backed by the model. Such an item cannot be removed
        // again and survives a model reset, so the DelegateModel is never edited after
        // it is built: it is replaced by a fresh one whenever rootModel is refreshed or
        // the Autostart title changes.
        property DelegateModel rowsModel: null

        // One delegate for the view and for the DelegateModel below: the view puts its own in place of the model's (seen with
        // Qt 6.12), and a model without one makes no rows.
        delegate: rowDelegate
        readonly property Component rowDelegate: Component {
            KickoffListDelegate {
                id: sideBarDelegate
                width: sideBar.view.availableWidth
                isCategoryListItem: true
                // the column's rows are as large as the applications' (a stock category row is smaller)
                icon.width: compact ? Kirigami.Units.iconSizes.smallMedium : Kirigami.Units.iconSizes.medium
                icon.height: compact ? Kirigami.Units.iconSizes.smallMedium : Kirigami.Units.iconSizes.medium
                ownIcon: sideBar.ownIconOf(viewIndex, isSeparator)
                background: PlasmaExtras.Highlight {
                    // I have to do this for it to actually fill the item for some reason
                    anchors.fill: parent
                    active: false
                    hovered: sideBarDelegate.mouseArea.containsMouse || (flashFavoriteAnimation.running && sideBarDelegate.index === 0) || ((dropAreaLoader.item as DropArea)?.containsAcceptableDrag ?? false) || sideBarDelegate.ListView.isCurrentItem
                    visible: !sideBarDelegate.isSeparator && hovered
                    opacity: flashFavoriteAnimation.running && sideBarDelegate.index === 0 ? root.flashFavorite : 1
                }

                component FavoritesDropArea: DropArea {
                    // should be  "as AbstractKickoffItemDelegate", but the type system gets confused when changing view style at runtime
                    readonly property Item draggedItem: kickoff.dragSource.sourceItem
                    readonly property bool acceptableDrag: draggedItem && !kickoff.rootModel.favoritesModel.isFavorite(draggedItem.model.favoriteId)
                    readonly property bool containsAcceptableDrag:  acceptableDrag && containsDrag
                    function evaluateEvent(event: DragEvent) : void {
                        if (acceptableDrag) {
                            event.accept(Qt.CopyAction)
                        } else {
                            event.accept(Qt.IgnoreAction)
                        }
                    }
                }

                Loader {
                    id: dropAreaLoader
                    anchors.fill: parent
                    active: sideBarDelegate.index === 0 && !!kickoff.dragSource.sourceItem
                    sourceComponent: FavoritesDropArea {
                        onPositionChanged: event => evaluateEvent(event)
                        onEntered: event =>  evaluateEvent(event)
                        onDropped: event => {
                            if (acceptableDrag && !sideBarDelegate.ListView.isCurrentItem) {
                                kickoff.rootModel.favoritesModel.addFavorite(draggedItem.model.favoriteId, sideBar.model.favoritesModel.count)
                                event.accept(Qt.CopyAction)
                            } else {
                                event.accept(Qt.IgnoreAction)
                            }
                        }
                    }
                }
            }
        }

        function ownIconOf(row: int, separator: bool): url {
            if (row === 0) {
                return Qt.resolvedUrl("icons/favorites-star.svg");
            }
            return row === 2 && !separator ? Qt.resolvedUrl("icons/autostart-ring.svg") : "";
        }

        function rebuild() {
            const previous = rowsModel
            rowsModel = rowsModelComponent.createObject(sideBar)
            previous?.destroy()
        }

        Component.onCompleted: rebuild()

        // System Settings, pinned under the rows. It is a list of its own with the one entry, so that the entry is drawn, named
        // and started exactly as every other application of the launcher.
        footer: ColumnLayout {
            spacing: Kirigami.Units.smallSpacing
            visible: settingsView.count > 0

            KSvg.SvgItem {
                Layout.fillWidth: true
                Layout.preferredHeight: KickoffSingleton.lineSvg.horLineHeight
                Layout.topMargin: Kirigami.Units.smallSpacing
                Layout.leftMargin: sideBar.view.leftMargin
                Layout.rightMargin: sideBar.view.rightMargin + sideBar.rightPadding
                svg: KickoffSingleton.lineSvg
                elementId: "horizontal-line"
            }

            ListView {
                id: settingsView
                Layout.fillWidth: true
                Layout.preferredHeight: contentHeight
                Layout.rightMargin: sideBar.rightPadding
                Layout.bottomMargin: KickoffSingleton.listItemMetrics.margins.bottom
                leftMargin: sideBar.view.leftMargin
                rightMargin: sideBar.view.rightMargin
                interactive: false
                keyNavigationEnabled: false
                model: Kicker.SimpleFavoritesModel {
                    favorites: ["applications:systemsettings.desktop"]
                }

                Keys.onReturnPressed: (currentItem as KickoffListDelegate)?.action.trigger()
                Keys.onEnterPressed: (currentItem as KickoffListDelegate)?.action.trigger()
                Keys.onUpPressed: sideBar.view.currentItem?.forceActiveFocus(Qt.BacktabFocusReason)

                delegate: KickoffListDelegate {
                    id: settingsDelegate
                    width: settingsView.width - settingsView.leftMargin - settingsView.rightMargin
                    isCategoryListItem: true
                    ownIcon: Qt.resolvedUrl("icons/sysset-monitor.svg")
                    ownIconIsMask: false
                    // as large as the rows above
                    icon.width: compact ? Kirigami.Units.iconSizes.smallMedium : Kirigami.Units.iconSizes.medium
                    icon.height: compact ? Kirigami.Units.iconSizes.smallMedium : Kirigami.Units.iconSizes.medium
                    background: Item {
                        Rectangle {
                            anchors.fill: parent
                            radius: Kirigami.Units.cornerRadius
                            color: "transparent"
                            border.color: Qt.alpha(Kirigami.Theme.textColor, 0.25)
                        }
                        PlasmaExtras.Highlight {
                            anchors.fill: parent
                            hovered: true
                            visible: settingsDelegate.activeFocus || settingsDelegate.mouseArea.containsMouse
                        }
                    }
                }
            }
        }

        // from the last row on to System Settings, and from there to the menu's footer
        Keys.onDownPressed: event => {
            if (settingsView.count > 0 && !settingsView.activeFocus) {
                settingsView.forceActiveFocus(Qt.TabFocusReason);
            } else {
                event.accepted = false;
            }
        }

        Connections {
            target: kickoff
            function onExpandedChanged() {
                if (!kickoff.expanded) {
                    sideBar.view.focus = true;
                }
            }
        }

        Connections {
            target: kickoff.rootModel
            function onRefreshed() { sideBar.rebuild(); }
        }

        Connections {
            target: AutostartService
            function onTitleChanged() { sideBar.rebuild(); }
        }

        Component {
            id: rowsModelComponent

            DelegateModel {
                id: sideBarModel
                model: kickoff.rootModel
                readonly property var favoritesModel: kickoff.rootModel.favoritesModel
                readonly property int autostartRow: 2

                // After the model has settled: it resets right after it is created, and a
                // reset would push the extra row to the top.
                Component.onCompleted: Qt.callLater(insertAutostart)

                function insertAutostart() {
                    if (items.count >= autostartRow) {
                        items.insert(autostartRow, {
                            display: AutostartService.title,
                            compactName: AutostartService.title,
                            decoration: "",
                            description: "",
                            url: "",
                            isMultilineText: false,
                            isSeparator: false,
                            disabled: false,
                            favoriteId: null
                        });
                    }
                }

                // `row` is a position in `items`; rootModel does not know the Autostart row.
                function trigger(row, actionId, argument) {
                    if (row === autostartRow) {
                        return false;
                    }
                    return kickoff.rootModel.trigger(row > autostartRow ? row - 1 : row, actionId, argument);
                }

                delegate: sideBar.rowDelegate
            }
        }
    }

    contentAreaComponent: VerticalStackView {
        id: stackView

        popEnter: Transition {
            NumberAnimation {
                property: "x"
                from: 0.5 * root.width
                to: 0
                duration: Kirigami.Units.longDuration
                easing.type: Easing.OutCubic
            }
            NumberAnimation {
                property: "opacity"
                from: 0.0
                to: 1.0
                duration: Kirigami.Units.longDuration
                easing.type: Easing.OutCubic
            }
        }

        pushEnter: Transition {
            NumberAnimation {
                property: "x"
                from: 0.5 * -root.width
                to: 0
                duration: Kirigami.Units.longDuration
                easing.type: Easing.OutCubic
            }
            NumberAnimation {
                property: "opacity"
                from: 0.0
                to: 1.0
                duration: Kirigami.Units.longDuration
                easing.type: Easing.OutCubic
            }
        }

        readonly property string preferredFavoritesViewObjectName: Plasmoid.configuration.favoritesDisplay === 0 ? "favoritesGridView" : "favoritesListView"
        readonly property Component preferredFavoritesViewComponent: Plasmoid.configuration.favoritesDisplay === 0 ? favoritesGridViewComponent : favoritesListViewComponent
        readonly property string preferredAllAppsViewObjectName: Plasmoid.configuration.applicationsDisplay === 0 ? "listOfGridsView" : "applicationsListView"
        readonly property Component preferredAllAppsViewComponent: Plasmoid.configuration.applicationsDisplay === 0 ? listOfGridsViewComponent : applicationsListViewComponent

        readonly property string preferredAppsViewObjectName: Plasmoid.configuration.applicationsDisplay === 0 ? "applicationsGridView" : "applicationsListView"
        readonly property Component preferredAppsViewComponent: Plasmoid.configuration.applicationsDisplay === 0 ? applicationsGridViewComponent : applicationsListViewComponent
        // NOTE: The 0 index modelForRow isn't supposed to be used. That's just how it works.
        // But to trigger model data update, set initial value to 0
        property int appsModelRow: 0
        readonly property Kicker.AppsModel appsModel: kickoff.rootModel.modelForRow(appsModelRow)
        Connections {
            target: kickoff.rootModel
            function onRefreshed() { // recalculate appsModel binding on rootModel refresh;
                stackView.appsModelRowChanged() // modelForRow does not create dependency
            }
        }
        focus: true
        initialItem: preferredFavoritesViewComponent

        function showSectionView(sectionName: string, parentView: KickoffListView): void {
            stackView.push(applicationsSectionViewComponent, {
                currentSection: sectionName,
                parentView,
            });
        }

        Component {
            id: favoritesListViewComponent
            DropAreaListView {
                id: favoritesListView
                objectName: "favoritesListView"
                mainContentView: true
                focus: true
                model: kickoff.rootModel.favoritesModel
            }
        }

        Component {
            id: favoritesGridViewComponent
            DropAreaGridView {
                id: favoritesGridView
                objectName: "favoritesGridView"
                focus: true
                model: kickoff.rootModel.favoritesModel
            }
        }

        Component {
            id: applicationsListViewComponent

            KickoffListView {
                id: applicationsListView
                objectName: "applicationsListView"
                mainContentView: true
                model: stackView.appsModel
                // we want to semantically switch between group and "", disabling grouping, workaround for QTBUG-121797
                section.property: model && model.description === "KICKER_ALL_MODEL" ? "group" : "_unset"
                section.criteria: ViewSection.FirstCharacter
                hasSectionView: stackView.appsModelRow === 1

                onShowSectionViewRequested: sectionName => {
                    stackView.showSectionView(sectionName, this);
                }
            }
        }

        Component {
            id: applicationsSectionViewComponent

            SectionView {
                id: sectionView
                model: stackView.appsModel.sections

                onHideSectionViewRequested: index => {
                    stackView.pop();
                    stackView.currentItem.view.positionViewAtIndex(index, ListView.Beginning);
                    // Loading distant delegates can change the estimated scroll extent.
                    // See also QTBUG-132454
                    stackView.currentItem.view.positionViewAtIndex(index, ListView.Beginning);
                    stackView.currentItem.currentIndex = index;
                }
            }
        }

        Component {
            id: applicationsGridViewComponent
            KickoffGridView {
                id: applicationsGridView
                objectName: "applicationsGridView"
                model: stackView.appsModel
            }
        }

        Component {
            id: autostartPageComponent
            AutostartPage {
                objectName: "autostartPage"
                focus: true
            }
        }

        Component {
            id: listOfGridsViewComponent

            ListOfGridsView {
                id: listOfGridsView
                objectName: "listOfGridsView"
                mainContentView: true
                gridModel: stackView.appsModel

                onShowSectionViewRequested: sectionName => {
                    stackView.showSectionView(sectionName, this);
                }
            }
        }

        onPreferredFavoritesViewComponentChanged: {
            if (root.sideBarItem !== null && root.sideBarItem.currentIndex === 0) {
                stackView.replace(stackView.preferredFavoritesViewComponent)
            }
        }
        onPreferredAllAppsViewComponentChanged: {
            if (root.sideBarItem !== null && root.sideBarItem.currentIndex === 1) {
                stackView.replace(stackView.preferredAllAppsViewComponent)
            }
        }
        onPreferredAppsViewComponentChanged: {
            if (root.sideBarItem !== null && root.sideBarItem.currentIndex > 2) {
                stackView.replace(stackView.preferredAppsViewComponent)
            }
        }

        Connections {
            target: root.sideBarItem
            function onCurrentIndexChanged() {
                // Only update row index if the condition is met.
                // The 0 index modelForRow isn't supposed to be used. That's just how it works.
                if (root.sideBarItem.currentIndex > 0 && root.sideBarItem.currentIndex !== 2) {
                    stackView.appsModelRow = root.sideBarItem.currentIndex > 2
                        ? root.sideBarItem.currentIndex - 1 : root.sideBarItem.currentIndex
                }
                if (root.sideBarItem.currentIndex === 0
                    && stackView.currentItem.objectName !== stackView.preferredFavoritesViewObjectName) {
                    stackView.replace(stackView.preferredFavoritesViewComponent)
                } else if (root.sideBarItem.currentIndex === 1
                    && stackView.currentItem.objectName !== stackView.preferredAllAppsViewObjectName) {
                    stackView.replace(stackView.preferredAllAppsViewComponent)
                } else if (root.sideBarItem.currentIndex === 2
                    && stackView.currentItem.objectName !== "autostartPage") {
                    stackView.replace(autostartPageComponent)
                } else if (root.sideBarItem.currentIndex > 2
                    && stackView.currentItem.objectName !== stackView.preferredAppsViewObjectName) {
                    stackView.replace(stackView.preferredAppsViewComponent)
                }
            }
        }
        Connections {
            target: kickoff
            function onExpandedChanged() {
                if (!kickoff.expanded && kickoff.contentArea.currentItem) {
                    kickoff.contentArea.currentItem.forceActiveFocus()
                }
            }
        }
    }
    // NormalPage doesn't get destroyed when deactivated, so the binding uses
    // StackView.status and visible. This way the bindings are reset when
    // NormalPage is Activated again.
    Binding {
        target: kickoff
        property: "sideBar"
        value: root.sideBarItem
        when: root.T.StackView.status === T.StackView.Active && root.visible
        restoreMode: Binding.RestoreBinding
    }
    Binding {
        target: kickoff
        property: "contentArea"
        value: root.contentAreaItem.currentItem // NOT just root.contentAreaItem
        when: root.T.StackView.status === T.StackView.Active && root.visible
        restoreMode: Binding.RestoreBinding
    }
}
