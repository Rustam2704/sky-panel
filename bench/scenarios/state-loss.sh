# parity: G1-136
# parity: G1-157
# parity: G1-162
# parity: G1-244
# parity: G1-245
# parity: G1-246
# parity: STR-007
# parity: STR-009
# state-loss (plan step 1.7, 40-plan section 5 item 5): the producers of the state inputs go away and come back; the panel must show
# the right thing in every state and recover with NO restart and NO waiting for a timer.
#   genmond (org.sky.WallpaperState: /org/sky/Genmon/state, /fire)  = the real sky-genmond + the real KWin script;
#   org.freedesktop.ScreenSaver                                      = bench stand-in (lib/fake-screensaver.py; the bench has no locker).
# Rules under test (deviations M-22/M-23): the lock follows ScreenSaver while it has an owner, else genmond's copy; when genmond's name
# vanishes its last state is dropped (fire runs, default fire dir); when it returns the state is asked again at once (Get).
# The ORIGINAL keeps the last value forever when genmond dies (QML Properties) and has no lock signal of its own.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    # --- the start: the panel was running before either producer existed ---
    expect_ev 0 'event=genmon-owner present=false' 1 'no genmond at start' || rc=1
    expect_ev 0 'event=screensaver-owner present=false' 1 'no screen locker at start' || rc=1
    start_window rust-bench-sl
    move_window sl-move rust-bench-sl Virtual-1 >/dev/null; sleep 1
    set_fullscreen sl-fs rust-bench-sl true >/dev/null; sleep 1
    n=$(log_n); mark 'producers appear'
    start_genmond || return 1
    start_saver || return 1
    wait_until 10 test "$(last_verdict "$n" Virtual-1)" = false || true
    sleep 1
    expect_ev "$n" 'event=genmon-owner present=true' 1 'genmond appeared: asked at once (Get), no signal needed' || rc=1
    expect_ev "$n" 'event=screensaver-owner present=true' 1 'locker appeared' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=false reason=fullscreen' 1 'start state of the fullscreen output from the Get reply' || rc=1
    # genmond's startup snapshot has `fullscreen:true` but no `fullscreen_outputs` until the KWin script's first Set (G1-145): the original's
    # QML then pauses every output for a moment (parity, seen in the log as a false->true pair on Virtual-0); the FINAL verdict must be "runs"
    [[ $(last_verdict "$n" Virtual-0) != false ]] || { echo 'FAIL: Virtual-0 must end up running'; rc=1; }
    # --- the lock (signal from the locker) ---
    n=$(log_n); mark 'lock'
    flip_saver; sleep 2
    expect_ev "$n" 'event=locked value=true' 1 'ActiveChanged(true)' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-0 visible=false reason=locked' 1 'lock pauses Virtual-0' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=false reason=locked' 1 'lock pauses Virtual-1 (reason moves from fullscreen to locked)' || rc=1
    n=$(log_n); mark 'unlock'
    flip_saver; sleep 2
    expect_ev "$n" 'event=locked value=false' 1 'ActiveChanged(false)' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-0 visible=true reason=-' 1 'unlock resumes Virtual-0' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=false reason=fullscreen' 1 'Virtual-1 still paused by its fullscreen window' || rc=1
    # --- genmond dies (kill -9: no goodbye), the lock holds because the locker is a separate owner ---
    n=$(log_n); mark 'genmond lost'
    kill -9 "$genmond_pid"; wait "$genmond_pid" 2>/dev/null
    wait_until 10 test "$(last_verdict "$n" Virtual-1)" = true || true
    sleep 1
    expect_ev "$n" 'event=genmon-owner present=false' 1 'genmond loss seen as a bus event' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=true reason=-' 1 'its last state is dropped, the fire runs (M-22)' || rc=1
    [[ $(last_verdict "$n" Virtual-0) == none ]] || { echo 'FAIL: Virtual-0 was running and must not change'; rc=1; }
    # --- genmond comes back: new process, KWin script reloaded, state asked again ---
    n=$(log_n); mark 'genmond back'
    start_genmond || return 1
    wait_until 15 test "$(last_verdict "$n" Virtual-1)" = false || true
    sleep 1
    expect_ev "$n" 'event=genmon-owner present=true' 1 'genmond back' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-1 visible=false reason=fullscreen' 1 'recovered with no panel restart' || rc=1
    # --- the locker dies while locked: the lock falls back to genmond's copy (= the original); a new locker's answer wins again ---
    flip_saver; sleep 2     # locked
    n=$(log_n); mark 'locker lost while locked'
    kill -9 "$saver_pid"; wait "$saver_pid" 2>/dev/null; sleep 2
    expect_ev "$n" 'event=screensaver-owner present=false' 1 'locker loss seen as a bus event' || rc=1
    expect_ev "$n" 'event=fire-visible' 0 'genmond still says locked: copy counts, no change (parity with the original)' || rc=1
    n=$(log_n); mark 'locker back, not locked'
    start_saver; sleep 2     # starts inactive: GetActive -> false beats the stale copy
    expect_ev "$n" 'event=screensaver-owner present=true' 1 'locker back' || rc=1
    expect_ev "$n" 'event=fire-visible output=Virtual-0 visible=true reason=-' 1 'the locker answer beats the stale copy: unlocked' || rc=1
    # --- loss of BOTH at once, then a panel that starts into the loss state ---
    n=$(log_n); mark 'both lost'
    kill -9 "$genmond_pid" "$saver_pid" 2>/dev/null; wait "$genmond_pid" "$saver_pid" 2>/dev/null; sleep 2
    expect_ev "$n" 'event=genmon-owner present=false' 1 'both gone: genmond' || rc=1
    expect_ev "$n" 'event=screensaver-owner present=false' 1 'both gone: locker' || rc=1
    [[ $(last_verdict "$n" Virtual-0) == none || $(last_verdict "$n" Virtual-0) == true ]] || { echo 'FAIL: Virtual-0 must run'; rc=1; }
    [[ $(last_verdict "$n" Virtual-1) == true ]] || { echo 'FAIL: Virtual-1 must run after the loss'; rc=1; }
    mark 'panel restart without producers'
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    sleep 2
    PANEL_LOG="$PANEL_BENCH_DIR/panel-run2.log"; PANEL_WIRE="$PANEL_BENCH_DIR/panel-run2.wl.log"; export PANEL_LOG PANEL_WIRE
    expect_ev 0 'event=fire-visible .*visible=true reason=-' 2 'run 2: starts with no producers: fire runs, nothing hangs' || rc=1
    expect_ev 0 'event=genmon-owner present=false' 1 'run 2: genmond absent' || rc=1
    start_genmond || return 1
    wait_until 15 test "$(last_verdict 0 Virtual-1)" = false || true
    sleep 1
    expect_ev 0 'event=fire-visible output=Virtual-1 visible=false reason=fullscreen' 1 'run 2: genmond appears later, state taken' || rc=1
    kill "$win_pid" "$genmond_pid" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
