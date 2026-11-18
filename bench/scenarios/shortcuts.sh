# parity: LIF-009
# parity: IND-024
# shortcuts (plan step 2.6, D-2): the panel owns the keys the three stock tray applets owned (Meta+Ctrl+Alt+F1/F2/F3 -> Wi-Fi, sound, power
# menus) as its OWN component `sky-panel` of the REAL org.kde.kglobalaccel (hosted by the bench KWin): the three actions are registered at
# start with the keys the service really gave (`event=shortcut-registered`, no `shortcut-conflict`), the component object exists at
# /component/sky_panel, and a press (the service's invokeShortcut on that component = what the key does) toggles the panel's own window AT
# THE ITEM: wifi-menu -> the Wi-Fi window (`do=wifi-menu`), audio-menu / power-menu -> the own audio / power menu (`do=own-menu`, the
# placed rect spans the item's centre); a second press closes it. Inside an open menu nothing is clicked (SAFETY: the audio menu holds
# the real volume, the power menu the real power mode). A clean stop (SIGTERM) sets the actions
# inactive without an error line. Stock-key conflicts and a service restart are not reproducible in the bench (no second owner; the KWin
# process IS the service) and stay unit tests of dbus/kglobalaccel.rs.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_pre_panel() {
    bus_has org.kde.kglobalaccel || { echo 'FAIL: the bench KWin does not host org.kde.kglobalaccel'; return 1; }
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n k x pause="${PANEL_RUST_INPUT_PAUSE:-0.6}" comp=/component/sky_panel
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    for k in wifi-menu audio-menu power-menu; do
        expect_ev 0 "event=shortcut-registered action=$k key=" 1 "$k registered with a key" || rc=1
    done
    expect_ev 0 'event=(shortcut-conflict|shortcut-register-failed|shortcut-component-path)' 0 'no conflict, no register failure, component path as computed' || rc=1
    local names; names=$(qdbus6 org.kde.kglobalaccel "$comp" org.kde.kglobalaccel.Component.shortcutNames 2>&1)
    echo "COMPONENT_SHORTCUTS=$(tr '\n' ' ' <<<"$names")"
    for k in wifi-menu audio-menu power-menu; do grep -qx "$k" <<<"$names" && echo "OK   service lists $k" || { echo "FAIL: $k not in the component"; rc=1; }; done
    declare -A ITEM=([wifi-menu]=wifi:wifi [audio-menu]=audio:audio [power-menu]=power:battery)   # action = menu:item
    for k in wifi-menu audio-menu power-menu; do
        local menu=${ITEM[$k]%%:*} item=${ITEM[$k]##*:}
        x=$(centre_of "$item"); [[ -n $x ]] || { echo "FAIL: no area for $item"; rc=1; continue; }
        # the bench has a seat only while a fake device is alive (the panel's own menus are grabbed on a seat): `hold` keeps one
        "$BENCH_FAKE" hold 900 900 4000 >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 & local hold_pid=$!; sleep 1
        n=$(log_n)
        qdbus6 org.kde.kglobalaccel "$comp" org.kde.kglobalaccel.Component.invokeShortcut "$k" >/dev/null 2>&1 || echo "NOTE: invokeShortcut $k returned an error"
        sleep "$pause"
        expect_ev "$n" "event=shortcut-pressed action=$k" 1 "$k: pressed" || rc=1
        if [[ $k == wifi-menu ]]; then
            # the network menu is the panel's own window since 11.11 (scenario wifi-menu): the key opens it, a second press closes it
            expect_ev "$n" 'event=action shortcut=wifi-menu do=wifi-menu' 1 'wifi-menu: the key toggles the panel own menu' || rc=1
            expect_ev "$n" 'event=wifi-menu state=open' 1 'wifi-menu: open' || rc=1
            n=$(log_n); qdbus6 org.kde.kglobalaccel "$comp" org.kde.kglobalaccel.Component.invokeShortcut "$k" >/dev/null 2>&1; sleep "$pause"
            expect_ev "$n" 'event=wifi-menu state=closed' 1 'wifi-menu: the second press closes it' || rc=1
            wait "$hold_pid" 2>/dev/null || :
            continue
        fi
        expect_ev "$n" "event=action shortcut=$k do=own-menu" 1 "$k: the key toggles the own $menu menu" || rc=1
        expect_ev "$n" 'event=own-menu state=placed ' 1 "$k: its window is placed" || rc=1
        under_item "$n" "$x" "$k: the $menu menu at the $item item" || rc=1
        n=$(log_n); qdbus6 org.kde.kglobalaccel "$comp" org.kde.kglobalaccel.Component.invokeShortcut "$k" >/dev/null 2>&1; sleep "$pause"
        expect_ev "$n" "event=action shortcut=$k do=own-menu" 1 "$k: the second press" || rc=1
        expect_ev "$n" 'event=popup-state json=.*centre[^:]*: null' 1 "$k: the second press closes it" || rc=1
        expect_ev "$n" 'event=own-menu state=placed ' 0 "$k: no new window" || rc=1
        wait "$hold_pid" 2>/dev/null || :   # one fake device at a time
    done
    # a clean stop: actions set inactive, no error line
    n=$(log_n); kill -TERM "$panel_pid"; wait "$panel_pid" 2>/dev/null; sleep 1
    expect_ev "$n" 'event=shortcut-inactive-failed' 0 'SIGTERM: setInactive without an error' || rc=1
    panel_pid=''
    # R-22: the owner rebinds wifi-menu in System Settings (= setShortcutKeys with NoAutoloading on the BENCH's own kglobalaccel, on the
    # private bus only); a restarted panel keeps that key (libplasma applies the key KGlobalAccel reports, applet.cpp:143) and the other
    # two keep their defaults
    local moved=486539316 moved_hex=0x1d000034 # Meta+Ctrl+Alt+F5
    local bus=${DBUS_SESSION_BUS_ADDRESS:-}
    [[ $bus == unix:path=/tmp/* ]] || { echo "FAIL: refusing to rebind: the session bus ($bus) is not the bench's"; return 1; }
    busctl --address="$bus" call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel setShortcutKeys 'asa(ai)u' \
        4 sky-panel wifi-menu 'Sky Panel' 'Open the Wi-Fi menu' 1 4 "$moved" 0 0 0 6 >"$PANEL_BENCH_DIR/rebind.out" 2>&1
    echo "REBIND_REPLY=$(cat "$PANEL_BENCH_DIR/rebind.out")"
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    expect_ev 0 "event=shortcut-registered action=wifi-menu key=$moved_hex default=" 1 'wifi-menu: the owner key survives the restart' || rc=1
    expect_ev 0 'event=shortcut-registered action=audio-menu key=0x1d000031$' 1 'audio-menu: default' || rc=1
    expect_ev 0 'event=shortcut-registered action=power-menu key=0x1d000032$' 1 'power-menu: default' || rc=1
    expect_ev 0 'event=(shortcut-conflict|shortcut-register-failed)' 0 'no conflict after the restart' || rc=1
    local held; held=$(busctl --address="$bus" call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel shortcutKeys 'as' 4 sky-panel wifi-menu '' '' 2>&1)
    echo "SERVICE_HOLDS_AFTER_RESTART=$held"
    grep -q "$moved" <<<"$held" && echo "OK   the service holds the moved key $moved" || { echo "FAIL: the service does not hold $moved"; rc=1; }
    kill -TERM "$panel_pid"; wait "$panel_pid" 2>/dev/null; panel_pid=''
    return "$rc"
}
