# parity: G1-049
# parity: G1-123
# parity: G1-124
# parity: G1-125
# parity: G1-126
# parity: G1-127
# parity: G1-128
# parity: G1-146
# parity: G1-147
# screen-off (plan step 1.7, M2): the event source of the screen-off state is KWin's org_kde_kwin_dpms (mode pushed at creation and on
# every change); no 1 s probe of /sys/class/drm/*/dpms. Real KWin of the bench, real DPMS requests (`kscreen-doctor --dpms`, and a wake by
# input through KWin's DPMS input filter), no fake of the panel's input.
# Checks: (1) start state per output from the protocol; (2) off: `screen-off` + the fire verdict pauses per output, ZERO commits and ZERO
# context switches of the panel while the screens are off (no timer, no poll); (3) wake by `--dpms on` AND by input: `screen-on`, the fire
# verdict returns, the panel redraws (screen_on re-runs the items: one commit per panel); (4) the panel STARTS while the screens are off
# (kill -9 during off): paused at once, from the protocol's start state, no stale value, and a wake is still noticed.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n c1 c2 s1 s2
    sleep 3
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    echo "DPMS_SHOW: $(kscreen-doctor --dpms show 2>&1 | tr '\n' ' ')"
    # (1) start state
    expect_ev 0 'event=dpms-supported' 2 'one dpms object per output' || rc=1
    expect_ev 0 'event=fire-visible .*visible=true reason=-' 2 'start verdict: fire runs on both outputs' || rc=1
    expect_ev 0 'event=screen-(on|off)' 0 'a lit start is not news' || rc=1
    # (2) screens off
    n=$(log_n); mark 'dpms off'
    kscreen-doctor --dpms off >"$PANEL_BENCH_DIR/dpms-off.log" 2>&1 || { echo "DPMS_OFF_FAILED: $(cat "$PANEL_BENCH_DIR/dpms-off.log")"; return 1; }
    sleep 3; mark 'off settled'
    expect_ev "$n" 'event=screen-off output=Virtual-0' 1 'Virtual-0 reported off' || rc=1
    expect_ev "$n" 'event=screen-off output=Virtual-1' 1 'Virtual-1 reported off' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-0 visible=false reason=screen-off' 1 'fire paused on Virtual-0' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=false reason=screen-off' 1 'fire paused on Virtual-1' || rc=1
    s1=$(ctxt_switches "$panel_pid"); thread_switches "$panel_pid" >"$PANEL_BENCH_DIR/threads-before.txt"
    sleep 8; s2=$(ctxt_switches "$panel_pid"); thread_switches "$panel_pid" >"$PANEL_BENCH_DIR/threads-after.txt"; mark 'off end'
    c1=$(commits_between 'off settled' 'off end')
    echo "OFF_WINDOW commits=$c1 ctxt_switches_delta=$((s2 - s1)) threads=$(threads "$panel_pid")"
    paste "$PANEL_BENCH_DIR/threads-before.txt" "$PANEL_BENCH_DIR/threads-after.txt" | awk '{ printf "THREAD %s tid=%s before=%s after=%s\n", $1, $2, $3, $6 }'
    [[ $c1 == 0 ]] || { echo 'FAIL: the panel committed while the screens were off'; rc=1; }
    # Stage 2 (M-int-2): the net loop (1 s timer, ICMP probe threads, link thread) keeps running with the screens off, see idle.sh: 25/s budget
    [[ $((s2 - s1)) -le 200 ]] || { echo "FAIL: the panel woke up while the screens were off: $((s2 - s1)) switches in 8 s (budget 200: the net loop + 2 s timers)"; rc=1; }
    # (3a) wake by request
    n=$(log_n); mark 'dpms on'
    kscreen-doctor --dpms on >"$PANEL_BENCH_DIR/dpms-on.log" 2>&1 || { echo "DPMS_ON_FAILED: $(cat "$PANEL_BENCH_DIR/dpms-on.log")"; return 1; }
    sleep 3; mark 'on settled'
    expect_ev "$n" 'event=screen-on output=Virtual-0' 1 'Virtual-0 woke (request)' || rc=1
    expect_ev "$n" 'event=screen-on output=Virtual-1' 1 'Virtual-1 woke (request)' || rc=1
    expect_ev "$n" 'event=fire-visible .*visible=true reason=-' 2 'fire resumes on both outputs (request)' || rc=1
    # since step 1.4 the panels also animate (fire 60 ms, clock 1 s): the wake is the commit with the whole buffer as damage
    c2=$(python3 "$here/lib/idlecheck.py" "$PANEL_LOG" "$PANEL_WIRE" "$(mark_time 'dpms on')" "$(mark_time 'on settled')" --count-full | sed -n 's/^FULL_COMMITS=\([0-9]*\).*/\1/p')
    echo "WAKE_COMMITS=$c2 whole-buffer redraws (one per panel = 2; ticks after the wake are cell commits)"
    [[ $c2 == 2 ]] || { echo 'FAIL: wake must redraw each panel once'; rc=1; }
    # (3b) wake by input: off again, then a pointer event reaches KWin's DPMS input filter
    n=$(log_n); mark 'dpms off 2'
    kscreen-doctor --dpms off >"$PANEL_BENCH_DIR/dpms-off2.log" 2>&1 || return 1
    sleep 3
    expect_ev "$n" 'event=screen-off' 2 'both off again' || rc=1
    n=$(log_n); mark 'input wake'
    finput move 700 400; sleep 2; finput move 710 410; sleep 3
    expect_ev "$n" 'event=screen-on' 2 'woke by input' || rc=1
    expect_ev "$n" 'event=fire-visible .*visible=true reason=-' 2 'fire resumes on both outputs (input)' || rc=1
    # (4) the panel starts while the screens are off
    kscreen-doctor --dpms off >"$PANEL_BENCH_DIR/dpms-off3.log" 2>&1 || return 1
    sleep 3
    mark 'kill -9 during off'
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    sleep 3
    PANEL_LOG="$PANEL_BENCH_DIR/panel-run2.log"; PANEL_WIRE="$PANEL_BENCH_DIR/panel-run2.wl.log"; export PANEL_LOG PANEL_WIRE
    expect_ev 0 'event=dpms-supported' 2 'run 2: dpms objects' || rc=1
    expect_ev 0 'event=screen-off' 2 'run 2: starts dark, from the protocol' || rc=1
    expect_ev 0 'event=fire-visible .*visible=false reason=screen-off' 2 'run 2: paused from the first verdict' || rc=1
    expect_ev 0 'event=screen-on' 0 'run 2: a dark start is not a wake' || rc=1
    n=$(log_n); mark 'wake run 2'
    kscreen-doctor --dpms on >"$PANEL_BENCH_DIR/dpms-on3.log" 2>&1 || return 1
    sleep 3
    expect_ev "$n" 'event=screen-on' 2 'run 2: wake noticed' || rc=1
    expect_ev "$n" 'event=fire-visible .*visible=true reason=-' 2 'run 2: fire resumes' || rc=1
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
