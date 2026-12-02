# parity: CTX-001
# parity: CTX-002
# parity: CTX-005
# parity: IND-029
# parity: INP-028
# rclick (plan 2.5b, S1 section 4): right click on the items of the REAL sky-panel in the bench KWin and check the menu window
# (src/wayland/popup.rs) against the original's wire on the LOCKED panel (oracle/probes/rclick, 0.9 (e)):
#   * an own indicator (clock, gpu, cpu, apple...): xdg_popup with xdg_popup.grab(seat, serial) parented through
#     zwlr_layer_surface_v1.get_popup; positioner set_anchor_rect(x, 23|24, 1, 1), anchor 7, gravity 8, size 192x37 (one entry
#     "Configure Sky Panel..."), constraint adjustment 3; KWin places it at (x + 1, 47); the client shifts the anchor left to keep it on
#     the output (the clock: width_of_output - 192; oracle 2688 = 2880 - 192);
#   * telegram (its own right-click action): no menu; a blank point of the bar: the same menu (owner 02.12: a right press on any
#     empty place gives "Configure");
#   * a right press on another item while the menu is open: the open menu goes before the new one is made (one menu at a time,
#     owner 02.12: two menus could be open at once);
#   * a click elsewhere dismisses (popup_done -> xdg_popup.destroy, xdg_surface.destroy);
#   * a click on the entry runs the action: here the stub `event=settings-open` (the settings window is step 4.2).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; export SKY_FIXED_TIME=1793805726.0; }
scenario_pre_panel() {
    python3 "$here/lib/fake-keyboard.py" >>"$PANEL_BENCH_DIR/keyboard.log" 2>&1 &
    keyboard_pid=$!
    local i; for ((i=0; i<50; ++i)); do bus_has org.kde.keyboard && return 0; sleep .2; done
    echo 'FAIL: the keyboard stand-in did not take its name'; return 1
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 out=Virtual-0 k x y n blank bx by
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    local aim; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$out") || { echo 'FAIL: no hit-table line'; return 1; }
    echo "AREAS: $(tr '\n' ';' <<<"$aim")"
    blank=$(python3 "$here/lib/hitaim.py" blank "$PANEL_LOG" "$out") || { echo 'FAIL: no blank aim'; return 1; }
    read -r bx by <<<"$blank"
    mark start
    for k in clock gpu apple telegram; do
        read -r _ x y <<<"$(grep -E "^$k " <<<"$aim")" || :
        [[ -n ${x:-} ]] || { echo "FAIL: no area for $k"; rc=1; continue; }
        finput move 1500 700; sleep 1
        mark "rclick $k"
        finput right "$x" "$y"
        sleep 1.5
        mark "rclick $k +1.5s"
        shotm "rclick-$k"
        finput left 1500 700   # dismiss by clicking the empty desktop
        sleep 1.2
        mark "dismissed $k"
    done
    # blank point of the bar: the same menu
    finput move 1500 700; sleep 1
    mark "rclick blank"
    finput right "$bx" "$by"; sleep 1.5
    mark "rclick blank +1.5s"
    shotm "rclick-blank"
    finput left 1500 700; sleep 1.2
    mark "dismissed blank"
    # one menu at a time: the clock's menu is open, a right press on the gpu ends it and opens the gpu's
    local cx cy gx gy
    read -r _ cx cy <<<"$(grep -E '^clock ' <<<"$aim")"
    read -r _ gx gy <<<"$(grep -E '^gpu ' <<<"$aim")"
    finput move 1500 700; sleep 1
    finput right "$cx" "$cy"; sleep 1.5
    mark "chain"
    finput right "$gx" "$gy"; sleep 1.5
    mark "chain end"
    shotm "rclick-chain"
    finput left 1500 700; sleep 1.2
    # the action of the entry: open the clock's menu again and click the entry (the menu is placed at the logged x, y)
    read -r _ x y <<<"$(grep -E '^clock ' <<<"$aim")"
    n=$(log_n)
    finput move 1500 700; sleep 1
    finput right "$x" "$y"; sleep 1.5
    local px py; read -r px py <<<"$(ev_since "$n" | sed -n 's/.*event=menu state=placed x=\(-\?[0-9]*\) y=\(-\?[0-9]*\).*/\1 \2/p' | tail -1)"
    if [[ -n ${px:-} ]]; then
        finput left "$((px + 60))" "$((py + 20))"; sleep 1
        expect_ev "$n" 'event=settings-open source=context-menu entry=configure' 1 'the entry runs the action (stub: event=settings-open)' || rc=1
        expect_ev "$n" 'event=menu state=closed reason=entry' 1 'the menu closes after the entry' || rc=1
    else
        echo 'FAIL: the menu was not placed (no event=menu state=placed)'; rc=1
    fi
    finput move 1500 700; sleep 1
    mark end
    grep -a 'event=menu\|event=settings-open' "$PANEL_LOG" | sed 's/^/LOG /'
    python3 "$here/lib/tipcheck.py" rclick "$PANEL_LOG" "$PANEL_WIRE" "$PANEL_BENCH_DIR/marks.txt" "$out" || rc=1
    kill "${keyboard_pid:-0}" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
