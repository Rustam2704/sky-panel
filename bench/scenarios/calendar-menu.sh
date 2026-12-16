# calendar-menu (P196 item 1: the calendar behind the date item is the panel's own window): a real click on the date item opens the
# own menu (351x304, no call to the Python menu daemon); the right arrow, a wheel step, the month picker and the year face repaint it;
# a second click on the item closes it. Every click point is computed from the popup's placed position (the panel's
# `event=own-menu state=placed x= y= size=` line: x,y relative to the bar, which sits at the output's origin 0,0) and logged first.
# The screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-calendar-menu-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0

source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }

# placed_since <n>: `x y w h` of the last own-menu placed line after log line n (empty if none)
placed_since() {
    ev_since "$1" | grep -a 'event=own-menu state=placed' | tail -1 |
        sed -n 's/.* x=\(-\?[0-9]*\) y=\(-\?[0-9]*\) size=\([0-9]*\)x\([0-9]*\).*/\1 \2 \3 \4/p'
}
# region_differs <a.png> <b.png> <x> <y> <w> <h>: the two screenshots differ inside the rect (exit 0) or not (exit 1)
region_differs() {
    python3 - "$@" <<'EOF'
import sys
from PIL import Image, ImageChops
a, b = Image.open(sys.argv[1]).convert("RGB"), Image.open(sys.argv[2]).convert("RGB")
x, y, w, h = (int(v) for v in sys.argv[3:7])
box = (x, y, x + w, y + h)
diff = ImageChops.difference(a.crop(box), b.crop(box)).getbbox()
print(f"     region {box} diff-bbox={diff}")
sys.exit(0 if diff else 1)
EOF
}

run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n kind px py wx wy ww wh cx cy name prev out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-calendar-menu-out}
    mkdir -p "$out"
    read -r kind px py <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^date ' | head -1)"
    if [[ $kind == date && $px =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   date item at $px,$py"; else echo 'FAIL no date area found'; return 1; fi
    # click <label> <window x> <window y>: a left click at the window point, global = placed origin + point (logged before the click)
    click() {
        cx=$(( wx + $2 )); cy=$(( wy + $3 ))
        echo "CLICK $1: window ($2,$3) -> global ($cx,$cy)"
        finput move "$cx" "$cy"; finput left "$cx" "$cy"; sleep 1
    }
    # repainted <label> <before> <after>: the menu's rect differs between the two screenshots
    repainted() {
        if region_differs "$PANEL_BENCH_DIR/$2.png" "$PANEL_BENCH_DIR/$3.png" "$wx" "$wy" "$ww" "$wh"; then echo "OK   $1: the menu repainted ($2 -> $3)"
        else echo "FAIL $1: the menu's picture did not change ($2 -> $3)"; return 1; fi
    }

    echo 'STEP 1: a click on the date item opens the own calendar menu'
    n=$(log_n); finput move "$px" "$py"; finput left "$px" "$py"; sleep 1.5
    expect_ev "$n" 'event=action .*item=date.*do=own-menu|event=action .*do=own-menu.*item=date' 1 'step 1: the click is an own-menu action of the date item' || rc=1
    expect_ev "$n" 'event=own-menu state=placed .* size=351x304' 1 'step 1: the menu window is placed, 351x304' || rc=1
    expect_ev "$n" 'do=menu' 0 'step 1: no call to the Python menu daemon' || rc=1
    read -r wx wy ww wh <<<"$(placed_since "$n")"
    if [[ $ww == 351 && $wh == 304 ]]; then echo "OK   calendar window at ($wx,$wy) ${ww}x$wh"
    else echo "FAIL the calendar window's position is not known (placed='$wx $wy $ww $wh'): no clicks sent into it"; shotm cal-1-days; return 1; fi
    shotm cal-1-days

    echo 'STEP 2: the right arrow -> next month; a wheel step away from the user -> a month back'
    click 'right arrow' 295 33
    shotm cal-2-next
    repainted 'step 2 right arrow' cal-1-days cal-2-next || rc=1
    cx=$(( wx + 175 )); cy=$(( wy + 200 ))
    echo "WHEEL -1 (away from the user): window (175,200) -> global ($cx,$cy)"
    finput scroll "$cx" "$cy" -1; sleep 1
    shotm cal-2b-wheel
    repainted 'step 2 wheel' cal-2-next cal-2b-wheel || rc=1

    echo 'STEP 3: the month name -> the month picker; March -> the days of March'
    click 'month name' 140 33
    shotm cal-3-months
    repainted 'step 3 month picker' cal-2b-wheel cal-3-months || rc=1
    click 'March' 281 80
    shotm cal-4-days
    repainted 'step 3 March' cal-3-months cal-4-days || rc=1

    echo 'STEP 4: the year -> the year face; list row 0 -> that year, days'
    # x 230 lies inside the year of both a 13-character title (~207..263) and the centred "March 2026" (~188..244)
    click 'year' 230 33
    shotm cal-5-year
    repainted 'step 4 year face' cal-4-days cal-5-year || rc=1
    click 'year list row 0' 175 67
    shotm cal-6-days
    repainted 'step 4 row 0' cal-5-year cal-6-days || rc=1

    echo 'STEP 5: a second click on the date item closes it'
    n=$(log_n); finput move "$px" "$py"; finput left "$px" "$py"; sleep 1
    expect_ev "$n" 'event=own-menu state=placed' 0 'step 5: no new menu window' || rc=1
    shotm cal-7-closed
    if region_differs "$PANEL_BENCH_DIR/cal-6-days.png" "$PANEL_BENCH_DIR/cal-7-closed.png" "$wx" "$wy" "$ww" "$wh" >/dev/null; then echo 'OK   step 5: the menu rect changed (window gone)'
    else echo 'FAIL step 5: the menu rect is unchanged after the closing click'; rc=1; fi
    for name in cal-1-days cal-2-next cal-2b-wheel cal-3-months cal-4-days cal-5-year cal-6-days cal-7-closed; do
        if cp "$PANEL_BENCH_DIR/$name.png" "$out/$name.png"; then echo "OK   screenshot copied: $name.png"; else echo "FAIL screenshot copy: $name.png"; rc=1; fi
    done
    return "$rc"
}
