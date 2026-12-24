# parity: INP-001
# parity: INP-002
# parity: INP-003
# parity: INP-004
# parity: INP-019
# parity: INP-023
# parity: LAY-011
# parity: LAY-012
# input (plan step 1.5): the pointer matrix of R1 section 3.2 and the touch tap on the REAL sky-panel inside the bench KWin, injected through
# org_kde_kwin_fake_input (lib/fake-input: pointer motion/buttons/wheel and touch, no host device). Aim: the panel logs its mouse areas
# (`event=hit-table`, logical px from the layout), lib/hitaim.py reads them. Each click is a log line
#   sky-panel: event=click item=<id> button=<left|middle|right> source=<pointer|touch|pen>
# and the matrix is asserted on those lines:
#   every Sky indicator: Left click, Right does not (event=unaccepted: goes to the stock context menu, step 2.5b);
#   telegram and the tray icon (sni): Left and Right click (the dock's rules, as in `clicks`); the workspace strip's digits (step 3.5): Left only;
#   Middle: nothing on any item - no press, no click, no unaccepted (the middle button was removed from the panel, eb8e88ca; `clicks`);
#   the spacer and any blank point: no area (no event at all);
#   a touch tap (down+up) = ONE Left click with source=touch; hover lights the item under the pointer (light opacity=1.00) and dims it when
#   the device goes (0.62); a press on a popup kind flips the underline (event=underline); the wheel over audio is `event=wheel`.
# Pen (zwp_tablet_tool_v2) is exercised separately by scenarios/pen.sh with a bench-only KWin plugin.
# The dock has NO launchers here (a private empty launchers.json, as in `clicks`, REGISTER P167): without the file the panel seeds its
# default list (data/launchers.rs DEFAULT_LAUNCHERS) and the matrix's clicks on a slot would start the REAL program with the owner's HOME.
# The dock's own clicks are scenario `dock`.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() { mkdir -p "$XDG_CONFIG_HOME/sky-desktop"; printf '[]\n' >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n k x y out=Virtual-0 pause="${PANEL_RUST_INPUT_PAUSE:-0.4}"
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    grep -a 'event=hit-table' "$PANEL_LOG" | sed 's/^/START /'
    # the strip's digits (`cell-<n>`, step 3.5) are mouse areas of their own: Left only, tested below; the matrix is the indicators'
    local aim; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$out" | grep -v '^cell-') || { echo "FAIL: no hit-table line"; return 1; }
    if grep -q '^dock-' <<<"$aim"; then echo 'FAIL: the dock has slots (the private empty launchers.json was not taken); a click would start a real program'; return 1; fi
    [[ $(wc -l <<<"$aim") -ge 8 ]] || { echo "FAIL: too few mouse areas: $aim"; return 1; }
    echo "AREAS: $(tr '\n' ';' <<<"$aim")"
    # --- the matrix ---------------------------------------------------------------------------------------------------------------
    while read -r k x y; do
        local right=0
        [[ $k == telegram || $k == sni ]] && right=1
        n=$(log_n); finput left "$x" "$y"; sleep "$pause"
        expect_ev "$n" "event=click item=$k button=left source=pointer( |\$)" 1 "$k: left click" || rc=1
        n=$(log_n); finput middle "$x" "$y"; sleep "$pause"
        expect_ev "$n" 'event=(press|click|unaccepted) ' 0 "$k: middle does nothing" || rc=1
        n=$(log_n); finput right "$x" "$y"; sleep "$pause"
        expect_ev "$n" "event=click item=$k button=right source=pointer( |\$)" "$right" "$k: right click ($right)" || rc=1
        [[ $right == 1 ]] || { expect_ev "$n" "event=unaccepted item=$k button=right source=pointer( |\$)" 1 "$k: right not accepted (stock menu)" || rc=1; }
        n=$(log_n); finput tap "$x" "$y" 120; sleep "$pause"
        expect_ev "$n" "event=click item=$k button=left source=touch( |\$)" 1 "$k: touch tap = left click" || rc=1
        expect_ev "$n" "event=click .*source=pointer" 0 "$k: a tap is not a pointer click" || rc=1
    done <<<"$aim"
    # --- a second finger while the first is held: the newest finger is the press, the held one ends without a click. A panel that
    # ignored every finger until the first one's release would be deaf to touch for good after one release KWin kept (owner 24.12) ---
    local held hx hy
    read -r held hx hy <<<"$(sed -n 1p <<<"$aim")"
    read -r k x y <<<"$(sed -n 2p <<<"$aim")"
    n=$(log_n); finput tap2 "$hx" "$hy" "$x" "$y" 120; sleep "$pause"
    expect_ev "$n" "event=click item=$k button=left source=touch( |\$)" 1 "$k tapped while a finger rests on $held: the tap is the click" || rc=1
    expect_ev "$n" "event=click item=$held " 0 "$held: the finger that was replaced clicks nothing" || rc=1
    expect_ev "$n" 'event=touch state=replaced held=0 by=1( |$)' 1 'the journal says a held finger was replaced' || rc=1
    n=$(log_n); finput tap "$hx" "$hy" 120; sleep "$pause"
    expect_ev "$n" "event=click item=$held button=left source=touch( |\$)" 1 "$held: the next tap after the two fingers is a click" || rc=1
    # --- no area: strip, blank ----------------------------------------------------------------------------------------------------
    local strip blank
    strip=$(python3 "$here/lib/hitaim.py" strip "$PANEL_LOG" "$out") && blank=$(python3 "$here/lib/hitaim.py" blank "$PANEL_LOG" "$out") || { echo 'FAIL: no strip/blank aim'; return 1; }
    echo "STRIP_CELL1=($strip) NO_AREA blank=($blank)"
    # --- the strip's digit 1 (step 3.5: `MouseArea { anchors.fill: parent }` per cell, IND:714): Left clicks, Middle and Right are not accepted ---
    read -r x y <<<"$strip"
    n=$(log_n); finput left "$x" "$y"; sleep "$pause"
    expect_ev "$n" 'event=click item=cell-1 button=left source=pointer( |$)' 1 'strip digit 1: left click' || rc=1
    n=$(log_n); finput middle "$x" "$y"; sleep "$pause"
    expect_ev "$n" 'event=click item=cell-1 ' 0 'strip digit 1: middle is not a click' || rc=1
    n=$(log_n); finput right "$x" "$y"; sleep "$pause"
    expect_ev "$n" 'event=click item=cell-1 ' 0 'strip digit 1: right is not a click' || rc=1
    n=$(log_n); finput tap "$x" "$y" 120; sleep "$pause"
    expect_ev "$n" 'event=click item=cell-1 button=left source=touch( |$)' 1 'strip digit 1: touch tap = left click' || rc=1
    for pt in "$blank"; do
        read -r x y <<<"$pt"
        # the bench KWin keeps its pointer where the last gesture left it, and a new fake device enters there: park the pointer on the
        # aim first, so the enter/exit of the item it was on before is not counted (it is not an event of this point)
        finput move "$x" "$y"; sleep "$pause"
        n=$(log_n)
        finput left "$x" "$y"; sleep "$pause"; finput middle "$x" "$y"; sleep "$pause"
        expect_ev "$n" 'event=(click|press|hover|light|unaccepted|underline)' 0 "no mouse area at ($pt): left and middle do nothing" || rc=1
        # a right press on no item gives the panel's own menu, as the containment's did (c880920); the tap after it, on the
        # panel, ends that menu and is no click
        n=$(log_n); finput right "$x" "$y"; sleep "$pause"
        expect_ev "$n" 'event=unaccepted item=panel button=right source=pointer' 1 "no mouse area at ($pt): right gives the panel's menu" || rc=1
        n=$(log_n); finput tap "$x" "$y" 120; sleep "$pause"
        expect_ev "$n" 'event=(click|press|hover|light|unaccepted|underline)' 0 "no mouse area at ($pt): a tap does nothing" || rc=1
    done
    # --- hover: lit while the device is over the item, dim when it goes ---------------------------------------------------------------
    read -r k x y <<<"$(head -1 <<<"$aim")"
    n=$(log_n); finput move "$x" "$y"; sleep "$pause"
    expect_ev "$n" "event=hover item=$k state=enter source=pointer( |\$)" 1 "$k: hover enter" || rc=1
    expect_ev "$n" "event=light item=$k opacity=1.00" 1 "$k: lit (opacity 1.00)" || rc=1
    expect_ev "$n" "event=hover item=$k state=exit source=pointer( |\$)" 1 "$k: hover exit when the device goes" || rc=1
    expect_ev "$n" "event=light item=$k opacity=0.62" 1 "$k: dim again (opacity 0.62)" || rc=1
    # telegram: enter / exit are the seam of `interactions.enter(slot)` / `exit(slot)` (INP-018; the 45 ms window list is step 2.2g / 3.x)
    if grep -q '^telegram ' <<<"$aim"; then
        local tx ty
        read -r tx ty <<<"$(grep '^telegram ' <<<"$aim" | cut -d' ' -f2-)"
        n=$(log_n); finput move "$tx" "$ty"; sleep "$pause"
        expect_ev "$n" 'event=hover item=telegram state=enter source=pointer( |$)' 1 'telegram: enter' || rc=1
        expect_ev "$n" 'event=hover item=telegram state=exit source=pointer( |$)' 1 'telegram: exit' || rc=1
    fi
    # only the item under the pointer lights: hold the pointer on A (one fake device), move it to B with a second one
    local k2 x2 y2 bx by
    read -r k2 x2 y2 <<<"$(sed -n 2p <<<"$aim")"
    # (park the pointer on a blank point first: the bench KWin keeps it where the last gesture left it and every new fake device enters there)
    read -r bx by <<<"$blank"; finput move "$bx" "$by"; sleep "$pause"
    n=$(log_n)
    finput hold "$x" "$y" 2500 & local hold_pid=$!
    sleep 1.2; finput move "$x2" "$y2"; sleep 0.5
    wait "$hold_pid" || :
    echo "HOVER_MOVE_LOG:"; ev_since "$n" | grep -aE 'event=(hover|light)' | sed 's/^/    /'
    expect_ev "$n" "event=light item=$k opacity=1.00" 1 "$k lit while the pointer is on it" || rc=1
    expect_ev "$n" "event=light item=$k2 opacity=1.00" 1 "$k2 lit when the pointer moves onto it" || rc=1
    # the rule itself: at no moment are two items lit (the light of the old item goes before or with the new one)
    local maxlit; maxlit=$(ev_since "$n" | grep -a 'event=light' | awk '{ split($3, a, "="); split($4, b, "="); if (b[2] == "1.00") lit[a[2]] = 1; else delete lit[a[2]]; c = 0; for (i in lit) c++; if (c > m) m = c } END { print m + 0 }')
    [[ $maxlit -le 1 ]] && echo "OK   at most one item lit at any moment (max $maxlit)" || { echo "FAIL: $maxlit items lit at once"; rc=1; }
    # --- popup underline: a press flips it, the next press on the same item closes it ----------------------------------------------------
    local popup=''
    for k in wifi audio date clock power battery weather ping; do grep -q "^$k " <<<"$aim" && { popup=$k; break; }; done
    if [[ -n $popup ]]; then
        read -r x y <<<"$(grep "^$popup " <<<"$aim" | cut -d' ' -f2-)"
        n=$(log_n); finput left "$x" "$y"; sleep "$pause"
        expect_ev "$n" "event=underline item=$popup on=true" 1 "$popup: underline on after the press" || rc=1
        expect_ev "$n" "event=press item=$popup button=left source=pointer underline=on" 1 "$popup: press logs the flipped state" || rc=1
        n=$(log_n); finput left "$x" "$y"; sleep "$pause"
        expect_ev "$n" "event=underline item=$popup on=false" 1 "$popup: second press closes it" || rc=1
    else echo 'NOTE: no popup kind in this panel'; fi
    # --- wheel over audio ---------------------------------------------------------------------------------------------------------------
    if grep -q '^audio ' <<<"$aim"; then
        read -r x y <<<"$(grep '^audio ' <<<"$aim" | cut -d' ' -f2-)"
        n=$(log_n); finput scroll "$x" "$y" -1; sleep "$pause"
        expect_ev "$n" 'event=wheel item=audio steps=[0-9.]+ direction=up' 1 'audio: wheel up = event=wheel direction=up' || rc=1
        n=$(log_n); finput scroll "$x" "$y" 1; sleep "$pause"
        expect_ev "$n" 'event=wheel item=audio steps=-[0-9.]+ direction=down' 1 'audio: wheel down' || rc=1
        read -r x y <<<"$(head -1 <<<"$aim" | cut -d' ' -f2-)"
        n=$(log_n); finput scroll "$x" "$y" -1; sleep "$pause"
        expect_ev "$n" 'event=wheel' 0 'the first item is not audio: the wheel is not accepted' || rc=1
    else echo 'NOTE: no audio item in this panel'; fi
    # wire facts: since step 2.5b the RIGHT press opens the context menu (an xdg_popup, rclick scenario): such a get_popup follows a right
    # button press (BTN_RIGHT 273, state 1) directly. The panel's own menus and the Wi-Fi window open on a LEFT click or a tap (owner: the
    # touchscreen; own_menu.rs / wifi_popup.rs get_popup), and each of those popups is logged by the panel: `event=own-menu state=placed`
    # (KWin's configure of the menu popup) and `event=wifi-menu state=open`; the dock hover list below too. So the popups that no right press
    # precedes must be EXACTLY those logged openings (more = a popup from an unexpected click; fewer = an opening that made no popup).
    # The cursor over the panel is the owner's own image (C-177, 3344ba47: cursor-diablo.png, hotspot 0,0 through wl_pointer.set_cursor;
    # the default shape only when that image is missing); the tablet seat was requested (the pen path is live; no tablet device in the bench)
    local wl="$PANEL_WIRE"
    local stray
    stray=$(awk '/wl_pointer@[0-9]+\.button, \(/ { last = $0; sub(/.*\.button, \(/, "", last); split(last, f, ", "); lastbtn = f[3]; laststate = f[4]; sub(/\).*/, "", laststate) }
                 /zwlr_layer_surface_v1@[0-9]+\.get_popup/ { n++; if (lastbtn != 273 || laststate != 1) bad++ }
                 END { print bad + 0, n + 0 }' "$wl")
    # since steps 3.3/3.4 the dock hover list is an xdg_popup too (dock_win.rs), opened by a pointer move: `event=dock-win window=List state=open`
    local lists owns wifis logged
    lists=$(grep -ac 'event=dock-win window=List state=open' "$PANEL_LOG" || :)
    owns=$(grep -ac 'event=own-menu state=placed' "$PANEL_LOG" || :)
    wifis=$(grep -ac 'event=wifi-menu state=open' "$PANEL_LOG" || :)
    logged=$((lists + owns + wifis))
    [[ ${stray% *} == "$logged" ]] && echo "OK   every xdg_popup without a right press before it is a logged opening (${stray% *} = $owns own menus + $wifis Wi-Fi + $lists dock lists; ${stray#* } popups in all)" || { echo "FAIL: popups without a right press before them: ${stray% *}, logged openings: $logged ($owns own menus + $wifis Wi-Fi + $lists dock lists; ${stray#* } popups in all)"; rc=1; }
    [[ $(grep -acE 'wl_pointer@[0-9]+\.set_cursor\([0-9]+, wl_surface@[0-9]+, 0, 0\)' "$wl" || :) -ge 1 ]] && echo "OK   the owner's cursor image on enter ($(grep -ac 'set_cursor(' "$wl") set_cursor requests, hotspot 0,0)" || { echo "FAIL: no wl_pointer.set_cursor with the cursor surface (set_cursor lines: $(grep -a 'set_cursor(' "$wl" | head -2))"; rc=1; }
    [[ $(grep -ac 'zwp_tablet_manager_v2@[0-9]*\.get_tablet_seat' "$wl" || :) -ge 1 ]] && echo 'OK   tablet seat requested' || { echo 'FAIL: no get_tablet_seat'; rc=1; }
    ev_since 0 | grep -aE 'event=(click|unaccepted)' | awk '{ print $3, $4, $5 }' | sort | uniq -c | sed 's/^/MATRIX /'
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
