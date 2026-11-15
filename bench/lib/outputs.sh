# helpers of the output / crash scenarios (plan steps 1.2 and 1.8); sourced by the scenarios inside the bench, never alone.
OUTPUTSCHECK="python3 $here/lib/outputscheck.py"
SURFACECHECK="python3 $here/lib/surfacecheck.py"
PANEL_LOG="$PANEL_BENCH_DIR/panel.wl.log"
# enabled_names: connector names of the enabled outputs of the bench KWin, sorted, one line
enabled_names() { kscreen-doctor -j | python3 -c 'import json,sys; print(" ".join(sorted(x["name"] for x in json.load(sys.stdin)["outputs"] if x.get("enabled"))))'; }
# expect_roles <names>: `Virtual-0:main,Virtual-1:copy` by the ORIGINAL rule (sky-panel.js:202: eDP-* is main, the rest copy);
# the bench names are Virtual-N, so SKY_FAKE_INTERNAL_OUTPUT (the panel's test seam) lists the connectors that count as internal
expect_roles() {
    python3 -c '
import os, sys
internal = [n for n in os.environ.get("SKY_FAKE_INTERNAL_OUTPUT", "").split(",") if n]
print(",".join(n + ":" + ("main" if n.startswith("eDP-") or n in internal else "copy") for n in sys.argv[1:]))' "$@"
}
# output_cmd disable|enable <name>
output_cmd() {
    mark "$1 $2"
    kscreen-doctor "output.$2.$1" >"$PANEL_BENCH_DIR/$1-$2.log" 2>&1 || { echo "OUTPUT_${1^^}_FAILED $2: $(cat "$PANEL_BENCH_DIR/$1-$2.log")"; return 1; }
}
# check_outputs <label> [clamshell true|false]: after the settle time, the live panels of the CURRENT $PANEL_LOG must equal the enabled
# outputs (wire name of the wl_output, panel events, roster line), every R5 row and the 1.1 surface rows must hold
check_outputs() {
    local label=$1 clam=${2:-} names expect n rc=0 count
    sleep "${PANEL_RUST_OUTPUT_SETTLE:-3}"
    names=$(enabled_names); expect=$(expect_roles $names); count=$(wc -w <<<"$names")
    n=$(wc -l <"$PANEL_LOG")
    mark "state $label"
    echo "STATE $label enabled=[$names] expect=[$expect]"
    $OUTPUTSCHECK state "$PANEL_LOG" "$n" --expect "$expect" ${clam:+--clamshell "$clam"} || rc=1
    $WLCHECK check "$PANEL_LOG" --outputs "$count" || rc=1
    $SURFACECHECK "$PANEL_LOG" --outputs "$count" >"$PANEL_BENCH_DIR/surfacecheck-$label.out" || { rc=1; grep FAIL "$PANEL_BENCH_DIR/surfacecheck-$label.out"; }
    panel_alive || { echo "PANEL_DEAD at $label"; rc=1; }
    return "$rc"
}
# start_panel <log>: a new sky-panel process, WAYLAND_DEBUG trace in <log> (the stand-in for systemd Restart= of step 5.5)
start_panel() {
    PANEL_LOG=$1
    WAYLAND_DEBUG=${PANEL_WAYLAND_DEBUG:-1} SKY_PANEL_DEBUG=1 sky-panel ${PANEL_RUST_ARGS:-} >"$PANEL_LOG" 2>&1 &
    panel_pid=$!
    export panel_pid
    sleep "${PANEL_RUST_SETTLE:-3}"
    kill -0 "$panel_pid" 2>/dev/null || { echo "PANEL_START_FAILED: $(tail -5 "$PANEL_LOG")"; return 1; }
    echo "PANEL_PID=$panel_pid LOG=$PANEL_LOG"
}
# kwin_print <tag> <js>: run a KWin script on the PRIVATE bus whose body `<js>` calls print(...) once with a string; echoes that string
# (journal technique of fullscreen.sh: the bench KWin's stdout lands in the user journal)
kwin_print() {
    local tag=$1 id out js="$PANEL_BENCH_DIR/probe-$1.js"
    printf '%s\n' "$2" | sed "s/@TAG@/RUSTPROBE $tag/" >"$js"
    id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$js" "rust-probe-$tag")
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run >/dev/null 2>&1 || :
    sleep 1
    out=$(journalctl --user --no-pager -o cat --since '-15 seconds' 2>/dev/null | grep "RUSTPROBE $tag " | tail -1 | sed "s/^.*RUSTPROBE $tag //")
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.stop >/dev/null 2>&1 || :
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript "rust-probe-$tag" >/dev/null 2>&1 || :
    echo "$out"
}
# work_areas <tag>: KWin MaximizeArea per screen as `Virtual-0=47+853 Virtual-1=47+853` (y+height, logical px)
work_areas() {
    kwin_print "$1" 'var parts = [];
for (var i = 0; i < workspace.screens.length; i++) { var s = workspace.screens[i]; var a = workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop); parts.push(s.name + "=" + a.y + "+" + a.height) }
print("@TAG@ " + parts.sort().join(" "))'
}
# window_output <tag> <caption>: name of the output of the window with that caption (or `none`)
window_output() {
    kwin_print "$1" 'var o = "none"; var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") o = ws[i].output.name }
print("@TAG@ " + o)'
}
# move_window <tag> <caption> <output>: send that window to that output
move_window() {
    kwin_print "$1" 'var done = "no"; var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") { for (var j = 0; j < workspace.screens.length; j++) { if (workspace.screens[j].name == "'"$3"'") { workspace.sendClientToScreen(ws[i], workspace.screens[j]); done = "yes" } } } }
print("@TAG@ " + done)'
}
