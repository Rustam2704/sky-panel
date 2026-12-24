# menu-keyboard: an own menu of the panel takes the keyboard while it is open and gives it back to the window that had it; the same
# item clicked on the other screen opens the menu there at the first click, and it stays. A reference window (lib/input-probe.c)
# counts the keys it gets. Two screens, side by side.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n probe="$PANEL_BENCH_DIR/probe.out" pid ax ay bx by wx wy fx fy item
    sleep "${PANEL_RUST_COST_SETTLE:-2}"
    input-probe 100 >"$probe" 2>&1 & pid=$!
    sleep 1.5
    kwin_print probe-place 'var ws = workspace.windowList(); var r = "none"; for (var i = 0; i < ws.length; i++) { var w = ws[i]; if (w.caption == "rust-bench-input-probe") { w.frameGeometry = {x: 200, y: 500, width: w.frameGeometry.width, height: w.frameGeometry.height}; workspace.activeWindow = w; r = "done" } } print("@TAG@ " + r)' || :
    at() { python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$1" | awk -v k="$2" -v o="$([[ $1 == Virtual-1 ]] && echo 1440 || echo 0)" '$1 == k { print $2 + o, $3; exit }'; }   # the table is panel-local, screen 1 is to the right
    # keys <label>: three presses of A reach the reference window
    keys() {
        local b a i; b=$(grep -c '^PROBE key 30 1' "$probe" || :)
        for i in 1 2 3; do finput key 30; done; sleep .3
        a=$(grep -c '^PROBE key 30 1' "$probe" || :)
        if [[ $((a - b)) == 3 ]]; then echo "OK   $1: 3 of 3 keys reached the window"; else echo "FAIL: $1: $((a - b)) of 3 keys reached the window"; return 1; fi
    }
    click() { finput left "$1" "$2"; sleep .6; }
    opened() { expect_ev "$1" 'event=(own-menu state=placed|wifi-menu state=open)' "$2" "$3"; }
    sleep .5; keys 'before any menu' || rc=1
    for item in date wifi; do
        read -r ax ay <<<"$(at Virtual-0 $item)"; read -r bx by <<<"$(at Virtual-1 $item)"
        [[ -n $ax && -n $bx ]] || { echo "FAIL: no $item item on both screens ($ax,$ay / $bx,$by)"; rc=1; continue; }
        echo "AIM $item: $ax,$ay and $bx,$by"
        n=$(log_n); click "$ax" "$ay"; opened "$n" 1 "$item: the menu opens" || rc=1
        finput key 1; sleep .5; keys "$item: closed with Escape" || rc=1
        click "$ax" "$ay"; click "$ax" "$ay"; keys "$item: closed by its own item" || rc=1
        # opened and closed on screen 0, then the same item of screen 1: open at the first click, and it stays (Escape goes to it)
        n=$(log_n); click "$bx" "$by"; opened "$n" 1 "$item: first click on the other screen opens the menu" || rc=1
        n=$(log_n); click "$ax" "$ay"; opened "$n" 1 "$item: open on screen 1, a click on screen 0 opens it there" || rc=1
        # it is still open: its own item closes it, so that click opens nothing
        n=$(log_n); click "$ax" "$ay"; opened "$n" 0 "$item: it was still open (its item closed it)" || rc=1
        keys "$item: after the moves between the screens" || rc=1
        # Alt+Tab over the open menu takes the keyboard from it; cancelled with Escape, KWin hands the keyboard to its active window,
        # which is the panel
        n=$(log_n); click "$ax" "$ay"; opened "$n" 1 "$item: open for the Alt+Tab" || rc=1
        finput chord 56 15 1; sleep .5; keys "$item: after an Alt+Tab cancelled over it" || rc=1
    done
    # one menu for another, then a click on a window
    read -r ax ay <<<"$(at Virtual-0 date)"; read -r wx wy <<<"$(at Virtual-0 wifi)"; read -r fx fy <<<"$(at Virtual-0 clock)"
    click "$ax" "$ay"; click "$wx" "$wy"; n=$(log_n); click "$fx" "$fy"; opened "$n" 1 'the clock menu instead of the network menu' || rc=1
    finput key 1; sleep .5; keys 'after three menus in a row' || rc=1
    click "$ax" "$ay"; click 300 650; keys 'closed by a click on the window' || rc=1
    kill "$pid" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return $rc
}
