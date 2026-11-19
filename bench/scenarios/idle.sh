# parity: G1-059
# parity: LIF-007
# parity: STR-012
# parity: ITM-017
# parity: G1-058
# parity: G1-253
# idle (plan step 1.4, M6): the steady state of the Rust panel, measured the way S1 measured plasmashell (S1-bench/idle.py + /proc
# smaps_rollup + utime/stime ticks), 2 outputs 2880x1800 (V1 at 1.4), real fire sheets of ~/.local/share/sky-desktop/fire, real clock.
#   window 1 (WAYLAND_DEBUG trace, PANEL_RUST_IDLE_SECS, default 60 s): commits per surface, damage rectangles of every commit,
#       frame requests; lib/idlecheck.py: every rectangle inside the clock picture or the fire cell, fire at the 60 ms cadence, clock 1/s,
#       a frame request only with a commit (every commit carries one since 7c702adb), no whole-surface commit;
#   window 2 (screens off = fire hidden, 10 s): ZERO commits/frames/attaches and ZERO context switches of every thread (no timer, no poll);
#       screens back on: the fire is back;
#   window 3 (a fresh panel WITHOUT the trace, 60 s): CPU % (user+sys ticks), PSS/RSS/threads, context switches per second;
#   numeric targets: lower than S1 section 6 (3.38 % CPU, 242.3 MB PSS, 17.76 commits/s per panel) and than S2 section 4 (8.5 % / 364 MB).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
measure_idle() {
    local pid=$1 secs=$2
    echo "IDLE_PSS_KB=$(awk '/^Pss:/{print $2}' /proc/$pid/smaps_rollup) RSS_KB=$(awk '/^Rss:/{print $2}' /proc/$pid/smaps_rollup) THREADS=$(ls /proc/$pid/task | wc -l)"
    mark 'cpu window start'
    python3 - "$pid" "$secs" <<'PY'
import os, sys, time
pid, secs = int(sys.argv[1]), float(sys.argv[2])
def ticks():
    f = open(f'/proc/{pid}/stat').read().rsplit(')', 1)[1].split()
    return int(f[11]), int(f[12])
def ctxt():
    t = 0
    for tid in os.listdir(f'/proc/{pid}/task'):
        for line in open(f'/proc/{pid}/task/{tid}/status'):
            if 'ctxt_switches' in line:
                t += int(line.split()[1])
    return t
u0, s0 = ticks(); c0 = ctxt(); t0 = time.monotonic()
time.sleep(secs)
u1, s1 = ticks(); c1 = ctxt(); dt = time.monotonic() - t0; hz = os.sysconf('SC_CLK_TCK')
print('IDLE_CPU_PERCENT=%.2f (user %.2f sys %.2f) over %.1fs  ctxt_switches_per_s=%.1f' % ((u1+s1-u0-s0)/hz/dt*100, (u1-u0)/hz/dt*100, (s1-s0)/hz/dt*100, dt, (c1-c0)/dt))
PY
    mark 'cpu window end'
    echo "IDLE_PSS_KB_AFTER=$(awk '/^Pss:/{print $2}' /proc/$pid/smaps_rollup)"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 secs=${PANEL_RUST_IDLE_SECS:-60} s1 s2 out
    sleep "${PANEL_RUST_COST_SETTLE:-10}"
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    grep -a 'event=scene' "$PANEL_LOG" | sed 's/^/START /'
    grep -a 'event=fire-dir' "$PANEL_LOG" | sed 's/^/START /'
    # window 1: the wire
    mark 'wire start'; sleep "$secs"; mark 'wire end'
    python3 "$here/lib/idlecheck.py" "$PANEL_LOG" "$PANEL_WIRE" "$(mark_time 'wire start')" "$(mark_time 'wire end')" --fire yes || rc=1
    # window 2: the fire hidden (screens off)
    n=$(log_n); mark 'dpms off'
    kscreen-doctor --dpms off >"$PANEL_BENCH_DIR/dpms-off.log" 2>&1 || { echo "DPMS_OFF_FAILED: $(cat "$PANEL_BENCH_DIR/dpms-off.log")"; return 1; }
    sleep 3; mark 'hidden start'
    expect_ev "$n" 'event=fire-visible .*visible=false reason=screen-off' 2 'fire hidden on both outputs' || rc=1
    s1=$(ctxt_switches "$panel_pid"); thread_switches "$panel_pid" >"$PANEL_BENCH_DIR/threads-before.txt"
    sleep 10; mark 'hidden end'
    s2=$(ctxt_switches "$panel_pid"); thread_switches "$panel_pid" >"$PANEL_BENCH_DIR/threads-after.txt"
    python3 "$here/lib/idlecheck.py" "$PANEL_LOG" "$PANEL_WIRE" "$(mark_time 'hidden start')" "$(mark_time 'hidden end')" --fire hidden || rc=1
    echo "HIDDEN_WINDOW ctxt_switches_delta=$((s2 - s1)) threads=$(threads "$panel_pid")"
    paste "$PANEL_BENCH_DIR/threads-before.txt" "$PANEL_BENCH_DIR/threads-after.txt" | awk '{ printf "THREAD %s tid=%s before=%s after=%s\n", $1, $2, $3, $6 }'
    # Stage 2 (M-int-2): the net loop keeps running while the screens are off (2.3a: the original netqd did; the probes' windows and the
    # rates need continuous samples): its 1 s timer, the two ICMP probe threads and the link thread wake. Everything else (fire, clock,
    # gpu/proc timers excepted: they are 2 s timers) must be quiet: the budget is the net loop's own, 25 switches a second over all threads.
    [[ $((s2 - s1)) -le 250 ]] || { echo "FAIL: the panel woke up while the screens were off: $((s2 - s1)) switches in 10 s (budget 250: the net loop + 2 s timers)"; rc=1; }
    n=$(log_n); mark 'dpms on'
    kscreen-doctor --dpms on >"$PANEL_BENCH_DIR/dpms-on.log" 2>&1 || return 1
    sleep 4; mark 'on settled'
    expect_ev "$n" 'event=fire-visible .*visible=true reason=-' 2 'fire back on both outputs' || rc=1
    sleep 8; mark 'resumed end'
    python3 "$here/lib/idlecheck.py" "$PANEL_LOG" "$PANEL_WIRE" "$(mark_time 'on settled')" "$(mark_time 'resumed end')" --fire yes || rc=1
    # window 3: a fresh panel without the trace
    kill "$panel_pid"; wait "$panel_pid" 2>/dev/null || :
    PANEL_WAYLAND_DEBUG=0 start_panel "$PANEL_BENCH_DIR/panel-notrace.log" || return 1
    sleep "${PANEL_RUST_COST_SETTLE:-10}"
    measure_idle "$panel_pid" "$secs"
    echo "S1_PLASMASHELL cpu_percent=3.38 pss_kb=242300 commits_per_s_per_panel=17.76 | S2_LIVE cpu_percent=8.5 pss_kb=364000"
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
