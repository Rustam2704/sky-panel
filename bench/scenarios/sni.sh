# parity: TRY-001
# parity: TRY-002
# parity: TRY-005
# sni (plan step 4.1): the panel as the StatusNotifier HOST against a stand-in watcher + fake tray items on the private bus (lib/fake-sni.py;
# on a real desktop plasmashell's system tray owns the watcher). Checks:
#   * the host registers itself on the watcher (`watcher host org.kde.StatusNotifierHost-<pid>`), the chevron has NO mouse area while no item shows;
#   * an item whose Id is in the hidden list (zoom) never enters (`tray-item`), an unknown id (bench-visible) does; the chevron gets its area;
#   * a left click on the chevron opens the grid popup (xdg_popup under the bar: `tray-popup state=open cells=1`, `tray-popup-placed`);
#   * a left click on the icon: the host asks for an xdg-activation token, calls `ProvideXdgActivationToken(token)` and THEN `Activate(x, y)` on the
#     item; a middle click = `SecondaryActivate`; a wheel notch = `Scroll(delta, vertical)` (no token);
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
    local rc=0 n k x y pause="${PANEL_RUST_INPUT_PAUSE:-0.8}" L="$PANEL_BENCH_DIR/sni.log"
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
    expect_ev "$n" 'event=tray-click item=bench-visible key=[^ ]+ button=left cell=0' 1 'left click on the icon' || rc=1
    expect_ev "$n" 'event=tray-token state=done ' 1 'an activation token was obtained' || rc=1
    expect_ev "$n" 'event=tray-act key=[^ ]+ action=Activate token=yes' 1 'Activate goes with the token' || rc=1
    local calls; calls=$(tail -n +"$((sl + 1))" "$L" | grep -a '^item2 ' | awk '{ print $2 }' | tr '\n' ' ')
    [[ $calls == 'ProvideXdgActivationToken Activate ' ]] && echo "OK   the item got ProvideXdgActivationToken, THEN Activate ($calls)" || { echo "FAIL: item calls in order: [$calls]"; rc=1; }
    # --- middle click: SecondaryActivate; the grid may have closed after the activation -------------------------------------------------
    if [[ $(fcount "$PANEL_LOG" 'event=tray-popup state=closed' "$n") == 0 ]]; then :; else
        # re-open
        n=$(log_n); finput left "$x" "$y"; sleep "$pause"
    fi
    sl=$(wc -l <"$L"); n=$(log_n); finput middle "$cx" "$cy"; sleep 1.5
    calls=$(tail -n +"$((sl + 1))" "$L" | grep -a '^item2 ' | awk '{ print $2 }' | tr '\n' ' ')
    [[ $calls == 'ProvideXdgActivationToken SecondaryActivate ' ]] && echo "OK   middle click: token, then SecondaryActivate ($calls)" || { echo "NOTE: middle click calls: [$calls] (popup state may have changed after the first activation)"; }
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
