# dock-moves: the slots of the dock move while a button is held on one or a pointer rests on it (a program starts or ends beside it).
# A click belongs to the program that was pressed: it starts that one, or nothing when it is gone, never the neighbour that came under
# the pointer. A window list goes when its slot moved away from the resting pointer. The slots move by rewriting launchers.json.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications" id
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    for id in move-a move-b move-c move-d; do
        printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=application-x-executable\nStartupNotify=false\nExec=sh -c "echo %s >>%s/started"\n' "$id" "$id" "$PANEL_BENCH_DIR" >"$apps/$id.desktop"
    done
    printf '[Desktop Entry]\nType=Application\nName=Bench Window\nIcon=application-x-executable\nExec=true\nNoDisplay=true\n' >"$apps/org.sky.bench-window.desktop"
    pins a b c
}
# pins <letters...>: the launchers; the first is the rightmost slot
pins() {
    local f="$XDG_CONFIG_HOME/sky-desktop/launchers.json" l=''; local x
    for x in "$@"; do l="$l${l:+,}\"applications:move-$x.desktop\""; done
    printf '[%s]\n' "$l" >"$f.tmp"; mv "$f.tmp" "$f"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n x y S="$PANEL_BENCH_DIR/started"
    : >"$S"; sleep "${PANEL_RUST_COST_SETTLE:-2}"
    # slot <n>: the centre of the n-th slot from the left, now
    slot() { read -r _ x y <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep "^dock-$1 ")"; [[ -n ${x:-} ]] || { echo "FAIL: no slot $1"; return 1; }; }
    pressed_since() { ev_since "$1" | grep -q 'event=press item=dock-'; }
    # held <want> <label> <pins...>: press the middle launcher (b), change the launchers, release
    held() {
        local want=$1 label=$2 got; shift 2
        pins a b c; sleep .8; slot 2 || return 1; : >"$S"
        n=$(log_n)
        finput lefthold "$x" "$y" 1500 & local h=$!
        wait_until 3 pressed_since "$n" || { echo "FAIL $label: no press"; return 1; }
        pins "$@"; wait $h; sleep .8
        got=$(tr '\n' ' ' <"$S")
        if [[ $got == "$want" ]]; then echo "OK   $label: started '${got% }'"; else echo "FAIL $label: want '${want% }', started '${got% }'"; return 1; fi
        finput move 700 700
    }
    held 'move-b ' 'no change' a b c || rc=1
    held 'move-b ' 'a program came on the left' a b c d || rc=1
    held 'move-b ' 'the program on the left went' a b || rc=1
    held '' 'the pressed program went' a c || rc=1
    held '' 'a program came between, the pressed one moved away' a d b c || rc=1
    # a window of an unpinned program is the leftmost slot; a new pin moves it away from the pointer
    pins a b; start_window dock-moves; sleep .5; slot 1 || return 1
    n=$(log_n); finput hold "$x" "$y" 5000 & local h=$!
    sleep 1.5; expect_ev "$n" 'event=dock-win window=List state=open' 1 'the window list opens under the pointer' || rc=1
    n=$(log_n); pins a b c; sleep 1.5
    expect_ev "$n" 'event=dock-win window=List state=(closed|vanish)' 1 'the slot moved away from the resting pointer: its list goes' || rc=1
    wait $h; kill "$win_pid" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return $rc
}
