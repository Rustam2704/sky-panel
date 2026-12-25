# dock-bar (owner 25.12.2026: "the menu of an icon fits one row: a plus and New, the pin as a button that is lit while the program is
# pinned, Close ALL with a red cross; the same row for the right button and under the windows of the list a finger opened"): real
# pointer and touch events on the REAL sky-panel in the bench KWin.
# A: the right button on a launcher without a window: a row of two buttons, a press beside it ends it. B: the right button on a
# program with two windows: three buttons; the pin unpins the program, its next press pins it again (the list of launchers follows
# both times), Close ALL asks both windows to close and they go. C: the list the pointer opens has its rows only. D: the list a held
# finger opens has the row of buttons under its window: a tap on the pin unpins, a tap on Close ALL closes the window and the list.
# E: New of the launcher starts its program (the last case: a program that is starting is a running one to the dock until its
# start is given up, and its slot would be taken for the slot with windows).
# Screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-dock-bar-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/state.sh"
P=rust-bench-pin; O=rust-bench-other
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications"
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=application-x-executable\nExec=true\n' "$O" >"$apps/$O.desktop"
    printf '[Desktop Entry]\nType=Application\nName=Bench Pin\nIcon=application-x-executable\nExec=true\nStartupWMClass=%s\n' "$BENCH_WINDOW_APP" >"$apps/$P.desktop"
    printf '%s\n' "[\"applications:$P.desktop\",\"applications:$O.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
}
kwin_has() {
    kwin_print "$1" 'var ws = workspace.windowList(); var r = "none";
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") { r = "there" } }
print("@TAG@ " + r)'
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
# cell <new|pin|close>: ex,ey the centre of a named button in the last placed window.
# The bar starts 6 px from the left and bottom. Close reaches the right edge of
# either popup or held list, 6 px from its window's edge.
cell() {
    read -r ex ey <<<"$(awk -v x="$X" -v y="$Y" -v w="$W" -v h="$H" -v button="$1" 'BEGIN {
        if (button == "new") cx = 6 + 80 / 2;
        else if (button == "pin") cx = 6 + 80 + 6 + 40 / 2;
        else if (button == "close") cx = w - 6 - 120 / 2;
        else exit 1;
        printf "%.0f %.0f", x + cx, y + h - 6 - 34 / 2;
    }')"
}
# menu_of <launcher|window>: the right button on the slots of the dock in turn, until the menu of a slot of that kind is open (the
# menu of a slot that has windows ends with Close ALL): sx,sy the slot, n the log line before the press, X Y W H the menu. The
# place of a program in the dock changes when it is pinned or unpinned, so the slot is found by what its menu offers.
menu_of() {
    local name x y opened all
    while read -r name x y; do
        n=$(log_n); finput right "$x" "$y"; sleep 1
        opened=$(ev_since "$n" | grep -aEc 'event=dock-win window=Menu state=open ' || :)
        all=$(ev_since "$n" | grep -aEc 'event=dock-win window=Menu state=open .*Close ALL"$' || :)
        if [[ $opened == 1 && ( ( $1 == window && $all == 1 ) || ( $1 == launcher && $all == 0 ) ) ]]; then
            sx=$x; sy=$y
            echo "OK   the menu of a $1 is open on $name at $sx,$sy"
            placed Menu "$n"; return
        fi
        finput left 700 600; sleep 1
    done < <(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^dock-')
    echo "FAIL no slot of a $1 has a menu"; return 1
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n m i X Y W H sx sy ex ey a b c pid_a pid_b pid_c resting out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-dock-bar-out}
    local own='event=launchers-model origin=own .* entries=' lo="applications:$O.desktop" lp="applications:$P.desktop"
    local menu='event=dock-win window=Menu state=open .* size=274x46 entries=' list='event=dock-win window=List state=open .* size='
    mkdir -p "$out"
    sleep "${PANEL_RUST_SCENE_SETTLE:-4}"
    start_window rust-bench-a; pid_a=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    start_window rust-bench-b; pid_b=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"

    echo 'CASE A: the right button on a launcher without a window'
    menu_of launcher || return 1
    expect_ev "$n" "${menu/274x46/138x46}\"New\\|Unpin\"\$" 1 'A: one row of two buttons: New and the pin' || rc=1
    shotm bar-launcher
    m=$(log_n); finput left 700 600; sleep 1
    expect_ev "$m" 'event=dock-win window=Menu state=closed' 1 'A: a press beside the row ends it' || rc=1
    expect_ev "$m" 'event=(dock-request|launchers-model) ' 0 'A: and does nothing else' || rc=1

    echo 'CASE B: the right button on a program with two windows'
    menu_of window || return 1
    expect_ev "$n" "$menu\"New\\|Unpin\\|Close ALL\"\$" 1 'B: one row of three buttons' || rc=1
    shotm bar-pinned
    cell pin
    m=$(log_n); finput left "$ex" "$ey"; sleep 1.5
    expect_ev "$m" "$own\"?$lo\"? " 1 'B: the pin unpins the program' || rc=1
    expect_ev "$m" 'event=dock-request ' 0 'B: nothing is asked of its windows' || rc=1
    expect_ev "$m" 'event=dock-win window=Menu state=closed' 1 'B: and the row goes' || rc=1
    finput move 700 600; sleep 1
    menu_of window || return 1
    expect_ev "$n" "$menu\"New\\|Pin\\|Close ALL\"\$" 1 'B: the row of a program that is not pinned' || rc=1
    shotm bar-unpinned
    cell pin
    m=$(log_n); finput left "$ex" "$ey"; sleep 1.5
    expect_ev "$m" "$own\"$lo\\|$lp\" " 1 'B: the next press of the pin pins the program again' || rc=1
    finput move 700 600; sleep 1
    menu_of window || return 1
    expect_ev "$n" "$menu\"New\\|Unpin\\|Close ALL\"\$" 1 'B: and its row says so' || rc=1
    cell close
    m=$(log_n); finput left "$ex" "$ey"; sleep 2
    expect_ev "$m" 'event=dock-request action=close windows="?[^|" ]+\|[^|" ]+"?$' 1 'B: Close ALL asks both windows to close' || rc=1
    expect_ev "$m" 'event=dock-request action=force-close' 0 'B: nothing is ended by force' || rc=1
    a=$(kwin_has check-a rust-bench-a); b=$(kwin_has check-b rust-bench-b)
    if [[ $a =~ (^|[[:space:]])none$ && $b =~ (^|[[:space:]])none$ ]]; then echo 'OK   B: both windows are gone'; else echo "FAIL B: windows left: a=[$a] b=[$b]"; rc=1; fi
    finput move 700 600; sleep 1

    echo 'CASE C: the list the pointer opens'
    start_window rust-bench-c; pid_c=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    menu_of window || return 1
    finput left 700 600; sleep 1
    n=$(log_n); finput move "$sx" "$sy"; finput hold "$sx" "$sy" 3000 & resting=$!
    for ((i=0; i<40; ++i)); do
        [[ $(ev_since "$n" | grep -aEc 'event=dock-win window=List state=open ' || :) -ge 1 ]] && break
        sleep .05
    done
    expect_ev "$n" "${list}312x46 rows=1 held=no" 1 'C: the rows only: no buttons under them' || rc=1
    wait "$resting"
    placed List "$n" || return 1
    m=$(log_n); finput right "$((X + 150))" "$((Y + 23))"; sleep 1
    expect_ev "$m" 'event=dock-win window=[A-Za-z]+ state=open' 0 'C: the right button on a row opens nothing' || rc=1
    expect_ev "$m" 'event=dock-request ' 0 'C: the right button on a row asks nothing' || rc=1
    expect_ev "$m" 'event=dock-win window=List state=closed' 0 'C: the list stays open' || rc=1
    finput move 700 600; sleep 1.5

    echo 'CASE D: the list a held finger opens'
    n=$(log_n); finput tap "$sx" "$sy" 900; sleep 1
    expect_ev "$n" "${list}312x89 rows=1 held=yes" 1 'D: the row of buttons is under the window' || rc=1
    placed List "$n" || return 1
    shotm bar-held
    cell pin
    m=$(log_n); finput tap "$ex" "$ey" 80; sleep 1.5
    expect_ev "$m" 'event=dock-bar action=Unpin ' 1 'D: a tap on the pin' || rc=1
    expect_ev "$m" "$own\"?$lo\"? " 1 'D: unpins the program' || rc=1
    expect_ev "$m" 'event=dock-request ' 0 'D: nothing is asked of the window' || rc=1
    menu_of window || return 1
    expect_ev "$n" "$menu\"New\\|Pin\\|Close ALL\"\$" 1 'D: the program is not pinned now' || rc=1
    finput left 700 600; sleep 1
    n=$(log_n); finput tap "$sx" "$sy" 900; sleep 1
    expect_ev "$n" "${list}312x89 rows=1 held=yes" 1 'D: its list has the row of buttons too' || rc=1
    placed List "$n" || return 1
    shotm bar-held-unpinned
    cell close
    m=$(log_n); finput tap "$ex" "$ey" 80; sleep 2
    expect_ev "$m" 'event=dock-bar action="?Close ALL"? ' 1 'D: a tap on Close ALL' || rc=1
    expect_ev "$m" 'event=dock-request action=close windows=[^|]+$' 1 'D: asks the one window to close' || rc=1
    expect_ev "$m" 'event=dock-win window=List state=closed' 1 'D: the list goes' || rc=1
    c=$(kwin_has check-c rust-bench-c)
    if [[ $c =~ (^|[[:space:]])none$ ]]; then echo 'OK   D: the window is gone'; else echo "FAIL D: the window is left: [$c]"; rc=1; fi

    echo 'CASE E: New of the launcher'
    menu_of launcher || return 1
    expect_ev "$n" "${menu/274x46/138x46}\"New\\|Unpin\"\$" 1 'E: the row of the launcher that is left' || rc=1
    cell new
    m=$(log_n); finput left "$ex" "$ey"; sleep 1
    expect_ev "$m" "event=dock-request action=new-instance url=$lo" 1 'E: New starts the program' || rc=1
    expect_ev "$m" 'event=dock-win window=Menu state=closed' 1 'E: and the row goes' || rc=1

    expect_ev 0 'event=dock-win window=[A-Za-z]+ state=open-failed' 0 'no window of the dock failed to open' || rc=1
    for i in bar-launcher bar-pinned bar-unpinned bar-held bar-held-unpinned; do cp "$PANEL_BENCH_DIR/$i.png" "$out/$i.png" || rc=1; done
    panel_alive || { echo PANEL_DEAD; rc=1; }
    kill "$pid_a" "$pid_b" "$pid_c" 2>/dev/null
    return "$rc"
}
