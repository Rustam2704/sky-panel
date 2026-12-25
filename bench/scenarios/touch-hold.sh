# touch-hold (owner 25.12.2026: "a finger pressed and held on the panel opens nothing: neither the menu nor the list of an icon's
# windows"): real touch events on the REAL sky-panel in the bench KWin.
# A finger that rests for half a second is the right button of touch. A: on an empty place of the bar it opens the panel's menu, and
# a tap on the menu's entry runs it. B: on an item it opens the same menu and the item is not clicked. C: on a launcher without a
# window it opens the row of buttons of the slot. D: on a slot with a window it opens the list of the slot's windows with that row
# under them (its buttons are pressed in `dock-bar`), and the list stays when the finger is lifted. E: a tap on a row activates the
# window and ends the list. F: a tap on another program ends the list. G: a tap on the bar ends the list. H: a short tap still
# clicks. I: a finger that moves is not held. J: a finger still drags an icon of the dock to another place.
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
# slots: the pinned application is row 0 of the model, and row 0 is the RIGHTMOST slot: px,py the slot with the window, ox,oy the
# launcher that has none
slots() {
    local areas
    areas=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^dock-')
    read -r _ px py <<<"$(tail -1 <<<"$areas")"
    read -r _ ox oy <<<"$(head -1 <<<"$areas")"
    if [[ $px =~ ^[0-9]+([.][0-9]+)?$ && $ox =~ ^[0-9]+([.][0-9]+)?$ && $px != "$ox" ]]; then
        echo "OK   dock slots: the window's at $px,$py, the launcher's at $ox,$oy"
    else
        echo "FAIL dock slots: [$areas]"; return 1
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
# hold <x> <y>: a finger rests there for 0.9 s and is lifted; n is the log line before it
hold() { n=$(log_n); finput tap "$1" "$2" 900; sleep 1; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n m X Y W H px py ox oy bx by kx ky mx my pid
    sleep "${PANEL_RUST_SCENE_SETTLE:-4}"
    read -r bx by <<<"$(python3 "$here/lib/hitaim.py" blank "$PANEL_LOG" Virtual-0)"
    read -r _ kx ky <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep -E '^clock ')"
    [[ -n ${bx:-} && -n ${kx:-} ]] || { echo "FAIL aim: blank=[${bx:-}] clock=[${kx:-}]"; return 1; }
    echo "OK   aim: blank $bx,$by clock $kx,$ky"

    echo 'CASE A: an empty place of the bar'
    hold "$bx" "$by"
    expect_ev "$n" 'event=touch state=held ' 1 'A: the finger was held' || rc=1
    expect_ev "$n" 'event=menu state=open ' 1 'A: the menu of the panel opened' || rc=1
    expect_ev "$n" 'event=menu state=closed' 0 'A: the menu stays when the finger is lifted' || rc=1
    read -r mx my <<<"$(ev_since "$n" | sed -nE 's/.*event=menu state=placed x=(-?[0-9]+) y=(-?[0-9]+) size=([0-9]+)x([0-9]+).*/\1 \2 \3 \4/p' | tail -1 | awk '{ print $1 + $3 / 2, $2 + $4 / 2 }')"
    [[ -n ${mx:-} ]] || { echo 'FAIL A: the menu was not placed'; return 1; }
    m=$(log_n); finput tap "$mx" "$my" 80; sleep 1.5
    expect_ev "$m" 'event=settings-open source=context-menu' 1 'A: a tap on the entry of the menu runs it' || rc=1
    expect_ev "$m" 'event=menu state=closed' 1 'A: the menu closed after its entry' || rc=1
    pkill -f '[s]ky-panel settings' 2>/dev/null || :

    echo 'CASE B: an item of the bar'
    hold "$kx" "$ky"
    expect_ev "$n" 'event=touch state=held ' 1 'B: the finger was held' || rc=1
    expect_ev "$n" 'event=menu state=open ' 1 'B: the menu of the panel opened' || rc=1
    expect_ev "$n" 'event=click item=clock ' 0 'B: the item was not clicked' || rc=1
    m=$(log_n); finput tap 700 600 80; sleep 1
    expect_ev "$m" 'event=menu state=done' 1 'B: a tap on another program ends the menu' || rc=1

    echo 'CASE C: a launcher without a window'
    slots || return 1
    hold "$ox" "$oy"
    expect_ev "$n" 'event=touch state=held ' 1 'C: the finger was held' || rc=1
    expect_ev "$n" 'event=dock-win window=Menu state=open .* size=138x46 entries="New\|Unpin"$' 1 'C: the row of buttons of the slot opened' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=open' 0 'C: no list of no windows' || rc=1
    expect_ev "$n" 'event=dock-request ' 0 'C: nothing was started' || rc=1
    m=$(log_n); finput tap "$bx" "$by" 80; sleep 1
    expect_ev "$m" 'event=dock-win window=Menu state=closed' 1 'C: a tap on the bar closes the menu' || rc=1
    expect_ev "$m" 'event=menu state=open' 0 'C: and opens nothing' || rc=1

    echo 'CASE D: a slot with a window'
    start_window rust-bench-a; pid=$win_pid; sleep "${PANEL_RUST_DOCK_SETTLE:-1.5}"
    slots || return 1
    hold "$px" "$py"
    expect_ev "$n" 'event=touch state=held ' 1 'D: the finger was held' || rc=1
    expect_ev "$n" 'event=dock-hold ' 1 'D: the slot was held' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=open .* size=312x89 rows=1 held=yes' 1 'D: the list of the window opened, the row of buttons under it' || rc=1
    expect_ev "$n" 'event=dock-win window=Menu state=open' 0 'D: the menu of the slot did not' || rc=1
    expect_ev "$n" 'event=dock-request ' 0 'D: lifting the finger asked nothing of the window' || rc=1
    expect_ev "$n" 'event=dock-win window=List state=(closed|done)' 0 'D: the list stays when the finger is lifted' || rc=1
    placed List "$n" || return 1
    shotm touch-hold-list

    echo 'CASE E: a tap on a row'
    m=$(log_n); finput tap "$((X + 100))" "$((Y + 23))" 80; sleep 1
    expect_ev "$m" 'event=dock-request action=activate ' 1 'E: the window of the row is activated' || rc=1
    expect_ev "$m" 'event=dock-win window=List state=closed' 1 'E: the list closed' || rc=1

    echo 'CASE F: a tap on another program'
    hold "$px" "$py"
    expect_ev "$n" 'event=dock-win window=List state=open .* held=yes' 1 'F: the list opened again' || rc=1
    m=$(log_n); finput tap 700 600 80; sleep 1
    expect_ev "$m" 'event=dock-win window=List state=closed' 1 'F: the compositor ended the list' || rc=1
    expect_ev "$m" 'event=dock-request ' 0 'F: nothing was asked of the window' || rc=1

    echo 'CASE G: a tap on the bar'
    hold "$px" "$py"
    expect_ev "$n" 'event=dock-win window=List state=open .* held=yes' 1 'G: the list opened again' || rc=1
    m=$(log_n); finput tap "$bx" "$by" 80; sleep 1
    expect_ev "$m" 'event=dock-win window=List state=closed' 1 'G: the list closed' || rc=1
    expect_ev "$m" 'event=menu state=open' 0 'G: the short tap opened no menu' || rc=1

    echo 'CASE H: a short tap'
    n=$(log_n); finput tap "$px" "$py" 80; sleep 1
    expect_ev "$n" 'event=touch state=held' 0 'H: a short tap is not a hold' || rc=1
    expect_ev "$n" 'event=dock-request action=(activate|minimize) ' 1 'H: it clicks the slot' || rc=1
    expect_ev "$n" 'event=dock-win window=(List|Menu) state=open' 0 'H: and opens nothing' || rc=1

    echo 'CASE I: a finger that moves'
    n=$(log_n); finput swipe "$bx" "$by" "$((${bx%.*} + 60))" "$by" 900; sleep 1
    expect_ev "$n" 'event=touch state=held' 0 'I: a finger that moved 60 px in 0.9 s is not held' || rc=1
    expect_ev "$n" 'event=menu state=open' 0 'I: and opens no menu' || rc=1

    echo 'CASE J: a finger that drags an icon'
    n=$(log_n); finput swipe "$px" "$py" "$ox" "$oy" 900; sleep 1
    expect_ev "$n" 'event=touch state=held' 0 'J: the dragging finger is not held' || rc=1
    if [[ $(ev_since "$n" | grep -aEc 'event=dock-drag .* moved=true' || :) -ge 1 ]]; then echo 'OK   J: the icon moved to the other slot'; else echo 'FAIL J: the icon did not move'; ev_since "$n" | head -20 | sed 's/^/     /'; rc=1; fi
    expect_ev "$n" 'event=dock-request ' 0 'J: the release that ends the drag is no click' || rc=1
    expect_ev "$n" 'event=dock-win window=(List|Menu) state=open' 0 'J: and opens nothing' || rc=1

    expect_ev 0 'event=dock-win window=[A-Za-z]+ state=open-failed' 0 'no window of the dock failed to open' || rc=1
    kill "$pid" 2>/dev/null
    return "$rc"
}
