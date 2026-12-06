# helpers of the state-input scenarios (plan step 1.7: fullscreen, screen-off, state-loss); sourced inside the bench, never alone.
# Identity of windows created by start_window. The copied QML runtime supplies the
# final component; QML sets the domain before it creates the Wayland toplevel.
BENCH_WINDOW_APP=org.sky.bench-window
if [[ -n ${PANEL_BENCH_DIR:-} ]]; then
    PANEL_LOG="${PANEL_LOG:-$PANEL_BENCH_DIR/panel.log}"
    PANEL_WIRE="${PANEL_WIRE:-$PANEL_BENCH_DIR/panel.wl.log}"
fi
# log_n: number of lines of the panel log now (a position to ask "what happened since")
log_n() { wc -l <"$PANEL_LOG"; }
# ev_since <n>: the panel's own `sky-panel: event=` lines after line n
ev_since() { tail -n +"$(( $1 + 1 ))" "$PANEL_LOG" | grep -a 'sky-panel: event=' || :; }
# expect_ev <n> <ERE> <count> <label>: exactly <count> event lines after line n match
expect_ev() {
    local got
    got=$(ev_since "$1" | grep -aEc -- "$2" || :)
    if [[ $got == "$3" ]]; then echo "OK   $4 ($got x /$2/)"; else echo "FAIL $4: want $3 x /$2/, got $got"; ev_since "$1" | head -30 | sed 's/^/     /'; return 1; fi
}
# mark_time <label>: epoch seconds of the last mark with this label
mark_time() { awk -v m="$1" 'index($0, " " m) { t = $1 } END { print t }' "$PANEL_BENCH_DIR/marks.txt"; }
# commits_between <label0> <label1>: total wl_surface.commit of the panel's layer surfaces between two marks
commits_between() {
    python3 "$here/lib/wlcheck.py" idle "$PANEL_WIRE" "$(mark_time "$1")" "$(mark_time "$2")" | awk '/^IDLE .*commits=/ { split($0, a, "commits="); split(a[2], b, " "); s += b[1] } END { print s + 0 }'
}
# ctxt_switches <pid>: voluntary + involuntary context switches summed over all threads (a thread that sleeps in poll adds none)
ctxt_switches() {
    cat /proc/"$1"/task/*/status 2>/dev/null | awk '/ctxt_switches/ { s += $2 } END { print s + 0 }'
}
# threads <pid>: thread count
threads() { ls /proc/"$1"/task 2>/dev/null | wc -l; }
# thread_switches <pid>: one line per thread "comm tid switches" (diagnosis of a wake-up: which thread)
thread_switches() {
    local t
    for t in /proc/"$1"/task/*; do
        printf '%s %s %s\n' "$(cat "$t/comm" 2>/dev/null)" "$(basename "$t")" "$(awk '/ctxt_switches/ { s += $2 } END { print s + 0 }' "$t/status" 2>/dev/null)"
    done
}

# ---- producers of the state inputs (the ORIGINALS stay: genmond's wallpaper half + the star-time KWin script; a stand-in only
# where the bench has none: the screen locker) ----
# start_genmond: the real sky-genmond (the Rust binary GENMOND_BIN, default rust/target/debug/sky-genmond) on the private bus; it
# loads the real sky-wallpaper-state.js (the installed one; BENCH_WALLPAPER_SCRIPT names another copy, e.g. star-time's tree before
# its install) into the bench KWin and publishes /org/sky/Genmon/state and /fire. SKY_PANEL_BIN is only where
# it looks for sky-fire-digits: the tree's copy is on it (the Python daemon found that copy next to itself).
start_genmond() {
    local bin=${GENMOND_BIN:-$repo/rust/target/debug/sky-genmond}
    [[ -x $bin ]] || { echo "FAIL: no built sky-genmond at $bin (cargo build -p sky-genmond, or set GENMOND_BIN)"; return 1; }
    SKY_PANEL_BIN="$PANEL_BENCH_DIR/bin:$repo/desktop-hosts/spectre/bin" SKY_DESKTOP_SHARE="$repo/desktop/share/sky-desktop" \
        SKY_WALLPAPER_SCRIPT="${BENCH_WALLPAPER_SCRIPT:-$BENCH_OWNER_HOME/.local/share/sky-desktop/sky-wallpaper-state.js}" \
        "$bin" >>"$PANEL_BENCH_DIR/genmond.log" 2>&1 &
    genmond_pid=$!
    local i
    for ((i=0; i<50; ++i)); do bus_has org.sky.WallpaperState && return 0; sleep .2; done
    echo 'FAIL: genmond did not take its name'; return 1
}
# start_saver [active]: the stand-in screen locker; flip_saver toggles it (ActiveChanged)
start_saver() {
    python3 "$here/lib/fake-screensaver.py" "$@" >>"$PANEL_BENCH_DIR/saver.log" 2>&1 &
    saver_pid=$!
    local i
    for ((i=0; i<50; ++i)); do bus_has org.freedesktop.ScreenSaver && return 0; sleep .2; done
    echo 'FAIL: fake screensaver did not take its name'; return 1
}
flip_saver() { kill -USR1 "$saver_pid"; }
# genmon_state: the state Json genmond serves now
genmon_state() { qdbus6 org.sky.WallpaperState /org/sky/Genmon/state org.freedesktop.DBus.Properties.Get org.sky.Genmon.Item Json 2>&1; }
# window_info <tag> <caption>: `output=<name> fullScreen=<bool> layer=<n>` of the window with that caption
window_info() {
    kwin_print "$1" 'var o = "none";
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") o = "output=" + ws[i].output.name + " fullScreen=" + ws[i].fullScreen + " layer=" + ws[i].layer }
print("@TAG@ " + o)'
}
# set_fullscreen <tag> <caption> true|false
set_fullscreen() {
    kwin_print "$1" 'var done = "no";
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") { ws[i].fullScreen = '"$3"'; done = "yes" } }
print("@TAG@ " + done)'
}
# activate_window <tag> <caption>: make it the active window (KWin then decides which windows stand above the panels)
activate_window() {
    kwin_print "$1" 'var done = "no";
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].caption == "'"$2"'") { workspace.activeWindow = ws[i]; done = "yes" } }
print("@TAG@ " + done)'
}
# dock_layers <tag>: `class=sky-panel@Virtual-0:3 class=sky-panel@Virtual-1:3` (layer of each dock window)
dock_layers() {
    kwin_print "$1" 'var p = [];
var ws = workspace.windowList();
for (var i = 0; i < ws.length; i++) { if (ws[i].dock) p.push(ws[i].resourceClass + "@" + ws[i].output.name + ":" + ws[i].layer) }
print("@TAG@ " + p.sort().join(" "))'
}
# bench client window with a caption: shown on the default output, left running; `win_pid` is its pid
start_window() {
    local app_name=${BENCH_WINDOW_APP##*.} app_domain=${BENCH_WINDOW_APP%.*} domain='' runtime="$PANEL_BENCH_DIR/bin/${BENCH_WINDOW_APP##*.}"
    while [[ $app_domain == *.* ]]; do
        domain="${domain:+$domain.}${app_domain##*.}"
        app_domain=${app_domain%.*}
    done
    domain="${domain:+$domain.}$app_domain"
    if [[ ! -x $runtime ]]; then
        cp "$(readlink -f "$(command -v qml6)")" "$runtime" || return 1
        chmod +x "$runtime" || return 1
    fi
    cat >"$PANEL_BENCH_DIR/win-$1.qml" <<QML
import QtQuick
import QtQuick.Window
QtObject {
    property Component windowFactory: Component {
        Window { visible: true; title: "$1"; width: 500; height: 300; color: "#303030"
            Timer { interval: 170000; running: true; onTriggered: Qt.quit() } }
    }
    Component.onCompleted: {
        Qt.application.name = "$app_name"
        Qt.application.domain = "$domain"
        windowFactory.createObject(null)
    }
}
QML
    QT_QPA_PLATFORM=wayland "$runtime" "$PANEL_BENCH_DIR/win-$1.qml" >"$PANEL_BENCH_DIR/win-$1.log" 2>&1 &
    win_pid=$!
    sleep 3
}
# last_verdict <n> <output>: `true|false` = the last fire-visible verdict of that output after log line n (`none` if there is none)
last_verdict() { ev_since "$1" | grep -a "event=fire-visible output=$2 " | tail -1 | sed -n 's/.* visible=\([a-z]*\).*/\1/p' | grep . || echo none; }
# wait_until <seconds> <cmd...>: re-run the command until it succeeds (the panel and KWin answer in milliseconds; this only bounds the wait)
wait_until() { local t=$1 i; shift; for ((i=0; i<t*5; ++i)); do "$@" >/dev/null 2>&1 && return 0; sleep .2; done; return 1; }
