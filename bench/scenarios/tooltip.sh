# parity: TIP-001
# parity: TIP-002
# parity: TIP-003
# parity: IND-028
# tooltip (plan 2.5a, S1 section 3): hover the items of the REAL sky-panel inside the bench KWin (pointer through org_kde_kwin_fake_input) and
# check the tooltip window (src/wayland/tooltip.rs) against the original's wire (oracle/probes/tooltip, 0.9):
#   * the item's `<tool>` text only: no tooltip over telegram, the workspace strip, a blank point (D-5: the blank kickoff slot has none);
#   * the window = xdg_toplevel + org_kde_plasma_surface.set_role(5) + set_position(x, 47) + blur + shadow 10/10/10/10, one wl_surface
#     reused (lib/tipcheck.py reads the wire), hide = toplevel.destroy + xdg_surface.destroy + attach(nil);
#   * the wall clock is fixed (SKY_FIXED_TIME = Wednesday 04 November 2026 17:22 EET) so the clock's text and size are the oracle's:
#     "Wednesday 04 November 2026" 243x45 (TIP-002);
#   * x = libplasma's TransientPlacementHelper (centred under the item, kept on the output), y = 47, the clock at the right edge sits
#     at width_of_output - 243 (the oracle: 2637 = 2880 - 243);
#   * first show 0.67 s +-0.1 s after the pointer arrives (wire: wl_pointer.enter -> first attach of the tooltip surface), a second item
#     within the hide delay re-shows within 10 ms.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; export SKY_FIXED_TIME=1793805726.0; }
scenario_pre_panel() {   # the keyboard service the layout badge asks (as in `scene`)
    python3 "$here/lib/fake-keyboard.py" >>"$PANEL_BENCH_DIR/keyboard.log" 2>&1 &
    keyboard_pid=$!
    local i; for ((i=0; i<50; ++i)); do bus_has org.kde.keyboard && return 0; sleep .2; done
    echo 'FAIL: the keyboard stand-in did not take its name'; return 1
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 out=Virtual-0 k x y n
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    local aim; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$out") || { echo 'FAIL: no hit-table line'; return 1; }
    echo "AREAS: $(tr '\n' ';' <<<"$aim")"
    mark start
    # one item at a time: the fake device exists only while `finput` runs (the bench KWin removes the seat's pointer capability with it, and a
    # device that went is a hover leave), so the pointer is HELD on the item for 2.3 s; then the device goes and the tooltip must hide
    while read -r k x y; do
        mark "hover $k"
        finput hold "$x" "$y" 2300
        mark "hover $k +2.2s"
        sleep 1
        mark "leave $k"
    done <<<"$aim"
    # the blank kickoff slot / blank bar (D-5: no stock "Application Launcher" tooltip): held for 2.3 s, nothing may be shown
    local blank bx by
    blank=$(python3 "$here/lib/hitaim.py" blank "$PANEL_LOG" "$out") || { echo 'FAIL: no blank aim'; return 1; }
    read -r bx by <<<"$blank"
    mark "hover blank"
    finput hold "$bx" "$by" 2300
    mark "hover blank +2.2s"
    sleep 1
    # a second item while the first tooltip is still up: hold the pointer on the first, move it to the second with a second device
    local k2 x2 y2 hold_pid
    read -r k x y <<<"$(grep -E '^(cpu|memory|gpu|ping) ' <<<"$aim" | sed -n 1p)"
    read -r k2 x2 y2 <<<"$(grep -E '^(cpu|memory|gpu|ping) ' <<<"$aim" | sed -n 2p)"
    mark "pair first $k"
    finput hold "$x" "$y" 3500 & local hold_pid=$!
    sleep 1.5
    mark "pair second $k2"
    finput move "$x2" "$y2"
    sleep 1
    mark "pair end"
    wait "$hold_pid" || :
    sleep 1
    # a picture of the clock's tooltip while it is up (looked at by the reporter; no pixel check: the frame is the Sky theme's, D-6)
    read -r k x y <<<"$(grep -E '^clock ' <<<"$aim")"
    finput hold "$x" "$y" 3200 & hold_pid=$!
    sleep 2
    shotm tooltip-clock
    wait "$hold_pid" || :
    mark end
    grep -a 'event=tooltip' "$PANEL_LOG" | sed 's/^/LOG /'
    python3 "$here/lib/tipcheck.py" tooltip "$PANEL_LOG" "$PANEL_WIRE" "$PANEL_BENCH_DIR/marks.txt" "$out" || rc=1
    kill "${keyboard_pid:-0}" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
