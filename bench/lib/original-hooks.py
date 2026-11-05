#!/usr/bin/env python3
"""original-hooks.py <XDG_DATA_HOME> <tree-delay-ms>: observation hooks in the PRIVATE copies of the Sky dock/indicator QML
(never the repo sources): S1TREE item-tree dump of every panel window (win-local rects, class, image sourceSize, Screen.name),
BENCH_GEOMETRY per indicator. Logs go through console.log into the bench plasmashell log."""
from pathlib import Path
import sys

data, delay = Path(sys.argv[1]), sys.argv[2]
dock = data / "plasma/plasmoids/org.sky.panel.dock/contents/ui/main.qml"
ind = data / "plasma/plasmoids/org.sky.panel.indicator/contents/ui/main.qml"

src = dock.read_text()
needle = "    fullRepresentation: Item {\n        id: dock\n"
assert src.count(needle) == 1, "dock QML changed: fullRepresentation anchor"
hook = """        Timer {
            interval: %s
            running: true
            onTriggered: {
                const win = dock.Window.window
                console.log("S1TREE_BEGIN screen=" + Screen.name + " dpr=" + Screen.devicePixelRatio + " win=" + win.width + "x" + win.height + " winDpr=" + win.devicePixelRatio + " visible=" + win.visible)
                function walk(it, depth) {
                    if (depth > 18) return
                    let cls = String(it).replace(/\\(0x[0-9a-f]+\\)/, "").replace(/_QML_\\d+|_QMLTYPE_\\d+/, "")
                    const g = it.mapToItem(win.contentItem, 0, 0)
                    let extra = ""
                    if (it.sourceSize !== undefined && it.paintedWidth !== undefined) extra = " src=" + it.source + " sourceSize=" + it.sourceSize.width + "x" + it.sourceSize.height + " painted=" + it.paintedWidth + "x" + it.paintedHeight + " smooth=" + it.smooth
                    console.log("S1POS screen=" + Screen.name + " d=" + depth + " cls=" + cls + " x=" + it.x + " y=" + it.y + " scale=" + it.scale + " rot=" + it.rotation + " tr=" + it.transform.length)
                    console.log("S1TREE screen=" + Screen.name + " d=" + depth + " cls=" + cls + " obj=" + it.objectName + " vis=" + it.visible + " op=" + it.opacity + " lx=" + g.x + " ly=" + g.y + " w=" + it.width + " h=" + it.height + extra)
                    for (let i = 0; i < it.children.length; ++i) walk(it.children[i], depth + 1)
                }
                walk(win.contentItem, 0)
                console.log("S1TREE_END screen=" + Screen.name)
            }
        }
""" % delay
dock.write_text(src.replace(needle, needle + hook, 1))

src = ind.read_text()
needle = "    preferredRepresentation: compactRepresentation\n"
assert src.count(needle) == 1, "indicator QML changed: preferredRepresentation anchor"
hook = """    Timer {
        interval: %s
        running: true
        onTriggered: {
            const item = root.compactRepresentationItem
            if (item) console.log("BENCH_GEOMETRY screen=" + Screen.name + " kind=" + root.kind
                + " x=" + item.mapToGlobal(0, 0).x + " width=" + item.width
                + " gap=" + root.leadingGap + " tray=" + root.trayComp
                + " dpr=" + Screen.devicePixelRatio + " winDpr=" + (root.Window.window ? root.Window.window.devicePixelRatio : -1)
                + " windowScreen=" + (root.Window.window && root.Window.window.screen ? root.Window.window.screen.name : "none")
                + " image=" + (item.benchImage ? item.benchImage.width + "x" + item.benchImage.height : "none")
                + " sourceSize=" + (item.benchImage ? item.benchImage.sourceSize.width + "x" + item.benchImage.sourceSize.height : "none"))
        }
    }
""" % delay
src = src.replace(needle, needle + hook, 1)
needle = "        id: compact\n"
assert src.count(needle) == 1, "indicator QML changed: compact anchor"
src = src.replace(needle, needle + "        readonly property Item benchImage: art\n", 1)
ind.write_text(src)

# step 2.R2: a `launcher` indicator keeps the clock picture of the applet's DEFAULT kind (`kind` is `clock` until the configuration is
# applied; `setMarkup` does not run for an empty `genmonName`, so the first protocol stays: REGISTER candidate). The stray picture covers the
# Kirigami.Icon under test; the private copy does not show the art of a launcher indicator (the Icon item itself is untouched). The
# `power` indicator has the same stale picture (no genmon script for its kind): it hung 86 px wide over the last launcher.
src = ind.read_text()
needle = "            visible: compact.hasArt\n"
assert src.count(needle) == 1, "indicator QML changed: art visible anchor"
ind.write_text(src.replace(needle, '            visible: compact.hasArt && root.kind !== "launcher" && root.kind !== "power"\n', 1))
