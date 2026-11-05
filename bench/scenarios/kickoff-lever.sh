# EXPLORATION (step 5.4, P59): which levers move the desktop-hosted kickoff's popup top to 47?  Two outputs (Virtual-0 scale 1.0 at x=0,
# Virtual-1 scale 1.4), the owner's theme/fonts, panels removed, plasmashell only (no Rust panel).
#   L1 the addWidget request y (the layout snaps the container to the 16 px grid)
#   L2 the available screen rect declared through plasmashell's public /StrutManager (the desktop layout starts below it)
# Each case: kickoff on both desktops, wait, print Widget.geometry (scene px of the applet item), open with invokeShortcut (pointer on each
# output) and record the popup position on the wire.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_OWNER_CONFIG=1
kl_outputs() {   # name x y w h scale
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
kl_geom() {
    evaluate 'var o=[]; desktops().forEach(function(d){ d.widgets("org.kde.plasma.kickoff").forEach(function(w){ var g=w.geometry; o.push("desktop#"+d.id+" screen="+d.screen+" widget#"+w.id+" geom="+Math.round(g.x)+","+Math.round(g.y)+","+Math.round(g.width)+","+Math.round(g.height)+" hints="+w.userBackgroundHints) }) }); print(o.join("\n"))'
}
kl_clear() { evaluate 'desktops().forEach(function(d){ d.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); print("cleared")' >/dev/null; sleep 1.5; }
kl_add() {   # kl_add <x> <y> <w> <h>: every desktop
    evaluate 'var o=[]; desktops().forEach(function(d){ var w=d.addWidget("org.kde.plasma.kickoff", '"$1,$2,$3,$4"'); o.push("widget#"+w.id+" desktop#"+d.id+" screen="+d.screen) }); print(o.join(" | "))'
}
kl_strut() { # kl_strut <top a>  for every output (a=0: the full screen)
    local name x y w h sc
    while read -r name x y w h sc; do
        gdbus call --session --dest org.kde.plasmashell --object-path /StrutManager --method org.kde.PlasmaShell.StrutManager.setAvailableScreenRect org.kde.KWin "$name" "($x, $((y + $1)), $w, $((h - $1)))" >/dev/null 2>&1 || echo "STRUT_CALL_FAILED $name"
    done < <(kl_outputs)
    echo "STRUT a=$1"
}
kl_open() {  # kl_open <label> <pointer x> <pointer y>
    local active
    finput move 20 20; sleep .5
    finput move "$2" "$3"; sleep 1.2
    active=$(qdbus6 org.kde.KWin /KWin org.kde.KWin.activeOutputName 2>&1)
    mark "OPEN $1 active=$active"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3
    mark "CLOSE $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 2
}
kl_case() {  # kl_case <label> <x> <y> <w> <h>
    local name x y w h sc
    kl_clear
    kl_add "$2" "$3" "$4" "$5" | sed "s/^/CASE $1: /"
    sleep 3
    kl_geom | sed "s/^/CASE $1 geom: /"
    while read -r name x y w h sc; do kl_open "$1 $name scale=$sc origin=$x,$y" $((x + w / 2)) $((y + h / 2)); done < <(kl_outputs)
}
kl_popups() { python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt"; }
run_scenario() {
    local y a
    sleep 8
    kl_outputs | tee "$PANEL_BENCH_DIR/outputs-logical.txt"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames 2>&1 | grep -i launcher || { echo KICKOFF_SHORTCUT_NOT_REGISTERED; }
    for y in 512 528 560 576; do kl_case "L1-y$y" 14 $y 39 39; done
    for a in 47 44; do
        kl_strut $a
        for y in 496 512 528; do kl_case "L2-a$a-y$y" 14 $y 39 39; done
    done
    kl_strut 0
    mark end
    kl_popups | tee "$PANEL_BENCH_DIR/lever-popups.txt"
    cp "$PANEL_BENCH_DIR/lever-popups.txt" "${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR}/" 2>/dev/null || :
}
