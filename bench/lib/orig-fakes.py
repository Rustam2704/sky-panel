#!/usr/bin/env python3
"""orig-fakes.py <private bin dir>: make the ORIGINAL panel's data sources read the bench's fakes (pixels scenario).
Only the PRIVATE copies in the run dir are edited, never the repo. The fakes are the ones `lib/fakes.sh` makes for the Rust panel, so
both panels draw the same state:
  * panel-clock, panel-date: the wall clock `printf '%(..)T' -1` -> `$SKY_FAKE_EPOCH` (the Rust panel: SKY_FIXED_TIME)
  * panel-battery: `date +%s%3N` -> `$SKY_FAKE_MS`, the adapters' `online` files -> `$SKY_FAKE_POWER_SUPPLY`; the renderer is started
    through a launcher that redirects `glob('/sys/class/power_supply/..')` and `time.time()` (the way tools/panel-fixtures-gen.py runs it)
    and is called from the repo copy (the stock wrapper calls the owner's INSTALLED ~/.local/bin copy)
  * sysqd: /proc/stat and /proc/meminfo -> `$SKY_FAKE_PROC`
  * netqd: /proc/net/* and /sys/class/net -> `$SKY_FAKE_PROC/net`, `$SKY_FAKE_SYS` (absent files = no interface); a `ping` that never
    answers is put first in the PATH (the Rust panel's net loop has no ICMP reply in the bench either: both show the "measuring" state)
Every replacement must hit exactly once, otherwise the original changed under us and the script stops."""
import os, re, stat, sys
from pathlib import Path

bin_dir = Path(sys.argv[1])


def patch(name, subs):
    p = bin_dir / name
    s = p.read_text()
    for old, new in subs:
        if s.count(old) < 1:
            sys.exit(f"orig-fakes: {name}: {old!r} not found")
        s = s.replace(old, new)
    p.write_text(s)


# the stock wrappers call the owner's INSTALLED ~/.local/bin renderers; the repo copies are the original under test
for name in ("panel-clock", "panel-date"):
    t = (bin_dir / name).read_text()
    t = re.sub(r"/home/[^ ]*/\.local/bin/(panel-(?:clock|date)-render)", r'"$SKY_PANEL_BIN/\1"', t)
    (bin_dir / name).write_text(t)
patch("panel-clock", [("%Y)T' -1", "%Y)T' \"$SKY_FAKE_EPOCH\"")])
# panel-date-render takes the day as its second argument (datetime.date.today() otherwise)
patch("panel-date", [("'%(%F)T' -1", "'%(%F)T' \"$SKY_FAKE_EPOCH\""), ('panel-date-render" "$run/panel-date.svg"', 'panel-date-render" "$run/panel-date.svg" "$today"')])
patch("panel-battery", [("now_ms=$(date +%s%3N)", "now_ms=$SKY_FAKE_MS"),
                        ("/sys/class/power_supply/*/online", "$SKY_FAKE_POWER_SUPPLY/*/online")])
text = (bin_dir / "panel-battery").read_text()
text = re.sub(r"/home/[^ ]*/\.local/bin/panel-battery-render", '"$SKY_PANEL_BIN/panel-battery-render"', text)
(bin_dir / "panel-battery").write_text(text)
real = bin_dir / "panel-battery-render"
real.rename(bin_dir / "panel-battery-render.real")
real.write_text('''#!/usr/bin/env python3
import glob, os, runpy, sys, time
_fake = os.environ["SKY_FAKE_POWER_SUPPLY"]
_glob = glob.glob
glob.glob = lambda pattern, *a, **k: _glob(pattern.replace("/sys/class/power_supply", _fake), *a, **k)
time.time = lambda: int(os.environ["SKY_FAKE_MS"]) / 1000
runpy.run_path(os.path.join(os.path.dirname(os.path.realpath(__file__)), "panel-battery-render.real"), run_name="__main__")
''')
real.chmod(real.stat().st_mode | stat.S_IXUSR)
patch("sysqd", [('open("/proc/stat")', 'open(os.environ["SKY_FAKE_PROC"] + "/stat")'),
                ('open("/proc/meminfo")', 'open(os.environ["SKY_FAKE_PROC"] + "/meminfo")')])
patch("netqd", [('open("/proc/net/wireless")', 'open(os.environ["SKY_FAKE_PROC"] + "/net/wireless")'),
                ('open("/proc/net/route")', 'open(os.environ["SKY_FAKE_PROC"] + "/net/route")'),
                ('open("/proc/net/dev")', 'open(os.environ["SKY_FAKE_PROC"] + "/net/dev")'),
                ('open(f"/sys/class/net/{iface}/speed")', 'open(os.environ["SKY_FAKE_SYS"] + f"/class/net/{iface}/speed")')])
ping = bin_dir / "ping"
ping.write_text("#!/bin/sh\nexec sleep 100000\n")
ping.chmod(ping.stat().st_mode | stat.S_IXUSR)
print("orig-fakes: clock date battery sysqd netqd ping patched")
