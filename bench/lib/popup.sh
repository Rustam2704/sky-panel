# helpers of the popup-state scenario (plan step 2.4b: popup) and of the scenarios that open the panel's own menus (clicks, shortcuts);
# sourced inside the bench, never alone. The producers of the popup state: the REAL KWin script sky-popups (the repo copy, loaded into the
# bench KWin) for native applet popups, and the Rust panel itself (its own menu windows) as the server of org.sky.PopupState.
PANEL_LOG="${PANEL_LOG:-$PANEL_BENCH_DIR/panel.log}"
PANEL_WIRE="${PANEL_WIRE:-$PANEL_BENCH_DIR/panel.wl.log}"
# load_popups: the real sky-popups script into the bench KWin (it calls org.sky.PopupState.Set on every window event)
load_popups() {
    local id
    id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$repo/desktop-hosts/spectre/share/kwin/scripts/sky-popups/contents/code/main.js" sky-popups 2>&1 || :)
    qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run >/dev/null 2>&1 || qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.start >/dev/null 2>&1 || :
    echo "SKY_POPUPS_SCRIPT_ID=$id LOADED=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded sky-popups 2>&1)"
}
# ev_count <n> <ERE>: how many of the panel's event lines after line n match
ev_count() { ev_since "$1" | grep -aEc -- "$2" || :; }
# wait_ev <n> <ERE> <count> <seconds>: wait until at least <count> lines after line n match (the panel answers in milliseconds; this bounds the wait)
wait_ev() { local i; for ((i=0; i<$4*5; ++i)); do [[ $(ev_count "$1" "$2") -ge $3 ]] && return 0; sleep .2; done; return 1; }
# centre_of <key>: the x of the centre of that item's mouse area (global logical px, output Virtual-0 at the origin)
centre_of() { python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk -v k="$1" '$1 == k { print $2 }'; }
# aim_of <key>: `x y` of the centre of that item's mouse area (the point a real click is sent to)
aim_of() { python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | awk -v k="$1" '$1 == k { print $2, $3; exit }'; }
# placed_since <n>: `x y w h` of the last own-menu placed line after log line n (empty if none)
placed_since() {
    ev_since "$1" | grep -a 'event=own-menu state=placed' | tail -1 |
        sed -n 's/.* x=\(-\?[0-9]*\) y=\(-\?[0-9]*\) size=\([0-9]*\)x\([0-9]*\).*/\1 \2 \3 \4/p'
}
# under_item <n> <centre x> <label>: the last own menu placed after line n spans the item's centre horizontally (it opened at the item)
under_item() {
    local p x y w h; p=$(placed_since "$1")
    [[ -n $p ]] || { echo "FAIL: $3: no own-menu placed line"; return 1; }
    read -r x y w h <<<"$p"
    python3 -c 'import sys; x, w, c = (float(v) for v in sys.argv[1:4]); sys.exit(0 if x <= c <= x + w else 1)' "$x" "$w" "$2" \
        && echo "OK   $3: the menu ($x,$y ${w}x$h) spans the item's centre $2" || { echo "FAIL: $3: the menu ($x,$y ${w}x$h) does not span the item's centre $2"; return 1; }
}
# state_ere <centre ERE> <y ERE>: the ERE of a popup-state line (the log prints the JSON text Debug-quoted: centre\": 1431.0, \"y\": 47.0)
state_ere() { echo "event=popup-state json=.*centre[^:]*: $1, [^:]*: $2"; }
NULL_STATE='event=popup-state json=.*centre[^:]*: null, [^:]*: null'
