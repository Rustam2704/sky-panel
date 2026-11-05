# Rust panel bench (plan step 0.8)

Driver for `sky-panel` (the Rust top panel). Everything that starts KWin or any KDE binary goes through `tools/kwin-bench`
(bwrap, private D-Bus, private XDG dirs, own systemd scope). `tests/panel_bench/` (the plasmashell-panel bench) is untouched.

```sh
tests/panel_rust_bench/run.sh <scenario> [--outputs 1|2]
python3 -m unittest discover -s tests/panel_rust_bench -p 'test_*.py'     # guard + parser tests, no KDE binary started
```

Env: `PANEL_RUST_BIN` (default `rust/target/debug/sky-panel`; missing binary = panel assertions SKIP, `PANEL_RUST_REQUIRE_BIN=1` makes
it an error), `PANEL_RUST_ARGS`, `PANEL_RUST_SETTLE` (s), `PANEL_RUST_GEOM` (json {item: global logical x}), `PANEL_RUST_COST_SECS`,
`PANEL_RUST_IDLE_SECS`, `PANEL_RUST_OUTPUT_SETTLE` (s, default 3, after each output change), `SKY_FAKE_INTERNAL_OUTPUT` (connector names that get the main role; set by the scenarios that need it), `PANEL_BENCH_SIZE`, `PANEL_BENCH_SCALE`, `KWIN_BENCH_TIMEOUT`.

## What the driver does
Outside: refuses without executable `tools/kwin-bench` (exit 2); builds `lib/fake-input` + `lib/input-probe` into the run dir; exports
`KWIN_WAYLAND_NO_PERMISSION_CHECKS=1` (bench KWin only); prints `LIVE_PLASMASHELL_BEFORE/AFTER` (live plasmashell pids, excluding any
process in a `kwin-bench` cgroup), `BENCH_UNIT=... STATE=gone`, `KWIN_BENCH_UNITS_ACTIVE_NOW`; exit 3 if the live pids changed or the
scope is still active. Inside (session script of kwin-bench): refuses without the private bus / `/tmp/panel-rust-bench-*` runtime /
boundary (exit 125); starts `memory-helper.py` and loads the `sky-windows` KWin script on the PRIVATE bus (P39); optionally a private
plasmashell with panels removed (scenarios with `SCENARIO_NEEDS_PLASMASHELL=1`: wallpaper + kickoff host); starts `sky-panel` with
`WAYLAND_DEBUG=1` (`panel.wl.log`); runs the scenario; screenshot; `RESULT=<scenario> PASS|FAIL|SKIP`.

## Scenarios
| scenario | what | result rules |
|---|---|---|
| `smoke` | bench boots, helper + `sky-windows` on the private bus, panel (if built) matches R5 rows on 1 output | PASS; panel part SKIPped without binary |
| `surface` | plan 1.1: R5 rows + first request final + fractional scale, buffer by formula (checker computes it from the trace), viewport, blur, shadow, slide, cursor shape; 2 outputs at 1.0 and 1.4 (`lib/surfacecheck.py`) | needs binary |
| `layer` | R5 section 2.1 rows (2 outputs, scale 1.4) + idle commit rate | needs binary |
| `outputs` | plan 1.2: disable/enable Virtual-1, then Virtual-0 (internal via `SKY_FAKE_INTERNAL_OUTPUT`), then a fast double flap of each, then a client window that follows Virtual-1 away and back (unchanged sky-windows script); after every step live panels from three sources (wire `wl_output.name` of each layer surface's output, `panel-add/remove` lines, roster line) == kscreen-doctor's enabled outputs with the roles of the original rule, R5 + 1.1 rows hold (`lib/outputscheck.py`, `lib/outputs.sh`) | needs binary |
| `clamshell` | plan 1.2 (OUT-006): internal output off -> only a copy panel, `clamshell=true`; panel cold start with only the external output; internal back -> main again | needs binary |
| `crash` | plan 1.8: `kill -9` -> KWin work area released -> stale published files planted -> restart -> same surfaces (fingerprint equal), work area back, stale files removed, foreign file kept; same again after SIGTERM | needs binary |
| `fullscreen` | plan 1.7 (S1 section 5), 2 outputs: the REAL `sky-genmond` + the real `sky-wallpaper-state.js` in the bench KWin publish `/org/sky/Genmon/state`; a fullscreen client (KWin layer 5) above the panels (layer 3), exclusive zone 47 on both outputs, the fire pauses ONLY on the output that carries the window (`fire-visible` events), follows the window to the other output, resumes on exit; a panel started under a fullscreen window takes the state from the `Get` reply (`lib/state.sh`) | needs binary; no plasmashell |
| `screen-off` | plan 1.7 (M2): real KWin DPMS (`kscreen-doctor --dpms off/on`, wake by input) -> `org_kde_kwin_dpms` events: per-output `screen-off`/`screen-on`, fire verdict, ZERO commits and ZERO context switches (all threads) of the panel while off (no timer, no probe), wake redraws each panel once (since 1.4: exactly one whole-buffer commit per panel; the fire/clock cell commits after it are not counted), a panel started while dark takes the state from the protocol (no stale value, no wake) | needs binary |
| `state-loss` | plan 1.7 / 40 section 5 item 5: genmond (real) and the screen locker (stand-in `lib/fake-screensaver.py`) appear, lock/unlock, die (kill -9), come back, die together; panel started into the loss state; every state shown by `fire-visible`/`genmon-owner`/`screensaver-owner` events, recovery without a panel restart | needs binary |
| `pixels` | P64: the ORIGINAL plasmashell panel and the Rust panel in ONE bench (one KWin, one output 2880x1800 at 1.4, owner `panel.json`, the `sky` theme's flat black bar with the stock margins (`lib/original.sh`), the scene fakes (`lib/fakes.sh`) and the same wall clock, battery, /proc, net state: the original's private script copies read them (`lib/orig-fakes.py`)). The original is screenshotted when its bar has settled (two equal shots), stopped, the Rust panel started and screenshotted; `lib/pixelcmp.py` compares every item rectangle of the Rust `scene` line byte for byte (not compared: stock applets' columns, the stray clock pictures of the original's workspace/power slots, items named in `PANEL_RUST_PIXELS_ALLOW` = data not identical, default weather: art, P66). `lib/make-gpu-oracle.py <run dir> <out dir>` turns a run into `oracle/gpu/` for `tests/gpu_oracle.rs`. `QSG_INFO=1` is on: plasmashell's log shows the scene graph backend (OpenGL on the real GPU) | needs binary |
| `memgrow` | P63: a fresh panel without the trace, 2 outputs, all sources live; `PANEL_RUST_MEM_SECS` (1800) / `PANEL_RUST_MEM_STEP` (30) / `KWIN_BENCH_TIMEOUT` above it; one `MEM` line per sample (pss, rss, anon, vmdata, threads, [heap], 64 MB arenas, other anonymous, file-backed) and `$PANEL_BENCH_DIR/memgrow.csv` (`PANEL_RUST_MEM_COPY` copies it out); PASS = straight-line slope of the last half <= `PANEL_RUST_MEM_SLOPE_KB_PER_MIN` (5) | needs binary |
| `idle` | plan step 1.4 (M6): steady state, 2 outputs 2880x1800 (V1 at 1.4), real fire sheets and clock. Window 1 (WAYLAND_DEBUG, `PANEL_RUST_IDLE_SECS` = 60): commits, damage rectangles of every commit, frame requests per surface; `lib/idlecheck.py` checks every rectangle lies in the clock picture or the fire cell (the panel's own `scene` log line), fire 13..17.5 commits/s, clock 1/s, frame requests only with fire commits, no whole-surface commit. Window 2: screens off = fire hidden: ZERO commits/frames/attaches and ZERO context switches on every thread; wake brings the fire back. Window 3: a fresh panel WITHOUT the trace: CPU % (utime+stime), PSS/RSS/threads, context switches/s, next to the S1 section 6 / S2 section 4 numbers. Use `PANEL_RUST_BIN=rust/target/release/sky-panel` for the numbers | needs binary |
| `input` | plan step 1.5: the pointer matrix of R1 section 3.2 and the touch tap on the real panel (fake_input; 1 output 2880x1800, scale 1.4; `PANEL_BENCH_SCALE=` for 1.0). The panel logs its mouse areas (`event=hit-table`, layout px), `lib/hitaim.py` aims at them. Per Sky indicator: Left and Middle click, Right `event=unaccepted` (telegram: Left and Right click, Middle unaccepted), touch tap = ONE `event=click ... button=left source=touch`; the strip and a blank point: no event; hover lights only the item under the pointer (`event=light opacity=1.00` / `0.62`, hold-and-move); a press on a popup kind flips `event=underline`; the wheel over audio is `event=wheel`; wire: no `get_popup`, `set_shape` on enter, tablet seat requested. Pen is not injectable (P57, see `pen`). Click line: `sky-panel: event=click item=<id> button=<b> source=<pointer\|touch\|pen>` | needs binary |
| `kickoff` | S1 Q2 / V2: kickoff in a desktop containment, `invokeShortcut` open/close, popup role/position | runs without binary (plasmashell only) |
| `tooltip` | plan 2.5a / S1 section 3: holds the fake pointer on every item (scene fakes, `SKY_FIXED_TIME` = Wed 04 Nov 2026), `lib/tipcheck.py tooltip` asserts the wire of the tooltip window (toplevel + plasma role 5 + position + blur + shadow 10, one reused surface), size (clock 243x45), placement, delay 0.57-0.77 s, re-show <= 10 ms, hide path, no tooltip for apple/telegram/blank | PASS = 90 rows |
| `rclick` | plan 2.5b / S1 section 4: right click on clock, gpu, apple (menu), telegram, blank (none); `lib/tipcheck.py rclick` asserts xdg_popup.grab, positioner values, 192x37, right-edge clamp, placement (x+1, 47), dismissal, the entry's `event=settings-open` | PASS = 34 rows |
| `cost` | S1 Q6: PSS/RSS/threads/CPU of `sky-panel` (+ memory helper) over `PANEL_RUST_COST_SECS` | needs binary |
| `touch` | pointer/wheel/touch injection proven on a reference client (`input-probe`), then a tap on the panel | reference part runs without binary |
| `pen` | search for a pen/tablet path | SKIP (77) = «готового не нашёл» |

## Original-panel scenarios (plan steps 0.5, 0.9, 0.10)
These run the ORIGINAL panel (private plasmashell + the repo's rendered Sky plasmoids from `tools/desktop.py build`, owner `panel.json` and
`launchers.json` copied read-only, `sky-genmond`/`sky-popupd`/`sysqd`/`netqd`/`sky-layout-badges` on the private bus/runtime) instead of `sky-panel`
(`SCENARIO_ORIGINAL_PANEL=1`; `lib/original.sh`; observation hooks are injected into the PRIVATE copies of the dock/indicator QML by
`lib/original-hooks.py`, never into the repo). Outputs: Virtual-1 2880x1800 scale 1.4 (logical 2057 wide; kscreen prints 2058) + Virtual-0 scale 1.0.
| scenario | what | output dir (`PANEL_BENCH_OUT` overrides) |
|---|---|---|
| `geom-owner` | slot / picture / mouse-area rects per item, `Screen.name`, leadingGap/trayComp effect (`lib/geomtable.py`) | `work/2026-11-04-panel-rust/oracle/geom-owner/` (compare two runs with `lib/geomdiff.py`) |
| `probe-dock` | dock hover window list wire (kitty window) + hide path | `.../oracle/probes/dock/` |
| `probe-tooltip` | hover every item: tooltip surfaces, position, timing, hide path, items without `<tool>` | `.../oracle/probes/tooltip/` |
| `probe-rclick` | right click apple / telegram / strip / clock | `.../oracle/probes/rclick/` |
| `probe-surface` | shadow/slide/blur/cursor-shape of the panel layer surfaces, keyboard-interactivity transitions | `.../oracle/probes/surface/` |
| `kickoff-place` | launcher popup position: panel kickoff per output (+ disable/re-enable), then desktop-hosted kickoff and the `addWidget(x,y,w,h)` lever | `.../oracle/kickoff-place/` |
Wire tools: `lib/probewire.py` (all requests per surface per mark interval), `lib/probesummary.py` (episodes), `lib/popuppos.py` (role-7 popup positions).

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
