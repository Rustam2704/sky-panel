# parity: IND-008
# parity: IND-009
# parity: IND-010
# parity: IND-011
# parity: INP-003
# parity: INP-029
# parity: LAY-010
# parity: LAY-011
# parity: G2-001
# parity: G2-004
# parity: G2-005
# parity: G2-009
# parity: G2-023
# parity: G2-024
# parity: G2-028
# parity: G2-029
# parity: G2-031
# parity: G2-033
# parity: G2-034
# parity: G2-035
# popup (plan step 2.4b, mechanism M10): the Rust panel serves org.sky.PopupState; the open-popup underline, in the order the ORIGINAL showed it:
#   own menu opens / closes / switches (sky-menud's file `sky-menu-open`), a press flips the underline before anything is published (optimistic)
#   and the published state agrees, a NATIVE applet popup (the real kickoff of a private plasmashell, reported by the REAL sky-popups KWin script
#   as class org.kde.plasmashell, windowType "18") closes the open own menu through org.sky.Menu.Close.
# Producers: the repo's sky-popups script (loaded into the bench KWin), lib/fake-menud.py (sky-menud's bus face; the real daemon needs GTK),
# the plasmashell of the bench (desktop containment only; panels removed). Clicks come from fake_input; since step 2.4a the click makes the
# org.sky.Menu call itself (the press section); the other sections call the stand-in directly, as the shortcut or another client would.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0 SCENARIO_NEEDS_PLASMASHELL=1
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n wx ax pause="${PANEL_RUST_INPUT_PAUSE:-0.5}"
    sleep "${PANEL_RUST_COST_SETTLE:-2}"
    wx=$(centre_of wifi); ax=$(centre_of audio)
    [[ -n $wx && -n $ax ]] || { echo "FAIL: no hit-table areas for wifi/audio"; return 1; }
    echo "AIM wifi=$wx audio=$ax"
    # --- start: the service is up, nothing is open, no menu service yet -------------------------------------------------------------
    expect_ev 0 'event=popup-state-name name=org.sky.PopupState reply=PrimaryOwner' 1 'the panel owns org.sky.PopupState' || rc=1
    expect_ev 0 'event=underline ' 0 'no underline at start' || rc=1
    bus_has org.sky.PopupState || { echo 'FAIL: org.sky.PopupState is not on the bus'; rc=1; }
    local json; json=$(qdbus6 org.sky.PopupState /org/sky/Genmon/popup org.freedesktop.DBus.Properties.Get org.sky.Genmon.Item Json 2>&1)
    [[ $json == '{"centre": null, "y": null}' ]] && echo "OK   Get Json at start: $json" || { echo "FAIL Get Json at start: $json"; rc=1; }
    # --- the real KWin script reports: its first Set arrives, no applet popup is open -------------------------------------------------
    n=$(log_n); load_popups
    wait_ev "$n" 'event=popup-set native=none' 1 10 || { echo 'FAIL: the sky-popups script did not reach org.sky.PopupState.Set'; rc=1; }
    expect_ev "$n" 'event=popup-state ' 0 'rows without an applet popup change nothing published' || rc=1
    # --- own menu: open, close, switch -------------------------------------------------------------------------------------------------
    start_menud || return 1
    n=$(log_n); mark 'wifi menu opens'
    menu_call ToggleAt wifi "$wx" 47; sleep "$pause"
    expect_ev "$n" "$(state_ere "$wx" '47(\.0)?')" 1 'the file is published: centre = the anchor, y = 47' || rc=1
    expect_ev "$n" 'event=underline item=wifi on=true' 1 'wifi underlined' || rc=1
    [[ $(qdbus6 org.sky.PopupState /org/sky/Genmon/popup org.freedesktop.DBus.Properties.Get org.sky.Genmon.Item Json 2>&1) == *"centre\": $wx"* ]] && echo 'OK   Get Json follows' || { echo 'FAIL Get Json does not follow'; rc=1; }
    n=$(log_n); mark 'wifi menu closes'
    menu_call ToggleAt wifi "$wx" 47; sleep "$pause"
    expect_ev "$n" "$NULL_STATE" 1 'closed: the null state' || rc=1
    expect_ev "$n" 'event=underline item=wifi on=false' 1 'underline off' || rc=1
    n=$(log_n); mark 'wifi then audio (switch)'
    menu_call ToggleAt wifi "$wx" 47; sleep "$pause"; menu_call ToggleAt audio "$ax" 47; sleep "$pause"
    expect_ev "$n" 'event=underline item=wifi on=true' 1 'wifi on' || rc=1
    expect_ev "$n" 'event=underline item=wifi on=false' 1 'switch: wifi off' || rc=1
    expect_ev "$n" 'event=underline item=audio on=true' 1 'switch: audio on' || rc=1
    menu_call Close; sleep "$pause"
    expect_ev "$n" 'event=underline item=audio on=false' 1 'Close(): audio off' || rc=1
    # --- optimistic press: the underline flips with the press, the published state agrees and moves nothing ---------------------------
    local aim wy; local px=$wx; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk '$1 == "weather"'); read -r _ wx wy <<<"$aim"   # the press is tried on an item whose menu is the service's (the wifi menu is the panel's own: scenario wifi-menu)
    n=$(log_n); mark 'press weather (the click calls ToggleAt itself: step 2.4a)'
    finput left "$wx" "$wy"; sleep "$pause"
    expect_ev "$n" 'event=press item=weather button=left source=pointer underline=on' 1 'press: underline on at the press' || rc=1
    expect_ev "$n" 'event=action item=weather button=left do=menu menu=weather' 1 'the click calls org.sky.Menu.ToggleAt itself' || rc=1
    expect_ev "$n" 'event=popup-state ' 1 'published after the open' || rc=1
    # the optimistic value comes first, the published one agrees and moves nothing: the press is logged before the state, one underline change
    tail -n +"$(( n + 1 ))" "$PANEL_LOG" | awk '/event=press item=weather/ && !p { p = NR } /event=popup-state / && !s { s = NR } END { exit !(p && s && p < s) }' \
        && echo 'OK   the press (optimistic underline) is logged before the published state' || { echo 'FAIL: the published state came before the press'; rc=1; }
    expect_ev "$n" 'event=underline ' 1 'the published state agrees with the optimistic one: no flicker' || rc=1
    n=$(log_n); mark 'press weather again (close)'
    finput left "$wx" "$wy"; sleep "$pause"
    expect_ev "$n" 'event=press item=weather button=left source=pointer underline=off' 1 'second press: underline off at once' || rc=1
    expect_ev "$n" "$NULL_STATE" 1 'published null after the close' || rc=1
    expect_ev "$n" 'event=underline item=weather on=false' 1 'one underline-off in all' || rc=1
    wx=$px
    # --- a native applet popup (real kickoff) closes the open own menu --------------------------------------------------------------------
    mark 'kickoff into the desktop containment'
    evaluate 'var ds=desktops(); for (var i=0;i<ds.length;i++){ ds[i].addWidget("org.kde.plasma.kickoff") } print("ok")' >/dev/null; sleep 4
    n=$(log_n); mark 'wifi menu open, then kickoff opens'
    menu_call ToggleAt wifi "$wx" 47; sleep "$pause"
    expect_ev "$n" 'event=underline item=wifi on=true' 1 'wifi menu open' || rc=1
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" >/dev/null 2>&1
    wait_ev "$n" 'event=popup-set native="?[0-9]' 1 8 || { echo 'FAIL: the applet popup (class org.kde.plasmashell, windowType 18) never reached the panel'; rc=1; }
    sleep 1
    ev_since "$n" | grep -aE 'event=popup-set native="?[0-9]' | tail -1 | sed 's/^/NATIVE_ROW: /'
    expect_ev "$n" 'event=popup-close-own-menu' 1 'a native popup opened with an own menu open: org.sky.Menu.Close' || rc=1
    grep -a 'Close was_open=True' "$PANEL_BENCH_DIR/menud.log" >/dev/null && echo 'OK   the menu service got Close and closed its menu' || { echo 'FAIL: the menu service did not get Close'; rc=1; }
    [[ -e $RUNFILE ]] && { echo "FAIL: $RUNFILE still exists"; rc=1; } || echo 'OK   sky-menu-open is gone'
    expect_ev "$n" 'event=underline item=wifi on=false' 1 'wifi underline off with its menu' || rc=1
    n=$(log_n); mark 'kickoff closes'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" >/dev/null 2>&1
    wait_ev "$n" 'event=popup-set native=none' 1 8 || { echo 'FAIL: the closed popup was not reported'; rc=1; }
    expect_ev "$n" 'event=popup-close-own-menu' 0 'closing a native popup does not call Close' || rc=1
    kill "$menud_pid" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
