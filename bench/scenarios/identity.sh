# parity: WIN-001
# identity (plan step 5.1, decision D3): the scripts that recognise the panel by its window class accept BOTH classes. With the Rust panel
# running (KWin derives its class `sky-panel` from the executable: dock_layers prints it), the REAL sky-popups KWin script of the repo must
# not report it as a popup row, and the REAL star-time sky-wallpaper-state.js must pick the panel's output and its covering rect.
# Receivers: lib/fake-sink.py owns org.sky.WallpaperState and logs every Set; org.sky.PopupState is owned by the panel itself since step 2.4b, so
# the sink only WATCHES the sky-popups reports (bus monitor) and logs them; the consumers
# sky-popupd / sky-genmond are not started (their class handling is unit-tested in tests/test_spectre_f1.py PanelIdentityTest).
# Controls: the pre-5.1 scripts (frozen copies under oracle/identity) DO report the panel as a row and DO miss its rect; a second dock window of
# another class (a renamed copy of the binary) IS reported as a row by the new script (rows work at all).
# Needs the star-time checkout next to the repo (../star-time) for the new wallpaper-state script.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
POPUPS_REL=desktop-hosts/spectre/share/kwin/scripts/sky-popups/contents/code/main.js
# The pre-5.1 scripts of the negative controls are FROZEN files of the bench (REGISTER P95): oracle/identity/sky-popups-pre-5.1.js is the
# repo's sky-popups main.js at 61b03d06^ (sha256 483db70f…), oracle/identity/sky-wallpaper-state-pre-5.1.js is star-time's
# kwin/sky-wallpaper-state.js at 1d67b89^ (sha256 548b69f4…). Not git HEAD and not the installed copy: both become the new script.
scenario_prepare() {   # outside the bench: the pre-5.1 scripts for the negative controls
    cp "$here/oracle/identity/sky-popups-pre-5.1.js" "$PANEL_BENCH_DIR/old-popups.js"
    cp "$here/oracle/identity/sky-wallpaper-state-pre-5.1.js" "$PANEL_BENCH_DIR/old-wallpaper-state.js"
}
# sink_n: number of lines in the sink; sink_last <kind> <after-n>: the last payload of that kind after line n, as JSON ('' if none)
sink_n() { wc -l <"$PANEL_BENCH_DIR/sink.jsonl" 2>/dev/null || echo 0; }
sink_last() {
    python3 - "$PANEL_BENCH_DIR/sink.jsonl" "$1" "$2" <<'PY'
import json, sys
last = ''
for number, line in enumerate(open(sys.argv[1], encoding="utf-8")):
    row = json.loads(line)
    if number >= int(sys.argv[3]) and row["kind"] == sys.argv[2]:
        last = json.dumps(row["payload"])
print(last)
PY
}
# load_script <file> <name>: load and run a KWin script on the bench KWin; the script reports at once
load_script() {
    local id
    id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$1" "$2") || return 1
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run >/dev/null 2>&1 || return 1
}
unload_script() { qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript "$1" >/dev/null 2>&1 || :; }
# docks <tag>: JSON {"docks":[{cls,out,g:[x,y,w,h]}...] (windowList order), "screens":{name:[x,y,w,h]}}
docks() {
    kwin_print "$1" 'var d = [], s = {};
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].dock) { var g = ws[i].frameGeometry; d.push({cls: String(ws[i].resourceClass), out: ws[i].output.name, g: [g.x, g.y, g.width, g.height]}) } }
for (var j = 0; j < workspace.screens.length; j++) { var q = workspace.screens[j].geometry; s[workspace.screens[j].name] = [q.x, q.y, q.width, q.height] }
print("@TAG@ " + JSON.stringify({docks: d, screens: s}))'
}
# wallpaper_verdict <state json> <docks json> new|old: new must pick the panel's output and its rect; old (control) must miss the rect
wallpaper_verdict() {
    python3 - "$@" <<'PY'
import json, sys
state, layout, which = json.loads(sys.argv[1]), json.loads(sys.argv[2]), sys.argv[3]
panel = next(d for d in layout["docks"] if d["cls"] == "sky-panel")
screen = layout["screens"][panel["out"]]
picks_output = state["dock_output"] == panel["out"] and state["screen"] == screen
has_rect = panel["g"] in state["rects"]
print(f"{which}: panel on {panel['out']} rect {panel['g']}; state dock_output={state['dock_output']} screen={state['screen']} -> picks_output={picks_output} has_panel_rect={has_rect}")
if which == "new":
    ok = picks_output and has_rect
    print("OK   new wallpaper-state picks the panel's output and its covering rect" if ok else "FAIL new wallpaper-state")
else:
    ok = not has_rect
    print("OK   control: the pre-5.1 script misses the panel rect" if ok else "FAIL control did not show the old behaviour")
sys.exit(0 if ok else 1)
PY
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n out rows fresh layout
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    local star; star=$(dirname "$(readlink -f "$repo/tools")")/../star-time/kwin/sky-wallpaper-state.js   # the repo may be a symlinked scratch copy
    [[ -f $star ]] || { echo "SKIP: no star-time checkout at $star"; return 77; }
    python3 "$here/lib/fake-sink.py" "$PANEL_BENCH_DIR/sink.jsonl" >>"$PANEL_BENCH_DIR/sink.log" 2>&1 &
    sink_pid=$!
    local i; for ((i=0; i<50; ++i)); do bus_has org.sky.PopupState && bus_has org.sky.WallpaperState && break; sleep .2; done
    bus_has org.sky.PopupState && bus_has org.sky.WallpaperState || { echo 'FAIL: org.sky.PopupState (the panel) or org.sky.WallpaperState (the sink) is not on the bus'; return 1; }
    : >"$PANEL_BENCH_DIR/sink.jsonl"
    sleep 2
    out=$(dock_layers id-docks); echo "DOCKS: $out"
    [[ $out == 'sky-panel@Virtual-0:3 sky-panel@Virtual-1:3' ]] || { echo 'FAIL: the Rust panel is not class sky-panel on both outputs'; rc=1; }
    docks id-d1 | tee "$PANEL_BENCH_DIR/docks.json"

    # ---- sky-popups ----
    n=$(sink_n)
    load_script "$repo/$POPUPS_REL" sky-popups-id-new || { echo 'FAIL: cannot load the new sky-popups'; rc=1; }
    wait_until 10 test -n "$(sink_last popup "$n")"
    rows=$(sink_last popup "$n"); echo "POPUPS_NEW rows: $rows"
    python3 - "$rows" <<'PY' || { echo 'FAIL: the new sky-popups reports the Rust panel as a popup row'; rc=1; }
import json, sys
rows = json.loads(sys.argv[1])
bad = [r for r in rows if r[0] in ("sky-panel", "org.kde.plasmashell")]
sys.exit(1 if bad else 0)
PY
    [[ -n $rows ]] && echo 'OK   new sky-popups: the panel (both outputs) is not a popup row'
    unload_script sky-popups-id-new
    if [[ -s $PANEL_BENCH_DIR/old-popups.js ]]; then
        n=$(sink_n); load_script "$PANEL_BENCH_DIR/old-popups.js" sky-popups-id-old
        wait_until 10 test -n "$(sink_last popup "$n")"
        rows=$(sink_last popup "$n"); echo "POPUPS_OLD (control) rows: $rows"
        if grep -q '"sky-panel"' <<<"$rows"; then echo 'OK   control: the pre-5.1 script DOES report the panel as a row'; else echo 'FAIL: control did not show the old behaviour'; rc=1; fi
        unload_script sky-popups-id-old
    else echo 'FAIL: the frozen pre-5.1 sky-popups (oracle/identity) is missing: no negative control'; rc=1; fi
    # positive control: a dock window of another class IS a row. The second dock is a renamed copy of the panel (KWin takes the class
    # bench-dock from the executable); the panel refuses a second copy on a bus where org.sky.Panel is owned, so the copy gets a bus of
    # its own (dbus-run-session, a private dbus-daemon of the copy alone) on the SAME bench Wayland display. The KWin scripts report on the
    # bench bus as before. The wrapper writes the copy's own pid (exec) so the copy itself is stopped, then dbus-run-session ends its bus.
    cp "$PANEL_BENCH_DIR/bin/sky-panel" "$PANEL_BENCH_DIR/bin/bench-dock"
    dbus-run-session -- bash -c 'echo $$ >"$1"; WAYLAND_DEBUG=0 exec "$2"' bench-dock "$PANEL_BENCH_DIR/bench-dock.pid" "$PANEL_BENCH_DIR/bin/bench-dock" \
        >"$PANEL_BENCH_DIR/bench-dock.log" 2>&1 &
    local session_pid=$!
    wait_until 10 test -s "$PANEL_BENCH_DIR/bench-dock.pid"
    dock_pid=$(cat "$PANEL_BENCH_DIR/bench-dock.pid" 2>/dev/null || echo "$session_pid")
    sleep 3
    kill -0 "$dock_pid" 2>/dev/null && echo "BENCH_DOCK_PID=$dock_pid (own bus)" || { echo "BENCH_DOCK_EXITED: $(tail -3 "$PANEL_BENCH_DIR/bench-dock.log")"; }
    n=$(sink_n); load_script "$repo/$POPUPS_REL" sky-popups-id-ctl
    wait_until 10 test -n "$(sink_last popup "$n")"
    rows=$(sink_last popup "$n"); echo "POPUPS_NEW with a second dock class: $rows"
    if grep -q '"bench-dock"' <<<"$rows" && ! grep -q '"sky-panel"' <<<"$rows"; then echo 'OK   control: a dock of another class is reported, the panel is not'; else echo 'FAIL: positive control'; rc=1; fi
    unload_script sky-popups-id-ctl
    kill "$dock_pid" 2>/dev/null; wait "$session_pid" 2>/dev/null; sleep 1

    # ---- wallpaper state ----
    layout=$(docks id-d2); echo "DOCKS_AGAIN: $layout"
    n=$(sink_n); load_script "$star" sky-wallpaper-id-new
    wait_until 10 test -n "$(sink_last wallpaper "$n")"
    fresh=$(sink_last wallpaper "$n"); echo "WALLPAPER_NEW: $fresh"
    wallpaper_verdict "$fresh" "$layout" new || rc=1
    unload_script sky-wallpaper-id-new
    if [[ -s $PANEL_BENCH_DIR/old-wallpaper-state.js ]]; then
        n=$(sink_n); load_script "$PANEL_BENCH_DIR/old-wallpaper-state.js" sky-wallpaper-id-old
        wait_until 10 test -n "$(sink_last wallpaper "$n")"
        fresh=$(sink_last wallpaper "$n"); echo "WALLPAPER_OLD (control): $fresh"
        wallpaper_verdict "$fresh" "$layout" old || rc=1
        unload_script sky-wallpaper-id-old
    else echo 'FAIL: the frozen pre-5.1 wallpaper-state script (oracle/identity) is missing: no negative control'; rc=1; fi
    kill "$sink_pid" 2>/dev/null
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
