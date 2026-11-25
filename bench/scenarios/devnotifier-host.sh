# devnotifier-host (setup-83 DEV; audit AUD-A BROKEN 1): the stock "Disks & Devices" applet (org.kde.plasma.devicenotifier: mount and
# open, safely remove) lived in the stock panel's system tray; sky-panel keeps it in the service panel `org.sky.svc` of every output,
# next to notifications and clipboard (rust/sky-panel/src/dbus/plasmashell.rs). Rules (FAIL on any):
#   1 after the panel start every screen plasmashell has holds ONE org.sky.svc panel with ONE devicenotifier; the panel log says
#     status=added (or present) for it on every output
#   2 a second panel start adds none: the same counts, the new panel's log says status=present for it on every output, no `added`
#   3 its popup opens (the bench gives the applet of screen 0 a key, the stock action `activate widget N`): the picture changes in the
#     bottom right of screen 0; KWin has a plasmashell window there on top of the stacking order; Escape closes it (keyboard reaches it)
#   4 a click on the popup's empty top strip keeps it open (the pointer reaches it); a click on the desktop closes it
# No device row is ever clicked: an action would mount/unmount on the real system bus.
# A device insert is not produced here (a loop device on the system bus would pop on the owner's live screen too).
source "$here/scenarios/probe-svc-panel.sh"   # scenario_prepare (sky theme, org.sky.svc package), sp_panels; dh_* of probe-desk-host.sh
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
dn_plugin=org.kde.plasma.devicenotifier
dn_counts() {   # one line per screen: screen=<i> svc=<service panels> dn=<devicenotifiers in them> ids=<applet ids>
    evaluate 'var o=[]; for (var s=0; s<screenCount; ++s) { var n=0, d=0, ids=[]; panels().forEach(function(p){ if (p.screen !== s || p.type !== "org.sky.svc") return; ++n; p.widgets("'"$dn_plugin"'").forEach(function(a){ ++d; ids.push(a.id) }) }); o.push("screen="+s+" svc="+n+" dn="+d+" ids="+ids.join(",")) } print(o.join("\n"))' 2>&1
}
dn_check_counts() {   # dn_check_counts <label>: rule 1/2 counts
    local counts rc=0 line
    counts=$(dn_counts)
    while read -r line; do
        echo "COUNT $1: $line"
        [[ $line =~ ^screen=[0-9]+\ svc=1\ dn=1\ ids=[0-9]+$ ]] || { echo "FAIL: $1: not one service panel with one devicenotifier: $line"; rc=1; }
    done <<<"$counts"
    [[ $(grep -c '^screen=' <<<"$counts") == 2 ]] || { echo "FAIL: $1: expected 2 screens, got: $counts"; rc=1; }
    return "$rc"
}
dn_log_check() {   # dn_log_check <log> <allowed statuses regex> <label>
    local lines rc=0 out
    lines=$(grep -a "event=stock-applet-host .*plugin=$dn_plugin" "$1" || :)
    sed "s/^.*sky-panel: /HOSTLOG $3: /" <<<"$lines"
    for out in Virtual-0 Virtual-1; do
        grep -aqE "output=$out plugin=$dn_plugin status=($2)( |$)" <<<"$lines" || { echo "FAIL: $3: no status=($2) for $out"; rc=1; }
    done
    if grep -aqvE "status=($2)( |$)" <<<"$lines"; then echo "FAIL: $3: other status than ($2)"; rc=1; fi
    return "$rc"
}
dn_top() {   # KWin's view: the plasmashell windows, the last of the stacking order, the active window
    kwin_print "dn-$1" 'var s = workspace.stackingOrder; var rows = [];
for (var i = 0; i < s.length; i++) { var w = s[i]; if (String(w.resourceClass).indexOf("plasmashell") < 0) continue;
  rows.push(i + ":" + w.caption + "|" + Math.round(w.frameGeometry.x) + "," + Math.round(w.frameGeometry.y) + "," + Math.round(w.frameGeometry.width) + "x" + Math.round(w.frameGeometry.height) + "|type=" + w.windowType + "|popup=" + w.popupWindow + "|active=" + (w === workspace.activeWindow)) }
var t = s[s.length - 1];
print("@TAG@ count=" + s.length + " top=" + (s.length - 1) + ":" + String(t.resourceClass) + "|" + Math.round(t.frameGeometry.x) + "," + Math.round(t.frameGeometry.y) + "," + Math.round(t.frameGeometry.width) + "x" + Math.round(t.frameGeometry.height) + " plasmashell=[" + rows.join(" ; ") + "]")'
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR/evidence}
    mkdir -p "$out"
    local rc=0 id act names top g
    sleep 8
    echo '=== rule 1: after the panel start ==='
    echo "PANELS: $(sp_panels)"
    dn_check_counts start || rc=1
    dn_log_check "$PANEL_LOG" 'added|present' start || rc=1
    echo "QML messages: $(grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell.log" | grep -ai 'devicenotifier' | head -10 | tr '\n' '|')"

    echo '=== rule 2: a second panel start ==='
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel2.wl.log" || return 1
    sleep 6
    dn_check_counts restart || rc=1
    dn_log_check "$PANEL_LOG" 'present' restart || rc=1

    echo '=== rule 3: the popup, opened by the stock action activate widget N ==='
    g=$(evaluate 'var g=screenGeometry(0); print(g.x+","+g.y+","+g.width+","+g.height)' 2>&1 | head -1)
    echo "SCREEN0: $g"
    finput move 1028 700; sleep 1
    dh_shot dn-desktop
    id=$(evaluate 'var o=[]; panels().forEach(function(p){ if (p.screen === 0 && p.type === "org.sky.svc") p.widgets("'"$dn_plugin"'").forEach(function(a){ a.globalShortcut="Meta+Alt+D"; o.push(a.id) }) }); print(o.join(" "))' 2>/dev/null | head -1)
    sleep 2
    names=$(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames 2>&1)
    act=$(grep -a "widget ${id%% *}\$" <<<"$names" | head -1 || :); act=${act:-activate widget ${id%% *}}
    echo "INVOKE devicenotifier id=[$id] [$act]: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
    sleep 3
    dh_shot dn-popup
    dh_diff dn-desktop dn-popup 'devicenotifier popup opened by its action' | tee "$PANEL_BENCH_DIR/dn-diff.txt"
    grep -q 'diff_bbox_px=(' "$PANEL_BENCH_DIR/dn-diff.txt" || { echo 'FAIL: the popup did not change the picture'; rc=1; }
    top=$(dn_top open); echo "KWIN open: $top"
    [[ $top =~ top=[0-9]+:org\.kde\.plasmashell ]] || { echo 'FAIL: the top of the stacking order is not a plasmashell window'; rc=1; }
    [[ $top =~ \|type=18\|popup=false\|active=true ]] || { echo 'FAIL: no active plasmashell popup window (keyboard focus)'; rc=1; }
    finput key 1; sleep 2
    dh_shot dn-closed
    dh_diff dn-desktop dn-closed 'after Escape (None = closed)' | tee "$PANEL_BENCH_DIR/dn-diff2.txt"
    grep -q 'diff_bbox_px=None' "$PANEL_BENCH_DIR/dn-diff2.txt" || { echo 'FAIL: Escape did not close the popup'; rc=1; }

    echo '=== informational: the same action again after Escape ==='
    echo "INVOKE again: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
    sleep 3
    dh_shot dn-reopen
    dh_diff dn-desktop dn-reopen 'the action again after Escape'
    top=$(dn_top reopen); echo "KWIN reopen: $top"
    finput key 1; sleep 2
    dh_shot dn-closed2
    dh_diff dn-desktop dn-closed2 'after the second Escape (None = closed)'
    echo "INVOKE third: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
    sleep 3
    dh_shot dn-reopen3
    dh_diff dn-desktop dn-reopen3 'the action a third time'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" >/dev/null 2>&1; sleep 2
    dh_shot dn-closed3
    dh_diff dn-desktop dn-closed3 'the action a fourth time (toggle: None = closed)'
    echo '=== rule 4: the pointer reaches the popup (a click on its empty top strip keeps it open; a click that fell through to the desktop would close it) ==='
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" >/dev/null 2>&1
    sleep 3
    top=$(dn_top click); echo "KWIN before click: $top"
    local px py
    if [[ $top =~ ([0-9]+):plasmashell\|([0-9]+),([0-9]+),([0-9]+)x([0-9]+)\|type=18 ]]; then
        px=$(( BASH_REMATCH[2] + BASH_REMATCH[4] / 2 )); py=$(( BASH_REMATCH[3] + 12 ))
        echo "CLICK popup at $px $py"
        finput left "$px" "$py"; sleep 2
        dh_shot dn-clicked
        dh_diff dn-desktop dn-clicked 'after a click inside the popup (bbox = still open)' | tee "$PANEL_BENCH_DIR/dn-diff4.txt"
        grep -q 'diff_bbox_px=(' "$PANEL_BENCH_DIR/dn-diff4.txt" || { echo 'FAIL: a click inside the popup closed it (the pointer did not reach it)'; rc=1; }
        finput left 1028 700; sleep 2
        dh_shot dn-outside
        dh_diff dn-desktop dn-outside 'after a click on the desktop (None = closed)'
    else
        echo 'FAIL: the popup did not open for the pointer check'; rc=1
    fi
    echo "QML messages (devicenotifier): $(grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell.log" | grep -ai 'devicenotifier' | head -10 | tr '\n' '|')"
    return "$rc"
}
