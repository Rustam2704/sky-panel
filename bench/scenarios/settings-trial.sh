# settings-trial (owner 26.12): the settings window stays open while a picture of a bar item is changed again and again and nothing is
# accepted (no Apply, no OK). Does the panel or the window grow, or keep working, afterwards?
#   1. the window opens; memory and processor time of the panel, of its child processes and of the window over SETTINGS_TRIAL_WINDOW s
#      (default 60);
#   2. SETTINGS_TRIAL_CHANGES (default 200) changes of the power button's picture in panel.json, the way the window writes them (the
#      whole file is replaced), with SETTINGS_TRIAL_CLICKS ("x,y x,y ...", logical px of the bench screen; none by default) pressed
#      after every change, so that the window makes trial edits of its own; then the same measurement;
#   3. the same number of changes once more and the measurement (the first round also fills caches, the second shows what a change
#      leaves behind);
#   4. SETTINGS_TRIAL_REST s (default 600) of nothing with the window still open, and the measurement.
# One line per process and measurement: TRIAL <phase> <who> pss_kb= rss_kb= threads= cpu_percent=. Verdict: from phase 2 to phase 3 the
# Pss of the panel and of the window grows by less than SETTINGS_TRIAL_GROWTH_KB (default 2048) each, and in phase 4 neither uses
# SETTINGS_TRIAL_REST_CPU percent of a core (default 1.0) more than it did in phase 1 (the bench's panel is a debug build that also
# writes its wire trace, so its own rest is not zero).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }
write_panel() {   # write_panel <picture of the power button>
    python3 - "$XDG_CONFIG_HOME/sky-desktop/panel.json" "$1" <<'PY'
import json, os, sys
out, power = sys.argv[1:]
def b(kind, **more): return {"kind": kind, "visible": True, "gap": 12, "scale": 1.0, "color": None, "font": None, **more}
json.dump({"items": [b("apple"), b("battery", picture="relics"), b("wifi"), b("audio"), b("clock"), b("power", picture=power)]}, open(out + ".new", "w"))
os.replace(out + ".new", out)
PY
}
scenario_pre_panel() {
    mkdir -p "$XDG_CONFIG_HOME/sky-desktop" "$XDG_DATA_HOME/sky-panel/bar/power/one" "$XDG_DATA_HOME/sky-panel/bar/power/two"
    python3 - "$XDG_DATA_HOME/sky-panel/bar/power" <<'PY'
import json, random, sys
from PIL import Image
random.seed(7)
for n, base in (("one", (0, 0, 250)), ("two", (0, 160, 60))):
    d = f"{sys.argv[1]}/{n}"
    json.dump({"for": "power", "how": "button", "height": 60, "animate": {"lit": {"frames": 8, "ms": 80}}}, open(d + "/icon.json", "w"))
    # pictures of a real set's size, not flat: a flat one costs the cache nothing
    def noisy(c): return Image.frombytes("RGBA", (256, 256), bytes(v for _ in range(256 * 256) for v in (c[0], c[1], c[2] ^ random.getrandbits(5), 255)))
    noisy(base).save(d + "/rest.png")
    for i in range(8): noisy((250, 20 + 30 * i, base[2] // 2)).save(f"{d}/lit-{i + 1}.png")
PY
    write_panel one
    printf '[]\n' >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 x y px py m win_pid="" d i click hz secs=${SETTINGS_TRIAL_WINDOW:-60} changes=${SETTINGS_TRIAL_CHANGES:-200}
    hz=$(getconf CLK_TCK)
    sleep "${PANEL_RUST_SCENE_SETTLE:-4}"
    read -r _ x y <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^clock ' | head -1)"
    [[ -n ${x:-} ]] || { echo 'FAIL no clock area'; return 1; }
    m=$(log_n); finput move 900 900; sleep .5; finput right "$x" "$y"; sleep 1.5
    read -r px py <<<"$(ev_since "$m" | sed -n 's/.*event=menu state=placed x=\(-\?[0-9]*\) y=\(-\?[0-9]*\).*/\1 \2/p' | tail -1)"
    [[ -n ${px:-} ]] || { echo 'FAIL the bar menu was not placed'; return 1; }
    finput left "$((px + 60))" "$((py + 20))"; sleep 4
    for d in /proc/[0-9]*; do
        [[ ${d#/proc/} != "$panel_pid" && $(tr '\0' ' ' <"$d/cmdline" 2>/dev/null) == *sky-panel\ settings* ]] || continue
        grep -qza "XDG_CONFIG_HOME=$XDG_CONFIG_HOME" "$d/environ" 2>/dev/null && win_pid=${d#/proc/}
    done
    [[ -n $win_pid ]] || { echo 'FAIL the settings window did not start'; return 1; }
    echo "OK   the settings window runs: pid $win_pid"
    shotm settings-open
    ticks() { awk '{print $14 + $15}' "/proc/$1/stat" 2>/dev/null || echo 0; }
    declare -A pss cpu
    measure() {   # measure <phase>: one line for the panel, each of its children and the window
        local who pid t0 t1 list=("panel:$panel_pid" "window:$win_pid") c
        for c in $(pgrep -P "$panel_pid"); do [[ $c == "$win_pid" ]] || list+=("child-$(tr -d '\n' <"/proc/$c/comm" 2>/dev/null):$c"); done
        declare -A before; for who in "${list[@]}"; do before[$who]=$(ticks "${who##*:}"); done
        sleep "$secs"
        for who in "${list[@]}"; do
            pid=${who##*:}; t0=${before[$who]}; t1=$(ticks "$pid")
            [[ -d /proc/$pid ]] || { echo "TRIAL $1 ${who%%:*} gone"; continue; }
            pss[$1/${who%%:*}]=$(awk '/^Pss:/{print $2}' "/proc/$pid/smaps_rollup" 2>/dev/null)
            cpu[$1/${who%%:*}]=$(awk -v a="$t0" -v b="$t1" -v hz="$hz" -v s="$secs" 'BEGIN { printf "%.2f", (b - a) / hz / s * 100 }')
            echo "TRIAL $1 ${who%%:*} pss_kb=${pss[$1/${who%%:*}]} rss_kb=$(awk '/^VmRSS:/{print $2}' "/proc/$pid/status") threads=$(threads "$pid") cpu_percent=${cpu[$1/${who%%:*}]}"
        done
    }
    change() {   # change <how many>: the picture goes one, two, one, ... and the clicks follow each
        for ((i = 0; i < $1; ++i)); do
            if (( i % 2 )); then write_panel one; else write_panel two; fi
            sleep .3
            for click in ${SETTINGS_TRIAL_CLICKS:-}; do "$BENCH_FAKE" left "${click%,*}" "${click#*,}" >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1; sleep .3; done
        done
    }
    measure 1-open
    m=$(log_n); change "$changes"; sleep 5
    echo "CHANGES round 1: $changes written, the panel read its settings $(ev_since "$m" | grep -c 'event=settings') times"
    shotm settings-changed
    measure 2-changed
    change "$changes"; sleep 5
    measure 3-changed-again
    sleep "${SETTINGS_TRIAL_REST:-600}"
    measure 4-rested
    shotm settings-rested
    if grep -a 'event=bar-art' "$PANEL_LOG" | tail -3 | sed 's/^/LOG /' | grep .; then echo 'FAIL: a picture was refused'; rc=1; fi
    for d in panel window; do
        i=$(( ${pss[3-changed-again/$d]:-0} - ${pss[2-changed/$d]:-0} ))
        if (( i < ${SETTINGS_TRIAL_GROWTH_KB:-2048} )); then echo "OK   $d: $changes more changes left $i kB"; else echo "FAIL $d: $changes more changes left $i kB"; rc=1; fi
        if awk -v c="${cpu[4-rested/$d]:-100}" -v b="${cpu[1-open/$d]:-0}" -v l="${SETTINGS_TRIAL_REST_CPU:-1.0}" 'BEGIN { exit !(c <= b + l) }'; then echo "OK   $d at rest: ${cpu[4-rested/$d]} % of a core (${cpu[1-open/$d]} before the changes)"; else echo "FAIL $d at rest: ${cpu[4-rested/$d]:-?} % of a core (${cpu[1-open/$d]:-?} before the changes)"; rc=1; fi
    done
    panel_alive || { echo PANEL_DEAD; rc=1; }
    kill "$win_pid" 2>/dev/null || :
    return "$rc"
}
