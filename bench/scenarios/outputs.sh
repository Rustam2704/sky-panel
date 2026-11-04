# outputs: R5 section 3 on the Rust panel: disable the second output, enable it again (kscreen-doctor on the bench bus);
# live panel layer surfaces must go 2 -> 1 -> 2 and every live one must again match the R5 rows.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4
run_scenario() {
    need_panel || return $?
    local second names rc=0
    sleep 4
    names=$(kscreen-doctor -j | python3 -c 'import json,sys; print(" ".join(x["name"] for x in json.load(sys.stdin)["outputs"] if x.get("enabled")))')
    set -- $names
    [[ $# -ge 2 ]] || { echo 'SKIP: fewer than two enabled virtual outputs'; return 77; }
    second=$2
    echo "OUTPUTS_ENABLED=$names"
    mark 'state before'; panel_state_check 2 || rc=1
    mark "disable $second"; kscreen-doctor "output.$second.disable" >"$PANEL_BENCH_DIR/disable.log" 2>&1 || { echo "OUTPUT_DISABLE_FAILED: $(cat "$PANEL_BENCH_DIR/disable.log")"; return 77; }
    sleep 3
    mark 'state disabled'; panel_state_check 1 || rc=1
    mark "enable $second"; kscreen-doctor "output.$second.enable" >"$PANEL_BENCH_DIR/enable.log" 2>&1 || { echo "OUTPUT_ENABLE_FAILED: $(cat "$PANEL_BENCH_DIR/enable.log")"; return 77; }
    sleep 4
    mark 'state re-enabled'; panel_state_check 2 || rc=1
    mark end
    $WLCHECK episodes "$PANEL_BENCH_DIR/panel.wl.log" "$PANEL_BENCH_DIR/marks.txt" >"$PANEL_BENCH_DIR/episodes.txt" && echo "EPISODES=$PANEL_BENCH_DIR/episodes.txt"
    panel_alive || rc=1
    return "$rc"
}
