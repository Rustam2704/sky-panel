#!/usr/bin/env python3
"""geomtable.py <plasmashell.log> <panels.json> <out-dir>: tables from the S1TREE / BENCH_GEOMETRY lines written by the
observation hooks (lib/original-hooks.py) in the bench plasmashell log.
Per panel window and per applet slot (AppletContainer): slot rect, every image rect (the PICTURE: QQuickImage, sourceSize),
every MouseArea rect, widget type/kind (from panels.json). Rects are panel-window-local logical px (window = whole panel
surface); `x_phys` = x * window DPR. Writes geom-<panel>.json and geom-<panel>.txt; prints the text tables."""
import json
import re
import sys
from pathlib import Path

log = Path(sys.argv[1]).read_text(errors="replace").splitlines()
panels = json.loads(Path(sys.argv[2]).read_text())
out = Path(sys.argv[3])
out.mkdir(parents=True, exist_ok=True)
LINE = re.compile(r"S1TREE screen=(\S+) d=(\d+) cls=(.*?) obj=(.*?) vis=(\w+) op=(\S+) lx=(\S+) ly=(\S+) w=(\S+) h=(\S+)(?: src=(.*?) sourceSize=(\S+) painted=(\S+) smooth=(\w+))?$")
trees, cur = [], None
geometry = []
for line in log:
    if "S1TREE_BEGIN" in line:
        cur = {"hdr": line[line.index("S1TREE_BEGIN"):], "items": []}
        trees.append(cur)
    elif "S1TREE_END" in line:
        cur = None
    elif "S1TREE " in line and cur is not None:
        m = LINE.search(line[line.index("S1TREE "):])
        if not m:
            print("UNPARSED", line[:200], file=sys.stderr)
            continue
        d = int(m[2])
        stack = cur.setdefault("stack", [])
        while stack and stack[-1][0] >= d:
            stack.pop()
        eff = float(m[6]) * (stack[-1][1] if stack else 1.0)
        stack.append((d, eff))
        cur["items"].append(dict(screen=m[1], d=d, cls=m[3], obj=m[4], vis=m[5] == "true", op=float(m[6]), eff_op=eff, x=float(m[7]), y=float(m[8]),
                                 w=float(m[9]), h=float(m[10]), src=m[11], sourceSize=m[12], painted=m[13], smooth=m[14]))
    elif "BENCH_GEOMETRY " in line:
        geometry.append(dict(kv.split("=", 1) for kv in line[line.index("BENCH_GEOMETRY ") + 15:].split()))


def dpr(tree):
    return float(re.search(r"winDpr=(\S+)", tree["hdr"])[1])


def win(tree):
    return re.search(r" win=(\d+)x(\d+)", tree["hdr"]).groups()


# panels: pair each tree with its panel by window width order is NOT used; panels.json carries the screen index and the
# trees carry winDpr + window width, which is how a panel is told from another (V1 = 1.4, V0 = 1.0)
rows_all = {}
text = []
for tree in sorted(trees, key=lambda t: (-dpr(t), -int(win(t)[0]))):
    d = dpr(tree)
    wpx = int(win(tree)[0])
    name = f"dpr{d:g}-w{wpx}"
    items = tree["items"]
    containers = [i for i, it in enumerate(items) if it["cls"].startswith("AppletContainer")]
    candidates = [p for p in panels if len(p["widgets"]) == len(containers)]
    panel = candidates[0] if len(candidates) == 1 else None
    if panel is None:   # two panels with equal widget counts: take the one not used yet in screen order
        used = rows_all.get("_used", set())
        panel = next((p for p in sorted(candidates, key=lambda p: -p["screen"]) if p["id"] not in used), None)
        rows_all.setdefault("_used", set()).add(panel["id"] if panel else None)
    rows = []
    for n, start in enumerate(containers):
        c = items[start]
        end = containers[n + 1] if n + 1 < len(containers) else len(items)
        # descendants = items after the container until depth <= container depth
        sub = []
        for it in items[start + 1:end]:
            if it["d"] <= c["d"]:
                break
            sub.append(it)
        widget = panel["widgets"][n] if panel else {"type": "?", "kind": "?"}
        row = dict(n=n, widget=widget["type"], kind=widget.get("kind") or widget.get("extraItems") or "", id=widget.get("id"),
                   slot=dict(x=c["x"], y=c["y"], w=c["w"], h=c["h"]),
                   pictures=[dict(cls=s["cls"], x=s["x"], y=s["y"], w=s["w"], h=s["h"], vis=s["vis"], eff_op=round(s["eff_op"], 3), src=s["src"], sourceSize=s["sourceSize"],
                                  painted=s["painted"]) for s in sub if s["cls"].startswith("QQuickImage") or "Image" in s["cls"] and s["src"]],
                   mouse=[dict(cls=s["cls"], x=s["x"], y=s["y"], w=s["w"], h=s["h"], vis=s["vis"], eff_op=round(s["eff_op"], 3)) for s in sub if "MouseArea" in s["cls"] or "ToolTipArea" in s["cls"] or "HoverHandler" in s["cls"] or "TapHandler" in s["cls"]])
        rows.append(row)
    # items that are NOT under any AppletContainer but are mouse/tooltip/geometry areas: reparented by the indicators (PanelGeometry parent =
    # window content item when trayComp > 0: the hit areas of wifi/battery/audio live here, not in their slots)
    in_slot = set()
    for n, start in enumerate(containers):
        end = containers[n + 1] if n + 1 < len(containers) else len(items)
        for k in range(start, end):
            if k == start or items[k]["d"] > items[start]["d"]:
                in_slot.add(k)
            else:
                break
    orphans = [dict(cls=it["cls"], d=it["d"], x=it["x"], y=it["y"], w=it["w"], h=it["h"], vis=it["vis"], eff_op=round(it["eff_op"], 3))
               for k, it in enumerate(items) if k not in in_slot and it["d"] >= 2
               and ("MouseArea" in it["cls"] or "ToolTipArea" in it["cls"] or "Geometry" in it["cls"] or "HoverHandler" in it["cls"] or "TapHandler" in it["cls"] or "DropArea" in it["cls"])]
    structure = [dict(cls=i["cls"], d=i["d"], x=i["x"], y=i["y"], w=i["w"], h=i["h"]) for i in items
                 if i["d"] <= 5 and (i["cls"] in ("Panel", "ContainmentItem", "DeclarativeDropArea", "QQuickGridLayout") or i["d"] == 5 and i["w"] > 100)]
    result = dict(header=tree["hdr"], dpr=d, window_w=wpx, window_h=int(win(tree)[1]), panel_id=panel["id"] if panel else None,
                  screen=items[0]["screen"] if items else None, slots=rows, structure=structure, orphans=orphans)
    (out / f"geom-{name}.json").write_text(json.dumps(result, indent=1, sort_keys=True) + "\n")
    lines = [f"## {name}: {tree['hdr']}  panel={result['panel_id']}", "",
             "%-3s %-30s %-10s %9s %8s %5s | %9s %8s | %s" % ("#", "widget", "kind", "x_log", "w_log", "h", "x_phys", "w_phys", "gap_prev_log")]
    prev = None
    for r in rows:
        s = r["slot"]
        gap = "" if prev is None else "%.2f" % (s["x"] - (prev["x"] + prev["w"]))
        lines.append("%-3d %-30s %-10s %9.2f %8.2f %5.2f | %9.1f %8.1f | %s" % (r["n"], r["widget"], r["kind"], s["x"], s["w"], s["h"], s["x"] * d, s["w"] * d, gap))
        prev = s
    lines += ["", "pictures (QQuickImage with a source) and mouse areas per slot, panel-window-local logical px (x,y,w,h):"]
    for r in rows:
        for p in r["pictures"]:
            if p["src"]:
                lines.append("  #%-2d %-10s IMAGE %-40.40s rect=(%.2f,%.2f,%.2f,%.2f) vis=%s opacity=%s sourceSize=%s painted=%s" % (r["n"], r["kind"], p["src"].rsplit("/", 1)[-1], p["x"], p["y"], p["w"], p["h"], p["vis"], p["eff_op"], p["sourceSize"], p["painted"]))
        for m in r["mouse"]:
            lines.append("  #%-2d %-10s %-18s rect=(%.2f,%.2f,%.2f,%.2f) vis=%s opacity=%s" % (r["n"], r["kind"], m["cls"], m["x"], m["y"], m["w"], m["h"], m["vis"], m["eff_op"]))
    lines += ["", "areas outside every slot (reparented / containment level), panel-window-local logical px:"]
    lines += ["  d=%d %-28s rect=(%.2f,%.2f,%.2f,%.2f) vis=%s opacity=%s" % (o["d"], o["cls"], o["x"], o["y"], o["w"], o["h"], o["vis"], o["eff_op"]) for o in orphans]
    lines += ["", "structure:"] + ["  d=%d %-22s x=%.2f y=%.2f w=%.2f h=%.2f" % (s["d"], s["cls"], s["x"], s["y"], s["w"], s["h"]) for s in structure]
    text.append("\n".join(lines))
# BENCH_GEOMETRY: per indicator Screen.name / DPR / leadingGap / trayComp as the applet itself reports them (P50: not copied)
gl = ["## BENCH_GEOMETRY (applet-side values; Screen.name is NOT reliable, P50)"]
for g in geometry:
    gl.append("  kind=%s Screen.name=%s windowScreen=%s Screen.dpr=%s winDpr=%s leadingGap=%s trayComp=%s item.x(global)=%s item.width=%s image=%s sourceSize=%s" % (
        g.get("kind"), g.get("screen"), g.get("windowScreen"), g.get("dpr"), g.get("winDpr"), g.get("gap"), g.get("tray"), g.get("x"), g.get("width"), g.get("image"), g.get("sourceSize")))
text.append("\n".join(gl))
(out / "geom-tables.txt").write_text("\n\n".join(text) + "\n")
print("\n\n".join(text))
print(f"TREES={len(trees)} GEOMETRY_LINES={len(geometry)}")
