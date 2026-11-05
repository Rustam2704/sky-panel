# parity: LIF-001
# parity: APY-001
# parity: APY-002
# parity: APY-003
# parity: APY-004
# backend-plasma (plan step 5.2): the DEFAULT. No ~/.config/sky-desktop/panel-backend (= `plasma`): the three components that carry panel
# code behave exactly as before. In the private session the REAL repo files run: sky-genmond (panel half on: panel-* D-Bus objects, appletsrc
# watch -> sky-panel-order-sync -> sky-panel-set adopt-order, dock change -> launchers.json + `sky-panel-apply --reconcile`, panel.json
# change -> --reconcile) and memory-helper.py (output set change -> --reconcile after 2 s, which here really runs the REAL
# sky-panel-apply: a Plasma panel appears in the private plasmashell). No Rust panel runs. The unit tests of the old behaviour
# (tests/test_sky_panel_js.py, test_panel_order_sync.py, test_panel_push_ipc.py, test_spectre_panel.py) and the OLD bench (tests/panel_bench
# outputs, push) are the other half of this proof. Its counterpart: backend-rust.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() { source "$here/lib/backend.sh"; backend_prepare plasma; }
run_scenario() { source "$here/lib/backend.sh"; backend_run plasma; }
