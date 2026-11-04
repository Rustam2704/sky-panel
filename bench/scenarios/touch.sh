# touch: which input paths reach a client of the bench KWin? A reference client (lib/input-probe.c) first: it proves the
# injector (fake_input -> KWin seat -> client) independent of sky-panel; then a tap on the panel when it exists.
# Finding while building this: KWin creates the fake device (pointer+keyboard+touch capabilities) only while the fake_input
# client stays connected (R5: caps 2 -> 3 -> 7 -> 6 -> 2 around one click), so an injector must hold the connection
# (fake-input does: every command keeps it for the duration of the gesture).
# Pen/tablet: see pen.sh.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900
run_scenario() {
    local rc=0 pid out="$PANEL_BENCH_DIR/probe.out"
    input-probe 30 >"$out" 2>"$PANEL_BENCH_DIR/probe.err" &
    pid=$!
    sleep 3
    # window position is the compositor's choice: ask KWin for it through a script, else assume the first placement
    cat >"$PANEL_BENCH_DIR/where.js" <<'JS'
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) if (ws[i].caption == "rust-bench-input-probe") { var g = ws[i].clientGeometry; print("PROBEWIN " + g.x + " " + g.y + " " + g.width + " " + g.height) }
JS
    local id; id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$PANEL_BENCH_DIR/where.js" rust-where)
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run >/dev/null 2>&1 || :
    sleep 1
    local where x y
    where=$(journalctl --user --no-pager -o cat --since '-15 seconds' 2>/dev/null | grep -a PROBEWIN | tail -1 || :)
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.stop >/dev/null 2>&1 || :
    echo "PROBE_WINDOW=${where:-unknown}"
    read -r _ x y _ _ <<<"${where:-PROBEWIN 100 100 400 300}"
    x=$((x + 150)); y=$((y + 150))
    mark "pointer click on the reference client at $x,$y"
    finput left "$x" "$y"; sleep 1
    mark "touch tap on the reference client at $x,$y"
    finput tap "$x" "$y" 120; sleep 1
    mark "touch swipe on the reference client"
    finput swipe "$((x - 50))" "$y" "$((x + 50))" "$y" 300; sleep 1
    mark "wheel on the reference client"
    finput scroll "$x" "$y" 2; sleep 1
    echo "PROBE_EVENTS:"; sed 's/^/    /' "$out" | head -40
    for ev in 'pointer_button 272 1' 'pointer_button 272 0' 'touch_down' 'touch_up' 'touch_motion' 'pointer_axis'; do
        if grep -q "PROBE $ev" "$out"; then echo "INJECT_$ev=works"; else echo "INJECT_$ev=NOT-RECEIVED"; rc=1; fi
    done
    kill "$pid" 2>/dev/null || :
    if panel_alive; then
        mark 'tap on the panel (V0-clock)'
        finput tap "$(geom V0-clock)" 23 120; sleep 2
        echo "PANEL_wl_touch_down=$(grep -c 'wl_touch[#@][0-9]*.down' "$PANEL_BENCH_DIR/panel.wl.log" || :)"
        grep -q 'wl_touch[#@][0-9]*.down' "$PANEL_BENCH_DIR/panel.wl.log" || { echo 'PANEL_DID_NOT_GET_TOUCH'; rc=1; }
    else echo 'SKIP panel part: no sky-panel (reference-client rows above are the bench result)'; fi
    return "$rc"
}
