#!/usr/bin/env bash
# The X11 runner of the window kit (settingswin::x11) on a private X server: Xvfb 2560x1600x24 at Xft.dpi 144 (scale 1.5), i3,
# a private D-Bus session and a temporary HOME, never the user's display. Drives examples/x11_kit_demo with examples/x11_probe
# (XTEST keys by keycode, the XKB group, screenshots) and xclip, and prints one PASS / FAIL line per check; exit 0 = all passed.
#
#   tests/x11/run.sh            WORK=<dir> (default target/x11-test)  SHOTS=<dir> (default WORK/shots)
#
# Needs Xvfb, i3, dbus-run-session, xclip, setxkbmap, xrdb. Builds the two examples with cargo (CARGO_TARGET_DIR is honoured).
set -u

REPO=$(cd "$(dirname "$0")/../.." && pwd)
WORK=${WORK:-$REPO/target/x11-test}
SHOTS=${SHOTS:-$WORK/shots}

if [ "${1:-}" != "--inside" ]; then
  for tool in Xvfb i3 dbus-run-session xclip setxkbmap xrdb; do
    command -v "$tool" >/dev/null || { echo "FAIL missing tool: $tool"; exit 2; }
  done
  rm -rf "$WORK"; mkdir -p "$WORK/home" "$WORK/run" "$SHOTS"; chmod 700 "$WORK/run"
  (cd "$REPO" && cargo build --quiet --example x11_kit_demo --example x11_probe) || { echo "FAIL build"; exit 2; }
  TARGET=$(cd "$REPO" && cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
  N=""
  for n in 90 91 92 93 94 95 96 97 98 99; do
    if [ ! -e "/tmp/.X11-unix/X$n" ] && [ ! -e "/tmp/.X$n-lock" ]; then N=$n; break; fi
  done
  [ -n "$N" ] || { echo "FAIL no free display :90..:99"; exit 2; }
  Xvfb ":$N" -screen 0 2560x1600x24 -nolisten tcp -noreset >"$WORK/xvfb.log" 2>&1 &
  XVFB=$!
  for _ in $(seq 50); do [ -e "/tmp/.X11-unix/X$N" ] && break; sleep 0.1; done
  export DISPLAY=":$N" HOME="$WORK/home" XDG_RUNTIME_DIR="$WORK/run" XDG_CONFIG_HOME="$WORK/home/.config"
  # the caller's i3 / sway socket must not reach the private i3: with the desktop's I3SOCK it refuses to start
  unset WAYLAND_DISPLAY I3SOCK SWAYSOCK
  echo 'Xft.dpi: 144' | xrdb -nocpp -merge
  printf 'font pango:monospace 10\nfor_window [all] floating enable, border normal 2\nfocus_follows_mouse no\n' >"$WORK/i3.config"
  i3 -c "$WORK/i3.config" >"$WORK/i3.log" 2>&1 &
  I3=$!
  sleep 1
  export TARGET
  export SKY_X11_TEST_INSIDE=1
  dbus-run-session -- "$0" --inside
  rc=$?
  kill "$I3" "$XVFB" 2>/dev/null; wait "$I3" "$XVFB" 2>/dev/null
  exit $rc
fi

if [ "${SKY_X11_TEST_INSIDE:-}" != 1 ] || [ -z "${DISPLAY:-}" ] || [ "$DISPLAY" = :0 ] || [ "$HOME" != "$WORK/home" ]; then
  echo "FAIL --inside requires the private Xvfb and WORK home"
  exit 2
fi

# ---- inside the private session ---------------------------------------------------------------------------------------------
P="$TARGET/debug/examples/x11_probe"
DEMO="$TARGET/debug/examples/x11_kit_demo"
FAILS=0
pass() { echo "PASS $*"; }
fail() { echo "FAIL $*"; FAILS=$((FAILS + 1)); }
check() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
# waits up to 10 s for a command to succeed
wait_for() { for _ in $(seq 50); do "$@" >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1; }
line() { "$P" tree | grep -- "$1" | head -1; }
window_gone() { local tree; tree=$("$P" tree) || return 1; ! grep -q -- "$1" <<<"$tree"; }
field() { echo "$1" | awk -v n="$2" '{print $n}'; }
# device px of a logical offset at scale 1.5
px() { python3 -c "print(round(($*) * 1.5))"; }
cpu_ticks() { awk '{print $14 + $15}' "/proc/$1/stat"; }
pss_kb() { awk '/^Pss:/ {print $2}' "/proc/$1/smaps_rollup"; }

setxkbmap -layout us,ru
"$P" group 0

"$DEMO" >"$WORK/demo.out" 2>"$WORK/demo.err" &
APP=$!
wait_for grep -q 'kit-demo-window state=drawn' "$WORK/demo.err"
MAIN=$(line 'title="Sky kit demo"')
check "window mapped with WM_CLASS sky-kit-demo and its title" test -n "$MAIN"
check "class is sky-kit-demo,sky-kit-demo" grep -q 'class="sky-kit-demo,sky-kit-demo"' <<<"$MAIN"
check "size 640x400 logical = 960x600 at 1.5 ($(field "$MAIN" 6)x$(field "$MAIN" 7))" test "$(field "$MAIN" 6)x$(field "$MAIN" 7)" = 960x600
check "WM_NORMAL_HINTS minimum 720x450 (480x300 logical)" bash -c "xprop -id $(field "$MAIN" 1) WM_NORMAL_HINTS | grep -q 'minimum size: 720 by 450'"
check "_NET_WM_PID is the demo's pid" bash -c "xprop -id $(field "$MAIN" 1) _NET_WM_PID | grep -q '= $APP\$'"
X=$(field "$MAIN" 4); Y=$(field "$MAIN" 5)
SHOT=$("$P" shot "$SHOTS/demo-main.png" "$(field "$MAIN" 1)")
check "screenshot is not one colour ($SHOT)" test "$(echo "$SHOT" | sed 's/colours=\([0-9]*\).*/\1/')" -gt 20

# the text field: us, then ru (group 1), by physical keys A B C
"$P" click $((X + $(px 220))) $((Y + $(px 61))); sleep 0.3
"$P" key 38 56 54
check "typing abc on us reaches the field" wait_for grep -qx 'field main abc' "$WORK/demo.out"
"$P" group 1; "$P" key 38 56 54
check "the same keys on ru type фис" wait_for grep -qx 'field main abcфис' "$WORK/demo.out"
# Ctrl+A Ctrl+C with the ru group locked: the shortcut is the first layout's letter
"$P" key 38 --ctrl; "$P" key 54 --ctrl; sleep 0.3
check "Ctrl+C (on ru) puts the field's text on the X clipboard" bash -c '[ "$(timeout 3 xclip -o -selection clipboard)" = abcфис ]'
printf 'from-xclip' | xclip -i -selection clipboard; sleep 0.2
"$P" key 38 --ctrl; "$P" key 55 --ctrl
check "Ctrl+V (on ru) pastes another client's clipboard" wait_for grep -qx 'field main from-xclip' "$WORK/demo.out"
"$P" group 0

# a tooltip over the field: override-redirect, no input
# (a key mutes the tooltip of the widget under the pointer until the pointer goes to another one, as in GTK)
"$P" move $((X + $(px 300))) $((Y + $(px 300))); sleep 0.3
"$P" move $((X + $(px 300))) $((Y + $(px 61))); sleep 0.3
"$P" move $((X + $(px 302))) $((Y + $(px 62)))
TIP=""; for _ in $(seq 25); do TIP=$("$P" tree | grep 'type=_NET_WM_WINDOW_TYPE_TOOLTIP' | head -1); [ -n "$TIP" ] && break; sleep 0.2; done
check "a tooltip opens as an override-redirect window" grep -q 'or=1 map=1' <<<"$TIP"
check "the tooltip has an empty input region" bash -c "'$P' input-rects $(field "${TIP:-0x0}" 1) | grep -qx input-rects=0"

# the dialog: a second toplevel, transient for the main window; Escape closes it
"$P" click $((X + $(px 90))) $((Y + $(px 117)))
wait_for bash -c "'$P' tree | grep -q 'title=\"Demo dialog\"'"
DLG=$(line 'title="Demo dialog"')
check "the dialog is a second window, transient for the main one" grep -q "transient=$(field "$MAIN" 1) type=_NET_WM_WINDOW_TYPE_DIALOG" <<<"$DLG"
"$P" shot "$SHOTS/demo-dialog.png" >/dev/null
"$P" key 9
check "Escape closes the dialog" wait_for window_gone 'title="Demo dialog"'

# the menu: a grabbing popup under its button, closed by a press outside the app and by a press on the main window
"$P" click $((X + $(px 250))) $((Y + $(px 117)))
wait_for bash -c "'$P' tree | grep -q 'POPUP_MENU'"
MENU=$(line 'POPUP_MENU')
check "the menu opens under its button ($(field "$MENU" 4),$(field "$MENU" 5))" test "$(field "$MENU" 4),$(field "$MENU" 5)" = "$((X + $(px 180))),$((Y + $(px 134)))"
"$P" shot "$SHOTS/demo-menu.png" >/dev/null
"$P" click 20 1580
check "a press outside the app closes the menu (popup_done)" wait_for grep -qx 'popup-done 2' "$WORK/demo.out"
check "no popup window is left" wait_for window_gone 'POPUP_MENU'
"$P" click $((X + $(px 250))) $((Y + $(px 117)))
wait_for bash -c "'$P' tree | grep -q 'POPUP_MENU'"
"$P" key 9
check "Escape closes the menu" wait_for window_gone 'POPUP_MENU'
"$P" click $((X + $(px 250))) $((Y + $(px 117)))
wait_for bash -c "'$P' tree | grep -q 'POPUP_MENU'"; sleep 0.5
# the middle of the second row: the menu's top + its 4 px pad + one 26 px row + half a row
"$P" click $((X + $(px 250))) $((Y + $(px 134 + 4 + 26 + 13)))
check "a row of the menu is chosen" wait_for grep -qx 'menu chose Second' "$WORK/demo.out"

# A foreign pointer grab must not leave the demo holding the keyboard or an undismissable menu.
BEFORE=$(grep -xc 'popup-done 2' "$WORK/demo.out" || true)
"$P" hold-pointer >"$WORK/holder.out" 2>"$WORK/holder.err" &
HOLDER=$!
check "a second client holds the pointer" wait_for grep -qx 'pointer=SUCCESS' "$WORK/holder.out"
"$P" key 68 # F2 opens the same menu as its button without a pointer click
popup_done_after() { local n; n=$(grep -xc 'popup-done 2' "$WORK/demo.out" || true); [ "$n" -gt "$BEFORE" ]; }
check "failed pointer grab dismisses the popup through popup_done" wait_for popup_done_after
check "failed grab leaves no popup window" wait_for window_gone 'POPUP_MENU'
keyboard_free() { local out; out=$("$P" grab-keyboard) || return 1; [ "$out" = 'keyboard=SUCCESS' ]; }
check "failed grab releases the keyboard" keyboard_free
check "demo remains alive after a failed grab" kill -0 "$APP"
kill "$HOLDER" 2>/dev/null; wait "$HOLDER" 2>/dev/null

# idle: the pointer away, nothing to do for 20 s
"$P" move 2500 1500; sleep 1
T0=$(cpu_ticks "$APP"); sleep 20; T1=$(cpu_ticks "$APP")
HZ=$(getconf CLK_TCK)
echo "INFO idle 20 s: utime+stime delta $((T1 - T0)) ticks (CLK_TCK $HZ)"
check "idle CPU over 20 s is ~0 (<= 2 ticks)" test $((T1 - T0)) -le 2
echo "INFO PSS $(pss_kb "$APP") kB"

# the core PutImage path (no MIT-SHM)
kill "$APP"; wait "$APP" 2>/dev/null
SKY_X11_SHM=0 "$DEMO" >"$WORK/demo2.out" 2>"$WORK/demo2.err" &
APP=$!
check "without MIT-SHM the window is drawn too" wait_for grep -q 'kit-demo-window state=drawn size=640x400 scale=1.5 shm=no' "$WORK/demo2.err"
MAIN=$(line 'title="Sky kit demo"')
SHOT=$("$P" shot "$SHOTS/demo-putimage.png" "$(field "$MAIN" 1)")
check "the PutImage picture is not one colour ($SHOT)" test "$(echo "$SHOT" | sed 's/colours=\([0-9]*\).*/\1/')" -gt 20
kill "$APP"; wait "$APP" 2>/dev/null
check "no panic in the demo's output" bash -c "! grep -qi panic '$WORK/demo.err' '$WORK/demo2.err'"

echo "screenshots: $SHOTS"
[ "$FAILS" -eq 0 ] && { echo "ALL PASSED"; exit 0; }
echo "$FAILS FAILED"; exit 1
