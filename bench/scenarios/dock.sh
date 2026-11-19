# parity: DCK-001
# parity: DCK-002
# parity: DCK-004
# parity: DCK-005
# parity: DCK-006
# parity: DCK-007
# parity: DCK-008
# parity: DCK-013
# parity: DCK-022
# parity: DIX-002
# parity: DIX-003
# parity: DIX-004
# parity: DIX-005
# dock (plan step 3.2): the dock's model of the Rust panel (one `TasksModel` per panel, `data::tasks`) against the bench KWin. The panel writes
# the rows of every panel's model as JSON after each change (SKY_DUMP_DOCK, test hook) and the scenario prints `workspace.windowList()` of the
# same moment from a KWin script. Private application entries (qml6's windows match the pinned `rust-bench-pin`), a private launchers.json.
# One task list on every screen (owner 08.11 item 3, commit e6921067): the copy panels' screen filter is the dock item's by_screen setting,
# default off, and the bench keeps the default, so BOTH docks must show the same rows and every output's windows in every step.
# Steps: nothing running (3 launchers on both docks); one window (replaces its launcher on both docks); two windows (a group where the first
# window was); the second on the other output (still one group on both docks: no screen filter); both minimized (the group is minimized only when ALL are); demands attention; one closed; none; launchers.json edited by
# somebody else (order, removed pin: the running window leaves the launcher area, pin back first: it takes the place again).
# NOT in this bench: a startup row (needs a launcher that sends activation feedback) - covered by CARGO (`launchers_then_windows_then_a_startup_
# through_the_real_window_model`); the urgent window outside its group (a window must be urgent when it enters: CARGO `data::tasks`, `items::dock`).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
APP=${PANEL_RUST_DOCK_APP:-org.qt-project.qml6}
P=rust-bench-pin; O=rust-bench-other; T=rust-bench-third
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications" id
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    for id in "$O" "$T"; do
        printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=application-x-executable\nExec=true\n' "$id" >"$apps/$id.desktop"
    done
    # the pinned app's entry names the class the qml6 clients have (StartupWMClass is matched against the app id first)
    printf '[Desktop Entry]\nType=Application\nName=Bench Pin\nIcon=application-x-executable\nExec=true\nStartupWMClass=%s\n' "$APP" >"$apps/$P.desktop"
    printf '%s\n' "[\"applications:$P.desktop\",\"applications:$O.desktop\",\"applications:$T.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    export SKY_DUMP_DOCK="$PANEL_BENCH_DIR/dock-dump.json"
    rm -f "$SKY_DUMP_DOCK"
}
kwin_windows() {
    kwin_print "$1" 'var rows = []; var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { var w = ws[i];
  rows.push({caption: w.caption, desktopFileName: w.desktopFileName, resourceClass: String(w.resourceClass), minimized: w.minimized,
    output: w.output ? w.output.name : "", normalWindow: w.normalWindow, demandsAttention: w.demandsAttention}) }
print("@TAG@ " + JSON.stringify(rows))' >"$PANEL_BENCH_DIR/kwin-windows.json"
}
kwin_do() {
    kwin_print "$1" 'var ws = workspace.windowList(); var r = "none";
for (var i = 0; i < ws.length; i++) { var w = ws[i]; if (w.caption == "'"$2"'") { '"$3"'; r = "done" } }
print("@TAG@ " + r)'
}
to_output() {  # to_output <caption> <Virtual-N>
    kwin_do "to-$1" "$1" 'for (var j = 0; j < workspace.screens.length; j++) { if (workspace.screens[j].name == "'"$2"'") workspace.sendClientToScreen(w, workspace.screens[j]) }' >/dev/null
}
# dstep <label> <spec>: the rows both docks must show (Virtual-0 and Virtual-1, no screen filter). No settle sleep (REGISTER P99): the step is reached when KWin's window list and the panel's dump both
# show it. The dump is written by rename (dock_host.rs write_dump), so it is complete whenever it is read; kwin-windows.json is complete
# when kwin_windows returns (a redirect of a function that has finished). Each try asks KWin again (a closed client leaves KWin's list a
# moment later) and reads the dump of that moment; the last try's report is printed. An EMPTY answer of KWin is not a state to wait
# for: kwin_print (lib/outputs.sh) waits for the script's own printed line, so empty means the script never printed (KWIN_PRINT_NO_ANSWER
# on stderr); reported as such and not asked again. (`echo ""` leaves one newline: the test is on the text, not on the file size.)
dstep() {
    local label=$1 end=$((SECONDS + ${PANEL_RUST_DOCK_WAIT:-10})) out ok
    while :; do
        kwin_windows "d-$label"
        [[ -n $(<"$PANEL_BENCH_DIR/kwin-windows.json") ]] || { echo "STEP $label"; echo "FAIL: KWin's window list came back empty (the probe script printed no line)"; return 1; }
        out=$(python3 "$here/lib/dockcheck.py" compare "$SKY_DUMP_DOCK" "$PANEL_BENCH_DIR/kwin-windows.json" --main Virtual-0 --main Virtual-1 --expect "Virtual-0=$2" --expect "Virtual-1=$2" 2>&1) && ok=0 || ok=1
        [[ $ok == 0 ]] || (( SECONDS >= end )) && break
    done
    echo "STEP $label"
    printf '%s\n' "$out"
    return "$ok"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-dock-out}
    mkdir -p "$out"
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    sleep "${PANEL_RUST_COST_SETTLE:-2}"
    expect_ev 0 'event=windows-unavailable' 0 'the compositor serves window management' || rc=1
    local launchers="L:$O|L:$T" all="L:$P|L:$O|L:$T"
    dstep none "$all" || rc=1
    start_window rust-bench-a; local pid_a=$win_pid
    to_output rust-bench-a Virtual-0
    dstep one "W:$P:rust-bench-a|$launchers" || rc=1
    start_window rust-bench-b; local pid_b=$win_pid
    to_output rust-bench-b Virtual-0
    dstep group "G:$P:rust-bench-a,rust-bench-b|$launchers" || rc=1
    shotm dock-group; cp "$PANEL_BENCH_DIR/dock-group.png" "$out/" 2>/dev/null || :
    to_output rust-bench-b Virtual-1
    dstep moved "G:$P:rust-bench-a,rust-bench-b|$launchers" || rc=1
    kwin_do d-min-a rust-bench-a 'w.minimized = true' >/dev/null
    dstep min-one "G:$P:rust-bench-a,rust-bench-b|$launchers" || rc=1
    kwin_do d-min-b rust-bench-b 'w.minimized = true' >/dev/null
    dstep min-all "G:$P:rust-bench-a,rust-bench-b!m|$launchers" || rc=1
    kwin_do d-dem-b rust-bench-b 'w.demandsAttention = true' >/dev/null
    dstep demanding "G:$P:rust-bench-a,rust-bench-b!mu|$launchers" || rc=1
    kwin_do d-res-a rust-bench-a 'w.minimized = false' >/dev/null
    kwin_do d-res-b rust-bench-b 'w.minimized = false; w.demandsAttention = false' >/dev/null
    kwin_do d-close-a rust-bench-a 'w.closeWindow()' >/dev/null
    dstep closed-a "W:$P:rust-bench-b|$launchers" || rc=1
    kwin_do d-close-b rust-bench-b 'w.closeWindow()' >/dev/null
    dstep closed-b "$all" || rc=1
    # launchers.json edited by somebody else (genmond-style: temporary file + rename): the order follows
    printf '%s\n' "[\"applications:$T.desktop\",\"applications:$P.desktop\",\"applications:$O.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json.tmp"
    mv "$XDG_CONFIG_HOME/sky-desktop/launchers.json.tmp" "$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    dstep reordered "L:$T|L:$P|L:$O" || rc=1
    # a window while the pin is not in the list: the window is a task after the launchers; pin back first: it takes that place
    start_window rust-bench-c; local pid_c=$win_pid
    to_output rust-bench-c Virtual-0
    printf '%s\n' "[\"applications:$O.desktop\",\"applications:$T.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json.tmp"
    mv "$XDG_CONFIG_HOME/sky-desktop/launchers.json.tmp" "$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    dstep unpinned "L:$O|L:$T|W:$P:rust-bench-c" || rc=1
    printf '%s\n' "[\"applications:$P.desktop\",\"applications:$O.desktop\",\"applications:$T.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json.tmp"
    mv "$XDG_CONFIG_HOME/sky-desktop/launchers.json.tmp" "$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    dstep repinned "W:$P:rust-bench-c|$launchers" || rc=1
    shotm dock-pinned; cp "$PANEL_BENCH_DIR/dock-pinned.png" "$out/" 2>/dev/null || :
    cp "$SKY_DUMP_DOCK" "$out/dock-dump.json" 2>/dev/null || :
    kill "$pid_a" "$pid_b" "$pid_c" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
