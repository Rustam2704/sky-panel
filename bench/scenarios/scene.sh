# parity: ITM-001..ITM-017 (every data item of Stage 2 draws its first picture in the real panel)
# scene (Stage 2 integration): the panel starts with ALL items and every data source running against fakes the bench controls:
#   SKY_FAKE_PROC (cpu/memory), SKY_GPU_GT (gpu counter), SKY_FAKE_POWER_SUPPLY (battery), a fresh weather cache (no fetch: the
#   cache's `fetched` is now), the bench KWin's own keyboard service with us,ru,ua from a PRIVATE kxkbrc (layout badge; KWin owns
#   org.kde.keyboard from its start, so a stand-in on the bus never gets the name — P261), pulse = none
#   (audio shows its "unavailable" speaker), wifi/ping from the real net loop (no NetworkManager, no network in the bench: the
#   fan "off" and the "measuring" dots). A screenshot of the output is taken INSIDE the bench and every item rectangle of the panel's
#   own `scene` log line must hold ink (lib/itemcheck.py); the log must show no `source-failed` for the sources that have a seam.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4
source "$here/lib/fakes.sh"
scenario_prepare() {   # outside the bench, before KWin starts: the PRIVATE kxkbrc gives the bench KWin three layouts (as osd-badge)
    scene_fakes
    printf '[Layout]\nDisplayNames=,,\nLayoutList=us,ru,ua\nUse=true\n' >"$XDG_CONFIG_HOME/kxkbrc"
}
run_scenario() {
    need_panel || return $?
    local rc=0
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    shotm scene-items
    grep -a 'event=scene' "$PANEL_LOG" | sed 's/^/LOG /' | tail -2
    grep -a 'event=source-failed\|event=live-resource\|event=fonts-failed' "$PANEL_LOG" | sed 's/^/LOG /' || :
    python3 "$here/lib/itemcheck.py" "$PANEL_BENCH_DIR/scene-items.png" "$PANEL_LOG" Virtual-0 || rc=1
    # the fake sources really reached the items: the tooltips' inputs are what the fakes say (log of the first pass, not a picture)
    grep -aq 'event=scene .*layout=' "$PANEL_LOG" || { echo 'FAIL: no layout item in the scene line'; rc=1; }
    reload_check || rc=1
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
# P101-4: a panel.json written while the panel runs is applied: the reading ends in one `settings-applied` line whose `visible` list is
# the file's visible items (the debounce is 300 ms, the reading runs on its own thread). The file is replaced as an editor does (a
# temporary file and a rename); the first write turns the built-in panel into four items, the second hides one of them.
write_panel_json() {   # write_panel_json <cpu visible: true|false>
    local cfg="$XDG_CONFIG_HOME/sky-desktop/panel.json" b='"scale":1.0,"color":null,"font":null'
    mkdir -p "$XDG_CONFIG_HOME/sky-desktop"
    printf '{"items":[{"kind":"apple","visible":true,"gap":0,%s},{"kind":"cpu","visible":%s,"gap":12,%s},{"kind":"memory","visible":true,"gap":12,%s},{"kind":"clock","visible":true,"gap":12,%s}]}\n' \
        "$b" "$1" "$b" "$b" "$b" >"$cfg.tmp" && mv "$cfg.tmp" "$cfg"
}
reload_check() {
    local i n want
    for want in true false; do
        n=$(grep -ac 'event=settings-applied' "$PANEL_LOG" || :)
        write_panel_json "$want"
        for ((i=0; i<50 && $(grep -ac 'event=settings-applied' "$PANEL_LOG" || :) <= n; ++i)); do sleep .2; done
        if (( $(grep -ac 'event=settings-applied' "$PANEL_LOG" || :) <= n )); then echo "FAIL: panel.json (cpu visible=$want) written while the panel runs: no settings-applied line"; grep -a 'event=settings-' "$PANEL_LOG" | tail -3 | sed 's/^/LOG /'; return 1; fi
        grep -a 'event=settings-applied' "$PANEL_LOG" | tail -1 | sed 's/^/LOG /'
        if [[ $want == true ]] && ! grep -a 'event=settings-applied' "$PANEL_LOG" | tail -1 | grep -aq 'visible=[^ ]*[=,]cpu[, ]\|visible=[^ ]*,cpu$'; then echo 'FAIL: the reload did not apply the written items'; return 1; fi
        if [[ $want == false ]] && ! grep -a 'event=settings-applied' "$PANEL_LOG" | tail -1 | grep -aqv 'visible=[^ ]*,cpu\(,\|$\)'; then echo 'FAIL: the reload did not hide the cpu item'; return 1; fi
    done
    echo 'OK   panel.json written while the panel runs: two reloads, the second hides cpu'
}
