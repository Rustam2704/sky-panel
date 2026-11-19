# crash (plan step 1.8; pulled forward from 5.5 by 40-plan section 5 item 5): kill -9 the panel, start it again, the same surfaces
# must come back. Also SIGTERM, and a start on a runtime dir that holds the debris of the earlier runs.
# Proof: (1) fingerprint of the final surface values per output (layer rows, configure, buffer, scale, viewport, blur, shadow, slide) of
# run 1 == run 2 == run 3; (2) KWin's MaximizeArea per screen: 47 px reserved while the panel runs, released right after kill -9 (the
# old surfaces are really gone, windows would jump: D-15), reserved again after the restart; (3) every R5 / 1.1 row on every run;
# (4) debris (stale panel-screen.json, digits of a vanished output) planted before run 2 is removed by the start reset (panel-screen.json may be written again by this run: step 3.5).
# The restart here is made by the scenario; the unit with Restart= is step 5.5 (no watchdog in the panel).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    local rc=0 names a1 a2 a3 a4
    sleep 3
    names=$(enabled_names)
    [[ $names == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    check_outputs run1 false || rc=1
    $OUTPUTSCHECK fingerprint "$PANEL_LOG" "$PANEL_WIRE" >"$PANEL_BENCH_DIR/fp1.json" || rc=1
    a1=$(work_areas running); echo "WORK_AREAS running: $a1"
    # kill -9
    mark 'kill -9'
    kill -9 "$panel_pid"; wait "$panel_pid" 2>/dev/null; echo "PANEL_EXIT_CODE=$? (137 = SIGKILL)"
    sleep 1
    a2=$(work_areas killed); echo "WORK_AREAS killed: $a2"
    # debris of the dead run: files the panel owns, stale
    mkdir -p "$XDG_RUNTIME_DIR/sky-genmon" "$XDG_CACHE_HOME/sky-windows"
    echo '{"name":"GONE-9","x":9999}' >"$XDG_RUNTIME_DIR/sky-genmon/panel-screen.json"
    echo '[{"n":1,"x":1,"y":1,"w":1,"h":1}]' >"$XDG_CACHE_HOME/sky-windows/digits.GONE-9.json"
    echo 17 >"$XDG_RUNTIME_DIR/sky-genmon/telegram-count"
    start_panel "$PANEL_BENCH_DIR/panel-run2.wl.log" || return 1
    check_outputs run2-after-kill9 false || rc=1
    $OUTPUTSCHECK fingerprint "$PANEL_LOG" "$PANEL_WIRE" >"$PANEL_BENCH_DIR/fp2.json" || rc=1
    a3=$(work_areas restarted); echo "WORK_AREAS restarted: $a3"
    # since step 3.5 the panel publishes panel-screen.json / digits.<output>.json itself: the stale ones are gone when the planted content
    # (GONE-9) is no longer there (the file may exist again, written by this run for the live output)
    if ! grep -qs 'GONE-9' "$XDG_RUNTIME_DIR/sky-genmon/panel-screen.json" && [[ ! -e $XDG_CACHE_HOME/sky-windows/digits.GONE-9.json ]]; then echo 'STALE_FILES_REMOVED=yes'
    else echo 'STALE_FILES_REMOVED=NO'; rc=1; fi
    [[ -e $XDG_RUNTIME_DIR/sky-genmon/telegram-count ]] && echo 'FOREIGN_FILE_KEPT=yes' || { echo 'FOREIGN_FILE_KEPT=NO'; rc=1; }
    grep 'event=reset-removed' "$PANEL_LOG" | sed 's/^/LOG /'
    # SIGTERM and a third run
    mark 'SIGTERM'
    kill -TERM "$panel_pid"; wait "$panel_pid" 2>/dev/null; echo "PANEL_EXIT_CODE=$? (0 = clean stop)"
    sleep 1
    a4=$(work_areas stopped); echo "WORK_AREAS stopped: $a4"
    start_panel "$PANEL_BENCH_DIR/panel-run3.wl.log" || return 1
    check_outputs run3-after-sigterm false || rc=1
    $OUTPUTSCHECK fingerprint "$PANEL_LOG" "$PANEL_WIRE" >"$PANEL_BENCH_DIR/fp3.json" || rc=1
    $OUTPUTSCHECK same "$PANEL_BENCH_DIR/fp1.json" "$PANEL_BENCH_DIR/fp2.json" || rc=1
    $OUTPUTSCHECK same "$PANEL_BENCH_DIR/fp1.json" "$PANEL_BENCH_DIR/fp3.json" || rc=1
    # work areas
    case $a1 in 'Virtual-0=47+'*' Virtual-1=47+'*) ;; *) echo "WORK_AREA_RUNNING_UNEXPECTED: $a1"; rc=1;; esac
    case $a2 in 'Virtual-0=0+'*' Virtual-1=0+'*) echo 'WORK_AREA_RELEASED_AFTER_KILL=yes';; *) echo "WORK_AREA_NOT_RELEASED: $a2"; rc=1;; esac
    [[ $a3 == "$a1" ]] && echo 'WORK_AREA_RESTORED_AFTER_RESTART=yes' || { echo "WORK_AREA_NOT_RESTORED: $a1 -> $a3"; rc=1; }
    case $a4 in 'Virtual-0=0+'*' Virtual-1=0+'*) echo 'WORK_AREA_RELEASED_AFTER_SIGTERM=yes';; *) echo "WORK_AREA_NOT_RELEASED_AFTER_SIGTERM: $a4"; rc=1;; esac
    mark end
    panel_alive || rc=1
    return "$rc"
}
