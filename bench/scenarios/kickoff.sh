# kickoff (S1 Q2 / V2): kickoff hosted in a DESKTOP containment of the bench plasmashell, panels removed; the Meta key is
# kglobalaccel.invokeShortcut("activate application launcher"). Records where the popup appears (plasma-surface role/position).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_NEEDS_PLASMASHELL=1
run_scenario() {
    sleep 5
    mark 'add kickoff to desktop containment'
    evaluate 'var ds=desktops(); var out=[]; for (var i=0;i<ds.length;i++){ var d=ds[i]; d.addWidget("org.kde.plasma.kickoff"); out.push("desktop"+i+" screen="+d.screen+" containment="+d.id+" widgets="+d.widgets().map(x=>x.type+"#"+x.id).join(",")) } print(out.join(" | "))' | tee "$PANEL_BENCH_DIR/kickoff-add.txt"
    sleep 4
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames >"$PANEL_BENCH_DIR/kga-shortcuts.txt" 2>&1
    grep -i launcher "$PANEL_BENCH_DIR/kga-shortcuts.txt" || { echo 'KICKOFF_SHORTCUT_NOT_REGISTERED'; return 1; }
    mark 'invokeShortcut application launcher (open)'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 4
    shotm kickoff-open
    mark 'invokeShortcut application launcher (close)'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3
    mark end
    $WLCHECK episodes "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" >"$PANEL_BENCH_DIR/episodes.txt"
    echo "EPISODES=$PANEL_BENCH_DIR/episodes.txt"
    awk '/### .*\(open\)/{f=1;next} /### /{f=0} f' "$PANEL_BENCH_DIR/episodes.txt" | grep -E 'set_role|set_position' | head -4
    awk '/### .*\(open\)/{f=1;next} /### /{f=0} f' "$PANEL_BENCH_DIR/episodes.txt" | grep -q 'set_role' || { echo 'KICKOFF_POPUP_NOT_SEEN_IN_OPEN_INTERVAL'; return 1; }
}
