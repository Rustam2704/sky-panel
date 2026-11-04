# fullscreen (S1 section 5): a fullscreen client must stack above the panel and the exclusive zone must stay.
# Oracle (S1): fullscreen window layer 5 > dock layer 3, clientArea(MaximizeArea).y == panel height (47), FullScreenArea == output.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_NEEDS_PLASMASHELL=1
run_scenario() {
    local rc=0
    cat >"$PANEL_BENCH_DIR/fs.qml" <<'QML'
import QtQuick
import QtQuick.Window
Window {
    id: w
    visible: true
    title: "rust-bench-fullscreen"
    width: 800; height: 600
    color: "#202020"
    Text { anchors.centerIn: parent; color: "white"; text: "fullscreen client"; font.pixelSize: 48 }
    Timer { interval: 3000; running: true; onTriggered: w.visibility = Window.FullScreen }
    Timer { interval: 40000; running: true; onTriggered: Qt.quit() }
}
QML
    cat >"$PANEL_BENCH_DIR/probe.js" <<'JS'
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { var w = ws[i]; print("RUSTFS WIN " + (w.caption||"") + " class=" + w.resourceClass + " fullScreen=" + w.fullScreen + " dock=" + w.dock + " layer=" + w.layer + " frame=" + w.frameGeometry.x + "," + w.frameGeometry.y + "," + w.frameGeometry.width + "x" + w.frameGeometry.height) }
var s = workspace.activeScreen;
print("RUSTFS AREA full=" + JSON.stringify(workspace.clientArea(KWin.FullScreenArea, s, workspace.currentDesktop)) + " max=" + JSON.stringify(workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop)))
JS
    sleep 4
    QT_QPA_PLATFORM=wayland qml6 "$PANEL_BENCH_DIR/fs.qml" >"$PANEL_BENCH_DIR/fs-client.log" 2>&1 &
    local fs=$!
    sleep 1; shotm fs-windowed
    sleep 5; mark 'fullscreen active'
    local id out
    id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$PANEL_BENCH_DIR/probe.js" rust-fs-probe)
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run >/dev/null 2>&1 || :
    sleep 1
    out=$(journalctl --user --no-pager -o cat --since '-20 seconds' 2>/dev/null | grep 'RUSTFS' || :)
    echo "$out"
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.stop >/dev/null 2>&1 || :
    shotm fs-fullscreen
    if panel_alive; then
        local fsl dockl
        fsl=$(grep -o 'rust-bench-fullscreen.*' <<<"$out" | grep -o 'layer=[0-9]*' | head -1 | cut -d= -f2)
        dockl=$(grep 'dock=true' <<<"$out" | grep -o 'layer=[0-9]*' | head -1 | cut -d= -f2)
        echo "FULLSCREEN_LAYER=${fsl:-none} DOCK_LAYER=${dockl:-none}"
        [[ -n $fsl && -n $dockl && $fsl -gt $dockl ]] || { echo 'FULLSCREEN_NOT_ABOVE_PANEL (or probe output not found)'; rc=1; }
        grep -q 'max={"x":0,"y":47' <<<"$out" || { echo 'EXCLUSIVE_ZONE_NOT_47'; rc=1; }
    else echo 'SKIP panel assertions: no sky-panel'; rc=77; fi
    kill "$fs" 2>/dev/null || :
    return "$rc"
}
