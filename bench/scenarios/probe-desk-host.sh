# probe-desk-host (REGISTER P125, task work/2026-11-11-notifications/N2-desk-host.md): can an own minimal desktop containment
# `org.sky.desk` (root `ContainmentItem {}`, applet items are placed nowhere) keep the stock notification server and Klipper alive
# while nothing is drawn on the desktop? A probe, not a pass/fail test: every step prints what it saw.
#   phase stock : org.kde.plasma.folder, the panel's three service applets on it (as on the owner's machine now)
#   phase host  : the bench plasmashell is stopped by its pid, `plugin=org.kde.plasma.folder` -> `org.sky.desk` in the PRIVATE
#                 appletsrc, plasmashell started again (shell.pid updated)
# Outputs: PANEL_BENCH_OUT (under /tmp): *.png, report.txt (everything echoed here is the evidence)
# N2_STEP7=1 adds the plasmawindowed probe (step 7 of the task).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() {
    local theme=$repo/desktop-hosts/spectre/share/plasma/desktoptheme/sky pkg=$repo/work/2026-11-11-notifications/desk-host/org.sky.desk group
    [[ -f $theme/widgets/background.svg ]] || { echo "FAIL: $theme/widgets/background.svg is missing from the repo theme" >&2; exit 2; }
    [[ -f $pkg/metadata.json && -f $pkg/contents/ui/main.qml ]] || { echo "FAIL: $pkg is incomplete" >&2; exit 2; }
    mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme" "$XDG_DATA_HOME/plasma/plasmoids"
    cp -a "$theme" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
    printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
    cp -a "$pkg" "$XDG_DATA_HOME/plasma/plasmoids/org.sky.desk"
    # the group that carries PopupPosition in the owner's file (fallback: [Notifications])
    group=$(awk '/^\[/{g=$0} /^PopupPosition=/{print g; exit}' "$repo/desktop-hosts/spectre/kconfig/plasmanotifyrc" 2>/dev/null || :)
    printf '%s\nPopupPosition=6\n' "${group:-[Notifications]}" >"$XDG_CONFIG_HOME/plasmanotifyrc"
}
dh_state() {   # every desktop containment with its widgets and their geometry
    evaluate 'var o=[]; desktops().forEach(function(c){ var w=[]; c.widgets().forEach(function(a){ var g=" @?"; try { var r=a.geometry; g=" @"+r.x+","+r.y+" "+r.width+"x"+r.height } catch(e) {} w.push(a.type+"#"+a.id+g) }); o.push("containment#"+c.id+" type="+c.type+" screen="+c.screen+" wallpaper="+c.wallpaperPlugin+" widgets=["+w.join("; ")+"]") }); print(o.join("\n"))' 2>&1
}
dh_ids() { evaluate 'var o=[]; desktops().forEach(function(c){ c.widgets("'"$1"'").forEach(function(a){ o.push(a.id) }) }); print(o.join(" "))' 2>/dev/null; }
dh_owner() {   # dh_owner <bus name>: owner and its pid on the PRIVATE bus, next to the bench plasmashell's pid
    local o p
    o=$(timeout 3 qdbus6 org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.GetNameOwner "$1" 2>&1 | head -1)
    p=$(timeout 3 qdbus6 org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.GetConnectionUnixProcessID "$1" 2>&1 | head -1)
    echo "OWNER $1 owner=$o pid=$p bench_plasmashell_pid=$shell_pid bus=$DBUS_SESSION_BUS_ADDRESS"
}
dh_owners() { dh_owner org.freedesktop.Notifications; dh_owner org.kde.klipper; }
dh_shot() { shotm "$1"; cp "$PANEL_BENCH_DIR/$1.png" "$out/" 2>/dev/null || echo "SHOT_MISSING $1"; }
# dh_diff <a> <b> <label>: bounding box of the difference below the panel strip (the panel's clock may tick), physical px
dh_diff() {
    python3 - "$out/$1.png" "$out/$2.png" "$3" <<'PY' || :
import sys
from PIL import Image, ImageChops
try:
    a, b = (Image.open(p).convert('RGB') for p in sys.argv[1:3])
except Exception as e:
    print(f"DIFF {sys.argv[3]}: cannot open ({e})"); sys.exit(0)
top = 68   # 47 logical px of the panel at scale 1.4
box = (0, top, a.size[0], a.size[1])
d = ImageChops.difference(a.crop(box), b.crop(box)).getbbox() if a.size == b.size else 'SIZE_DIFFERS'
if d and d != 'SIZE_DIFFERS':
    d = (d[0], d[1] + top, d[2], d[3] + top)
    print(f"DIFF {sys.argv[3]}: size={a.size} diff_bbox_px={d} logical=({d[0]/1.4:.0f},{d[1]/1.4:.0f})-({d[2]/1.4:.0f},{d[3]/1.4:.0f}) inside_screen={d[2] <= a.size[0] and d[3] <= a.size[1]}")
else:
    print(f"DIFF {sys.argv[3]}: size={a.size} diff_bbox_px={d}")
PY
}
dh_wallpaper() {   # is there a picture below the panel (a blank desktop has one colour)
    python3 - "$out/$1.png" "$1" <<'PY' || :
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert('RGB').crop((0, 68, 2880, 1800)).resize((288, 173))
cols = im.getcolors(maxcolors=100000)
print(f"WALLPAPER {sys.argv[2]}: distinct_colours_in_thumbnail={len(cols) if cols else '>100000'} top_colour={max(cols)[1] if cols else '?'}")
PY
}
dh_notify() {   # dh_notify <summary>: a test notification on the private bus, 8 s
    gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify 'n2-probe' 0 'dialog-information' "$1" 'N2 probe body: line of text for the popup' '[]' '{}' 8000 2>&1 | sed 's/^/NOTIFY_REPLY /'
}
dh_kickoff() {   # dh_kickoff <label>: open the launcher, shoot, close
    finput move 20 300; sleep .5; finput move 500 1000; sleep 1.2
    mark "OPEN $1 active=$(qdbus6 org.kde.KWin /KWin org.kde.KWin.activeOutputName 2>&1)"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 3.5
    dh_shot "$1"
    mark "CLOSE $1"
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "activate application launcher" 2>&1
    sleep 2.5
}
# dh_rclick <label> <baseline shot>: right click on an empty place of the desktop, shoot, Esc, shoot again
dh_rclick() {
    finput right 600 1000; sleep 2
    dh_shot "$1"; dh_diff "$2" "$1" "right click on the desktop ($1)"
    finput key 1; sleep 1.5
    dh_shot "$1-esc"; dh_diff "$2" "$1-esc" "after Esc ($1)"
}
dh_hostlog() { grep -a 'event=stock-applet-host' "$1" | sed 's/^[^s]*sky-panel: //' | sed "s/^/HOSTLOG $2: /"; }
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    out=${PANEL_BENCH_OUT:-$PANEL_BENCH_DIR/evidence}
    mkdir -p "$out"
    local cfg=$XDG_CONFIG_HOME/plasma-org.kde.plasma.desktop-appletsrc names nid cid act i ready
    sleep 6
    [[ -z ${BENCH_FAKE:-} ]] || echo "FINPUT_USAGE: $("$BENCH_FAKE" 2>&1 | head -12 | tr '\n' '|')"
    echo "NOTIFYRC: $(tr '\n' ' ' <"$XDG_CONFIG_HOME/plasmanotifyrc")"

    echo '=== PHASE stock (org.kde.plasma.folder) ==='
    dh_state | sed 's/^/STATE stock: /'
    dh_hostlog "$PANEL_BENCH_DIR/panel.wl.log" stock
    dh_owners
    finput move 1028 1200; sleep 1
    dh_shot stock-desktop; dh_wallpaper stock-desktop
    dh_rclick stock-rclick stock-desktop
    dh_kickoff stock-kickoff; dh_diff stock-desktop stock-kickoff 'stock kickoff popup'
    dh_notify 'N2 stock desktop'; sleep 2
    dh_shot stock-popup; dh_diff stock-desktop stock-popup 'stock notification popup'
    sleep 9

    echo '=== SWITCH: stop the bench plasmashell by pid, plugin -> org.sky.desk, start again ==='
    evaluate 'print("sync")' >/dev/null 2>&1; sleep 3
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null
    sleep 1
    echo "APPLETSRC before: $(grep -a '^plugin=' "$cfg" | sort | uniq -c | tr '\n' ' ')"
    sed -i 's/^plugin=org\.kde\.plasma\.folder$/plugin=org.sky.desk/' "$cfg"
    echo "APPLETSRC after : $(grep -a '^plugin=' "$cfg" | sort | uniq -c | tr '\n' ' ')"
    echo "OWNERS while plasmashell is down:"; dh_owners
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-host.log" 2>&1 &
    shell_pid=$!
    export shell_pid
    echo "$shell_pid" >"$PANEL_BENCH_DIR/shell.pid"
    ready=0
    for ((i=0; i<100; ++i)); do
        kill -0 "$shell_pid" 2>/dev/null || break
        bus_has org.kde.plasmashell && { ready=1; break; }
        sleep .2
    done
    echo "HOST_PLASMASHELL pid=$shell_pid on_bus=$ready"
    [[ $ready == 1 ]] || { grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-host.log" | tail -30; return 1; }
    sleep 8

    echo '=== PHASE host (org.sky.desk) ==='
    echo "QML/PACKAGE messages: $(grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-host.log" | grep -ai 'sky\.desk\|containment\|error\|qml' | head -25 | tr '\n' '|')"
    dh_state | sed 's/^/STATE host: /'
    dh_hostlog "$PANEL_BENCH_DIR/panel.wl.log" 'panel log after the shell restart' | tail -8
    dh_owners
    finput move 1028 1200; sleep 1
    dh_shot host-desktop; dh_wallpaper host-desktop
    dh_diff stock-desktop host-desktop 'stock desktop vs own desktop'
    echo "CONTAINMENT_SCRIPT_API: $(evaluate 'var d=desktops()[0]; var k=[]; for (var p in d) k.push(p); print(k.join(" "))' 2>&1 | tr '\n' ' ')"
    dh_rclick host-rclick host-desktop
    # step 4: kickoff
    dh_kickoff host-kickoff; dh_diff host-desktop host-kickoff 'host kickoff popup'
    # step 3: notification
    dh_notify 'N2 own desktop'; sleep 2
    dh_shot host-popup; dh_diff host-desktop host-popup 'host notification popup'
    sleep 9
    # step 5: history through a widget global shortcut, Klipper through its own action
    nid=$(dh_ids org.kde.plasma.notifications); cid=$(dh_ids org.kde.plasma.clipboard)
    echo "WIDGET_IDS notifications=[$nid] clipboard=[$cid]"
    evaluate 'desktops().forEach(function(c){ c.widgets("org.kde.plasma.notifications").forEach(function(a){ a.globalShortcut="Meta+Alt+N"; print("notifications#"+a.id+" shortcut="+a.globalShortcut) }); c.widgets("org.kde.plasma.clipboard").forEach(function(a){ a.globalShortcut="Meta+Alt+V"; print("clipboard#"+a.id+" shortcut="+a.globalShortcut) }) })' 2>&1 | sed 's/^/SHORTCUT_SET /'
    sleep 2
    names=$(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.shortcutNames 2>&1)
    echo "PLASMASHELL_SHORTCUTS: $(tr '\n' '|' <<<"$names")"
    for i in $nid; do
        act=$(grep -a "widget $i\$" <<<"$names" | head -1 || :); act=${act:-activate widget $i}
        echo "HISTORY invoke [$act]: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
        sleep 3
        dh_shot host-history; dh_diff host-desktop host-history 'notification history window'
        qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" >/dev/null 2>&1; sleep 2
        break
    done
    for i in $cid; do
        act=$(grep -a "widget $i\$" <<<"$names" | head -1 || :); act=${act:-activate widget $i}
        echo "CLIPBOARD widget invoke [$act]: $(qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" 2>&1)"
        sleep 3
        dh_shot host-clipboard-widget; dh_diff host-desktop host-clipboard-widget 'clipboard widget window'
        qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut "$act" >/dev/null 2>&1; sleep 2
        break
    done
    echo "KLIPPER_DBUS: $(timeout 5 qdbus6 org.kde.klipper /klipper 2>&1 | grep -a 'klipper\.' | tr '\n' '|')"
    echo "KLIPPER showKlipperPopupMenu: $(timeout 5 qdbus6 org.kde.klipper /klipper org.kde.klipper.klipper.showKlipperPopupMenu 2>&1)"
    sleep 3
    dh_shot host-klipper-menu; dh_diff host-desktop host-klipper-menu 'klipper own popup'
    finput key 1; sleep 1.5
    dh_shot host-after-history; dh_diff host-desktop host-after-history 'left open after the history probes'
    # step 6: the panel restarts over the own desktop
    echo '=== panel restart over org.sky.desk ==='
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null
    start_panel "$PANEL_BENCH_DIR/panel2.wl.log" || return 1
    sleep 5
    dh_hostlog "$PANEL_BENCH_DIR/panel2.wl.log" 'panel restart'
    dh_state | sed 's/^/STATE after panel restart: /'
    dh_owners
    if [[ ${N2_STEP7:-0} == 1 ]]; then
        echo '=== step 7: plasmawindowed --statusnotifier org.kde.plasma.notifications (service widgets removed first) ==='
        evaluate 'desktops().forEach(function(c){ c.widgets("org.kde.plasma.notifications").forEach(function(a){ a.remove() }) }); print("removed")' 2>&1
        sleep 2; dh_owner org.freedesktop.Notifications
        plasmawindowed --statusnotifier org.kde.plasma.notifications >"$PANEL_BENCH_DIR/plasmawindowed.log" 2>&1 &
        local pw=$!
        sleep 6; echo "PLASMAWINDOWED pid=$pw alive=$(kill -0 "$pw" 2>/dev/null && echo yes || echo no)"; dh_owner org.freedesktop.Notifications
        dh_shot windowed-desktop; dh_notify 'N2 plasmawindowed'; sleep 2
        dh_shot windowed-popup; dh_diff windowed-desktop windowed-popup 'plasmawindowed notification popup'
        kill "$pw" 2>/dev/null; wait "$pw" 2>/dev/null
        tail -5 "$PANEL_BENCH_DIR/plasmawindowed.log" | grep -av '^\[' | sed 's/^/PLASMAWINDOWED_LOG /'
    fi
    # the reference "own desktop without any widget": only now, the services go away with their widgets
    echo '=== reference: own desktop with every widget removed ==='
    evaluate 'desktops().forEach(function(c){ c.widgets().forEach(function(a){ a.remove() }) }); print("all widgets removed")' 2>&1
    sleep 3
    finput move 1028 1200; sleep 1
    dh_shot host-empty; dh_diff host-desktop host-empty 'own desktop with widgets vs without (None = nothing was drawn)'
    dh_state | sed 's/^/STATE widgets removed: /'
    dh_owners
    dh_notify 'N2 widgets removed'; sleep 2
    dh_shot host-empty-popup; dh_diff host-empty host-empty-popup 'notification popup with every widget removed'
    sleep 12
    echo 'after 14 s more:'; dh_owners
    cp "$PANEL_BENCH_DIR"/plasmashell-host.log "$out/" 2>/dev/null || :
    grep -av '^\[' "$PANEL_BENCH_DIR/plasmashell-host.log" | tail -40 >"$out/plasmashell-host-messages.txt" 2>/dev/null || :
    return 0
}
