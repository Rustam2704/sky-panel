# ping-menu (P196 item 1: the ping menu is the panel's own window): a real click on the ping item opens the own menu (four lines and
# the speed-test button, 138 px high, 156 with a last speed test), a second click on the item closes it. The button is NEVER pressed here: it would run the speed
# test (35 MB over the network). The screenshot goes to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-ping-menu-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n kind px py out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-ping-menu-out}
    mkdir -p "$out"
    read -r kind px py <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^ping ' | head -1)"
    if [[ $kind == ping && $px =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   ping item at $px,$py"; else echo 'FAIL no ping area found'; return 1; fi

    echo 'STEP 1: a click on the ping item opens the own menu'
    n=$(log_n); finput move "$px" "$py"; finput left "$px" "$py"; sleep 1.5
    expect_ev "$n" 'event=action .*do=own-menu' 1 'step 1: the click is an own-menu action' || rc=1
    expect_ev "$n" 'event=own-menu state=placed .* size=[0-9]+x(138|156)' 1 'step 1: the menu window is placed, 138 high (156 with a last speed test)' || rc=1
    expect_ev "$n" 'do=menu' 0 'step 1: no call to the Python menu daemon' || rc=1
    shotm ping-menu-open

    echo 'STEP 2: a second click on the item closes it'
    n=$(log_n); finput left "$px" "$py"; sleep 1
    expect_ev "$n" 'event=own-menu state=placed' 0 'step 2: no new menu window' || rc=1
    shotm ping-menu-closed
    local name
    for name in ping-menu-open ping-menu-closed; do
        if cp "$PANEL_BENCH_DIR/$name.png" "$out/$name.png"; then echo "OK   screenshot copied: $name.png"; else echo "FAIL screenshot copy: $name.png"; rc=1; fi
    done
    return "$rc"
}
