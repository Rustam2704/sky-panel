# Plan 0.9 (c)(d): extras of the ORIGINAL panel's layer surfaces (shadow / slide / blur / cursor-shape) over the whole startup, and the
# keyboard-interactivity transitions (panelview.cpp:1566-1599: containment status -> set_keyboard_interactivity) around a right-click menu, the
# kickoff popup (shortcut route), and every plasmashell global shortcut whose name mentions panel/focus.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$repo/work/2026-11-04-panel-rust/oracle/probes/surface} name pos x y s
    mkdir -p "$out"
    orig_geom_ready
    sleep 3
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames >"$out/plasmashell-shortcuts.txt" 2>&1
    mark start
    # cursor shape: pointer over an own indicator, the spacer, the dock, a native tray
    for name in clock spacer dock tray-wifi kickoff; do
        pos=$(orig_pos v0 "$name") || continue
        read -r x y <<<"$pos"
        mark "pointer on $name at $x,$y"
        finput move "$x" "$y"; sleep 1.2
    done
    finput move 1500 700; sleep 1
    mark 'rclick clock (menu open)'
    pos=$(orig_pos v0 clock); read -r x y <<<"$pos"
    finput right "$x" "$y"; sleep 2.5
    mark 'dismiss by left click on the desktop'
    finput left 1500 700; sleep 2
    mark 'kickoff popup open (invokeShortcut)'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3.5
    mark 'kickoff popup close (invokeShortcut)'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 2.5
    # every shortcut of plasmashell that mentions panel/focus: invoke once, then once more (toggle back)
    while read -r s; do
        [[ -n $s ]] || continue
        mark "invokeShortcut '$s'"
        qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$s" 2>&1
        sleep 2.5
        mark "after '$s' +2.5s"
    done < <(grep -iE 'panel|focus' "$out/plasmashell-shortcuts.txt" || :)
    finput left 1500 700; sleep 1.5
    mark end
    python3 "$here/lib/probewire.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" >"$out/probewire.txt"
    python3 "$here/lib/probewire.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" --from-start --layer-only >"$out/layer-surfaces.txt"
    orig_out "$out"
    echo "PROBE_OUT=$out"
    python3 "$here/lib/probesummary.py" "$out/layer-surfaces.txt" '^(?!fake|shot)' --keys 'set_keyboard_interactivity|org_kde_kwin_slide|org_kde_kwin_shadow#[0-9]+\.(?:set_\w*offset|attach_\w+|destroy)|set_blur_region|set_exclusive|get_layer_surface|set_size|set_anchor|cursor' | tee "$out/layer-summary.txt"
    echo '--- keyboard interactivity per episode (probewire.txt)'
    python3 "$here/lib/probesummary.py" "$out/probewire.txt" '^(start|rclick|dismiss|kickoff|invokeShortcut|after|pointer)' --keys 'set_keyboard_interactivity|get_popup|grab|popup_done|set_role|set_position|xdg_popup#[0-9]+\.destroy|attach\(nil' | tee "$out/summary.txt"
}
