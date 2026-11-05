# parity: G2-017
# parity: G2-022
# parity: G2-024
# parity: G2-035
# parity: IND-008
# parity: IND-009
# menud-loss (plan step 2.4b / 40-plan section 5 item 5): org.sky.Menu goes away during an open popup. The ORIGINAL kept the underline until the
# next open-and-close (sky-menud cannot unlink its file when it dies; popupd reads the stale file). Here: the underline clears AT ONCE when the
# name leaves the bus (NameOwnerChanged), nothing hangs, a native popup meanwhile still works, the stale file is not believed when the service
# comes back, and a panel started into the loss state (stale file, no service) shows nothing. A panel started while a menu really is open shows it.
# Producers: lib/fake-menud.py (kill -9 = no goodbye, the file stays), the repo's sky-popups script.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n wx ax pause="${PANEL_RUST_INPUT_PAUSE:-0.5}"
    sleep "${PANEL_RUST_COST_SETTLE:-2}"
    wx=$(centre_of wifi); ax=$(centre_of audio)
    [[ -n $wx && -n $ax ]] || { echo "FAIL: no hit-table areas for wifi/audio"; return 1; }
    load_popups >/dev/null
    start_menud || return 1
    sleep 1
    # --- loss during an open popup --------------------------------------------------------------------------------------------------
    n=$(log_n); mark 'wifi menu open'
    menu_call ToggleAt wifi "$wx" 47; sleep "$pause"
    expect_ev "$n" 'event=underline item=wifi on=true' 1 'wifi underlined' || rc=1
    n=$(log_n); mark 'menud lost (kill -9)'
    kill -9 "$menud_pid"; wait "$menud_pid" 2>/dev/null; sleep "$pause"
    [[ -e $RUNFILE ]] && echo 'OK   the file is stale on disk (nobody could remove it)' || { echo 'FAIL: the scenario expected a stale file'; rc=1; }
    wait_ev "$n" 'event=underline item=wifi on=false' 1 5 || true
    expect_ev "$n" 'event=underline item=wifi on=false' 1 'the underline clears with the service, not at the next open-and-close' || rc=1
    expect_ev "$n" "$NULL_STATE" 1 'published: nothing is open' || rc=1
    panel_alive || { echo 'FAIL: the panel died'; return 1; }
    # --- a native popup (the script reports one) while the service is gone and a stale file lies there: Close goes nowhere, nothing hangs ----
    n=$(log_n); mark 'row of an applet popup while menud is gone'
    qdbus6 org.sky.PopupState /PopupState org.sky.PopupState.Set '[["org.kde.plasmashell","Wi-Fi","18",1000,47,200,300]]' >/dev/null 2>&1
    wait_ev "$n" 'event=popup-set native="?1100' 1 5 || { echo 'FAIL: Set not handled'; rc=1; }
    expect_ev "$n" 'event=popup-close-own-menu' 1 'the stale file counts as "an own menu is open": Close is attempted' || rc=1
    sleep 1; panel_alive || { echo 'FAIL: the panel hung or died on Close to a gone service'; return 1; }
    n=$(log_n)
    qdbus6 org.sky.PopupState /PopupState org.sky.PopupState.Set '[]' >/dev/null 2>&1
    wait_ev "$n" 'event=popup-set native=none' 1 5 || { echo 'FAIL: the panel stopped answering Set'; rc=1; }
    # --- the service returns: the stale file is not believed, a new open is ---------------------------------------------------------
    n=$(log_n); mark 'menud back'
    start_menud || return 1; sleep 1
    expect_ev "$n" 'event=underline ' 0 'the stale file does not light anything when the service returns' || rc=1
    n=$(log_n); mark 'wifi menu opens again'
    menu_call ToggleAt wifi "$wx" 47; sleep "$pause"
    expect_ev "$n" 'event=underline item=wifi on=true' 1 'a new open is believed' || rc=1
    # --- a panel started while a menu is open shows it (start state from the file) --------------------------------------------------
    mark 'panel restart with a menu open'
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    PANEL_LOG="$PANEL_BENCH_DIR/panel-run2.wl.log"; sleep 1
    wait_ev 0 'event=underline item=wifi on=true' 1 5 || true
    expect_ev 0 'event=underline item=wifi on=true' 1 'run 2: the open menu is shown from the start state' || rc=1
    # --- a panel started into the loss state: stale file, no service ---------------------------------------------------------------------
    mark 'panel restart into the loss state'
    kill -9 "$menud_pid"; wait "$menud_pid" 2>/dev/null
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null
    [[ -e $RUNFILE ]] || { echo 'FAIL: expected the stale file'; rc=1; }
    start_panel "$PANEL_BENCH_DIR/panel-run3.wl.log" || return 1
    PANEL_LOG="$PANEL_BENCH_DIR/panel-run3.wl.log"; sleep 1
    expect_ev 0 'event=underline ' 0 'run 3: a stale file with no service lights nothing (explicit start reset)' || rc=1
    expect_ev 0 'event=popup-state ' 0 'run 3: nothing published' || rc=1
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
