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
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
