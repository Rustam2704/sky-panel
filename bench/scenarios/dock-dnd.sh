# dock-dnd (setup-83 DND): a file dragged from another program over a dock slot brings that slot's window to the front after 250 ms
# (the stock task manager's activationTimer, MouseHandler.qml), the dock refuses the drop. Real drags: lib/dnd-source.py (GTK 3 drag
# source, app_id rust-bench-drag) and lib/fake-drag.c (press, move, hold, move away, release). A: a pass over the slot shorter than the
# delay activates nothing. B: a stay of 800 ms activates the pinned qml6 window behind (journal line + KWin's active window and stacking
# order before / after). C: the wire: an offer is taken (text/uri-list, copy) only over the slot, refused elsewhere.
# DND2: D: two windows of the pinned program (a group): a stay over the slot activates nothing (stock opens the group dialog), a stay
# over row 2 of the list activates that row's window. E: a drop on the slot opens the URL with the slot's application (main.qml
# onUrlsDropped -> requestOpenUrls): the pinned entry's Exec is lib-made `drop-sink %F`, which writes its arguments to a file.
# DND3: the sink also writes the XDG_ACTIVATION_TOKEN it got and opens a window with it; KWin runs at focus stealing prevention Medium,
# so that window comes to the front only if KWin granted the panel's token (the drop's wl_data_device.enter serial).
# Own launchers.json (P167): the pinned launcher runs the sink, nothing real starts.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
source "$here/lib/state.sh"
P=rust-bench-pin
scenario_prepare() {
    local apps="$XDG_DATA_HOME/applications"
    mkdir -p "$apps" "$XDG_CONFIG_HOME/sky-desktop"
    # DND3: the sink also records the activation token it got and opens a window with it (Qt hands XDG_ACTIVATION_TOKEN to
    # xdg_activation_v1.activate on the first show), so step 6 sees whether KWin brings the launched window to the front
    cat >"$PANEL_BENCH_DIR/win-rust-bench-dropped.qml" <<'QML'
import QtQuick
import QtQuick.Window
Window { visible: true; title: "rust-bench-dropped"; width: 400; height: 250; color: "#305030"
    Timer { interval: 60000; running: true; onTriggered: Qt.quit() } }
QML
    cat >"$PANEL_BENCH_DIR/drop-sink" <<SINK
#!/bin/sh
printf "%s\\n" "\$@" >>"$PANEL_BENCH_DIR/drop-args.txt"
printf "%s\\n" "\${XDG_ACTIVATION_TOKEN:-none}" >"$PANEL_BENCH_DIR/drop-token.txt"
echo \$\$ >"$PANEL_BENCH_DIR/drop-pid.txt"
QT_QPA_PLATFORM=wayland exec qml6 "$PANEL_BENCH_DIR/win-rust-bench-dropped.qml"
SINK
    chmod +x "$PANEL_BENCH_DIR/drop-sink"
    printf '[Desktop Entry]\nType=Application\nName=Bench Pin\nIcon=application-x-executable\nExec=%s %%F\nStartupWMClass=%s\n' "$PANEL_BENCH_DIR/drop-sink" "$BENCH_WINDOW_APP" >"$apps/$P.desktop"
    printf '%s\n' "[\"applications:$P.desktop\"]" >"$XDG_CONFIG_HOME/sky-desktop/launchers.json"
    # DND3: focus stealing prevention Medium in the bench KWin. At Low (the default and the owner's kwinrc) KWin activates every NEW
    # window even without a token (workspace.cpp:957-961); at Medium a new window is activated only with a token KWin granted
    # (activation.cpp mayActivate), as a program that is already running and raises its window with the token always is
    printf '[Windows]\nFocusStealingPreventionLevel=2\n' >"$XDG_CONFIG_HOME/kwinrc"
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
    # at Medium the second window (no token) is not activated on its own: the drag source is put in front, as before steps 3, 5, 6
    kwin_print raise0 'var ws = workspace.windowList(); for (var i = 0; i < ws.length; i++) if (ws[i].caption == "rust-bench-drag") workspace.activeWindow = ws[i]; print("@TAG@ ok")' >/dev/null
    sleep .5; read -r cx cy <<<"$(geometry_of rust-bench-drag)"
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

    echo 'STEP 4: the wire: over the slot the offer is taken as text/uri-list with copy, other mime types never'
    local acc refused uri other copy
    acc=$(grep -aEc 'wl_data_offer[@#][0-9]+\.accept\(' "$PANEL_WIRE" || :)
    refused=$(grep -aEc 'wl_data_offer[@#][0-9]+\.accept\([0-9]+, (nil|NULL|null|None)\)' "$PANEL_WIRE" || :)
    uri=$(grep -aEc 'wl_data_offer[@#][0-9]+\.accept\([0-9]+, (Some\()?"text/uri-list"\)?\)' "$PANEL_WIRE" || :)
    other=$(( acc - refused - uri ))
    copy=$(grep -aEc 'wl_data_offer[@#][0-9]+\.set_actions\(1, 1\)' "$PANEL_WIRE" || :)
    grep -aE 'wl_data_offer[@#][0-9]+\.(accept|set_actions)\(|wl_data_device[@#][0-9]+\.(enter|leave|drop)' "$PANEL_WIRE" | head -10 | sed 's/^/     /'
    if (( uri >= 2 && other == 0 && copy >= 2 )); then echo "OK   step 4: accept=$acc (uri-list $uri, refused $refused, other 0), set_actions(1,1) x$copy"; else
        echo "FAIL step 4: accept=$acc uri-list=$uri refused=$refused other=$other copy=$copy"; rc=1; fi

    echo 'STEP 5: a group: a stay over the slot activates nothing; a stay over row 2 of its list activates that window'
    start_window rust-bench-target2
    sleep 2
    kwin_print raise5 'var ws = workspace.windowList(); for (var i = 0; i < ws.length; i++) if (ws[i].caption == "rust-bench-drag") workspace.activeWindow = ws[i]; print("@TAG@ ok")' >/dev/null
    sleep .5; read -r cx cy <<<"$(geometry_of rust-bench-drag)"
    n=$(log_n); finput move "$sx" "$sy"; sleep 1.2
    local line5 X Y; line5=$(ev_since "$n" | grep -a 'event=dock-win window=List state=placed ' | tail -1)
    read -r X Y <<<"$(sed -nE 's/.* state=placed x=([0-9]+) y=([0-9]+) .*/\1 \2/p' <<<"$line5")"
    ev_since "$n" | grep -aE 'dock-win window=List' | head -3 | sed 's/^/     /'
    finput move "$cx" "$cy"; sleep 1.2
    if [[ $X =~ ^[0-9]+$ && $Y =~ ^[0-9]+$ ]] && [[ $(ev_since "$n" | grep -aEc 'state=open .* rows=2' || :) -ge 1 ]]; then echo "OK   step 5: the pointer opened a two-row list placed at $X,$Y"; else
        echo "FAIL step 5: no two-row list placement ($line5)"; kill "$src_pid" 2>/dev/null || :; return 1; fi
    before=$(active_caption a5); echo "INFO active before: $before"
    n=$(log_n); fdrag "$cx" "$cy" "$sx" "$sy" 600 "$((X + 150))" "$((Y + 59))" 800 700 600; sleep 1.5
    expect_ev "$n" 'event=dock-drag-hover area=.*activate=false' 1 'step 5: the group slot fired without an activation' || rc=1
    expect_ev "$n" 'event=dock-drag-hover row=.*activate=true' 1 'step 5: the row fired with an activation' || rc=1
    expect_ev "$n" 'event=dock-request action=activate ' 1 'step 5: one window activated' || rc=1
    local uuid want; uuid=$(ev_since "$n" | grep -aoE 'event=dock-drag-hover row=\S+' | head -1 | sed 's/.*row=//; s/"//g')
    want=$(kwin_print uuid5 'var ws = workspace.windowList(); var r = "none"; for (var i = 0; i < ws.length; i++) if (ws[i].internalId.toString() == "'"$uuid"'") r = ws[i].caption; print("@TAG@ " + r)')
    after=$(active_caption a6)
    [[ $after == "$want" && $after == rust-bench-target* ]] && echo "OK   step 5: active became $after = the window of row 2 ($uuid)" || { echo "FAIL step 5: active $after, row 2 window $want ($uuid)"; rc=1; }
    ev_since "$n" | grep -aE 'dock-drag|dock-request|dock-win' | sed 's/^/     /' | head -12

    echo 'STEP 6: a drop on the slot opens the file with the slot application (drop-sink %F)'
    kwin_print raise6 'var ws = workspace.windowList(); for (var i = 0; i < ws.length; i++) if (ws[i].caption == "rust-bench-drag") workspace.activeWindow = ws[i]; print("@TAG@ ok")' >/dev/null
    sleep .5; read -r cx cy <<<"$(geometry_of rust-bench-drag)"
    rm -f "$PANEL_BENCH_DIR/drop-args.txt"
    n=$(log_n); fdrag "$cx" "$cy" "$sx" "$sy" 400 "$sx" "$sy"; sleep 2
    expect_ev "$n" 'event=dock-drop .*urls=1' 1 'step 6: the panel read one URL from the offer' || rc=1
    expect_ev "$n" 'event=dock-request action=open-urls .*file:///etc/hostname' 1 'step 6: open-urls with the slot application' || rc=1
    local got; got=$(cat "$PANEL_BENCH_DIR/drop-args.txt" 2>/dev/null | tr '\n' ' ')
    [[ $got == '/etc/hostname ' ]] && echo "OK   step 6: drop-sink got: $got" || { echo "FAIL step 6: drop-sink got: '$got'"; rc=1; }
    echo "INFO source log: $(tr '\n' ' ' <"$PANEL_BENCH_DIR/dnd-source.log")"
    grep -aE 'wl_data_offer[@#][0-9]+\.(receive|finish)\(' "$PANEL_WIRE" | tail -2 | sed 's/^/     /'
    # DND3: the launched window comes to the front (KWin granted the token: `kwin-N`, not `not-granted-666`)
    sleep 2
    local tok; tok=$(cat "$PANEL_BENCH_DIR/drop-token.txt" 2>/dev/null)
    grep -aE 'xdg_activation_token_v1[@#][0-9]+\.(set_serial|set_surface|done)\(' "$PANEL_WIRE" | tail -3 | sed 's/^/     /'
    after=$(active_caption a7); echo "INFO stacking after the drop: $(stacking s7)"
    [[ $tok == kwin-* ]] && echo "OK   step 6: the launched program got token $tok" || { echo "FAIL step 6: the launched program got token '$tok'"; rc=1; }
    [[ $after == rust-bench-dropped ]] && echo "OK   step 6: launched window active ($after)" || { echo "FAIL step 6: launched window not active (active: $after)"; rc=1; }
    local dpid; dpid=$(cat "$PANEL_BENCH_DIR/drop-pid.txt" 2>/dev/null); [[ $dpid =~ ^[0-9]+$ ]] && kill "$dpid" 2>/dev/null || :
    kill "$src_pid" 2>/dev/null || :
    return "$rc"
}
