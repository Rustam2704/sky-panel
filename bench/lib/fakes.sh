# shared fake data sources of the scene and pixels scenarios (sourced by the scenarios; never executed alone)
scene_fakes() {   # outside the bench, before the run dir is used by the session: the fakes and their environment (scene, pixels)
    local f=$PANEL_BENCH_DIR/fake now
    now=$(date +%s)
    mkdir -p "$f/proc/net" "$f/gt/card0/gt/gt0" "$f/power_supply/BAT0" "$f/power_supply/AC" "$XDG_CACHE_HOME"
    printf 'cpu  1000 10 500 8000 40 0 0 0 0 0\n' >"$f/proc/stat"
    printf 'MemTotal:       16000000 kB\nMemFree:         4000000 kB\nMemAvailable:    8000000 kB\nBuffers: 1 kB\nCached: 1 kB\n' >"$f/proc/meminfo"
    # the kernel's header line and no route: «no default route», and no warning of a route table that cannot be read
    printf 'Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n' >"$f/proc/net/route"
    printf '12345\n' >"$f/gt/card0/gt/gt0/rc6_residency_ms"
    printf '74\n' >"$f/power_supply/BAT0/capacity"; printf 'Discharging\n' >"$f/power_supply/BAT0/status"
    printf '0\n' >"$f/power_supply/AC/online"
    printf '{"current":{"weather_code":3,"is_day":1,"temperature_2m":12.4,"apparent_temperature":10.1,"wind_speed_10m":5.2,"relative_humidity_2m":71},"daily":{"temperature_2m_min":[7.0],"temperature_2m_max":[14.0]},"fetched":%s}\n' "$now" >"$XDG_CACHE_HOME/panel-weather.json"
    mkdir -p "$f/sys/class"
    export SKY_FAKE_SYS=$f/sys
    export SKY_FAKE_PROC=$f/proc SKY_GPU_GT=$f/gt/card0/gt/gt0 SKY_FAKE_POWER_SUPPLY=$f/power_supply
}
