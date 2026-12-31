# tooltip-live (setup-83 TIPS, owner 25.11): while the pointer rests on cpu, memory or gpu, the tooltip shows fresh numbers every 0.5 s
# (its own 0.5 s window, src/data/proc.rs TipSampler) and keeps its width; after the hide nothing ticks. Real /proc and the real GPU
# counter (no scene fakes). Two pictures per item 1 s apart (for cpu a load starts between them); the reporter compares the crops; the
# wire shows the tooltip surface's attaches (about 2 per second while shown, none after the hide).
# TOOLTIP_LIVE_FAKE_CPU=1: /proc is a copy whose `stat` a writer advances at 30 % busy, then 80 % (a machine already at 100 % shows no
# change under `yes`); meminfo is then a static copy.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() {
    [[ ${TOOLTIP_LIVE_FAKE_CPU:-} == 1 ]] || return 0
    mkdir -p "$PANEL_BENCH_DIR/fakeproc/net"; cp /proc/meminfo "$PANEL_BENCH_DIR/fakeproc/meminfo"
    echo 'cpu  1000 0 0 1000 0 0 0 0 0 0' >"$PANEL_BENCH_DIR/fakeproc/stat"
    # a route table with the header line alone: «no default route» without a warning
    printf 'Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n' >"$PANEL_BENCH_DIR/fakeproc/net/route"
    export SKY_FAKE_PROC=$PANEL_BENCH_DIR/fakeproc
}
fake_cpu_writer() {   # $1 seconds at 30 % busy, then $1 seconds at 80 %; one write every 0.1 s
    python3 - "$PANEL_BENCH_DIR/fakeproc/stat" "$1" <<'PY' &
import os, sys, time
path, half = sys.argv[1], float(sys.argv[2])
busy = idle = 1000
start = time.monotonic()
while (t := time.monotonic() - start) < 2 * half:
    b = 3 if t < half else 8
    busy += b; idle += 10 - b
    with open(path + '.new', 'w') as f:
        f.write(f'cpu  {busy} 0 0 {idle} 0 0 0 0 0 0\n')
    os.replace(path + '.new', path)
    time.sleep(0.1)
PY
    writer_pid=$!
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 out=Virtual-0 k n x y hold_pid i
    local -a load=()
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    local aim; aim=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" "$out") || { echo 'FAIL: no hit-table line'; return 1; }
    echo "AREAS: $(tr '\n' ';' <<<"$aim")"
    mark start
    for k in cpu memory gpu; do
        read -r n x y <<<"$(grep -E "^$k " <<<"$aim" | sed -n 1p)"
        [[ -n ${x:-} ]] || { echo "FAIL: no $k area"; rc=1; continue; }
        mark "hover $k"
        writer_pid=
        if [[ $k == cpu && ${TOOLTIP_LIVE_FAKE_CPU:-} == 1 ]]; then fake_cpu_writer 6; fi
        finput hold "$x" "$y" 14000 & hold_pid=$!
        sleep 2
        shotm "tooltip-live-$k-a"
        if [[ $k == cpu && -z $writer_pid ]]; then
            load=(); for ((i=0; i<$(nproc); ++i)); do timeout 4 sh -c 'yes >/dev/null' & load+=($!); done
        fi
        sleep 4
        shotm "tooltip-live-$k-b"
        wait "$hold_pid" || :
        for i in "${load[@]}" $writer_pid; do wait "$i" 2>/dev/null || :; done; load=()
        mark "leave $k"
        sleep 2
        mark "after hide $k"
    done
    mark end
    grep -a 'event=tooltip' "$PANEL_LOG" | sed 's/^/LOG /'
    echo "BENCH_DIR $PANEL_BENCH_DIR"
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
