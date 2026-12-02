# probe-osd-old (OSD-B part B, runs only when named): is the OLD badge's 0.90 window opacity (sky-osd: Gtk.Window.set_opacity(0.90),
# GTK 3 + gtk-layer-shell) real on Wayland? A fullscreen WHITE GTK window is the background; the NEW badge (the Rust panel, shown by
# $XDG_RUNTIME_DIR/sky-layout) and then the installed old program ~/.local/bin/sky-osd (its own runtime subdirectory
# $XDG_RUNTIME_DIR/old, so the panel does not see its trigger file and the two badges never overlap) are screenshotted; the pixel in
# the badge's padding and the white beside it are printed: opaque = (0,0,0), 0.90 over white = about (25,25,25).
# SAFETY: the same first assertion as osd-badge (private runtime dir of script and panel, private bus); the old program gets
# XDG_RUNTIME_DIR=<private>/old, the bench's Wayland socket by its absolute path, GDK_BACKEND=wayland, no DISPLAY.
source "$here/scenarios/osd-badge.sh"
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1920x1200 SCENARIO_SCALE=1 SCENARIO_FAKE_INTERNAL_OUTPUT=Virtual-0
export SKY_OSD_HIDE_MS=6000

run_scenario() {
    osd_private || return 1
    need_panel || return $?
    source "$here/lib/outputs.sh"; source "$here/lib/state.sh"
    local rc=0 n token box white_pid old_pid wl old_run=$OSD_RUN/old out=${PANEL_BENCH_OUT:-/tmp/panel-rust-bench-osd-out}
    mkdir -p "$out" "$old_run"
    wl=$WAYLAND_DISPLAY; [[ $wl == /* ]] || wl=$XDG_RUNTIME_DIR/$wl
    echo "STEP B0: a fullscreen white GTK window on the bench display ($wl)"
    env -u DISPLAY GDK_BACKEND=wayland WAYLAND_DISPLAY="$wl" python3 -c '
import gi; gi.require_version("Gtk", "3.0"); from gi.repository import Gtk, Gdk
css = Gtk.CssProvider(); css.load_from_data(b"window { background: #ffffff; }")
Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), css, 800)
w = Gtk.Window(title="osd-white"); w.connect("destroy", Gtk.main_quit); w.fullscreen(); w.show_all(); Gtk.main()' >"$PANEL_BENCH_DIR/white.log" 2>&1 &
    white_pid=$!; sleep 2
    kill -0 "$white_pid" 2>/dev/null && echo "OK   white window pid $white_pid" || { echo "FAIL white window: $(tail -3 "$PANEL_BENCH_DIR/white.log")"; return 1; }
    shot_full old-0-white

    echo 'STEP B1: the NEW badge (panel) over white: 1/RU'
    n=$(log_n); put "$OSD_RUN" sky-layout '1\nRU\n'
    wait_ev "$n" 'event=osd state=show name=RU' 3 >/dev/null || { echo 'FAIL B1: no show RU'; rc=1; }
    sleep 0.7; shot_full old-1-new
    box=$(badge_box "$PANEL_BENCH_DIR/old-0-white.png" "$PANEL_BENCH_DIR/old-1-new.png" Virtual-0 "$out/osd-new-on-white.png" || :)
    sed 's/^/     NEW /' <<<"$box"
    token=$(cat "$OSD_RUN/sky-layout-armed" 2>/dev/null || :)
    n=$(log_n); put "$OSD_RUN" sky-layout-input "$token\n"
    wait_ev "$n" 'event=osd state=hide' 3 >/dev/null || { echo 'FAIL B1: the new badge did not hide on its token'; rc=1; }
    sleep 0.5

    echo 'STEP B2: the OLD program (installed ~/.local/bin/sky-osd) with SKY_OSD_HIDE_MS=6000, its runtime dir <private>/old'
    env -u DISPLAY GDK_BACKEND=wayland WAYLAND_DISPLAY="$wl" XDG_RUNTIME_DIR="$old_run" SKY_OSD_HIDE_MS=6000 \
        python3 "$BENCH_OWNER_HOME/.local/bin/sky-osd" >"$PANEL_BENCH_DIR/old-osd.log" 2>&1 &
    old_pid=$!; sleep 2
    if ! kill -0 "$old_pid" 2>/dev/null; then
        echo 'NOT RUN B2: the old program exited at start; it printed:'; sed 's/^/     /' "$PANEL_BENCH_DIR/old-osd.log" | tail -20
        kill "$white_pid" 2>/dev/null; return 1
    fi
    echo "OK   old sky-osd pid $old_pid running"
    put "$OSD_RUN" old/sky-layout '1\nRU\n'; sleep 1.2
    shot_full old-2-old
    box=$(badge_box "$PANEL_BENCH_DIR/old-0-white.png" "$PANEL_BENCH_DIR/old-2-old.png" Virtual-0 "$out/osd-old-on-white.png" || :)
    sed 's/^/     OLD /' <<<"$box"
    [[ $box == *PIX* ]] || { echo 'FAIL B2: no old badge found in the screenshot'; rc=1; }
    echo "     old armed token: '$(cat "$old_run/sky-layout-armed" 2>/dev/null)'; old log: $(tr '\n' ' ' <"$PANEL_BENCH_DIR/old-osd.log" | cut -c1-300)"
    kill "$old_pid" "$white_pid" 2>/dev/null; wait "$old_pid" "$white_pid" 2>/dev/null || :
    cp "$PANEL_BENCH_DIR"/old-*.png "$out/" 2>/dev/null || :
    return "$rc"
}
