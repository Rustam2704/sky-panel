# probe-shot (REGISTER P138): does Spectacle's region capture survive while a window of the panel is open under the pointer?
# The owner: "screenshot hotkeys sometimes do nothing while the pointer is over the panel". A probe, not a pass/fail test: it
# starts `spectacle -r` (what the Print shortcut starts) with the pointer (A) away from the panel, (B) on a dock slot with its
# hover list open, (C) on an indicator with its tooltip open, and reports whether Spectacle is still there after 3 s, with
# the panel's and Spectacle's own lines of that moment.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; export SKY_FIXED_TIME=1793805726.0; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    start_window rust-bench-a
    sleep 1
    local aim dock wifi n
    aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0)
    # the dock draws its rows right to left (row 0 = the rightmost slot): the window started above is the LEFTMOST slot, the
    # rightmost one is a launcher without windows, which has no list
    dock=$(grep '^dock-' <<<"$aim" | head -1); wifi=$(grep '^wifi ' <<<"$aim")
    echo "AIM dock: $dock | wifi: $wifi"
    probe() {   # probe <label> <x> <y> <wait-for-event-regex or ''>
        local label=$1 x=$2 y=$3 want=$4 pid alive
        # `hold` keeps the fake pointer device alive: a plain `move` removes it at once and the panel sees the pointer leave
        n=$(log_n); "$BENCH_FAKE" hold "$x" "$y" 9000 >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 & local holder=$!; sleep 2.5
        [[ -z $want ]] || { wait_ev "$n" "$want" 1 4 && echo "    $label: the panel's window is open" || echo "    $label: NOTE the panel's window did not open ($want)"; }
        QT_LOGGING_RULES='org.kde.spectacle*=true;kwin*=false' spectacle -r >"$PANEL_BENCH_DIR/spectacle-$label.log" 2>&1 &
        pid=$!
        sleep 3
        if kill -0 "$pid" 2>/dev/null; then alive=ALIVE; else wait "$pid"; alive="GONE rc=$?"; fi
        shotm "shot-$label"
        echo "PROBE $label: spectacle after 3 s = $alive"
        echo "    panel events:"; ev_since "$n" | grep -aE 'dock-win|tooltip|popup|hover' | tail -8 | sed 's/^/      /'
        echo "    spectacle said:"; tail -6 "$PANEL_BENCH_DIR/spectacle-$label.log" | cut -c1-220 | sed 's/^/      /'
        kill "$pid" 2>/dev/null; wait "$holder" 2>/dev/null; sleep 1
    }
    probe away 900 900 ''
    read -r _ x y <<<"$dock"; probe docklist "$x" "$y" 'event=dock-win window=List'
    read -r _ x y <<<"$wifi"; probe tooltip "$x" "$y" 'event=tooltip state=show'
    probe away2 900 900 ''
    # (D) a second start while one Spectacle is already there: how long does the SECOND process live, and what happens to the first
    local first second t0 lived
    spectacle -r >"$PANEL_BENCH_DIR/spectacle-first.log" 2>&1 & first=$!
    sleep 2.5
    t0=$(date +%s.%N); spectacle -r >"$PANEL_BENCH_DIR/spectacle-second.log" 2>&1 & second=$!
    for _ in $(seq 1 40); do kill -0 "$second" 2>/dev/null || break; sleep 0.1; done
    lived=$(python3 -c "import time,sys; print(f'{time.time()-float(sys.argv[1]):.2f}')" "$t0")
    if kill -0 "$second" 2>/dev/null; then echo "PROBE second: the second process is ALIVE after 4 s"; else wait "$second"; echo "PROBE second: the second process left after $lived s rc=$?"; fi
    kill -0 "$first" 2>/dev/null && echo "    the first process: ALIVE" || echo "    the first process: GONE"
    shotm shot-second
    kill "$first" "$second" 2>/dev/null
    return 0
}
