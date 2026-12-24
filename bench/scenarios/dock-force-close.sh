# dock-force-close (owner 24.12.2026: a program that does not answer "Close" is ended from the panel): real pointer events.
# A: one window; the right button on its slot opens the slot's menu, whose last entry "Force close" is chosen: the window's process
# is ended by SIGKILL, nothing is asked of the window. B: two windows; the list of the group, the right button on its first row opens
# the row's menu, "Force close" there ends the program of that window only.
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
# the last entry of a menu: its rows end 4 px above the bottom edge and are about 30 px high
last_entry() { ex=$((X + W / 2)); ey=$((Y + H - 18)); }
# killed <pid>: the child of this shell was ended by SIGKILL
killed() {
    local code
    wait "$1" 2>/dev/null; code=$?
    [[ $code == 137 ]]
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n X Y W H slot sx sy ex ey a b c pid_a pid_b pid_c left

    echo 'CASE A: the menu of a slot'
    start_window rust-bench-a; pid_a=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slot_position || return 1
    n=$(log_n); finput right "$sx" "$sy"; sleep 1
    expect_ev "$n" 'event=dock-win window=Menu state=open ' 1 'A: the right button opens the menu of the slot' || rc=1
    placed Menu "$n" || return 1
    last_entry
    n=$(log_n); finput left "$ex" "$ey"; sleep 2
    expect_ev "$n" 'event=dock-request action=force-close .* processes=[0-9]+$' 1 'A: one force-close request that names one process' || rc=1
    expect_ev "$n" 'event=dock-request action=close ' 0 'A: the window is not asked to close' || rc=1
    expect_ev "$n" 'event=dock-force-close-failed' 0 'A: the signal was sent' || rc=1
    if killed "$pid_a"; then echo 'OK   A: the process of the window was ended by SIGKILL'; else echo 'FAIL A: the process of the window was not ended by SIGKILL'; rc=1; fi
    a=$(kwin_has check-a rust-bench-a)
    if [[ $a =~ (^|[[:space:]])none$ ]]; then echo 'OK   A: KWin has no such window any more'; else echo "FAIL A: KWin still has the window: [$a]"; rc=1; fi

    echo 'CASE B: the menu of a row of the window list'
    finput move 700 600; sleep 1
    start_window rust-bench-b; pid_b=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    start_window rust-bench-c; pid_c=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slot_position || return 1
    n=$(log_n); finput move "$sx" "$sy"; finput hold "$sx" "$sy" 3000 & sleep .15
    for ((i=0; i<20; ++i)); do
        [[ $(ev_since "$n" | grep -aEc 'event=dock-win window=List state=open .* rows=2' || :) -ge 1 ]] && break
        sleep .05
    done
    expect_ev "$n" 'event=dock-win window=List state=open .* rows=2' 1 'B: the two-row list opened' || rc=1
    placed List "$n" || return 1
    n=$(log_n); finput right "$((X + 150))" "$((Y + 23))"; sleep 1
    expect_ev "$n" 'event=dock-win window=WindowMenu state=open ' 1 'B: the right button on a row opens its menu' || rc=1
    placed WindowMenu "$n" || return 1
    last_entry
    n=$(log_n); finput left "$ex" "$ey"; sleep 2
    expect_ev "$n" 'event=dock-request action=force-close .* processes=[0-9]+$' 1 'B: one force-close request that names one process' || rc=1
    expect_ev "$n" 'event=dock-request action=close ' 0 'B: no window is asked to close' || rc=1
    b=$(kwin_has check-b rust-bench-b); c=$(kwin_has check-c rust-bench-c)
    left=0
    [[ $b =~ (^|[[:space:]])there$ ]] && left=$((left + 1))
    [[ $c =~ (^|[[:space:]])there$ ]] && left=$((left + 1))
    if (( left == 1 )); then echo 'OK   B: one of the two windows is gone, the other one stays'; else echo "FAIL B: windows left: b=[$b] c=[$c]"; rc=1; fi
    if [[ $b =~ (^|[[:space:]])none$ ]]; then killed "$pid_b"; else killed "$pid_c"; fi
    if [[ $? == 0 ]]; then echo 'OK   B: the process of the row'"'"'s window was ended by SIGKILL'; else echo 'FAIL B: the process of the row'"'"'s window was not ended by SIGKILL'; rc=1; fi

    finput move 700 600; sleep 1
    kill "$pid_b" "$pid_c" 2>/dev/null
    return "$rc"
}
