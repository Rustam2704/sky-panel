# tooltip-follow (setup-83 TIPS2): a shown tooltip of an event-driven item follows its item's data (`Surfaces::follow`, called from
# `App::feed`, the wall second and tray facts; no timer of its own). The ping item: its tooltip holds the internet / router medians and
# the interface rates of the real network, a new `Feed::Net` every second. Wifi: its link line (signal, dBm) of the same frame.
# Two pictures per item 4 s apart with the pointer held; the wire shows the tooltip surface's attaches while shown (one per changed
# text), none after the hide.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 out=Virtual-0 k n x y hold_pid
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    local aim; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$out") || { echo 'FAIL: no hit-table line'; return 1; }
    echo "AREAS: $(tr '\n' ';' <<<"$aim")"
    mark start
    for k in ping wifi; do
        read -r n x y <<<"$(grep -E "^$k " <<<"$aim" | sed -n 1p)"
        [[ -n ${x:-} ]] || { echo "FAIL: no $k area"; rc=1; continue; }
        mark "hover $k"
        finput hold "$x" "$y" 12000 & hold_pid=$!
        sleep 2
        shotm "tooltip-follow-$k-a"
        sleep 4
        shotm "tooltip-follow-$k-b"
        wait "$hold_pid" || :
        mark "leave $k"
        sleep 2
        mark "after hide $k"
    done
    mark end
    grep -a 'event=tooltip' "$PANEL_LOG" | sed 's/^/LOG /'
    echo "BENCH_DIR $PANEL_BENCH_DIR"
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
