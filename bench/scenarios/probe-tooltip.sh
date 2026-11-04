# Plan 0.9 (b)(f): hover every item of the ORIGINAL panel (owner config) on the scale-1.0 output; which items get a tooltip surface
# (org_kde_plasma_surface.set_role(5) toplevel), its position/size/timing, and the hide path after the pointer leaves.
# Evidence: oracle/probes/tooltip/{probewire.txt,tool-texts.txt,marks.txt,plasmashell-wire.log.gz,*.png}
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1
run_scenario() {
    local out=${PANEL_BENCH_OUT:-$repo/work/2026-11-04-panel-rust/oracle/probes/tooltip} name pos x y
    mkdir -p "$out"
    orig_geom_ready
    sleep 3
    # the <tool> text each own indicator carries (the tooltip source); an empty text = no tooltip expected
    for f in "$XDG_RUNTIME_DIR"/sky-genmon/panel-*.markup; do printf '%s: %s\n' "$(basename "$f")" "$(tr '\n' ' ' <"$f" | grep -o '<tool>.*</tool>' | head -c 300)"; done >"$out/tool-texts.txt"
    mark start
    for name in apple kickoff workspace telegram cpu memory gpu tray-wifi wifi pic-wifi ping weather tray-battery battery pic-battery tray-audio audio pic-audio layout date clock power spacer; do
        pos=$(orig_pos v0 "$name") || { echo "NO_SLOT $name"; continue; }
        read -r x y <<<"$pos"
        finput move 1500 700; sleep 1.2
        mark "hover $name at $x,$y"
        finput move "$x" "$y"
        sleep 2.5
        mark "hover $name +2.5s"
        [[ $name == clock || $name == kickoff ]] && shotm "tip-$name"
        mark "leave $name"
        finput move 1500 700
        sleep 1.5
    done
    mark end
    python3 "$here/lib/probewire.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/marks.txt" >"$out/probewire.txt"
    orig_out "$out"
    for f in "$PANEL_BENCH_DIR"/tip-*.png; do [[ -f $f ]] && cp "$f" "$out/"; done
    echo "PROBE_OUT=$out"
    # report: per hover/leave episode the surfaces and requests found, or «не найдено в трассе»
    python3 "$here/lib/probesummary.py" "$out/probewire.txt" '^(hover|leave) [^+]*$' | tee "$out/summary.txt"
}
