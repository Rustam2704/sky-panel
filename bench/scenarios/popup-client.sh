# popup-client: the popup another program shows with the panel's library (settingswin::popup_wl, examples/popup_client.rs; open-path is
# such a program): a click, a key and a finger choose in it, a press outside dismisses it, and a choice comes with an activation token
# that KWin grants. Needs `cargo build --example popup_client`.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1
run_scenario() {
    local rc=0 client="$proj/target/debug/examples/popup_client" out="$PANEL_BENCH_DIR/popup.out" pid
    [[ -x $client ]] || { echo 'SKIP: no built example popup_client'; return 77; }
    # window under the popup: KWin grants a token only to the client the user is working with
    input-probe 60 >"$PANEL_BENCH_DIR/probe.out" 2>&1 & local probe=$!
    sleep 1.5
    # one <label> <expected line> <gesture...>
    one() {
        local label=$1 want=$2; shift 2
        finput move 400 400
        "$client" >"$out" 2>&1 & pid=$!
        sleep 1.2
        "$@"
        for _ in {1..30}; do kill -0 "$pid" 2>/dev/null || break; sleep .1; done
        if kill -0 "$pid" 2>/dev/null; then echo "FAIL: $label: the popup is still open"; kill "$pid"; rc=1; return; fi
        if grep -qE "$want" "$out"; then echo "OK   $label: $(cut -c1-40 "$out")"; else echo "FAIL: $label: want $want, got $(cat "$out")"; rc=1; fi
    }
    local granted='^code=1 token=[^n]'   # KWin's refusal is a token too: not-granted-666
    one 'a click in the box' "$granted" finput left 450 430
    one 'Enter' "$granted" finput key 28
    one 'a tap in the box' "$granted" finput tap 450 430 100
    one 'a press outside' '^code=0 token=none' finput left 900 800
    one 'a tap outside' '^code=0 token=none' finput tap 900 800 100
    one 'Escape' '^code=0 token=none' finput key 1
    kill "$probe" 2>/dev/null || :
    return $rc
}
