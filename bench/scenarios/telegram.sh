# parity: TGM-001
# parity: TGM-002
# parity: G2-045
# parity: ITM-006
# telegram (plan step 2.2g-presence, mechanism M3): "is Telegram running" = the original's `pgrep -x Telegram` (sky-telegram-watch:25-27), a
# PROCESS test, replaced by two EVENT sources: the Telegram process by its bus name org.telegram.desktop (lib/fake-telegram.py owns it on the
# private bus) and a window row of the panel's window model with a "telegram" app id (a copy of qml6 named telegram: app id
# org.qt-project.telegram; the matcher is /telegram/i on the app id, like the original's). Every state the panel feeds the item is one `event=telegram count= running= windows= process= art=` line. Steps:
#   start (nothing) -> off logo;  window opens -> plain logo;  window closes -> off logo;
#   process (no window) -> plain logo (Telegram in the tray);  Update count 3 -> badge 3;  count 0 -> plain;  process exits -> off;
#   an Update from a client that does not own the name, no window -> badge (count > 0 proves a client);  its exit -> off AT ONCE.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_pre_panel() { export SKY_DUMP_WINDOWS="$PANEL_BENCH_DIR/windows-dump.json"; rm -f "$SKY_DUMP_WINDOWS"; }
# start_tg_window: a window whose app id contains "telegram" (Qt builds it from the executable name: a copy of qml6 named telegram sends org.qt-project.telegram; the
# live id org.telegram.desktop matches the same /telegram/i rule); tg_win_pid
start_tg_window() {
    local bin="$PANEL_BENCH_DIR/telegram"
    [[ -x $bin ]] || cp "$(readlink -f "$(command -v qml6)")" "$bin"
    cat >"$PANEL_BENCH_DIR/win-telegram.qml" <<QML
import QtQuick
import QtQuick.Window
Window { visible: true; title: "Telegram (bench)"; width: 500; height: 300; color: "#303030"
    Timer { interval: 170000; running: true; onTriggered: Qt.quit() } }
QML
    QT_QPA_PLATFORM=wayland "$bin" "$PANEL_BENCH_DIR/win-telegram.qml" >"$PANEL_BENCH_DIR/win-telegram.log" 2>&1 &
    tg_win_pid=$!
}
# start_fake_tg <nth start> [--no-name]: the stand-in client; tg_pid; commands go through the fifo
start_fake_tg() {
    local nth=$1; shift
    python3 "$here/lib/fake-telegram.py" "$PANEL_BENCH_DIR/tg.fifo" "$@" >>"$PANEL_BENCH_DIR/fake-telegram.log" 2>&1 &
    tg_pid=$!
    local i
    for ((i=0; i<50; ++i)); do [[ $(grep -ac '^up ' "$PANEL_BENCH_DIR/fake-telegram.log" 2>/dev/null) -ge $nth ]] && return 0; sleep .2; done
    return 1
}
tgcmd() { echo "$*" >"$PANEL_BENCH_DIR/tg.fifo"; }
# tg_windows <n> <label>: the window model (SKY_DUMP_WINDOWS) holds n windows whose app id contains "telegram"
tg_windows() {
    local got
    got=$(python3 -c 'import json,sys; print(sum("telegram" in (w.get("app_id") or "").lower() for w in json.load(open(sys.argv[1]))["windows"]))' "$SKY_DUMP_WINDOWS" 2>&1)
    [[ $got == "$1" ]] && echo "OK   $2 ($got telegram windows)" || { echo "FAIL $2: want $1 telegram windows, got $got"; return 1; }
}
TG_EV='event=telegram '
# step <label> <ERE after the prefix> : wait for the line, then require exactly one
tg_expect() { local n=$1 ere=$2 label=$3; wait_ev "$n" "$TG_EV$ere" 1 6 || true; expect_ev "$n" "$TG_EV$ere" 1 "$label"; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 n pause="${PANEL_RUST_INPUT_PAUSE:-0.6}"
    sleep "${PANEL_RUST_COST_SETTLE:-3}"
    mkfifo "$PANEL_BENCH_DIR/tg.fifo"; : >"$PANEL_BENCH_DIR/fake-telegram.log"
    # guard (P83): the presence feed is step 2.2g-presence; without its registration no `event=telegram` line exists and this fails by design
    expect_ev 0 "${TG_EV}count=0 running=no windows=(yes|no) process=no art=Off" 1 'start: no Telegram process, no window -> off logo (FAILS BY DESIGN while step 2.2g-presence is not registered)' || rc=1
    # --- a window ----------------------------------------------------------------------------------------------------------------------
    n=$(log_n); mark 'telegram window opens'
    start_tg_window
    tg_expect "$n" 'count=0 running=yes windows=yes process=no art=Normal' 'a window whose app id contains telegram -> plain logo' || { rc=1; echo "APP_IDS: $(python3 -c 'import json,sys; print([w.get("app_id") for w in json.load(open(sys.argv[1]))["windows"]])' "$SKY_DUMP_WINDOWS" 2>&1)"; }
    n=$(log_n); mark 'telegram window closes'
    kill "$tg_win_pid" 2>/dev/null; wait "$tg_win_pid" 2>/dev/null
    tg_expect "$n" 'count=0 running=no windows=no process=no art=Off' 'the window closed -> off logo' || rc=1
    # --- the process, no window (Telegram in the tray) -----------------------------------------------------------------------------------
    n=$(log_n); mark 'telegram process'
    start_fake_tg 1 || { echo 'FAIL: the stand-in did not start'; rc=1; }
    tg_expect "$n" 'count=0 running=yes windows=no process=yes art=Normal' 'the process owns org.telegram.desktop, no window -> plain logo (the original: pgrep finds it)' || rc=1
    n=$(log_n); tgcmd update 1 3
    tg_expect "$n" 'count=3 running=yes windows=no process=yes art=.?Badge' 'Update count 3 -> badge' || rc=1
    n=$(log_n); tgcmd update 1 0
    tg_expect "$n" 'count=0 running=yes windows=no process=yes art=Normal' 'count 0 -> plain logo' || rc=1
    n=$(log_n); mark 'telegram process exits'
    kill -9 "$tg_pid"; wait "$tg_pid" 2>/dev/null
    tg_expect "$n" 'count=0 running=no windows=no process=no art=Off' 'the process exited -> off logo at once (the original: up to 5 s)' || rc=1
    # --- a client that does not own the name, no window: the badge proves a client (running() or count > 0) -------------------------------
    n=$(log_n); mark 'unity client without the name'
    start_fake_tg 2 --no-name || { echo 'FAIL: the stand-in did not start'; rc=1; }
    tgcmd update 1 3
    tg_expect "$n" 'count=3 running=no windows=no process=no art=.?Badge' 'count 3, no process name, no window -> badge' || rc=1
    n=$(log_n)
    kill -9 "$tg_pid"; wait "$tg_pid" 2>/dev/null
    tg_expect "$n" 'count=0 running=no windows=no process=no art=Off' 'its exit clears the badge at once' || rc=1
    # --- window and process together, then the window closes: the process keeps it running ---------------------------------------------
    start_fake_tg 3 || { echo 'FAIL: the stand-in did not start'; rc=1; }
    sleep "$pause"; n=$(log_n)
    start_tg_window; sleep 2
    tg_windows 1 'the window is in the model while the process runs' || rc=1
    expect_ev "$n" "${TG_EV}.*running=no" 0 'window + process: never off' || rc=1
    n=$(log_n)
    kill "$tg_win_pid" 2>/dev/null; wait "$tg_win_pid" 2>/dev/null; sleep 1.5
    tg_windows 0 'the window is gone from the model, the process stays' || rc=1
    expect_ev "$n" "${TG_EV}.*running=no" 0 'the window closed to the tray, the process stays: still running, no off logo' || rc=1
    tgcmd quit; sleep "$pause"; kill "$tg_pid" 2>/dev/null; wait "$tg_pid" 2>/dev/null
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
