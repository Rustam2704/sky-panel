# The private Plasma host: one Kickoff in a top org.sky.svc panel per output.
# Meta's plasmashell action must choose the active output and place the popup at origin + (0,47).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() {
    local theme=$repo/desktop-hosts/spectre/share/plasma/desktoptheme/sky
    local pkg=$repo/desktop-hosts/spectre/share/plasma/plasmoids/org.sky.svc
    [[ -f $theme/widgets/background.svg && -f $pkg/contents/ui/main.qml ]] || { echo 'FAIL: Sky Plasma theme or service containment is missing'; exit 2; }
    mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme" "$XDG_DATA_HOME/plasma/plasmoids"
    cp -a "$theme" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
    cp -a "$pkg" "$XDG_DATA_HOME/plasma/plasmoids/org.sky.svc"
    # the host's launcher is the panel's own package; it is on disk before plasmashell starts so that plasmashell knows it (the panel
    # writes it too, from the binary; scenario autostart-menu is the one that proves that write)
    cp -a "$proj/dist/plasmoids/org.sky.kickoff" "$XDG_DATA_HOME/plasma/plasmoids/org.sky.kickoff"
    printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
}
kh_outputs() {   # connector, logical x y width height, scale
    local name sc g
    while read -r name sc; do
        g=$(evaluate 'var i=screenForConnector("'"$name"'"); if (i < 0) print(""); else { var g=screenGeometry(i); print(g.x+" "+g.y+" "+g.width+" "+g.height) }' 2>/dev/null)
        [[ -z $g ]] || echo "$name $g $sc"
    done < <(kscreen-doctor -j | python3 -c 'import json,sys
for o in json.load(sys.stdin)["outputs"]:
    if o.get("enabled") and o.get("connected"): print(o["name"],o["scale"])')
}
kh_count() {
    evaluate 'var i=screenForConnector("'"$1"'"); var d=0,t=0,b=0; desktops().forEach(function(c){ if(c.screen===i) d+=c.widgets("org.sky.kickoff").length }); panels().forEach(function(c){ if(c.screen!==i) return; var n=c.widgets("org.sky.kickoff").length; if(c.type==="org.sky.svc" && c.location==="top") t+=n; else b+=n }); print("desk="+d+" top="+t+" other="+b)' 2>/dev/null
}
kh_check_counts() {
    local label=$1 n x y w h sc c rc=0
    while read -r n x y w h sc; do
        c=$(kh_count "$n")
        echo "COUNT $label $n $c" | tee -a "$KH_OUT/counts.txt"
        [[ $c == 'desk=0 top=1 other=0' ]] || rc=1
    done < <(kh_outputs)
    [[ $rc == 0 ]] || echo "FAIL: $label: expected exactly one top panel Kickoff per output"
    return "$rc"
}
kh_panel_state() {
    evaluate 'var a=[]; panels().forEach(function(p){ if(p.type!=="org.sky.svc") return; a.push("PANEL screen="+p.screen+" location="+p.location+" alignment="+p.alignment+" length="+p.length+" min="+p.minimumLength+" max="+p.maximumLength+" height="+p.height+" hiding="+p.hiding+" floating="+p.floating+" kickoff="+p.widgets("org.sky.kickoff").length) }); print(a.join("\n"))' 2>/dev/null
}
kh_panel_rects() {   # KWin frame geometry of the top Plasma panel windows, in logical px
    local label=$1 rows
    rows=$(kwin_print "kh-$label" 'var rows=[]; workspace.windowList().forEach(function(w){ var g=w.frameGeometry; rows.push({cls:String(w.resourceClass),caption:w.caption,output:w.output?w.output.name:"",x:g.x,y:g.y,width:g.width,height:g.height}) }); print("@TAG@ "+JSON.stringify(rows))') || return 1
    python3 - "$label" "$rows" "$KH_OUT/panel-rects.txt" <<'PY'
import json,sys
label,rows,path=sys.argv[1],json.loads(sys.argv[2]),sys.argv[3]
found=[]
with open(path,'a') as f:
    for w in rows:
        if 'plasmashell' in w['cls'].lower() and w['width'] <= 200 and 20 <= w['height'] <= 60:
            line=f"PANEL_RECT {label} {w['output']} x={w['x']} y={w['y']} w={w['width']} h={w['height']} class={w['cls']}"
            print(line); f.write(line+'\n'); found.append(w)
print(f"PANEL_RECT_ROWS {label} count={len(found)}")
sys.exit(0 if len(found)==2 else 1)
PY
}
kh_open() {   # label, pointer x/y; the plasmashell global launcher action is Meta/Alt+F1's target
    finput move 20 20; sleep .4
    finput move "$2" "$3"; sleep 1
    mark "OPEN $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null
    sleep 2.5
    mark "CLOSE $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null
    sleep 1
}
kh_open_all() {
    local n x y w h sc
    while read -r n x y w h sc; do kh_open "$1 $n scale=$sc origin=$x,$y logical=${w}x${h}" $((x+w/2)) $((y+h/2)); done < <(kh_outputs)
}
kh_popups() {
    python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" | grep -av '^POPUP host-cold '
    [[ ! -f $PANEL_BENCH_DIR/plasmashell-cold.log ]] || python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell-cold.log" "$PANEL_BENCH_DIR/marks.txt" | grep -a '^POPUP host-cold '
}
kh_apple_click() {
    local x=$1 n
    n=$(wc -l <"$PANEL_LOG")
    mark "APPLE $x"
    finput left "$x" 20; sleep 1.5
    if tail -n +$((n+1)) "$PANEL_LOG" | grep -aq 'event=press item=apple'; then
        echo "APPLE_CLICK x=$x y=20 press=yes" | tee -a "$KH_OUT/apple-clicks.txt"
    else
        echo "APPLE_CLICK x=$x y=20 press=NO" | tee -a "$KH_OUT/apple-clicks.txt"
        return 1
    fi
    finput left 600 400; sleep .4
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    KH_OUT=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR/evidence}
    mkdir -p "$KH_OUT"
    local rc=0 g n
    sleep 5
    kh_outputs | tee "$KH_OUT/outputs-logical.txt"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames | grep -i launcher >/dev/null || { echo 'FAIL: launcher shortcut missing'; return 1; }
    kh_check_counts start || rc=1
    kh_panel_state | tee "$KH_OUT/panels.txt"
    kh_panel_rects start || { echo 'FAIL: top Plasma panel window rects not found'; rc=1; }
    kh_apple_click 8 || rc=1
    kh_apple_click 12 || rc=1
    kh_open_all host

    output_cmd disable Virtual-1 || return 1; sleep 3
    output_cmd enable Virtual-1 || return 1; sleep 6
    kh_check_counts replug || rc=1
    kh_open_all host-after-replug

    # Remove the top Kickoff in the private shell; the next output event must restore just that applet.
    evaluate 'var i=screenForConnector("Virtual-1"); panels().forEach(function(p){ if(p.screen===i && p.type==="org.sky.svc" && p.location==="top") p.widgets("org.sky.kickoff").forEach(function(w){w.remove()}) }); print("removed")' >/dev/null
    output_cmd disable Virtual-1 || return 1; sleep 3
    output_cmd enable Virtual-1 || return 1; sleep 6
    kh_check_counts fresh-replug || rc=1
    kh_open_all host-after-fresh

    kscreen-doctor 'output.Virtual-1.position.2880,300' >/dev/null || return 1; sleep 3
    g=$(kh_outputs | awk '$1=="Virtual-1" {print $2","$3","$4","$5}')
    echo "GEOM moved $g" | tee -a "$KH_OUT/counts.txt"
    kh_open_all host-moved
    kscreen-doctor 'output.Virtual-1.scale.1' >/dev/null || return 1; sleep 3
    g=$(kh_outputs | awk '$1=="Virtual-1" {print $2","$3","$4","$5}')
    echo "GEOM rescaled $g" | tee -a "$KH_OUT/counts.txt"
    kh_open_all host-rescaled
    kscreen-doctor 'output.Virtual-1.position.2880,0' 'output.Virtual-1.scale.1.4' >/dev/null || return 1; sleep 3
    kh_open_all host-restored
    kh_check_counts restored || rc=1
    kh_panel_rects restored || rc=1

    # A legacy desktop copy carrying the host's exact blank icon is retired on the next ensure.
    evaluate 'var i=screenForConnector("Virtual-0"); desktops().forEach(function(d){if(d.screen===i){var w=d.addWidget("org.kde.plasma.kickoff",14,512,39,39);w.currentConfigGroup=["General"];w.writeConfig("icon","'"$SKY_DESKTOP_SHARE/plasma/blank.svg"'");w.reloadConfig()}});print("legacy added")' >/dev/null
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null || :
    start_panel "$PANEL_BENCH_DIR/panel2.log" || return 1
    sleep 3
    kh_check_counts migrated-restart || rc=1
    kh_apple_click 8 || rc=1

    # 6 (R-13) cold start: plasmashell restarts with no panels while the panel runs. The panel's ensure at ShellUp may find no screen yet;
    #   the KWin script sky-desktop-ready (loaded here only) reports plasmashell's desktop window and the panel asks again. Asserted from the
    #   panel's log: added/present per output, no failed call, an output that answered no-screen was asked again (lib/retrycheck.py).
    mark 'cold start'
    evaluate 'panels().forEach(function(p){p.remove()}); print("clean")' >/dev/null
    sleep 1
    local sid cold_from cold_log=$PANEL_BENCH_DIR/panel2.log
    sid=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$repo/desktop-hosts/spectre/share/kwin/scripts/sky-desktop-ready/contents/code/main.js" sky-desktop-ready) || { echo 'FAIL: cannot load sky-desktop-ready'; return 1; }
    qdbus6 org.kde.KWin "/Scripting/Script$sid" org.kde.kwin.Script.run >/dev/null 2>&1 || { echo 'FAIL: cannot run sky-desktop-ready'; return 1; }
    sleep 1
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null || :
    sleep 1
    cold_from=$(grep -ac . "$cold_log")
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-cold.log" 2>&1 & shell_pid=$!
    export shell_pid
    for n in $(seq 80); do   # bounded at 40 s: the panel's own log is the event (two outputs answered added/present)
        [[ $(tail -n +$((cold_from + 1)) "$cold_log" | grep -a 'event=kickoff-host ' | grep -ac 'status=\(added\|present\)') -ge 2 ]] && break
        sleep .5
    done
    sleep 2
    tail -n +$((cold_from + 1)) "$cold_log" | grep -a 'event=kickoff-host' | sed 's/^.*sky-panel: //' >"$PANEL_BENCH_DIR/cold-log.txt"
    cat "$PANEL_BENCH_DIR/cold-log.txt"
    echo "COLD_FIRST_ANSWERS: $(grep -a 'event=kickoff-host ' "$PANEL_BENCH_DIR/cold-log.txt" | sed 's/.*output=\(\S*\) .*status=\(\S*\).*/\1=\2/' | tr '\n' ' ')" | tee -a "$KH_OUT/counts.txt"
    [[ $(grep -ac 'status=\(added\|present\)' "$PANEL_BENCH_DIR/cold-log.txt") -ge 2 ]] || { echo 'FAIL: cold start: not every output got added/present'; rc=1; }
    ! grep -aq 'kickoff-host-failed' "$PANEL_BENCH_DIR/cold-log.txt" || { echo 'FAIL: cold start: an ensure call failed'; rc=1; }
    python3 "$here/lib/retrycheck.py" "$PANEL_BENCH_DIR/cold-log.txt" cold || { echo 'FAIL: cold start: an output without a host was not asked again'; rc=1; }
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript sky-desktop-ready >/dev/null 2>&1 || :
    kh_check_counts cold || rc=1
    kh_panel_rects cold || rc=1
    kh_open_all host-cold
    mark end
    kh_popups | tee "$KH_OUT/popups.txt"
    python3 - "$KH_OUT/popups.txt" <<'PY' || rc=1
import re,sys
ok=bad=0
for line in open(sys.argv[1]):
    m=re.match(r'POPUP (host\S*) (\S+) scale=\S+ origin=(-?\d+),(-?\d+) .*pos=\((-?\d+), (-?\d+)\) size=(\d+)x(\d+)',line)
    if not m: continue
    dx=int(m[5])-int(m[3]);dy=int(m[6])-int(m[4])-47
    good=abs(dx)<=1 and abs(dy)<=1
    print(f"POSITION {m[1]} {m[2]} dx={dx} dy={dy} size={m[7]}x{m[8]} {'ok' if good else 'FAIL'}")
    ok+=good;bad+=not good
print(f"POSITION_ROWS ok={ok} bad={bad}")
sys.exit(0 if ok>=14 and bad==0 else 1)
PY
    grep -a 'event=kickoff-host' "$PANEL_BENCH_DIR"/panel*.log | sed 's/^.*sky-panel: //' >"$KH_OUT/host-log.txt" || :
    panel_alive || rc=1
    return "$rc"
}
