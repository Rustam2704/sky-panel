# parity: M13
# session-prep (plan step 5.0, M13): the unit sky-session-prep.service does what `sky-panel-apply` full mode did at session start:
# colour scheme Sky (via sky-plasma-settings) and `xrdb ~/.Xresources` (the ONLY loader of Xft.dpi 144: the date picture reads it).
# The ExecStart= lines are taken FROM THE UNIT FILE (%h -> $HOME, the installed ~/.local/bin/sky-plasma-settings -> the repo copy) and run
# in the bench against its own X server, after a resource database that holds a DIFFERENT dpi; run twice (idempotent).
# systemd itself is not involved here: `systemd-analyze --user verify` checks the unit syntax (see the done file).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=''
UNIT_REL=desktop-hosts/spectre/config/systemd/user/sky-session-prep.service
dpi_of() { xrdb -query 2>/dev/null | sed -n 's/^Xft\.dpi:[[:space:]]*//p'; }
scheme_of() { kreadconfig6 --file kdeglobals --group General --key ColorScheme; }
run_scenario() {
    local rc=0 unit=$repo/$UNIT_REL line cmd i dpi scheme pass
    [[ -f $unit ]] || { echo "FAIL: no unit file $unit"; return 1; }
    if [[ -z ${DISPLAY:-} ]]; then
        # no X server in the bench env (KWin starts its Xwayland on demand and does not export DISPLAY): start Xwayland (no KDE binary)
        # on the bench KWin's Wayland socket; Xvfb was tried first and ignores root property writes in this environment
        Xwayland :90 -rootless -noreset >"$PANEL_BENCH_DIR/xwayland.log" 2>&1 &
        xserver_pid=$!
        export DISPLAY=:90
        for ((i=0; i<50; ++i)); do xdpyinfo >/dev/null 2>&1 && break; sleep .2; done
        xdpyinfo >/dev/null 2>"$PANEL_BENCH_DIR/xdpyinfo.err" || { echo "FAIL: no X server: $(cat "$PANEL_BENCH_DIR/xdpyinfo.err") / $(tail -3 "$PANEL_BENCH_DIR/xwayland.log")"; return 1; }
    fi
    echo "DISPLAY=$DISPLAY"
    # the Sky scheme must be findable in the private profile: link the owner's (read-only) scheme dir
    mkdir -p "$XDG_DATA_HOME"; ln -sfn "$HOME/.local/share/color-schemes" "$XDG_DATA_HOME/color-schemes"
    printf 'Xft.dpi: 96\n' | xrdb -merge
    echo "BEFORE: Xft.dpi=$(dpi_of) ColorScheme=$(scheme_of)"
    mapfile -t cmds < <(sed -n 's/^ExecStart=//p' "$unit")
    echo "UNIT_EXECSTARTS=${#cmds[@]}"
    [[ ${#cmds[@]} == 2 ]] || { echo 'FAIL: expected two ExecStart= lines'; rc=1; }
    for pass in 1 2; do
        for line in "${cmds[@]}"; do
            cmd=${line//%h/$HOME}
            cmd=${cmd//$HOME\/.local\/bin\/sky-plasma-settings/$repo\/desktop-hosts\/spectre\/bin\/sky-plasma-settings}
            echo "RUN[$pass]: $cmd"
            # shellcheck disable=SC2086
            $cmd >>"$PANEL_BENCH_DIR/session-prep.log" 2>&1 || { echo "FAIL: exit $? from $cmd"; rc=1; }
        done
        dpi=$(dpi_of); scheme=$(scheme_of)
        echo "AFTER[$pass]: Xft.dpi=$dpi ColorScheme=$scheme Xft.antialias=$(xrdb -query | sed -n 's/^Xft\.antialias:[[:space:]]*//p')"
        [[ $dpi == 144 ]] && echo "OK   pass $pass: Xft.dpi: 144" || { echo "FAIL pass $pass: Xft.dpi=$dpi, want 144"; rc=1; }
        [[ $scheme == Sky ]] && echo "OK   pass $pass: colour scheme Sky" || { echo "FAIL pass $pass: ColorScheme=$scheme, want Sky"; rc=1; }
    done
    [[ -z ${xserver_pid:-} ]] || kill "$xserver_pid" 2>/dev/null
    tail -5 "$PANEL_BENCH_DIR/session-prep.log"
    panel_alive || echo 'NOTE no panel needed for this scenario'
    return "$rc"
}
