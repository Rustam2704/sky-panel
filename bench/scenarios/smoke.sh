# smoke: bench boots, private-bus helpers run, sky-panel (when built) matches the R5 layer rows on the one output.
SCENARIO_OUTPUTS=1
run_scenario() {
    sleep 2
    local names; names=$(qdbus6 org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListNames 2>/dev/null) || :
    echo "SMOKE_BUS_NAMES=$(grep -E 'org.sky|org.kde.KWin' <<<"$names" | tr '\n' ' ')"
    bus_has org.sky.WindowMemory || { echo 'SMOKE_FAIL: org.sky.WindowMemory missing'; return 1; }
    [[ $(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded sky-windows 2>&1) == true ]] || { echo 'SMOKE_FAIL: sky-windows not loaded'; return 1; }
    echo 'SMOKE_INFRA=PASS (bench boots, private-bus helpers and sky-windows script run)'
    panel_alive || { echo 'SMOKE_PANEL=SKIP: no built sky-panel (set PANEL_RUST_REQUIRE_BIN=1 to make this an error)'; return 0; }
    # a blocked signal passes to every program the panel starts, and SIGTERM no longer ends them
    local blocked; blocked=$(awk '/^SigBlk/ { print $2 }' "/proc/$panel_pid/status")
    [[ $blocked =~ ^0+$ ]] || { echo "SMOKE_FAIL: the panel runs with blocked signals ($blocked)"; return 1; }
    panel_state_check 1
}
