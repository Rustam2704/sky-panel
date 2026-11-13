# probe-notify-look: compare the same notification under Sky, stock Plasma, and Sky with stock dialog margins.
# All shell, notification, and screenshot operations run inside the private panel bench.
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
look_history() {
    local label=$1 baseline=$2 id names act
    id=$(evaluate 'var o=[]; panels().forEach(function(c){ c.widgets("org.kde.plasma.notifications").forEach(function(a){ a.globalShortcut="Meta+Alt+N"; o.push(a.id) }) }); print(o.join(" "))' 2>/dev/null | head -1)
    [[ -n $id ]] || { echo "FAIL: no notification applet for $label"; return 1; }
    sleep 2
    names=$(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames 2>&1)
    act=$(grep -a "widget ${id%% *}\$" <<<"$names" | head -1 || :)
    act=${act:-activate widget ${id%% *}}
    echo "HISTORY $label id=[$id] invoke [$act]: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
    sleep 3
    dh_shot "look-$label-history"
    dh_diff "$baseline" "look-$label-history" "$label notification centre"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" >/dev/null 2>&1
    sleep 2
}
look_notify() {
    local label=$1 baseline=$2
    notify-send -a "Look probe" -i dialog-information -t 20000 -A a=Open -A b=Dismiss \
        "Download finished" "The file archive-2026.tar.zst (1.4 GiB) was saved to Downloads. A second line of body text to see wrapping in the popup." \
        >"$out/notify-$label.log" 2>&1 &
    echo "NOTIFY $label pid=$!"
    sleep 2
    dh_shot "look-$label"
    dh_diff "$baseline" "look-$label" "$label notification popup"
    look_history "$label" "$baseline"
}
look_restart() {
    local label=$1 i ready=0
    evaluate 'print("sync")' >/dev/null 2>&1; sleep 3
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null
    sleep 1
    echo "OWNERS while plasmashell is down ($label):"; dh_owners
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-$label.log" 2>&1 &
    shell_pid=$!
    export shell_pid
    echo "$shell_pid" >"$PANEL_BENCH_DIR/shell.pid"
    for ((i=0; i<100; ++i)); do
        kill -0 "$shell_pid" 2>/dev/null || break
        bus_has org.kde.plasmashell && { ready=1; break; }
        sleep .2
    done
    echo "${label^^}_PLASMASHELL pid=$shell_pid on_bus=$ready"
    [[ $ready == 1 ]] || { grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-$label.log" | tail -30; return 1; }
    sleep 9
}
look_stock_margins() {
    python3 - "$XDG_DATA_HOME/plasma/desktoptheme/sky-m/dialogs/background.svg" <<'PY'
import gzip, re, sys, xml.etree.ElementTree as ET
source='/usr/share/plasma/desktoptheme/default/dialogs/background.svgz'
with gzip.open(source, 'rb') as stream:
    root=ET.parse(stream).getroot()
path=sys.argv[1]
text=open(path).read()
for edge in ('top', 'bottom', 'left', 'right'):
    element=next((e for e in root.iter() if e.get('id') == f'hint-{edge}-margin'), None)
    if element is None: raise SystemExit(f'FAIL: missing stock {edge} hint')
    width, height=element.get('width'), element.get('height')
    if width is None or height is None: raise SystemExit(f'FAIL: missing stock {edge} size')
    print(f'STOCK_MARGIN {edge} width={width} height={height}')
    pattern=rf'(<rect id="hint-{edge}-margin" )width="[^"]+" height="[^"]+"'
    text, count=re.subn(pattern, rf'\g<1>width="{width}" height="{height}"', text)
    if count != 1: raise SystemExit(f'FAIL: Sky {edge} hint replacement count={count}')
open(path, 'w').write(text)
PY
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR/evidence}
    mkdir -p "$out"
    sleep 8
    echo '=== PHASE sky ==='
    dh_owners
    finput move 1028 1200; sleep 1
    dh_shot look-base-sky
    look_notify sky look-base-sky || return $?

    echo '=== PHASE stock ==='
    printf '[Theme]\nname=default\n' >"$XDG_CONFIG_HOME/plasmarc"
    look_restart stock || return $?
    finput move 1028 1200; sleep 1
    dh_shot look-base-stock
    look_notify stock look-base-stock || return $?

    echo '=== PHASE margins ==='
    cp -a "$XDG_DATA_HOME/plasma/desktoptheme/sky" "$XDG_DATA_HOME/plasma/desktoptheme/sky-m"
    look_stock_margins || return $?
    printf '[Theme]\nname=sky-m\n' >"$XDG_CONFIG_HOME/plasmarc"
    look_restart sky-m || return $?
    finput move 1028 1200; sleep 1
    dh_shot look-base-sky-m
    look_notify sky-m look-base-sky-m || return $?
    return 0
}
