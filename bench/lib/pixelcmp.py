#!/usr/bin/env python3
"""pixelcmp.py <original.png> <rust.png> <rust panel log> <output name> <out dir> <tree.txt> <panels.json> [--allow item[=reason],...] [--info]
The `pixels` scenario's checker: the ORIGINAL plasmashell panel and the Rust panel were screenshotted in the same bench (same
output, same KWin, same panel.json, same fake data); for every item rectangle of the Rust panel's own `scene` line (device px) the two
crops must be byte-equal. Prints one line per item (`PIXELS <item> equal|DIFF px=.. max_delta=..`), writes
<out>/<item>-orig-rust-diff.png for every differing item and exits 1 when a non-allowed item differs. `--allow` names items whose DATA
could not be forced identical (the reason is printed with the verdict). `--info`: the items are reported (`PIXELS info ...`) but
their differences do not fail the run (an output whose scale the 10-item oracle was never made for); the launchers (step 2.R2) are
always compared.
Step 2.R2: every `launcher` rectangle of the scene line (the Rust panel's icon rectangle) is compared with its crop of the original,
padded by LAUNCHER_PAD device px on every side: the original's Kirigami.Icon quad must cover exactly the same pixels, and the padding
must be the bar's own black in both. With two outputs the S1TREE block of the panel window whose `winDpr` is the output's `dpr` is read
(`Screen.name` of the dock item is `Virtual-0` for both windows), and the panels.json entry whose widget count matches the containers.
What is NOT compared (the original draws things the Rust panel does not have yet, or that are artefacts of the bench profile):
  * the STOCK applets of the panel (widget types `org.kde.plasma.*` of panels.json: kickoff, spacer, system tray): their slot columns
    (the native tray's chevrons and icons are step 4.x);
  * the pictures the original's own `power` and `workspace` indicators show in the bench (they have no genmon file of their own and show
    the shared clock picture): every visible QQuickImage of tree.txt whose rectangle is not within 3 px of an item rectangle of the scene line.
The masks are listed in the output (`PIXELS mask ...`)."""
import json, os, re, sys
from PIL import Image, ImageChops

LAUNCHER_PAD = 5
orig_png, rust_png, log, output, out, tree_txt, panels_json = sys.argv[1:8]
allow = {}
info_only = "--info" in sys.argv[8:]
rest = [a for a in sys.argv[8:] if a != "--info"]
if len(rest) > 1 and rest[0] == "--allow":
    for a in rest[1].split(","):
        if a:
            k, _, why = a.partition("=")
            allow[k] = why or "data not identical"
lines = [l for l in open(log, errors="replace") if "event=scene " in l and f"output={output} " in l]
if not lines:
    print(f"FAIL no scene line for {output}"); sys.exit(1)
rect_list = [(n, tuple(map(int, (a, b, c, d)))) for n, a, b, c, d in re.findall(r"(\w+)=(\d+),(\d+),(\d+),(\d+)", lines[-1].split('rects="', 1)[1])]
rects = dict(rect_list)
launcher_rects = [r for n, r in rect_list if n == "launcher"]
buf = re.search(r"buffer=(\d+)x(\d+)", lines[-1])
dev_w, dev_h = int(buf[1]), int(buf[2])
out_dpr = float(re.search(r"dpr=([\d.]+)", lines[-1])[1])
a = Image.open(orig_png).convert("RGB"); b = Image.open(rust_png).convert("RGB")
all_tree = [l.split("qml: ", 1)[-1] for l in open(tree_txt, errors="replace") if "S1TREE" in l]
# one S1TREE_BEGIN..END block per panel window; the block of THIS output is the one whose window dpr is the output's
blocks, cur = [], None
for l in all_tree:
    if "S1TREE_BEGIN" in l:
        cur = [l]; blocks.append(cur)
    elif cur is not None:
        cur.append(l)
def block_dpr(b):
    m = re.search(r"winDpr=([\d.]+)", b[0]); return float(m[1]) if m else -1.0
chosen = [b for b in blocks if abs(block_dpr(b) - out_dpr) < 1e-3] or blocks
tree = chosen[0]
win = re.search(r"win=(\d+)x(\d+)", next(l for l in tree if "S1TREE_BEGIN" in l))
sx, sy = dev_w / int(win[1]), dev_h / int(win[2])
ROW = re.compile(r" d=(?P<d>\d+) cls=(?P<cls>\S+).*? vis=(?P<vis>\w+) op=\S+ lx=(?P<x>\S+) ly=(?P<y>\S+) w=(?P<w>\S+) h=(?P<h>\S+)(?: src=(?P<src>.*?) sourceSize)?")
rows = [m for m in (ROW.search(l) for l in tree if "S1TREE " in l) if m]
top = min(int(r["d"]) for r in rows if r["cls"].startswith("AppletContainer"))
containers = [r for r in rows if r["cls"].startswith("AppletContainer") and int(r["d"]) == top]
panels = json.load(open(panels_json))
widgets = next((p["widgets"] for p in panels if len(p["widgets"]) == len(containers)), panels[0]["widgets"])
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
def fail():
    global rc
    if not info_only:
        rc = 1
for k in want:
    if k not in rects:
        print(f"PIXELS {k} FAIL no rectangle in the scene line"); fail(); continue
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
    head = "PIXELS info" if info_only else "PIXELS"
    if not px:
        print(f"{head} {k} equal rect={box}")
        continue
    mx = max(max(p) for p in px)
    tag = "DIFF-ALLOWED (%s)" % allow[k] if k in allow else "DIFF"
    print(f"{head} {k} {tag} px={len(px)} of {ca.width * ca.height} max_delta={mx} diff_bbox={d.getbbox()} rect={box}")
    w, h = ca.size
    sheet = Image.new("RGB", (w * 3 + 8, h), (255, 0, 255))
    sheet.paste(ca, (0, 0)); sheet.paste(cb, (w + 4, 0)); sheet.paste(d.point(lambda v: min(255, v * 8)), (2 * w + 8, 0))
    sheet.resize((sheet.width * 6, sheet.height * 6), Image.NEAREST).save(f"{out}/{k}-orig-rust-diff.png")
    if k not in allow:
        fail()
# step 2.R2: the launchers
for n, r in enumerate(launcher_rects):
    box = (max(0, r[0] - LAUNCHER_PAD), max(0, r[1] - LAUNCHER_PAD), min(dev_w, r[2] + LAUNCHER_PAD), min(dev_h, r[3] + LAUNCHER_PAD))
    ca, cb = a.crop(box), b.crop(box)
    d = ImageChops.difference(ca, cb)
    px = [p for p in (d.get_flattened_data() if hasattr(d, "get_flattened_data") else d.getdata()) if p != (0, 0, 0)]
    if not px:
        print(f"PIXELS launcher[{n}] equal rect={r} crop={box}")
        continue
    mx = max(max(p) for p in px)
    print(f"PIXELS launcher[{n}] DIFF px={len(px)} of {ca.width * ca.height} max_delta={mx} diff_bbox={d.getbbox()} rect={r} crop={box}")
    w, h = ca.size
    sheet = Image.new("RGB", (w * 3 + 8, h), (255, 0, 255))
    sheet.paste(ca, (0, 0)); sheet.paste(cb, (w + 4, 0)); sheet.paste(d.point(lambda v: min(255, v * 8)), (2 * w + 8, 0))
    sheet.resize((sheet.width * 8, sheet.height * 8), Image.NEAREST).save(f"{out}/launcher{n}-orig-rust-diff.png")
    rc = 1
if not launcher_rects:
    print("PIXELS launcher FAIL no launcher rectangle in the scene line"); rc = 1
sys.exit(rc)
