# EXPLORATION (step 5.4): what does a desktop-hosted kickoff look like on the desktop (default icon, container frame) and does the owner's blank icon
# (config General/icon = blank.svg) plus a userBackgroundHints write make it invisible?  Screenshots land in PANEL_BENCH_OUT.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_NEEDS_PLASMASHELL=1
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR} blank="$repo/desktop-hosts/spectre/share/sky-desktop/plasma/blank.svg"
    mkdir -p "$out"; sleep 8
    shotm look-none; cp "$PANEL_BENCH_DIR/look-none.png" "$out/"
    evaluate 'var d=desktops()[0]; var w=d.addWidget("org.kde.plasma.kickoff", 14, 512, 39, 39); print("added widget#"+w.id)'
    sleep 4; shotm look-default; cp "$PANEL_BENCH_DIR/look-default.png" "$out/"
    evaluate 'var w=desktops()[0].widgets("org.kde.plasma.kickoff")[0]; w.currentConfigGroup=["General"]; w.writeConfig("icon","'"$blank"'"); w.reloadConfig(); print("icon="+w.readConfig("icon","?")+" geom="+JSON.stringify(w.geometry)+" hints="+w.userBackgroundHints)'
    sleep 4; shotm look-blank; cp "$PANEL_BENCH_DIR/look-blank.png" "$out/"
    evaluate 'var w=desktops()[0].widgets("org.kde.plasma.kickoff")[0]; w.userBackgroundHints="NoBackground"; print("hints="+w.userBackgroundHints+" geom="+JSON.stringify(w.geometry))'
    sleep 4; shotm look-blank-nobg; cp "$PANEL_BENCH_DIR/look-blank-nobg.png" "$out/"
    mark end
}
