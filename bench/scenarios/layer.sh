# layer: R5 wire rows (push scenario, 2 outputs, Virtual-1 scale 1.4) against the Rust panel's WAYLAND_DEBUG trace + idle commit rate.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4
run_scenario() {
    need_panel || return $?
    sleep 5
    local s e
    s=$(date +%s.%N); sleep "${PANEL_RUST_IDLE_SECS:-15}"; e=$(date +%s.%N)
    echo "$s idle-start" >>"$PANEL_BENCH_DIR/marks.txt"; echo "$e idle-end" >>"$PANEL_BENCH_DIR/marks.txt"
    $WLCHECK idle "$PANEL_BENCH_DIR/panel.wl.log" "$s" "$e"
    $WLCHECK layers "$PANEL_BENCH_DIR/panel.wl.log" >"$PANEL_BENCH_DIR/layers.jsonl"
    panel_state_check 2
}
