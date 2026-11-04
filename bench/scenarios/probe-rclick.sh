# Plan 0.9 (e): right click on apple / telegram / workspace strip (and clock as a control) of the ORIGINAL panel, owner config, scale-1.0 output;
# the popup wire (xdg_popup grab parented to the layer surface? positioner values) and the menu picture; dismissal by left click elsewhere.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$repo/work/2026-11-04-panel-rust/oracle/probes/rclick} name pos x y
    mkdir -p "$out"
    orig_geom_ready
    sleep 3
    mark start
    for name in apple telegram workspace clock; do
        pos=$(orig_pos v0 "$name") || { echo "NO_SLOT $name"; continue; }
        read -r x y <<<"$pos"
        finput move 1500 700; sleep 1
        mark "rclick $name at $x,$y"
        finput right "$x" "$y"
        sleep 2.5
        mark "rclick $name +2.5s"
        shotm "rclick-$name"
        finput left 1500 700
        sleep 1.5
        mark "dismissed $name"
    done
    mark end
    python3 "$here/lib/probewire.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" >"$out/probewire.txt"
    orig_out "$out"
    for f in "$PANEL_BENCH_DIR"/rclick-*.png; do [[ -f $f ]] && cp "$f" "$out/"; done
    echo "PROBE_OUT=$out"
    python3 "$here/lib/probesummary.py" "$out/probewire.txt" '^(rclick|dismissed) [^+]*$' | tee "$out/summary.txt"
}
