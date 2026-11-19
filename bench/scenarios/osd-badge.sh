# osd-badge (OSD-P section 8): the keyboard-layout badge is a layer surface of the Rust panel (translation of sky-osd).
# A rename of $XDG_RUNTIME_DIR/sky-layout shows the badge (namespace sky-osd, overlay layer 3, 147x94, exclusive zone -1, keyboard
# interactivity 0, empty input region, centred on the output); the token of sky-layout-armed written to sky-layout-input hides it;
# SKY_OSD_HIDE_MS=4000 hides it by the timer; the same name twice is no news; a new name while visible repaints and restarts the timer;
# sky-genmon/active-screen moves a visible badge to that output, an unknown name to the main panel's output; one KWin layout switch
# (bench KWin given us,ru,ua through the PRIVATE kxkbrc) shows one badge.
# SAFETY: the first assertion is that XDG_RUNTIME_DIR (of this script AND of the panel process) is the bench's private
# /tmp/panel-rust-bench-*/runtime: the files sky-layout*, sky-genmon/active-screen are written only there (on the live runtime directory
# they would reach the live sky-osd and the root daemon sky-chords). switchToNextLayout goes only to the private bus (/tmp address).
# Crops go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-osd-out).
SCENARIO_OUTPUTS=2 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
export SKY_OSD_HIDE_MS=${OSD_BENCH_HIDE_MS:-4000}

source "$here/lib/fakes.sh"
osd_prepare() {   # outside the bench, before KWin starts: the PRIVATE kxkbrc gives the bench KWin three layouts
    scene_fakes
    printf '[Layout]\nDisplayNames=,,\nLayoutList=us,ru,ua\nUse=true\n' >"$XDG_CONFIG_HOME/kxkbrc"
}
scenario_prepare() { osd_prepare; }

# osd_private: the first assertion of every osd scenario (no file is written before it holds)
osd_private() {
    local penv
    case ${XDG_RUNTIME_DIR:-} in /tmp/panel-rust-bench-*/runtime) ;; *) echo "FAIL SAFETY: XDG_RUNTIME_DIR='${XDG_RUNTIME_DIR:-}' is not the bench's private directory"; return 1;; esac
    [[ $XDG_RUNTIME_DIR != /run/user/* ]] || { echo 'FAIL SAFETY: live runtime directory'; return 1; }
    penv=$(tr '\0' '\n' <"/proc/$panel_pid/environ" 2>/dev/null | sed -n 's/^XDG_RUNTIME_DIR=//p')
    [[ $penv == "$XDG_RUNTIME_DIR" ]] || { echo "FAIL SAFETY: the panel's XDG_RUNTIME_DIR is '$penv', not '$XDG_RUNTIME_DIR'"; return 1; }
    case ${DBUS_SESSION_BUS_ADDRESS:-} in unix:path=/tmp/*) ;; *) echo 'FAIL SAFETY: not the private bus'; return 1;; esac
    echo "OK   safety: XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR (script and panel), bus $DBUS_SESSION_BUS_ADDRESS"
    OSD_RUN=$XDG_RUNTIME_DIR
}
# put <dir> <relative name> <content>: write <name>.tmp and rename it (the way sky-chords writes), only under the private runtime dir
put() {
    case $1 in "$OSD_RUN"|"$OSD_RUN"/*) ;; *) echo "FAIL SAFETY: refusing to write outside $OSD_RUN: $1"; return 1;; esac
    mkdir -p "$(dirname "$1/$2")"
    printf '%b' "$3" >"$1/$2.tmp" && mv -f "$1/$2.tmp" "$1/$2"
    mark "put $2 $(printf '%b' "$3" | tr '\n' '|')"
}
# wait_ev <n> <ERE> <seconds>: poll the panel log until an event line after n matches; prints the epoch it was seen (empty if not)
wait_ev() {
    local end i
    end=$(( $(date +%s%N) + ${3%.*} * 1000000000 + 500000000 ))
    while (( $(date +%s%N) < end )); do
        if ev_since "$1" | grep -aqE -- "$2"; then date +%s.%N; return 0; fi
        sleep 0.05
    done
    return 1
}
# osd_trace <n>: the sky-osd layer surfaces created after log line n, one line each (trace of the panel's WAYLAND_DEBUG)
osd_trace() {
    python3 - "$here/lib" "$PANEL_WIRE" "$1" <<'EOF'
import re, sys
sys.path.insert(0, sys.argv[1])
import mergelog
path, start = sys.argv[2], int(sys.argv[3])
req = re.compile(r'(->|<-)\s*(?:\{[^}]*\}\s*)?([A-Za-z_0-9]+)[#@](\d+)\.([a-z_0-9]+),?\s*\((.*)\)\s*$')
names, regions, live, recs, layers, xdg = {}, {}, {}, [], {}, {}
def text(a):
    q = re.search(r'"([^"]*)"', a)
    return q.group(1) if q else a.strip()
for ln, line in enumerate(open(path, errors='replace'), 1):
    m = req.search(line)
    if not m:
        continue
    d, iface, oid, meth, args = m.group(1), m.group(2), int(m.group(3)), m.group(4), m.group(5)
    if iface == 'wl_output' and meth == 'name' and d == '<-':
        names[oid] = text(args)
    if iface == 'zxdg_output_v1' and meth == 'name' and d == '<-' and oid in xdg:
        names[xdg[oid]] = text(args)
    if meth == 'get_xdg_output' and d == '->':
        ids = re.findall(r'(?:zxdg_output_v1|wl_output)[#@](\d+)', args)
        if len(ids) == 2: xdg[int(ids[0])] = int(ids[1])
    if d != '->':
        continue
    if meth == 'create_region':
        r = re.search(r'wl_region[#@](\d+)', args)
        if r: regions[int(r.group(1))] = 'empty'
    elif iface == 'wl_region' and meth == 'add':
        regions[oid] = 'nonempty'
    elif meth == 'get_layer_surface' and '"sky-osd"' in args and mergelog.stamp(line) is not None and mergelog.distance(mergelog.stamp(line), start % mergelog.MOD) > 0:
        lid = int(re.search(r'zwlr_layer_surface_v1[#@](\d+)', args).group(1))
        sid = int(re.search(r'wl_surface[#@](\d+)', args).group(1))
        o = re.search(r'wl_output[#@](\d+)', args)
        layer = re.findall(r',\s*(\d+)\s*,\s*(?:Some\()?"sky-osd"', args)
        rec = {'line': ln, 'obj': lid, 'surface': sid, 'out': names.get(int(o.group(1)), 'wl_output#' + o.group(1)) if o else 'none',
               'layer': layer[0] if layer else '?', 'size': 'unset', 'excl': 'unset', 'kbd': 'unset', 'input': 'unset', 'destroyed': 'no'}
        recs.append(rec); layers[lid] = rec; live[sid] = rec
    elif iface == 'zwlr_layer_surface_v1' and oid in layers:
        rec = layers[oid]
        if meth == 'set_size': rec['size'] = 'x'.join(re.findall(r'-?\d+', args))
        elif meth == 'set_exclusive_zone': rec['excl'] = args.strip()
        elif meth == 'set_keyboard_interactivity': rec['kbd'] = args.strip()
        elif meth == 'destroy': rec['destroyed'] = 'yes'; del layers[oid]
    elif iface == 'wl_surface' and meth == 'set_input_region' and oid in live:
        r = re.search(r'wl_region[#@](\d+)', args)
        live[oid]['input'] = regions.get(int(r.group(1)), '?') if r else 'none(all)'
    elif iface == 'wl_surface' and meth == 'destroy':
        live.pop(oid, None)
for r in recs:
    print('OSDSURF ' + ' '.join(f'{k}={r[k]}' for k in ('line', 'obj', 'out', 'layer', 'size', 'excl', 'kbd', 'input', 'destroyed')))
EOF
}
# shot_full <name>: a screenshot of all outputs into the run dir
shot_full() { timeout 25 spectacle -b -n -f -o "$PANEL_BENCH_DIR/$1.png" >>"$PANEL_BENCH_DIR/shot.log" 2>&1 || echo "SHOT_FAILED $1"; mark "shot $1"; }
# badge_box <base.png> <shot.png> <output> <crop.png>: the badge's box = bbox of the difference inside the central 600x400 of the output
# (the panel's clock ticks elsewhere); prints `BOX x y w h off_x off_y` (off = box centre - output centre) and two samples:
# `PIX inside=(r,g,b) white=(r,g,b)`, inside = box-relative (20,47) (padding, no ink), beside = 10 px left of the box, same row
badge_box() {
    kscreen-doctor -j >"$PANEL_BENCH_DIR/kscreen.json" 2>/dev/null
    python3 - "$@" "$PANEL_BENCH_DIR/kscreen.json" <<'EOF'
import json, sys
from PIL import Image, ImageChops
base, shot, name, crop, ks = sys.argv[1:6]
outs = {o['name']: o for o in json.load(open(ks))['outputs'] if o.get('enabled')}
a, b = Image.open(base).convert('RGB'), Image.open(shot).convert('RGB')
x0 = min(o['pos']['x'] for o in outs.values()); y0 = min(o['pos']['y'] for o in outs.values())
o = outs[name]
w, h = o['size']['width'] / o.get('scale', 1), o['size']['height'] / o.get('scale', 1)
cx, cy = o['pos']['x'] - x0 + w / 2, o['pos']['y'] - y0 + h / 2
reg = (int(cx - 300), int(cy - 200), int(cx + 300), int(cy + 200))
bb = ImageChops.difference(a.crop(reg), b.crop(reg)).getbbox()
if not bb:
    print('BOX none'); sys.exit(1)
bx, by, ex, ey = reg[0] + bb[0], reg[1] + bb[1], reg[0] + bb[2], reg[1] + bb[3]
print(f'BOX {bx} {by} {ex - bx} {ey - by} {(bx + ex) / 2 - cx:+.1f} {(by + ey) / 2 - cy:+.1f}')
b.crop((bx - 8, by - 8, ex + 8, ey + 8)).save(crop)
print(f'PIX inside={b.getpixel((bx + 20, by + 47))} white={b.getpixel((bx - 10, by + 47))}')
EOF
}

osd_steps() {   # the steps of part A; rc in $rc
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local n t0 t1 dt line box names second out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-osd-out} token
    mkdir -p "$out"
    penv=$(tr '\0' '\n' <"/proc/$panel_pid/environ" | grep '^SKY_OSD_HIDE_MS=' || :)
    [[ $penv == "SKY_OSD_HIDE_MS=$SKY_OSD_HIDE_MS" ]] && echo "OK   panel environment $penv" || { echo "FAIL panel environment SKY_OSD_HIDE_MS: '$penv'"; rc=1; }
    names=$(enabled_names); echo "     outputs: $names"
    grep -a 'event=panel-add' "$PANEL_LOG" | sed 's/^/     /' | head -4

    echo 'STEP 1: sky-layout = 1/RU (tmp + rename) -> show RU; the layer surface; the badge centred on the output'
    shot_full osd-0-base
    n=$(log_n); wire_from=$(date +%s%6N); put "$OSD_RUN" sky-layout '1\nRU\n'
    wait_ev "$n" 'event=osd state=show name=RU' 3 >/dev/null; sleep 0.5
    expect_ev "$n" 'event=osd state=show name=RU .*size=147x94' 1 'step 1: show RU, 147x94' || rc=1
    ev_since "$n" | grep -a 'event=osd' | sed 's/^/     /'
    line=$(osd_trace "$wire_from" | tail -1); echo "     $line"
    if [[ $line == *"layer=3 size=147x94 excl=-1"* && $line =~ kbd=(0|unset) && $line == *"input=empty"* ]]; then
        echo "OK   step 1: sky-osd on layer 3, set_size(147, 94), set_exclusive_zone(-1), keyboard interactivity ${BASH_REMATCH[1]}, empty input region"
    else echo 'FAIL step 1: the sky-osd layer surface requests differ'; rc=1; fi
    OSD_MAIN_OUT=$(sed -n 's/.* out=\([^ ]*\) .*/\1/p' <<<"$line")
    shot_full osd-1-RU
    box=$(badge_box "$PANEL_BENCH_DIR/osd-0-base.png" "$PANEL_BENCH_DIR/osd-1-RU.png" Virtual-0 "$out/osd-RU.png" || :); sed 's/^/     /' <<<"$box"
    if [[ $box =~ BOX\ [0-9]+\ [0-9]+\ 147\ 94\ ([-+][0-9.]+)\ ([-+][0-9.]+) ]] && awk -v a="${BASH_REMATCH[1]}" -v b="${BASH_REMATCH[2]}" 'BEGIN { exit !(a*a <= 1 && b*b <= 1) }'; then
        echo "OK   step 1: the badge on screen is 147x94, centred on Virtual-0 (crop $out/osd-RU.png)"
    else echo 'FAIL step 1: no 147x94 badge centred on Virtual-0 in the screenshot'; rc=1; fi

    echo 'STEP 2: the token of sky-layout-armed -> sky-layout-input -> hide reason=input, the layer surface destroyed'
    token=$(cat "$OSD_RUN/sky-layout-armed" 2>/dev/null || :)
    if [[ $(printf '%s|' "$token") =~ ^[0-9a-f]{16}\|$ ]] && [[ $(od -An -c "$OSD_RUN/sky-layout-armed" | tr -d ' ') == *'\n' ]]; then
        echo "OK   step 2: sky-layout-armed = '$token' + newline"
    else echo "FAIL step 2: sky-layout-armed is '$(od -An -c "$OSD_RUN/sky-layout-armed" 2>&1 | tr -s ' ')'"; rc=1; fi
    n=$(log_n); wire_from=$(date +%s%6N); put "$OSD_RUN" sky-layout-input "$token\n"
    wait_ev "$n" 'event=osd state=hide' 3 >/dev/null; sleep 0.3
    expect_ev "$n" 'event=osd state=hide reason=input' 1 'step 2: hide reason=input' || rc=1
    if grep -aqE "zwlr_layer_surface_v1[#@]$(sed -n 's/.* obj=\([0-9]*\) .*/\1/p' <<<"$line")\.destroy\(" < <(python3 "$here/lib/mergelog.py" "$PANEL_LOG" "$PANEL_WIRE" --after-us "$wire_from"); then
        echo 'OK   step 2: zwlr_layer_surface_v1.destroy of the badge'
    else echo 'FAIL step 2: no destroy of the badge layer surface'; rc=1; fi

    echo 'STEP 3: 2/UA -> show UA; no input -> hide reason=timer ~4 s later; 2/UA again -> no show'
    n=$(log_n); wire_from=$(date +%s%6N); put "$OSD_RUN" sky-layout '2\nUA\n'
    t0=$(wait_ev "$n" 'event=osd state=show name=UA' 3 || :)
    t1=$(wait_ev "$n" 'event=osd state=hide reason=timer' 7 || :)
    expect_ev "$n" 'event=osd state=show name=UA' 1 'step 3: show UA' || rc=1
    expect_ev "$n" 'event=osd state=hide reason=timer' 1 'step 3: hide reason=timer' || rc=1
    if [[ -n $t0 && -n $t1 ]]; then
        dt=$(awk -v a="$t0" -v b="$t1" 'BEGIN { printf "%.2f", b - a }')
        if awk -v d="$dt" 'BEGIN { exit !(d >= 3.5 && d <= 5) }'; then echo "OK   step 3: show -> timer hide $dt s"; else echo "FAIL step 3: show -> timer hide $dt s (want 3.5-5)"; rc=1; fi
    fi
    n=$(log_n); wire_from=$(date +%s%6N); put "$OSD_RUN" sky-layout '2\nUA\n'; sleep 1
    expect_ev "$n" 'event=osd state=show' 0 'step 3: the same name again shows nothing' || rc=1

    echo 'STEP 4: 0/EN -> show; while visible 1/RU -> the badge shows RU, the hide time restarts'
    n=$(log_n); wire_from=$(date +%s%6N); put "$OSD_RUN" sky-layout '0\nEN\n'
    t0=$(wait_ev "$n" 'event=osd state=show name=EN' 3 || :); sleep 2
    local n2; n2=$(log_n); wire_from2=$(date +%s%6N); put "$OSD_RUN" sky-layout '1\nRU\n'
    t1=$(wait_ev "$n2" 'event=osd state=show name=RU' 3 || :)
    expect_ev "$n" 'event=osd state=show name=EN' 1 'step 4: show EN' || rc=1
    expect_ev "$n2" 'event=osd state=show name=RU' 1 'step 4: show RU while EN is visible' || rc=1
    expect_ev "$n2" 'event=osd state=hide' 0 'step 4: no hide between EN and RU' || rc=1
    local t2; t2=$(wait_ev "$n2" 'event=osd state=hide reason=timer' 7 || :)
    ev_since "$n" | grep -a 'event=osd' | sed 's/^/     /'
    osd_trace "$wire_from" | sed 's/^/     /'
    case $(osd_trace "$wire_from" | grep -c OSDSURF) in
        1) echo 'OK   step 4: one layer surface for EN and RU (repainted in place, not re-created)';;
        2) echo 'OK   step 4: RU re-created the layer surface (two get_layer_surface)';;
        *) echo "FAIL step 4: $(osd_trace "$wire_from" | grep -c OSDSURF) sky-osd layer surfaces for EN+RU"; rc=1;;
    esac
    if [[ -n $t1 && -n $t2 ]]; then
        dt=$(awk -v a="$t1" -v b="$t2" 'BEGIN { printf "%.2f", b - a }')
        echo "     EN show -> RU show $(awk -v a="$t0" -v b="$t1" 'BEGIN { printf "%.2f", b - a }') s; RU show -> timer hide $dt s"
        if awk -v d="$dt" 'BEGIN { exit !(d >= 3.5 && d <= 5) }'; then echo "OK   step 4: the timer restarted at RU ($dt s)"; else echo "FAIL step 4: RU -> hide $dt s"; rc=1; fi
    else echo 'FAIL step 4: no timer hide after RU'; rc=1; fi

    echo 'STEP 5: active-screen moves a visible badge (second output), an unknown name -> the main output'
    second=$(tr ' ' '\n' <<<"$names" | grep -vx Virtual-0 | head -1)
    if [[ -z $second ]]; then echo 'NOT RUN step 5: one output only'; rc=1; else
        n=$(log_n); wire_from=$(date +%s%6N); put "$OSD_RUN" sky-layout '2\nUA\n'
        wait_ev "$n" 'event=osd state=show name=UA' 3 >/dev/null; sleep 0.3
        n2=$(log_n); wire_from2=$(date +%s%6N); put "$OSD_RUN" sky-genmon/active-screen "$second\n"
        wait_ev "$n2" 'event=osd state=move' 2 >/dev/null; sleep 0.3
        expect_ev "$n2" "event=osd state=move output=$second" 1 "step 5: move to $second" || rc=1
        line=$(osd_trace "$wire_from2" | tail -1); echo "     $line"
        if [[ $line == *" out=$second "* ]]; then echo "OK   step 5: a new get_layer_surface on $second"
        else echo "FAIL step 5: no new sky-osd layer surface on $second"; rc=1; fi
        n2=$(log_n); wire_from2=$(date +%s%6N); put "$OSD_RUN" sky-genmon/active-screen 'Nowhere-9\n'
        wait_ev "$n2" 'event=osd state=move' 2 >/dev/null; sleep 0.3
        expect_ev "$n2" 'event=osd state=move output=Virtual-0' 1 'step 5: an unknown name -> the main output Virtual-0' || rc=1
        line=$(osd_trace "$wire_from2" | tail -1); echo "     $line"
        if [[ $line == *" out=$OSD_MAIN_OUT "* || $line == *" out=Virtual-0 "* ]]; then echo "OK   step 5: a new get_layer_surface on the main output ($OSD_MAIN_OUT)"
        else echo 'FAIL step 5: no new sky-osd layer surface on the main output'; rc=1; fi
        ev_since "$n" | grep -a 'event=osd' | sed 's/^/     /'
        wait_ev "$n" 'event=osd state=hide' 6 >/dev/null || :
        put "$OSD_RUN" sky-genmon/active-screen '\n'
    fi

    echo 'STEP 6: one KWin layout switch (private bus) -> one show'
    local list; list=$(timeout 3 qdbus6 --literal org.kde.keyboard /Layouts org.kde.KeyboardLayouts.getLayoutsList 2>&1 || :)
    echo "     bench KWin layouts: $(tr '\n' ' ' <<<"$list")"
    if [[ $(grep -oiwE 'us|ru|ua' <<<"$list" | sort -u | wc -l) -ge 2 ]]; then
        echo "     layout before: $(timeout 3 qdbus6 org.kde.keyboard /Layouts org.kde.KeyboardLayouts.getLayout 2>&1)"
        n=$(log_n); wire_from=$(date +%s%6N); mark 'switchToNextLayout'
        timeout 3 qdbus6 org.kde.keyboard /Layouts org.kde.KeyboardLayouts.switchToNextLayout >/dev/null 2>&1 || echo '     switchToNextLayout call failed'
        sleep 1.5
        echo "     layout after: $(timeout 3 qdbus6 org.kde.keyboard /Layouts org.kde.KeyboardLayouts.getLayout 2>&1)"
        expect_ev "$n" 'event=osd state=show' 1 'step 6: one switch -> one show' || rc=1
        ev_since "$n" | grep -a 'event=osd' | sed 's/^/     /'
    else echo 'NOT RUN step 6: the bench KWin has fewer than two layouts'; rc=1; fi
}

run_scenario() {
    osd_private || return 1
    need_panel || return $?
    local rc=0
    osd_steps
    return "$rc"
}
