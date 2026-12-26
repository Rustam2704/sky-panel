#!/usr/bin/env bash
# Bench driver for the Rust panel (plan step 0.8): runs the built `sky-panel` inside tools/kwin-bench ONLY.
#   bench/run.sh <scenario> [--outputs 1|2]
# Scenarios: smoke layer surface outputs idle input fullscreen kickoff tooltip rclick cost touch pen probe-* (see README.md)
# Safety (live-desktop control): the driver refuses to run without tools/kwin-bench, never starts kwin_wayland/plasmashell
# itself outside that boundary, never uses the live bus, never pkills by name, and compares the live plasmashell pid list
# before and after (a bench plasmashell lives in a kwin-bench-*.scope cgroup and is not counted).
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
# repo = the setup tree (kwin-bench, the desktop files, the other daemons); proj = this project (the panel, its fixtures, its unit)
proj=$(cd "$here/.." && pwd -P)
# setup lies next to the project's main checkout: a worktree (wt/<name>) finds that checkout through git's common dir; a tree that
# is no git checkout (the guard tests' copy) is its own main checkout
if common=$(git -C "$proj" rev-parse --path-format=absolute --git-common-dir 2>/dev/null); then main=$(dirname "$common"); else main=$proj; fi
repo=$(cd "$main/../setup" && pwd -P)
self="$here/run.sh"
SCENARIOS='popup-client osk-wifi-key autostart-menu dock-list-long settings-raise settings-trial power-lock smoke layer surface outputs clamshell crash screen-off state-loss scene launchers clicks bar-art shortcuts windows telegram dock dock-list-close dock-force-close dock-bar dock-dnd ping-menu weather-menu calendar-menu time-menu strip sni identity popup idle memgrow input fullscreen kickoff tooltip tooltip-live tooltip-follow rclick cost touch touch-hold pen probe-desk-host probe-svc-panel probe-notify-look kickoff-host unit wifi-menu wifi-bar-look menu-keyboard dock-moves probe-shot probe-shot-dbus osd-badge probe-osd-old devnotifier-host'
scenario=${PANEL_BENCH_SCENARIO:-${1:-}}

live_plasmashell() {  # pids of plasmashell processes that are NOT inside a kwin-bench scope
    local p out=''
    for p in $(pgrep -x plasmashell -u "$(id -u)" 2>/dev/null || :); do
        grep -q 'kwin-bench' "/proc/$p/cgroup" 2>/dev/null || out+="$p "
    done
    echo "${out% }"
}

if [[ ${PANEL_BENCH_INSIDE:-} != 1 ]]; then
    usage() { echo "usage: bench/run.sh {${SCENARIOS// /|}} [--outputs 1|2]" >&2; exit 2; }
    [[ -n $scenario && " $SCENARIOS " == *" $scenario "* ]] || usage
    bench="$repo/tools/kwin-bench"
    [[ -x $bench ]] || { echo "panel-rust bench: $bench is required (bench boundary); refusing to run" >&2; exit 2; }
    output_count=''
    if [[ ${2:-} == --outputs && ${3:-} =~ ^[12]$ && $# == 3 ]]; then output_count=$3
    elif [[ $# -gt 1 && ${PANEL_BENCH_SCENARIO:-} == '' ]]; then usage; fi
    # scenario defaults (SCENARIO_OUTPUTS / SCENARIO_SIZE / SCENARIO_SCALE / SCENARIO_NEEDS_PLASMASHELL); sourcing only defines
    SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE='' SCENARIO_NEEDS_PLASMASHELL=0 SCENARIO_OWNER_CONFIG=0 SCENARIO_FAKE_INTERNAL_OUTPUT=''
    source "$here/scenarios/$scenario.sh"
    output_count=${output_count:-$SCENARIO_OUTPUTS}
    # the window-memory daemon (rust/sky-window-memory) runs on the private bus in every scenario (P39): a built binary is required
    memory_bin=${WINDOW_MEMORY_BIN:-$repo/rust/target/debug/sky-window-memory}
    [[ -x $memory_bin ]] || { echo "panel-rust bench: no built sky-window-memory at $memory_bin (cargo build -p sky-window-memory, or set WINDOW_MEMORY_BIN)" >&2; exit 2; }
    run_dir=$(mktemp -d /tmp/panel-rust-bench-XXXXXX) || exit 2
    # /tmp is tmpfs (RAM): the driver owns its run dir and ends it on EVERY exit of the driver (a refusal, a failed build of the
    # fakes, an interruption included). After a PASS it is removed; otherwise it is kept for its logs, but without bin/: the copies
    # of the panel and the helper (~290 MB) and what the scenarios copy there are not evidence (REGISTER P74: 198 leftover dirs =
    # 13 GB on 05.11; P220 (в): 298 MB per kept dir). PANEL_RUST_KEEP_RUN=1 keeps all of it.
    run_passed=0
    end_run_dir() {
        if [[ ${PANEL_RUST_KEEP_RUN:-0} == 1 ]]; then echo "RUN_DIR_KEPT=$run_dir (PANEL_RUST_KEEP_RUN=1: bin/ kept)"; return 0; fi
        if [[ $run_passed == 1 ]]; then
            rm -rf --one-file-system "$run_dir" 2>/dev/null || :
            [[ -d $run_dir ]] && echo "RUN_DIR_LEFT=$run_dir (root-owned bwrap stubs)" || echo "RUN_DIR_REMOVED=$run_dir (PANEL_RUST_KEEP_RUN=1 keeps it)"
        else
            rm -rf --one-file-system "$run_dir/bin" 2>/dev/null || :
            [[ -d $run_dir/bin ]] && echo "RUN_DIR_KEPT=$run_dir (bin/ NOT removed)" || echo "RUN_DIR_KEPT=$run_dir (for its logs; bin/ removed)"
        fi
    }
    trap end_run_dir EXIT
    export PANEL_BENCH_DIR=$run_dir PANEL_BENCH_SCENARIO=$scenario KWIN_BENCH_OUTPUT_COUNT=$output_count
    export PANEL_BENCH_SIZE=${PANEL_BENCH_SIZE:-$SCENARIO_SIZE} PANEL_BENCH_SCALE=${PANEL_BENCH_SCALE-$SCENARIO_SCALE}
    export PANEL_BENCH_NEEDS_PLASMASHELL=${PANEL_BENCH_NEEDS_PLASMASHELL:-$SCENARIO_NEEDS_PLASMASHELL}
    # test seam of the panel's role rule (bench connectors are Virtual-N, never eDP-*), see src/start.rs
    export SKY_FAKE_INTERNAL_OUTPUT=${SKY_FAKE_INTERNAL_OUTPUT:-$SCENARIO_FAKE_INTERNAL_OUTPUT}
    export PANEL_BENCH_OWNER_CONFIG=${PANEL_BENCH_OWNER_CONFIG:-$SCENARIO_OWNER_CONFIG}
    # every XDG base of the owner is replaced: a program left on the owner's XDG_STATE_HOME writes window sizes and layouts into
    # ~/.local/state (setup-84 AUD-C: a rig Dolphin rewrote the owner's dolphinstaterc)
    export BENCH_OWNER_HOME=$HOME
    export XDG_RUNTIME_DIR=$run_dir/runtime XDG_CONFIG_HOME=$run_dir/config XDG_DATA_HOME=$run_dir/data XDG_CACHE_HOME=$run_dir/cache
    export XDG_STATE_HOME=$run_dir/state
    export HOME=$run_dir/home
    # Qt sends its messages to the USER'S journal when stderr is a file; the run's own logs are where they belong
    export QT_FORCE_STDERR_LOGGING=1
    mkdir -m 700 -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$XDG_STATE_HOME" "$HOME" "$run_dir/bin"
    # the cursor over the panel is a picture of the owner's (private/, not in the repository): the bench has one of the built-in pictures there
    install -D -m 644 "$here/../art/bar/audio/relics/preview.png" "$XDG_DATA_HOME/sky-panel/cursor-diablo.png"
    # the fire sheets the panel reads from ~/.local/share/sky-desktop/fire (sky-genmond cuts them on the owner's machine): a copy, so
    # the private HOME has them and nothing in the bench can write into the owner's
    if [[ -d $BENCH_OWNER_HOME/.local/share/sky-desktop/fire ]]; then
        mkdir -p "$HOME/.local/share/sky-desktop" && cp -r "$BENCH_OWNER_HOME/.local/share/sky-desktop/fire" "$HOME/.local/share/sky-desktop/"
    fi
    # the user fonts the panel loads from ~/.local/share/fonts (Consolas, Diablo: setup installs them on the owner's machine): a copy,
    # for the same reason; without them the items drawn in those fonts are left out of the scene (scenario scene)
    if [[ -d $BENCH_OWNER_HOME/.local/share/fonts ]]; then
        mkdir -p "$HOME/.local/share" && cp -r "$BENCH_OWNER_HOME/.local/share/fonts" "$HOME/.local/share/"
    fi
    # the dock's Telegram click runs the panel's own toggle (src/dbus/telegram_toggle.rs) unless SKY_TELEGRAM_TOGGLE names a program:
    # in EVERY scenario that is a stand-in that only logs the call (the bench never reaches a real KWin script or the owner's Telegram)
    printf '#!/bin/sh\necho "sky-telegram-toggle $*" >>"%s/spawn.log"\n' "$run_dir" >"$run_dir/bin/fake-telegram-toggle"
    chmod +x "$run_dir/bin/fake-telegram-toggle"
    export SKY_TELEGRAM_TOGGLE=$run_dir/bin/fake-telegram-toggle
    # the bench reaches the machine's system bus and sudo (REGISTER P242 (3)): the clock menu and its settings window run `timedatectl`
    # and `sudo -n ...`, the power menu `timeout ... sudo -n /usr/bin/tlp`, the Bluetooth menu `sudo -n ...`, all BY NAME (a PATH lookup;
    # no absolute path in src/data/time_menu.rs, power_menu/live.rs, bluetooth_menu/live.rs). In EVERY scenario both names are
    # stand-ins first on PATH (lib/fake-sudo.sh, lib/fake-timedatectl.sh): they write their argv to system-argv.log and change nothing
    for f in sudo timedatectl; do
        sed "s|@ARGV_LOG@|$run_dir/system-argv.log|" "$here/lib/fake-$f.sh" >"$run_dir/bin/$f"
        chmod +x "$run_dir/bin/$f"
    done
    cp "$memory_bin" "$run_dir/bin/sky-window-memory"
    panel_bin=${PANEL_RUST_BIN:-$proj/target/debug/sky-panel}
    if [[ -x $panel_bin ]]; then cp "$panel_bin" "$run_dir/bin/sky-panel"
    elif [[ ${PANEL_RUST_REQUIRE_BIN:-} == 1 ]]; then echo "panel-rust bench: no built sky-panel at $panel_bin (PANEL_RUST_REQUIRE_BIN=1)" >&2; exit 2
    fi
    if declare -F scenario_prepare >/dev/null; then scenario_prepare; fi   # a scenario's fakes (env of the panel), made before the bench starts
    "$here/lib/build.sh" "$run_dir/bin" >"$run_dir/build-fake-input.log" 2>&1 || { cat "$run_dir/build-fake-input.log" >&2; exit 2; }
    # KWin alone sees this transient plugin path. The session script drops it before starting other clients.
    if [[ $scenario == pen && -f $run_dir/bin/kwin/plugins/skybenchpen.so ]]; then
        export QT_PLUGIN_PATH="$run_dir/bin"
    fi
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
    trap '"$bench" --stop; end_run_dir' EXIT
    echo "RUN_DIR=$run_dir"
    before=$(live_plasmashell)
    echo "LIVE_PLASMASHELL_BEFORE=$before"
    result=0
    # KWin logs to stderr; the copy is where the answers of the KWin scripts are read from (lib/outputs.sh, kwin_print)
    : >"$run_dir/kwin.log"
    "$bench" "$self" "$PANEL_BENCH_SIZE" 2> >(exec tee -a "$run_dir/kwin.log" >&2) || result=$?
    unit=$(sed -n 's/^unit://p' "$XDG_RUNTIME_DIR/kwin-bench.pids" 2>/dev/null | tail -1 || :)
    "$bench" --stop
    unit_state=gone
    # the user's systemd is asked on the owner's own runtime directory: on the run's private one there is no bus, every
    # question fails and the checks below would say "gone" and "0" whatever is left
    user_bus=/run/user/$(id -u)
    [[ -z $unit ]] || { XDG_RUNTIME_DIR=$user_bus systemctl --user is-active --quiet "$unit" 2>/dev/null && unit_state=ACTIVE || :; }
    after=$(live_plasmashell)
    echo "LIVE_PLASMASHELL_AFTER=$after"
    echo "BENCH_UNIT=${unit:-none} STATE=$unit_state"
    echo "KWIN_BENCH_UNITS_ACTIVE_NOW=$(XDG_RUNTIME_DIR=$user_bus systemctl --user list-units --all --no-legend 'kwin-bench*' 2>/dev/null | grep -c . || :)"
    [[ $before == "$after" ]] || { echo 'LIVE_PLASMASHELL_CHANGED: FAIL'; result=3; }
    [[ $unit_state == gone ]] || { echo 'KWIN_BENCH_UNIT_LEFT: FAIL'; result=3; }
    # the run dir is ended by end_run_dir on exit (above): removed only after a PASS
    if [[ $result == 0 ]] && grep -q "^RESULT=$scenario PASS" "$run_dir/result.txt" 2>/dev/null; then run_passed=1; fi
    exit "$result"
fi

# ---------------------------------------------------------------- inside the bench (kwin-bench session script)
case ${DBUS_SESSION_BUS_ADDRESS:-} in unix:path=/tmp/*) ;; *) echo 'panel-rust bench: private D-Bus required' >&2; exit 125;; esac
[[ ${KWIN_BENCH_SCRIPT:-} == "$self" && ${XDG_RUNTIME_DIR:-} == /tmp/panel-rust-bench-*/runtime ]] || {
    echo 'panel-rust bench: tools/kwin-bench boundary required' >&2; exit 125;
}
[[ ! -e /run/user/$(id -u)/bus ]] || { echo 'panel-rust bench: live bus is visible' >&2; exit 125; }
unset QT_PLUGIN_PATH
# bus_has <name>: is the well-known name on the private bus (no `| grep -q` under pipefail: grep closes early, qdbus6 gets SIGPIPE)
bus_has() { local names; names=$(timeout 3 qdbus6 org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListNames 2>/dev/null) || :; grep -qx "$1" <<<"$names"; }
mark() { printf '%s %s\n' "$(date +%s.%N)" "$1" >>"$PANEL_BENCH_DIR/marks.txt"; echo "MARK $1"; }
echo "BENCH_BUS=$DBUS_SESSION_BUS_ADDRESS"
echo "BENCH_WAYLAND=$WAYLAND_DISPLAY"
echo "OUTPUT_COUNT_REQUESTED=$KWIN_BENCH_OUTPUT_COUNT SIZE=$PANEL_BENCH_SIZE SCALE=${PANEL_BENCH_SCALE:-1}"
scenario_status=0
panel_pid=''; shell_pid=''

# P39: the window-memory daemon (the copy of WINDOW_MEMORY_BIN) and the sky-windows KWin script of the tree run on the PRIVATE bus
"$PANEL_BENCH_DIR/bin/sky-window-memory" >"$PANEL_BENCH_DIR/memory-helper.log" 2>&1 &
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
# the Rust panel (WAYLAND_DEBUG=1 trace is the layer-request oracle comparison input)
PANEL_LOG="$PANEL_BENCH_DIR/panel.log"; PANEL_WIRE="$PANEL_BENCH_DIR/panel.wl.log"
export PANEL_LOG PANEL_WIRE
if [[ -x $PANEL_BENCH_DIR/bin/sky-panel ]]; then
    # shellcheck disable=SC2086
    WAYLAND_DEBUG=1 SKY_PANEL_DEBUG=1 SKY_PANEL_LOG_FILE="$PANEL_LOG" sky-panel ${PANEL_RUST_ARGS:-} >"$PANEL_WIRE" 2>&1 &
    panel_pid=$!
    echo "BENCH_SKY_PANEL_PID=$panel_pid"
    sleep "${PANEL_RUST_SETTLE:-3}"
    kill -0 "$panel_pid" 2>/dev/null || { echo 'FAIL: sky-panel exited at start'; tail -20 "$PANEL_LOG" "$PANEL_WIRE"; exit 1; }
else
    echo 'SKY_PANEL=missing: no built binary (target/debug/sky-panel); panel assertions are SKIPped, infrastructure still runs'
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
[[ ! -s $PANEL_BENCH_DIR/shell.pid ]] || shell_pid=$(cat "$PANEL_BENCH_DIR/shell.pid")
[[ -z $shell_pid ]] || { kill -0 "$shell_pid" 2>/dev/null && echo 'PLASMASHELL_ALIVE=yes' || { echo 'PLASMASHELL_ALIVE=no'; scenario_status=1; }; }
echo "LOG_PANEL=$PANEL_LOG LOG_PANEL_WIRE=$PANEL_WIRE LOG_PLASMASHELL=$PANEL_BENCH_DIR/plasmashell.log"
if [[ $scenario_status == 0 ]]; then verdict=PASS
elif [[ $scenario_status == 77 ]]; then verdict=SKIP; scenario_status=0
else verdict=FAIL; fi
echo "RESULT=$scenario $verdict" | tee "$PANEL_BENCH_DIR/result.txt"
exit "$scenario_status"
