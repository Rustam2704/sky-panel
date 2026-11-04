# cost (S1 Q6, ported): PSS/RSS/threads and CPU over an idle window for sky-panel (the original measured plasmashell).
# Oracle numbers: S1-bench-facts.md section 6. Window length: PANEL_RUST_COST_SECS (default 60).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4
measure() {
    local label=$1 pid=$2 secs=${PANEL_RUST_COST_SECS:-60}
    echo "COST_${label}_PSS_KB=$(awk '/^Pss:/{print $2}' /proc/$pid/smaps_rollup) RSS_KB=$(awk '/^Rss:/{print $2}' /proc/$pid/smaps_rollup) THREADS=$(ls /proc/$pid/task | wc -l)"
    mark "${label} window start"
    python3 - "$pid" "$label" "$secs" <<'PY'
import os, sys, time
pid, label, secs = int(sys.argv[1]), sys.argv[2], float(sys.argv[3])
def ticks():
    f = open(f'/proc/{pid}/stat').read().rsplit(')', 1)[1].split()
    return int(f[11]), int(f[12])
u0, s0 = ticks(); t0 = time.monotonic()
time.sleep(secs)
u1, s1 = ticks(); dt = time.monotonic() - t0; hz = os.sysconf('SC_CLK_TCK')
print('COST_%s_CPU_%ds_PERCENT=%.2f (user %.2f sys %.2f) over %.1fs' % (label, secs, (u1+s1-u0-s0)/hz/dt*100, (u1-u0)/hz/dt*100, (s1-s0)/hz/dt*100, dt))
PY
    mark "${label} window end"
}
run_scenario() {
    need_panel || return $?
    sleep "${PANEL_RUST_COST_SETTLE:-15}"
    measure SKY_PANEL "$panel_pid"
    measure MEMORY_HELPER "$helper_pid"
}
