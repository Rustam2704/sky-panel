# Plan 0.9 (a)(b): dock hover window list of the ORIGINAL panel (owner launchers). A kitty window is opened; every dock slot of the
# scale-1.0 panel is hovered; the list is a PlasmaCore.Dialog of type Tooltip (expect: toplevel + org_kde_plasma_surface.set_role(5), not an
# xdg_popup); hide path after leaving (attach(nil)/destroy/unmap?). Timings: showDelay 45 ms, dropMs 25 ms (DockInteractions.qml:27-28).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$repo/work/2026-11-04-panel-rust/oracle/probes/dock} i pos x y kitty_pid
    mkdir -p "$out"
    orig_geom_ready
    mark 'start kitty'
    kitty --class kitty >"$PANEL_BENCH_DIR/kitty.log" 2>&1 &
    kitty_pid=$!
    sleep 6
    kill -0 "$kitty_pid" 2>/dev/null || { echo 'KITTY_NOT_RUNNING'; tail -n 5 "$PANEL_BENCH_DIR/kitty.log"; return 1; }
    shotm dock-with-kitty
    for i in 0 1 2 3 4 5 6; do
        pos=$(orig_pos v0 dock-slot "$i") || { echo "NO_DOCK_SLOT $i"; continue; }
        read -r x y <<<"$pos"
        finput move 1500 700; sleep 1.2
        mark "hover dock-slot $i at $x,$y"
        finput move "$x" "$y"
        sleep 2.5
        mark "hover dock-slot $i +2.5s"
        shotm "dock-list-slot$i"
        mark "leave dock-slot $i"
        finput move 1500 700
        sleep 2
    done
    # a click on the kitty slot (activate/minimize toggle) and a middle click (new instance) are NOT probed here
    mark end
    kill "$kitty_pid" 2>/dev/null || :
    python3 "$here/lib/probewire.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" >"$out/probewire.txt"
    orig_out "$out"
    for f in "$PANEL_BENCH_DIR"/dock-*.png; do [[ -f $f ]] && cp "$f" "$out/"; done
    echo "PROBE_OUT=$out"
    python3 "$here/lib/probesummary.py" "$out/probewire.txt" '^(hover|leave) dock-slot' | tee "$out/summary.txt"
}
