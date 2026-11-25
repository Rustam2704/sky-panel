# dock-dnd (setup-83 DND): a file dragged from another program over a dock slot brings that slot's window to the front after 250 ms
# (the stock task manager's activationTimer, MouseHandler.qml), the dock refuses the drop. Real drags: lib/dnd-source.py (GTK 3 drag
# source, app_id rust-bench-drag) and lib/fake-drag.c (press, move, hold, move away, release). A: a pass over the slot shorter than the
# delay activates nothing. B: a stay of 800 ms activates the pinned qml6 window behind (journal line + KWin's active window and stacking
# order before / after). C: the wire: every offer the panel saw was refused (accept with no mime type, set_actions 0 0).
# Own launchers.json (P167): the pinned launcher runs `true`, nothing real starts.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
APP=org.qt-project.qml6
P=rust-bench-pin
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications"
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    printf '[Desktop Entry]\nType=Application\nName=Bench Pin\nIcon=application-x-executable\nExec=true\nStartupWMClass=%s\n' "$APP" >"$apps/$P.desktop"
    printf '%s\n' "[\"applications:$P.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
}
active_caption() { kwin_print "active-$1" 'var w = workspace.activeWindow; print("@TAG@ " + (w ? w.caption : "none"))'; }
stacking() {
    kwin_print "stack-$1" 'var s = workspace.stackingOrder; var r = [];
for (var i = 0; i < s.length; i++) { if (s[i].caption.indexOf("rust-bench") == 0) r.push(s[i].caption) }
print("@TAG@ " + r.join(","))'
}
geometry_of() {
    kwin_print "geom-$1" 'var ws = workspace.windowList(); var r = "none";
for (var i = 0; i < ws.length; i++) { var g = ws[i].frameGeometry; if (ws[i].caption == "'"$1"'") r = Math.round(g.x + g.width / 2) + " " + Math.round(g.y + g.height / 2) }
print("@TAG@ " + r)'
}
run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n slot sx sy cx cy before after src_pid
    gcc -O1 -Wall -I"$PANEL_BENCH_DIR/bin" -o "$PANEL_BENCH_DIR/bin/fake-drag" "$here/lib/fake-drag.c" "$PANEL_BENCH_DIR/bin/fake-input-protocol.c" \
        $(pkg-config --cflags --libs wayland-client) || { echo 'FAIL: fake-drag did not build'; return 1; }
    fdrag() { mark "drag $*"; "$PANEL_BENCH_DIR/bin/fake-drag" "$@" >>"$PANEL_BENCH_DIR/fake-input.log" 2>&1 || echo "FAKE_DRAG_FAILED $*"; }

    echo 'STEP 1: the target window (pinned qml6) and the drag source window in front of it'
    start_window rust-bench-target
    GDK_BACKEND=wayland python3 -I "$here/lib/dnd-source.py" rust-bench-drag >"$PANEL_BENCH_DIR/dnd-source.log" 2>&1 &
    src_pid=$!
    sleep 3
    read -r cx cy <<<"$(geometry_of rust-bench-drag)"
    [[ $cx =~ ^-?[0-9]+$ && $cy =~ ^-?[0-9]+$ ]] || { echo "FAIL step 1: no drag source window ($cx $cy)"; return 1; }
    local line; line=$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^dock-' | tail -1)
    read -r slot sx sy <<<"$line"
    [[ $slot == dock-* ]] || { echo 'FAIL step 1: no dock area'; python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0; return 1; }
    echo "OK   step 1: source centre $cx,$cy; slot $slot at $sx,$sy; dock areas: $(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep -c '^dock-')"
    before=$(active_caption a0); echo "INFO active before: $before; stacking: $(stacking s0)"
    [[ $before == rust-bench-drag ]] || { echo "FAIL step 1: the drag source is not the active window ($before)"; rc=1; }

    echo 'STEP 2: a pass over the slot without a stay activates nothing'
    n=$(log_n); fdrag "$cx" "$cy" "$sx" "$sy" 0 700 600; sleep 1.5
    expect_ev "$n" 'event=dock-drag-hover ' 0 'step 2: no activation timer fired' || rc=1
    after=$(active_caption a1)
    [[ $after == rust-bench-drag ]] && echo "OK   step 2: active stays $after" || { echo "FAIL step 2: active became $after"; rc=1; }
    echo "INFO source log: $(tr '\n' ' ' <"$PANEL_BENCH_DIR/dnd-source.log")"
    # the drag source has to be in front again for step 3 (the release may have landed anywhere)
    kwin_print raise 'var ws = workspace.windowList(); for (var i = 0; i < ws.length; i++) if (ws[i].caption == "rust-bench-drag") workspace.activeWindow = ws[i]; print("@TAG@ ok")' >/dev/null
    sleep .5; read -r cx cy <<<"$(geometry_of rust-bench-drag)"
    before=$(active_caption a2); echo "INFO active before step 3: $before; stacking: $(stacking s2)"

    echo 'STEP 3: a stay of 800 ms over the slot activates the window behind'
    n=$(log_n); fdrag "$cx" "$cy" "$sx" "$sy" 800 700 600; sleep 1.5
    expect_ev "$n" 'event=dock-drag-hover .*activate=true' 1 'step 3: the timer fired once with an activation' || rc=1
    expect_ev "$n" 'event=dock-request action=activate ' 1 'step 3: the click path activated one window' || rc=1
    after=$(active_caption a3); echo "INFO stacking after: $(stacking s3)"
    [[ $after == rust-bench-target ]] && echo "OK   step 3: active became $after (was $before)" || { echo "FAIL step 3: active is $after (was $before)"; rc=1; }
    ev_since "$n" | grep -aE 'dock-drag|dock-request|dock-win' | sed 's/^/     /' | head -12
    echo "INFO source log: $(tr '\n' ' ' <"$PANEL_BENCH_DIR/dnd-source.log")"

    echo 'STEP 4: the wire: the panel refused every offer'
    local acc refused actions
    acc=$(grep -aEc 'wl_data_offer[@#][0-9]+\.accept\(' "$PANEL_WIRE" || :)
    refused=$(grep -aEc 'wl_data_offer[@#][0-9]+\.accept\([0-9]+, (nil|NULL|null|None)\)' "$PANEL_WIRE" || :)
    actions=$(grep -aE 'wl_data_offer[@#][0-9]+\.set_actions\(' "$PANEL_WIRE" | grep -avEc 'set_actions\(0, 0\)' || :)
    grep -aE 'wl_data_offer[@#][0-9]+\.(accept|set_actions)\(|wl_data_device[@#][0-9]+\.(enter|leave|drop)' "$PANEL_WIRE" | head -8 | sed 's/^/     /'
    if (( acc >= 2 && acc == refused && actions == 0 )); then echo "OK   step 4: $acc offers, all refused, no action offered"; else
        echo "FAIL step 4: accept=$acc refused=$refused non-zero set_actions=$actions"; rc=1; fi
    kill "$src_pid" 2>/dev/null || :
    return "$rc"
}
