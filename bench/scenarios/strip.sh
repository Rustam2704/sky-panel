# parity: STR-005
# parity: STR-006
# parity: STR-008
# parity: STR-010
# strip (plan step 3.5, with 3.1's model): the workspace strip on TWO outputs against the bench KWin and the real memory helper
# (org.sky.WindowMemory on the private bus, the sky-windows script):
#   * cells: `min(6, desktops)` cells with a mouse area each (`cell-<n>`) on both panels: 1 desktop -> 1 cell, after two `createDesktop` -> 3;
#   * `event=strip-facts count= occupied= urgent= current=` follows KWin (a window sent to desktop 3 occupies the third digit);
#   * a click on digit n of THIS panel's output = `QueueSwitch(<real output name>, n)` (P50: the original sent one name for every panel) and the
#     helper switches that output's desktop: the Json `current` of the output follows, the fire moves;
#   * `digits.<output>.json` of both panels: one row per cell, global logical px; the helper's `Digits` method (the drop target list of the
#     window drag) returns the rows of BOTH outputs, the cells of the second output sit at its own origin;
#   * the helper's Drag(true/false) (the drag overlay on the digits) is answered without error.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
# cells_of <output>: the cell-* areas of the last hit-table of that output: `cell-1 x y` per line (global logical px: panel-local + the output's x)
cells_of() { python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$1" | grep '^cell-' | awk -v ox="${2:-0}" '{ printf "%s %s %s\n", $1, $2 + ox, $3 }'; }
out_x() { kscreen-doctor -j | python3 -c 'import json,sys; print(next(int(o["pos"]["x"]) for o in json.load(sys.stdin)["outputs"] if o["name"]==sys.argv[1]))' "$1"; }
helper() { qdbus6 org.sky.WindowMemory /Memory org.sky.WindowMemory."$1" "${@:2}" 2>&1; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n pause="${PANEL_RUST_INPUT_PAUSE:-0.8}" x1 c
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    x1=$(out_x Virtual-1); echo "VIRTUAL1_X=$x1"
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    # --- the cells follow the desktop count --------------------------------------------------------------------------------------------
    for o in Virtual-0 Virtual-1; do
        c=$(cells_of "$o" 0 | wc -l); [[ $c == 1 ]] && echo "OK   $o: 1 desktop -> 1 cell" || { echo "FAIL: $o: $c cells with 1 desktop"; rc=1; }
    done
    expect_ev 0 'event=strip-facts count=1 occupied=0 urgent=0 current=1' 1 'strip facts at start: one desktop, current 1' || rc=1
    n=$(log_n)
    kwin_print d-add 'workspace.createDesktop(workspace.desktops.length, "Desktop 2"); workspace.createDesktop(workspace.desktops.length, "Desktop 3");
print("@TAG@ " + workspace.desktops.length)' >/dev/null
    wait_ev "$n" 'event=strip-facts count=3 ' 1 6 || true
    sleep 1
    expect_ev "$n" 'event=strip-facts count=3 occupied=000 urgent=000 current=1' 1 'two desktops created: three cells, none occupied' || rc=1
    for o in Virtual-0 Virtual-1; do
        c=$(cells_of "$o" 0 | wc -l); [[ $c == 3 ]] && echo "OK   $o: 3 desktops -> 3 cells (hit table)" || { echo "FAIL: $o: $c cells with 3 desktops"; rc=1; }
    done
    # --- digits files = rows of the cells, global px, both outputs ----------------------------------------------------------------------
    local files; files=$(find "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR" -name 'digits.*.json' 2>/dev/null | sort)
    echo "DIGIT_FILES: $(tr '\n' ' ' <<<"$files")"
    local d0 d1
    d0=$(cat "$(grep 'digits.Virtual-0.json' <<<"$files")" 2>/dev/null); d1=$(cat "$(grep 'digits.Virtual-1.json' <<<"$files")" 2>/dev/null)
    echo "DIGITS_V0: $d0"; echo "DIGITS_V1: $d1"
    python3 - "$d0" "$d1" "$(cells_of Virtual-0 0 | tr '\n' ';')" "$(cells_of Virtual-1 "$x1" | tr '\n' ';')" <<'PY' && echo 'OK   digits files: 3 rows per output, the rows start at the cells of the hit table (global px)' || { echo 'FAIL: digits files do not match the cells'; rc=1; }
import json, sys
for blob, cells in ((sys.argv[1], sys.argv[3]), (sys.argv[2], sys.argv[4])):
    rows = json.loads(blob)
    centres = [c.split() for c in cells.strip(";").split(";")]
    assert len(rows) == 3 == len(centres), (rows, centres)
    for r, c in zip(rows, centres):
        cx = float(c[1])
        assert r["x"] <= cx <= r["x"] + r["w"] + 1, (r, c)
PY
    # the helper's Digits: the rows of BOTH outputs
    local hd; hd=$(helper Digits); echo "HELPER_DIGITS: $hd"
    python3 -c 'import json,sys; rows=json.loads(sys.argv[1]); xs=sorted(r["x"] for r in rows); assert len(rows)==6, rows; assert any(x>=int(sys.argv[2]) for x in xs) and any(x<int(sys.argv[2]) for x in xs)' "$hd" "$x1" && echo "OK   helper Digits: 6 rows, both outputs" || { echo 'FAIL: helper Digits'; rc=1; }
    helper Drag true >/dev/null && sleep 0.5 && helper Drag false >/dev/null && echo 'OK   helper Drag(true/false) answered' || { echo 'FAIL: helper Drag'; rc=1; }
    # --- a click on a digit queues the switch of THIS output --------------------------------------------------------------------------------
    local k x y
    read -r k x y <<<"$(cells_of Virtual-0 0 | sed -n 2p)"
    n=$(log_n); finput left "$x" "$y"; sleep "$pause"
    expect_ev "$n" 'event=queue-switch output=Virtual-0 desktop=2' 1 'Virtual-0 digit 2: QueueSwitch(Virtual-0, 2)' || rc=1
    wait_ev "$n" 'event=strip-facts count=3 .* current=2' 1 6 || true
    local cur; cur=$(kwin_print d-cur 'print("@TAG@ " + workspace.desktops.indexOf(workspace.currentDesktop) + " " + workspace.desktops.length)')
    echo "KWIN_CURRENT_DESKTOP_INDEX: $cur"
    read -r k x y <<<"$(cells_of Virtual-1 "$x1" | sed -n 3p)"
    n=$(log_n); finput left "$x" "$y"; sleep "$pause"
    expect_ev "$n" 'event=queue-switch output=Virtual-1 desktop=3' 1 'Virtual-1 digit 3: QueueSwitch(Virtual-1, 3) (this panel'"'"'s own output name)' || rc=1
    expect_ev "$n" 'event=workspace-switch-failed' 0 'no failed switch' || rc=1
    # --- occupied: a window on desktop 3 ----------------------------------------------------------------------------------------------------
    kwin_do() { kwin_print "$1" 'var ws = workspace.windowList(); var r = "none"; for (var i = 0; i < ws.length; i++) { var w = ws[i]; if (w.caption == "'"$2"'") { '"$3"'; r = "done" } } print("@TAG@ " + r)'; }
    n=$(log_n)
    start_window rust-bench-strip      # opens on the current desktop (3, after the click on Virtual-1's digit 3)
    expect_ev "$n" 'event=strip-facts count=3 occupied=001 urgent=000 current=3' 1 'a window on the current desktop 3 occupies the third digit' || rc=1
    n=$(log_n)
    kwin_do s-mv rust-bench-strip 'w.desktops = [workspace.desktops[0]]' >/dev/null; sleep 1
    expect_ev "$n" 'event=strip-facts count=3 occupied=100 ' 1 'moved to desktop 1: the first digit is occupied, the third is not' || rc=1
    n=$(log_n)
    kwin_do s-del rust-bench-strip 'w.closeWindow()' >/dev/null; sleep 1.5
    expect_ev "$n" 'event=strip-facts count=3 occupied=000 ' 1 'the window closed: no digit occupied' || rc=1
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
