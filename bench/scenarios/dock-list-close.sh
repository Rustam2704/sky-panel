# dock-list-close (owner 16.11: closing a window with the close button of the dock's window list must not close the list; b535434c):
# real pointer events on the list of a group. A: three windows; the FIRST row closed (the group's first window: the top-level row keeps
# its identity), then the LAST row closed (the window keeps its height while the pointer rests where the row was), the pointer back on
# the rows (the window takes the list's size), the last window closed (the list goes). B: two windows, the last row closed, the pointer
# leaves (the list hides). Screenshots A3/A4/A5 go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-dock-list-close-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
APP=${PANEL_RUST_DOCK_APP:-org.qt-project.qml6}
P=rust-bench-pin; O=rust-bench-other; T=rust-bench-third
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications" id
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    for id in "$O" "$T"; do
        printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=application-x-executable\nExec=true\n' "$id" >"$apps/$id.desktop"
    done
    printf '[Desktop Entry]\nType=Application\nName=Bench Pin\nIcon=application-x-executable\nExec=true\nStartupWMClass=%s\n' "$APP" >"$apps/$P.desktop"
    printf '%s\n' "[\"applications:$P.desktop\",\"applications:$O.desktop\",\"applications:$T.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    export SKY_DUMP_DOCK="$PANEL_BENCH_DIR/dock-dump.json"
    rm -f "$SKY_DUMP_DOCK"
}
kwin_do() {
    kwin_print "$1" 'var ws = workspace.windowList(); var r = "none";
for (var i = 0; i < ws.length; i++) { var w = ws[i]; if (w.caption == "'"$2"'") { '"$3"'; r = "done" } }
print("@TAG@ " + r)'
}
slot_position() {
    local line
    # the pinned application is row 0 of the model, and row 0 is the RIGHTMOST slot (the hit areas go left to right): the last dock area
    line=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^dock-' | tail -1)
    read -r slot sx sy <<<"$line"
    if [[ $slot == dock-* && $sx =~ ^[0-9]+([.][0-9]+)?$ && $sy =~ ^[0-9]+([.][0-9]+)?$ ]]; then
        echo "OK   dock slot: $slot at $sx,$sy"
    else
        echo 'FAIL dock slot: no dock area found'; return 1
    fi
}
placed_position() {
    local line
    line=$(grep -a 'event=dock-win window=List state=placed ' "$PANEL_LOG" | tail -1)
    read -r X Y <<<"$(sed -nE 's/.* state=placed x=([0-9]+) y=([0-9]+) .*/\1 \2/p' <<<"$line")"
    if [[ $X =~ ^[0-9]+$ && $Y =~ ^[0-9]+$ ]]; then
        echo "OK   list placed at $X,$Y"
    else
        echo 'FAIL list placement: no coordinates found'; return 1
    fi
}
expect_at_least_one() {
    local got
    got=$(ev_since "$1" | grep -aEc -- "$2" || :)
    if (( got >= 1 )); then echo "OK   $3 ($got x /$2/)"; else
        echo "FAIL $3: want at least 1 x /$2/, got $got"
        ev_since "$1" | head -30 | sed 's/^/     /'
        return 1
    fi
}
hold_at() {
    finput hold "$1" "$2" "$3" &
    sleep .15
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n X Y slot sx sy a b c out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-dock-list-close-out}
    mkdir -p "$out"

    echo 'STEP 1: start three windows'
    start_window rust-bench-a; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    start_window rust-bench-b; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    start_window rust-bench-c; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    echo 'OK   step 1: three windows started and settled'

    echo 'STEP 2: open the three-row list'
    slot_position || return 1
    n=$(log_n); finput move "$sx" "$sy"; hold_at "$sx" "$sy" 3000
    for ((i=0; i<20; ++i)); do
        [[ $(ev_since "$n" | grep -aEc 'event=dock-win window=List state=open .* rows=3' || :) -ge 1 ]] && break
        sleep .05
    done
    expect_ev "$n" 'event=dock-win window=List state=open .* rows=3' 1 'step 2: three-row list opened within 1 s' || rc=1
    placed_position || return 1

    echo 'STEP 3: close the first row'
    n=$(log_n); hold_at "$((X + 288))" "$((Y + 23))" 5000; finput left "$((X + 288))" "$((Y + 23))"; sleep 2
    expect_ev "$n" 'event=dock-request action=close ' 1 'step 3: one close request' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 0 'step 3: list stays open' || rc=1
    expect_at_least_one "$n" 'event=dock-win window=List state=placed .* size=312x82' 'step 3: list becomes two rows high' || rc=1
    a=$(kwin_do check-a rust-bench-a ''); b=$(kwin_do check-b rust-bench-b ''); c=$(kwin_do check-c rust-bench-c '')
    if [[ $a =~ (^|[[:space:]])none$ && $b =~ (^|[[:space:]])done$ && $c =~ (^|[[:space:]])done$ ]]; then
        echo 'OK   step 3: KWin has b and c, and a is gone'
    else
        echo "FAIL step 3: KWin windows: a=[$a] b=[$b] c=[$c]"; rc=1
    fi
    shotm A3-first-row-closed

    echo 'STEP 4: close the last row while holding its former position'
    n=$(log_n); hold_at "$((X + 288))" "$((Y + 59))" 5000; finput left "$((X + 288))" "$((Y + 59))"; sleep 2
    expect_ev "$n" 'event=dock-request action=close ' 1 'step 4: one close request' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 0 'step 4: list stays open' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=placed .* size=312x46' 0 'step 4: list retains its height under the pointer' || rc=1
    shotm A4-last-row-closed

    echo 'STEP 5: move onto the remaining row'
    n=$(log_n); finput move "$((X + 150))" "$((Y + 23))"; hold_at "$((X + 150))" "$((Y + 23))" 3000; sleep 1
    expect_at_least_one "$n" 'event=dock-win window=List state=placed .* size=312x46' 'step 5: list shrinks to one row' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 0 'step 5: list stays open' || rc=1
    shotm A5-settled

    echo 'STEP 6: close the final window'
    n=$(log_n); hold_at "$((X + 288))" "$((Y + 23))" 5000; finput left "$((X + 288))" "$((Y + 23))"; sleep 2
    expect_ev "$n" 'event=dock-request action=close ' 1 'step 6: one close request' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 1 'step 6: empty list closes' || rc=1

    echo 'STEP 7: open a two-row list'
    finput move 700 600; sleep 1
    start_window rust-bench-d; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    start_window rust-bench-e; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slot_position || return 1
    n=$(log_n); finput move "$sx" "$sy"; hold_at "$sx" "$sy" 3000
    for ((i=0; i<20; ++i)); do
        [[ $(ev_since "$n" | grep -aEc 'event=dock-win window=List state=open .* rows=2' || :) -ge 1 ]] && break
        sleep .05
    done
    expect_ev "$n" 'event=dock-win window=List state=open .* rows=2' 1 'step 7: two-row list opened within 1 s' || rc=1
    placed_position || return 1

    echo 'STEP 8: close the last row'
    n=$(log_n); hold_at "$((X + 288))" "$((Y + 59))" 5000; finput left "$((X + 288))" "$((Y + 59))"; sleep 2
    expect_ev "$n" 'event=dock-request action=close ' 1 'step 8: one close request' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 0 'step 8: list stays open' || rc=1

    echo 'STEP 9: leave the slot and list'
    n=$(log_n); finput move 700 600; sleep 1
    expect_ev "$n" 'event=dock-win window=List state=closed' 1 'step 9: list hides after pointer leaves' || rc=1

    echo 'STEP 10: close the remaining window'
    a=$(kwin_do cleanup-d rust-bench-d 'w.closeWindow()')
    if [[ $a =~ (^|[[:space:]])done$ ]]; then
        echo 'OK   step 10: KWin close requested for d'
    else
        echo "FAIL step 10: KWin did not find d: [$a]"; rc=1
    fi
    local name
    for name in A3-first-row-closed A4-last-row-closed A5-settled; do
        if cp "$PANEL_BENCH_DIR/$name.png" "$out/$name.png"; then
            echo "OK   screenshot copied: $name.png"
        else
            echo "FAIL screenshot copy: $name.png"; rc=1
        fi
    done
    return "$rc"
}
