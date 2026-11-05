# parity: LIF-004
# rollback (plan step 5.7): migrate (as scenarios/migrate.sh), then `sky-panel rollback` in the same bench.
#   dry run  changes nothing
#   rollback the switch is `plasma`, sky-panel.service stopped and disabled, the four files restored from the backup (plasmashell stopped around
#            the restore and started again), the stop list's units enabled and started again, the readers restarted; appletsrc equals the
#            backup byte for byte, the Plasma panels are back (Sky panel containments on both outputs), the Rust panel is gone
#   again    a second `rollback` ends the same (nothing to restore, nothing broken)
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/migrate.sh"
scenario_prepare() { migrate_prepare; }
run_scenario() {
    local rc=0 sd i b u docks f rel
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    migrate_setup || return $?
    export BENCH_HERE=$here
    migrate_checks_before
    mkdir -p "$PANEL_BENCH_DIR/orig"
    for f in plasma-org.kde.plasma.desktop-appletsrc plasmashellrc sky-desktop/panel.json sky-desktop/launchers.json; do
        [[ -f $XDG_CONFIG_HOME/$f ]] && cp "$XDG_CONFIG_HOME/$f" "$PANEL_BENCH_DIR/orig/$(basename "$f")"
    done
    APPLETS_BEFORE=$(file_sum "$PANEL_BENCH_DIR/orig/plasma-org.kde.plasma.desktop-appletsrc"); PANEL_JSON_BEFORE=$(file_sum "$PANEL_BENCH_DIR/orig/panel.json")
    echo "BEFORE_SUMS: appletsrc=$APPLETS_BEFORE panel.json=$PANEL_JSON_BEFORE"
    mark 'migrate'
    sp_run migrate migrate
    migrate_checks_after
    b=$(sp_state_backup)
    # ---- rollback ----
    mark 'rollback dry run'
    sp_run rollback-dry rollback --dry-run
    chk 'rollback dry run exit code' "$last_rc" 0
    chk 'rollback dry run: unit still active' "$(unit_state sky-panel.service)" active
    chk 'rollback dry run: switch still rust' "$(tr -d '[:space:]' <"$XDG_CONFIG_HOME/sky-desktop/panel-backend")" rust
    mark 'rollback'
    sp_run rollback rollback
    chk 'rollback exit code' "$last_rc" 0
    chk_true 'every step printed ok or skipped (no FAILED)' '! grep -q FAILED "$PANEL_BENCH_DIR/rollback.out"'
    chk 'switch file' "$(tr -d '[:space:]' <"$XDG_CONFIG_HOME/sky-desktop/panel-backend")" plasma
    chk 'state status' "$(sp_state_status)" rolled-back
    chk 'sky-panel.service inactive' "$(unit_state sky-panel.service)" inactive
    chk 'sky-panel.service disabled' "$(unit_enabled sky-panel.service)" disabled
    for f in plasma-org.kde.plasma.desktop-appletsrc plasmashellrc panel.json launchers.json; do
        rel=$f; [[ $f == panel.json || $f == launchers.json ]] && rel=sky-desktop/$f
        if [[ $f == plasmashellrc ]]; then
            # plasmashell rewrites this file itself when it starts (it drops the [PlasmaViews] entries of panels that do not exist): the check is
            # that it kept nothing that is not in the backup (the restore wrote the backup, nothing else added lines)
            chk "$f has no line that the backup does not have (plasmashell only pruned stale panel views)" "$(comm -13 <(sort "$b/$f") <(sort "$XDG_CONFIG_HOME/$rel") | wc -l)" 0
        else
            chk "$f is byte-equal to the backup" "$(file_sum "$XDG_CONFIG_HOME/$rel")" "$(file_sum "$b/$f")"
        fi
        chk "$f is byte-equal to the file before the migration" "$(file_sum "$b/$f")" "$(file_sum "$PANEL_BENCH_DIR/orig/$f")"
    done
    for u in sky-weather.timer netqd.service sysqd.service sky-telegram-watch.service sky-layout-badges.service sky-popupd.service; do
        chk "stop list: $u active again" "$(unit_state $u)" active
        chk "stop list: $u enabled again" "$(unit_enabled $u)" enabled
    done
    chk 'sky-genmond.service restarted again (3 starts)' "$(wc -l <"$sd/stubs/sky-genmond.service.log")" 3
    chk 'sky-windows-reload command called twice in all' "$(wc -l <"$sd/stubs/reload-kwin.log")" 2
    chk_true 'plasmashell was stopped and started around the restore' '[[ $(grep -c "plasmashell stop" "$PANEL_BENCH_DIR/shell-events.txt") == 1 && $(grep -c "plasmashell start" "$PANEL_BENCH_DIR/shell-events.txt") == 1 ]]'
    # the Plasma panel is back
    wait_until 60 sky_panels_are_back
    docks=$(kp dock_layers r-docks)
    echo "AFTER_ROLLBACK: docks: $docks; sky panels: $(sky_panels); work areas: $(kp work_areas r-wa)"
    chk 'the Plasma panel is back: Sky panel containments' "$(sky_panels)" 2
    chk_true 'no layer-shell dock of the Rust panel any more' '[[ " $docks" != *" @Virtual-"* ]]'
    chk_true 'plasmashell dock windows are back on both outputs' '[[ $docks == *plasmashell@Virtual-0* && $docks == *plasmashell@Virtual-1* ]]'
    # again: idempotent
    mark 'rollback again'
    sp_run rollback-again rollback
    chk 'second rollback exit code' "$last_rc" 0
    chk_true 'second rollback did not restore again (the backup is used once) and left plasmashell alone' '[[ $(grep -c "plasmashell stop" "$PANEL_BENCH_DIR/shell-events.txt") == 1 ]] && grep -q "restored by an earlier rollback" "$PANEL_BENCH_DIR/rollback-again.out"'
    chk 'second rollback: appletsrc still byte-equal to the backup' "$(file_sum "$XDG_CONFIG_HOME/plasma-org.kde.plasma.desktop-appletsrc")" "$(file_sum "$b/plasma-org.kde.plasma.desktop-appletsrc")"
    return "$rc"
}
