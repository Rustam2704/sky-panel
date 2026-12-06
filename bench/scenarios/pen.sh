# A bench-only tablet tool loaded into the private virtual KWin.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() { mkdir -p "$XDG_CONFIG_HOME/sky-desktop"; printf '[]\n' >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"; }

scenario_pre_panel() {
    [[ -f $PANEL_BENCH_DIR/bin/kwin/plugins/skybenchpen.so ]] || {
        grep -q '^PEN_BUILD_SKIPPED=missing KWin development headers' "$PANEL_BENCH_DIR/build-fake-input.log" && { echo 'PEN_UNAVAILABLE=missing KWin development headers'; PEN_MISSING_HEADERS=1; return 0; }
        echo 'FAIL: pen plugin was not built'; return 1;
    }
    local available loaded result
    available=$(qdbus6 org.kde.KWin /Plugins org.kde.KWin.Plugins.AvailablePlugins 2>&1) || { echo "FAIL: AvailablePlugins: $available"; return 1; }
    echo "PEN_AVAILABLE=$available"
    grep -qx skybenchpen <<<"$available" || { echo 'FAIL: private KWin did not discover skybenchpen'; return 1; }
    result=$(qdbus6 org.kde.KWin /Plugins org.kde.KWin.Plugins.LoadPlugin skybenchpen 2>&1) || { echo "FAIL: LoadPlugin: $result"; return 1; }
    echo "PEN_LOAD=$result"
    [[ $result == true ]] || return 1
    loaded=$(qdbus6 org.kde.KWin /Plugins org.kde.KWin.Plugins.LoadedPlugins 2>&1) || { echo "FAIL: LoadedPlugins: $loaded"; return 1; }
    grep -qx skybenchpen <<<"$loaded" && bus_has org.sky.BenchPen || { echo 'FAIL: pen endpoint is not on private bus'; return 1; }
    echo 'PEN_LOADED=skybenchpen ENDPOINT=org.sky.BenchPen'
}

pen_call() {
    local result
    result=$(qdbus6 org.sky.BenchPen / org.sky.BenchPen."$1" "${@:2}" 2>&1) || { echo "FAIL: pen $1: $result"; return 1; }
    [[ $result == true ]] || { echo "FAIL: pen $1 returned $result"; return 1; }
}

pen_tap() {
    pen_call ProximityIn "$1" "$2" && pen_call Move "$1" "$2" && pen_call TipDown "$1" "$2" &&
        pen_call TipUp "$1" "$2" && pen_call ProximityOut
}

run_scenario() {
    [[ ${PEN_MISSING_HEADERS:-0} == 0 ]] || { echo 'SKIP: pen plugin needs KWin development headers'; return 77; }
    panel_alive || { echo 'FAIL: sky-panel binary is missing or exited'; return 1; }
    source "$here/lib/state.sh"
    local aim first x y n rc=0
    aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0) || { echo 'FAIL: no hit-table line'; return 1; }
    grep -q '^dock-' <<<"$aim" && { echo 'FAIL: unsafe dock launchers in pen scenario'; return 1; }
    read -r first x y <<<"$(grep '^clock ' <<<"$aim" | head -1)"
    [[ $first == clock ]] || { echo 'FAIL: no clock item'; return 1; }
    echo "PEN_AIM_CLOCK=$x,$y"
    n=$(log_n); pen_tap "$x" "$y" || return 1; sleep 1
    expect_ev "$n" 'event=press item=clock button=left source=pen' 1 'pen press on clock' || rc=1
    expect_ev "$n" 'event=click item=clock button=left source=pen' 1 'pen click on clock' || rc=1
    # Close the first own menu with a second tap on its anchor before checking a different menu.
    pen_tap "$x" "$y" || return 1; sleep .5
    read -r first x y <<<"$(grep '^battery ' <<<"$aim" | head -1)"
    [[ $first == battery ]] || { echo 'FAIL: no battery item'; return 1; }
    echo "PEN_AIM_BATTERY=$x,$y"
    n=$(log_n); pen_tap "$x" "$y" || return 1; sleep 1
    expect_ev "$n" 'event=press item=battery button=left source=pen' 1 'pen press on battery' || rc=1
    expect_ev "$n" 'event=click item=battery button=left source=pen' 1 'pen click on battery' || rc=1
    expect_ev "$n" 'event=action item=battery button=left do=own-menu' 1 'pen activates power menu' || rc=1
    expect_ev "$n" 'event=own-menu state=placed' 1 'power menu opens' || rc=1
    return "$rc"
}
