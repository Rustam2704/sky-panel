# Plan 0.5: geometry of the ORIGINAL panel with the owner's real panel.json + launchers.json (read-only copies), 2 outputs
# 2880x1800: Virtual-1 scale 1.4 (logical 2057x1286; kscreen prints 2058), Virtual-0 scale 1.0. Per slot: slot rect, picture rects,
# mouse-area rects, applet-side Screen.name (P50: not copied). Output dir: PANEL_BENCH_OUT (default oracle/geom-owner).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$repo/work/2026-11-04-panel-rust/oracle/geom-owner} i
    mkdir -p "$out"
    # wait for both panel trees (the hook prints S1TREE_END after PANEL_BENCH_TREE_DELAY_MS)
    for ((i=0; i<60; ++i)); do
        [[ $(grep -c S1TREE_END "$PANEL_BENCH_DIR/plasmashell.log" 2>/dev/null || :) -ge 2 ]] && break
        sleep 1
    done
    sleep 3
    mark 'trees ready'
    kscreen-doctor -j >"$out/kscreen.json" 2>&1
    kscreen-doctor -o 2>&1 | sed 's/\x1b\[[0-9;]*m//g' | tee "$out/outputs.txt"
    evaluate 'var o=[]; panels().forEach(p=>{o.push({id:p.id,screen:p.screen,h:p.height,loc:p.location,floating:p.floating,hiding:p.hiding,widgets:p.widgets().map(w=>{w.currentConfigGroup=["General"]; return {type:w.type,id:w.id,kind:String(w.readConfig("kind","")),extraItems:String(w.readConfig("extraItems",""))}})})}); print(JSON.stringify(o))' | tee "$out/panels.json"
    python3 "$here/lib/geomtable.py" "$PANEL_BENCH_DIR/plasmashell.log" "$out/panels.json" "$out" | tee "$PANEL_BENCH_DIR/geom-tables.out"
    timeout 25 spectacle -b -n -f -o "$out/full-capture.png" >>"$PANEL_BENCH_DIR/shot.log" 2>&1 || echo 'SHOT_FAILED full'
    [[ -s $out/full-capture.png ]] && python3 - "$out/full-capture.png" "$out" <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]); print("FULL_CAPTURE_SIZE=%dx%d" % im.size)
im.crop((0, 0, im.width, 140)).save(sys.argv[2] + "/panel-top-strip.png")
PY
    cp "$PANEL_BENCH_DIR/panel-effective.err" "$out/" 2>/dev/null || :
    grep -E "S1TREE_BEGIN|BENCH_GEOMETRY" "$PANEL_BENCH_DIR/plasmashell.log" >"$out/raw-hook-lines.txt" || :
    [[ $(grep -c S1TREE_END "$PANEL_BENCH_DIR/plasmashell.log") -ge 2 ]] || { echo 'GEOM_TREES_MISSING'; return 1; }
}
