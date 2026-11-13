#!/usr/bin/env bash
# Bench driver for the Rust panel (plan step 0.8): runs the built `sky-panel` inside tools/kwin-bench ONLY.
#   tests/panel_rust_bench/run.sh <scenario> [--outputs 1|2]
# Scenarios: smoke layer surface outputs idle input fullscreen kickoff tooltip rclick cost touch pen geom-owner probe-* kickoff-place   (see README.md)
# Original-panel scenarios (geom-owner, probe-*, kickoff-place; plan 0.5/0.9/0.10) set SCENARIO_ORIGINAL_PANEL=1: they run the
# ORIGINAL plasmashell panel (lib/original.sh) instead of sky-panel.
# Safety (live-desktop control): the driver refuses to run without tools/kwin-bench, never starts kwin_wayland/plasmashell
# itself outside that boundary, never uses the live bus, never pkills by name, and compares the live plasmashell pid list
# before and after (a bench plasmashell lives in a kwin-bench-*.scope cgroup and is not counted).
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(cd "$here/../.." && pwd -P)
self="$here/run.sh"
SCENARIOS='osk-wifi-key smoke layer surface outputs clamshell crash screen-off state-loss scene launchers clicks shortcuts windows telegram dock strip sni identity session-prep pixels popup menud-loss idle memgrow input fullscreen kickoff tooltip rclick cost touch pen geom-owner probe-dock probe-surface probe-rclick probe-tooltip probe-desk-host probe-svc-panel probe-notify-look kickoff-place kickoff-host unit backend-plasma backend-rust migrate rollback wifi-menu probe-shot probe-shot-dbus'
scenario=${PANEL_BENCH_SCENARIO:-${1:-}}

live_plasmashell() {  # pids of plasmashell processes that are NOT inside a kwin-bench scope
    local p out=''
    for p in $(pgrep -x plasmashell -u "$(id -u)" 2>/dev/null || :); do
        grep -q 'kwin-bench' "/proc/$p/cgroup" 2>/dev/null || out+="$p "
    done
    echo "${out% }"
}

if [[ ${PANEL_BENCH_INSIDE:-} != 1 ]]; then
    usage() { echo "usage: tests/panel_rust_bench/run.sh {${SCENARIOS// /|}} [--outputs 1|2]" >&2; exit 2; }
    [[ -n $scenario && " $SCENARIOS " == *" $scenario "* ]] || usage
    bench="$repo/tools/kwin-bench"
    [[ -x $bench ]] || { echo "panel-rust bench: $bench is required (bench boundary); refusing to run" >&2; exit 2; }
    output_count=''
    if [[ ${2:-} == --outputs && ${3:-} =~ ^[12]$ && $# == 3 ]]; then output_count=$3
    elif [[ $# -gt 1 && ${PANEL_BENCH_SCENARIO:-} == '' ]]; then usage; fi
    # scenario defaults (SCENARIO_OUTPUTS / SCENARIO_SIZE / SCENARIO_SCALE / SCENARIO_NEEDS_PLASMASHELL); sourcing only defines
    SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE='' SCENARIO_NEEDS_PLASMASHELL=0 SCENARIO_ORIGINAL_PANEL=0 SCENARIO_OWNER_CONFIG=0 SCENARIO_FAKE_INTERNAL_OUTPUT=''
    source "$here/scenarios/$scenario.sh"
    output_count=${output_count:-$SCENARIO_OUTPUTS}
    run_dir=$(mktemp -d /tmp/panel-rust-bench-XXXXXX) || exit 2
    export PANEL_BENCH_DIR=$run_dir PANEL_BENCH_SCENARIO=$scenario KWIN_BENCH_OUTPUT_COUNT=$output_count
    export PANEL_BENCH_SIZE=${PANEL_BENCH_SIZE:-$SCENARIO_SIZE} PANEL_BENCH_SCALE=${PANEL_BENCH_SCALE-$SCENARIO_SCALE}
    export PANEL_BENCH_NEEDS_PLASMASHELL=${PANEL_BENCH_NEEDS_PLASMASHELL:-$SCENARIO_NEEDS_PLASMASHELL}
    # test seam of the panel's role rule (bench connectors are Virtual-N, never eDP-*), see src/start.rs
    export SKY_FAKE_INTERNAL_OUTPUT=${SKY_FAKE_INTERNAL_OUTPUT:-$SCENARIO_FAKE_INTERNAL_OUTPUT}
    export PANEL_BENCH_ORIGINAL=$SCENARIO_ORIGINAL_PANEL PANEL_BENCH_OWNER_CONFIG=${PANEL_BENCH_OWNER_CONFIG:-$SCENARIO_OWNER_CONFIG}
    [[ $SCENARIO_ORIGINAL_PANEL != 1 ]] || export PANEL_BENCH_NEEDS_PLASMASHELL=1
    export XDG_RUNTIME_DIR=$run_dir/runtime XDG_CONFIG_HOME=$run_dir/config XDG_DATA_HOME=$run_dir/data XDG_CACHE_HOME=$run_dir/cache
    mkdir -m 700 -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$run_dir/bin"
    # the telegram indicator's left click starts `sky-telegram-toggle` when Telegram has no window: in EVERY scenario that is a
    # stand-in that only logs the call (the bench never starts the owner's real script)
    printf '#!/bin/sh\necho "sky-telegram-toggle $*" >>"%s/spawn.log"\n' "$run_dir" >"$run_dir/bin/fake-telegram-toggle"
    chmod +x "$run_dir/bin/fake-telegram-toggle"
    export SKY_TELEGRAM_TOGGLE=$run_dir/bin/fake-telegram-toggle
    panel_bin=${PANEL_RUST_BIN:-$repo/rust/target/debug/sky-panel}
    if [[ -x $panel_bin ]]; then cp "$panel_bin" "$run_dir/bin/sky-panel"
    elif [[ ${PANEL_RUST_REQUIRE_BIN:-} == 1 ]]; then echo "panel-rust bench: no built sky-panel at $panel_bin (PANEL_RUST_REQUIRE_BIN=1)" >&2; exit 2
    fi
    if declare -F scenario_prepare >/dev/null; then scenario_prepare; fi   # a scenario's fakes (env of the panel), made before the bench starts
    if [[ $SCENARIO_ORIGINAL_PANEL == 1 ]]; then source "$here/lib/original.sh"; original_prepare; fi
    "$here/lib/build.sh" "$run_dir/bin" >"$run_dir/build-fake-input.log" 2>&1 || { cat "$run_dir/build-fake-input.log" >&2; exit 2; }
    export PATH="$run_dir/bin:$PATH" PANEL_BENCH_INSIDE=1
    export SKY_THEME=${SKY_THEME:-$repo/desktop/share/sky-desktop/theme.json}   # the private XDG_DATA_HOME has no installed copy
    # the share the items read (strings, icons, mask, ethernet.svg): what tools/desktop.py installs = desktop/share + the host's, as symlinks
    if [[ -z ${SKY_DESKTOP_SHARE:-} ]]; then
        mkdir -p "$run_dir/share"
        cp -as "$repo/desktop/share/sky-desktop/." "$run_dir/share/" 2>/dev/null || :
        cp -as "$repo/desktop-hosts/spectre/share/sky-desktop/." "$run_dir/share/" 2>/dev/null || :
        export SKY_DESKTOP_SHARE=$run_dir/share
    fi
    export KWIN_WAYLAND_NO_PERMISSION_CHECKS=1   # bench KWin only (inherited through systemd-run --scope); live KWin never sees it
    trap '"$bench" --stop' EXIT
    echo "RUN_DIR=$run_dir"
    before=$(live_plasmashell)
    echo "LIVE_PLASMASHELL_BEFORE=$before"
    result=0
    "$bench" "$self" "$PANEL_BENCH_SIZE" || result=$?
    unit=$(sed -n 's/^unit://p' "$XDG_RUNTIME_DIR/kwin-bench.pids" 2>/dev/null | tail -1 || :)
    "$bench" --stop
    unit_state=gone
    [[ -z $unit ]] || { systemctl --user is-active --quiet "$unit" 2>/dev/null && unit_state=ACTIVE || :; }
    after=$(live_plasmashell)
    echo "LIVE_PLASMASHELL_AFTER=$after"
    echo "BENCH_UNIT=${unit:-none} STATE=$unit_state"
    echo "KWIN_BENCH_UNITS_ACTIVE_NOW=$(systemctl --user list-units --all --no-legend 'kwin-bench*' 2>/dev/null | grep -c . || :)"
    [[ $before == "$after" ]] || { echo 'LIVE_PLASMASHELL_CHANGED: FAIL'; result=3; }
    [[ $unit_state == gone ]] || { echo 'KWIN_BENCH_UNIT_LEFT: FAIL'; result=3; }
    # /tmp is tmpfs (RAM): the driver owns its run dir — removed after a PASS, kept after a FAIL/SKIP for evidence
    # (REGISTER P74; 198 leftover dirs = 13 GB on 05.11). PANEL_RUST_KEEP_RUN=1 keeps it always.
    if [[ $result == 0 && ${PANEL_RUST_KEEP_RUN:-0} != 1 ]] && grep -q "^RESULT=$scenario PASS" "$run_dir/result.txt" 2>/dev/null; then
        rm -rf --one-file-system "$run_dir" 2>/dev/null || :
        [[ -d $run_dir ]] && echo "RUN_DIR_LEFT=$run_dir (root-owned bwrap stubs)" || echo "RUN_DIR_REMOVED=$run_dir (PANEL_RUST_KEEP_RUN=1 keeps it)"
    fi
    exit "$result"
fi

# ---------------------------------------------------------------- inside the bench (kwin-bench session script)
case ${DBUS_SESSION_BUS_ADDRESS:-} in unix:path=/tmp/*) ;; *) echo 'panel-rust bench: private D-Bus required' >&2; exit 125;; esac
[[ ${KWIN_BENCH_SCRIPT:-} == "$self" && ${XDG_RUNTIME_DIR:-} == /tmp/panel-rust-bench-*/runtime ]] || {
    echo 'panel-rust bench: tools/kwin-bench boundary required' >&2; exit 125;
}
[[ ! -e /run/user/$(id -u)/bus ]] || { echo 'panel-rust bench: live bus is visible' >&2; exit 125; }
# bus_has <name>: is the well-known name on the private bus (no `| grep -q` under pipefail: grep closes early, qdbus6 gets SIGPIPE)
bus_has() { local names; names=$(timeout 3 qdbus6 org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListNames 2>/dev/null) || :; grep -qx "$1" <<<"$names"; }
mark() { printf '%s %s\n' "$(date +%s.%N)" "$1" >>"$PANEL_BENCH_DIR/marks.txt"; echo "MARK $1"; }
echo "BENCH_BUS=$DBUS_SESSION_BUS_ADDRESS"
echo "BENCH_WAYLAND=$WAYLAND_DISPLAY"
echo "OUTPUT_COUNT_REQUESTED=$KWIN_BENCH_OUTPUT_COUNT SIZE=$PANEL_BENCH_SIZE SCALE=${PANEL_BENCH_SCALE:-1}"
scenario_status=0
panel_pid=''; shell_pid=''

# P39: the window-memory helper and the sky-windows KWin script run on the PRIVATE bus, from the repo copy under test
python3 "$repo/desktop-hosts/spectre/share/kwin/scripts/sky-windows/contents/code/memory-helper.py" >"$PANEL_BENCH_DIR/memory-helper.log" 2>&1 &
helper_pid=$!
echo "BENCH_MEMORY_HELPER_PID=$helper_pid"
ready=0
for ((i=0; i<50; ++i)); do
    bus_has org.sky.WindowMemory && { ready=1; break; }
    kill -0 "$helper_pid" 2>/dev/null || break
    sleep .2
done
echo "MEMORY_HELPER_ON_PRIVATE_BUS=$([[ $ready == 1 ]] && echo yes || echo NO)"
[[ $ready == 1 ]] || { echo 'FAIL: org.sky.WindowMemory did not appear on the private bus'; echo "helper_alive=$(kill -0 "$helper_pid" 2>/dev/null && echo yes || echo no) bus_names=$(qdbus6 2>&1 | tr '\n' ' ')"; tail -20 "$PANEL_BENCH_DIR/memory-helper.log"; exit 1; }
if [[ ${PANEL_BENCH_SCALE:-} == 1.4 ]]; then
    output_name=$(kscreen-doctor -j | python3 -c 'import json,sys; print(next(o["name"] for o in json.load(sys.stdin)["outputs"] if o.get("enabled")))')
    kscreen-doctor "output.$output_name.scale.1.4" >/dev/null 2>&1 || echo 'SCALE_SET_FAILED'
    echo "BENCH_OUTPUT_SCALE=$(kscreen-doctor -j | python3 -c 'import json,sys; print(next(o["scale"] for o in json.load(sys.stdin)["outputs"] if o.get("enabled")))')"
fi
script_id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$repo/desktop-hosts/spectre/share/kwin/scripts/sky-windows/contents/code/main.js" sky-windows 2>&1 || :)
qdbus6 org.kde.KWin "/Scripting/Script$script_id" org.kde.kwin.Script.run >/dev/null 2>&1 || qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.start >/dev/null 2>&1 || :
echo "SKY_WINDOWS_SCRIPT_ID=$script_id LOADED=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.isScriptLoaded sky-windows 2>&1)"

# optional private plasmashell (desktop containments only: wallpaper, kickoff host); panels are removed, the Rust panel replaces them
if [[ ${PANEL_BENCH_NEEDS_PLASMASHELL:-0} == 1 ]]; then
    # no Welcome Center window in the private profile (it would show up as an extra window in every dock/window scenario)
    printf '[General]\nLastSeenVersion=99.0.0\n' >"$XDG_CONFIG_HOME/plasma-welcomerc"
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell.log" 2>&1 &
    shell_pid=$!
    echo "BENCH_PLASMASHELL_PID=$shell_pid"
    ready=0
    for ((i=0; i<100; ++i)); do
        kill -0 "$shell_pid" 2>/dev/null || break
        bus_has org.kde.plasmashell && { ready=1; break; }
        sleep .2
    done
    [[ $ready == 1 ]] || { echo 'FAIL: org.kde.plasmashell did not appear on the private bus'; tail -35 "$PANEL_BENCH_DIR/plasmashell.log"; exit 1; }
    evaluate() { timeout 20 qdbus6 org.kde.plasmashell /PlasmaShell org.kde.PlasmaShell.evaluateScript "$1"; }
    export -f evaluate
    sleep 1
    evaluate 'panels().forEach(p => p.remove()); print("private stock panels removed")' >/dev/null
fi

source "$here/scenarios/$scenario.sh"   # defines the scenario's functions early: scenario_pre_panel may need the bus
if declare -F scenario_pre_panel >/dev/null; then scenario_pre_panel || exit 1; fi
if [[ ${PANEL_BENCH_ORIGINAL:-0} == 1 ]]; then
    source "$here/lib/original.sh"; original_apply
    echo 'SKY_PANEL=not started: original-panel scenario (plasmashell + Sky plasmoids)'
# the Rust panel (WAYLAND_DEBUG=1 trace is the layer-request oracle comparison input)
elif [[ -x $PANEL_BENCH_DIR/bin/sky-panel ]]; then
    # shellcheck disable=SC2086
    WAYLAND_DEBUG=1 sky-panel ${PANEL_RUST_ARGS:-} >"$PANEL_BENCH_DIR/panel.wl.log" 2>&1 &
    panel_pid=$!
    echo "BENCH_SKY_PANEL_PID=$panel_pid"
    sleep "${PANEL_RUST_SETTLE:-3}"
    kill -0 "$panel_pid" 2>/dev/null || { echo 'FAIL: sky-panel exited at start'; tail -20 "$PANEL_BENCH_DIR/panel.wl.log"; exit 1; }
else
    echo 'SKY_PANEL=missing: no built binary (rust/target/debug/sky-panel); panel assertions are SKIPped, infrastructure still runs'
fi
panel_alive() { [[ -n $panel_pid ]] && kill -0 "$panel_pid" 2>/dev/null; }
export panel_pid shell_pid
sleep 1
source "$here/scenarios/common.sh"
source "$here/scenarios/$scenario.sh"
run_scenario || scenario_status=$?

shot="$PANEL_BENCH_DIR/$scenario.png"
if timeout 18 spectacle -b -n -f -o "$shot" >"$PANEL_BENCH_DIR/screenshot.log" 2>&1 && [[ -s $shot ]]; then echo "SCREENSHOT=$shot"
else echo "SCREENSHOT_FAILED=$PANEL_BENCH_DIR/screenshot.log"; fi
if [[ -n $panel_pid ]]; then
    if kill -0 "$panel_pid" 2>/dev/null; then echo 'SKY_PANEL_ALIVE=yes'; else echo 'SKY_PANEL_ALIVE=no'; scenario_status=1; fi
fi
[[ ! -s $PANEL_BENCH_DIR/shell.pid ]] || shell_pid=$(cat "$PANEL_BENCH_DIR/shell.pid")   # migrate/rollback scenarios restart the bench plasmashell (5.7)
[[ -z $shell_pid ]] || { kill -0 "$shell_pid" 2>/dev/null && echo 'PLASMASHELL_ALIVE=yes' || { echo 'PLASMASHELL_ALIVE=no'; scenario_status=1; }; }
echo "LOG_PANEL=$PANEL_BENCH_DIR/panel.wl.log LOG_PLASMASHELL=$PANEL_BENCH_DIR/plasmashell.log"
if [[ $scenario_status == 0 ]]; then verdict=PASS
elif [[ $scenario_status == 77 ]]; then verdict=SKIP; scenario_status=0
else verdict=FAIL; fi
echo "RESULT=$scenario $verdict" | tee "$PANEL_BENCH_DIR/result.txt"
exit "$scenario_status"
