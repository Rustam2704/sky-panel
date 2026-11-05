# Original-panel mode (plan steps 0.5, 0.9, 0.10): the ORIGINAL panel = private plasmashell + the repo's Sky plasmoids applied
# with the owner's panel.json / launchers.json (read-only copies). Sourced by run.sh only; never executed alone.
# original_prepare (outside the bench, before kwin-bench): build + copy rendered plasmoids/share/bin into the private XDG trees,
#   copy the owner config, patch the private QML copies with observation hooks (lib/original-hooks.py).
# original_apply (inside the bench, after the private plasmashell removed its stock panels): daemons + sky-panel.js with the owner panel.
original_prepare() {
    mkdir -p "$XDG_DATA_HOME/plasma/plasmoids" "$XDG_DATA_HOME/sky-desktop" "$XDG_CONFIG_HOME/sky-desktop"
    python3 "$repo/tools/desktop.py" build >"$run_dir/desktop-build.log" 2>&1 || { cat "$run_dir/desktop-build.log" >&2; exit 2; }
    cp -a "$repo"/.build/desktop/share/plasma/plasmoids/org.sky.panel.* "$XDG_DATA_HOME/plasma/plasmoids/"
    cp -a "$repo/.build/desktop/share/sky-desktop/." "$XDG_DATA_HOME/sky-desktop/"
    cp -a "$repo/.build/desktop/bin/." "$run_dir/bin/"
    if [[ ${SCENARIO_SKY_THEME:-0} == 1 ]]; then   # the owner's panel background (flat black bar of the sky theme), as the Rust panel draws it
        mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme"
        cp -a "$repo/.build/desktop/share/plasma/desktoptheme/sky" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
        printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
        # the 0.5 layout oracle was measured with the stock theme's margins (the drop area is inset by 8, `INSET`); the owner's sky theme
        # has none (inset 5, REGISTER P65). Same flat black bar, stock margins: only then the original and the Rust layout are the same.
        sed -i 's|id="hint-left-margin" width="0" height="0"|id="hint-left-margin" width="4" height="4"|; s|id="hint-right-margin" width="0" height="0"|id="hint-right-margin" width="4" height="4"|' \
            "$XDG_DATA_HOME/plasma/desktoptheme/sky/widgets/panel-background.svg"
    fi
    ln -s "$HOME/.local/share/fonts" "$XDG_DATA_HOME/fonts"   # glyphs.py: <share>/../fonts/Diablo.ttf (read-only home)
    chmod u+x "$run_dir"/bin/* 2>/dev/null || :
    [[ ${SCENARIO_FAKE_DATA:-0} != 1 ]] || python3 "$here/lib/orig-fakes.py" "$run_dir/bin" || exit 2   # the original reads the scene fakes (lib/fakes.sh)
    if [[ ${PANEL_BENCH_OWNER_CONFIG:-0} == 1 ]]; then
        # read-only copies of the owner's files; the bench never writes back (the live home is ro-bound inside kwin-bench)
        for f in panel.json launchers.json; do
            [[ -f $HOME/.config/sky-desktop/$f ]] && cp "$HOME/.config/sky-desktop/$f" "$XDG_CONFIG_HOME/sky-desktop/$f"
        done
        # the owner's user-level .desktop files (dock launchers) stay readable
        export XDG_DATA_DIRS="$XDG_DATA_HOME:$HOME/.local/share:/usr/local/share:/usr/share"
    fi
    # a scenario may change the private profile (after the owner files are copied): step 2.R2 launchers + icon theme
    ! declare -F scenario_config >/dev/null || scenario_config
    export QT_FORCE_STDERR_LOGGING=1   # console.log of the hooks must reach plasmashell.log (otherwise it goes to the journal)
    python3 "$here/lib/original-hooks.py" "$XDG_DATA_HOME" "${PANEL_BENCH_TREE_DELAY_MS:-15000}"
}
orig_pids=()
original_apply() {
    export SKY_PANEL_BIN="$PANEL_BENCH_DIR/bin" SKY_DESKTOP_SHARE="$XDG_DATA_HOME/sky-desktop"
    sky-genmond >"$PANEL_BENCH_DIR/genmond.log" 2>&1 & orig_pids+=($!); echo "BENCH_GENMOND_PID=$!"
    sky-popupd >"$PANEL_BENCH_DIR/popupd.log" 2>&1 & orig_pids+=($!); echo "BENCH_POPUPD_PID=$!"
    sysqd >"$PANEL_BENCH_DIR/sysqd.log" 2>&1 & orig_pids+=($!); echo "BENCH_SYSQD_PID=$!"
    # wifi/ping pictures come from netqd, the layout badge from sky-layout-badges (live: user services); both write into the private runtime dir
    netqd >"$PANEL_BENCH_DIR/netqd.log" 2>&1 & orig_pids+=($!); echo "BENCH_NETQD_PID=$!"
    sky-layout-badges >"$PANEL_BENCH_DIR/layout-badges.log" 2>&1 & orig_pids+=($!); echo "BENCH_LAYOUT_BADGES_PID=$!"
    local panel_js="$XDG_DATA_HOME/sky-desktop/plasma/sky-panel.js" screens panel launchers='' prefix
    screens=$(kscreen-doctor -j | python3 -c 'import json,sys; print(json.dumps([{"name":o["name"]} for o in json.load(sys.stdin)["outputs"] if o.get("enabled")],separators=(",",":")))')
    panel=$(sky-panel-effective 2>"$PANEL_BENCH_DIR/panel-effective.err") || panel=''
    [[ -f $XDG_CONFIG_HOME/sky-desktop/launchers.json ]] && launchers=$(python3 -c 'import json,sys; print(json.dumps(json.load(open(sys.argv[1])),separators=(",",":")))' "$XDG_CONFIG_HOME/sky-desktop/launchers.json")
    echo "ORIGINAL_PANEL_ITEMS=$(printf '%s' "$panel" | python3 -c 'import json,sys; print(",".join(i["kind"] for i in json.load(sys.stdin)["items"]))' 2>&1)"
    prefix="var skyBlank='$XDG_DATA_HOME/sky-desktop/plasma/blank.svg'; var skyBenchNoWelcome=true; var skyBin='$PANEL_BENCH_DIR/bin'; var skyBenchRuntime='$XDG_RUNTIME_DIR'; var skyBenchCache='$XDG_CACHE_HOME'; var skyBenchGenmon='$XDG_RUNTIME_DIR/sky-genmon'; var skyScreens=$screens;"
    [[ -z $panel ]] || prefix+=" var skyPanel=$panel;"
    [[ -z $launchers ]] || prefix+=" var skyLaunchers=$launchers;"
    echo 'APPLY_START'
    evaluate "$prefix $(cat "$panel_js")" | tee "$PANEL_BENCH_DIR/apply.log"
    sleep 2
}
# orig_geom_ready: wait for the S1TREE dumps of both panels, write the geometry tables under $PANEL_BENCH_DIR/geom (for orig_pos)
orig_geom_ready() {
    local i
    for ((i=0; i<90; ++i)); do
        [[ $(grep -c S1TREE_END "$PANEL_BENCH_DIR/plasmashell.log" 2>/dev/null || :) -ge ${1:-2} ]] && break
        sleep 1
    done
    sleep 2
    mkdir -p "$PANEL_BENCH_DIR/geom"
    evaluate 'var o=[]; panels().forEach(p=>{o.push({id:p.id,screen:p.screen,widgets:p.widgets().map(w=>{w.currentConfigGroup=["General"]; return {type:w.type,id:w.id,kind:String(w.readConfig("kind","")),extraItems:String(w.readConfig("extraItems",""))}})})}); print(JSON.stringify(o))' >"$PANEL_BENCH_DIR/geom/panels.json"
    python3 "$here/lib/geomtable.py" "$PANEL_BENCH_DIR/plasmashell.log" "$PANEL_BENCH_DIR/geom/panels.json" "$PANEL_BENCH_DIR/geom" >"$PANEL_BENCH_DIR/geom/tables.out" 2>&1 || :
    tail -n 1 "$PANEL_BENCH_DIR/geom/tables.out"
}
# orig_pos <v0|v1> <name> [N]: "x y" global logical centre of a slot (see lib/slotpos.py)
orig_pos() { python3 "$here/lib/slotpos.py" "$PANEL_BENCH_DIR/geom" "$@"; }
# orig_out <dir>: copy the wire evidence of this run (the plasmashell trace is big: gzip) into the oracle dir
orig_out() {
    local out=$1
    mkdir -p "$out"
    cp "$PANEL_BENCH_DIR/marks.txt" "$out/marks.txt"
    gzip -c "$PANEL_BENCH_DIR/plasmashell.log" >"$out/plasmashell-wire.log.gz"
}
