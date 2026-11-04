#!/usr/bin/env python3
"""slotpos.py GEOMDIR v0|v1 NAME [N]: global logical centre "x y" of a slot of the ORIGINAL panel, from geom-*.json (geomtable.py).
NAME = indicator kind (apple, clock, ...), kickoff, spacer, dock, tray-wifi/tray-battery/tray-audio (native trays), or dock-slot with N
(the N-th 44x44 mouse area of the dock, left to right). v0 = the panel at x=0 (scale 1.0, 2880 wide), v1 = the panel right of it
(scale 1.4, origin x = 2880)."""
import json
import sys
from pathlib import Path

d, which, name = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
path = sorted(d.glob("geom-dpr1-w*.json" if which == "v0" else "geom-dpr1.4-*.json"))[0]
j = json.loads(path.read_text())
origin = 0 if which == "v0" else 2880
tray = {"tray-wifi": "networkmanagement", "tray-battery": "plasma.battery", "tray-audio": "plasma.volume"}
for r in j["slots"]:
    s = r["slot"]
    if name.startswith("pic-"):   # centre of the drawn picture (it can sit outside the slot: the tray compensation shifts it left)
        if r["kind"] == name[4:]:
            pics = [q for q in r["pictures"] if q["vis"] and q["w"] > 0 and q["h"] > 0 and q["src"] and "basilisk" not in q["src"] and "shutdown" not in q["src"]]
            q = pics[0]
            print("%d %d" % (round(origin + q["x"] + q["w"] / 2), round(q["y"] + q["h"] / 2))); sys.exit(0)
        continue
    if name == "dock-slot":
        if "dock" in r["widget"]:
            areas = sorted((m for m in r["mouse"] if abs(m["w"] - 44) < .5 and abs(m["h"] - 44) < .5), key=lambda m: m["x"])
            m = areas[int(sys.argv[4])]
            print("%d %d" % (round(origin + m["x"] + m["w"] / 2), round(m["y"] + m["h"] / 2))); sys.exit(0)
    elif name in tray:
        if tray[name] in (r["kind"] or ""):
            print("%d %d" % (round(origin + s["x"] + s["w"] / 2), round(s["y"] + s["h"] / 2))); sys.exit(0)
    elif r["kind"] == name or (name in ("kickoff", "spacer", "dock") and name in r["widget"]):
        print("%d %d" % (round(origin + s["x"] + s["w"] / 2), round(s["y"] + s["h"] / 2))); sys.exit(0)
sys.exit("slotpos: no slot " + name)
