# parity: LIF-004
# migrate (plan step 5.7): `sky-panel migrate` rehearsed in the bench on a COPY of the owner's config (lib/migrate.sh has the world and the seams).
#   before  the owner's Plasma panels hold both outputs (private plasmashell, Sky plasmoids, copied appletsrc/plasmashellrc/panel.json/launchers.json)
#   dry run `migrate --dry-run` changes nothing (no switch, no state file, no unit started)
#   migrate backup of the four files, switch `rust`, readers restarted, sky-panel.service started (ready) BEFORE the Plasma panels are removed,
#           stop list stopped, unit enabled; the Rust panel holds the top zone on every output, plasmashell has no Sky panel, the launcher host exists
#   again   a second `migrate` keeps the first backup and ends the same
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_ORIGINAL_PANEL=1 SCENARIO_OWNER_CONFIG=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/migrate.sh"
scenario_prepare() { migrate_prepare; }
run_scenario() {
    local rc=0 sd i
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    migrate_setup || return $?
    export BENCH_HERE=$here
    migrate_checks_before
    APPLETS_BEFORE=$(file_sum "$XDG_CONFIG_HOME/plasma-org.kde.plasma.desktop-appletsrc"); PANEL_JSON_BEFORE=$(file_sum "$XDG_CONFIG_HOME/sky-desktop/panel.json")
    echo "BEFORE_SUMS: appletsrc=$APPLETS_BEFORE panel.json=$PANEL_JSON_BEFORE"
    mark 'migrate dry run'
    sp_run migrate-dry migrate --dry-run
    chk 'dry run exit code' "$last_rc" 0
    chk_true 'dry run printed the plan and changed nothing' '[[ ! -e $XDG_CONFIG_HOME/sky-desktop/panel-backend && ! -e $PANEL_BENCH_DIR/state/sky-desktop/panel-migrate/state && $(unit_state sky-panel.service) == inactive && $(unit_state sky-weather.timer) == active ]]'
    chk 'dry run left appletsrc alone' "$(file_sum "$XDG_CONFIG_HOME/plasma-org.kde.plasma.desktop-appletsrc")" "$APPLETS_BEFORE"
    mark 'migrate'
    sp_run migrate migrate
    migrate_checks_after
    # second run: idempotent, the first backup is kept
    local first; first=$(sp_state_backup)
    mark 'migrate again'
    sp_run migrate-again migrate
    chk 'second migrate exit code' "$last_rc" 0
    chk 'second migrate keeps the first backup' "$(sp_state_backup)" "$first"
    chk 'second migrate: the panel unit is still active' "$(unit_state sky-panel.service)" active
    chk 'second migrate: no Sky panel came back' "$(sky_panels)" 0
    sdctl stop sky-panel.service >/dev/null 2>&1 || :
    return "$rc"
}
