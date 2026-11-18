# time-menu (P196 item 1: the clock menu behind the clock item is the panel's own window): a real click on the clock item opens the
# own menu (432x407, no call to the Python menu daemon, the seconds tick); "Time zone…" grows it in place to the zones page (432x707),
# "Back" shrinks it; "Calendar" swaps it for the calendar (384x328); "Date & time settings" starts `sky-panel datetime` (toplevel
# app id sky-panel-datetime, 410x274) and its "Change…" ends that process with code 10, the panel opens the zones page.
# SAFETY: "Sync now" (row 0), the zone rows (zones page 0..7), "Other… (Settings)" (zones page 8), the datetime window's switch and
# "Apply" run privileged commands on the REAL system: they are never clicked. A row is clicked only when the panel's last placed line
# says the page it belongs to (main = 432x407, zones = 432x707) and the row is on the allowed list; otherwise the step FAILs unsent.
# The screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-time-menu-out).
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
# datetime_window <tag>: `x y w h` of the client area of the sky-panel-datetime toplevel in the bench KWin (`none` if there is none)
datetime_window() {
    kwin_print "$1" 'var o = "none";
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].resourceClass == "sky-panel-datetime") { var g = ws[i].clientGeometry; o = Math.round(g.x) + " " + Math.round(g.y) + " " + Math.round(g.width) + " " + Math.round(g.height) + " caption=" + ws[i].caption } }
print("@TAG@ " + o)'
}

run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n kind px py dx dy wx=-1 wy=-1 ww=0 wh=0 page=none cx cy name gx gy gw gh rest dpid i out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-time-menu-out}
    mkdir -p "$out"
    read -r kind px py <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^clock ' | head -1)"
    if [[ $kind == clock && $px =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   clock item at $px,$py"; else echo 'FAIL no clock area found'; return 1; fi
    read -r kind dx dy <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^date ' | head -1)"
    if [[ $kind == date && $dx =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   date item at $dx,$dy"; else echo 'FAIL no date area found'; return 1; fi
    # take_page <n> <label>: the window and its page from the last placed line after n (main = 432x407, zones = 432x707)
    take_page() {
        local p; p=$(placed_since "$1")
        if [[ -z $p ]]; then echo "     $2: no placed line since $1 (page stays '$page')"; return 1; fi
        read -r wx wy ww wh <<<"$p"
        case "${ww}x$wh" in 432x407) page=main;; 432x707) page=zones;; 384x328) page=calendar;; *) page=unknown;; esac
        echo "     $2: window ($wx,$wy) ${ww}x$wh page=$page"
    }
    # row <label> <i> <page>: click row i of the clock menu, ONLY on the allowed list and only when the known page matches
    row() {
        local ok=0
        case "$3:$2" in main:1|main:2|main:3|zones:9) ok=1;; esac
        if [[ $ok != 1 ]]; then echo "FAIL REFUSED $1: row $2 of page $3 is not an allowed click"; return 1; fi
        if [[ $page != "$3" ]]; then echo "FAIL REFUSED $1: the known page is '$page', not '$3' (window ${ww}x$wh at $wx,$wy): click NOT sent"; return 1; fi
        cx=$(( wx + 16 + 198 )); cy=$(( wy + 178 + 50 * $2 + 19 ))
        echo "CLICK $1: row $2 of page $3, window ($(( 16 + 198 )),$(( 178 + 50 * $2 + 19 ))) -> global ($cx,$cy)"
        finput move "$cx" "$cy"; finput left "$cx" "$cy"; sleep 1.5
        page=none   # unknown until the next placed line says it (take_page)
    }
    item_click() { echo "CLICK $1 item at ($2,$3)"; finput move "$2" "$3"; finput left "$2" "$3"; sleep 1.5; }

    echo 'STEP 1: a click on the clock item opens the own clock menu; the seconds tick'
    n=$(log_n); item_click clock "$px" "$py"
    expect_ev "$n" 'event=action .*do=own-menu' 1 'step 1: the click is an own-menu action' || rc=1
    expect_ev "$n" 'event=own-menu state=placed .* size=432x407' 1 'step 1: the menu window is placed, 432x407' || rc=1
    expect_ev "$n" 'do=menu' 0 'step 1: no call to the Python menu daemon' || rc=1
    take_page "$n" 'step 1' || rc=1
    shotm time-1-main
    sleep 2
    shotm time-1b-tick
    if [[ $page == main ]] && region_differs "$PANEL_BENCH_DIR/time-1-main.png" "$PANEL_BENCH_DIR/time-1b-tick.png" "$wx" "$wy" "$ww" "$wh"; then
        echo 'OK   step 1: the menu picture changed within 2 s (the seconds tick)'
    else echo 'FAIL step 1: the menu picture did not change within 2 s'; rc=1; fi

    echo 'STEP 2: "Time zone…" -> the zones page, 432x707 in place'
    local x0=$wx y0=$wy
    n=$(log_n)
    if row 'Time zone…' 1 main; then
        expect_ev "$n" 'event=own-menu state=placed .* size=432x707' 1 'step 2: the window is 432x707 now' || rc=1
        take_page "$n" 'step 2' || rc=1
        if [[ $wx == "$x0" && $wy == "$y0" ]]; then echo "OK   step 2: in place ($wx,$wy)"; else echo "FAIL step 2: moved from ($x0,$y0) to ($wx,$wy)"; rc=1; fi
    else rc=1; fi
    shotm time-2-zones

    echo 'STEP 3: "Back" -> the main page, 432x407'
    n=$(log_n)
    if row 'Back' 9 zones; then
        expect_ev "$n" 'event=own-menu state=placed .* size=432x407' 1 'step 3: the window is 432x407 again' || rc=1
        take_page "$n" 'step 3' || { page=none; rc=1; }
    else rc=1; fi
    shotm time-3-main

    echo 'STEP 4: "Calendar" -> the calendar menu, 384x328'
    n=$(log_n)
    if row 'Calendar' 2 main; then
        expect_ev "$n" 'event=own-menu state=placed .* size=384x328' 1 'step 4: the open own menu is the calendar, 384x328' || rc=1
        take_page "$n" 'step 4' || rc=1
    else rc=1; fi
    shotm time-4-calendar
    n=$(log_n); item_click date "$dx" "$dy"
    expect_ev "$n" 'event=own-menu state=placed' 0 'step 4: the click on the date item opened no new window (closes the calendar)' || rc=1
    page=none
    shotm time-4b-closed

    echo 'STEP 5: the clock menu again, "Date & time settings" -> the menu closes, the sky-panel-datetime toplevel appears'
    n=$(log_n); item_click clock "$px" "$py"
    expect_ev "$n" 'event=own-menu state=placed .* size=432x407' 1 'step 5: the menu opens on its main page, 432x407' || rc=1
    take_page "$n" 'step 5' || page=none
    n=$(log_n)
    gx=''
    if row 'Date & time settings' 3 main; then
        for ((i=0; i<6; ++i)); do
            read -r gx gy gw gh rest <<<"$(datetime_window "dt$i")"
            [[ $gx =~ ^-?[0-9]+$ ]] && break
            gx=''
        done
        dpid=$(pgrep -P "$panel_pid" -f 'datetime' | head -1 || :)
        echo "     datetime child pid='${dpid}' cmdline='$( [[ -n $dpid ]] && tr '\0' ' ' <"/proc/$dpid/cmdline")'"
        if [[ -n $gx ]]; then echo "OK   step 5: the sky-panel-datetime toplevel is at ($gx,$gy) ${gw}x$gh $rest"
        else echo 'FAIL step 5: no sky-panel-datetime window in the bench KWin'; rc=1; fi
        expect_ev "$n" 'event=own-menu state=placed' 0 'step 5: no menu window placed after the click (the menu closed)' || rc=1
        expect_ev "$n" 'datetime-spawn-failed|datetime-reaper-failed' 0 'step 5: the window process started' || rc=1
    else rc=1; fi
    page=none
    shotm time-5-settings

    echo 'STEP 6: "Change…" in the datetime window -> the process ends with 10, the clock menu opens on the zones page'
    if [[ -n $gx && $gw == 410 && $gh == 274 ]]; then
        # x 380: inside the brief's rect (315..392) AND inside the button the bench drew (366..392 when no text is drawn: the button
        # is right-aligned at 392 and only its padding is left); the switch (y 25..47) and Apply (y >= 191) are far from y 87
        cx=$(( gx + 380 )); cy=$(( gy + 68 + 19 ))
        echo "CLICK Change…: window (380,87) of the toplevel at ($gx,$gy) 410x274 -> global ($cx,$cy)"
        n=$(log_n); finput move "$cx" "$cy"; finput left "$cx" "$cy"; sleep 2
        if [[ -n $dpid ]] && kill -0 "$dpid" 2>/dev/null; then echo "FAIL step 6: the datetime process $dpid is still running"; rc=1
        else echo 'OK   step 6: the datetime process ended'; fi
        expect_ev "$n" 'event=own-menu state=placed .* size=432x707' 1 'step 6: the clock menu opened on its zones page, 432x707' || rc=1
        take_page "$n" 'step 6' || rc=1
    else
        echo "NOT RUN step 6: the datetime window's place/size is not known as 410x274 (got '$gx $gy $gw $gh'): Change… not clicked"; rc=1
        [[ -z $dpid ]] || { kill "$dpid" 2>/dev/null && echo "     datetime process $dpid ended by SIGTERM"; }
    fi
    shotm time-6-zones

    echo 'STEP 7: a click on the clock item closes the menu'
    n=$(log_n); item_click clock "$px" "$py"
    expect_ev "$n" 'event=own-menu state=placed' 0 'step 7: no new menu window' || rc=1
    shotm time-7-closed
    for name in time-1-main time-1b-tick time-2-zones time-3-main time-4-calendar time-4b-closed time-5-settings time-6-zones time-7-closed; do
        if cp "$PANEL_BENCH_DIR/$name.png" "$out/$name.png"; then echo "OK   screenshot copied: $name.png"; else echo "FAIL screenshot copy: $name.png"; rc=1; fi
    done
    return "$rc"
}
