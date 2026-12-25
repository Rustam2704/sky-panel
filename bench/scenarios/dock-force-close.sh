# dock-force-close (owner 24.12.2026: a program that does not answer "Close" is ended from the panel; 25.12: by a red button left
# of the close button of a row of the window list, not by a menu entry): real pointer and touch events.
# A: one window; the slot's row of buttons has no such button; the pointer opens the list, a click on the row's red button ends the window's
# process by SIGKILL, nothing is asked of the window. B: two windows; the button of the first row ends that window's program only,
# and the list stays with the other row. C: by touch; a held finger opens the list of the window that is left, a tap on the red
# button ends its program and the list goes with its last row. D: the button is an option of the dock (`force_close`, off by default;
# A to C run with it on): taken away while the panel runs, its place belongs to the row, and a click there activates the window.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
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
}
# the option, through the panel's own command line
force_close() { "$PANEL_BENCH_DIR/bin/sky-panel" set set "item.dock.force_close=$1" >>"$PANEL_BENCH_DIR/set.log" 2>&1 || { echo "FAIL: item.dock.force_close=$1 was not written"; tail -3 "$PANEL_BENCH_DIR/set.log"; return 1; }; }
scenario_pre_panel() { force_close true; }
kwin_has() {
    kwin_print "$1" 'var ws = workspace.windowList(); var r = "none";
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") { r = "there" } }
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
# placed <window> <log line n>: X Y W H of the window of the dock that was placed last after that line
placed() {
    local line
    line=$(ev_since "$2" | grep -a "event=dock-win window=$1 state=placed " | tail -1)
    read -r X Y W H <<<"$(sed -nE 's/.* state=placed x=(-?[0-9]+) y=(-?[0-9]+) size=([0-9]+)x([0-9]+).*/\1 \2 \3 \4/p' <<<"$line")"
    if [[ $X =~ ^-?[0-9]+$ && $H =~ ^[0-9]+$ ]]; then
        echo "OK   $1 placed at $X,$Y size ${W}x$H"
    else
        echo "FAIL $1 placement: no coordinates found"; return 1
    fi
}
# the middle of the red button and of the close button of row <i> of the list placed at X,Y (`dock_list.rs`: rows of 34 px at a 36 px
# step inside 6 px of padding; the buttons are 24 px squares at 238 and 270 px of the row)
kill_button() { ex=$((X + 6 + 238 + 12)); ey=$((Y + 6 + 36 * $1 + 17)); }
# hover_list <rows>: the pointer rests on the slot until the list of that many rows is up; n is the log line before it, resting the
# injector that keeps the pointer there for 4 s
hover_list() {
    n=$(log_n); finput move "$sx" "$sy"; finput hold "$sx" "$sy" 4000 & resting=$!; sleep .15
    for ((i=0; i<30; ++i)); do
        [[ $(ev_since "$n" | grep -aEc "event=dock-win window=List state=open .* rows=$1 " || :) -ge 1 ]] && break
        sleep .05
    done
}
# killed <pid>: the child of this shell was ended by SIGKILL
killed() {
    local code
    wait "$1" 2>/dev/null; code=$?
    [[ $code == 137 ]]
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n i X Y W H slot sx sy ex ey a b c d pid_a pid_b pid_c pid_d left last resting

    echo 'CASE A: the red button of the row of one window'
    start_window rust-bench-a; pid_a=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slot_position || return 1
    n=$(log_n); finput right "$sx" "$sy"; sleep 1
    expect_ev "$n" 'event=dock-win window=Menu state=open .* size=274x46 entries="New\|Unpin\|Close ALL"$' 1 'A: the buttons of the slot are New, the pin and Close ALL: none of them ends a program by force' || rc=1
    finput left 700 600; sleep 1
    hover_list 1
    expect_ev "$n" 'event=dock-win window=List state=open .* rows=1 held=no' 1 'A: the list of the one window opened for the pointer' || rc=1
    placed List "$n" || return 1
    shotm list-with-button
    kill_button 0
    n=$(log_n); finput left "$ex" "$ey"; sleep 2
    expect_ev "$n" 'event=dock-request action=force-close .* processes=[0-9]+$' 1 'A: one force-close request that names one process' || rc=1
    expect_ev "$n" 'event=dock-request action=(close|activate) ' 0 'A: the window is neither asked to close nor activated' || rc=1
    expect_ev "$n" 'event=dock-force-close-failed' 0 'A: the signal was sent' || rc=1
    if killed "$pid_a"; then echo 'OK   A: the process of the window was ended by SIGKILL'; else echo 'FAIL A: the process of the window was not ended by SIGKILL'; rc=1; fi
    a=$(kwin_has check-a rust-bench-a)
    if [[ $a =~ (^|[[:space:]])none$ ]]; then echo 'OK   A: KWin has no such window any more'; else echo "FAIL A: KWin still has the window: [$a]"; rc=1; fi
    wait "$resting"; finput move 700 600; sleep 1

    echo 'CASE B: the red button of one row of two'
    start_window rust-bench-b; pid_b=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    start_window rust-bench-c; pid_c=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slot_position || return 1
    hover_list 2
    expect_ev "$n" 'event=dock-win window=List state=open .* rows=2 ' 1 'B: the two-row list opened' || rc=1
    placed List "$n" || return 1
    kill_button 0
    n=$(log_n); finput left "$ex" "$ey"; sleep 2
    expect_ev "$n" 'event=dock-request action=force-close .* processes=[0-9]+$' 1 'B: one force-close request that names one process' || rc=1
    expect_ev "$n" 'event=dock-request action=(close|activate) ' 0 'B: no window is asked to close or activated' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 0 'B: the list stays with the row that is left' || rc=1
    b=$(kwin_has check-b rust-bench-b); c=$(kwin_has check-c rust-bench-c)
    left=0
    [[ $b =~ (^|[[:space:]])there$ ]] && left=$((left + 1))
    [[ $c =~ (^|[[:space:]])there$ ]] && left=$((left + 1))
    if (( left == 1 )); then echo 'OK   B: one of the two windows is gone, the other one stays'; else echo "FAIL B: windows left: b=[$b] c=[$c]"; rc=1; fi
    if [[ $b =~ (^|[[:space:]])none$ ]]; then killed "$pid_b"; last=$pid_c; else killed "$pid_c"; last=$pid_b; fi
    if [[ $? == 0 ]]; then echo 'OK   B: the process of the row'"'"'s window was ended by SIGKILL'; else echo 'FAIL B: the process of the row'"'"'s window was not ended by SIGKILL'; rc=1; fi
    wait "$resting"; finput move 700 600; sleep 1

    echo 'CASE C: by touch'
    slot_position || return 1
    n=$(log_n); finput tap "$sx" "$sy" 900; sleep 1
    expect_ev "$n" 'event=touch state=held ' 1 'C: the finger was held' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=open .* rows=1 held=yes' 1 'C: the held finger opened the list of the window that is left' || rc=1
    expect_ev "$n" 'event=dock-request ' 0 'C: lifting the held finger asks nothing of the window' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=closed' 0 'C: the list stays when the finger is lifted' || rc=1
    placed List "$n" || return 1
    kill_button 0
    n=$(log_n); finput tap "$ex" "$ey" 80; sleep 2
    expect_ev "$n" 'event=dock-request action=force-close .* processes=[0-9]+$' 1 'C: a tap on the red button asks to end one process' || rc=1
    if killed "$last"; then echo 'OK   C: the process of the window was ended by SIGKILL'; else echo 'FAIL C: the process of the window was not ended by SIGKILL'; rc=1; fi
    expect_ev "$n" 'event=dock-win window=List state=closed' 1 'C: the list went with its last row' || rc=1

    finput move 700 600; sleep 1

    echo 'CASE D: without the option'
    n=$(log_n); force_close false || rc=1
    wait_ev "$n" 'event=settings-applied ' 1 10 || :
    expect_ev "$n" 'event=settings-applied ' 1 'D: the panel took the setting while it runs' || rc=1
    start_window rust-bench-d; pid_d=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slot_position || return 1
    hover_list 1
    placed List "$n" || return 1
    shotm list-without-button
    kill_button 0
    n=$(log_n); finput left "$ex" "$ey"; sleep 2
    expect_ev "$n" 'event=dock-request action=force-close' 0 'D: no force-close request from the place where the red button was' || rc=1
    d=$(kwin_has check-d rust-bench-d)
    if [[ $d =~ (^|[[:space:]])there$ ]] && kill -0 "$pid_d" 2>/dev/null; then echo 'OK   D: the window and its process are there'; else echo "FAIL D: the window is gone: [$d]"; rc=1; fi
    wait "$resting"

    finput move 700 600; sleep 1
    kill "$pid_b" "$pid_c" "$pid_d" 2>/dev/null
    return "$rc"
}
