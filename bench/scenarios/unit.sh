# parity: LIF-004
# unit (plan step 5.5, decision D-15, REGISTER P80): the REAL desktop-hosts/spectre/config/systemd/user/sky-panel.service run by a PRIVATE
# `systemd --user` manager. The manager and every systemctl call live OUTSIDE the bench's bwrap, in lib/unitcheck.py serve (started in
# scenario_prepare): inside the bench's pid namespace `systemctl --user` cannot reach a manager outside it (see the header of unitcheck.py);
# this scenario talks to that server over a unix socket in the run dir. No scope in, no call to, the owner's live manager.
# Only ExecStart= and Environment=/log of the unit are replaced by a drop-in (the bench binary, wrapped in bwrap with the live /run/user
# hidden, the bench's Wayland socket by ABSOLUTE path, bench bus and XDG dirs, one log file per process); Restart=, RestartSec=, StartLimit*,
# Type=notify, SyslogIdentifier=, OnFailure= are the unit's own (OnFailure's desk-notify@ is a stub in the private config that writes the unit name).
# Checks: (0) `systemd-analyze --user verify`; (1) unit properties as systemd reads them; (2) one kill -9 -> restarted <= 1 s, both docks and
# the 47 px work areas back, exactly one panel process and one layer surface per output on the wire (no double strut), flap numbers measured
# from a KWin monitor script (recorded, not claimed); (3) a crash loop of StartLimitBurst kills, each as soon as the panel runs again: the
# unit's contract (its own comment, owner 11.11) is that automatic restarts never reach the start limit - the growing pause (RestartSteps)
# slows the loop, the unit is never `failed` (start-limit-hit) and comes back by itself with both docks, OnFailure ran.
# StartLimitIntervalSec / StartLimitBurst are read from the unit file under test, never repeated here (REGISTER P188).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
UNIT_REL=desktop-hosts/spectre/config/systemd/user/sky-panel.service
scenario_prepare() {   # outside the bench: the private manager and its control server (nothing of the live manager is used)
    local sd=$PANEL_BENCH_DIR/sd real
    mkdir -p -m 700 "$sd/rt" "$sd/cfg/systemd/user" "$sd/plog"
    real=$(dirname "$(readlink -f "$repo/tools")")
    cp "$real/$UNIT_REL" "$sd/cfg/systemd/user/sky-panel.service"
    # an empty target as the manager's default: the stock default.target would start pipewire, dbus-broker, gpg-agent ... of the session
    printf '[Unit]\nDescription=panel-rust bench: nothing but the unit under test\n' >"$sd/cfg/systemd/user/bench.target"
    # the unit's OnFailure=desk-notify@%%n.service: a stub that records the failed unit's name instead of notify-send
    printf '[Unit]\nDescription=bench stub of desk-notify@%%i\n[Service]\nType=oneshot\nExecStart=/bin/sh -c "echo %%i >>%s/notify.log"\n' "$sd" >"$sd/cfg/systemd/user/desk-notify@.service"
    env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
        python3 "$here/lib/unitcheck.py" serve "$sd/rt" "$sd/cfg" "$sd/ctl.sock" >"$sd/server.log" 2>&1 &
    echo "$!" >"$sd/server.pid"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 sd=$PANEL_BENCH_DIR/sd i unit=sky-panel.service uc="python3 $here/lib/unitcheck.py" before after json home uid sock base kill_ms mid
    uid=$(id -u); home=$(readlink -f "$HOME")
    sdctl() { $uc ctl "$sd/ctl.sock" "$@"; }
    for ((i=0; i<100; ++i)); do [[ -S $sd/ctl.sock ]] && break; sleep .2; done
    [[ -S $sd/ctl.sock ]] || { echo 'FAIL: the control server of the private manager is not up'; tail -5 "$sd/server.log" "$sd/manager.log" 2>&1; return 1; }
    echo "MANAGER: $(sdctl is-system-running 2>&1) (private runtime $sd/rt, controlled from outside the bench pid namespace)"
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    # (0) the unit file as the repo has it, with only the missing binary stubbed (the installed ~/.local/bin/sky-panel does not exist before 5.6)
    local vdir=$PANEL_BENCH_DIR/verify; mkdir -p "$vdir"
    sed 's|^ExecStart=.*|ExecStart=/usr/bin/true|' "$sd/cfg/systemd/user/sky-panel.service" >"$vdir/sky-panel.service"
    cp "$sd/cfg/systemd/user/desk-notify@.service" "$vdir/"
    local vout; vout=$(env -u DBUS_SESSION_BUS_ADDRESS XDG_CONFIG_HOME="$sd/cfg" systemd-analyze --user verify "$vdir/sky-panel.service" 2>&1); local vrc=$?
    echo "VERIFY rc=$vrc ${vout:+output: $vout}"
    [[ $vrc == 0 && -z $vout ]] && echo 'OK   systemd-analyze --user verify: clean' || { echo 'FAIL systemd-analyze --user verify'; rc=1; }
    # the plain panel of the driver gives way to the unit's
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null; sleep 1
    # monitor: dock windows appearing/disappearing, with the work area at that moment (journal lines RUSTFLAP <ms> <tag> <class> <output> <areas>)
    cat >"$PANEL_BENCH_DIR/flap-monitor.js" <<'JS'
function areas() {
    var p = [];
    for (var i = 0; i < workspace.screens.length; i++) { var s = workspace.screens[i]; p.push(s.name + "=" + workspace.clientArea(KWin.MaximizeArea, s, workspace.currentDesktop).y) }
    return p.sort().join(",");
}
function log(tag, w) { var o = "-"; try { o = w.output.name } catch (e) {} print("RUSTFLAP " + Date.now() + " " + tag + " " + (String(w.resourceClass) || "-") + " " + o + " " + areas()); }
// KWin updates the work area AFTER it emits windowRemoved: a D-Bus round trip to KWin itself answers in a later event-loop turn, when the area is final
function settle(tag) { callDBus("org.kde.KWin", "/KWin", "org.kde.KWin", "activeOutputName", function () { print("RUSTFLAP " + Date.now() + " " + tag + " - - " + areas()) }) }
workspace.windowAdded.connect(function (w) { if (w.dock) { log("add", w); w.frameGeometryChanged.connect(function () { log("geom", w) }); settle("add-settled") } });
workspace.windowRemoved.connect(function (w) { if (w.dock) { log("remove", w); settle("remove-settled") } });
JS
    mid=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$PANEL_BENCH_DIR/flap-monitor.js" rust-flap-monitor)
    qdbus6 org.kde.KWin "/Scripting/Script$mid" org.kde.kwin.Script.run >/dev/null 2>&1 || :
    # the drop-in: only what must differ for the bench. One log file per process ($$ of the sh that execs bwrap that execs sky-panel).
    sock=$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY
    mkdir -p "$sd/cfg/systemd/user/sky-panel.service.d"
    {
        echo '[Service]'
        echo 'NotifyAccess=all'   # the unit is Type=notify; the panel is a child of bwrap here, not the main pid
        echo 'ExecStart='
        echo "ExecStart=/bin/sh -c 'exec /usr/bin/bwrap --ro-bind / / --bind /tmp /tmp --ro-bind $home $home --tmpfs /run/user/$uid --dev /dev --dev-bind-try /dev/dri /dev/dri --proc /proc --die-with-parent -- $PANEL_BENCH_DIR/bin/sky-panel 2>$sd/plog/panel.\$\$\$\$.log'"
        for v in XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME DBUS_SESSION_BUS_ADDRESS SKY_THEME SKY_DESKTOP_SHARE SKY_FAKE_INTERNAL_OUTPUT; do
            echo "Environment=\"$v=${!v}\""
        done
        echo "Environment=\"WAYLAND_DISPLAY=$sock\" WAYLAND_DEBUG=1"
        echo "StandardOutput=append:$sd/plog/stdout.log"
    } >"$sd/cfg/systemd/user/sky-panel.service.d/bench.conf"
    [[ -S $sock ]] || { echo "FAIL: the bench Wayland socket $sock does not exist"; return 1; }
    sdctl daemon-reload
    # the start limit as the unit file under test has it (the private copy of the repo's unit); systemd prints the interval as a timespan
    unit_value() { sed -n "s/^$1=//p" "$sd/cfg/systemd/user/sky-panel.service" | tail -1; }
    local limit_sec limit_burst limit_span
    limit_sec=$(unit_value StartLimitIntervalSec); limit_burst=$(unit_value StartLimitBurst)
    limit_span=$(systemd-analyze timespan "$limit_sec" 2>/dev/null | sed -n 's/^ *Human: //p')
    [[ -n $limit_span && $limit_burst =~ ^[0-9]+$ ]] || { echo "FAIL: the unit file has no StartLimitIntervalSec/StartLimitBurst ($limit_sec / $limit_burst)"; return 1; }
    echo "UNIT_FILE_START_LIMIT: StartLimitIntervalSec=$limit_sec ($limit_span) StartLimitBurst=$limit_burst"
    echo "UNIT_PROPS: $(sdctl show "$unit" -p Type -p Restart -p RestartUSec -p StartLimitIntervalUSec -p StartLimitBurst -p SyslogIdentifier -p OnFailure -p WantedBy -p After -p PartOf | tr '\n' ' ')"
    local props; props=$(sdctl show "$unit" -p Type -p Restart -p RestartUSec -p StartLimitIntervalUSec -p StartLimitBurst -p SyslogIdentifier)
    for want in Type=notify Restart=always RestartUSec=200ms "StartLimitIntervalUSec=$limit_span" "StartLimitBurst=$limit_burst" SyslogIdentifier=sky-panel; do
        grep -qx "$want" <<<"$props" && echo "OK   unit property $want" || { echo "FAIL unit property $want"; rc=1; }
    done
    sdctl show "$unit" -p OnFailure | grep -q 'desk-notify@sky-panel.service' && echo 'OK   OnFailure=desk-notify@sky-panel.service' || { echo 'FAIL OnFailure'; rc=1; }
    # ---- start ----
    sdctl start "$unit" || { echo 'FAIL: start'; sdctl status "$unit" --no-pager | tail -15; return 1; }
    sleep 4
    before=$(work_areas u-wa0)
    echo "STARTED: MainPID=$(sdctl show "$unit" -p MainPID --value) docks: $(dock_layers u-docks) work areas: $before"
    local docks; docks=$(dock_layers u-docks1)
    [[ $docks == *'@Virtual-0'* && $docks == *'@Virtual-1'* ]] || { echo 'FAIL: both outputs need a dock after the unit start'; rc=1; }
    [[ $before == 'Virtual-0=47+'*' Virtual-1=47+'* ]] || { echo "FAIL: work areas not reserved: $before"; rc=1; }
    # ---- one kill -9 ----
    base=$(journalctl --user --no-pager -o cat --since '-60 seconds' | grep -a 'RUSTFLAP' | tail -1); base=${base##* }
    mark 'unit kill once'
    json=$($uc call "$sd/ctl.sock" kill-once "$unit"); echo "KILL_ONCE: $json"
    sleep 4
    after=$(work_areas u-wa1); echo "AFTER_RESTART: docks: $(dock_layers u-docks2) work areas: $after"
    [[ $after == "$before" ]] && echo 'OK   work areas restored after the restart (47 px, not 94: no double strut)' || { echo "FAIL: work areas $before -> $after"; rc=1; }
    # wire check of the NEW process: exactly one panel process of the unit, one layer surface per output, one exclusive zone each
    local newpid; newpid=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["new_pid"])' "$json")
    echo "PROCS: unit processes=$(sdctl show "$unit" -p ControlGroup --value | xargs -I{} sh -c 'cat /sys/fs/cgroup{}/cgroup.procs 2>/dev/null | wc -l') (main pid $newpid, log $sd/plog/panel.$newpid.log)"
    if [[ -s $sd/plog/panel.$newpid.log ]]; then
        # the panel's own log lines and libwayland's debug lines share one stderr and can interleave inside a line: unmix before the rows are read
        $uc unmix "$sd/plog/panel.$newpid.log" "$PANEL_BENCH_DIR/restarted.wl.log"
        $WLCHECK check "$PANEL_BENCH_DIR/restarted.wl.log" --outputs 2 >"$PANEL_BENCH_DIR/wlcheck-restart.out" 2>&1 && echo 'OK   wire rows of the restarted panel (R5 rows, 2 outputs) hold' || { echo 'FAIL wire rows of the restarted panel'; tail -8 "$PANEL_BENCH_DIR/wlcheck-restart.out"; rc=1; }
        local zones; zones=$(grep -ac 'set_exclusive_zone(47)' "$sd/plog/panel.$newpid.log")
        local gets; gets=$(grep -ac 'get_layer_surface' "$sd/plog/panel.$newpid.log")
        echo "WIRE: restarted process get_layer_surface=$gets set_exclusive_zone(47)=$zones"
        [[ $gets == 2 && $zones -ge 2 ]] && echo 'OK   one layer surface and one 47 px zone per output' || { echo 'FAIL: layer surface / zone count'; rc=1; }
    else echo "FAIL: no per-process log $sd/plog/panel.$newpid.log"; rc=1; fi
    journalctl --user --no-pager -o cat --since '-40 seconds' 2>/dev/null | grep -a RUSTFLAP >"$PANEL_BENCH_DIR/flap-events.txt" || :
    kill_ms=$(python3 -c 'import json,sys; print(json.loads(sys.argv[1])["kill_ms"])' "$json")
    echo "FLAP: $($uc flap "$PANEL_BENCH_DIR/flap-events.txt" "$kill_ms" "$base")   (baseline areas $base; ms after the kill; recorded, not a claim)"
    python3 - "$json" <<'PY' || rc=1
import json, sys
r = json.loads(sys.argv[1])
ok = r.get("killed_comm") == "sky-panel" and r.get("state") == "active" and r.get("new_pid") not in (None, "0", r["old_pid"]) and r.get("restart_exec_ms") is not None and r["restart_exec_ms"] <= 1000
print(f"{'OK  ' if ok else 'FAIL'} restarted by Restart=always within 1 s: killed {r.get('killed_comm')} {r.get('killed_pid')} (unit main {r['old_pid']}) -> new main {r.get('new_pid')}, exec {r.get('restart_exec_ms', float('nan')):.0f} ms after the kill, seen after {r.get('detect_ms', float('nan')):.0f} ms")
sys.exit(0 if ok else 1)
PY
    # ---- crash loop: StartLimitBurst kills, each as soon as the panel runs again ----
    sdctl stop "$unit"; sdctl reset-failed "$unit" 2>/dev/null; sdctl start "$unit"; sleep 3
    : >"$sd/notify.log"
    mark 'unit crash loop'
    # lib/unitcheck.py burst kills again as soon as the unit's own next start is seen (NRestarts up, active with a new main pid); each wait
    # is bounded by the unit itself (RestartUSecNext + TimeoutStartSec), so the loop goes through the grown pauses: all StartLimitBurst kills
    json=$($uc call "$sd/ctl.sock" burst "$unit" "$limit_burst"); echo "BURST: $json"
    python3 - "$json" "$limit_burst" <<'PY' || rc=1
import json, sys
r = json.loads(sys.argv[1]); f = r["after"]; steps = r["steps"]; want = int(sys.argv[2])
failed = [s["kill"] for s in steps if s["state"] == "failed"]
missed = [s["kill"] for s in steps if not s["restarted"]]
ok = len(steps) == want and not missed and not failed and f.get("ActiveState") != "failed" and f.get("Result") != "start-limit-hit"
print(f"{'OK  ' if ok else 'FAIL'} crash loop of {len(steps)} of {want} kills, each restarted: never failed (Result={f.get('Result')}, ActiveState={f.get('ActiveState')}/{f.get('SubState')}, failed at kills {failed}, not restarted at kills {missed}), restarts={f.get('NRestarts')}")
print("     pace (kill: pause systemd announced -> exec of the new panel after the kill): " + ", ".join(f"{s['kill']}: {s.get('pause_next')} -> {s.get('restart_exec_ms', float('nan')):.0f} ms" for s in steps))
sys.exit(0 if ok else 1)
PY
    # back by itself: no reset-failed, no start by hand (the wait only bounds the grown pause: RestartMaxDelaySec + the start)
    unit_active() { [[ $(sdctl show "$unit" -p ActiveState --value) == active ]]; }
    wait_until 15 unit_active && echo 'OK   the unit came back by itself after the crash loop' || { echo 'FAIL: the unit did not come back by itself'; rc=1; }
    sleep 2
    echo "BACK: $(sdctl show "$unit" -p ActiveState -p SubState -p Result -p NRestarts -p MainPID | tr '\n' ' ') docks: $(dock_layers u-docks3) work areas: $(work_areas u-wa2)"
    docks=$(dock_layers u-docks3b)
    [[ $docks == *'@Virtual-0'* && $docks == *'@Virtual-1'* ]] && echo 'OK   both docks back after the crash loop' || { echo "FAIL: docks after the crash loop: $docks"; rc=1; }
    grep -qx 'sky-panel.service' "$sd/notify.log" && echo 'OK   OnFailure=desk-notify@ ran for sky-panel.service' || { echo "FAIL: OnFailure did not run (notify.log: $(cat "$sd/notify.log"))"; rc=1; }
    # ---- end: the unit and the private manager go; a plain panel is left for the driver's final check ----
    sdctl stop "$unit"; sleep 1
    qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript rust-flap-monitor >/dev/null 2>&1 || :
    $uc call "$sd/ctl.sock" quit >/dev/null 2>&1 || :
    # the server removes its control socket as its last act, after the manager has exited (the manager leaves its socket FILES behind)
    for ((i=0; i<60; ++i)); do [[ -S $sd/ctl.sock ]] || break; sleep .2; done
    local spid; spid=$(cat "$sd/server.pid")
    echo "MANAGER_AFTER_QUIT: control socket $([[ -S $sd/ctl.sock ]] && echo STILL_THERE || echo gone), server pid $spid $(kill -0 "$spid" 2>/dev/null && echo alive || echo gone)"
    ! kill -0 "$spid" 2>/dev/null && [[ ! -S $sd/ctl.sock ]] || { echo 'FAIL: the private manager/server is still up'; rc=1; }
    start_panel "$PANEL_BENCH_DIR/panel-final.wl.log" || return 1
    return "$rc"
}
