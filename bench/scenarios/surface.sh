# surface (plan step 1.1): the panel's surface values and extras on 2 outputs at scale 1.0 and 1.4, compared with the R5 rows:
# layer 2 "dock", anchor 13, size 0x47, zone 47, edge 1, margin 0, keyboard 0, first request final (no churn), fractional-scale
# object, viewport destination == logical size, buffer == ceil(logical*scale/120) computed by the checker from the trace (never a
# constant), blur region = surface, shadow bottom 10, slide (1,-1), after every pointer enter the glove cursor (wl_pointer.set_cursor with that enter's serial, a surface with a committed buffer).
# The scale is set on one output by run.sh (PANEL_BENCH_SCALE=1.4 -> kscreen-doctor); the other output stays at 1.0.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4
run_scenario() {
    need_panel || return $?
    sleep "${PANEL_RUST_SURFACE_SETTLE:-4}"
    # pointer enters the panel of each output (fake_input; seat capabilities appear at runtime, the panel must cope)
    finput move 300 20; sleep 1
    finput move 300 400; sleep 1
    finput move 1800 20; sleep 1
    local rc=0
    python3 "$here/lib/surfacecheck.py" "$PANEL_WIRE" --outputs 2 --expect-scales 120,168 --expect-cursor | tee "$PANEL_BENCH_DIR/surfacecheck.out" || rc=$?
    return "$rc"
}
