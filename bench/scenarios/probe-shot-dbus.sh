# probe-shot-dbus (REGISTER P138): the screenshot shortcut's REAL path. The key starts `spectacle --dbus` (D-Bus activation of
# app-org.kde.spectacle.service) and sends org.freedesktop.Application.ActivateAction RectangularRegionScreenShot; in that start
# mode a cancelled selection ENDS the process (probe-shot started `spectacle -r`: window mode, where a cancel leaves it alive, so
# "alive after 3 s" proved nothing). A probe, not a pass/fail test: for each case it reports how long Spectacle lived and the
# input and window events Spectacle received from the compositor (WAYLAND_DEBUG) before it left.
# Cases: pointer away / on a dock slot with its window list open / on an indicator with its tooltip open, each without keys and
# with the shortcut's keys (Meta+Shift+S, or Print) still held when the selection window appears, as a hand holds them.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; export SKY_FIXED_TIME=1793805726.0; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    start_window rust-bench-a
    sleep 1
    local aim dock wifi n
    aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0)
    dock=$(grep '^dock-' <<<"$aim" | head -1); wifi=$(grep '^wifi ' <<<"$aim")
    echo "AIM dock: $dock | wifi: $wifi"
    probe() {   # probe <label> <x> <y> <wait-for-event-regex or ''> <hold-ms or 0> [key codes...]
        local label=$1 x=$2 y=$3 want=$4 holdms=$5; shift 5
        local pid t0 lived alive log="$PANEL_BENCH_DIR/spectacle-$label.log"
        n=$(log_n); "$BENCH_FAKE" hold "$x" "$y" 12000 >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 & local holder=$!; sleep 2.5
        [[ -z $want ]] || { wait_ev "$n" "$want" 1 4 && echo "    $label: the panel's window is open" || echo "    $label: NOTE the panel's window did not open ($want)"; }
        WAYLAND_DEBUG=1 QT_LOGGING_RULES='org.kde.spectacle*=true;kwin*=false' spectacle --dbus >"$log" 2>&1 &
        pid=$!
        gdbus wait --session --timeout 8 org.kde.Spectacle || echo "    $label: NOTE org.kde.Spectacle did not appear"
        (( holdms )) && { "$BENCH_FAKE" keyhold "$holdms" "$@" >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 & }
        sleep 0.15
        t0=$(date +%s.%N)
        gdbus call --session --dest org.kde.Spectacle --object-path /org/kde/spectacle --method org.freedesktop.Application.ActivateAction \
            RectangularRegionScreenShot '[]' '{}' >/dev/null 2>"$PANEL_BENCH_DIR/gdbus-$label.err" || { echo "    $label: ActivateAction failed: $(head -c 300 "$PANEL_BENCH_DIR/gdbus-$label.err")"; }
        for _ in $(seq 1 50); do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
        lived=$(python3 -c "import time,sys; print(f'{time.time()-float(sys.argv[1]):.2f}')" "$t0")
        if kill -0 "$pid" 2>/dev/null; then alive="ALIVE after 5 s"; shotm "shotdbus-$label"; else wait "$pid"; alive="GONE after $lived s rc=$?"; fi
        echo "PROBE $label (keys: ${*:-none}, held $holdms ms): spectacle $alive"
        echo "    panel events:"; ev_since "$n" | grep -aE 'dock-win|tooltip|hover' | tail -6 | sed 's/^/      /'
        echo "    what Spectacle received (keyboard, buttons, window close/leave):"
        grep -aE 'wl_keyboard#[0-9]+\.(key|enter|leave)|wl_pointer#[0-9]+\.(button|enter|leave)|xdg_toplevel#[0-9]+\.close|wl_touch#[0-9]+\.(down|up)' "$log" | grep -av -- '-> ' | tail -14 | cut -c1-200 | sed 's/^/      /'
        echo "    Spectacle's own lines:"; grep -av '^\[' "$log" | tail -4 | cut -c1-220 | sed 's/^/      /'
        kill "$pid" 2>/dev/null; wait "$holder" 2>/dev/null; sleep 1
    }
    local dx dy wx wy
    read -r _ dx dy <<<"$dock"; read -r _ wx wy <<<"$wifi"
    probe away 900 900 '' 0
    probe docklist "$dx" "$dy" 'event=dock-win window=List' 0
    probe tooltip "$wx" "$wy" 'event=tooltip state=show' 0
    probe away-keys 900 900 '' 900 125 42 31
    probe docklist-keys "$dx" "$dy" 'event=dock-win window=List' 900 125 42 31
    probe tooltip-print "$wx" "$wy" 'event=tooltip state=show' 500 99
    return 0
}
