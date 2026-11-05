# EXPLORATION (step 5.4): the desktop-hosted kickoff is drawn with the theme's widgets/background frame (kickoff has no ConfigurableBackground, so
# userBackgroundHints is ignored: applet.cpp:362). Lever: the sky theme gets a transparent widgets/background.svg (no frame elements, no margins).
# Measures: screenshot (frame gone?), applet scene geometry (margin p), popup top for several strut tops.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1
scenario_prepare() {
    mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme"
    cp -a "/home/user/ai/claude/setup/.build/desktop/share/plasma/desktoptheme/sky" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
    printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
    printf '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8" viewBox="0 0 8 8"><rect id="center" x="0" y="0" width="8" height="8" fill="none"/></svg>\n' \
        >"$XDG_DATA_HOME/plasma/desktoptheme/sky/widgets/background.svg"
}
kl_strut() {
    local g gx gy gw gh
    g=$(evaluate 'var g=screenGeometry(screenForConnector("Virtual-0")); print(g.x+" "+g.y+" "+g.width+" "+g.height)')
    read -r gx gy gw gh <<<"$g"
    gdbus call --session --dest org.kde.plasmashell --object-path /StrutManager --method org.kde.PlasmaShell.StrutManager.setAvailableScreenRect org.kde.KWin Virtual-0 "($gx, $((gy + $1)), $gw, $((gh - $1)))" >/dev/null 2>&1 || echo STRUT_FAILED
    echo "STRUT a=$1"
}
kl_open() {
    mark "OPEN $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3
    shotm "popup-$1"
    mark "CLOSE $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 2
}
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR} a
    mkdir -p "$out"; sleep 8
    for a in 0 44 42 47; do
        kl_strut $a
        evaluate 'desktops().forEach(function(d){ d.widgets("org.kde.plasma.kickoff").forEach(function(w){ w.remove() }) }); print("cleared")' >/dev/null; sleep 1.5
        evaluate 'var d=desktops()[0]; var w=d.addWidget("org.kde.plasma.kickoff", 14, 512, 39, 39); print("added")' >/dev/null
        sleep 4
        echo "CASE a=$a geom: $(evaluate 'var w=desktops()[0].widgets("org.kde.plasma.kickoff")[0]; print(JSON.stringify(w.geometry))')"
        shotm "look-a$a"; cp "$PANEL_BENCH_DIR/look-a$a.png" "$out/"
        kl_open "a$a"
    done
    mark end
    python3 "$here/lib/popuppos.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" | tee "$out/popups.txt"
}
