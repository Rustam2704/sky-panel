# parity: ITM-017
# memgrow (REGISTER P63): does the panel's memory keep growing at idle? A fresh panel WITHOUT the wire trace, 2 outputs 2880x1800
# (V1 at 1.4), all items and sources live (the idle scenario's state), sampled every PANEL_RUST_MEM_STEP seconds (default 30) for
# PANEL_RUST_MEM_SECS (default 1800; run with KWIN_BENCH_TIMEOUT above it). One line per sample: MEM t pss_kb rss_kb anon_kb vmdata_kb
# threads; the series is written to $PANEL_BENCH_DIR/memgrow.csv. Verdict: the growth over the last half of the run, as a straight-line
# fit, stays below PANEL_RUST_MEM_SLOPE_KB_PER_MIN (default 5 kB/min); the warm-up of the first minutes is not judged.
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 secs=${PANEL_RUST_MEM_SECS:-1800} step=${PANEL_RUST_MEM_STEP:-30} csv=$PANEL_BENCH_DIR/memgrow.csv t0 t now
    kill "$panel_pid"; wait "$panel_pid" 2>/dev/null || :
    PANEL_WAYLAND_DEBUG=0 start_panel "$PANEL_BENCH_DIR/panel-notrace.log" || return 1
    sleep "${PANEL_RUST_COST_SETTLE:-10}"
    echo 't_s,pss_kb,rss_kb,anon_kb,vmdata_kb,threads,heap_kb,arenas_kb,other_anon_kb,files_kb' >"$csv"
    t0=$(date +%s)
    while :; do
        now=$(date +%s); t=$((now - t0))
        panel_alive || { echo PANEL_DEAD; rc=1; break; }
        # where the Pss sits: [heap] (main arena), anonymous mappings of >= 60 MB (thread arenas), other anonymous, file-backed
        printf '%s,%s,%s,%s,%s,%s,%s\n' "$t" "$(awk '/^Pss:/{print $2}' /proc/$panel_pid/smaps_rollup)" "$(awk '/^Rss:/{print $2}' /proc/$panel_pid/smaps_rollup)" \
            "$(awk '/^Anonymous:/{print $2}' /proc/$panel_pid/smaps_rollup)" "$(awk '/^VmData:/{print $2}' /proc/$panel_pid/status)" "$(threads "$panel_pid")" \
            "$(awk '/^[0-9a-f]+-[0-9a-f]+ /{ split($1, a, "-"); size = (strtonum("0x" a[2]) - strtonum("0x" a[1])) / 1024; name = $6; kind = (name == "[heap]") ? "heap" : (name == "" && size >= 60000) ? "arena" : (name == "") ? "anon" : "file" } /^Pss:/{ pss[kind] += $2 } END { printf "%d,%d,%d,%d", pss["heap"], pss["arena"], pss["anon"], pss["file"] }' /proc/$panel_pid/smaps)" >>"$csv"
        echo "MEM at=$(date +%s) $(tail -1 "$csv")"
        [[ $t -lt $secs ]] || break
        sleep "$step"
    done
    python3 - "$csv" "${PANEL_RUST_MEM_SLOPE_KB_PER_MIN:-5}" <<'PY' || rc=1
import csv, sys
rows = [tuple(map(int, r)) for r in list(csv.reader(open(sys.argv[1])))[1:]]
limit = float(sys.argv[2])
half = rows[len(rows) // 2:]
n = len(half)
if n < 4:
    print('MEMGROW_VERDICT too few samples'); sys.exit(1)
xs = [r[0] / 60 for r in half]; ys = [r[1] for r in half]
mx, my = sum(xs) / n, sum(ys) / n
slope = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs)
print('MEMGROW first=%d kB last=%d kB min=%d max=%d; slope of the last half = %.2f kB/min (limit %.1f)' % (rows[0][1], rows[-1][1], min(r[1] for r in rows), max(r[1] for r in rows), slope, limit))
sys.exit(0 if slope <= limit else 1)
PY
    cp "$csv" "${PANEL_RUST_MEM_COPY:-/dev/null}" 2>/dev/null || :
    return "$rc"
}
