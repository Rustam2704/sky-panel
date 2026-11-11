# parity: IND-019
# parity: IND-021
# parity: IND-024
# parity: INP-005
# parity: INP-006
# parity: INP-007
# parity: INP-008
# parity: INP-013
# parity: INP-015
# clicks (plan steps 2.1b + 2.4a, M-int-5): what a Left click DOES on every kind of item of the click table, against recorders on the private bus
# (a Middle click does nothing anywhere: the pointer's middle button is no panel button at all, wayland/input.rs `Button::from_pointer`):
#   * org.sky.Menu = lib/fake-menud.py (Toggle / ToggleAt / Close; one stdout line per call, `toggle <name> -> open at <x> <y>`),
#   * the stock launcher / volume components of the REAL org.kde.kglobalaccel (the bench KWin hosts it) = lib/fake-accel-clients.py
#     (`pressed <component> <action>`), the keyboard service is the bench KWin's own (org.kde.keyboard): `dbus-monitor` records the method call (`member=switchToNextLayout`),
#   * fake-app (a private application entry, started through runapp like every launcher) / kitty = scripts that append their argv to
#     $PANEL_BENCH_DIR/spawn.log; the command item's click is a shell line that touches $PANEL_BENCH_DIR/cmd-ran.
#   * the dock has NO launchers here (a private empty launchers.json): without the file the panel seeds its default list and a click on
#     a slot starts the REAL program (rustdesk, dolphin, firefox with the owner's HOME). The dock's clicks are scenario `dock`.
# Table (actions.rs): apple = Close() then invokeShortcut("activate application launcher") IN THAT ORDER; launcher = runApp(<app>.desktop);
# command = `sh -c <click>`; layout = switchToNextLayout; wifi->wifi, ping->info, weather->weather, clock->time, date->calendar, power->session,
# battery->power, audio->audio (ToggleAt name x y: x = the item's centre, y = 47); cpu/memory/gpu = `kitty --class btop-float -e btop`
# (INP-015, M12); telegram and the pinned tray icon (sni) belong to the dock's rules, not to the table. R-11 (every call is `asyncCall`: sent at once, nobody waits): with the menu service STOPPED (SIGSTOP: it owns the name and never
# answers) a wifi click and then the apple click: the launcher invocation reaches the kglobalaccel recorder client in < 1 s (asserted on the
# RECEIVER side, accel.log, never on the panel's own `event=action` line) and ToggleAt/Close are on the wire (dbus-monitor); the menu service
# gone (kill -9): the ToggleAt error runs the fifo fallback, once per click (a fifo reader of the bench = the receiver), and the apple's
# launcher still arrives. The wheel over audio = kmix increase_volume / decrease_volume (one call per event). A right click does nothing here.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }
scenario_pre_panel() {
    source "$here/lib/popup.sh"
    # the panel the clicks are made on: every kind of the table, one launcher and one command item
    mkdir -p "$XDG_CONFIG_HOME/sky-desktop"
    python3 - "$XDG_CONFIG_HOME/sky-desktop/panel.json" "$PANEL_BENCH_DIR" <<'PY'
import json, sys
out, d = sys.argv[1], sys.argv[2]
def b(kind, gap=12): return {"kind": kind, "visible": True, "gap": gap, "scale": 1.0, "color": None, "font": None}
items = [b("apple", 0), {"kind": "launcher", "id": "L1", "app": "fake-app", "gap": 12}, {"kind": "command", "id": "C1", "exec": "echo 7", "click": f"touch {d}/cmd-ran", "period": 60000, "gap": 12},
         b("cpu"), b("memory"), b("gpu"), b("wifi"), b("ping", 6), b("weather"), b("battery"), b("audio"), b("layout"), b("date"), b("clock"), b("power")]
json.dump({"items": items}, open(out, "w"), indent=1)
PY
    printf '[]\n' >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    mkdir -p "$PANEL_BENCH_DIR/fakebin" "$XDG_DATA_HOME/applications"
    printf '[Desktop Entry]\nType=Application\nName=fake-app\nExec=%s/fakebin/fake-app\n' "$PANEL_BENCH_DIR" >"$XDG_DATA_HOME/applications/fake-app.desktop"
    for p in fake-app kitty; do printf '#!/bin/sh\necho "%s $*" >>"%s/spawn.log"\n' "$p" "$PANEL_BENCH_DIR" >"$PANEL_BENCH_DIR/fakebin/$p"; chmod +x "$PANEL_BENCH_DIR/fakebin/$p"; done
    export PATH="$PANEL_BENCH_DIR/fakebin:$PATH"
    : >"$PANEL_BENCH_DIR/spawn.log"; : >"$PANEL_BENCH_DIR/menud.log"; : >"$PANEL_BENCH_DIR/accel.log"; : >"$PANEL_BENCH_DIR/keyboard.log"
    # org.kde.keyboard is served by the bench KWin itself (owner :1.0): no stand-in; the call is observed on the bus
    local i; bus_has org.kde.keyboard || { echo 'FAIL: the bench KWin does not serve org.kde.keyboard'; return 1; }
    dbus-monitor --session "type='method_call',interface='org.kde.KeyboardLayouts',member='switchToNextLayout'" >>"$PANEL_BENCH_DIR/keyboard.log" 2>&1 & keyboard_pid=$!
    : >"$PANEL_BENCH_DIR/menumon.log"
    dbus-monitor --session "type='method_call',interface='org.sky.Menu'" >>"$PANEL_BENCH_DIR/menumon.log" 2>&1 & menumon_pid=$!
    start_menud || return 1
    bus_has org.kde.kglobalaccel || { echo 'FAIL: the bench KWin does not host org.kde.kglobalaccel'; return 1; }
    python3 "$here/lib/fake-accel-clients.py" >>"$PANEL_BENCH_DIR/accel.log" 2>&1 & accel_pid=$!
    for ((i=0; i<50; ++i)); do grep -q '^component kmix' "$PANEL_BENCH_DIR/accel.log" && break; sleep .2; done
    grep -q '^component kmix' "$PANEL_BENCH_DIR/accel.log" || { echo 'FAIL: recorder clients did not register'; cat "$PANEL_BENCH_DIR/accel.log"; return 1; }
    sed 's/^/ACCEL /' "$PANEL_BENCH_DIR/accel.log"
}
# lines_of <file> <ERE>: how many lines match (after n lines: <file> <ERE> <n>)
fcount() { tail -n +"$(( ${3:-0} + 1 ))" "$1" | grep -aEc -- "$2" || :; }
fexpect() {   # fexpect <file> <ERE> <n-lines-before> <want> <label>: waits up to 3 s for the want to be reached (the calls run on their own threads)
    local got i; got=$(fcount "$1" "$2" "$3")
    for ((i=0; i<15 && got < $4; ++i)); do sleep .2; got=$(fcount "$1" "$2" "$3"); done
    if [[ $got == "$4" ]]; then echo "OK   $5 ($got x /$2/)"; else echo "FAIL: $5: want $4, got $got x /$2/"; tail -n +"$(( $3 + 1 ))" "$1" | tail -5 | sed 's/^/     /'; return 1; fi
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n k x y pause="${PANEL_RUST_INPUT_PAUSE:-0.6}" out=Virtual-0
    local M="$PANEL_BENCH_DIR/menud.log" A="$PANEL_BENCH_DIR/accel.log" S="$PANEL_BENCH_DIR/spawn.log" K="$PANEL_BENCH_DIR/keyboard.log"
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    # the strip's digits (`cell-<n>`) are mouse areas of the strip scenario, not part of the click table
    local aim; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$out" | grep -v '^cell-')
    if grep -q '^dock-' <<<"$aim"; then echo 'FAIL: the dock has slots (the private empty launchers.json was not taken); a click would start a real program'; return 1; fi || { echo 'FAIL: no hit-table line'; return 1; }
    echo "AREAS: $(tr '\n' ';' <<<"$aim")"
    # wifi is not in this table since 11.11: its menu is the panel's own window (scenario wifi-menu), not a call to the menu service
    declare -A MENU=([ping]=info [weather]=weather [clock]=time [date]=calendar [power]=session [battery]=power [audio]=audio)
    local button=left
        while read -r k x y; do
            local mm ma ms mk
            mm=$(wc -l <"$M"); ma=$(wc -l <"$A"); ms=$(wc -l <"$S"); mk=$(wc -l <"$K"); n=$(log_n)
            finput "$button" "$x" "$y"; sleep "$pause"
            # telegram: Left and Right are the dock's (DockInteractions, step 2.2g: no action in the table)
            if [[ $k == telegram ]]; then
                expect_ev "$n" 'event=action item=telegram button=left do=nothing' 1 'telegram left: no table action (dock interaction)' || rc=1
                continue
            fi
            # the pinned tray icon: the dock's rules too (wayland/input.rs `accepts`); not running = one launch request, no table line
            if [[ $k == sni ]]; then
                expect_ev "$n" 'event=action item=sni ' 0 'sni left: no table action (dock interaction)' || rc=1
                expect_ev "$n" 'event=dock-request action=new-instance url=applications:' 1 'sni left: the program is not running, one launch request' || rc=1
                continue
            fi
            expect_ev "$n" "event=action item=$k button=$button do=" 1 "$k $button: one action line" || rc=1
            case $k in
                apple)
                    fexpect "$M" '^Close was_open=' "$mm" 1 "apple $button: org.sky.Menu.Close() first" || rc=1
                    fexpect "$A" '^pressed plasmashell activate application launcher$' "$ma" 1 "apple $button: invokeShortcut(activate application launcher)" || rc=1
                    ;;
                L1) expect_ev "$n" 'event=action item=L1 button=left do=app app=fake-app.desktop' 1 'launcher left: runApp(fake-app.desktop)' || rc=1
                    fexpect "$S" '^fake-app ' "$ms" 1 'launcher left: the entry was started (receiver side)' || rc=1 ;;
                C1) for _ in 1 2 3 4 5; do [[ -e $PANEL_BENCH_DIR/cmd-ran ]] && break; sleep .3; done
                    [[ -e $PANEL_BENCH_DIR/cmd-ran ]] && echo "OK   command $button: the click shell line ran" || { echo "FAIL: command $button: click line did not run"; rc=1; }
                    rm -f "$PANEL_BENCH_DIR/cmd-ran" ;;
                layout) fexpect "$K" 'member=switchToNextLayout' "$mk" 1 "layout $button: switchToNextLayout" || rc=1 ;;
                cpu|memory|gpu) fexpect "$S" '^kitty --class btop-float -e btop$' "$ms" 1 "$k $button: kitty btop-float" || rc=1 ;;
                wifi)
                    expect_ev "$n" "event=action item=wifi button=$button do=wifi-menu" 1 "wifi $button: the panel's own menu" || rc=1
                    fexpect "$M" '^toggle ' "$mm" 0 "wifi $button: no call to the menu service" || rc=1
                    # the menu closes with a second click on its item (the next item's press would close it too)
                    finput "$button" "$x" "$y"; sleep "$pause" ;;
                *)
                    if [[ -n ${MENU[$k]:-} ]]; then
                        fexpect "$M" "^toggle ${MENU[$k]} -> open at " "$mm" 1 "$k $button: ToggleAt ${MENU[$k]}" || rc=1
                        local at; at=$(tail -n +"$((mm + 1))" "$M" | grep -a "^toggle ${MENU[$k]} -> open at " | tail -1 | awk '{ print $6, $7 }')
                        # x = the item's centre (popupAnchor, Math.round), y = the bottom of the panel (47)
                        python3 - "$at" "$x" <<'PY' && echo "OK   $k $button: anchor ($at) = centre $x, y 47" || { echo "FAIL: $k $button: anchor ($at) vs centre $x"; rc=1; }
import sys
ax, ay = (float(v) for v in sys.argv[1].split()); cx = float(sys.argv[2])
sys.exit(0 if abs(ax - cx) <= 4 and ay == 47 else 1)
PY
                        menu_call Close; sleep 0.2
                    else echo "NOTE: $k has no expectation in this scenario"; fi ;;
            esac
        done <<<"$aim"
    # a middle click does nothing on any item: no press, no click, no action, nothing reaches a recorder
    local mm ma ms mk
    mm=$(wc -l <"$M"); ma=$(wc -l <"$A"); ms=$(wc -l <"$S"); mk=$(wc -l <"$K"); n=$(log_n)
    while read -r k x y; do finput middle "$x" "$y"; sleep 0.2; done <<<"$aim"
    sleep "$pause"
    expect_ev "$n" 'event=(press|click|action|unaccepted|dock-request|run-app) ' 0 'middle click on every item: nothing happens' || rc=1
    fexpect "$M" '.' "$mm" 0 'middle clicks: no menu call' || rc=1; fexpect "$A" '.' "$ma" 0 'middle clicks: no shortcut' || rc=1
    fexpect "$S" '.' "$ms" 0 'middle clicks: no process' || rc=1; fexpect "$K" 'member=switchToNextLayout' "$mk" 0 'middle clicks: no layout switch' || rc=1
    # a right click does nothing on the table's items (the stock context menu is step 2.5b)
    read -r k x y <<<"$(grep '^wifi ' <<<"$aim")"
    mm=$(wc -l <"$M"); ms=$(wc -l <"$S"); finput right "$x" "$y"; sleep "$pause"
    fexpect "$M" '.' "$mm" 0 'wifi right click: no menu call' || rc=1
    # wheel over audio: kmix increase / decrease, one call per event
    read -r k x y <<<"$(grep '^audio ' <<<"$aim")"
    ma=$(wc -l <"$A"); finput scroll "$x" "$y" -1; sleep "$pause"
    fexpect "$A" '^pressed kmix increase_volume$' "$ma" 1 'audio wheel up: kmix increase_volume' || rc=1
    ma=$(wc -l <"$A"); finput scroll "$x" "$y" 1; sleep "$pause"
    fexpect "$A" '^pressed kmix decrease_volume$' "$ma" 1 'audio wheel down: kmix decrease_volume' || rc=1
    # R-11 (review B1): the menu service hangs (SIGSTOP: owns org.sky.Menu, answers nothing). Weather click (ToggleAt, never answered), then the
    # apple (Close, never answered + invokeShortcut): the launcher invocation must reach the RECEIVER (the kglobalaccel recorder) in < 1 s.
    local MM="$PANEL_BENCH_DIR/menumon.log" t0 t1 ms
    kill -STOP "$menud_pid"; sleep 0.3
    mm=$(wc -l <"$MM"); ma=$(wc -l <"$A"); n=$(log_n)
    read -r k x y <<<"$(grep '^weather ' <<<"$aim")"; finput left "$x" "$y"; sleep 0.3
    read -r k x y <<<"$(grep '^apple ' <<<"$aim")"; t0=$(date +%s%N); finput left "$x" "$y"
    for ((i=0; i<20; ++i)); do [[ $(fcount "$A" '^pressed plasmashell activate application launcher$' "$ma") -ge 1 ]] && break; sleep .05; done
    t1=$(date +%s%N); ms=$(( (t1 - t0) / 1000000 ))
    if [[ $(fcount "$A" '^pressed plasmashell activate application launcher$' "$ma") == 1 && $ms -lt 1000 ]]; then
        echo "OK   hung menu service: the apple's launcher reached the receiver (kglobalaccel client) in $ms ms (< 1000, weather click before it, nothing answered)"
    else echo "FAIL: hung menu service: the launcher invocation did not reach the receiver in < 1 s (waited $ms ms, got $(fcount "$A" '^pressed plasmashell activate application launcher$' "$ma"))"; rc=1; fi
    fexpect "$MM" 'member=ToggleAt' "$mm" 1 'hung menu service: ToggleAt weather was sent (on the wire, never answered)' || rc=1
    fexpect "$MM" 'member=Close' "$mm" 1 'hung menu service: Close was sent (on the wire, never answered)' || rc=1
    # a third click on another item is answered at once too: the layout switch (KWin's keyboard service answers)
    mk=$(wc -l <"$K"); read -r k x y <<<"$(grep '^layout ' <<<"$aim")"; finput left "$x" "$y"
    fexpect "$K" 'member=switchToNextLayout' "$mk" 1 'hung menu service: the layout switch reaches KWin' || rc=1
    kill -CONT "$menud_pid"; sleep 0.5
    # the menu service gone (kill -9): a click is an action, its ToggleAt ends as an error (ServiceUnknown) and the fifo fallback writes ONE line
    # per click into the fifo (the receiver: a reader the scenario holds open); the apple's launcher still arrives
    kill -9 "$menud_pid" 2>/dev/null; wait "$menud_pid" 2>/dev/null
    local fifo="$XDG_RUNTIME_DIR/sky-menu.fifo"
    rm -f "$fifo"; mkfifo "$fifo"; : >"$PANEL_BENCH_DIR/fifo.log"
    # the reader stays open across writers (fd 7 is read-write, so `cat` never sees EOF between two clicks), as the menu daemon's reader thread does
    exec 7<>"$fifo"
    timeout 30 cat <&7 >>"$PANEL_BENCH_DIR/fifo.log" 2>&1 & local cat_pid=$!
    exec 7<&-
    sleep 0.3
    read -r k x y <<<"$(grep '^clock ' <<<"$aim")"
    n=$(log_n); finput left "$x" "$y"; sleep 1.5
    expect_ev "$n" 'event=action item=clock button=left do=menu menu=time' 1 'service gone: the click is still an action' || rc=1
    fexpect "$PANEL_BENCH_DIR/fifo.log" '^menu time [0-9]+ 47$' 0 1 'service gone: the fallback wrote its line into the fifo (receiver side)' || rc=1
    n=$(log_n); finput left "$x" "$y"; sleep 1.5
    expect_ev "$n" 'event=action item=clock button=left do=menu menu=time' 1 'service gone: the second click is answered too (no hang)' || rc=1
    fexpect "$PANEL_BENCH_DIR/fifo.log" '^menu time [0-9]+ 47$' 0 2 'service gone: one fallback line per click (2 clicks, 2 lines)' || rc=1
    ma=$(wc -l <"$A"); read -r k x y <<<"$(grep '^apple ' <<<"$aim")"; finput left "$x" "$y"
    fexpect "$A" '^pressed plasmashell activate application launcher$' "$ma" 1 'service gone: the apple still reaches the launcher (receiver side)' || rc=1
    kill "$cat_pid" "${menumon_pid:-0}" 2>/dev/null || :
    kill "${keyboard_pid:-0}" "${accel_pid:-0}" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
