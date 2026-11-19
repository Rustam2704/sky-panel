# parity: OUT-002
# parity: OUT-003
# parity: OUT-004
# parity: OUT-005
# parity: PJS-011
# parity: PJS-012
# parity: PJS-013
# parity: S2-144
# parity: S2-145
# outputs (plan step 1.2, R5 section 3 on the Rust panel): hot-unplug / hot-plug of each output in both orders, a fast flap, roles.
# The bench names are Virtual-0 / Virtual-1, never eDP-*: SKY_FAKE_INTERNAL_OUTPUT=Virtual-0 makes Virtual-0 the internal (main) one.
# After every step the live panels of the trace, taken from three independent sources (the wl_output.name event of the output each
# live layer surface was created on, the panel's panel-add/panel-remove lines, its roster line), must equal what kscreen-doctor
# reports as enabled, with the roles of the original rule, and every R5 row + 1.1 surface row must hold again.
# P46: the original FAILS the equivalent assertion (panel.screen stale after disable/enable): here it is an improvement row, not parity.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    local rc=0 names
    sleep 3
    names=$(enabled_names)
    echo "OUTPUTS_ENABLED=$names"
    [[ $names == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    check_outputs start false || rc=1
    # the external (copy) output away and back
    output_cmd disable Virtual-1 || return 1; check_outputs v1-disabled false || rc=1
    output_cmd enable Virtual-1 || return 1; check_outputs v1-enabled false || rc=1
    # the internal (main) output away and back: clamshell, then main again
    output_cmd disable Virtual-0 || return 1; check_outputs v0-disabled true || rc=1
    output_cmd enable Virtual-0 || return 1; check_outputs v0-enabled false || rc=1
    # a fast flap: disable and enable without waiting, twice, for each output
    local o
    for o in Virtual-1 Virtual-0; do
        output_cmd disable "$o" || return 1; output_cmd enable "$o" || return 1
        output_cmd disable "$o" || return 1; output_cmd enable "$o" || return 1
        check_outputs "flap-$o" false || rc=1
    done
    # a client window follows its output away and back (the unchanged sky-windows KWin script, S2-144 / S2-145, runs on the private
    # bus in this bench): on Virtual-1 -> Virtual-1 off -> it is on Virtual-0 -> Virtual-1 on -> it is back on Virtual-1
    cat >"$PANEL_BENCH_DIR/win.qml" <<'QML'
import QtQuick
import QtQuick.Window
Window { visible: true; title: "rust-bench-win"; width: 500; height: 300; color: "#303030"
    Timer { interval: 150000; running: true; onTriggered: Qt.quit() } }
QML
    QT_QPA_PLATFORM=wayland qml6 "$PANEL_BENCH_DIR/win.qml" >"$PANEL_BENCH_DIR/win-client.log" 2>&1 &
    local win=$! got
    sleep 4
    move_window win-send rust-bench-win Virtual-1 >/dev/null; sleep 2
    got=$(window_output win-v1 rust-bench-win); echo "WINDOW_OUTPUT before=$got (want Virtual-1)"; [[ $got == Virtual-1 ]] || rc=1
    output_cmd disable Virtual-1 || return 1; check_outputs window-v1-disabled false || rc=1
    got=$(window_output win-v0 rust-bench-win); echo "WINDOW_OUTPUT v1-disabled=$got (want Virtual-0)"; [[ $got == Virtual-0 ]] || rc=1
    output_cmd enable Virtual-1 || return 1; check_outputs window-v1-enabled false || rc=1
    got=$(window_output win-back rust-bench-win); echo "WINDOW_OUTPUT v1-enabled=$got (want Virtual-1)"; [[ $got == Virtual-1 ]] || rc=1
    kill "$win" 2>/dev/null || :
    mark end
    $WLCHECK episodes "$PANEL_WIRE" "$PANEL_BENCH_DIR/marks.txt" >"$PANEL_BENCH_DIR/episodes.txt" && echo "EPISODES=$PANEL_BENCH_DIR/episodes.txt"
    grep -c 'event=panel-add' "$PANEL_LOG" | sed 's/^/PANEL_ADD_EVENTS=/'
    grep 'event=\(panel-add\|panel-remove\|outputs\)' "$PANEL_LOG" | sed 's/^/LOG /' | head -60
    panel_alive || rc=1
    return "$rc"
}
