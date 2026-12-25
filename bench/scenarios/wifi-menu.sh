# wifi-menu: the panel's own network menu (src/wayland/wifi_popup.rs) driven by real pointer and KEYBOARD input in the bench
# KWin, on a private "system" bus with a stand-in NetworkManager (lib/fake-nm.py) — the owner's network is never touched.
# Proves what a unit test cannot: while the menu (an xdg_popup of the panel's layer surface, no grab since 12.11.2026) is open
# the panel gets the keyboard (the key of a new network is typed in its row and reaches AddAndActivateConnection2 as a volatile trial profile), a saved
# network is activated by its exact objects, Escape and a click on another program's window close the menu (that window
# takes the keyboard: lib/input-probe.c stands in for it), the click that closed it does not reopen it, the next click does.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; export SKY_FIXED_TIME=1793805726.0; export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$PANEL_BENCH_DIR/system-bus"; }
scenario_pre_panel() {
    dbus-daemon --session --address="$DBUS_SYSTEM_BUS_ADDRESS" --nofork >"$PANEL_BENCH_DIR/system-bus.log" 2>&1 &
    local i; for ((i=0; i<50; ++i)); do [[ -S $PANEL_BENCH_DIR/system-bus ]] && break; sleep .1; done
    python3 "$here/lib/fake-nm.py" >"$PANEL_BENCH_DIR/fake-nm.log" 2>&1 &
    for ((i=0; i<50; ++i)); do grep -q 'fake-nm ready' "$PANEL_BENCH_DIR/fake-nm.log" 2>/dev/null && break; sleep .1; done
    grep -q 'fake-nm ready' "$PANEL_BENCH_DIR/fake-nm.log" || { echo 'FAIL: the NetworkManager stand-in did not start'; cat "$PANEL_BENCH_DIR/fake-nm.log"; return 1; }
    # the bench KWin owns org.kde.keyboard itself (P261): the panel's layout badge asks it
    for ((i=0; i<50; ++i)); do bus_has org.kde.keyboard && return 0; sleep .2; done
    echo 'FAIL: the bench KWin has no org.kde.keyboard'; return 1
}
nm_count() { grep -c -- "$1" "$PANEL_BENCH_DIR/fake-nm.log" || :; }
expect_nm() { local got; got=$(nm_count "$1"); if [[ $got == "$2" ]]; then echo "OK   $3 ($got x /$1/)"; else echo "FAIL $3: want $2 x /$1/, got $got"; sed 's/^/     /' "$PANEL_BENCH_DIR/fake-nm.log" | grep -v RequestScan | tail -8; return 1; fi; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n wx wy px py pause="${PANEL_RUST_INPUT_PAUSE:-0.7}"
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    read -r _ wx wy <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk '$1 == "wifi"')"
    [[ -n ${wx:-} ]] || { echo 'FAIL: no hit-table area for wifi'; return 1; }
    open_menu() { n=$(log_n); finput left "$wx" "$wy"; wait_ev "$n" 'event=wifi-menu state=placed' 1 5 || { echo "FAIL: the menu did not open ($1)"; return 1; }; sleep "$pause"; }
    # row <index>: the centre of the list's row (scene.rs: the list starts 62 px down, right under the tabs' row, its rows reach the whole width, a row is 36 px, 4 px apart, none of
    # the bench's networks is the one in use, whose row is taller)
    row() { echo "$(( px + 16 + 184 )) $(( py + 62 + $1 * 40 + 18 ))"; }

    # --- open: placed under the item, 6 px under the panel ---------------------------------------------------------------------------
    mark 'open'; open_menu first || return 1
    read -r px py <<<"$(ev_since 0 | sed -n 's/.*event=wifi-menu state=placed x=\([-0-9]*\) y=\([-0-9]*\).*/\1 \2/p' | tail -1)"
    echo "MENU at $px $py (wifi item at $wx $wy)"
    [[ $py == 53 ]] && echo 'OK   the menu hangs 6 px under the 47 px panel' || { echo "FAIL the menu's top is $py, want 53"; rc=1; }
    expect_ev 0 'event=underline item=wifi on=true' 1 'the item is underlined while its menu is open' || rc=1
    expect_ev 0 'event=underline item=wifi on=false' 0 'and stays underlined' || rc=1
    shotm wifi-menu-open
    # --- the refresh button (scene.rs: the 32x32 icon button in the tabs' row, left of the Wi-Fi switch, at 278..310 px
    # in and 16..48 px down; the fake's LastScan stays -1, so the scan runs for the whole 15 s wait) --------------
    mark 'refresh'; n=$(log_n)
    finput left $(( px + 294 )) $(( py + 32 )); sleep "$pause"
    expect_ev "$n" 'event=wifi-menu click=rescan' 1 'the refresh button is clicked' || rc=1
    shotm wifi-menu-refresh
    # --- a saved network: one click, the exact profile, device and access point --------------------------------------------------------
    mark 'saved network'; n=$(log_n)
    finput left $(row 0); sleep "$pause"
    expect_ev "$n" 'event=wifi-menu click=row:/org/freedesktop/NetworkManager/Settings/1' 1 'the click on the saved network is in the journal' || rc=1
    expect_nm 'ActivateConnection connection=/org/freedesktop/NetworkManager/Settings/1 device=/org/freedesktop/NetworkManager/Devices/1 ap=/org/freedesktop/NetworkManager/AccessPoint/1' 1 'NetworkManager got the exact profile, device and access point' || rc=1
    # --- a new secured network: its key is typed in its own line and sent with the connection ------------------------------------------
    mark 'new secured network'; n=$(log_n)
    finput left $(row 1); sleep "$pause"
    expect_ev "$n" 'event=wifi-menu click="?row:/42656e63682043616665%' 1 'the click on the new network' || rc=1
    expect_nm 'AddAndActivateConnection' 0 'nothing is sent before a key is typed' || rc=1
    finput key 48 18 49 46 35 25 30 31 31 2; sleep "$pause"     # b e n c h p a s s 1
    shotm wifi-menu-key
    finput key 28; sleep "$pause"                                # Enter
    expect_nm 'AddAndActivateConnection2 ssid=Bench Cafe key-mgmt=wpa-psk psk=benchpass1 device=/org/freedesktop/NetworkManager/Devices/1 ap=/org/freedesktop/NetworkManager/AccessPoint/2 persist=volatile' 1 'the typed key reached NetworkManager with the exact device and access point, as a trial profile (P388)' || rc=1
    [[ $(ev_since "$n" | grep -ac 'benchpass1') == 0 ]] && echo 'OK   the key is not in the journal' || { echo 'FAIL the key is in the journal'; rc=1; }
    # --- Escape closes ------------------------------------------------------------------------------------------------------------------
    mark 'escape'; n=$(log_n)
    finput key 1; sleep "$pause"
    expect_ev "$n" 'event=wifi-menu state=closed' 1 'Escape closes the menu' || rc=1
    expect_ev "$n" 'event=underline item=wifi on=false' 1 'the underline goes with the menu' || rc=1
    # --- a click elsewhere closes; the keyboard goes back -------------------------------------------------------------------------------
    # another program's window: KWin centres a new window on the empty screen (2057x1286 logical: 400x300 at 828..1228 x 493..793)
    input-probe 120 >"$PANEL_BENCH_DIR/probe.out" 2>"$PANEL_BENCH_DIR/probe.err" & local other=$!
    sleep 2
    mark 'click elsewhere'; open_menu second || return 1
    n=$(log_n); finput left 900 720; sleep "$pause"
    [[ $(grep -ac '^PROBE' "$PANEL_BENCH_DIR/probe.out") -ge 1 ]] && echo 'OK   the click landed on the other window' || { echo 'FAIL the click did not reach the other window (where did KWin place it?)'; rc=1; }
    expect_ev "$n" 'event=wifi-menu state=closed' 1 'a click on another window closes the menu' || rc=1
    # --- the item toggles: the click that closes does not reopen, the next one opens ----------------------------------------------------
    mark 'toggle'; open_menu third || return 1
    n=$(log_n); finput left "$wx" "$wy"; sleep "$pause"
    expect_ev "$n" 'event=wifi-menu state=closed' 1 'a click on the item closes the open menu' || rc=1
    expect_ev "$n" 'event=wifi-menu state=open' 0 'and that click does not open it again' || rc=1
    open_menu fourth || return 1
    # --- the key (kglobalaccel: no click, no fresh input serial): the menu opens, and still gets the keyboard ---------------------------
    # (the bench has a seat only while a fake device is alive: `hold` keeps one, as a real machine always has)
    mark 'shortcut'; finput key 1; sleep "$pause"; "$BENCH_FAKE" hold 900 900 6000 >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 & local holder=$!; sleep 1; n=$(log_n)
    qdbus6 org.kde.kglobalaccel /component/sky_panel org.kde.kglobalaccel.Component.invokeShortcut wifi-menu >/dev/null 2>&1 || echo 'NOTE: invokeShortcut returned an error'
    wait_ev "$n" 'event=wifi-menu state=placed' 1 5 && echo 'OK   the key opens the menu' || { echo 'FAIL the key did not open the menu'; rc=1; }
    sleep "$pause"; n=$(log_n); finput key 1; sleep "$pause"
    expect_ev "$n" 'event=wifi-menu state=closed' 1 'a menu opened by the key gets the keyboard (Escape closes it)' || rc=1
    wait "$holder" 2>/dev/null; sleep "$pause"
    open_menu fifth || return 1
    # --- the Bluetooth tab (no BlueZ on the private bus: the page offers to start the service) ------------------------------------------
    mark 'bluetooth tab'; n=$(log_n)
    finput left $(( px + 8 + 72 + 4 + 50 )) $(( py + 16 + 16 )); sleep "$pause"
    expect_ev "$n" 'event=wifi-menu click=tab:bluetooth' 1 'the Bluetooth tab is clicked' || rc=1
    shotm wifi-menu-bluetooth
    finput key 1; sleep "$pause"
    [[ $rc == 0 ]] || { echo '--- fake-nm.log'; grep -v RequestScan "$PANEL_BENCH_DIR/fake-nm.log" | tail -12; }
    kill "$other" 2>/dev/null || :
    return $rc
}
