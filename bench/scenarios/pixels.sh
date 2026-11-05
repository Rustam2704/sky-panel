# parity: ITM-017
# parity: ITM-019
# pixels (REGISTER P64): Rust panel vs the ORIGINAL plasmashell panel, pixel for pixel, per item, at DPR 1.4 and (launchers) 1.0.
#   One bench, one KWin, TWO outputs 2880x1800 (step 2.R2: Virtual-0 at 1.0, Virtual-1 at 1.4; one output was enough for the 10 items), the
#   owner's panel.json (PANEL_BENCH_OWNER_CONFIG) + the owner's 7 launchers as launcher items and his icon theme (lib/launchers-config.py)
#   and the owner's `sky` plasma
#   theme (flat black bar, the colour the Rust panel paints) in both. First the original panel (private plasmashell + the repo's Sky
#   plasmoids + daemons, lib/original.sh) is screenshotted, then it is stopped and the Rust panel starts with the scene scenario's fakes
#   (lib/fakes.sh) and is screenshotted; lib/pixelcmp.py compares the crop of every item rectangle of the Rust panel's `scene` line.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1 SCENARIO_SKY_THEME=1 SCENARIO_FAKE_DATA=1
source "$here/lib/fakes.sh"
# shot_outputs <name>: one screenshot per output (<name>-v0.png at 1.0, <name>-v1.png at 1.4): spectacle -m takes the monitor under the pointer
shot_outputs() {
    finput move 1000 400; sleep 1; shotm "$1-v0"
    finput move 3900 400; sleep 1; shotm "$1-v1"
}
# step 2.R2: the owner's 7 launchers as launcher items + the owner's icon theme in the private profile (both panels read it; lib/original.sh calls this)
scenario_config() { python3 "$here/lib/launchers-config.py" "$XDG_CONFIG_HOME" "$repo/rust/sky-panel/tests/fixtures/launchers-owner.json"; }
# the same wall clock in both panels (the Rust panel: SKY_FIXED_TIME, the original's private scripts: lib/orig-fakes.py)
scenario_prepare() { scene_fakes; export SKY_FAKE_EPOCH=1700000000 SKY_FAKE_MS=1700000000000 SKY_FIXED_TIME=1700000000.0 QSG_INFO=1 PANEL_BENCH_TREE_DELAY_MS=${PANEL_BENCH_TREE_DELAY_MS:-45000}; }
scenario_pre_panel() {
    python3 "$here/lib/fake-keyboard.py" >>"$PANEL_BENCH_DIR/keyboard.log" 2>&1 &
    keyboard_pid=$!
    local i; for ((i=0; i<50; ++i)); do bus_has org.kde.keyboard && return 0; sleep .2; done
    echo 'FAIL: the keyboard stand-in did not take its name'; return 1
}
run_scenario() {
    local i rc=0 out=$PANEL_BENCH_DIR/pixels
    mkdir -p "$out/v0" "$out/v1"
    [[ -x $PANEL_BENCH_DIR/bin/sky-panel ]] || { echo 'SKIP: no built sky-panel'; return 77; }
    for ((i=0; i<60; ++i)); do
        [[ $(grep -c S1TREE_END "$PANEL_BENCH_DIR/plasmashell.log" 2>/dev/null || :) -ge 2 ]] && break
        sleep 1
    done
    # the original lays itself out again whenever a picture arrives (netqd, genmond): two screenshots of the data items (x >= 1800: the workspace fire animates) 4 s apart must be equal
    sleep "${PANEL_RUST_PIXELS_SETTLE:-3}"
    local settled=0
    shot_outputs orig
    for ((i=0; i<8; ++i)); do
        sleep 4; shot_outputs orig2
        if python3 -W ignore -c 'import sys; from PIL import Image, ImageChops; d = sys.argv[1]; sys.exit(0 if all(ImageChops.difference(*(Image.open(f"{d}/{n}-{v}.png").convert("RGB").crop((1800, 0, 2880, 70)) for n in ("orig", "orig2"))).getbbox() is None for v in ("v0", "v1")) else 1)' "$PANEL_BENCH_DIR"; then settled=1; break; fi
        mv "$PANEL_BENCH_DIR/orig2-v0.png" "$PANEL_BENCH_DIR/orig-v0.png"; mv "$PANEL_BENCH_DIR/orig2-v1.png" "$PANEL_BENCH_DIR/orig-v1.png"
    done
    [[ $settled == 1 ]] || { echo 'FAIL: the original panel did not settle'; return 1; }
    cp -r "$XDG_RUNTIME_DIR/sky-genmon" "$out/orig-genmon" 2>/dev/null || :
    cp -r "$XDG_RUNTIME_DIR/sky-layout-badges" "$out/orig-badges" 2>/dev/null || :
    grep -a 'S1POS\|S1TREE' "$PANEL_BENCH_DIR/plasmashell.log" >"$out/tree.txt" || :
    evaluate 'var o=[]; panels().forEach(p=>{o.push({id:p.id,screen:p.screen,widgets:p.widgets().map(w=>{w.currentConfigGroup=["General"]; return {type:w.type,id:w.id,kind:String(w.readConfig("kind",""))}})})}); print(JSON.stringify(o))' >"$out/panels.json"
    # the original goes away (daemons first: nothing may repaint or rewrite pictures while the Rust panel is measured)
    kill "$shell_pid" "${orig_pids[@]}" 2>/dev/null || :
    wait "$shell_pid" "${orig_pids[@]}" 2>/dev/null || :
    shell_pid=''
    sleep 2
    WAYLAND_DEBUG=1 sky-panel ${PANEL_RUST_ARGS:-} >"$PANEL_BENCH_DIR/panel.wl.log" 2>&1 &
    panel_pid=$!
    export panel_pid
    sleep "${PANEL_RUST_SCENE_SETTLE:-8}"
    panel_alive || { echo PANEL_DEAD; return 1; }
    shot_outputs rust
    grep -a 'event=scene' "$PANEL_BENCH_DIR/panel.wl.log" | sed 's/^/LOG /' | tail -2
    # Virtual-1 (1.4): the 10 items of 2.R + the launchers; Virtual-0 (1.0): the launchers (the 10 items are reported, not required: their oracle is at 1.4)
    python3 -W ignore "$here/lib/pixelcmp.py" "$PANEL_BENCH_DIR/orig-v1.png" "$PANEL_BENCH_DIR/rust-v1.png" "$PANEL_BENCH_DIR/panel.wl.log" Virtual-1 "$out/v1" "$out/tree.txt" "$out/panels.json" --allow "${PANEL_RUST_PIXELS_ALLOW-weather=the art differs from the original PNG in 512 px by up to 29 levels (step 2.2f; REGISTER P66)}" | tee "$out/pixelcmp-v1.out" || rc=1
    python3 -W ignore "$here/lib/pixelcmp.py" "$PANEL_BENCH_DIR/orig-v0.png" "$PANEL_BENCH_DIR/rust-v0.png" "$PANEL_BENCH_DIR/panel.wl.log" Virtual-0 "$out/v0" "$out/tree.txt" "$out/panels.json" --info | tee "$out/pixelcmp-v0.out" || rc=1
    kill "${keyboard_pid:-0}" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
