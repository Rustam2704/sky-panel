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
# popup (plan step 2.4b, mechanism M10; since 19.11 without the Python menu daemon): the Rust panel serves org.sky.PopupState; the open-popup
#   underline: the panel's OWN menu windows (a real click on an item) open / close / switch it, a press flips the underline before anything is
#   published (optimistic) and the published state agrees, a NATIVE applet popup (the real kickoff of a private plasmashell, reported by the
#   REAL sky-popups KWin script as class org.kde.plasmashell, windowType "18") appearing while an own menu is open makes the panel close its
#   own menu itself, and the underline follows the native popup.
# Producers: the repo's sky-popups script (loaded into the bench KWin), the plasmashell of the bench (desktop containment only; panels
# removed), the panel's own menus. Clicks come from fake_input, only on panel items: inside an open menu nothing is ever clicked (SAFETY).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0 SCENARIO_NEEDS_PLASMASHELL=1
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n cx cy wx wy pause="${PANEL_RUST_INPUT_PAUSE:-0.8}"
    sleep "${PANEL_RUST_COST_SETTLE:-2}"
    read -r cx cy <<<"$(aim_of clock)"; read -r wx wy <<<"$(aim_of weather)"
    [[ -n $cx && -n $wx ]] || { echo "FAIL: no hit-table areas for clock/weather"; return 1; }
    echo "AIM clock=$cx,$cy weather=$wx,$wy"
    # near <json-or-line> <x> <label>: the published centre is within 4 px of the item's aim point (the published value is the item's
    # anchor, the aim point the centre of its mouse area: 1961.0 vs 1959.0 for the clock in the first run)
    near() { python3 -c 'import re, sys; m = re.search(r"centre[^:]*: ([0-9.]+)", sys.argv[1]); sys.exit(0 if m and abs(float(m.group(1)) - float(sys.argv[2])) <= 4 else 1)' "$1" "$2" \
        && echo "OK   $3" || { echo "FAIL: $3: $1 vs centre $2"; return 1; }; }
    click() { finput move "$1" "$2"; finput left "$1" "$2"; sleep "$pause"; }
    # --- start: the service is up, nothing is open ---------------------------------------------------------------------------------
    expect_ev 0 'event=popup-state-name name=org.sky.PopupState reply=PrimaryOwner' 1 'the panel owns org.sky.PopupState' || rc=1
    expect_ev 0 'event=underline ' 0 'no underline at start' || rc=1
    bus_has org.sky.PopupState || { echo 'FAIL: org.sky.PopupState is not on the bus'; rc=1; }
    local json; json=$(qdbus6 org.sky.PopupState /org/sky/Genmon/popup org.freedesktop.DBus.Properties.Get org.sky.Genmon.Item Json 2>&1)
    [[ $json == '{"centre": null, "y": null}' ]] && echo "OK   Get Json at start: $json" || { echo "FAIL Get Json at start: $json"; rc=1; }
    # --- the real KWin script reports: its first Set arrives, no applet popup is open -------------------------------------------------
    n=$(log_n); load_popups
    wait_ev "$n" 'event=popup-set native=none' 1 10 || { echo 'FAIL: the sky-popups script did not reach org.sky.PopupState.Set'; rc=1; }
    expect_ev "$n" 'event=popup-state ' 0 'rows without an applet popup change nothing published' || rc=1
    # --- own menu: open, close, switch (real clicks on the items) ---------------------------------------------------------------------
    n=$(log_n); mark 'clock menu opens'
    click "$cx" "$cy"
    expect_ev "$n" 'event=action item=clock button=left do=own-menu' 1 'the click opens the own clock menu' || rc=1
    expect_ev "$n" 'event=own-menu state=placed' 1 'the own menu window is placed' || rc=1
    expect_ev "$n" 'event=popup-state ' 1 'published once' || rc=1
    near "$(ev_since "$n" | grep -a 'event=popup-state ' | tail -1)" "$cx" 'published: centre = the clock item' || rc=1
    expect_ev "$n" 'event=popup-state json=.*, [^:]*: 47(\.0)?' 1 'published: y = 47 (the panel bottom)' || rc=1
    expect_ev "$n" 'event=underline item=clock on=true' 1 'clock underlined' || rc=1
    near "$(qdbus6 org.sky.PopupState /org/sky/Genmon/popup org.freedesktop.DBus.Properties.Get org.sky.Genmon.Item Json 2>&1)" "$cx" 'Get Json follows' || rc=1
    n=$(log_n); mark 'clock menu closes (second click on the item)'
    click "$cx" "$cy"
    expect_ev "$n" "$NULL_STATE" 1 'closed: the null state' || rc=1
    expect_ev "$n" 'event=underline item=clock on=false' 1 'underline off' || rc=1
    expect_ev "$n" 'event=own-menu state=placed' 0 'no new menu window' || rc=1
    n=$(log_n); mark 'clock then weather (switch)'
    click "$cx" "$cy"; click "$wx" "$wy"
    expect_ev "$n" 'event=underline item=clock on=true' 1 'clock on' || rc=1
    expect_ev "$n" 'event=underline item=clock on=false' 1 'switch: clock off' || rc=1
    # the switch without flicker (wave2 PANEL-A 1(e)): the press on weather lights its underline once and nothing takes it off while the
    # clock menu closes and the weather menu opens; the closing clock menu publishes at most one null, and it reaches the popup state before
    # the press's optimistic underline (so the null never lands on the weather underline). Observed 19.11 before the repair: weather on, off,
    # on, with the null after the press (DEL-C report) - this block fails on that panel by design.
    expect_ev "$n" 'event=underline item=weather on=true' 1 'switch: weather on once (at the press)' || rc=1
    expect_ev "$n" 'event=underline item=weather on=false' 0 'switch: weather never off during the switch' || rc=1
    local nulls; nulls=$(ev_count "$n" "$NULL_STATE")
    [[ $nulls -le 1 ]] && echo "OK   switch: at most one null published ($nulls)" || { echo "FAIL: switch: $nulls nulls published, want at most 1"; rc=1; }
    tail -n +"$(( n + 1 ))" "$PANEL_LOG" | awk -v null="$NULL_STATE" '$0 ~ null && !z { z = NR } /event=underline item=weather on=true/ && !u { u = NR } /event=press item=weather/ && !p { p = NR }
        END { exit !(u && p && (!z || (z < u && z < p))) }' \
        && echo 'OK   switch: the null (if any) comes before the press on weather and its underline' \
        || { echo 'FAIL: switch: the null comes after the press on weather or its underline'; ev_since "$n" | grep -aE "event=(press|underline)|$NULL_STATE" | sed 's/^/     /'; rc=1; }
    expect_ev "$n" 'event=action item=weather button=left do=own-menu' 1 'switch: the weather click is an own-menu action' || rc=1
    expect_ev "$n" 'event=own-menu state=placed' 2 'switch: two menu windows placed (clock, then weather)' || rc=1
    under_item "$n" "$wx" 'switch: the weather menu' || rc=1
    n=$(log_n); mark 'weather closes (second click)'
    click "$wx" "$wy"
    expect_ev "$n" 'event=underline item=weather on=false' 1 'weather off' || rc=1
    expect_ev "$n" "$NULL_STATE" 1 'published null' || rc=1
    # --- optimistic press: the underline flips with the press, the published state agrees and moves nothing ---------------------------
    n=$(log_n); mark 'press weather (optimistic underline)'
    finput left "$wx" "$wy"; sleep "$pause"
    expect_ev "$n" 'event=press item=weather button=left source=pointer underline=on' 1 'press: underline on at the press' || rc=1
    expect_ev "$n" 'event=action item=weather button=left do=own-menu' 1 'the click opens the own weather menu' || rc=1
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
    # --- a native applet popup (real kickoff) appearing while an own menu is open: the panel closes its own menu itself -----------------
    mark 'kickoff into the desktop containment'
    evaluate 'var ds=desktops(); for (var i=0;i<ds.length;i++){ ds[i].addWidget("org.kde.plasma.kickoff") } print("ok")' >/dev/null; sleep 4
    n=$(log_n); mark 'clock menu open, then kickoff opens'
    click "$cx" "$cy"
    expect_ev "$n" 'event=underline item=clock on=true' 1 'clock menu open' || rc=1
    local k=$(log_n)
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" >/dev/null 2>&1
    wait_ev "$k" 'event=popup-set native="?[0-9]' 1 8 || { echo 'FAIL: the applet popup (class org.kde.plasmashell, windowType 18) never reached the panel'; rc=1; }
    sleep 1
    ev_since "$k" | grep -aE 'event=popup-set native="?[0-9]' | tail -1 | sed 's/^/NATIVE_ROW: /'
    expect_ev "$k" 'event=underline item=clock on=false' 1 'the own menu closed with the native popup: clock underline off' || rc=1
    expect_ev "$k" 'event=popup-close-own-menu' 0 'no call to a menu service (the panel closes its own window)' || rc=1
    # observed 19.11: the own menu is gone (null published, clock off) BEFORE the script's Set reaches the panel (DEL-C report, to review)
    expect_ev "$k" "$NULL_STATE" 1 'the own menu closed: null published once, before the native row' || rc=1
    ev_since "$k" | grep -a 'event=popup-state ' | tail -1 | grep -aqv 'centre[^:]*: null' && echo 'OK   the published state follows the native popup' || { echo 'FAIL: the published state does not follow the native popup'; rc=1; }
    n=$(log_n); mark 'kickoff closes'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" >/dev/null 2>&1
    wait_ev "$n" 'event=popup-set native=none' 1 8 || { echo 'FAIL: the closed popup was not reported'; rc=1; }
    sleep 0.5
    expect_ev "$n" "$NULL_STATE" 1 'the native popup closed: the null state' || rc=1
    expect_ev "$n" 'event=own-menu state=placed' 0 'the own menu does not come back' || rc=1
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
