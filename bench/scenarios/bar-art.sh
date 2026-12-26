# bar-art: pictures of the collection in the place of the drawn icons (src/items/art.rs). The power button wears a folder of the person's
# own (eight plain colours that turn under the pointer), the battery a built-in one.
#   1. at rest the button is its `rest.png`;
#   2. the pointer over it: screenshots a moment apart show different ones of `lit-1.png` ... `lit-8.png` (the item's timer starts with the
#      pointer, not with the next fact of another item);
#   3. the pointer away: `rest.png` again;
#   4. `picture` taken out of panel.json while the panel runs: the drawn icon is back.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; }
write_panel() {   # write_panel <picture of the power button> <picture of the battery>
    python3 - "$XDG_CONFIG_HOME/sky-desktop/panel.json" "$1" "$2" <<'PY'
import json, os, sys
out, power, battery = sys.argv[1:]
def b(kind, **more): return {"kind": kind, "visible": True, "gap": 12, "scale": 1.0, "color": None, "font": None, **more}
json.dump({"items": [b("apple"), b("battery", picture=battery), b("clock"), b("power", picture=power)]}, open(out + ".new", "w"))
os.replace(out + ".new", out)
PY
}
scenario_pre_panel() {
    mkdir -p "$XDG_CONFIG_HOME/sky-desktop" "$XDG_DATA_HOME/sky-panel/bar/power/turn"
    python3 - "$XDG_DATA_HOME/sky-panel/bar/power/turn" <<'PY'
import json, sys
from PIL import Image
d = sys.argv[1]
json.dump({"for": "power", "how": "button", "height": 60, "animate": {"lit": {"frames": 8, "ms": 80}}}, open(d + "/icon.json", "w"))
Image.new("RGBA", (60, 60), (0, 0, 250, 255)).save(d + "/rest.png")
for i in range(8): Image.new("RGBA", (60, 60), (250, 20 + 30 * i, 0, 255)).save(f"{d}/lit-{i + 1}.png")
PY
    write_panel turn relics
    printf '[]\n' >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"; source "$here/lib/popup.sh"
    local rc=0 x y i n seen=()
    sleep "${PANEL_RUST_SCENE_SETTLE:-4}"
    if grep -a 'event=bar-art' "$PANEL_LOG"; then echo 'FAIL: a picture was refused'; return 1; fi
    read -r _ x y <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^power ')"
    [[ -n $x ]] || { echo 'FAIL: no power item in the hit table'; return 1; }
    pixel() {   # pixel <name>: the colour in the middle of the power button, r,g,b
        shotm "$1" >/dev/null
        python3 - "$PANEL_BENCH_DIR/$1.png" "$x" "$y" <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB"); k = im.width / (2880 / 1.4)
print(*im.getpixel((int(float(sys.argv[2]) * k), int(float(sys.argv[3]) * k))), sep=",")
PY
    }
    is_rest() { local r g b; IFS=, read -r r g b <<<"$1"; (( r < 30 && g < 30 && b > 120 )); }
    is_lit() { local r g b; IFS=, read -r r g b <<<"$1"; (( r > 230 && b < 30 )); }
    local p; p=$(pixel rest); if is_rest "$p"; then echo "OK   at rest: rest.png ($p)"; else echo "FAIL: at rest the button is $p"; rc=1; fi
    n=$(log_n); "$BENCH_FAKE" hold "$x" "$y" 16000 >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 & local holder=$!
    wait_ev "$n" "event=hover item=power state=enter" 1 8 || { echo "FAIL: the pointer did not reach the button"; rc=1; }
    sleep .3
    for i in 1 2 3 4; do p=$(pixel "turn-$i"); is_lit "$p" || { echo "FAIL: under the pointer the button is $p"; rc=1; }; seen+=("$p"); done
    n=$(printf '%s\n' "${seen[@]}" | sort -u | wc -l)
    if (( n > 1 )); then echo "OK   it turns under the pointer: ${seen[*]}"; else echo "FAIL: four screenshots show one picture: ${seen[*]}"; rc=1; fi
    wait "$holder"; sleep 1
    p=$(pixel away); if is_rest "$p"; then echo "OK   the pointer is away: rest.png again ($p)"; else echo "FAIL: after the pointer left the button is $p"; rc=1; fi
    n=$(log_n); write_panel drawn drawn
    wait_ev "$n" "event=settings-applied " 1 10 || { echo "FAIL: the panel did not take the setting"; rc=1; }
    sleep .5
    p=$(pixel drawn); if is_rest "$p"; then echo "FAIL: the drawn icon did not come back ($p)"; rc=1; else echo "OK   without a picture the drawn icon is back ($p)"; fi
    return $rc
}
