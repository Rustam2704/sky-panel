# Rust panel bench (plan step 0.8)

Driver for `sky-panel` (the Rust top panel). Everything that starts KWin or any KDE binary goes through `tools/kwin-bench`
(bwrap, private D-Bus, private XDG dirs, own systemd scope).

```sh
tests/panel_rust_bench/run.sh <scenario> [--outputs 1|2]
python3 -m unittest discover -s tests/panel_rust_bench -p 'test_*.py'     # guard + parser tests, no KDE binary started
```

Env: `PANEL_RUST_BIN` (default `rust/target/debug/sky-panel`; missing binary = panel assertions SKIP, `PANEL_RUST_REQUIRE_BIN=1` makes
it an error), `PANEL_RUST_ARGS`, `PANEL_RUST_SETTLE` (s), `PANEL_RUST_GEOM` (json {item: global logical x}), `PANEL_RUST_COST_SECS`,
`PANEL_RUST_IDLE_SECS`, `PANEL_RUST_OUTPUT_SETTLE` (s, default 3, after each output change), `SKY_FAKE_INTERNAL_OUTPUT` (connector names that get the main role; set by the scenarios that need it), `PANEL_BENCH_SIZE`, `PANEL_BENCH_SCALE`, `KWIN_BENCH_TIMEOUT`.
`PANEL_RUST_KEEP_RUN=1` keeps the whole run dir. Without it the driver ends its run dir (`/tmp`, RAM) on every exit: removed
after a PASS; after a FAIL / SKIP / refusal / interruption kept for its logs WITHOUT `bin/` (the ~290 MB copies of the binaries;
REGISTER P74, P220).

## What the driver does
Outside: refuses without executable `tools/kwin-bench` (exit 2); builds `lib/fake-input` + `lib/input-probe` into the run dir; puts
the stand-ins `sudo` and `timedatectl` (`lib/fake-sudo.sh`, `lib/fake-timedatectl.sh`) first on the bench's PATH in every scenario:
the bench reaches the machine's system bus and sudo, and the panel starts both by name (clock menu, its settings window, power and
Bluetooth menus), so each call is only written to `system-argv.log` of the run dir and answers success; `timedatectl show` answers
zone Asia/Tokyo, NTP on and synchronized, in the real format (REGISTER P242 (3)); exports
`KWIN_WAYLAND_NO_PERMISSION_CHECKS=1` (bench KWin only); prints `LIVE_PLASMASHELL_BEFORE/AFTER` (live plasmashell pids, excluding any
process in a `kwin-bench` cgroup), `BENCH_UNIT=... STATE=gone`, `KWIN_BENCH_UNITS_ACTIVE_NOW`; exit 3 if the live pids changed or the
scope is still active. Inside (session script of kwin-bench): refuses without the private bus / `/tmp/panel-rust-bench-*` runtime /
boundary (exit 125); starts the window-memory daemon (`WINDOW_MEMORY_BIN`, default `rust/target/debug/sky-window-memory`; outside: exit 2 when it is
not built) and loads the `sky-windows` KWin script on the PRIVATE bus (P39); optionally a private
plasmashell with panels removed (scenarios with `SCENARIO_NEEDS_PLASMASHELL=1`: wallpaper + kickoff host); starts `sky-panel` with
`WAYLAND_DEBUG=1`; runs the scenario; screenshot; `RESULT=<scenario> PASS|FAIL|SKIP`.

Each panel run writes its own events to `<base>.log` and its Wayland wire trace plus stray stderr to `<base>.wl.log`; `PANEL_LOG` and `PANEL_WIRE` name the current pair. Use `python3 lib/mergelog.py EVENTS WIRE` to inspect their shared timestamp order, with `--after-us EPOCH_US` to start at a wall-clock instant.

## Scenarios
| scenario | what | result rules |
|---|---|---|
| `smoke` | bench boots, helper + `sky-windows` on the private bus, panel (if built) matches R5 rows on 1 output | PASS; panel part SKIPped without binary |
| `surface` | plan 1.1: R5 rows + first request final + fractional scale, buffer by formula (checker computes it from the trace), viewport, blur, shadow, slide, cursor shape; 2 outputs at 1.0 and 1.4 (`lib/surfacecheck.py`) | needs binary |
| `layer` | R5 section 2.1 rows (2 outputs, scale 1.4) + idle commit rate | needs binary |
| `outputs` | plan 1.2: disable/enable Virtual-1, then Virtual-0 (internal via `SKY_FAKE_INTERNAL_OUTPUT`), then a fast double flap of each, then a client window that follows Virtual-1 away and back (unchanged sky-windows script); after every step live panels from three sources (wire `wl_output.name` of each layer surface's output, `panel-add/remove` lines, roster line) == kscreen-doctor's enabled outputs with the roles of the original rule, R5 + 1.1 rows hold (`lib/outputscheck.py`, `lib/outputs.sh`) | needs binary |
| `clamshell` | plan 1.2 (OUT-006): internal output off -> only a copy panel, `clamshell=true`; panel cold start with only the external output; internal back -> main again | needs binary |
| `crash` | plan 1.8: `kill -9` -> KWin work area released -> stale published files planted -> restart -> same surfaces (fingerprint equal), work area back, stale files removed, foreign file kept; same again after SIGTERM | needs binary |
| `fullscreen` | plan 1.7 (S1 section 5), 2 outputs: the REAL `sky-genmond` (`GENMOND_BIN`, default `rust/target/debug/sky-genmond`) + the real `sky-wallpaper-state.js` in the bench KWin publish `/org/sky/Genmon/state`; a fullscreen client (KWin layer 5) above the panels (layer 3), exclusive zone 47 on both outputs, the fire pauses ONLY on the output that carries the window (`fire-visible` events), follows the window to the other output, resumes on exit; a panel started under a fullscreen window takes the state from the `Get` reply (`lib/state.sh`) | needs binary; no plasmashell |
| `screen-off` | plan 1.7 (M2): real KWin DPMS (`kscreen-doctor --dpms off/on`, wake by input) -> `org_kde_kwin_dpms` events: per-output `screen-off`/`screen-on`, fire verdict, ZERO commits and ZERO context switches (all threads) of the panel while off (no timer, no probe), wake redraws each panel once (since 1.4: exactly one whole-buffer commit per panel; the fire/clock cell commits after it are not counted), a panel started while dark takes the state from the protocol (no stale value, no wake) | needs binary |
| `state-loss` | plan 1.7 / 40 section 5 item 5: genmond (real) and the screen locker (stand-in `lib/fake-screensaver.py`) appear, lock/unlock, die (kill -9), come back, die together; panel started into the loss state; every state shown by `fire-visible`/`genmon-owner`/`screensaver-owner` events, recovery without a panel restart | needs binary |
| `memgrow` | P63: a fresh panel without the trace, 2 outputs, all sources live; `PANEL_RUST_MEM_SECS` (1800) / `PANEL_RUST_MEM_STEP` (30) / `KWIN_BENCH_TIMEOUT` above it; one `MEM` line per sample (pss, rss, anon, vmdata, threads, [heap], 64 MB arenas, other anonymous, file-backed) and `$PANEL_BENCH_DIR/memgrow.csv` (`PANEL_RUST_MEM_COPY` copies it out); PASS = straight-line slope of the last half <= `PANEL_RUST_MEM_SLOPE_KB_PER_MIN` (5) | needs binary |
| `idle` | plan step 1.4 (M6): steady state, 2 outputs 2880x1800 (V1 at 1.4), real fire sheets and clock. Window 1 (WAYLAND_DEBUG, `PANEL_RUST_IDLE_SECS` = 60): commits, damage rectangles of every commit, frame requests per surface; `lib/idlecheck.py` checks every rectangle lies in the clock picture or the fire cell (the panel's own `scene` log line), fire 13..17.5 commits/s, clock 1/s, frame requests only with fire commits, no whole-surface commit. Window 2: screens off = fire hidden: ZERO commits/frames/attaches and ZERO context switches on every thread; wake brings the fire back. Window 3: a fresh panel WITHOUT the trace: CPU % (utime+stime), PSS/RSS/threads, context switches/s, next to the S1 section 6 / S2 section 4 numbers. Use `PANEL_RUST_BIN=rust/target/release/sky-panel` for the numbers | needs binary |
| `input` | plan step 1.5: the pointer matrix of R1 section 3.2 and the touch tap on the real panel (fake_input; 1 output 2880x1800, scale 1.4; `PANEL_BENCH_SCALE=` for 1.0). The panel logs its mouse areas (`event=hit-table`, layout px), `lib/hitaim.py` aims at them. Per Sky indicator: Left and Middle click, Right `event=unaccepted` (telegram: Left and Right click, Middle unaccepted), touch tap = ONE `event=click ... button=left source=touch`; the strip and a blank point: no event; hover lights only the item under the pointer (`event=light opacity=1.00` / `0.62`, hold-and-move); a press on a popup kind flips `event=underline`; the wheel over audio is `event=wheel`; wire: no `get_popup`, `set_shape` on enter, tablet seat requested. Pen is not injectable (P57, see `pen`). Click line: `sky-panel: event=click item=<id> button=<b> source=<pointer\|touch\|pen>` | needs binary |
| `kickoff` | S1 Q2 / V2: kickoff in a desktop containment, `invokeShortcut` open/close, popup role/position | runs without binary (plasmashell only) |
| `tooltip` | plan 2.5a / S1 section 3: holds the fake pointer on every item (scene fakes, `SKY_FIXED_TIME` = Wed 04 Nov 2026), `lib/tipcheck.py tooltip` asserts the wire of the tooltip window (toplevel + plasma role 5 + position + blur + shadow 10, one reused surface), size (clock 243x45), placement, delay 0.57-0.77 s, re-show <= 10 ms, hide path, no tooltip for apple/telegram/blank | PASS = 90 rows |
| `rclick` | plan 2.5b / S1 section 4: right click on clock, gpu, apple (menu), telegram, blank (none); `lib/tipcheck.py rclick` asserts xdg_popup.grab, positioner values, 192x37, right-edge clamp, placement (x+1, 47), dismissal, the entry's `event=settings-open` | PASS = 34 rows |
| `cost` | S1 Q6: PSS/RSS/threads/CPU of `sky-panel` (+ memory helper) over `PANEL_RUST_COST_SECS` | needs binary |
| `touch` | pointer/wheel/touch injection proven on a reference client (`input-probe`), then a tap on the panel | reference part runs without binary |
| `pen` | search for a pen/tablet path | SKIP (77) = «готового не нашёл» |
| `calendar-menu` | P196 item 1: a real click on the date item opens the own calendar (`own-menu state=placed ... size=384x328`, no `do=menu`); clicks computed from the placed x,y (logged): right arrow, a wheel step up (month back), month name -> picker -> March, year -> year face -> row 0; each must change the menu's rect between screenshots (PIL); a second click on the item closes it. Screenshots to `$PANEL_BENCH_OUT` (default `/tmp/panel-rust-bench-calendar-menu-out`) | needs binary |
| `time-menu` | P196 item 1: the clock menu (432x407, no `do=menu`, the seconds change the menu's rect within 2 s), "Time zone…" -> 432x707 in place, "Back" -> 432x407, "Calendar" -> 384x328, "Date & time settings" -> the `sky-panel-datetime` toplevel (client rect from a KWin script), its "Change…" -> the process ends, the menu opens at 432x707; on the stand-ins' `system-argv.log`: one `timedatectl show` state read per open, the window's command line carries the stand-in's zone (Asia/Tokyo) and it reads `timedatectl show -p NTP --value`, no write command in the whole run. SAFETY: "Sync now", zone rows, "Other… (Settings)", the switch and "Apply" are never clicked; a row is clicked only when the last placed size says its page (main 407 / zones 707), else the step FAILs unsent | needs binary |
| `osd-badge` | OSD-P 8 (the layout badge of the panel, 2 outputs, `SKY_OSD_HIDE_MS=4000`, bench KWin given us,ru,ua by the private kxkbrc): FIRST the runtime dir of script and panel is the private one; `sky-layout` 1/RU by tmp+rename -> `osd state=show name=RU ... size=147x94`, trace `get_layer_surface(.., 3, "sky-osd")`, `set_size(147, 94)`, `set_exclusive_zone(-1)`, interactivity 0, empty input region, the badge 147x94 centred on Virtual-0 (crop `osd-RU.png` into `$PANEL_BENCH_OUT`); the armed token -> `hide reason=input` + destroy; UA -> `hide reason=timer` after 3.5-5 s, UA again -> no show; EN then RU while visible -> one surface, the timer restarts; `sky-genmon/active-screen` Virtual-1 -> `move` + a new surface there, an unknown name -> Virtual-0; one `switchToNextLayout` (private bus) -> one show | needs binary |
| `probe-osd-old` | OSD-B part B, only when named: a fullscreen white GTK window; the new badge (panel) and then the installed old `~/.local/bin/sky-osd` (runtime dir `<private>/old`, so the panel does not see its trigger) are screenshotted; prints the padding pixel and the white beside it (opaque = 0,0,0; 0.90 over white = about 25,25,25). Bench fonts are fallbacks: the old badge has another size here | needs binary |
| `popup` | plan 2.4b (M10), without the menu daemon since 19.11: the panel owns `org.sky.PopupState` (`Get Json` null at start); the REAL sky-popups KWin script's first `Set` changes nothing published; real clicks on the panel's own menus: clock opens (`do=own-menu`, `own-menu state=placed`, published centre = the item within 4 px, y 47, `underline item=clock on=true`, `Get Json` follows), a second click closes (null, underline off), clock -> weather switches (observed: weather underline on / off / on, one null in between, two windows placed, the weather menu spans its item); the press flips the underline before the published state (optimistic, no flicker); a native popup (the real kickoff of the bench plasmashell, class org.kde.plasmashell, windowType 18) appearing while the clock menu is open: the own menu closes (clock off, one null) with no `popup-close-own-menu`, the published state follows the native popup, its close publishes null and the own menu does not come back. Inside a menu nothing is clicked | needs binary + plasmashell |
| `clicks` | plan 2.1b + 2.4a (M-int-5), without the menu daemon since 19.11: a Left click on every item of the table against recorders on the private bus: apple = `invokeShortcut(activate application launcher)` (kglobalaccel recorder), launcher = runApp (spawn log), command = its shell line, layout = `switchToNextLayout` (dbus-monitor), cpu/memory/gpu = `kitty --class btop-float -e btop`, wifi = `do=wifi-menu` + `wifi-menu state=open`, ping / weather / clock / date / power / battery / audio = `do=own-menu` + `own-menu state=placed` with the rect spanning the item's centre, closed by a second click on the item (null published); telegram / sni = the dock's rules; Middle on every item = nothing; Right on wifi opens no menu; the wheel over audio = kmix increase / decrease. Inside a menu nothing is clicked | needs binary |
| `shortcuts` | plan 2.6 (D-2), without the menu daemon since 19.11: wifi-menu / audio-menu / power-menu registered on the REAL kglobalaccel of the bench KWin (no conflict, listed by `/component/sky_panel`); `invokeShortcut` toggles the own window at the item: wifi-menu -> `do=wifi-menu`, `wifi-menu state=open`, a second press `state=closed`; audio-menu / power-menu -> `do=own-menu`, `own-menu state=placed` spanning the audio / battery item, a second press publishes null and places nothing; SIGTERM sets the actions inactive without an error; R-22: a key rebound on the bench service survives a restart, the other two keep their defaults | needs binary |

## Wire comparison (`lib/wlcheck.py`)
`check LOG [--namespace NS] [--outputs N]` compares every live layer surface with `lib/r5-rows.json` (R5-oracle-wire.md 2.1: layer 2,
anchor 13, size (0,47), zone 47, edge 1, margin 0, keyboard 0, configure height 47, viewport destination == configure, no
`set_buffer_scale`, input region = whole surface); namespace default `dock` (R5), override `SKY_PANEL_NAMESPACE`. `layers`, `idle`,
`episodes` print the state / commit rate / role requests per mark interval. Both libwayland (`[HH:MM:SS.us] {queue} -> iface#id.msg(...)`) and
wayland-backend (`[ms.us][rs] -> iface@id.msg(...)`) logs parse; verified on the R5 plasmashell oracle (passes its own rows with 2
outputs, fails with wrong counts) and on a real wayland-rs client log (R3 lnp-dock).

## Input
`lib/fake-input` (superset of `tools/spectre/fake-input/fake-click`): `move`, `left|right|middle`, `scroll`, `hold`, `tap`, `swipe`,
via `org_kde_kwin_fake_input` of the bench KWin. Facts measured here: KWin creates the fake device (seat caps pointer+keyboard+touch)
at bind and removes it at disconnect, so clients see `capabilities 2 -> 3 -> 7 -> ... -> 6 -> 2` around every gesture and bind
`wl_pointer`/`wl_touch` only then (the tool waits 250 ms after authenticate; without it `touch_down` is lost, `touch_up/motion` arrive).
The Rust panel must therefore handle seat capabilities appearing at runtime (plasmashell does). A touch is a real `wl_touch` sequence
(`touch_down/motion/up` reached `input-probe`), not a mouse emulation.

Pen / tablet: «готового не нашёл». `fake_input` (KWin 6.8.2 server, version 6) has no tablet requests; the bench KWin has no libinput
devices; a `uinput` tablet would be a host-wide device (the live KWin would see it; and `/dev/uinput` is `root:input`, user not in
`input`) so it is not used. Plan rows 1.5 pen/touch-specific behaviour stay 5.8 live rows, never «parity proven».

## Not verified
Everything that needs the built `sky-panel` (rows on the real binary, Rust-format log from `sky-panel`, `layer`/`outputs`/`cost` numbers,
touch on the panel); `pen`; `tooltip`/`rclick` have pass/fail rows (`lib/tipcheck.py`). Stand-in runs (a copy of `sleep` as the panel) exercised
only the plumbing (start, pid, cost sampling, negative control of the wire check).
