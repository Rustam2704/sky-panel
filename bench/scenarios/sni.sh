# parity: TRY-001
# parity: TRY-002
# parity: TRY-005
# sni (plan step 4.1): the panel as the StatusNotifier HOST against a stand-in watcher + fake tray items on the private bus (lib/fake-sni.py;
# on a real desktop plasmashell's system tray owns the watcher). Checks:
#   * the host registers itself on the watcher (`watcher host org.kde.StatusNotifierHost-<pid>`), the chevron has NO mouse area while no item shows;
#   * an item whose Id is in the hidden list (zoom) never enters (`tray-item`), an unknown id (bench-visible) does; the chevron gets its area;
#   * a left click on the chevron opens the grid popup (xdg_popup under the bar: `tray-popup state=open cells=1`, `tray-popup-placed`);
#   * a left click on the icon: the host asks for an xdg-activation token, calls `ProvideXdgActivationToken(token)` and THEN `Activate(x, y)` on the
#     item; a middle click calls nothing on the item (owner 08.11, P42); a wheel notch = `Scroll(delta, vertical)` (no token);
#   * the item leaves: `tray-item state=removed`, the grid closes, the chevron loses its area; the watcher leaves/returns: items cleared / re-read.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_pre_panel() {
    sni_fifo="$PANEL_BENCH_DIR/sni.fifo"; mkfifo "$sni_fifo"
    python3 "$here/lib/fake-sni.py" "$sni_fifo" >"$PANEL_BENCH_DIR/sni.log" 2>&1 & sni_pid=$!
    local i; for ((i=0; i<50; ++i)); do bus_has org.kde.StatusNotifierWatcher && return 0; sleep .2; done
    echo 'FAIL: fake watcher did not take its name'; return 1
}
sni_cmd() { echo "$*" >"$sni_fifo"; }
tray_area() { python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk '$1 == "tray" { print $2, $3 }'; }
fcount() { tail -n +"$(( ${3:-0} + 1 ))" "$1" | grep -aEc -- "$2" || :; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n k x y gn px py pw ph mx my mw mh pause="${PANEL_RUST_INPUT_PAUSE:-0.8}" L="$PANEL_BENCH_DIR/sni.log"
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    grep -aq '^watcher host org.kde.StatusNotifierHost-' "$L" && echo 'OK   the host registered itself on the watcher' || { echo 'FAIL: no RegisterStatusNotifierHost'; rc=1; }
    expect_ev 0 'event=tray-host name=org.kde.StatusNotifierHost-' 1 'host name owned' || rc=1
    [[ -z $(tray_area) ]] && echo 'OK   no item: the chevron has no mouse area' || { echo "FAIL: chevron area with no item: $(tray_area)"; rc=1; }
    # --- hidden id never enters, an unknown id does ---------------------------------------------------------------------------------------
    n=$(log_n); sni_cmd add 1 zoom; sleep "$pause"
    expect_ev "$n" 'event=tray-item state=added id=zoom' 0 'the hidden id "zoom" never enters' || rc=1
    n=$(log_n); sni_cmd add 2 bench-visible; sleep "$pause"
    expect_ev "$n" 'event=tray-item state=added id=bench-visible' 1 'an unknown id enters' || rc=1
    sleep 1
    read -r x y <<<"$(tray_area)"
    [[ -n $x ]] && echo "OK   the chevron has its area ($x,$y)" || { echo 'FAIL: no chevron area with a visible item'; rc=1; return 1; }
    # --- the chevron opens the grid ------------------------------------------------------------------------------------------------------
    n=$(log_n); finput left "$x" "$y"; sleep "$pause"
    expect_ev "$n" 'event=tray-popup state=open panel=[0-9]+ cells=1 ' 1 'chevron click: the grid opens with one icon' || rc=1
    wait_ev "$n" 'event=tray-popup-placed popup=grid' 1 5 || true
    expect_ev "$n" 'event=tray-popup-placed popup=grid' 1 'the compositor placed the popup' || rc=1
    local px py pw ph
    read -r px py pw ph <<<"$(ev_since "$n" | grep -a 'tray-popup-placed popup=grid' | tail -1 | sed -E 's/.* x=(-?[0-9]+) y=(-?[0-9]+) w=([0-9]+) h=([0-9]+).*/\1 \2 \3 \4/')"
    echo "GRID_PLACED x=$px y=$py w=$pw h=$ph"
    # cell 0 centre: popup origin + PAD 6 + CELL/2 22 (tray/grid.rs); the popup is positioned relative to the layer surface at the output origin
    local cx=$((px + 6 + 22)) cy=$((py + 6 + 22)) sl
    # --- left click on the icon: token first, then Activate ----------------------------------------------------------------------------------
    sl=$(wc -l <"$L"); n=$(log_n); finput left "$cx" "$cy"; sleep 1.5
    # the clicked cell is named by its item (cell 0 holds bench-visible); the log has no cell index since the inline view shares the path (af1adf42)
    expect_ev "$n" 'event=tray-click item=bench-visible key=[^ ]+ button=left( |$)' 1 'left click on cell 0 (bench-visible)' || rc=1
    expect_ev "$n" 'event=tray-token state=done ' 1 'an activation token was obtained' || rc=1
    expect_ev "$n" 'event=tray-act key=[^ ]+ action=Activate token=yes' 1 'Activate goes with the token' || rc=1
    local calls; calls=$(tail -n +"$((sl + 1))" "$L" | grep -a '^item2 ' | awk '{ print $2 }' | tr '\n' ' ')
    [[ $calls == 'ProvideXdgActivationToken Activate ' ]] && echo "OK   the item got ProvideXdgActivationToken, THEN Activate ($calls)" || { echo "FAIL: item calls in order: [$calls]"; rc=1; }
    # --- middle click calls nothing (owner 08.11, REGISTER P42: no middle-button actions in the panel) --------------------------------------
    # the grid closes after the activation: re-open it so the middle click lands on cell 0, not on an empty bar
    if [[ $(fcount "$PANEL_LOG" 'event=tray-popup state=closed' "$n") != 0 ]]; then
        n=$(log_n); finput left "$x" "$y"; sleep "$pause"
        wait_ev "$n" 'event=tray-popup-placed popup=grid' 1 5 || true
        expect_ev "$n" 'event=tray-popup state=open panel=[0-9]+ cells=1 ' 1 'the grid is open again for the middle click' || rc=1
        read -r px py pw ph <<<"$(ev_since "$n" | grep -a 'tray-popup-placed popup=grid' | tail -1 | sed -E 's/.* x=(-?[0-9]+) y=(-?[0-9]+) w=([0-9]+) h=([0-9]+).*/\1 \2 \3 \4/')"
        cx=$((px + 6 + 22)) cy=$((py + 6 + 22))
    fi
    sl=$(wc -l <"$L"); n=$(log_n); finput middle "$cx" "$cy"; sleep 1.5
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -a '^item2 ' | awk '{ print $2 }' | tr '\n' ' ')
    [[ -z $calls ]] && echo 'OK   middle click on cell 0: the item got no call (no Activate/SecondaryActivate/ContextMenu)' || { echo "FAIL: middle click called the item: [$calls]"; rc=1; }
    expect_ev "$n" 'event=tray-(click|token|act) ' 0 'middle click: the panel starts no click, token or action' || rc=1
    # --- F2 (R-12, R-16..R-20): items 4-6 on top of item 2 ---------------------------------------------------------------------------------
    # 4 `notoken` = no ProvideXdgActivationToken; 5 `failact menu` = libappindicator-like (Activate errors); 6 `menu` = a plain dbusmenu item
    grid_open_now() { [[ $(( $(fcount "$PANEL_LOG" 'event=tray-popup state=open' 0) - $(fcount "$PANEL_LOG" 'event=tray-popup state=closed' 0) )) -gt 0 ]]; }
    close_all() { finput left 700 500; sleep "$pause"; }
    open_grid() {
        grid_open_now && close_all
        read -r x y <<<"$(tray_area)"; gn=$(log_n); gtime=$(date +%s%6N); finput left "$x" "$y"; sleep "$pause"
        wait_ev "$gn" 'event=tray-popup-placed popup=grid' 1 5 || true
        read -r px py pw ph <<<"$(ev_since "$gn" | grep -a 'tray-popup-placed popup=grid' | tail -1 | sed -E 's/.* x=(-?[0-9]+) y=(-?[0-9]+) w=([0-9]+) h=([0-9]+).*/\1 \2 \3 \4/')"
    }
    cell_y() { echo $(( py + 6 + 22 )); }
    cell_x() { echo $(( px + 6 + 44 * $1 + 22 )); }
    popup_commits() { # <epoch microseconds> <mark0> <mark1>: wl_surface.commit of the first xdg_popup created after that instant
        python3 - "$here/lib" "$PANEL_WIRE" "$1" "$(mark_time "$2")" "$(mark_time "$3")" <<'PY'
import sys
sys.path.insert(0, sys.argv[1])
import wlparse
objs, events = wlparse.parse(sys.argv[2])
first, a, b = wlparse.to_log_clock(int(sys.argv[3]) / 1e6), wlparse.to_log_clock(float(sys.argv[4])), wlparse.to_log_clock(float(sys.argv[5]))
target = next((o.surface for i, (t, d, o, m, args, q, disc) in enumerate(events) if t > first and d == '->' and o.iface == 'xdg_surface' and m == 'get_popup'), None)
print('NOPOPUP' if target is None else sum(1 for (t, d, o, m, args, q, disc) in events if d == '->' and o is target and m == 'commit' and a <= t < b))
PY
    }
    close_all
    n=$(log_n)
    sni_cmd add 4 bench-notoken notoken; sleep "$pause"; sni_cmd add 5 bench-failact failact menu; sleep "$pause"; sni_cmd add 6 bench-menu menu; sleep "$pause"
    expect_ev "$n" 'event=tray-item state=added id=bench-(notoken|failact|menu)' 3 'F2 items 4, 5, 6 entered' || rc=1
    open_grid
    expect_ev "$gn" 'event=tray-popup state=open panel=[0-9]+ cells=4 ' 1 'the grid opens with four icons' || rc=1
    # R-20: an open grid repaints when an icon changes (no key changes); commits of the grid surface: none while idle, >= 1 after NewIcon
    local gtime=${gtime:-$(date +%s%6N)}; mark r20a; sleep 1.5; mark r20b
    k=$(popup_commits "$gtime" r20a r20b); [[ $k == 0 ]] && echo 'OK   R-20 an idle grid commits nothing (1.5 s)' || { echo "FAIL: R-20 idle grid commits: $k"; rc=1; }
    sni_cmd icon 2; sleep 1; mark r20c
    k=$(popup_commits "$gtime" r20b r20c); [[ $k =~ ^[0-9]+$ && $k -ge 1 ]] && echo "OK   R-20 NewIcon repaints the open grid (commits=$k)" || { echo "FAIL: R-20 no commit after NewIcon: $k"; rc=1; }
    # R-19: a wheel notch over a cell = Scroll(+-120, vertical), a horizontal one = Scroll(+-120, horizontal); never delta 0
    sl=$(wc -l <"$L"); finput scroll "$(cell_x 0)" "$(cell_y)" 1; sleep "$pause"; finput hscroll "$(cell_x 0)" "$(cell_y)" 1; sleep "$pause"
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -a '^item2 Scroll' | tr '\n' '|')
    [[ $calls =~ ^item2\ Scroll\ -?120\ vertical\|item2\ Scroll\ -?120\ horizontal\|$ ]] && echo "OK   R-19 wheel: one vertical and one horizontal Scroll, none of delta 0 ($calls)" || { echo "FAIL: R-19 scroll calls [$calls]"; rc=1; }
    # R-12: cell 1 = item 4 whose ProvideXdgActivationToken fails: the Activate still arrives (token call first)
    sl=$(wc -l <"$L"); n=$(log_n); finput left "$(cell_x 1)" "$(cell_y)"; sleep 1.5
    expect_ev "$n" 'event=tray-click item=bench-notoken ' 1 'R-12 click on the item without the token extension' || rc=1
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -a '^item4 ' | awk '{ print $2 }' | tr '\n' ' ')
    [[ $calls == 'ProvideXdgActivationToken Activate ' ]] && echo "OK   R-12 the failing token call does not drop the click ($calls)" || { echo "FAIL: R-12 item4 calls [$calls]"; rc=1; }
    # R-17: cell 2 = item 5, Activate errors -> the context menu opens (hung from the panel, the grid is closed by the click)
    open_grid
    sl=$(wc -l <"$L"); n=$(log_n); finput left "$(cell_x 2)" "$(cell_y)"; sleep 2
    expect_ev "$n" 'event=tray-click item=bench-failact ' 1 'R-17 click on the item whose Activate errors' || rc=1
    expect_ev "$n" 'event=tray-activate-failed ' 1 'R-17 the failed Activate is noticed' || rc=1
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -aE '^(item5|menu5) ' | awk '{ print $1 ":" $2 }' | tr '\n' ' ')
    [[ $calls == *'item5:Activate'*'menu5:AboutToShow'*'menu5:GetLayout'* ]] && echo "OK   R-17 Activate failed, then the dbusmenu was fetched ($calls)" || { echo "FAIL: R-17 calls [$calls]"; rc=1; }
    expect_ev "$n" 'event=tray-menu state=open key=[^ ]+ rows=2 ' 1 'R-17 the fallback menu opened with two rows' || rc=1
    expect_ev "$n" 'event=tray-popup-placed popup=menu' 1 'R-17 the compositor placed the fallback menu' || rc=1
    n=$(log_n); close_all
    expect_ev "$n" 'event=tray-menu state=closed ' 1 'a click outside closes the menu' || rc=1
    # right click on cell 3 = item 6 (a dbusmenu): the menu hangs from the grid; a row click = token, then Event(clicked)
    open_grid
    sl=$(wc -l <"$L"); n=$(log_n); finput right "$(cell_x 3)" "$(cell_y)"; sleep 2
    expect_ev "$n" 'event=tray-menu state=open key=[^ ]+ rows=2 ' 1 'right click: the dbusmenu of item 6 opens' || rc=1
    read -r mx my mw mh <<<"$(ev_since "$n" | grep -a 'tray-popup-placed popup=menu' | tail -1 | sed -E 's/.* x=(-?[0-9]+) y=(-?[0-9]+) w=([0-9]+) h=([0-9]+).*/\1 \2 \3 \4/')"
    echo "MENU_PLACED x=$mx y=$my w=$mw h=$mh"
    # a nested popup is placed relative to its parent (the grid): first row centre = grid origin + menu origin + PAD 6 + ROW_H/2 17
    sl=$(wc -l <"$L"); n=$(log_n); finput left $((px + mx + 30)) $((py + my + 6 + 17)); sleep 1.5
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -aE '^(item6|menu6) ' | awk '{ print $1 ":" $2 }' | tr '\n' ' ')
    [[ $calls == 'item6:ProvideXdgActivationToken menu6:Event ' ]] && echo "OK   a menu row: token, then Event ($calls)" || { echo "NOTE/FAIL: row click calls [$calls] (M-RV-F2-2 wants the token first)"; rc=1; }
    # owner 25.12.2026: a finger held on a cell is the right button of touch: the same menu opens, and a tap on its row clicks it
    open_grid
    sl=$(wc -l <"$L"); n=$(log_n); finput tap "$(cell_x 3)" "$(cell_y)" 900; sleep 2
    expect_ev "$n" 'event=touch state=held ' 1 'a finger was held on the cell of item 6' || rc=1
    expect_ev "$n" 'event=tray-menu state=open key=[^ ]+ rows=2 ' 1 'the held finger opens the dbusmenu of item 6' || rc=1
    expect_ev "$n" 'event=tray-act key=[^ ]+ action=Activate' 0 'lifting the held finger does not activate the item' || rc=1
    read -r mx my mw mh <<<"$(ev_since "$n" | grep -a 'tray-popup-placed popup=menu' | tail -1 | sed -E 's/.* x=(-?[0-9]+) y=(-?[0-9]+) w=([0-9]+) h=([0-9]+).*/\1 \2 \3 \4/')"
    sl=$(wc -l <"$L"); n=$(log_n); finput tap $((px + mx + 30)) $((py + my + 6 + 17)) 80; sleep 1.5
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -aE '^(item6|menu6) ' | awk '{ print $1 ":" $2 }' | tr '\n' ' ')
    [[ $calls == 'item6:ProvideXdgActivationToken menu6:Event ' ]] && echo "OK   a tap on a menu row: token, then Event ($calls)" || { echo "FAIL: a tap on a menu row: calls [$calls]"; rc=1; }
    # R-16 (two outputs only): the grid is open on the output that is switched off
    if [[ ${KWIN_BENCH_OUTPUT_COUNT:-1} == 2 ]]; then
        open_grid
        n=$(log_n); output_cmd disable Virtual-0 || rc=1; sleep "${PANEL_RUST_OUTPUT_SETTLE:-3}"
        expect_ev "$n" 'event=tray-popup state=closed ' 1 'R-16 the grid closed with its output' || rc=1
        panel_alive && echo 'OK   R-16 the panel survived' || { echo 'FAIL: R-16 panel dead'; rc=1; return 1; }
        output_cmd enable Virtual-0 || rc=1; sleep "${PANEL_RUST_OUTPUT_SETTLE:-3}"
    else echo 'NOTE R-16 not driven (needs --outputs 2)'; fi
    close_all
    n=$(log_n); sni_cmd remove 4; sni_cmd remove 5; sni_cmd remove 6; sleep "$pause"
    expect_ev "$n" 'event=tray-item state=removed id=bench-(notoken|failact|menu)' 3 'F2 items 4, 5, 6 left' || rc=1
    # --- the item leaves --------------------------------------------------------------------------------------------------------------------
    n=$(log_n); sni_cmd remove 2; sleep "$pause"
    expect_ev "$n" 'event=tray-item state=removed id=bench-visible' 1 'the item left: removed' || rc=1
    sleep 1
    [[ -z $(tray_area) ]] && echo 'OK   the chevron lost its area with the last visible item' || { echo "FAIL: chevron area remains: $(tray_area)"; rc=1; }
    [[ $(fcount "$PANEL_LOG" 'event=tray-popup state=open' 0) == $(fcount "$PANEL_LOG" 'event=tray-popup state=closed' 0) ]] && echo 'OK   every opened grid was closed' || { echo 'FAIL: a grid is still open'; rc=1; }
    # --- the watcher goes away and returns -------------------------------------------------------------------------------------------------------
    sni_cmd add 3 bench-second; sleep "$pause"
    expect_ev "$n" 'event=tray-item state=added id=bench-second' 1 'a second item enters' || rc=1
    n=$(log_n); sni_cmd quit; sleep 1.5
    expect_ev "$n" 'event=tray-watcher present=false' 1 'the watcher went away' || rc=1
    expect_ev "$n" 'event=tray-item state=removed id=bench-second' 1 'its items went with it' || rc=1
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
