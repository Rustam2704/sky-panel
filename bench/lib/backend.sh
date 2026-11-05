# helpers of backend-plasma / backend-rust (plan step 5.2); sourced by those two scenarios, never alone.
# The question: when ~/.config/sky-desktop/panel-backend says `rust` (or is absent = `plasma`), do the three components that carry panel
# code (sky-genmond's panel half, memory-helper.py, sky-panel-order-sync) still recreate / re-declare the Plasma panel?
#   components: the REAL repo files, started like the session starts them (genmond by us with its OWN private XDG_CONFIG_HOME so the
#   private plasmashell never rewrites the appletsrc the scenario edits; memory-helper by run.sh).
#   observers: `sky-panel-apply` wrappers (SKY_PANEL_APPLY_DIR seam of both components) that LOG every call; genmond's wrapper only logs
#   (so the appletsrc / panel.json phases stay deterministic), memory-helper's wrapper logs and then runs the REAL repo sky-panel-apply
#   against the private plasmashell (the positive control: with plasma the panel really comes back; with rust it must not).
#   `sky-panel-set` stub (SKY_PANEL_SET seam of sky-panel-order-sync) logs the adopt-order call.
source "$here/lib/state.sh"
source "$here/lib/outputs.sh"
source "$here/lib/fakes.sh"
BACKEND_REAL_APPLY="$repo/desktop-hosts/spectre/bin/sky-panel-apply"

# backend_prepare <plasma|rust>: outside the bench, before the run dir is used by the session
backend_prepare() {
    local want=$1 d=$PANEL_BENCH_DIR g
    scene_fakes
    g=$d/gconfig                                  # genmond's XDG_CONFIG_HOME (not the private plasmashell's)
    mkdir -p -m 700 "$XDG_CONFIG_HOME/sky-desktop" "$g/sky-desktop" "$d/applybin-helper" "$d/applybin-genmond" "$d/setbin" "$d/emptybin"
    if [[ $want == rust ]]; then
        echo rust >"$XDG_CONFIG_HOME/sky-desktop/panel-backend"
        echo rust >"$g/sky-desktop/panel-backend"
    else
        rm -f "$PANEL_BENCH_DIR/bin/sky-panel"     # plasma owns the panel: no Rust panel in this scenario
    fi
    # the owner's panel.json (read-only copy) for genmond; memory-helper's reconcile uses the private default
    cp "$HOME/.config/sky-desktop/panel.json" "$g/sky-desktop/panel.json" || { echo 'FAIL: owner panel.json missing'; exit 2; }
    python3 - "$g/plasma-org.kde.plasma.desktop-appletsrc" <<'PY'
import sys
open(sys.argv[1], "w").write(APPLETSRC := """[Containments][7]
plugin=org.kde.panel
skyRole=main
[Containments][7][General]
AppletOrder=100;101;102
[Containments][7][Applets][100]
plugin=org.sky.panel.dock
[Containments][7][Applets][100][Configuration][General]
launchers=applications:a.desktop,applications:b.desktop
[Containments][7][Applets][101]
plugin=org.sky.panel.indicator
[Containments][7][Applets][101][Configuration][General]
kind=battery
[Containments][7][Applets][102]
plugin=org.sky.panel.indicator
[Containments][7][Applets][102][Configuration][General]
kind=clock
""")
PY
    cat >"$d/applybin-genmond/sky-panel-apply" <<SH
#!/bin/bash
printf '%s %s\n' "\$(date +%s.%N)" "\$*" >>"$d/apply-genmond.log"
SH
    cat >"$d/applybin-helper/sky-panel-apply" <<SH
#!/bin/bash
printf '%s %s\n' "\$(date +%s.%N)" "\$*" >>"$d/apply-helper.log"
PATH="$d/stubs:\$PATH" exec "$BACKEND_REAL_APPLY" "\$@"
SH
    # the bench has no /dev/log: the real script's `logger` calls (set -e) would end it at once; the stub keeps what it would have logged
    mkdir -p "$d/stubs"
    cat >"$d/stubs/logger" <<SH
#!/bin/bash
{ printf '%s logger %s\n' "\$(date +%s.%N)" "\$*"; [[ -t 0 ]] || cat; } >>"$d/apply-real.log"
SH
    chmod +x "$d/stubs/logger"
    cat >"$d/setbin/sky-panel-set" <<SH
#!/bin/bash
printf '%s %s\n' "\$(date +%s.%N)" "\$*" >>"$d/panel-set.log"
SH
    chmod +x "$d"/applybin-genmond/sky-panel-apply "$d"/applybin-helper/sky-panel-apply "$d"/setbin/sky-panel-set
    export SKY_PANEL_APPLY_DIR=$d/applybin-helper     # the memory-helper that run.sh starts inherits this
}
nlines() { [[ -s $1 ]] && wc -l <"$1" || echo 0; }
# expect <label> <got> <want>
expect() { if [[ $2 == "$3" ]]; then echo "OK   $1 ($2)"; else echo "FAIL $1: got [$2] want [$3]"; return 1; fi; }
# expect_ge <label> <got> <min>
expect_ge() { if (( $2 >= $3 )); then echo "OK   $1 ($2 >= $3)"; else echo "FAIL $1: got $2 want >= $3"; return 1; fi; }
plasma_panels() { evaluate 'print(panels().length)' 2>/dev/null | tr -d '[:space:]'; }
start_genmond_backend() {
    local d=$PANEL_BENCH_DIR
    XDG_CONFIG_HOME=$d/gconfig SKY_PANEL_APPLY_DIR=$d/applybin-genmond SKY_PANEL_SET=$d/setbin/sky-panel-set \
    SKY_PANEL_BIN="$d/emptybin" SKY_DESKTOP_SHARE="$repo/desktop/share/sky-desktop" \
    SKY_WALLPAPER_SCRIPT="$HOME/.local/share/sky-desktop/sky-wallpaper-state.js" \
        python3 "$repo/desktop-hosts/spectre/bin/sky-genmond" >>"$d/genmond.log" 2>&1 &
    genmond_pid=$!
    local i
    for ((i=0; i<50; ++i)); do bus_has org.sky.WallpaperState && return 0; sleep .2; done
    echo 'FAIL: genmond did not take its name'; return 1
}
# atomic_write <path> <text>: tmp + rename, how KConfig / the panel writers replace a file
atomic_write() { printf '%s' "$2" >"$1.tmp.$$" && mv "$1.tmp.$$" "$1"; }

backend_run() {
    local want=$1 d=$PANEL_BENCH_DIR rc=0 g n a h s names p
    g=$d/gconfig
    local genmon_run=$XDG_RUNTIME_DIR/sky-genmon
    echo "BACKEND_WANT=$want SWITCH_FILE=$([[ -f $XDG_CONFIG_HOME/sky-desktop/panel-backend ]] && cat "$XDG_CONFIG_HOME/sky-desktop/panel-backend" || echo absent)"
    names=$(enabled_names); echo "OUTPUTS_ENABLED=$names"
    [[ $names == 'Virtual-0 Virtual-1' ]] || { echo 'SKIP: need exactly Virtual-0 and Virtual-1'; return 77; }
    expect 'private plasmashell has no panel at start' "$(plasma_panels)" 0 || rc=1
    start_genmond_backend || return 1
    sleep 4
    # --- who started with which backend (each component says so in its log)
    expect 'genmond log names the backend' "$(grep -c "sky-genmond: panel backend $want, panel half $([[ $want == rust ]] && echo off || echo on)" "$d/genmond.log")" 1 || rc=1
    expect 'memory-helper log names the backend' "$(grep -c "memory-helper: panel backend $want" "$d/memory-helper.log")" 1 || rc=1
    # --- the wallpaper half is alive in both backends
    s=$(genmon_state)
    python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert "covered" in d and "settings" in d, d' "$s" 2>/dev/null \
        && echo 'OK   wallpaper half: /org/sky/Genmon/state serves the wallpaper state' || { echo "FAIL wallpaper half: state [$s]"; rc=1; }
    qdbus6 org.sky.WallpaperState /org/sky/Genmon/fire org.freedesktop.DBus.Properties.Get org.sky.Genmon.Item Json >/dev/null 2>&1 \
        && echo 'OK   wallpaper half: /org/sky/Genmon/fire answers' || { echo 'FAIL wallpaper half: fire does not answer'; rc=1; }
    # --- the panel half: panel-* objects exist with plasma, none with rust
    local objs; objs=$(qdbus6 org.sky.WallpaperState 2>&1 | grep -c '^/org/sky/Genmon/panel_' || :)
    if [[ $want == rust ]]; then expect 'no panel-* D-Bus object on genmond' "$objs" 0 || rc=1
    else
        for p in 1 2 3 4 5 6 7 8 9 10; do objs=$(qdbus6 org.sky.WallpaperState 2>&1 | grep -c '^/org/sky/Genmon/panel_' || :); (( objs >= 5 )) && break; sleep 1; done
        expect_ge 'panel-* D-Bus objects on genmond' "$objs" 5 || rc=1
    fi
    # --- start state of the two files the appletsrc phase watches
    if [[ $want == rust ]]; then
        expect 'no launchers.json mirrored at start' "$([[ -e $g/sky-desktop/launchers.json ]] && echo yes || echo no)" no || rc=1
        expect 'no applet-order recorded at start' "$([[ -e $genmon_run/applet-order ]] && echo yes || echo no)" no || rc=1
    else
        expect 'launchers.json seeded from the dock at start' "$(cat "$g/sky-desktop/launchers.json" 2>/dev/null)" '["applications:a.desktop","applications:b.desktop"]' || rc=1
        expect 'applet-order recorded at start' "$(cat "$genmon_run/applet-order" 2>/dev/null)" 'dock,battery,clock' || rc=1
    fi
    expect 'no sky-panel-apply call at start' "$(nlines "$d/apply-genmond.log")" 0 || rc=1

    # --- phase C: appletsrc edits (Plasma edit mode drags an item; a pin/unpin changes the dock launchers)
    echo '--- phase appletsrc: order edit'
    mark appletsrc-order
    atomic_write "$g/plasma-org.kde.plasma.desktop-appletsrc" "$(sed 's/^AppletOrder=100;101;102$/AppletOrder=100;102;101/' "$g/plasma-org.kde.plasma.desktop-appletsrc")"
    sleep 3
    if [[ $want == rust ]]; then expect 'order edit: sky-panel-set not called' "$(nlines "$d/panel-set.log")" 0 || rc=1
    else expect 'order edit: sky-panel-set adopt-order called once with the new order' "$(awk '{ $1=""; print substr($0,2) }' "$d/panel-set.log" 2>/dev/null | tr '\n' '|')" 'adopt-order ids=dock,clock,battery|' || rc=1; fi
    expect 'order edit: no sky-panel-apply call' "$(nlines "$d/apply-genmond.log")" 0 || rc=1
    echo '--- phase appletsrc: pin (dock launchers change)'
    mark appletsrc-pin
    atomic_write "$g/plasma-org.kde.plasma.desktop-appletsrc" "$(sed 's/^launchers=.*$/launchers=applications:a.desktop,applications:b.desktop,applications:c.desktop/' "$g/plasma-org.kde.plasma.desktop-appletsrc")"
    sleep 3
    if [[ $want == rust ]]; then
        expect 'pin: launchers.json still absent' "$([[ -e $g/sky-desktop/launchers.json ]] && echo yes || echo no)" no || rc=1
        expect 'pin: no sky-panel-apply call' "$(nlines "$d/apply-genmond.log")" 0 || rc=1
    else
        expect 'pin: launchers.json mirrors the dock' "$(cat "$g/sky-desktop/launchers.json" 2>/dev/null)" '["applications:a.desktop","applications:b.desktop","applications:c.desktop"]' || rc=1
        expect 'pin: one sky-panel-apply --reconcile call' "$(awk '{ $1=""; print substr($0,2) }' "$d/apply-genmond.log" 2>/dev/null | tr '\n' '|')" '--reconcile|' || rc=1
    fi
    expect 'appletsrc phases: still no Plasma panel' "$(plasma_panels)" 0 || rc=1

    # --- phase B: panel.json edit that changes the declared panel (an item hidden)
    echo '--- phase panel.json: hide the ping item'
    mark panel-json
    a=$(nlines "$d/apply-genmond.log")
    atomic_write "$g/sky-desktop/panel.json" "$(python3 - "$g/sky-desktop/panel.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
for item in d["items"]:
    if item["kind"] == "ping":
        item["visible"] = False
print(json.dumps(d, indent=1))
PY
)"
    sleep 3
    n=$(( $(nlines "$d/apply-genmond.log") - a ))
    if [[ $want == rust ]]; then expect 'panel.json edit: no sky-panel-apply call' "$n" 0 || rc=1
    else expect 'panel.json edit: one sky-panel-apply --reconcile call' "$n" 1 || rc=1; fi
    expect 'wallpaper half after the panel.json edit: fire-dir is (re)published' "$([[ -s $genmon_run/fire-dir ]] && echo yes || echo no)" yes || rc=1
    expect 'panel.json phase: still no Plasma panel' "$(plasma_panels)" 0 || rc=1

    # --- phase A: output hotplug (memory-helper sees the output set change; the wrapper runs the REAL sky-panel-apply with plasma)
    echo '--- phase hotplug: Virtual-1 off and on'
    h=$(nlines "$d/apply-helper.log")
    output_cmd disable Virtual-1 || return 1
    sleep 1
    output_cmd enable Virtual-1 || return 1
    sleep 6
    n=$(( $(nlines "$d/apply-helper.log") - h ))
    if [[ $want == rust ]]; then
        expect 'hotplug: memory-helper called no sky-panel-apply' "$n" 0 || rc=1
        expect 'hotplug: still no Plasma panel' "$(plasma_panels)" 0 || rc=1
        check_outputs backend-rust-after-hotplug false || rc=1       # the Rust panel followed the outputs by itself
        expect 'hotplug: still no Plasma panel (after the Rust panel settled)' "$(plasma_panels)" 0 || rc=1
    else
        expect_ge 'hotplug: memory-helper called sky-panel-apply --reconcile' "$n" 1 || rc=1
        grep -q -- '--reconcile' "$d/apply-helper.log" 2>/dev/null && echo 'OK   hotplug: the call carries --reconcile' || { echo 'FAIL hotplug: no --reconcile argument'; rc=1; }
        for p in $(seq 1 30); do [[ $(plasma_panels) -ge 1 ]] && break; sleep 1; done
        expect_ge 'hotplug: the REAL sky-panel-apply recreated a Plasma panel in the private plasmashell (positive control)' "$(plasma_panels)" 1 || rc=1
    fi
    echo "APPLY_CALLS genmond=$(nlines "$d/apply-genmond.log") helper=$(nlines "$d/apply-helper.log") panel-set=$(nlines "$d/panel-set.log")"
    cat "$d/apply-genmond.log" "$d/apply-helper.log" "$d/panel-set.log" 2>/dev/null | sed 's/^/CALL /'
    kill "$genmond_pid" 2>/dev/null || :
    return "$rc"
}
