# tooltip (S1 section 3): hover each panel item for 3 s; list the surfaces the panel (and the stock tooltip host) creates.
# Oracle: stock Plasma tooltip = surface with org_kde_plasma_surface.set_role(5), first one ~0.67 s after the pointer arrives.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4
run_scenario() {
    need_panel || return $?
    sleep 5
    mark start
    local spec name x
    for spec in V0-gpu V0-weather V0-clock V0-kickoff V0-apple V1-clock V1-gpu; do
        name=$spec; x=$(geom "$name")
        finput move 1500 700; sleep 1
        mark "hover $name"
        finput move "$x" 23
        sleep 3
        mark "hover $name +3s"
        shotm "tip-$name"
        sleep 1
    done
    finput move 1500 700; sleep 1
    mark end
    $WLCHECK episodes "$PANEL_BENCH_DIR/panel.wl.log" "$PANEL_BENCH_DIR/marks.txt" >"$PANEL_BENCH_DIR/episodes.txt"
    echo "EPISODES=$PANEL_BENCH_DIR/episodes.txt (compare with S1-raw/tooltip; no pass/fail until the Rust tooltip rows exist)"
    panel_alive
}
