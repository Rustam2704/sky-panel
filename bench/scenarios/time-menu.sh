# time-menu (P196 item 1: the clock menu behind the clock item is the panel's own window): a real click on the clock item opens the
# own menu (283 high, no call to the Python menu daemon, the seconds tick); "Time zone…" grows it in place to the zones page (378 high),
# "Back" shrinks it; "Calendar" swaps it for the calendar (351x304); "Date & time settings" starts `sky-panel datetime` (toplevel
# app id sky-panel-datetime, 410x274) and its "Change…" ends that process with code 10, the panel opens the zones page.
# The commands the menu and the settings window run are the bench's stand-ins (run.sh, lib/fake-timedatectl.sh, lib/fake-sudo.sh:
# REGISTER P242 (3)); the scenario asserts on their argv log (system-argv.log): one `timedatectl show` state read per open, the
# stand-in's zone (Asia/Tokyo) reaching the settings window's command line, that window's NTP read, and no write command at all.
# SAFETY: "Sync now", "Auto", the zones, the gear of the zones page, the datetime window's switch and "Apply" are write commands: they
# are not clicked (they would only reach the stand-ins, but the bench's rule is no such click). A place is clicked only when the panel's
# last placed line says the page it belongs to (main = 283 high, zones = 378 high; the width follows the fonts) and it is on the
# allowed list; otherwise the step FAILs unsent.
# The screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-time-menu-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0

source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }

# placed_since <n>: `x y w h` of the last own-menu placed line after log line n (empty if none)
placed_since() {
    ev_since "$1" | grep -aE 'event=own-menu state=(placed|resized)' | tail -1 |
        sed -n 's/.* x=\(-\?[0-9]*\) y=\(-\?[0-9]*\) size=\([0-9]*\)x\([0-9]*\).*/\1 \2 \3 \4/p'
}
# argv log of the stand-ins (run.sh): argv_n = its line count now; expect_argv <n> <ERE> <count> <label>: exactly <count> lines
# after line n match (the same shape as expect_ev of lib/state.sh). ARGV_LOG is set by run_scenario: outside the bench this file is
# sourced for its SCENARIO_* defaults before the run dir exists
argv_n() { if [[ -f $ARGV_LOG ]]; then wc -l <"$ARGV_LOG"; else echo 0; fi; }
expect_argv() {
    local got
    got=$(tail -n +"$(( $1 + 1 ))" "$ARGV_LOG" 2>/dev/null | grep -aEc -- "$2" || :)
    if [[ ${got:-0} == "$3" ]]; then echo "OK   $4 (${got:-0} x /$2/)"
    else echo "FAIL $4: want $3 x /$2/ in system-argv.log, got ${got:-0}"; tail -n +"$(( $1 + 1 ))" "$ARGV_LOG" 2>/dev/null | head -20 | sed 's/^/     /'; return 1; fi
}
STATE_READ='^timedatectl show -p TimeUSec -p Timezone -p NTPSynchronized$'
# a write command: a timedatectl verb other than show, or anything through sudo that is the clock menu's (timedatectl, systemctl)
WRITE_CMD='^timedatectl +[^s ]|^timedatectl +s[^h]|^sudo .*(timedatectl|systemctl)'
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
    ARGV_LOG=$PANEL_BENCH_DIR/system-argv.log
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n a dcmd='' kind px py dx dy wx=-1 wy=-1 ww=0 wh=0 page=none cx cy name gx gy gw gh rest dpid i out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-time-menu-out}
    mkdir -p "$out"
    read -r kind px py <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^clock ' | head -1)"
    if [[ $kind == clock && $px =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   clock item at $px,$py"; else echo 'FAIL no clock area found'; return 1; fi
    read -r kind dx dy <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^date ' | head -1)"
    if [[ $kind == date && $dx =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   date item at $dx,$dy"; else echo 'FAIL no date area found'; return 1; fi
    # take_page <n> <label>: the window and its page from the last placed line after n (main = 283 high, zones = 378 high)
    take_page() {
        local p; p=$(placed_since "$1")
        if [[ -z $p ]]; then echo "     $2: no placed line since $1 (page stays '$page')"; return 1; fi
        read -r wx wy ww wh <<<"$p"
        case "$wh" in 283) page=main;; 378) page=zones;; 304) page=calendar;; *) page=unknown;; esac
        echo "     $2: window ($wx,$wy) ${ww}x$wh page=$page"
    }
    # target <label> <name> <page>: click a named place of the clock menu, ONLY one of this list and only when the known page matches.
    # Main page: rows 40 px apart from y 151 ("Sync now" is row 0: never), the settings gear at the right end of the face's line.
    # Zones page: the back button at the left of the head (the gear at its right end opens the settings: never).
    target() {
        local tx ty
        case "$3:$2" in
            main:zone) tx=214; ty=$(( 151 + 40 + 18 ));;
            main:calendar) tx=214; ty=$(( 151 + 80 + 18 ));;
            main:settings) tx=$(( ww - 26 )); ty=32;;
            zones:back) tx=26; ty=32;;
            *) echo "FAIL REFUSED $1: $2 of page $3 is not an allowed click"; return 1;;
        esac
        if [[ $page != "$3" ]]; then echo "FAIL REFUSED $1: the known page is '$page', not '$3' (window ${ww}x$wh at $wx,$wy): click NOT sent"; return 1; fi
        cx=$(( wx + tx )); cy=$(( wy + ty ))
        echo "CLICK $1: window ($tx,$ty) of page $3 -> global ($cx,$cy)"
        finput move "$cx" "$cy"; finput left "$cx" "$cy"; sleep 1.5
        page=none   # unknown until the next placed line says it (take_page)
    }
    item_click() { echo "CLICK $1 item at ($2,$3)"; finput move "$2" "$3"; finput left "$2" "$3"; sleep 1.5; }

    echo 'STEP 1: a click on the clock item opens the own clock menu; the seconds tick'
    n=$(log_n); a=$(argv_n); item_click clock "$px" "$py"
    expect_ev "$n" 'event=action .*do=own-menu' 1 'step 1: the click is an own-menu action' || rc=1
    expect_ev "$n" 'event=own-menu state=placed .* size=[0-9]+x283' 1 'step 1: the menu window is placed, 283 high' || rc=1
    expect_ev "$n" 'do=menu' 0 'step 1: no call to the Python menu daemon' || rc=1
    expect_argv "$a" "$STATE_READ" 1 'step 1: one state read on open, from the timedatectl stand-in' || rc=1
    take_page "$n" 'step 1' || rc=1
    shotm time-1-main
    sleep 2
    shotm time-1b-tick
    if [[ $page == main ]] && region_differs "$PANEL_BENCH_DIR/time-1-main.png" "$PANEL_BENCH_DIR/time-1b-tick.png" "$wx" "$wy" "$ww" "$wh"; then
        echo 'OK   step 1: the menu picture changed within 2 s (the seconds tick)'
    else echo 'FAIL step 1: the menu picture did not change within 2 s'; rc=1; fi

    echo 'STEP 2: "Time zone…" -> the zones page, 378 high in place'
    local x0=$(( wx + ww )) y0=$wy
    n=$(log_n)
    if target 'Time zone…' zone main; then
        expect_ev "$n" 'event=own-menu state=resized .* size=[0-9]+x378' 1 'step 2: the window is 378 high now' || rc=1
        take_page "$n" 'step 2' || rc=1
        # the zones page is narrower: the window keeps its top and its right edge (the screen's end)
        if [[ $(( wx + ww )) == "$x0" && $wy == "$y0" ]]; then echo "OK   step 2: in place (right edge $x0, top $wy)"; else echo "FAIL step 2: right edge and top were ($x0,$y0), now ($(( wx + ww )),$wy)"; rc=1; fi
    else rc=1; fi
    shotm time-2-zones

    echo 'STEP 3: "Back" -> the main page, 283 high'
    n=$(log_n)
    if target 'Back' back zones; then
        expect_ev "$n" 'event=own-menu state=resized .* size=[0-9]+x283' 1 'step 3: the window is 283 high again' || rc=1
        take_page "$n" 'step 3' || { page=none; rc=1; }
    else rc=1; fi
    shotm time-3-main

    echo 'STEP 4: "Calendar" -> the calendar menu, 351x304'
    n=$(log_n)
    if target 'Calendar' calendar main; then
        expect_ev "$n" 'event=own-menu state=placed .* size=351x304' 1 'step 4: the open own menu is the calendar, 351x304' || rc=1
        take_page "$n" 'step 4' || rc=1
    else rc=1; fi
    shotm time-4-calendar
    n=$(log_n); item_click date "$dx" "$dy"
    expect_ev "$n" 'event=own-menu state=placed' 0 'step 4: the click on the date item opened no new window (closes the calendar)' || rc=1
    page=none
    shotm time-4b-closed

    echo 'STEP 5: the clock menu again, "Date & time settings" -> the menu closes, the sky-panel-datetime toplevel appears'
    n=$(log_n); a=$(argv_n); item_click clock "$px" "$py"
    expect_ev "$n" 'event=own-menu state=placed .* size=[0-9]+x283' 1 'step 5: the menu opens on its main page, 283 high' || rc=1
    expect_argv "$a" "$STATE_READ" 1 'step 5: one state read on this open too' || rc=1
    take_page "$n" 'step 5' || page=none
    n=$(log_n); a=$(argv_n)
    gx=''
    if target 'Date & time settings' settings main; then
        for ((i=0; i<6; ++i)); do
            read -r gx gy gw gh rest <<<"$(datetime_window "dt$i")"
            [[ $gx =~ ^-?[0-9]+$ ]] && break
            gx=''
        done
        dpid=$(pgrep -P "$panel_pid" -f 'datetime' | head -1 || :)
        dcmd=$( [[ -n $dpid ]] && tr '\0' ' ' <"/proc/$dpid/cmdline" || :)
        echo "     datetime child pid='${dpid}' cmdline='$dcmd'"
        if [[ $dcmd == *' datetime Asia/Tokyo ' ]]; then echo 'OK   step 5: the window got the zone of the timedatectl stand-in (Asia/Tokyo)'
        else echo "FAIL step 5: the window's command line is '$dcmd', not '... datetime Asia/Tokyo'"; rc=1; fi
        expect_argv "$a" '^timedatectl show -p NTP --value$' 1 "step 5: the window read the NTP state from the stand-in" || rc=1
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
        expect_ev "$n" 'event=own-menu state=placed .* size=[0-9]+x378' 1 'step 6: the clock menu opened on its zones page, 378 high' || rc=1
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
    expect_argv 0 "$WRITE_CMD" 0 'whole run: no write command reached the stand-ins (none of the clicks writes)' || rc=1
    echo "SYSTEM_ARGV_LOG=$ARGV_LOG:"; sed 's/^/     /' "$ARGV_LOG" 2>/dev/null || echo '     (none)'
    for name in time-1-main time-1b-tick time-2-zones time-3-main time-4-calendar time-4b-closed time-5-settings time-6-zones time-7-closed; do
        if cp "$PANEL_BENCH_DIR/$name.png" "$out/$name.png"; then echo "OK   screenshot copied: $name.png"; else echo "FAIL screenshot copy: $name.png"; rc=1; fi
    done
    return "$rc"
}
