# wifi-bar-look: the scroll bar of the network list as the bench KWin shows it, for the eye (pictures, no verdict on pixels). The
# stand-in NetworkManager (lib/fake-nm.py, FAKE_NM_MORE) offers 13 networks, the list shows four rows. Pictures in the run folder:
# bar-0-open (no bar: nothing was scrolled, the pointer is on the bar's item), bar-1-thin (after a wheel step), bar-2-wide (the
# pointer near the list's right edge), bar-3-page (a press on the lane under the slider), bar-4-gone (3.5 s with the pointer away).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; export SKY_FIXED_TIME=1793805726.0 FAKE_NM_MORE=10; export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$PANEL_BENCH_DIR/system-bus"; }
scenario_pre_panel() {
    dbus-daemon --session --address="$DBUS_SYSTEM_BUS_ADDRESS" --nofork >"$PANEL_BENCH_DIR/system-bus.log" 2>&1 &
    local i; for ((i=0; i<50; ++i)); do [[ -S $PANEL_BENCH_DIR/system-bus ]] && break; sleep .1; done
    python3 "$here/lib/fake-nm.py" >"$PANEL_BENCH_DIR/fake-nm.log" 2>&1 &
    for ((i=0; i<50; ++i)); do grep -q 'fake-nm ready' "$PANEL_BENCH_DIR/fake-nm.log" 2>/dev/null && break; sleep .1; done
    grep -q 'fake-nm ready' "$PANEL_BENCH_DIR/fake-nm.log" || { echo 'FAIL: the NetworkManager stand-in did not start'; cat "$PANEL_BENCH_DIR/fake-nm.log"; return 1; }
    for ((i=0; i<50; ++i)); do bus_has org.kde.keyboard && return 0; sleep .2; done
    echo 'FAIL: the bench KWin has no org.kde.keyboard'; return 1
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local n wx wy px py
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    read -r _ wx wy <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk '$1 == "wifi"')"
    [[ -n ${wx:-} ]] || { echo 'FAIL: no hit-table area for wifi'; return 1; }
    n=$(log_n); finput left "$wx" "$wy"; wait_ev "$n" 'event=wifi-menu state=placed' 1 5 || { echo 'FAIL: the menu did not open'; return 1; }
    sleep 1
    ev_since 0 | grep -a 'event=wifi-menu state=placed' | tail -1
    read -r px py <<<"$(ev_since 0 | sed -n 's/.*event=wifi-menu state=placed x=\([-0-9]*\) y=\([-0-9]*\).*/\1 \2/p' | tail -1)"
    # the list (scene.rs): 62 px down, as wide as the 400 px menu, four rows of 36 px 4 px apart (156 px); the wide bar is 8 px wide,
    # 8 px from the right edge, its lane ends 9 px from the list's ends; after two wheel steps the slider stands at 129..169 px
    local lx=$(( px + 150 )) ly=$(( py + 62 + 60 )) edge=$(( px + 400 - 8 - 5 ))
    shotm bar-0-open
    finput scroll "$lx" "$ly" 2; sleep 1.4; shotm bar-1-thin
    finput move "$edge" "$ly"; sleep 0.6; shotm bar-2-wide
    finput left "$edge" $(( py + 195 )); sleep 0.6; shotm bar-3-page
    finput move "$lx" $(( py + 30 )); sleep 3.5; shotm bar-4-gone
    echo "MENU at $px $py"
    finput key 1
    return 0
}
