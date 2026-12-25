# osk-wifi-key: does text typed on the on-screen keyboard (sky-osk, the bench KWin's input method) reach the key field of the
# panel's network menu? Owner's decision 10 of 11.11: "check it on the bench, do not fix it blind". A measurement, so every
# step prints what was pressed and what the keyboard and the panel answered; PASS only when the key typed on the on-screen
# keyboard reached the stand-in NetworkManager.
# The bench KWin gets tablet mode forced on and sky-osk (built: rust/target/debug/sky-osk, or SKY_OSK_BIN) as its input method,
# started by KWin itself with --trace (names of protocol events only; nothing typed is logged). A reference client with a text
# field of its own toolkit (kwrite) is tried first: it tells whether this bench shows the keyboard at all.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/scenarios/wifi-menu.sh"      # the stand-in NetworkManager, its bus and the helpers; prepare and run are replaced below
scenario_prepare() {
    scene_fakes; export SKY_FIXED_TIME=1793805726.0; export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$PANEL_BENCH_DIR/system-bus"
    local osk=${SKY_OSK_BIN:-$repo/rust/target/debug/sky-osk}
    [[ -x $osk ]] || { echo "osk-wifi-key: no built sky-osk at $osk (cargo build -p sky-osk)" >&2; exit 2; }
    cp "$osk" "$PANEL_BENCH_DIR/bin/sky-osk"
    printf '#!/bin/sh\nexec "%s/bin/sky-osk" --trace 2>>"%s/osk.log"\n' "$PANEL_BENCH_DIR" "$PANEL_BENCH_DIR" >"$PANEL_BENCH_DIR/bin/sky-osk-logged"
    chmod +x "$PANEL_BENCH_DIR/bin/sky-osk-logged"
    mkdir -p "$XDG_DATA_HOME/applications"
    printf '[Desktop Entry]\nType=Application\nName=Sky On-Screen Keyboard\nExec=%s/bin/sky-osk-logged\nNoDisplay=true\nX-KDE-Wayland-VirtualKeyboard=true\n' \
        "$PANEL_BENCH_DIR" >"$XDG_DATA_HOME/applications/sky-osk.desktop"
    printf '[Wayland]\nInputMethod=%s\nVirtualKeyboardEnabled=true\n\n[Input]\nTabletMode=on\n' "$XDG_DATA_HOME/applications/sky-osk.desktop" >"$XDG_CONFIG_HOME/kwinrc"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n wx wy px py o pause="${PANEL_RUST_INPUT_PAUSE:-0.7}" osk="$PANEL_BENCH_DIR/osk.log"
    # logical screen 2057 x 1286 (2880x1800 at 1.4). sky-osk: the arrow is 76x46 at the bottom centre; the keyboard is 350 high
    # at the bottom, five rows of 70 (service row Esc..Right first, then q w e r t y u i o p at y 1006-1076); the last row ends
    # with Hide (75-85 %) and Enter (85-100 %).
    local ax=1028 ay=1263 qx=103 wkx=309 ky=1041 ex=1900 ey=1251
    osk_n() { wc -l <"$osk" 2>/dev/null || echo 0; }
    osk_since() { tail -n +"$(( $1 + 1 ))" "$osk" 2>/dev/null || :; }
    osk_has() { osk_since "$1" | grep -ac -- "$2" || :; }
    say() { if [[ $(osk_has "$1" "$2") -ge 1 ]]; then echo "YES  $3"; return 0; else echo "NO   $3"; return 1; fi; }
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    echo "TABLET_MODE(KWin)=$(timeout 3 qdbus6 org.kde.KWin /org/kde/KWin org.kde.KWin.TabletModeManager.tabletMode 2>&1)"
    echo '--- sky-osk since its start'; sed 's/^/     /' "$osk" 2>/dev/null | grep -av 'wl_shm format' | head -14
    [[ -s $osk ]] || { echo 'FAIL the bench KWin did not start sky-osk as its input method'; return 1; }

    # --- reference: a text field of Qt's own ---------------------------------------------------------------------------------------------
    mark 'reference'; o=$(osk_n)
    if command -v kwrite >/dev/null; then
        kwrite "$PANEL_BENCH_DIR/reference.txt" >"$PANEL_BENCH_DIR/kwrite.log" 2>&1 & local ref=$!
        sleep 5
        say "$o" 'zwp_input_method_v1 activate' 'reference: KWin activated the input method for the Qt editor' || :
        say "$o" 'surface create Arrow' 'reference: the keyboard showed its arrow' || :
        finput tap "$ax" "$ay"; sleep "$pause"
        say "$o" 'surface create Keyboard' 'reference: a tap on the arrow opened the keyboard' || :
        finput tap "$qx" "$ky"; sleep "$pause"; finput tap "$wkx" "$ky"; sleep "$pause"
        echo "     reference: commit_string sent $(osk_has "$o" 'commit_string') time(s) for 2 taps on letters"
        shotm osk-reference
        finput keyhold 100 29 31; sleep 1               # Ctrl+S: the editor writes what it holds
        echo "     reference: the Qt editor saved '$(cat "$PANEL_BENCH_DIR/reference.txt" 2>/dev/null)' (typed: qw)"
        kill "$ref" 2>/dev/null || :
    else
        echo 'NOTE no kwrite: the reference step is skipped'
    fi
    sleep 1

    # --- the panel's key field ------------------------------------------------------------------------------------------------------------
    read -r _ wx wy <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk '$1 == "wifi"')"
    [[ -n ${wx:-} ]] || { echo 'FAIL: no hit-table area for wifi'; return 1; }
    row() { echo "$(( px + 16 + 184 )) $(( py + 62 + $1 * 40 + 18 ))"; }
    mark 'menu'; n=$(log_n); finput tap "$wx" "$wy"
    wait_ev "$n" 'event=wifi-menu state=placed' 1 5 || { echo 'FAIL: the menu did not open by a tap'; return 1; }
    sleep "$pause"
    read -r px py <<<"$(ev_since 0 | sed -n 's/.*event=wifi-menu state=placed x=\([-0-9]*\) y=\([-0-9]*\).*/\1 \2/p' | tail -1)"
    mark 'key field'; n=$(log_n); o=$(osk_n)
    finput tap $(row 1); sleep 2
    expect_ev "$n" 'event=wifi-menu click="?row:/42656e63682043616665%' 1 'the tap on the new secured network (its key field is open)' || rc=1
    shotm osk-wifi-key-field
    local shown=1
    say "$o" 'zwp_input_method_v1 activate' 'key field: KWin activated the input method' || shown=0
    say "$o" 'surface create Arrow' 'key field: the keyboard showed its arrow' || shown=0
    echo '--- sky-osk since the tap on the key field'; osk_since "$o" | sed 's/^/     /' | head -12
    if [[ $shown == 1 ]]; then
        n=$(log_n)
        finput tap "$ax" "$ay"; sleep "$pause"
        say "$o" 'surface create Keyboard' 'key field: a tap on the arrow opened the keyboard' || :
        expect_ev "$n" 'event=wifi-menu state=closed' 0 'the menu stays open under the tap on the keyboard' || rc=1
        local i; for i in 1 2 3 4; do finput tap "$qx" "$ky"; sleep .3; finput tap "$wkx" "$ky"; sleep .3; done
        shotm osk-wifi-key-typed
        finput tap "$ex" "$ey"; sleep "$pause"
        expect_nm 'AddAndActivateConnection ssid=Bench Cafe key-mgmt=wpa-psk psk=qwqwqwqw' 1 'the key typed on the on-screen keyboard reached NetworkManager' || rc=1
    else
        echo 'RESULT-DETAIL the on-screen keyboard does not appear for the key field: nothing can be typed on it'
        rc=1
    fi
    return $rc
}
