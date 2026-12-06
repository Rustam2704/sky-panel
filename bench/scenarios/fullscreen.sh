# parity: WIN-010
# parity: LIF-006
# parity: STR-007
# parity: STR-008
# parity: STR-009
# parity: G1-111
# parity: G1-134
# fullscreen (plan step 1.7, S1 section 5): a fullscreen client stacks ABOVE the panel (KWin layer 5 > dock layer 3), the exclusive zone
# stays 47 on every output, and the fire pauses ONLY on the output that carries the fullscreen window.
# The producer is the ORIGINAL chain: the real sky-genmond (wallpaper half) + the real sky-wallpaper-state.js in the bench KWin publish
# /org/sky/Genmon/state; the panel consumes it. 2 outputs, one fullscreen window moved between them. Oracle expectation: IND:73-75,
# `fireVisible = !locked && !screen_off && !fullscreen_outputs.includes(Screen.name)` (S1 section 5: only the dock's own output pauses).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n out la wa
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    start_genmond || return 1
    start_saver || return 1
    wait_until 20 grep -q '"outputs"' <(genmon_state) || { echo "FAIL: no per-output state from genmond: $(genmon_state)"; return 1; }
    sleep 2
    expect_ev 0 'event=genmon-owner present=true' 1 'the panel sees genmond' || rc=1
    expect_ev 0 'event=fire-dir .*sheets=true' 1 'fire index read at start (real sheets of this machine)' || rc=1
    start_window rust-bench-fs
    move_window fs-move rust-bench-fs Virtual-1 >/dev/null; sleep 2
    # windowed: nothing pauses
    shotm fs-windowed
    n=$(log_n)
    echo "WINDOWED: $(window_info fs-w rust-bench-fs)  docks: $(dock_layers fs-dw)  work areas: $(work_areas fs-wa)"
    echo "STATE: $(genmon_state)"
    [[ $(last_verdict 0 Virtual-0) == true && $(last_verdict 0 Virtual-1) == true ]] || { echo 'FAIL: fire must run on both outputs while nothing is fullscreen'; rc=1; }
    # fullscreen on Virtual-1
    mark 'fullscreen on Virtual-1'
    set_fullscreen fs-on rust-bench-fs true >/dev/null
    wait_until 10 test "$(last_verdict "$n" Virtual-1)" = false || true
    sleep 1
    out=$(window_info fs-fs rust-bench-fs); la=$(dock_layers fs-dl); wa=$(work_areas fs-wa2)
    echo "FULLSCREEN: $out  docks: $la  work areas: $wa"
    echo "STATE: $(genmon_state)"
    shotm fs-fullscreen
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=false reason=fullscreen' 1 'fire paused on the fullscreen output' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-0' 0 'no verdict change on the other output' || rc=1
    # step 1.4: a hidden panel is silent (no fire step, no clock second); the visible one keeps animating
    mark 'fs window start'; sleep 4; mark 'fs window end'
    oc=$(python3 "$here/lib/idlecheck.py" "$PANEL_LOG" "$PANEL_WIRE" "$(mark_time 'fs window start')" "$(mark_time 'fs window end')" --count-full | sed -n 's/^OUTPUT_COMMITS //p')
    echo "FULLSCREEN_WINDOW commits per output: $oc"
    [[ $oc == *"Virtual-1=0"* && $oc != *"Virtual-0=0"* ]] || { echo "FAIL: the covered panel must not commit and the other one must keep animating: $oc"; rc=1; }
    [[ $out == *"output=Virtual-1 fullScreen=true layer=5" ]] || { echo "FAIL: fullscreen window not on Virtual-1 at layer 5: $out"; rc=1; }
    [[ $la == "sky-panel@Virtual-0:3 sky-panel@Virtual-1:3" ]] || { echo "FAIL: panels must stay at layer 3 under it: $la"; rc=1; }
    [[ $wa == 'Virtual-0=47+853 Virtual-1=47+595.85'* ]] || { echo "FAIL: exclusive zone must stay 47 on both outputs: $wa"; rc=1; }
    # another window of the same output becomes active: KWin drops the fullscreen one under the panels (layer 2 < 3), the panel is on
    # screen again and must run; active again, the fullscreen window covers the panel and it pauses (05.12.2026: the panel of such an
    # output stood still, its clock minutes behind the other screen's)
    local fs_pid=$win_pid top_pid
    n=$(log_n); mark 'another window active above the fullscreen one'
    start_window rust-bench-top; top_pid=$win_pid; win_pid=$fs_pid
    move_window top-move rust-bench-top Virtual-1 >/dev/null
    activate_window top-act rust-bench-top >/dev/null
    wait_until 10 test "$(last_verdict "$n" Virtual-1)" = true || true
    out=$(window_info fs-under rust-bench-fs)
    echo "UNDER: $out  docks: $(dock_layers fs-du)  STATE: $(genmon_state)"
    [[ $out == *"output=Virtual-1 fullScreen=true layer=2" ]] || { echo "FAIL: the inactive fullscreen window must be at layer 2, under the panels: $out"; rc=1; }
    [[ $(last_verdict "$n" Virtual-1) == true ]] || { echo 'FAIL: the panel above an inactive fullscreen window must run'; rc=1; }
    mark 'under window start'; sleep 4; mark 'under window end'
    oc=$(python3 "$here/lib/idlecheck.py" "$PANEL_LOG" "$PANEL_WIRE" "$(mark_time 'under window start')" "$(mark_time 'under window end')" --count-full | sed -n 's/^OUTPUT_COMMITS //p')
    echo "UNDER_WINDOW commits per output: $oc"
    [[ $oc != *"Virtual-1=0"* && $oc != *"Virtual-0=0"* ]] || { echo "FAIL: both panels are on screen and must keep drawing: $oc"; rc=1; }
    shotm fs-under
    n=$(log_n); mark 'the fullscreen window active again'
    activate_window fs-act rust-bench-fs >/dev/null
    wait_until 10 test "$(last_verdict "$n" Virtual-1)" = false || true
    [[ $(last_verdict "$n" Virtual-1) == false ]] || { echo "FAIL: the active fullscreen window covers the panel again, it must pause: $(window_info fs-again rust-bench-fs)"; rc=1; }
    kill "$top_pid" 2>/dev/null || :
    sleep 1
    # the window moves to the other output while fullscreen
    n=$(log_n); mark 'fullscreen moves to Virtual-0'
    move_window fs-move2 rust-bench-fs Virtual-0 >/dev/null
    wait_until 10 test "$(last_verdict "$n" Virtual-0)" = false || true
    sleep 1
    echo "MOVED: $(window_info fs-m2 rust-bench-fs)  STATE: $(genmon_state)"
    [[ $(last_verdict "$n" Virtual-0) == false && $(last_verdict "$n" Virtual-1) == true ]] || { echo 'FAIL: the pause must follow the window to Virtual-0'; rc=1; }
    # leaves fullscreen
    n=$(log_n); mark 'fullscreen off'
    set_fullscreen fs-off rust-bench-fs false >/dev/null
    wait_until 10 test "$(last_verdict "$n" Virtual-0)" = true || true
    sleep 1
    expect_ev "$n" 'event=fire-visible output=Virtual-0 visible=true reason=-' 1 'fire resumes when the window leaves fullscreen' || rc=1
    [[ $(last_verdict "$n" Virtual-1) == none ]] || { echo 'FAIL: Virtual-1 was already running'; rc=1; }
    # a panel that starts while a window is fullscreen takes the state from genmond (Get), no signal needed
    set_fullscreen fs-on2 rust-bench-fs true >/dev/null; sleep 2
    mark 'panel restart under fullscreen'
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    sleep 2
    PANEL_LOG="$PANEL_BENCH_DIR/panel-run2.log"; PANEL_WIRE="$PANEL_BENCH_DIR/panel-run2.wl.log"; export PANEL_LOG PANEL_WIRE
    echo "RUN2 verdicts: V0=$(last_verdict 0 Virtual-0) V1=$(last_verdict 0 Virtual-1)  (window on $(window_info fs-r rust-bench-fs))"
    out=$(window_info fs-r2 rust-bench-fs)
    case $out in
        *output=Virtual-0*) [[ $(last_verdict 0 Virtual-0) == false && $(last_verdict 0 Virtual-1) == true ]] || { echo 'FAIL: run 2 start state wrong'; rc=1; } ;;
        *output=Virtual-1*) [[ $(last_verdict 0 Virtual-1) == false && $(last_verdict 0 Virtual-0) == true ]] || { echo 'FAIL: run 2 start state wrong'; rc=1; } ;;
        *) echo "FAIL: window lost: $out"; rc=1 ;;
    esac
    kill "$win_pid" "$genmond_pid" "$saver_pid" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
