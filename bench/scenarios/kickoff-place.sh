# Plan 0.10 (decision V2): where the launcher popup (kickoff, role 7) appears.
#  half 1: ORIGINAL panel (owner config, kickoff with the blank icon in the panel) - invokeShortcut "activate application launcher" with the pointer
#          on each output (KWin activeOutputName picks the screen, shellcorona.cpp:2943-2985), then after disabling/re-enabling an output;
#  half 2: panels removed, kickoff hosted in the DESKTOP containment of every output: default placement, then the lever
#          addWidget("org.kde.plasma.kickoff", x, y, w, h) (Widget.geometry is a no-op in 6.8.2: scripting/widget.cpp:169-179) with y derived from the
#          half-1 popup size so the popup top lands where the panel's popup top is.
# Outputs: PANEL_BENCH_OUT (default oracle/kickoff-place/<run>), popups.txt (POPUP lines), levers.txt. Meta key: shortcut route only (no key injection).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1
kp_outputs() {   # name x y logical_w logical_h scale per enabled output: geometry from plasmashell screenGeometry (kscreen keeps stale positions after a disable)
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
kp_invoke() {    # kp_invoke <case label> <pointer x> <pointer y>
    local label=$1 px=$2 py=$3 active
    finput move 20 20; sleep .5
    finput move "$px" "$py"; sleep 1.2
    active=$(qdbus6 org.kde.KWin /KWin org.kde.KWin.activeOutputName 2>&1)
    mark "OPEN $label active=$active"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3.5
    shotm "kp-$(echo "$label" | tr -c 'A-Za-z0-9\n' _)"
    mark "CLOSE $label"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 2.5
}
kp_all_outputs() {  # kp_all_outputs <prefix>
    local name x y w h sc
    while read -r name x y w h sc; do
        kp_invoke "$1 $name scale=$sc origin=$x,$y logical=${w}x${h}" $((x + w / 2)) $((y + h / 2))
    done < <(kp_outputs)
}
kp_popups() { python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt"; }
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$repo/work/2026-11-04-panel-rust/oracle/kickoff-place/run} name x y w h sc
    mkdir -p "$out"
    orig_geom_ready
    sleep 4
    kp_outputs | tee "$out/outputs-logical.txt"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames >"$out/plasmashell-shortcuts.txt" 2>&1
    grep -i launcher "$out/plasmashell-shortcuts.txt" || { echo 'KICKOFF_SHORTCUT_NOT_REGISTERED'; return 1; }
    # ---- half 1: the ORIGINAL panel
    kp_all_outputs 'panel'
    if [[ ${KICKOFF_PLACE_LIFECYCLE:-1} == 1 && $(kp_outputs | wc -l) -ge 2 ]]; then
        mark 'disable Virtual-0'
        kscreen-doctor output.Virtual-0.disable >/dev/null 2>&1; sleep 6
        kp_all_outputs 'panel-after-disable-Virtual-0'
        mark 'enable Virtual-0'
        kscreen-doctor output.Virtual-0.enable >/dev/null 2>&1; sleep 10
        kp_all_outputs 'panel-after-reenable'
    fi
    kp_popups >"$out/popups-half1.txt"; cat "$out/popups-half1.txt"
    # ---- half 2: kickoff in the desktop containments (panels removed)
    mark 'remove panels'
    evaluate 'var n=panels().length; panels().forEach(p=>p.remove()); print("removed "+n+" panels, now "+panels().length)'
    sleep 3
    local names_js
    names_js=$(kp_outputs | awk '{printf "%s\"%s\"", (NR>1?",":""), $1}')
    # default placement: addWidget without a geometry, on every desktop of a connected output
    evaluate 'var names=['"$names_js"']; var out=[]; names.forEach(function(n){ var idx=screenForConnector(n); desktops().forEach(function(d){ if (d.screen===idx) { var w=d.addWidget("org.kde.plasma.kickoff"); out.push(n+" desktop#"+d.id+" screen="+idx+" widget#"+w.id) } }) }); print(out.join(" | "))' | tee "$out/desktop-add-default.txt"
    sleep 4
    evaluate 'var o=[]; desktops().forEach(function(d){ d.widgets().forEach(function(w){ o.push("desktop#"+d.id+" screen="+d.screen+" "+w.type+"#"+w.id+" geometry="+JSON.stringify(w.geometry)) }) }); print(o.join("\n"))' | tee "$out/desktop-widgets-default.txt"
    kp_all_outputs 'desktop-default'
    # ---- lever: addWidget(plugin, x, y, w, h). The popup sits directly above the applet, centred on it, clamped to the screen (libplasma
    # popupplasmawindow.cpp:135-184, transientplacementhint.cpp:173-290), so applet top = 47 + popup height puts the popup top at 47 (panel parity).
    local ph_desktop=523 spec_js='' tgt_y
    ph_desktop=$(sed -n 's/^POPUP desktop-default .* size=[0-9]*x\([0-9]*\) .*/\1/p' <(kp_popups) | head -1)
    tgt_y=$((47 + ${ph_desktop:-523}))
    echo "LEVER_TARGET applet scene top y=$tgt_y (47 + desktop popup height ${ph_desktop:-523}); x target 30 (centred popup clamps to the screen edge)" | tee -a "$out/levers.txt"
    kp_lever_pass() {   # kp_lever_pass <label> <js spec of [name,x,y,w,h]...>
        mark "remove kickoffs before $1"
        evaluate 'desktops().forEach(function(d){ d.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); print("removed")' >/dev/null
        sleep 2
        evaluate 'var spec=['"$2"']; var out=[]; spec.forEach(function(s){ var idx=screenForConnector(s[0]); desktops().forEach(function(d){ if (d.screen===idx) { var w=d.addWidget("org.kde.plasma.kickoff", s[1], s[2], s[3], s[4]); out.push(s[0]+" requested=("+s[1]+","+s[2]+","+s[3]+","+s[4]+") widget#"+w.id) } }) }); print(out.join(" | "))' | tee -a "$out/levers.txt"
        sleep 4
        evaluate 'var names=['"$names_js"']; var o=[]; names.forEach(function(n){ var idx=screenForConnector(n); desktops().forEach(function(d){ if (d.screen===idx) d.widgets("org.kde.plasma.kickoff").forEach(function(w){ var g=w.geometry; o.push(n+" "+Math.round(g.x)+" "+Math.round(g.y)+" "+Math.round(g.width)+" "+Math.round(g.height)) }) }) }); print(o.join("\n"))' | tee "$out/desktop-widgets-$1.txt"
        kp_all_outputs "$1"
    }
    local req1='' req2='' nm gx gy rx ry
    declare -A reqy
    while read -r name x y w h sc; do req1+="${req1:+,}[\"$name\",30,$tgt_y,39,39]"; done < <(kp_outputs)
    kp_lever_pass desktop-lever1 "$req1"
    # second pass: the layout adds a constant offset to the requested position; correct each output by the measured error (same rule, measured, not assumed)
    while read -r name gx gy _ _; do
        ry=$(( tgt_y + (tgt_y - gy) )); rx=$(( 30 + (30 - gx) ))
        echo "LEVER_CORRECTION $name requested y=$tgt_y got scene y=$gy -> next request y=$ry (x: requested 30 got $gx -> $rx)" | tee -a "$out/levers.txt"
        req2+="${req2:+,}[\"$name\",$rx,$ry,39,39]"; reqy[$name]=$ry
    done <"$out/desktop-widgets-desktop-lever1.txt"
    [[ -z $req2 ]] || kp_lever_pass desktop-lever2 "$req2"
    # the layout snaps the applet to its 16 px cell grid (y = 13 + 16k, x = 14 + 16k measured), so the exact top 47 may be off-grid: try the next cell and a 1x1 request
    local req3='' req4='' ry3 gy2
    while read -r name gx gy _ _; do
        ry3=${reqy[$name]:-503}
        req3+="${req3:+,}[\"$name\",$(( 14 )),$(( ry3 + 16 )),39,39]"
        req4+="${req4:+,}[\"$name\",$(( 14 )),$(( ry3 + 16 )),1,1]"
    done <"$out/desktop-widgets-desktop-lever2.txt"
    [[ -z $req3 ]] || kp_lever_pass desktop-lever3-nextcell "$req3"
    [[ -z $req4 ]] || kp_lever_pass desktop-lever4-size1x1 "$req4"
    # lever 5 (a different host, for the facts report only): a stock Plasma panel (top, 47 high, 60 long, left aligned) holding just the kickoff:
    # the popup direction is derived from Plasmoid.location (CompactApplet.qml:183-199: Top panel -> popup below, parent anchor padded to the panel window)
    mark 'lever5: stock panel host'
    evaluate 'desktops().forEach(function(d){ d.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); var idx=screenForConnector("Virtual-0"); var p=new Panel; p.location="top"; p.height=47; p.screen=idx; p.hiding="none"; p.floating=false; p.alignment="left"; p.length=60; p.addWidget("org.kde.plasma.kickoff"); print("stock panel#"+p.id+" screen="+p.screen+" length="+p.length+" height="+p.height)' | tee -a "$out/levers.txt"
    sleep 6
    read -r name x y w h sc < <(kp_outputs | grep '^Virtual-0 ' || kp_outputs | head -1)
    kp_invoke "lever5-stockpanel-host $name scale=$sc origin=$x,$y logical=${w}x${h}" $((x + w / 2)) $((y + h / 2))
    mark end
    kp_popups >"$out/popups.txt"
    echo '=== POPUPS (all cases) ==='; cat "$out/popups.txt"
    orig_out "$out"
    echo "PROBE_OUT=$out"
}
