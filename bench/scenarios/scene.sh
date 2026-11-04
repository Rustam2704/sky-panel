# parity: ITM-001..ITM-017 (every data item of Stage 2 draws its first picture in the real panel)
# scene (Stage 2 integration): the panel starts with ALL items and every data source running against fakes the bench controls:
#   SKY_FAKE_PROC (cpu/memory), SKY_GPU_GT (gpu counter), SKY_FAKE_POWER_SUPPLY (battery), a fresh weather cache (no fetch: the
#   cache's `fetched` is now), the bench KWin's own keyboard service stand-in (lib/fake-keyboard.py: layout badge), pulse = none
#   (audio shows its "unavailable" speaker), wifi/ping from the real net loop (no NetworkManager, no network in the bench: the
#   fan "off" and the "measuring" dots). A screenshot of the output is taken INSIDE the bench and every item rectangle of the panel's
#   own `scene` log line must hold ink (lib/itemcheck.py); the log must show no `source-failed` for the sources that have a seam.
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=2880x1800 SCENARIO_SCALE=1.4
scenario_prepare() {   # outside the bench, before the run dir is used by the session: the fakes and their environment
    local f=$PANEL_BENCH_DIR/fake now
    now=$(date +%s)
    mkdir -p "$f/proc" "$f/gt/card0/gt/gt0" "$f/power_supply/BAT0" "$f/power_supply/AC" "$XDG_CACHE_HOME"
    printf 'cpu  1000 10 500 8000 40 0 0 0 0 0\n' >"$f/proc/stat"
    printf 'MemTotal:       16000000 kB\nMemFree:         4000000 kB\nMemAvailable:    8000000 kB\nBuffers: 1 kB\nCached: 1 kB\n' >"$f/proc/meminfo"
    printf '12345\n' >"$f/gt/card0/gt/gt0/rc6_residency_ms"
    printf '74\n' >"$f/power_supply/BAT0/capacity"; printf 'Discharging\n' >"$f/power_supply/BAT0/status"
    printf '0\n' >"$f/power_supply/AC/online"
    printf '{"current":{"weather_code":3,"is_day":1,"temperature_2m":12.4,"apparent_temperature":10.1,"wind_speed_10m":5.2,"relative_humidity_2m":71},"daily":{"temperature_2m_min":[7.0],"temperature_2m_max":[14.0]},"fetched":%s}\n' "$now" >"$XDG_CACHE_HOME/panel-weather.json"
    export SKY_FAKE_PROC=$f/proc SKY_GPU_GT=$f/gt/card0/gt/gt0 SKY_FAKE_POWER_SUPPLY=$f/power_supply
}
scenario_pre_panel() {   # inside the bench, before the panel starts: the keyboard service the layout badge asks
    python3 "$here/lib/fake-keyboard.py" >>"$PANEL_BENCH_DIR/keyboard.log" 2>&1 &
    keyboard_pid=$!
    local i; for ((i=0; i<50; ++i)); do bus_has org.kde.keyboard && return 0; sleep .2; done
    echo 'FAIL: the keyboard stand-in did not take its name'; return 1
}
run_scenario() {
    need_panel || return $?
    local rc=0
    sleep "${PANEL_RUST_SCENE_SETTLE:-6}"
    shotm scene-items
    grep -a 'event=scene' "$PANEL_BENCH_DIR/panel.wl.log" | sed 's/^/LOG /' | tail -2
    grep -a 'event=source-failed\|event=live-resource\|event=fonts-failed' "$PANEL_BENCH_DIR/panel.wl.log" | sed 's/^/LOG /' || :
    python3 "$here/lib/itemcheck.py" "$PANEL_BENCH_DIR/scene-items.png" "$PANEL_BENCH_DIR/panel.wl.log" Virtual-0 || rc=1
    # the fake sources really reached the items: the tooltips' inputs are what the fakes say (log of the first pass, not a picture)
    grep -aq 'event=scene .*layout=' "$PANEL_BENCH_DIR/panel.wl.log" || { echo 'FAIL: no layout item in the scene line'; rc=1; }
    kill "${keyboard_pid:-0}" 2>/dev/null || :
    panel_alive || { echo PANEL_DEAD; rc=1; }
    return "$rc"
}
