#!/usr/bin/env python3
"""geomdiff.py <dirA> <dirB>: compare the geom-*.json of two geom-owner runs rect by rect (slot, pictures, mouse areas), ignoring
picture file names (content hashes) and the structure of invisible items. Prints max |delta| per field and exits 1 when any rect
differs by more than 0 px."""
import json
import sys
from pathlib import Path

a, b = Path(sys.argv[1]), Path(sys.argv[2])
bad = 0
total = 0
for fa in sorted(a.glob("geom-*.json")):
    fb = b / fa.name
    if not fb.exists():
        print("MISSING", fb); bad += 1; continue
    ja, jb = json.loads(fa.read_text()), json.loads(fb.read_text())
    if len(ja["slots"]) != len(jb["slots"]):
        print(fa.name, "slot count", len(ja["slots"]), len(jb["slots"])); bad += 1; continue
    worst = 0.0
    for sa, sb in zip(ja["slots"], jb["slots"]):
        pairs = [(sa["slot"], sb["slot"], "slot")]
        for key in ("pictures", "mouse"):
            if len(sa[key]) != len(sb[key]):
                print(fa.name, "#%d" % sa["n"], key, "count", len(sa[key]), len(sb[key])); bad += 1; continue
            pairs += [(x, y, key) for x, y in zip(sa[key], sb[key])]
        for x, y, key in pairs:
            for f in ("x", "y", "w", "h"):
                total += 1
                d = abs(x[f] - y[f])
                worst = max(worst, d)
                if d > 0:
                    print("DIFF", fa.name, "#%d %s %s %s: %s vs %s" % (sa["n"], sa["kind"], key, f, x[f], y[f])); bad += 1
    oa, ob = ja.get("orphans", []), jb.get("orphans", [])
    if len(oa) != len(ob):
        print(fa.name, "orphan area count", len(oa), len(ob)); bad += 1
    for x, y in zip(oa, ob):
        for f in ("x", "y", "w", "h"):
            total += 1
            if abs(x[f] - y[f]) > 0:
                print("DIFF", fa.name, "orphan", x["cls"], f, x[f], y[f]); bad += 1
    print("%s: %d slots, max |delta| = %.4f px" % (fa.name, len(ja["slots"]), worst))
print("COMPARED_RECT_FIELDS=%d DIFFS=%d" % (total, bad))
sys.exit(1 if bad else 0)
