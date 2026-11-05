# parity: LIF-001
# parity: APY-001
# parity: APY-002
# parity: APY-003
# parity: APY-004
# parity: PJS-007
# parity: PJS-008
# parity: PJS-009
# backend-rust (plan step 5.2): ~/.config/sky-desktop/panel-backend says `rust`. The same REAL components as backend-plasma, the same
# triggers in the same order (appletsrc order edit, a pin, a panel.json edit that changes the declared panel, output hot-unplug / plug):
# no sky-panel-apply call, no sky-panel-set call, no launchers.json mirror, no panel-* D-Bus object, no Plasma panel in the private
# plasmashell (it has desktop containments only; panels were removed at start), while the wallpaper half of genmond (state, fire) still
# answers and the Rust panel (running, the release binary under test) follows the outputs. Counterpart of backend-plasma, which shows
# every one of these triggers DOES act with the default switch.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() { source "$here/lib/backend.sh"; backend_prepare rust; }
run_scenario() { source "$here/lib/backend.sh"; need_panel || return $?; backend_run rust; }
