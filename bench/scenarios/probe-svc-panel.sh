# probe-svc-panel (REGISTER P125; owner 10.11 and 11.11: "one transparent non-clickable pixel in the bottom right corner", the stock
# desktop with its file icons stays). sky-panel keeps the stock notifications and clipboard applets in a service panel `org.sky.svc`
# per output (rust/sky-panel/src/dbus/plasmashell.rs, package desktop-hosts/spectre/share/plasma/plasmoids/org.sky.svc). Does that
# keep the notification server and Klipper alive, draw nothing and take no click? A probe: every step prints what it saw.
#   phase svc     : what the panel made at its start (stock desktop, service panel in the corner); pointer on the corner; popup; history
#   phase restart : plasmashell restarts under the running panel
#   phase bare    : the service panels removed by the probe, the reference picture of "nothing there"
# Run with `--outputs 2` for two screens (the pointer steps aim at the first). Helpers (dh_*) come from probe-desk-host.sh.
# Outputs: PANEL_BENCH_OUT (under /tmp): *.png and this text.
source "$here/scenarios/probe-desk-host.sh"
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() {
    local theme=$repo/desktop-hosts/spectre/share/plasma/desktoptheme/sky pkg=$repo/desktop-hosts/spectre/share/plasma/plasmoids/org.sky.svc group
    [[ -f $theme/widgets/background.svg ]] || { echo "FAIL: $theme/widgets/background.svg is missing from the repo theme" >&2; exit 2; }
    [[ -f $pkg/metadata.json && -f $pkg/contents/ui/main.qml ]] || { echo "FAIL: $pkg is incomplete" >&2; exit 2; }
    mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme" "$XDG_DATA_HOME/plasma/plasmoids"
    cp -a "$theme" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
    printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
    cp -a "$pkg" "$XDG_DATA_HOME/plasma/plasmoids/org.sky.svc"
    group=$(awk '/^\[/{g=$0} /^PopupPosition=/{print g; exit}' "$repo/desktop-hosts/spectre/kconfig/plasmanotifyrc" 2>/dev/null || :)
    printf '%s\nPopupPosition=6\n' "${group:-[Notifications]}" >"$XDG_CONFIG_HOME/plasmanotifyrc"
}
sp_panels() {   # every panel containment: type, place, size, widgets
    evaluate 'var o=[]; panels().forEach(function(p){ var w=[]; p.widgets().forEach(function(a){ w.push(a.type+"#"+a.id) }); o.push("panel#"+p.id+" type="+p.type+" screen="+p.screen+" location="+p.location+" alignment="+p.alignment+" offset="+p.offset+" length="+p.length+" min="+p.minimumLength+" max="+p.maximumLength+" height="+p.height+" hiding="+p.hiding+" floating="+p.floating+" widgets=["+w.join("; ")+"]") }); print(o.length ? o.join(" | ") : "no panels")' 2>&1
}
sp_avail() { evaluate 'var g=screenGeometry(0); print("screen="+g.x+","+g.y+" "+g.width+"x"+g.height)' 2>&1 | tr '\n' ' '; echo; }
sp_windows() {   # layer-shell surfaces and their sizes as the bench compositor saw them (plasmashell's wayland log)
    grep -a 'zwlr_layer_surface_v1.*configure(' "$1" 2>/dev/null | sed 's/^.*zwlr_layer_surface_v1/zwlr_layer_surface_v1/' | sort | uniq -c | sed "s/^/LAYER $2: /" | tail -12
}
sp_history() {   # sp_history <plugin> <shortcut> <shot> <baseline>
    local id act names
    id=$(evaluate 'var o=[]; panels().forEach(function(c){ c.widgets("'"$1"'").forEach(function(a){ a.globalShortcut="'"$2"'"; o.push(a.id) }) }); print(o.join(" "))' 2>/dev/null | head -1)
    sleep 2
    names=$(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames 2>&1)
    act=$(grep -a "widget ${id%% *}\$" <<<"$names" | head -1 || :); act=${act:-activate widget ${id%% *}}
    echo "HISTORY $1 id=[$id] invoke [$act]: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
    sleep 3
    dh_shot "$3"; dh_diff "$4" "$3" "$1 window opened by its shortcut"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" >/dev/null 2>&1; sleep 2
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR/evidence}
    mkdir -p "$out"
    sleep 8
    echo '=== PHASE svc: what the panel made at its start ==='
    dh_state | sed 's/^/STATE svc: /'
    echo "PANELS svc: $(sp_panels)"
    dh_hostlog "$PANEL_BENCH_DIR/panel.wl.log" 'panel log'
    dh_owners; sp_avail
    echo "PLASMASHELLRC: $(grep -a -A6 'PlasmaViews..Panel' "$XDG_CONFIG_HOME/plasmashellrc" 2>/dev/null | tr '\n' '|')"
    # the bottom right corner of screen 0, inside the 10 x 2 service panel (global logical px)
    local cx cy
    read -r cx cy < <(evaluate 'var g=screenGeometry(0); print((g.x+g.width-3)+" "+(g.y+g.height-1))' 2>/dev/null | head -1)
    echo "CORNER screen0: $cx $cy"
    [[ $cx =~ ^[0-9]+$ && $cy =~ ^[0-9]+$ ]] || { echo 'FAIL: no screen geometry for the corner'; return 1; }
    finput move 1028 700; sleep 1
    dh_shot svc-desktop
    # the pointer on the corner: hover (tooltip?), left click, right click
    finput move "$cx" "$cy"; sleep 2.5
    dh_shot svc-hover; dh_diff svc-desktop svc-hover 'pointer resting on the corner (None = no tooltip, no highlight)'
    finput left "$cx" "$cy"; sleep 2.5
    dh_shot svc-click; dh_diff svc-desktop svc-click 'left click on the corner (None = nothing opened)'
    finput key 1; sleep 1
    finput right "$cx" "$cy"; sleep 2.5
    dh_shot svc-rclick; dh_diff svc-desktop svc-rclick 'right click on the corner (None = no menu)'
    finput key 1; sleep 1.5
    finput move 1028 700; sleep 1
    dh_shot svc-after-clicks; dh_diff svc-desktop svc-after-clicks 'left open after the corner clicks'
    # the notification popup
    dh_notify 'P125 service panel'; sleep 2
    dh_shot svc-popup; dh_diff svc-desktop svc-popup 'notification popup'
    sleep 9
    # history windows
    sp_history org.kde.plasma.notifications Meta+Alt+N svc-history svc-desktop
    sp_history org.kde.plasma.clipboard Meta+Alt+V svc-clipboard svc-desktop
    finput key 1; sleep 1.5
    dh_shot svc-after-history; dh_diff svc-desktop svc-after-history 'left open after the history probes'

    echo '=== PHASE restart: plasmashell restarts under the running panel ==='
    evaluate 'print("sync")' >/dev/null 2>&1; sleep 3
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null
    sleep 1
    echo "OWNERS while plasmashell is down:"; dh_owners
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-svc.log" 2>&1 &
    shell_pid=$!
    export shell_pid
    echo "$shell_pid" >"$PANEL_BENCH_DIR/shell.pid"
    local i ready=0
    for ((i=0; i<100; ++i)); do
        kill -0 "$shell_pid" 2>/dev/null || break
        bus_has org.kde.plasmashell && { ready=1; break; }
        sleep .2
    done
    echo "SVC_PLASMASHELL pid=$shell_pid on_bus=$ready"
    [[ $ready == 1 ]] || { grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-svc.log" | tail -30; return 1; }
    sleep 9
    echo "PANELS after restart: $(sp_panels)"
    dh_state | sed 's/^/STATE after restart: /'
    dh_hostlog "$PANEL_BENCH_DIR/panel.wl.log" 'panel log' | tail -6
    dh_owners
    sp_windows "$PANEL_BENCH_DIR/plasmashell-svc.log" 'after restart'
    echo "QML messages: $(grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-svc.log" | grep -ai 'sky\.svc\|error\|qml' | head -20 | tr '\n' '|')"
    finput move 1028 700; sleep 1
    dh_shot svc-restart; dh_diff svc-desktop svc-restart 'before vs after the plasmashell restart'
    dh_notify 'P125 after restart'; sleep 2
    dh_shot svc-restart-popup; dh_diff svc-desktop svc-restart-popup 'notification popup after the restart'
    sleep 9

    echo '=== PHASE bare: the service panels removed by the probe (reference picture) ==='
    evaluate 'var n=0; panels().forEach(function(p){ if (p.type === "org.sky.svc") { p.remove(); ++n } }); print("service panels removed: "+n)' 2>&1
    sleep 4
    echo "PANELS bare: $(sp_panels)"
    finput move 1028 700; sleep 1
    dh_shot bare-desktop; dh_diff bare-desktop svc-desktop 'the desktop without vs with the service panel (None = the panel draws nothing)'
    grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-svc.log" | tail -40 >"$out/plasmashell-svc-messages.txt" 2>/dev/null || :
    return 0
}
