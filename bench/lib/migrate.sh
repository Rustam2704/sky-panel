# Shared by scenarios/migrate.sh and scenarios/rollback.sh (plan step 5.7): `sky-panel migrate` / `sky-panel rollback` rehearsed on a COPY of the
# owner's config, in the bench only. Sourced by run.sh; never executed alone.
#   world: the bench KWin, a private plasmashell WITH the owner's panels (SCENARIO_ORIGINAL_PANEL: Sky plasmoids + sky-panel.js with the copied
#          panel.json / launchers.json), the owner's plasma-org.kde.plasma.desktop-appletsrc and plasmashellrc copied into the private profile,
#          the private `systemd --user` manager of lib/unitcheck.py (outside bwrap, as in scenarios/unit.sh) holding the REAL sky-panel.service
#          and stand-ins for every unit of the stop list (panel-flip-stop-list.txt).
#   seams: SKY_PANEL_SYSTEMCTL -> bench-systemctl (the private manager; `plasma-plasmashell.service` start/stop is answered by the bench itself,
#          because the bench plasmashell must live inside the bench's own scope), SKY_PANEL_RELOAD_KWIN -> a stub that counts calls,
#          XDG_STATE_HOME private (the live home is read-only in the bench).
# The live files are only READ (copied); nothing here talks to the live manager, the live bus or the live plasmashell.
STUBS_SERVICES='sky-weather.service netqd.service sysqd.service sky-telegram-watch.service sky-layout-badges.service sky-popupd.service sky-genmond.service'
STUBS_ENABLED='sky-weather.timer netqd.service sysqd.service sky-telegram-watch.service sky-layout-badges.service sky-popupd.service sky-genmond.service'
UNIT_REL=desktop-hosts/spectre/config/systemd/user/sky-panel.service

migrate_prepare() {   # outside the bench: the owner's files (read-only copies), the private manager and its units
    local sd=$PANEL_BENCH_DIR/sd real f u
    for f in plasma-org.kde.plasma.desktop-appletsrc plasmashellrc; do
        [[ -f $HOME/.config/$f ]] && cp "$HOME/.config/$f" "$XDG_CONFIG_HOME/$f"
    done
    mkdir -p -m 700 "$sd/rt" "$sd/cfg/systemd/user" "$sd/plog" "$sd/stubs"
    real=$(dirname "$(readlink -f "$repo/tools")")
    cp "$real/$UNIT_REL" "$sd/cfg/systemd/user/sky-panel.service"
    printf '[Unit]\nDescription=panel-rust bench: nothing but the units under test\n' >"$sd/cfg/systemd/user/bench.target"
    printf '[Unit]\nDescription=bench stub of desk-notify@%%i\n[Service]\nType=oneshot\nExecStart=/bin/sh -c "echo %%i >>%s/notify.log"\n' "$sd" >"$sd/cfg/systemd/user/desk-notify@.service"
    for u in $STUBS_SERVICES; do   # stand-ins of the stop list: they only record each start
        [[ $u == sky-weather.service ]] && continue
        printf '[Unit]\nDescription=bench stub of %s\n[Service]\nExecStart=/bin/sh -c "echo start >>%s/stubs/%s.log; exec sleep 1000000"\n[Install]\nWantedBy=default.target\n' "$u" "$sd" "$u" >"$sd/cfg/systemd/user/$u"
    done
    printf '[Unit]\nDescription=bench stub of sky-weather.service\n[Service]\nType=oneshot\nExecStart=/bin/true\n' >"$sd/cfg/systemd/user/sky-weather.service"
    printf '[Unit]\nDescription=bench stub of sky-weather.timer\n[Timer]\nOnActiveSec=1h\n[Install]\nWantedBy=default.target\n' >"$sd/cfg/systemd/user/sky-weather.timer"
    env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
        python3 "$here/lib/unitcheck.py" serve "$sd/rt" "$sd/cfg" "$sd/ctl.sock" >"$sd/server.log" 2>&1 &
    echo "$!" >"$sd/server.pid"
}

# ---- inside the bench ------------------------------------------------------------------------------------------------------------------
sdctl() { python3 "$here/lib/unitcheck.py" ctl "$PANEL_BENCH_DIR/sd/ctl.sock" "$@"; }
sky_panels() {   # number of Sky panel containments in the bench plasmashell (the filter of sky-panel.js:178-180)
    evaluate 'print(panels().filter(p => p.location === "top" && (String(p.readConfig("skyRole", "")) !== "" || String(p.readConfig("skyConnector", "")) !== "" || p.widgets("org.sky.panel.indicator").length > 0 || p.widgets("org.sky.panel.dock").length > 0)).length)' 2>/dev/null | tr -d '[:space:]'
}
kickoff_count() {   # kickoff_count <connector>: "desk=N panel=M"
    evaluate 'var i=screenForConnector("'"$1"'"); var d=0, p=0; desktops().forEach(function(c){ if (c.screen===i) d+=c.widgets("org.kde.plasma.kickoff").length }); panels().forEach(function(c){ if (c.screen===i) p+=c.widgets("org.kde.plasma.kickoff").length }); print("desk="+d+" panel="+p)' 2>/dev/null
}
chk() {   # chk <label> <got> <want>
    if [[ $2 == "$3" ]]; then echo "OK   $1 ($2)"; else echo "FAIL $1: got [$2] want [$3]"; rc=1; fi
}
chk_true() { if eval "$2"; then echo "OK   $1"; else echo "FAIL $1"; rc=1; fi; }
# kp <function> <tag>: a KWin probe whose answer is read from the journal (lib/outputs.sh kwin_print); retried, the journal can lag under load
kp() { local v i; for ((i=0; i<6; ++i)); do v=$($1 "$2-$i"); [[ -n $v ]] && { echo "$v"; return; }; done; echo ''; }
no_sky_panels() { [[ $(sky_panels) == 0 ]]; }
sky_panels_are_back() { [[ $(sky_panels) == 2 ]]; }
unit_state() { sdctl show "$1" -p ActiveState --value 2>&1 | tr -d '[:space:]'; }
unit_enabled() { sdctl is-enabled "$1" 2>&1 | tr -d '[:space:]' || :; }
file_sum() { [[ -f $1 ]] && sha256sum <"$1" | cut -c1-16 || echo absent; }

migrate_setup() {   # the world before the migration; sets $rc, $sd
    local f u home uid sock
    sd=$PANEL_BENCH_DIR/sd; home=$(readlink -f "$HOME"); uid=$(id -u)
    for ((i=0; i<100; ++i)); do [[ -S $sd/ctl.sock ]] && break; sleep .2; done
    [[ -S $sd/ctl.sock ]] || { echo 'FAIL: the control server of the private manager is not up'; tail -5 "$sd/server.log" 2>&1; return 1; }
    echo "MANAGER: $(sdctl is-system-running 2>&1)"
    [[ $(enabled_names) == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    echo "$shell_pid" >"$PANEL_BENCH_DIR/shell.pid"
    sock=$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY
    [[ -S $sock ]] || { echo "FAIL: the bench Wayland socket $sock does not exist"; return 1; }
    # the real unit; the drop-in replaces only what must differ in the bench (as scenarios/unit.sh), plus NotifyAccess=all: the panel is a child of bwrap
    mkdir -p "$sd/cfg/systemd/user/sky-panel.service.d"
    {
        echo '[Service]'
        echo 'NotifyAccess=all'
        echo 'ExecStart='
        echo "ExecStart=/bin/sh -c 'exec /usr/bin/bwrap --ro-bind / / --bind /tmp /tmp --ro-bind $home $home --tmpfs /run/user/$uid --dev /dev --dev-bind-try /dev/dri /dev/dri --proc /proc --die-with-parent -- $PANEL_BENCH_DIR/bin/sky-panel 2>$sd/plog/panel.\$\$\$\$.log'"
        for v in XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_CACHE_HOME DBUS_SESSION_BUS_ADDRESS SKY_THEME SKY_DESKTOP_SHARE SKY_FAKE_INTERNAL_OUTPUT; do
            echo "Environment=\"$v=${!v}\""
        done
        echo "Environment=\"WAYLAND_DISPLAY=$sock\" WAYLAND_DEBUG=1"
        echo "StandardOutput=append:$sd/plog/stdout.log"
    } >"$sd/cfg/systemd/user/sky-panel.service.d/bench.conf"
    sdctl daemon-reload
    for u in $STUBS_ENABLED; do sdctl enable --now "$u" >/dev/null 2>&1 || { echo "FAIL: cannot enable stub $u"; return 1; }; done
    # the two seams of the program under test
    cat >"$PANEL_BENCH_DIR/bin/bench-systemctl" <<'SH'
#!/bin/bash
# SKY_PANEL_SYSTEMCTL of the bench: `systemctl --user ...` of sky-panel migrate/rollback. The private manager answers every unit of the
# rehearsal; plasma-plasmashell.service is the BENCH plasmashell (inside the bench scope), stopped/started here the way the unit would.
[[ ${1:-} == --user ]] && shift
alive() { [[ -r /proc/$1/stat ]] && [[ $(awk '{print $3}' "/proc/$1/stat") != Z ]]; }
if [[ ${2:-} == plasma-plasmashell.service ]]; then
    pid=$(cat "$PANEL_BENCH_DIR/shell.pid")
    case $1 in
    stop)
        echo "$(date +%s.%N) plasmashell stop pid=$pid" >>"$PANEL_BENCH_DIR/shell-events.txt"
        kill "$pid" 2>/dev/null
        for ((i=0; i<150; ++i)); do alive "$pid" || exit 0; sleep .2; done
        echo "plasmashell $pid did not stop" >&2; exit 1 ;;
    start)
        alive "$pid" && exit 0
        setsid plasmashell --no-respawn >>"$PANEL_BENCH_DIR/plasmashell.log" 2>&1 </dev/null &
        echo $! >"$PANEL_BENCH_DIR/shell.pid"
        echo "$(date +%s.%N) plasmashell start pid=$!" >>"$PANEL_BENCH_DIR/shell-events.txt"
        # Type=dbus: the start job ends when the bus name appears
        for ((i=0; i<200; ++i)); do
            names=$(timeout 3 qdbus6 org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListNames 2>/dev/null) || :
            grep -qx org.kde.plasmashell <<<"$names" && exit 0
            sleep .2
        done
        echo "org.kde.plasmashell did not appear" >&2; exit 1 ;;
    *) echo "bench-systemctl: not handled for plasmashell: $*" >&2; exit 1 ;;
    esac
fi
exec python3 "$BENCH_HERE/lib/unitcheck.py" ctl "$PANEL_BENCH_DIR/sd/ctl.sock" "$@"
SH
    printf '#!/bin/sh\necho reload-kwin-stub >>%s/stubs/reload-kwin.log\necho "sky-windows: reloaded (bench stub)"\n' "$sd" >"$PANEL_BENCH_DIR/bin/bench-reload-kwin"
    chmod +x "$PANEL_BENCH_DIR/bin/bench-systemctl" "$PANEL_BENCH_DIR/bin/bench-reload-kwin"
    mkdir -p "$PANEL_BENCH_DIR/state"
    # the owner's panels must be in the config file before the backup is taken: plasmashell writes it ~10 s after a change
    wait_until 90 grep -q org.sky.panel.dock "$XDG_CONFIG_HOME/plasma-org.kde.plasma.desktop-appletsrc" || { echo 'FAIL: plasmashell never wrote the Sky panels into appletsrc'; return 1; }
    sleep 2
}

# run <label> <args...>: sky-panel migrate|rollback with the seams; output to $PANEL_BENCH_DIR/<label>.out; sets $last_rc
sp_run() {
    local label=$1; shift
    env SKY_PANEL_SYSTEMCTL="$PANEL_BENCH_DIR/bin/bench-systemctl" SKY_PANEL_RELOAD_KWIN="$PANEL_BENCH_DIR/bin/bench-reload-kwin" \
        BENCH_HERE="$here" XDG_STATE_HOME="$PANEL_BENCH_DIR/state" sky-panel "$@" >"$PANEL_BENCH_DIR/$label.out" 2>&1
    last_rc=$?
    echo "--- sky-panel $* (rc=$last_rc) ---"; sed 's/^/    /' "$PANEL_BENCH_DIR/$label.out"
}
sp_state_backup() { sed -n 's/^backup=//p' "$PANEL_BENCH_DIR/state/sky-desktop/panel-migrate/state" 2>/dev/null; }
sp_state_status() { sed -n 's/^status=//p' "$PANEL_BENCH_DIR/state/sky-desktop/panel-migrate/state" 2>/dev/null; }
panel_log_newest() { ls -t "$PANEL_BENCH_DIR"/sd/plog/panel.*.log 2>/dev/null | head -1; }

migrate_checks_before() {   # the Plasma panel is the only panel
    local docks
    docks=$(kp dock_layers m-docks0)
    echo "BEFORE: docks: $docks; sky panels: $(sky_panels); kickoff: V0 $(kickoff_count Virtual-0) V1 $(kickoff_count Virtual-1)"
    chk 'before: the Plasma panel holds both outputs (2 Sky panel containments)' "$(sky_panels)" 2
    chk_true 'before: plasmashell docks on both outputs, no layer-shell dock of the Rust panel' '[[ $docks == *plasmashell@Virtual-0* && $docks == *plasmashell@Virtual-1* && " $docks" != *" @Virtual-"* ]]'
    chk 'before: sky-panel.service inactive' "$(unit_state sky-panel.service)" inactive
    chk 'before: sky-weather.timer active' "$(unit_state sky-weather.timer)" active
    chk 'before: no switch file' "$([[ -e $XDG_CONFIG_HOME/sky-desktop/panel-backend ]] && echo present || echo absent)" absent
}

migrate_checks_after() {    # after a real migrate
    local docks areas log zones gets u out=$PANEL_BENCH_DIR/migrate.out
    chk 'migrate exit code' "$last_rc" 0
    chk_true 'every step printed ok or skipped (no FAILED)' '! grep -q FAILED "$out"'
    chk 'switch file' "$(tr -d '[:space:]' <"$XDG_CONFIG_HOME/sky-desktop/panel-backend")" rust
    chk 'state status' "$(sp_state_status)" active
    local b; b=$(sp_state_backup)
    chk_true "backup directory has the four files and the manifest ($b)" '[[ -f $b/plasma-org.kde.plasma.desktop-appletsrc && -f $b/plasmashellrc && -f $b/panel.json && -f $b/launchers.json && -f $b/manifest.tsv ]]'
    chk 'backup appletsrc equals the file before the migration' "$(file_sum "$b/plasma-org.kde.plasma.desktop-appletsrc")" "$APPLETS_BEFORE"
    chk 'backup panel.json equals the owner copy' "$(file_sum "$b/panel.json")" "$PANEL_JSON_BEFORE"
    chk 'sky-panel.service active' "$(unit_state sky-panel.service)" active
    chk 'sky-panel.service enabled' "$(unit_enabled sky-panel.service)" enabled
    for u in sky-weather.timer netqd.service sysqd.service sky-telegram-watch.service sky-layout-badges.service sky-popupd.service; do
        chk "stop list: $u inactive" "$(unit_state $u)" inactive
        chk "stop list: $u disabled" "$(unit_enabled $u)" disabled
    done
    chk 'sky-genmond.service still active' "$(unit_state sky-genmond.service)" active
    chk 'sky-genmond.service restarted once (2 starts in its stub log)' "$(wc -l <"$sd/stubs/sky-genmond.service.log")" 2
    chk 'sky-windows-reload command called once' "$(wc -l <"$sd/stubs/reload-kwin.log")" 1
    chk_true 'order: the panel was started (ready) before the Plasma panels were removed' '[[ $(grep -n "systemctl --user start sky-panel.service" "$out" | head -1 | cut -d: -f1) -lt $(grep -n "remove the Sky panel containments" "$out" | head -1 | cut -d: -f1) ]]'
    log=$(panel_log_newest)
    chk_true "the panel told systemd it is ready (event=ready in $log)" 'grep -aq "sky-panel: event=ready" "$log"'
    # the Rust panel holds the top zone on every output; the Plasma panel is gone; the kickoff host exists
    wait_until 20 no_sky_panels
    docks=$(kp dock_layers m-docks1); areas=$(kp work_areas m-wa1)
    echo "AFTER: docks: $docks; work areas: $areas; sky panels: $(sky_panels)"
    # the layer-shell dock windows of the Rust panel have no window class in KWin's script API (scenarios/unit.sh matches `@Virtual-N` the same way)
    chk_true 'Rust panel docks on Virtual-0 and Virtual-1' '[[ " $docks" == *" @Virtual-0:"* && " $docks" == *" @Virtual-1:"* ]]'
    chk_true 'no plasmashell dock window left' '[[ $docks != *plasmashell* ]]'
    chk_true 'work areas reserve 47 px on both outputs (one strut, not two)' '[[ $areas == *Virtual-0=47+* && $areas == *Virtual-1=47+* ]]'
    zones=$(grep -ac 'set_exclusive_zone(47)' "$log"); gets=$(grep -ac 'get_layer_surface' "$log")
    chk 'wire: layer surfaces of the panel process' "$gets" 2
    chk_true "wire: exclusive zone 47 on both ($zones)" '(( zones >= 2 ))'
    chk 'plasmashell: Sky panel containments left' "$(sky_panels)" 0
    chk 'launcher host on Virtual-0' "$(kickoff_count Virtual-0)" 'desk=1 panel=0'
    chk 'launcher host on Virtual-1' "$(kickoff_count Virtual-1)" 'desk=1 panel=0'
}
