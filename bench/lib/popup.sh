# helpers of the popup-state scenarios (plan step 2.4b: popup, menud-loss); sourced inside the bench, never alone.
# The producers: the REAL KWin script sky-popups (the repo copy, loaded into the bench KWin), a stand-in for sky-menud's bus face
# (lib/fake-menud.py: the real daemon needs GTK and the whole menus block), and the Rust panel as the server of org.sky.PopupState.
PANEL_LOG="${PANEL_LOG:-$PANEL_BENCH_DIR/panel.wl.log}"
RUNFILE="$XDG_RUNTIME_DIR/sky-menu-open"
# start_menud [args]: the stand-in on the private bus; menud_pid
start_menud() {
    python3 "$here/lib/fake-menud.py" "$@" >>"$PANEL_BENCH_DIR/menud.log" 2>&1 &
    menud_pid=$!
    local i
    for ((i=0; i<50; ++i)); do bus_has org.sky.Menu && return 0; sleep .2; done
    echo 'FAIL: fake menud did not take its name'; return 1
}
# menu_call <method> args...: what the panel's click will call after step 2.4a (ToggleAt name x y)
menu_call() { qdbus6 org.sky.Menu /Menu "org.sky.Menu.$1" "${@:2}" >>"$PANEL_BENCH_DIR/menu-calls.log" 2>&1; }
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
# state_ere <centre ERE> <y ERE>: the ERE of a popup-state line (the log prints the JSON text Debug-quoted: centre\": 1431.0, \"y\": 47.0)
state_ere() { echo "event=popup-state json=.*centre[^:]*: $1, [^:]*: $2"; }
NULL_STATE='event=popup-state json=.*centre[^:]*: null, [^:]*: null'
