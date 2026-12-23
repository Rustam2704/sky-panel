# dock-list-long (P475 P12-12): a program with more windows than the screen has room for. The list is as tall as the screen allows
# (whole rows, 8 px free at the end), the wheel moves it by rows, a click on the first visible row brings up THAT row's window.
# Screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-dock-list-long-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x480 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/state.sh"
P=rust-bench-pin; O=rust-bench-other; T=rust-bench-third
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications" id
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    for id in "$O" "$T"; do
        printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=application-x-executable\nExec=true\n' "$id" >"$apps/$id.desktop"
    done
    printf '[Desktop Entry]\nType=Application\nName=Bench Pin\nIcon=application-x-executable\nExec=true\nStartupWMClass=%s\n' "$BENCH_WINDOW_APP" >"$apps/$P.desktop"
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
hold_at() {
    finput hold "$1" "$2" "$3" &
    sleep .15
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n X Y slot sx sy i h active count=14 out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-dock-list-long-out}
    mkdir -p "$out"

    echo "STEP 1: $count windows of one program"
    for ((i=1; i<=count; ++i)); do start_window "rust-bench-$i"; sleep .6; done
    sleep 1

    echo 'STEP 2: the list is no taller than the screen'
    slot_position || return 1
    n=$(log_n); finput move "$sx" "$sy"; hold_at "$sx" "$sy" 4000
    for ((i=0; i<40; ++i)); do
        [[ $(ev_since "$n" | grep -aEc 'event=dock-win window=List state=placed' || :) -ge 1 ]] && break
        sleep .05
    done
    expect_ev "$n" "event=dock-win window=List state=open .* rows=$count" 1 'step 2: the list knows every window' || rc=1
    placed_position || return 1
    h=$(ev_since "$n" | grep -a 'event=dock-win window=List state=placed ' | tail -1 | sed -nE 's/.* size=[0-9]+x([0-9]+).*/\1/p')
    if [[ $h =~ ^[0-9]+$ ]] && (( Y + h <= 480 - 8 && (h - 46) % 36 == 0 && h < 46 + 36 * (count - 1) )); then echo "OK   step 2: $h px of whole rows from $Y: ends inside the screen"
    else echo "FAIL step 2: the list is '$h' px high from $Y on a screen of 480"; rc=1; fi
    shotm L1-top

    echo 'STEP 3: two wheel steps, a click on the first visible row: the third window comes up'
    n=$(log_n); hold_at "$((X + 150))" "$((Y + 23))" 5000
    finput scroll "$((X + 150))" "$((Y + 23))" 1; finput scroll "$((X + 150))" "$((Y + 23))" 1; sleep .5
    shotm L2-scrolled
    finput left "$((X + 150))" "$((Y + 23))"; sleep 1.5
    expect_ev "$n" 'event=dock-request action=activate ' 1 'step 3: one activate request' || rc=1
    active=$(kwin_print active 'print("@TAG@ " + (workspace.activeWindow ? workspace.activeWindow.caption : "none"))')
    if [[ $active == *rust-bench-3 ]]; then echo 'OK   step 3: the third window is active'; else echo "FAIL step 3: active is [$active], not rust-bench-3"; rc=1; fi
    for i in L1-top L2-scrolled; do cp "$PANEL_BENCH_DIR/$i.png" "$out/$i.png" || rc=1; done
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
