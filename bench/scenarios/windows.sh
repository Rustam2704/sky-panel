# parity: DCK-026
# parity: DIX-008
# parity: DIX-009
# windows (plan step 3.1): the panel's window model (org_kde_plasma_window_management v21 + virtual desktops v4 on its own connection) against the
# bench KWin: the panel writes its model as JSON after every change (SKY_DUMP_WINDOWS, test hook) and the scenario prints
# `workspace.windowList()` of the same moment from a KWin script; both must agree window by window (title, pid, app id, minimized, fullscreen,
# keep-above, screen, size, position, active). Two bench clients on two outputs; steps: open, minimize, restore, fullscreen, move to the other
# output, keep above, activate, close. The desktop list of the model must equal workspace.desktops.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_pre_panel() { export SKY_DUMP_WINDOWS="$PANEL_BENCH_DIR/windows-dump.json"; rm -f "$SKY_DUMP_WINDOWS"; }
# kwin_windows <tag>: workspace.windowList() as a JSON list
kwin_windows() {
    kwin_print "$1" 'var rows = []; var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { var w = ws[i];
  rows.push({caption: w.caption, pid: w.pid, desktopFileName: w.desktopFileName, resourceClass: String(w.resourceClass), resourceName: String(w.resourceName),
    minimized: w.minimized, fullScreen: w.fullScreen, keepAbove: w.keepAbove, active: w === workspace.activeWindow, output: w.output ? w.output.name : "",
    x: Math.round(w.frameGeometry.x), y: Math.round(w.frameGeometry.y), width: Math.round(w.frameGeometry.width), height: Math.round(w.frameGeometry.height),
    normalWindow: w.normalWindow, dialog: w.dialog, dock: w.dock}) }
print("@TAG@ " + JSON.stringify(rows))' >"$PANEL_BENCH_DIR/kwin-windows.json"
}
# kwin_do <tag> <caption> <js statement on w>: apply a change to the window with that caption
kwin_do() {
    kwin_print "$1" 'var ws = workspace.windowList(); var r = "none";
for (var i = 0; i < ws.length; i++) { var w = ws[i]; if (w.caption == "'"$2"'") { '"$3"'; r = "done" } }
print("@TAG@ " + r)'
}
# step <label> <expect captions> [absent captions]: wait for the dump to settle, then compare with KWin
step() {
    local label=$1 expect=$2 absent=${3:-} i
    sleep "${PANEL_RUST_WIN_SETTLE:-1.5}"
    kwin_windows "w-$label"
    echo "STEP $label"
    python3 "$here/lib/windowscheck.py" compare "$SKY_DUMP_WINDOWS" "$PANEL_BENCH_DIR/kwin-windows.json" ${expect:+--expect-captions "$expect"} ${absent:+--absent "$absent"}
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    sleep "${PANEL_RUST_COST_SETTLE:-2}"
    expect_ev 0 'event=windows-unavailable' 0 'the compositor serves window management' || rc=1
    [[ -s $SKY_DUMP_WINDOWS ]] || sleep 2
    start_window rust-bench-a; local pid_a=$win_pid
    start_window rust-bench-b; local pid_b=$win_pid
    step open 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-min rust-bench-a 'w.minimized = true' >/dev/null;           step minimized 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-res rust-bench-a 'w.minimized = false' >/dev/null;          step restored 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-fs rust-bench-b 'w.fullScreen = true' >/dev/null;           step fullscreen 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-nfs rust-bench-b 'w.fullScreen = false' >/dev/null
    kwin_do w-mv rust-bench-b 'for (var j = 0; j < workspace.screens.length; j++) { if (workspace.screens[j].name == "Virtual-1") workspace.sendClientToScreen(w, workspace.screens[j]) }' >/dev/null
    step moved 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-ka rust-bench-a 'w.keepAbove = true' >/dev/null;            step keep-above 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-act rust-bench-b 'workspace.activeWindow = w' >/dev/null;   step activated 'rust-bench-a,rust-bench-b' || rc=1
    kwin_do w-cl rust-bench-a 'w.closeWindow()' >/dev/null;               step closed 'rust-bench-b' rust-bench-a || rc=1
    # the desktop list of the model = workspace.desktops (ids and names)
    local kd; kd=$(kwin_print w-desk 'var p = []; for (var i = 0; i < workspace.desktops.length; i++) p.push(workspace.desktops[i].id + "|" + workspace.desktops[i].name); print("@TAG@ " + p.join(","))')
    local md; md=$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(",".join(x["id"]+"|"+x["name"] for x in d["desktops"]))' "$SKY_DUMP_WINDOWS")
    [[ -n $kd && $kd == "$md" ]] && echo "OK   desktop list equals workspace.desktops ($md)" || { echo "FAIL: desktops KWin=[$kd] model=[$md]"; rc=1; }
    kill "$pid_a" "$pid_b" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
