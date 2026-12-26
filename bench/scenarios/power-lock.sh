# power-lock (owner 26.12, through setup: a keyboard-lock switch in the power menu, before the touchpad's): the switch is there only
# while $XDG_RUNTIME_DIR/sky-input-lock exists (sky-chords puts it there by rename and removes it when it ends), it is lit while the
# file says `on`, and a press writes the other state to sky-input-lock-request and changes nothing by itself. The scenario plays
# sky-chords with files of the bench's own runtime directory.
# SAFETY: a request in the owner's own runtime directory locks the real keyboard and touchpad. The scenario writes only below
# $PANEL_BENCH_DIR/runtime and checks at the end that the owner's request and state files are as they were. Inside the menu only the
# lock's switch is pressed, and only after two screenshots show that its place changed when the state file came (the modes above it
# run `sudo tlp`: the bench's stand-in, run.sh).
# The switch is the first of the last row: 16 px from the left, 96 x 40, 16 px above the menu's bottom (power_popup/scene.rs).
# The screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-power-lock-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0

source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }

# placed_since <n>: `x y w h` of the last own-menu placed or resized line after log line n (empty if none)
placed_since() {
    ev_since "$1" | grep -aE 'event=own-menu state=(placed|resized)' | tail -1 |
        sed -n 's/.* x=\(-\?[0-9]*\) y=\(-\?[0-9]*\) size=\([0-9]*\)x\([0-9]*\).*/\1 \2 \3 \4/p'
}
# region_differs <a.png> <b.png> <x> <y> <w> <h>: the two screenshots differ inside the rect (exit 0) or not (exit 1)
region_differs() {
    python3 - "$@" <<'EOF'
import sys
from PIL import Image, ImageChops
a, b = Image.open(sys.argv[1]).convert("RGB"), Image.open(sys.argv[2]).convert("RGB")
x, y, w, h = (int(v) for v in sys.argv[3:7])
box = (x, y, x + w, y + h)
diff = ImageChops.difference(a.crop(box), b.crop(box)).getbbox()
print(f"     region {box} diff-bbox={diff}")
sys.exit(0 if diff else 1)
EOF
}

run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n kind px py p wx=0 wy=0 ww=0 wh=0 h0=0 bx by cx cy before after d=$PANEL_BENCH_DIR
    local out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-power-lock-out} state=$XDG_RUNTIME_DIR/sky-input-lock req=$XDG_RUNTIME_DIR/sky-input-lock-request
    local owner_dir; owner_dir=/run/user/$(id -u)
    mkdir -p "$out"
    [[ $XDG_RUNTIME_DIR == "$d/runtime" ]] || { echo "FAIL the bench has no runtime directory of its own ($XDG_RUNTIME_DIR)"; return 1; }
    owner_files() { stat -c '%Y %s' "$owner_dir/sky-input-lock-request" 2>/dev/null || echo none; cat "$owner_dir/sky-input-lock" 2>/dev/null || echo none; }
    # says <word>: the lock's state as sky-chords writes it (a rename over the file)
    says() { printf '%s\n' "$1" >"$state.new" && mv -f "$state.new" "$state"; sleep 1; }
    item_click() { echo "CLICK battery item at ($px,$py)"; finput move "$px" "$py"; finput left "$px" "$py"; sleep 1.5; }
    # asked <word> <label>: the request file holds the word, the state file still says what sky-chords said
    asked() {
        if wait_until 5 test -f "$req" && [[ $(cat "$req") == "$1" ]]; then echo "OK   $2: the request says $1"
        else echo "FAIL $2: want $1 in the request, got '$(cat "$req" 2>/dev/null || echo 'no file')'"; return 1; fi
    }
    before=$(owner_files)

    read -r kind px py <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^battery ' | head -1)"
    if [[ $kind == battery && $px =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   battery item at $px,$py"; else echo 'FAIL no battery area found'; return 1; fi

    echo 'STEP 1: no state file: the power menu has no lock switch'
    rm -f "$state" "$req"; sleep 1
    n=$(log_n); item_click
    expect_ev "$n" 'event=own-menu state=placed' 1 'step 1: the power menu is placed' || rc=1
    p=$(placed_since "$n"); read -r wx wy ww h0 <<<"${p:-0 0 0 0}"
    echo "     menu ($wx,$wy) ${ww}x$h0"
    shotm lock-0-none
    item_click

    echo 'STEP 2: the state file comes (off) while the panel runs: the switch is in the menu, unlit'
    says off
    n=$(log_n); item_click
    p=$(placed_since "$n"); read -r wx wy ww wh <<<"${p:-0 0 0 0}"
    echo "     menu ($wx,$wy) ${ww}x$wh"
    if (( ww > 0 && wh >= h0 )); then echo "OK   step 2: the menu is placed, $wh high (was $h0)"; else echo "FAIL step 2: no menu or a lower one ($wh, was $h0)"; rc=1; fi
    bx=$(( wx + 16 )); by=$(( wy + wh - 56 )); cx=$(( bx + 48 )); cy=$(( by + 20 ))
    shotm lock-1-off
    if (( ww > 0 )) && region_differs "$d/lock-0-none.png" "$d/lock-1-off.png" "$bx" "$by" 96 40; then echo 'OK   step 2: the place of the switch changed'
    else
        echo 'FAIL step 2: the place of the switch did not change: nothing is pressed'
        cp -f "$d"/lock-*.png "$out"/ 2>/dev/null; item_click; return 1
    fi

    echo 'STEP 3: a press asks for the lock and changes nothing by itself'
    echo "CLICK lock switch at ($cx,$cy)"; finput move "$cx" "$cy"; finput left "$cx" "$cy"
    asked on 'step 3' || rc=1
    if [[ $(cat "$state") == off ]]; then echo 'OK   step 3: the state file still says off'; else echo 'FAIL step 3: the panel wrote the state file'; rc=1; fi
    sleep 1; shotm lock-2-asked

    echo 'STEP 4: sky-chords says on: the switch is lit'
    says on
    shotm lock-3-on
    if region_differs "$d/lock-2-asked.png" "$d/lock-3-on.png" "$bx" "$by" 96 40; then echo 'OK   step 4: the switch changed its look'; else echo 'FAIL step 4: the switch looks as before'; rc=1; fi

    echo 'STEP 5: a press on the lit switch asks for the unlock'
    rm -f "$req"
    echo "CLICK lock switch at ($cx,$cy)"; finput left "$cx" "$cy"
    asked off 'step 5' || rc=1

    echo 'STEP 6: the state file goes (sky-chords ended): the switch goes with it'
    rm -f "$state" "$req"; sleep 1
    shotm lock-4-gone
    if region_differs "$d/lock-3-on.png" "$d/lock-4-gone.png" "$bx" "$by" 96 40; then echo 'OK   step 6: the switch is gone'; else echo 'FAIL step 6: the switch is still there'; rc=1; fi
    item_click

    after=$(owner_files)
    if [[ $before == "$after" ]]; then echo 'OK   the request and state files of the owner are as they were'; else echo "FAIL the files of the owner changed: '$before' -> '$after'"; rc=1; fi
    cp -f "$d"/lock-*.png "$out"/ 2>/dev/null
    return "$rc"
}
