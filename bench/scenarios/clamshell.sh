# parity: OUT-001
# parity: OUT-006
# clamshell (plan step 1.2, OUT-006, test_sky_panel_js.py:164-176): the internal output goes away, only the external one is left.
# Expected: its panel stays, as a copy, with the R5 rows; the roster says clamshell=true; no panel claims the main role (the original
# leaves panel-screen.json stale, here the start reset removes it and nobody republishes it: recorded in 50-done-1-2.md).
# Then the 03.11 case: only the external output is there when the panel STARTS (copy waking alone): the new process must come up with
# one copy panel and no failure; then the internal output returns and its panel is main.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    local rc=0 names
    sleep 3
    names=$(enabled_names)
    [[ $names == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    check_outputs start false || rc=1
    output_cmd disable Virtual-0 || return 1; check_outputs internal-off true || rc=1
    # cold start while only the copy output exists
    mark 'stop panel (SIGTERM)'
    kill -TERM "$panel_pid"; wait "$panel_pid" 2>/dev/null; echo "PANEL_EXIT_CODE=$?"
    start_panel "$PANEL_BENCH_DIR/panel-clamshell.wl.log" || return 1
    check_outputs cold-start-clamshell true || rc=1
    output_cmd enable Virtual-0 || return 1; check_outputs internal-back false || rc=1
    mark end
    grep 'event=\(start\|panel-add\|panel-remove\|outputs\)' "$PANEL_LOG" | sed 's/^/LOG /' | head -40
    panel_alive || rc=1
    return "$rc"
}
