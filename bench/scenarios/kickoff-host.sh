# parity: WIN-011
# parity: LIF-008
# kickoff-host (plan step 5.4, decision V2): the Rust panel's launcher host (src/dbus/plasmashell.rs) on a private plasmashell WITHOUT panels.
#   1 start: every output's desktop containment gets exactly one stock kickoff, from the panel's own log line (status=added)
#   2 invokeShortcut "activate application launcher" with the pointer on each output: the popup opens on that output; its position is compared
#     with the original's (oracle/kickoff-place/outputs2/popups.txt: panel host = origin + (0,47), 655x522)
#   3 hotplug Virtual-1 off/on: no second kickoff (status=present); with its kickoff removed first (a fresh output) it is added once
#   4 which kickoff does Meta pick: the kickoff of the second output removed, pointer on it -> where does the popup open
#   3c (review R-14) Virtual-1 moves (kscreen-doctor position 2880,300) and is rescaled (scale 1), then put back: after each change the panel
#     re-declares the available rect (a `kickoff-host-strut` line with the new geometry) and the popup opens at origin + (0,47) +-1 (before the
#     fix it opened 43 px too high after the move). The rows are labelled host-moved / host-rescaled / host-restored in popups.txt.
#   (visibility) the host draws nothing on the desktop: the wallpaper around it is pixel-equal with and without it
#   5 the panel restarts: nothing is added twice; a kickoff that lives in a STOCK PANEL containment of the screen counts as present and the
#     panel containment is not changed
#   6 (review R-13, F3b) cold start: plasmashell is restarted while the panel runs; with the KWin script sky-desktop-ready loaded (bench only)
#     the panel logs `kickoff-host-desktop-ready` per output and every output ends with one kickoff, popup at origin + (0,47) (rows host-cold);
#     an output that answered no-screen/no-desktop is asked again after its report (lib/retrycheck.py). 6b the same for a re-plugged output.
#     Whether the race (panel's first ensure earlier than plasmashell's containment) happens is not forced: COLD_FIRST_ANSWERS / EMPTY_ANSWER say.
# Outputs: PANEL_BENCH_OUT (must be under /tmp: /home is read-only in the bench, P81; default: evidence/ in the run dir, which run.sh removes after
#   a PASS, so set PANEL_BENCH_OUT=/tmp/<name> to keep): popups.txt, host-log.txt, counts.txt, host-visible.png, host-gone.png
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
# The owner's sky plasma theme AS IT IS IN THE REPO, copied into the private XDG_DATA_HOME (never ~/.local/share): it carries the transparent
# widgets/background.svg (step 5.4-close, owner Q5) that the launcher host needs: without it a desktop kickoff is drawn with the stock frame and
# the popup lands 3 px low (P59; STRUT_TOP in src/dbus/plasmashell.rs is measured against this theme). No private copy of the svg any more.
scenario_prepare() {
    local theme=$repo/desktop-hosts/spectre/share/plasma/desktoptheme/sky
    [[ -f $theme/widgets/background.svg ]] || { echo "FAIL: $theme/widgets/background.svg is missing from the repo theme (step 5.4-close)" >&2; exit 2; }
    mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme"
    cp -a "$theme" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
    printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
}
kh_outputs() {   # name x y w h scale
    local name sc g
    while read -r name sc; do
        g=$(evaluate 'var i=screenForConnector("'"$name"'"); if (i < 0) { print("") } else { var g=screenGeometry(i); print(g.x+" "+g.y+" "+g.width+" "+g.height) }' 2>/dev/null)
        [[ -n $g ]] && echo "$name $g $sc"
    done < <(kscreen-doctor -j | python3 -c '
import json, sys
for o in json.load(sys.stdin)["outputs"]:
    if o.get("enabled") and o.get("connected"):
        print(o["name"], o["scale"])')
}
# kh_count <connector>: number of kickoff applets in desktop containments / panel containments of that screen, "desk=N panel=M"
kh_count() {
    evaluate 'var i=screenForConnector("'"$1"'"); var d=0, p=0; desktops().forEach(function(c){ if (c.screen===i) d+=c.widgets("org.kde.plasma.kickoff").length }); panels().forEach(function(c){ if (c.screen===i) p+=c.widgets("org.kde.plasma.kickoff").length }); print("desk="+d+" panel="+p)'
}
kh_counts() { local n x y w h sc out=''; while read -r n x y w h sc; do out+="$n:$(kh_count "$n") "; done < <(kh_outputs); echo "${out% }"; }
kh_hostlog() { grep -a 'event=kickoff-host' "$PANEL_BENCH_DIR/panel.wl.log" | sed 's/^[^s]*sky-panel: //'; }
kh_open() {  # kh_open <label> <pointer x> <pointer y>
    local active
    finput move 20 20; sleep .5
    finput move "$2" "$3"; sleep 1.2
    active=$(qdbus6 org.kde.KWin /KWin org.kde.KWin.activeOutputName 2>&1)
    mark "OPEN $1 active=$active"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3.5
    mark "CLOSE $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 2.5
}
kh_open_all() {  # kh_open_all <prefix>
    local name x y w h sc
    while read -r name x y w h sc; do kh_open "$1 $name scale=$sc origin=$x,$y logical=${w}x${h}" $((x + w / 2)) $((y + h / 2)); done < <(kh_outputs)
}
# kh_geom <connector>: "x,y,w,h" of the screen as plasmashell has it
kh_geom() { kh_outputs | awk -v n="$1" '$1 == n { print $2 "," $3 "," $4 "," $5 }'; }
# kh_wait_strut <connector> <x,y,w,h>: the panel logged a re-declaration for exactly that geometry (an event of the panel's log, not a poll
# of plasmashell); bounded at 15 s
kh_wait_strut() {
    local i
    for i in $(seq 30); do
        grep -aq "event=kickoff-host-strut output=$1 geometry=$2 strut=set" "$PANEL_BENCH_DIR/panel.wl.log" && return 0
        sleep .5
    done
    return 1
}
# the cold-start plasmashell (step 6) is a second process with a trace of its own (object ids start again): its host-cold rows come from it
kh_popups() {
    python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" | grep -av '^POPUP host-cold '
    [[ ! -f $PANEL_BENCH_DIR/plasmashell-cold.log ]] || python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell-cold.log" "$PANEL_BENCH_DIR/marks.txt" | grep -a '^POPUP host-cold '
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    local out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR/evidence} rc=0 c
    mkdir -p "$out"
    sleep 6
    kh_outputs | tee "$out/outputs-logical.txt"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames 2>&1 | grep -i launcher >/dev/null || { echo 'KICKOFF_SHORTCUT_NOT_REGISTERED'; return 1; }
    # 1 start
    c=$(kh_counts); echo "COUNTS start: $c" | tee -a "$out/counts.txt"
    [[ $c == 'Virtual-1:desk=1 panel=0 Virtual-0:desk=1 panel=0' || $c == 'Virtual-0:desk=1 panel=0 Virtual-1:desk=1 panel=0' ]] || { echo 'FAIL: not exactly one kickoff per desktop at start'; rc=1; }
    [[ $(kh_hostlog | grep -c 'status=added') == 2 ]] || { echo 'FAIL: expected two status=added lines at start'; rc=1; }
    kh_hostlog | tee "$out/host-log.txt"
    # 2 the popup per output
    kh_open_all 'host'
    # 3 hotplug: Virtual-1 off/on with its kickoff in place
    mark 'hotplug present'
    output_cmd disable Virtual-1 || return 1; sleep 4
    output_cmd enable Virtual-1 || return 1; sleep 8
    c=$(kh_counts); echo "COUNTS after replug (kickoff kept): $c" | tee -a "$out/counts.txt"
    [[ $(grep -c . <<<"$c") == 1 && $c != *'desk=2'* && $c != *'desk=0'* ]] || { echo 'FAIL: replug changed the number of kickoffs'; rc=1; }
    kh_hostlog | tail -3
    kh_open_all 'host-after-replug'
    # 3b a fresh output: its kickoff is gone, the replug brings exactly one back
    mark 'hotplug fresh'
    evaluate 'var i=screenForConnector("Virtual-1"); desktops().forEach(function(c){ if (c.screen===i) c.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); print("removed")' >/dev/null
    sleep 1; echo "COUNTS before fresh replug: $(kh_counts)" | tee -a "$out/counts.txt"
    output_cmd disable Virtual-1 || return 1; sleep 4
    output_cmd enable Virtual-1 || return 1; sleep 8
    c=$(kh_counts); echo "COUNTS after replug (kickoff removed): $c" | tee -a "$out/counts.txt"
    [[ $c != *'desk=2'* && $c != *'desk=0'* ]] || { echo 'FAIL: fresh output did not get exactly one kickoff'; rc=1; }
    kh_hostlog | tail -3
    kh_open_all 'host-after-fresh'
    # 3c R-14: Virtual-1 moves, is rescaled, is put back; each time the strut follows and the popup stays at origin + (0, 47)
    local g
    mark 'output moved'
    kscreen-doctor 'output.Virtual-1.position.2880,300' >/dev/null 2>&1 || { echo 'FAIL: kscreen-doctor could not move Virtual-1'; return 1; }
    sleep 3; g=$(kh_geom Virtual-1); echo "GEOM moved: $g" | tee -a "$out/counts.txt"
    [[ $g == 2880,300,* ]] || { echo "FAIL: Virtual-1 did not move (geometry $g)"; rc=1; }
    kh_wait_strut Virtual-1 "$g" || { echo "FAIL: no kickoff-host-strut line for the moved Virtual-1 ($g)"; rc=1; }
    kh_open_all 'host-moved'
    mark 'output rescaled'
    kscreen-doctor 'output.Virtual-1.scale.1' >/dev/null 2>&1 || { echo 'FAIL: kscreen-doctor could not rescale Virtual-1'; return 1; }
    sleep 3; g=$(kh_geom Virtual-1); echo "GEOM rescaled: $g" | tee -a "$out/counts.txt"
    [[ $g == 2880,300,2880,1800 ]] || { echo "FAIL: Virtual-1 was not rescaled to 1.0 (geometry $g)"; rc=1; }
    kh_wait_strut Virtual-1 "$g" || { echo "FAIL: no kickoff-host-strut line for the rescaled Virtual-1 ($g)"; rc=1; }
    kh_open_all 'host-rescaled'
    mark 'output restored'
    kscreen-doctor 'output.Virtual-1.position.2880,0' 'output.Virtual-1.scale.1.4' >/dev/null 2>&1 || { echo 'FAIL: kscreen-doctor could not restore Virtual-1'; return 1; }
    sleep 3; g=$(kh_geom Virtual-1); echo "GEOM restored: $g" | tee -a "$out/counts.txt"
    [[ $g == 2880,0,2057,1286 ]] || { echo "FAIL: Virtual-1 was not restored (geometry $g)"; rc=1; }
    kh_wait_strut Virtual-1 "$g" || { echo "FAIL: no kickoff-host-strut line for the restored Virtual-1 ($g)"; rc=1; }
    kh_open_all 'host-restored'
    kh_hostlog | tail -4
    # the host draws nothing: Virtual-0 (scale 1.0) around the applet with it and without it
    finput move 1440 900; sleep 1
    shotm host-visible; cp "$PANEL_BENCH_DIR/host-visible.png" "$out/"
    # 4 Meta with only one host: remove Virtual-0's kickoff, pointer on Virtual-0
    mark 'only one host'
    evaluate 'var i=screenForConnector("Virtual-0"); desktops().forEach(function(c){ if (c.screen===i) c.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); print("removed")' >/dev/null
    sleep 2; echo "COUNTS one host: $(kh_counts)" | tee -a "$out/counts.txt"
    finput move 1440 900; sleep 1
    shotm host-gone; cp "$PANEL_BENCH_DIR/host-gone.png" "$out/"
    python3 - "$PANEL_BENCH_DIR/host-visible.png" "$PANEL_BENCH_DIR/host-gone.png" <<'PY' | tee -a "$out/counts.txt" || { echo 'FAIL: the host is visible on the desktop'; rc=1; }
import sys
from PIL import Image, ImageChops
a, b = (Image.open(p).convert('RGB') for p in sys.argv[1:3])
box = (0, 470, 200, 680)   # around the applet (x 16.., y 555.., 64 px) of Virtual-0 at scale 1.0
d = ImageChops.difference(a.crop(box), b.crop(box)).getbbox()
print(f"VISIBLE_DIFF size={a.size} box={box} diff_bbox={d}")
sys.exit(0 if d is None else 1)
PY
    kh_open_all 'single-host'
    # 5 panel restart: restores Virtual-0 once and adds nothing twice
    mark 'panel restart'
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel2.wl.log" || return 1
    sleep 4
    c=$(kh_counts); echo "COUNTS after panel restart: $c" | tee -a "$out/counts.txt"
    [[ $c != *'desk=2'* && $c != *'desk=0'* ]] || { echo 'FAIL: restart left a number of kickoffs other than one per desktop'; rc=1; }
    grep -a 'event=kickoff-host' "$PANEL_BENCH_DIR/panel2.wl.log" | sed 's/^[^s]*sky-panel: //' | tee -a "$out/host-log.txt"
    # 5b a kickoff in a stock panel containment counts as present; the panel is not modified
    mark 'stock panel holds the kickoff'
    local pj
    pj=$(evaluate 'var i=screenForConnector("Virtual-0"); desktops().forEach(function(c){ if (c.screen===i) c.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); var p=new Panel; p.location="top"; p.height=47; p.screen=i; p.alignment="left"; p.length=60; p.addWidget("org.kde.plasma.kickoff"); print("panel#"+p.id)')
    echo "STOCK_PANEL $pj"
    sleep 3
    local before after
    before=$(evaluate 'var o=[]; panels().forEach(function(p){ o.push("panel#"+p.id+" screen="+p.screen+" loc="+p.location+" h="+p.height+" w="+p.widgetIds.join("+")) }); print(o.join(" | "))')
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel3.wl.log" || return 1
    sleep 4
    after=$(evaluate 'var o=[]; panels().forEach(function(p){ o.push("panel#"+p.id+" screen="+p.screen+" loc="+p.location+" h="+p.height+" w="+p.widgetIds.join("+")) }); print(o.join(" | "))')
    echo "PANELS before=[$before] after=[$after]" | tee -a "$out/counts.txt"
    [[ $before == "$after" ]] || { echo 'FAIL: a panel containment changed'; rc=1; }
    c=$(kh_counts); echo "COUNTS stock panel host: $c" | tee -a "$out/counts.txt"
    [[ $c == *'Virtual-0:desk=0 panel=1'* ]] || { echo 'FAIL: kickoff in the stock panel was not recognised (duplicate added or removed)'; rc=1; }
    grep -a 'event=kickoff-host' "$PANEL_BENCH_DIR/panel3.wl.log" | sed 's/^[^s]*sky-panel: //' | tee -a "$out/host-log.txt"
    # 6 (review R-13, F3b) cold start: plasmashell is stopped and started again while the panel runs, with no panels and no kickoff in its
    #   configuration. The panel's `ensure` at ShellUp may find no screen / no desktop yet (it says so in its log); the KWin script
    #   sky-desktop-ready (loaded here only, never enabled in the live session) reports plasmashell's desktop window, the panel asks again.
    #   Asserted from the panel's log after the restart: a `kickoff-host-desktop-ready` line per output, `added`/`present` for each output
    #   (whatever the first answer was: whether the race produced no-screen/no-desktop is printed as COLD_FIRST_ANSWERS), one kickoff per
    #   desktop, the popup at origin + (0,47) (rows host-cold, in the parity check below).
    mark 'cold start'
    evaluate 'panels().forEach(function(p){ p.remove() }); desktops().forEach(function(c){ c.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); print("clean")' >/dev/null
    sleep 1
    local sid cold_from cold_log
    cold_log=$PANEL_BENCH_DIR/panel3.wl.log
    sid=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$repo/desktop-hosts/spectre/share/kwin/scripts/sky-desktop-ready/contents/code/main.js" sky-desktop-ready) || { echo 'FAIL: cannot load sky-desktop-ready'; return 1; }
    qdbus6 org.kde.KWin "/Scripting/Script$sid" org.kde.kwin.Script.run >/dev/null 2>&1 || { echo 'FAIL: cannot run sky-desktop-ready'; return 1; }
    sleep 1
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null
    sleep 1
    cold_from=$(grep -ac . "$cold_log")
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-cold.log" 2>&1 &
    shell_pid=$!
    export shell_pid
    local i got=0
    for i in $(seq 80); do   # bounded at 40 s: the panel's own log is the event (two outputs answered added/present after the restart)
        got=$(tail -n +$((cold_from + 1)) "$cold_log" | grep -a 'event=kickoff-host ' | grep -ac 'status=\(added\|present\)')
        [[ $got -ge 2 ]] && break
        sleep .5
    done
    sleep 2
    tail -n +$((cold_from + 1)) "$cold_log" | grep -a 'event=kickoff-host' | sed 's/^[^s]*sky-panel: //' | tee -a "$out/host-log.txt" >"$PANEL_BENCH_DIR/cold-log.txt"
    cat "$PANEL_BENCH_DIR/cold-log.txt"
    echo "COLD_FIRST_ANSWERS: $(grep -a 'event=kickoff-host ' "$PANEL_BENCH_DIR/cold-log.txt" | sed 's/.*output=\(\S*\) status=\(\S*\).*/\1=\2/' | tr '\n' ' ')" | tee -a "$out/counts.txt"
    [[ $(grep -ac 'status=\(added\|present\)' "$PANEL_BENCH_DIR/cold-log.txt") -ge 2 ]] || { echo 'FAIL: cold start: not every output got added/present'; rc=1; }
    [[ $(grep -ac 'event=kickoff-host-desktop-ready' "$PANEL_BENCH_DIR/cold-log.txt") -ge 2 ]] || { echo 'FAIL: cold start: no desktop-ready report per output'; rc=1; }
    ! grep -aq 'kickoff-host-failed' "$PANEL_BENCH_DIR/cold-log.txt" || { echo 'FAIL: cold start: an ensure call failed'; rc=1; }
    # an output that answered no-screen/no-desktop must have been asked again after its desktop-ready (EMPTY_ANSWER/RETRY lines say if the race happened)
    python3 "$here/lib/retrycheck.py" "$PANEL_BENCH_DIR/cold-log.txt" cold || { echo 'FAIL: cold start: an output without a host was not asked again'; rc=1; }
    c=$(kh_counts); echo "COUNTS after cold start: $c" | tee -a "$out/counts.txt"
    [[ $(grep -o 'desk=1 panel=0' <<<"$c" | grep -c .) == 2 ]] || { echo 'FAIL: cold start: not exactly one kickoff per desktop'; rc=1; }
    kh_open_all 'host-cold'
    # 6b a monitor plasmashell has no containment for: Virtual-1 goes away, its (screen-less) desktop containment is removed, it comes back.
    #   plasmashell builds a new containment and shows its desktop window while the panel asks about the same output: whether the panel's first
    #   ensure is early enough to get no-screen/no-desktop is a race (EMPTY_ANSWER lines say; none = it was not early, nothing to retry)
    mark 'fresh monitor'
    cold_from=$(grep -ac . "$cold_log")
    output_cmd disable Virtual-1 || return 1; sleep 4
    evaluate 'desktops().forEach(function(c){ if (c.screen < 0) c.remove() }); print("removed")' >/dev/null
    output_cmd enable Virtual-1 || return 1; sleep 10
    tail -n +$((cold_from + 1)) "$cold_log" | grep -a 'event=kickoff-host' | sed 's/^[^s]*sky-panel: //' | tee -a "$out/host-log.txt" >"$PANEL_BENCH_DIR/fresh-log.txt"
    cat "$PANEL_BENCH_DIR/fresh-log.txt"
    python3 "$here/lib/retrycheck.py" "$PANEL_BENCH_DIR/fresh-log.txt" fresh || { echo 'FAIL: fresh monitor: an output without a host was not asked again'; rc=1; }
    c=$(kh_counts); echo "COUNTS after fresh monitor: $c" | tee -a "$out/counts.txt"
    [[ $(grep -o 'desk=1 panel=0' <<<"$c" | grep -c .) == 2 ]] || { echo 'FAIL: fresh monitor: not exactly one kickoff per desktop'; rc=1; }
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript sky-desktop-ready >/dev/null 2>&1 || :
    mark end
    kh_popups | tee "$out/popups.txt"
    # parity with the original (oracle/kickoff-place/outputs2/popups.txt: origin + (0, 47)), +-1 px; size is a recorded difference (D-6)
    python3 - "$out/popups.txt" <<'PY' || { echo 'FAIL: popup position differs from the original by more than 1 px'; rc=1; }
import re, sys
bad = ok = 0
for line in open(sys.argv[1]):
    m = re.match(r'POPUP (host\S*) (\S+) scale=\S+ origin=(-?\d+),(-?\d+) .*pos=\((-?\d+), (-?\d+)\)', line)
    if not m:
        continue
    dx, dy = int(m[5]) - int(m[3]), int(m[6]) - int(m[4]) - 47
    good = abs(dx) <= 1 and abs(dy) <= 1
    print(f"PARITY {m[1]} {m[2]} dx={dx} dy={dy} {'ok' if good else 'FAIL'}")
    ok += good; bad += not good
print(f"PARITY_ROWS ok={ok} bad={bad}")
sys.exit(0 if ok >= 14 and bad == 0 else 1)   # 6 rows before the R-14 step + 6 of host-moved/-rescaled/-restored + 2 of host-cold (2 outputs each)
PY
    panel_alive || rc=1
    return "$rc"
}
