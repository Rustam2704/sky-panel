# The panel hosts its OWN launcher package org.sky.kickoff (src/dbus/kickoff_package.rs) and the launcher's Autostart section talks to the
# panel's org.sky.Autostart: a private plasmashell (panels removed) + the built panel, a fixture favorites.conf of ten entries in the
# private XDG config. The panel writes the package into the private XDG_DATA_HOME, the host adds org.sky.kickoff to the top panel, the
# launcher is opened (the plasmashell global action, as Meta does), screenshots are taken on Favorites and on Autostart.
# The tiles are used as a person does: clicks, the card's strip, the wheel, keys, the cross, the add page, System Settings from the keyboard,
# a middle click, a low popup that scrolls; every change is read back from org.sky.Autostart (TILE lines).
# Asserted: `kickoff-package state=written`, the top panel has one org.sky.kickoff and no stock kickoff, a call of org.sky.Autostart.Get was seen
# on the private bus (dbus-monitor). Screenshots land in PANEL_BENCH_OUT (default /tmp/panel-rust-bench-autostart-menu-out; the run dir is removed after a PASS).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_NEEDS_PLASMASHELL=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
scenario_prepare() {
    local theme=$repo/desktop-hosts/spectre/share/plasma/desktoptheme/sky
    local pkg=$repo/desktop-hosts/spectre/share/plasma/plasmoids/org.sky.svc
    [[ -f $theme/widgets/background.svg && -f $pkg/contents/ui/main.qml ]] || { echo 'FAIL: Sky Plasma theme or service containment is missing'; exit 2; }
    mkdir -p "$XDG_DATA_HOME/plasma/desktoptheme" "$XDG_DATA_HOME/plasma/plasmoids" "$XDG_CONFIG_HOME/sky-desktop"
    cp -a "$theme" "$XDG_DATA_HOME/plasma/desktoptheme/sky"
    cp -a "$pkg" "$XDG_DATA_HOME/plasma/plasmoids/org.sky.svc"
    printf '[Theme]\nname=sky\n' >"$XDG_CONFIG_HOME/plasmarc"
    # the digits' font, for the private fontconfig
    mkdir -p "$XDG_DATA_HOME/fonts"; cp "$proj"/vendor/setup/desktop/share/fonts/Diablo*.ttf "$XDG_DATA_HOME/fonts/" || { echo 'FAIL: no Diablo font'; exit 2; }
    # the fixture: the format of src/data/favorites.rs (a section per entry: class, workspace, desktop); the last one is not installed
    local entry
    for entry in Dolphin:org.kde.dolphin:0 Kate:org.kde.kate:2 Konsole:org.kde.konsole:0 Krita:org.kde.krita:3 Telegram:org.telegram.desktop:0 \
        VLC:vlc:0 Spectacle:org.kde.spectacle:0 Gwenview:org.kde.gwenview:1 Ark:org.kde.ark:0 Gone:bench.not.installed:0; do
        IFS=: read -r name desktop workspace <<<"$entry"
        printf '[%s]\nclass = %s\nworkspace = %s\ndesktop = %s\n\n' "$name" "${name,,}" "$workspace" "$desktop"
    done >"$XDG_CONFIG_HOME/sky-desktop/favorites.conf"
}
am_top() {   # what the top launcher panel holds: sky=<own kickoff> stock=<stock kickoff>
    evaluate 'var s=0,k=0; panels().forEach(function(p){ if(p.type==="org.sky.svc" && p.location==="top"){ s+=p.widgets("org.sky.kickoff").length; k+=p.widgets("org.kde.plasma.kickoff").length } }); print("sky="+s+" stock="+k)' 2>/dev/null
}
am_shot() {   # name: the screenshot, copied next to the evidence
    shotm "$1"; cp "$PANEL_BENCH_DIR/$1.png" "$AM_OUT/" 2>/dev/null || echo "NO_SHOT $1"
}
am_row() {   # name: "<at_login> <desktop>" of the row, from the service itself; empty when there is no such row
    gdbus call --session --dest org.sky.Autostart --object-path /Autostart --method org.sky.Autostart.Get 2>/dev/null \
        | python3 -c 'import ast,json,sys; rows=json.loads(ast.literal_eval(sys.stdin.read())[0])["rows"]; print("".join("%s %s" % (str(r["at_login"]).lower(), r["desktop"]) for r in rows if r["id"]==sys.argv[1]))' "$1"
}
am_expect() {   # what name wanted
    local got
    got=$(am_row "$2"); echo "TILE $1: $2 = '$got' (wanted '$3')" | tee -a "$AM_OUT/tiles.txt"
    [[ $got == "$3" ]] || { echo "FAIL: $1"; return 1; }
}
am_tile() { echo "$((AM_X + AM_CELL * $1 + ${3:-0})) $((AM_Y + AM_CELL * $2 + ${4:-0}))"; }   # column row [dx dy]: a point of the tile, logical px
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"
    AM_OUT=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-autostart-menu-out}
    mkdir -p "$AM_OUT"
    local rc=0 n top monitor_pid
    dbus-monitor --session "interface='org.sky.Autostart'" >"$AM_OUT/autostart-monitor.txt" 2>&1 & monitor_pid=$!
    # the package is written at the panel's start, AFTER this plasmashell loaded its applet list: it answers no-package (the stock applet,
    # if any, stays) until it restarts - as on the owner's desktop after an update. Restart it, the way kickoff-host.sh does for its cold start.
    for n in $(seq 40); do grep -aq 'event=kickoff-package ' "$PANEL_LOG" && break; sleep .5; done
    echo "KNOWN_BEFORE_RESTART $(evaluate 'print(knownWidgetTypes.indexOf("org.sky.kickoff") >= 0 ? "own-package-known" : "own-package-unknown")' 2>/dev/null) host=$(grep -a 'event=kickoff-host ' "$PANEL_LOG" | sed 's/.*status=\(\S*\).*/\1/' | tr '\n' ' ')" | tee "$AM_OUT/known-before-restart.txt"
    local sid
    sid=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$repo/desktop-hosts/spectre/share/kwin/scripts/sky-desktop-ready/contents/code/main.js" sky-desktop-ready) || { echo 'FAIL: cannot load sky-desktop-ready'; return 1; }
    qdbus6 org.kde.KWin "/Scripting/Script$sid" org.kde.kwin.Script.run >/dev/null 2>&1 || { echo 'FAIL: cannot run sky-desktop-ready'; return 1; }
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null || :
    sleep 1
    WAYLAND_DEBUG=1 plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-restart.log" 2>&1 & shell_pid=$!
    export shell_pid
    for n in $(seq 80); do am_top | grep -q 'sky=1' && break; sleep .5; done
    sleep 2
    top=$(am_top); echo "TOP $top" | tee "$AM_OUT/top.txt"
    [[ $top == 'sky=1 stock=0' ]] || { echo "FAIL: the top panel does not hold exactly one org.sky.kickoff ($top)"; rc=1; }
    grep -a 'event=kickoff-package' "$PANEL_LOG" | sed 's/^.*sky-panel: //' | tee "$AM_OUT/package-log.txt"
    grep -aq 'event=kickoff-package .*state=written' "$PANEL_LOG" || { echo 'FAIL: no kickoff-package state=written in the panel log'; rc=1; }
    [[ -f $XDG_DATA_HOME/plasma/plasmoids/org.sky.kickoff/metadata.json ]] || { echo 'FAIL: the package is not on disk'; rc=1; }
    ls -l "$XDG_DATA_HOME/plasma/plasmoids/org.sky.kickoff/contents/locale" 2>&1 | head -5 | sed 's/^/LOCALE /'
    for n in 2 3 4 5 6; do qdbus6 org.kde.KWin /VirtualDesktopManager org.kde.KWin.VirtualDesktopManager.createDesktop $((n - 1)) "D$n" >/dev/null; done
    # open the launcher: the pointer on the screen (the popup follows the active output), then the global action
    finput move 20 20; sleep .4
    finput move 1440 800; sleep 1
    mark 'OPEN launcher'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null
    sleep 3
    am_shot am-favorites
    # the pointer alone switches the category (the launcher's own default), and an application dragged onto Favorites becomes one
    gcc -O1 -Wall -I"$PANEL_BENCH_DIR/bin" -o "$PANEL_BENCH_DIR/bin/fake-drag" "$here/lib/fake-drag.c" "$PANEL_BENCH_DIR/bin/fake-input-protocol.c" \
        $(pkg-config --cflags --libs wayland-client) || { echo 'FAIL: fake-drag did not build'; rc=1; }
    # as a hand moves: the launcher lets the first entry into the column pass (TriangleMouseFilter, blockFirstEnter)
    for n in 122 128 134 140 146 152 158 164 168; do finput move 82 $n; sleep .05; done; sleep 1.2
    am_shot am-hover-all
    "$PANEL_BENCH_DIR/bin/fake-drag" 420 230 82 128 700 82 128 >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 || { echo 'FAIL: the drag'; rc=1; }
    sleep 1
    for n in 60 64 68 72 76 80 84; do finput move $n 126; sleep .05; done; sleep 1.2
    am_shot am-dropped
    # Favorites had one row of tiles; the second row's first place is empty before and holds the dropped application after
    python3 -I - "$AM_OUT" <<'PY' || rc=1
import sys
from PIL import Image
shot = lambda name: Image.open(f"{sys.argv[1]}/{name}.png").convert("L")
scale = shot("am-favorites").width / 2057
def ink(name, box):
    low, high = shot(name).crop(tuple(round(v * scale) for v in box)).getextrema()
    return high - low
tile = (220, 205, 312, 300)
if ink("am-favorites", tile) > 20 or ink("am-dropped", tile) < 60: sys.exit("FAIL: the dropped application is not in Favorites")
if ink("am-hover-all", tile) < 60: sys.exit("FAIL: the pointer over All Applications does not open it")
print("OK   hover opens the category, a drop on Favorites adds the application")
PY
    # The tiles: the Favorites grid's cells (first centre and pitch, logical px); AM_X AM_Y AM_CELL override.
    AM_X=${AM_X:-266} AM_Y=${AM_Y:-151} AM_CELL=${AM_CELL:-103}
    # the sidebar's Autostart row (third row, under Favorites and All Applications; the keyboard goes to the footer from the search
    # field, so a click); AM_CLICK overrides
    finput move ${AM_CLICK:-82 208}; sleep .6
    finput left ${AM_CLICK:-82 208}; sleep 1.5
    for n in "0 0" "1 0" "3 0" "1 1" "2 1"; do finput left $(am_tile $n); sleep .5; done
    am_expect 'a click turns the start at login on' Dolphin 'true 0' || rc=1
    am_expect 'a click keeps the desktop' Kate 'true 2' || rc=1
    am_expect 'an untouched tile stays off' Konsole 'false 0' || rc=1
    finput left $(am_tile 2 1); sleep .5
    am_expect 'a second click turns it off' Spectacle 'false 0' || rc=1
    finput left $(am_tile 1 2); sleep .5
    am_expect 'an application that is not installed stays as it is' Gone 'false 0' || rc=1
    am_shot am-tile-missing
    finput move 700 1000; sleep .6
    am_shot am-autostart
    # Escape closes the launcher also after a click on a tile, and after "Add an application" was left with Escape
    launcher_open() { kwin_print launcher 'print("@TAG@ " + workspace.windowList().some(w => w.appletPopup && !w.minimized))'; }
    launcher_again() { qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null; sleep 1.5; finput left ${AM_CLICK:-82 208}; sleep 1.2; }
    [[ $(launcher_open) == true ]] || { echo 'FAIL: KWin does not see the open launcher'; rc=1; }
    finput left $(am_tile 0 0); sleep .6; finput left $(am_tile 0 0); sleep .6   # there and back
    finput key 1; sleep .8
    if [[ $(launcher_open) == false ]]; then echo 'OK   Escape after a click on a tile closes the launcher'; launcher_again; else echo 'FAIL: Escape after a click on a tile does not close the launcher'; rc=1; fi
    # the card: open under a tile, the pointer goes down into it and chooses a desktop
    finput move $(am_tile 1 0); sleep .5
    finput move $(am_tile 1 0 0 48); sleep .2
    finput move $(am_tile 1 0 0 58); sleep .2
    finput move $(am_tile 1 0 0 75); sleep .5
    am_shot am-card
    finput left $(am_tile 1 0 27 94); sleep .6   # the strip's fifth place
    am_shot am-card-chosen
    am_expect 'a click on the card chooses the desktop' Kate 'true 4' || rc=1
    # the wheel: a step of the bench's fake wheel is 180 units, one and a half notches; two of them are three desktops
    finput scroll $(am_tile 0 0) 1; finput scroll $(am_tile 0 0) 1; sleep .6
    am_expect 'three notches of the wheel' Dolphin 'true 3' || rc=1
    # keys, on the tile the pointer is on: 5, Space; Right and 0
    finput key 6; finput key 57; sleep .5
    am_expect 'digit and Space' Dolphin 'false 5' || rc=1
    finput key 106 106 106; sleep .3; finput key 11 57; sleep .5
    am_expect 'three times Right, 0 and Space' Krita 'false 0' || rc=1
    am_shot am-keyboard
    finput key 111; sleep .7
    am_expect 'Delete removes' Krita '' || rc=1
    # the cross of a tile
    finput move 500 600; sleep .4   # an empty place of the page: off the card the keys opened, it covers the second row
    finput move $(am_tile 3 1); sleep .4
    finput left $(am_tile 3 1 43 -43); sleep .7
    am_expect 'the cross removes' Ark '' || rc=1
    # the last row: the card is above the tile
    finput move $(am_tile 3 1); sleep .6
    am_shot am-card-last-row
    # the add page
    finput move $(am_tile 0 2); sleep .4
    am_shot am-add-tile
    finput left $(am_tile 0 2); sleep 1.2
    am_shot am-add-page
    finput key 37 30; sleep .6
    am_shot am-adding
    finput key 1; sleep .6
    am_shot am-added-back
    if [[ $(launcher_open) == true ]]; then echo 'OK   the first Escape leaves "Add an application"'; else echo 'FAIL: the first Escape closes the launcher from "Add an application"'; rc=1; fi
    finput key 1; sleep .8
    if [[ $(launcher_open) == false ]]; then echo 'OK   the second Escape closes the launcher'; launcher_again; else echo 'FAIL: the second Escape does not close the launcher'; rc=1; fi
    # System Settings: from the last category Down, then Enter; the launcher closes
    finput left 60 200; sleep .5; finput key 107; sleep .3; finput key 108; sleep .5
    am_shot am-settings-focus
    finput key 28; sleep 4
    am_shot am-settings-started
    qdbus6 | grep -q org.kde.systemsettings || { echo 'FAIL: System Settings did not start'; rc=1; }
    pkill -x systemsettings
    # a low popup, as a user's saved size: the rows and the tiles scroll, System Settings stays, the last row's card is above its tile
    # and enough tiles for a fourth row
    for n in org.kde.krita org.kde.ark systemsettings kitty org.kde.discover firefox-developer-edition; do
        gdbus call --session --dest org.sky.Autostart --object-path /Autostart --method org.sky.Autostart.Add "$n.desktop" >/dev/null || echo "NOT_ADDED $n"
    done
    evaluate 'panels().forEach(function(p){ p.widgets("org.sky.kickoff").forEach(function(w){ w.currentConfigGroup=[]; w.writeConfig("popupWidth", 640); w.writeConfig("popupHeight", 350); w.reloadConfig() }) })' >/dev/null
    kill -TERM "$shell_pid" 2>/dev/null; wait "$shell_pid" 2>/dev/null || :
    plasmashell --no-respawn >"$PANEL_BENCH_DIR/plasmashell-low.log" 2>&1 & shell_pid=$!
    export shell_pid
    for n in $(seq 80); do am_top | grep -q 'sky=1' && break; sleep .5; done
    sleep 2
    finput move 1440 800; sleep .5
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null; sleep 3
    finput left ${AM_CLICK:-82 208}; sleep 1.2
    finput key 106; sleep .3; finput key 107; sleep .3; finput key 105; sleep .6
    am_shot am-low-last-row
    finput left ${AM_CLICK:-82 208}; sleep .5; finput key 107; sleep .8
    am_shot am-low-scrolled
    # a middle click starts the application and closes the launcher
    finput left ${AM_CLICK:-82 460}; sleep .3; finput key 102; sleep .3; finput left ${AM_CLICK:-82 208}; sleep 1
    finput middle $(am_tile 2 0); sleep 4
    am_shot am-low-launched
    qdbus6 | grep -q org.kde.konsole || { echo 'FAIL: a middle click did not start Konsole'; rc=1; }
    pkill -x konsole
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null; sleep 1.5
    mark 'CLOSE launcher'
    qdbus6 org.kde.kglobalaccel /component/plasmashell org.kde.kglobalaccel.Component.invokeShortcut 'activate application launcher' >/dev/null
    sleep 1
    # migration, live: the own widget is replaced by a stock kickoff with a config of its own; the panel restarts, its first ensure must
    # replace it (config copied, the stock favorites client id derived from the old widget id) and leave exactly one own widget
    local old_id
    old_id=$(evaluate 'var id=0; panels().forEach(function(p){ if(p.type==="org.sky.svc" && p.location==="top"){ p.widgets("org.sky.kickoff").forEach(function(w){w.remove()}); var w=p.addWidget("org.kde.plasma.kickoff"); w.currentConfigGroup=["General"]; w.writeConfig("favorites",["a.desktop","b.desktop"]); w.writeConfig("paneSwap",true); w.reloadConfig(); id=w.id } }); print(id)' 2>/dev/null)
    echo "MIGRATION stock widget id=$old_id added: $(am_top)" | tee "$AM_OUT/migration.txt"
    kill "$panel_pid" 2>/dev/null; wait "$panel_pid" 2>/dev/null || :
    start_panel "$PANEL_BENCH_DIR/panel2.log" || return 1
    for n in $(seq 40); do am_top | grep -q 'sky=1 stock=0' && break; sleep .5; done
    echo "MIGRATION after restart: $(am_top)" | tee -a "$AM_OUT/migration.txt"
    am_top | grep -q 'sky=1 stock=0' || { echo 'FAIL: the stock kickoff was not replaced by exactly one org.sky.kickoff'; rc=1; }
    local cfg
    cfg=$(evaluate 'var o=""; panels().forEach(function(p){ if(p.type==="org.sky.svc" && p.location==="top"){ p.widgets("org.sky.kickoff").forEach(function(w){ w.currentConfigGroup=["General"]; o="client="+w.readConfig("favoritesClientId","")+" favorites="+w.readConfig("favorites","")+" paneSwap="+w.readConfig("paneSwap","")+" icon="+w.readConfig("icon","") }) } }); print(o)' 2>/dev/null)
    echo "MIGRATION config: $cfg" | tee -a "$AM_OUT/migration.txt"
    [[ $cfg == *"client=org.kde.plasma.kickoff.favorites.instance-$old_id "* && $cfg == *"favorites=a.desktop,b.desktop"* && $cfg == *"paneSwap=true"* && $cfg == *blank.svg ]] || { echo 'FAIL: the stock widget config was not carried over'; rc=1; }
    kill "$monitor_pid" 2>/dev/null; wait "$monitor_pid" 2>/dev/null || :
    grep -a 'member=' "$AM_OUT/autostart-monitor.txt" | sed 's/.*member=//' | sort | uniq -c | sed 's/^/AUTOSTART_CALL /'
    grep -aq 'member=Get' "$AM_OUT/autostart-monitor.txt" || { echo 'FAIL: no org.sky.Autostart.Get call was seen on the private bus'; rc=1; }
    grep -a 'event=kickoff-host' "$PANEL_LOG" | sed 's/^.*sky-panel: //' >"$AM_OUT/host-log.txt" || :
    ! grep -aq 'kickoff-host-failed' "$AM_OUT/host-log.txt" || { echo 'FAIL: an ensure call failed'; rc=1; }
    panel_alive || rc=1
    return "$rc"
}
