# weather-menu (P196 item 1: the hourly forecast menu is the panel's own window): a real click on the weather item opens the own menu
# with the hours of the day in one line (six in view) from the cache (no call to the Python menu daemon, no network: the cache is fresh); a wheel step moves the
# hours; the window follows its content while open (a cache without the hourly part -> the short "Fetching…" window, the hourly part
# back -> the list again); a second click on the item closes it. "Update location" is NEVER pressed here: it sends the Wi-Fi networks
# around the laptop to an outside service and rewrites the owner's location file. "more" is not pressed either (it opens a browser).
# The window does not depend on the screen scale: 440x333 with the hourly list, 440x222 with "Fetching…".
# The screenshots go to $PANEL_BENCH_OUT (default /tmp/panel-rust-bench-weather-menu-out).
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0

weather_cache() {   # weather_cache hourly|plain <temperature>: the forecast file, written the way the fetch writes it (temporary file + rename)
    python3 - "$1" "$2" "$XDG_CACHE_HOME/panel-weather.json" <<'EOF'
import json, os, sys, time
kind, temp, path = sys.argv[1], float(sys.argv[2]), sys.argv[3]
now = time.time()
start = time.localtime(now)
data = {"current": {"time": time.strftime("%Y-%m-%dT%H:15", start), "weather_code": 3, "is_day": 1, "temperature_2m": temp,
                    "apparent_temperature": temp - 2, "wind_speed_10m": 5.2, "relative_humidity_2m": 71},
        "daily": {"temperature_2m_min": [-3.0], "temperature_2m_max": [9.0]}, "timezone": "Europe/Kyiv", "fetched": now}
if kind == "hourly":
    hours = [time.localtime(now + 3600 * i) for i in range(24)]
    data["hourly"] = {"time": [time.strftime("%Y-%m-%dT%H:00", h) for h in hours],
                      "weather_code": [(3, 61, 2, 0, 71, 95)[i // 4] for i in range(24)],
                      "temperature_2m": [temp - i * 0.7 for i in range(24)],
                      "is_day": [1 if 7 <= h.tm_hour < 17 else 0 for h in hours]}
os.makedirs(os.path.dirname(path), exist_ok=True)
with open(path + ".tmp", "w") as f:
    json.dump(data, f)
os.replace(path + ".tmp", path)
EOF
}

source "$here/lib/fakes.sh"
scenario_prepare() { scene_fakes; weather_cache hourly 6.4; }

run_scenario() {
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n kind px py name out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-weather-menu-out}
    mkdir -p "$out"
    read -r kind px py <<<"$(python3 "$here/lib/hitaim.py" areas "$PANEL_LOG" Virtual-0 | grep '^weather ' | head -1)"
    if [[ $kind == weather && $px =~ ^[0-9]+([.][0-9]+)?$ ]]; then echo "OK   weather item at $px,$py"; else echo 'FAIL no weather area found'; return 1; fi

    echo 'STEP 1: a click on the weather item opens the own menu with the hourly list'
    n=$(log_n); finput move "$px" "$py"; finput left "$px" "$py"; sleep 1.5
    expect_ev "$n" 'event=action .*do=own-menu' 1 'step 1: the click is an own-menu action' || rc=1
    expect_ev "$n" 'event=own-menu state=placed .* size=440x333' 1 'step 1: the menu window is placed, 440x333' || rc=1
    expect_ev "$n" 'do=menu' 0 'step 1: no call to the Python menu daemon' || rc=1
    expect_ev "$n" 'event=weather-fetch' 0 'step 1: no forecast request (the cache is fresh and complete)' || rc=1
    shotm weather-menu-open

    echo 'STEP 2: one wheel step over the hours moves them by one'
    finput scroll "$px" 300 1
    sleep 0.7
    shotm weather-menu-scrolled
    if cmp -s "$PANEL_BENCH_DIR/weather-menu-open.png" "$PANEL_BENCH_DIR/weather-menu-scrolled.png"; then echo 'FAIL step 2: the picture did not change'; rc=1
    else echo 'OK   step 2: the hours moved'; fi

    echo 'STEP 3: the forecast file loses its hourly part: the open window becomes the short one'
    n=$(log_n); weather_cache plain 11.0; sleep 1.5
    expect_ev "$n" 'event=own-menu state=resized .* size=440x222' 1 'step 3: the open window is 440x222 now' || rc=1
    expect_ev "$n" 'event=weather-fetch' 0 'step 3: no forecast request started by the change' || rc=1
    shotm weather-menu-short

    echo 'STEP 4: the hourly part is back: the open window is the list again'
    n=$(log_n); weather_cache hourly 4.0; sleep 1.5
    expect_ev "$n" 'event=own-menu state=resized .* size=440x333' 1 'step 4: the open window is 440x333 again' || rc=1
    shotm weather-menu-again

    echo 'STEP 5: a second click on the item closes it'
    n=$(log_n); finput move "$px" "$py"; finput left "$px" "$py"; sleep 1
    expect_ev "$n" 'event=own-menu state=placed' 0 'step 5: no new menu window' || rc=1
    shotm weather-menu-closed
    for name in weather-menu-open weather-menu-scrolled weather-menu-short weather-menu-again weather-menu-closed; do
        if cp "$PANEL_BENCH_DIR/$name.png" "$out/$name.png"; then echo "OK   screenshot copied: $name.png"; else echo "FAIL screenshot copy: $name.png"; rc=1; fi
    done
    return "$rc"
}
