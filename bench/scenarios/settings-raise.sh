# settings-raise (P475 P8-6): "Configure Sky Panel…" with the settings window already open brings that window to the front (the second
# process hands its xdg-activation token to the first over the session bus and ends).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n x y active i
    read -r _ x y <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^clock ' | head -1)"
    [[ -n ${x:-} ]] || { echo 'FAIL no clock area'; return 1; }
    active_window() { kwin_print "$1" 'print("@TAG@ " + (workspace.activeWindow ? workspace.activeWindow.resourceClass + "/" + workspace.activeWindow.caption : "none") + " settings=" + workspace.windowList().filter(w => w.resourceClass == "sky-panel-settings").length)'; }
    configure() {
        local px py m; m=$(log_n)
        finput move 900 900; sleep .5; finput right "$x" "$y"; sleep 1.5
        read -r px py <<<"$(ev_since "$m" | sed -n 's/.*event=menu state=placed x=\(-\?[0-9]*\) y=\(-\?[0-9]*\).*/\1 \2/p' | tail -1)"
        [[ -n ${px:-} ]] || { echo "FAIL $1: the menu was not placed"; return 1; }
        finput left "$((px + 60))" "$((py + 20))"; sleep 3
    }
    echo 'STEP 1: the settings window opens'
    configure 'step 1' || return 1
    active=$(active_window s1); if [[ $active == *sky-panel-settings/*settings=1 ]]; then echo "OK   step 1: $active"; else echo "FAIL step 1: [$active]"; rc=1; fi
    echo 'STEP 2: another window is active'
    start_window rust-bench-a; sleep 1.5
    active=$(active_window s2); if [[ $active == *rust-bench-a*settings=1 ]]; then echo "OK   step 2: $active"; else echo "FAIL step 2: [$active]"; rc=1; fi
    echo 'STEP 3: Configure again: the same window is in front, there is no second one'
    configure 'step 3' || return 1
    active=$(active_window s3); if [[ $active == *sky-panel-settings/*settings=1 ]]; then echo "OK   step 3: $active"; else echo "FAIL step 3: [$active]"; rc=1; fi
    shotm settings-raised
    grep -a 'settings' "$PANEL_LOG" | tail -12 | sed 's/^/LOG /'
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
