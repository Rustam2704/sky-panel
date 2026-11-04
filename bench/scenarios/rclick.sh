# rclick (S1 section 4): right click on panel items; list the surfaces that appear (stock context menu today).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4
run_scenario() {
    need_panel || return $?
    sleep 5
    mark start
    local name x
    for name in V0-clock V0-kickoff V0-spacer V0-dock V0-gpu V0-systray-wifi V1-clock; do
        x=$(geom "$name")
        finput move 1500 700; sleep 1
        mark "rclick $name"
        finput right "$x" 23
        sleep 2.5
        mark "rclick $name +2.5s"
        shotm "rclick-$name"
        finput left 1500 700   # dismiss by clicking the empty desktop
        sleep 1.5
        mark "dismissed $name"
    done
    mark end
    $WLCHECK episodes "$PANEL_BENCH_DIR/panel.wl.log" "$PANEL_BENCH_DIR/marks.txt" >"$PANEL_BENCH_DIR/episodes.txt"
    echo "EPISODES=$PANEL_BENCH_DIR/episodes.txt (compare with S1-raw rclick; no pass/fail until the Rust context-menu rows exist)"
    panel_alive
}
