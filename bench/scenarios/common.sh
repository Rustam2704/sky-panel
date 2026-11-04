# shared helpers for the scenarios (sourced inside the bench by run.sh; never executed alone)
BENCH_FAKE="$PANEL_BENCH_DIR/bin/fake-input"
WLCHECK="python3 $here/lib/wlcheck.py"
# finput <cmd> args...: input through the bench KWin's fake_input (pointer or touch), logged with a mark
finput() { mark "fake $*"; "$BENCH_FAKE" "$@" >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 || echo "FAKE_INPUT_FAILED $*"; }
shotm() { timeout 25 spectacle -b -n -m -o "$PANEL_BENCH_DIR/$1.png" >>"$PANEL_BENCH_DIR/shot.log" 2>&1 || echo "SHOT_FAILED $1"; mark "shot $1"; }
# need_panel: scenarios that assert on the Rust panel SKIP (77) while no binary is built
need_panel() { panel_alive || { echo 'SKIP: no running sky-panel (binary not built yet)'; return 77; }; }
# geometry of the panel items: global logical x of an item centre, per name; default = S1 geom table (2880x1800, Virtual-1 scale 1.4)
# override with PANEL_RUST_GEOM=<json file {"V0-clock": 2782, ...}> once the Rust layout exists
geom() {
    if [[ -n ${PANEL_RUST_GEOM:-} && -f $PANEL_RUST_GEOM ]]; then python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$PANEL_RUST_GEOM" "$1"
    else case $1 in V0-gpu) echo 2395;; V0-weather) echo 2450;; V0-clock) echo 2782;; V0-kickoff) echo 76;; V0-apple) echo 30;;
        V0-spacer) echo 600;; V0-dock) echo 1500;; V0-systray-wifi) echo 2190;; V1-clock) echo 4839;; V1-gpu) echo 4452;; *) echo "unknown geometry $1" >&2; return 1;; esac; fi
}
# panel_state_check <expected live panel count>: wire rows of the CURRENT panel trace against the R5 rows
panel_state_check() { $WLCHECK check "$PANEL_BENCH_DIR/panel.wl.log" --outputs "$1"; }
