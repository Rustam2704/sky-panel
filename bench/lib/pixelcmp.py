#!/usr/bin/env python3
"""pixelcmp.py <original.png> <rust.png> <rust panel log> <output name> <out dir> <tree.txt> <panels.json> [--allow item[=reason],...]
The `pixels` scenario's checker: the ORIGINAL plasmashell panel and the Rust panel were screenshotted in the same bench (same
output, same KWin, same panel.json, same fake data); for every item rectangle of the Rust panel's own `scene` line (device px) the two
crops must be byte-equal. Prints one line per item (`PIXELS <item> equal|DIFF px=.. max_delta=..`), writes
<out>/<item>-orig-rust-diff.png for every differing item and exits 1 when a non-allowed item differs. `--allow` names items whose DATA
could not be forced identical (the reason is printed with the verdict).
What is NOT compared (the original draws things the Rust panel does not have yet, or that are artefacts of the bench profile):
  * the STOCK applets of the panel (widget types `org.kde.plasma.*` of panels.json: kickoff, spacer, system tray): their slot columns
    (the native tray's chevrons and icons are step 4.x);
  * the pictures the original's own `power` and `workspace` indicators show in the bench (they have no genmon file of their own and show
    the shared clock picture): every visible QQuickImage of tree.txt whose rectangle is not within 3 px of an item rectangle of the scene line.
The masks are listed in the output (`PIXELS mask ...`)."""
import json, os, re, sys
from PIL import Image, ImageChops

orig_png, rust_png, log, output, out, tree_txt, panels_json = sys.argv[1:8]
allow = {}
if len(sys.argv) > 9 and sys.argv[8] == "--allow":
    for a in sys.argv[9].split(","):
        if a:
            k, _, why = a.partition("=")
            allow[k] = why or "data not identical"
lines = [l for l in open(log, errors="replace") if "event=scene " in l and f"output={output} " in l]
if not lines:
    print(f"FAIL no scene line for {output}"); sys.exit(1)
rects = {n: tuple(map(int, (a, b, c, d))) for n, a, b, c, d in re.findall(r"(\w+)=(\d+),(\d+),(\d+),(\d+)", lines[-1].split('rects="', 1)[1])}
buf = re.search(r"buffer=(\d+)x(\d+)", lines[-1])
dev_w, dev_h = int(buf[1]), int(buf[2])
a = Image.open(orig_png).convert("RGB"); b = Image.open(rust_png).convert("RGB")
tree = [l.split("qml: ", 1)[-1] for l in open(tree_txt, errors="replace") if "S1TREE" in l]
win = re.search(r"win=(\d+)x(\d+)", next(l for l in tree if "S1TREE_BEGIN" in l))
sx, sy = dev_w / int(win[1]), dev_h / int(win[2])
ROW = re.compile(r" d=(?P<d>\d+) cls=(?P<cls>\S+).*? vis=(?P<vis>\w+) op=\S+ lx=(?P<x>\S+) ly=(?P<y>\S+) w=(?P<w>\S+) h=(?P<h>\S+)(?: src=(?P<src>.*?) sourceSize)?")
rows = [m for m in (ROW.search(l) for l in tree if "S1TREE " in l) if m]
top = min(int(r["d"]) for r in rows if r["cls"].startswith("AppletContainer"))
containers = [r for r in rows if r["cls"].startswith("AppletContainer") and int(r["d"]) == top]
widgets = json.load(open(panels_json))[0]["widgets"]
masks = []   # (name, device rectangle) not compared
if len(containers) == len(widgets):
    for r, w in zip(containers, widgets):
        if w["type"].startswith("org.kde.plasma.") and r["vis"] == "true":
            x, wd = float(r["x"]), float(r["w"])
            masks.append((w["type"].rsplit(".", 1)[-1], (int(x * sx), 0, int((x + wd) * sx) + 1, dev_h)))
else:
    print(f"PIXELS WARN container count {len(containers)} != widget count {len(widgets)}: no native-applet masks")
for r in rows:
    src = (r["src"] or "").split("?")[0]
    if r["vis"] != "true" or not src.endswith((".svg", ".png")) or any(k in src for k in ("basilisk", "system-shutdown", "blank.svg", "telegram")):
        continue
    x0, y0 = float(r["x"]) * sx, float(r["y"]) * sy
    box = (int(x0), int(y0), int(x0 + float(r["w"]) * sx) + 1, int(y0 + float(r["h"]) * sy) + 1)
    if not any(all(abs(p - q) <= 3 for p, q in zip(box, rr)) for rr in rects.values()):
        masks.append((os.path.basename(src), box))
for name, box in masks:
    print(f"PIXELS mask {name} {box}")
want = ["wifi", "ping", "cpu", "memory", "gpu", "weather", "battery", "audio", "layout", "date", "clock"]
os.makedirs(out, exist_ok=True)
rc = 0
for k in want:
    if k not in rects:
        print(f"PIXELS {k} FAIL no rectangle in the scene line"); rc = 1; continue
    box = rects[k]
    ca, cb = a.crop(box), b.crop(box)
    # an item whose DATA is not identical (--allow) also paints into the crops of its neighbours: its rectangle is not compared there
    others = [("allowed " + n, rects[n]) for n in allow if n in rects and n != k]
    for _, m in masks + others:   # masked pixels are painted the same colour in both crops
        ix0, iy0, ix1, iy1 = max(m[0], box[0]), max(m[1], box[1]), min(m[2], box[2]), min(m[3], box[3])
        if ix1 > ix0 and iy1 > iy0:
            fill = Image.new("RGB", (ix1 - ix0, iy1 - iy0), (255, 0, 255))
            ca.paste(fill, (ix0 - box[0], iy0 - box[1])); cb.paste(fill, (ix0 - box[0], iy0 - box[1]))
    d = ImageChops.difference(ca, cb)
    px = [p for p in (d.get_flattened_data() if hasattr(d, "get_flattened_data") else d.getdata()) if p != (0, 0, 0)]
    if not px:
        print(f"PIXELS {k} equal rect={box}")
        continue
    mx = max(max(p) for p in px)
    tag = "DIFF-ALLOWED (%s)" % allow[k] if k in allow else "DIFF"
    print(f"PIXELS {k} {tag} px={len(px)} of {ca.width * ca.height} max_delta={mx} diff_bbox={d.getbbox()} rect={box}")
    w, h = ca.size
    sheet = Image.new("RGB", (w * 3 + 8, h), (255, 0, 255))
    sheet.paste(ca, (0, 0)); sheet.paste(cb, (w + 4, 0)); sheet.paste(d.point(lambda v: min(255, v * 8)), (2 * w + 8, 0))
    sheet.resize((sheet.width * 6, sheet.height * 6), Image.NEAREST).save(f"{out}/{k}-orig-rust-diff.png")
    if k not in allow:
        rc = 1
sys.exit(rc)
