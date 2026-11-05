#!/usr/bin/env python3
"""make-gpu-oracle.py <pixels run dir> <out dir>: the GPU picture oracle (REGISTER P64) from the ORIGINAL plasmashell panel of a `pixels` run.
For every vector picture of the original panel (QQuickImage with an .svg source) it writes <out>/<item>.json + <item>.svg + <item>.rgb:
the SVG text the original showed, its sourceSize, the item size, the scene graph node origin (every ancestor's x/y narrowed to float and
summed, the opacity of the chain), the window (logical size, pixel buffer) and the device crop of the ORIGINAL's screenshot (RGB over the
black bar = premultiplied colour) of the rectangle the Rust model covers. The data is the original's own, so no fake has to be forced
identical: tests/gpu_oracle.rs only asks whether `render::vector::gpu` turns that SVG into those pixels. `mask` lists the device rectangles
of native applets that paint into the crop (not part of the picture)."""
import json, re, shutil, struct, sys
from pathlib import Path
from PIL import Image

run, out = Path(sys.argv[1]), Path(sys.argv[2])
f32 = lambda v: struct.unpack("f", struct.pack("f", v))[0]
tree = [l.split("qml: ", 1)[-1].rstrip("\n") for l in open(run / "pixels/tree.txt", errors="replace") if "S1POS " in l or "S1TREE " in l or "S1TREE_BEGIN" in l]
win = re.search(r"win=(\d+)x(\d+)", next(l for l in tree if "S1TREE_BEGIN" in l))
scene = [l for l in open(run / "panel.wl.log", errors="replace") if "event=scene " in l and "output=Virtual-0 " in l][-1]
buf = re.search(r"buffer=(\d+)x(\d+)", scene)
dev = (int(buf[1]), int(buf[2]))
logical = (int(win[1]), int(win[2]))
img = Image.open(run / "orig.png").convert("RGB")
POS = re.compile(r" d=(\d+) cls=.*? x=(\S+) y=(\S+) scale=")
TREE = re.compile(r" d=(\d+) cls=.*? vis=(\w+) op=(\S+) lx=(\S+) ly=(\S+) w=(\S+) h=(\S+)(?: src=(.*?) sourceSize=(\d+)x(\d+))?")
chain = {}      # depth -> (x, y, opacity)
pending = None
items = []
for l in tree:
    if "S1POS " in l:
        m = POS.search(l)
        pending = (int(m[1]), float(m[2]), float(m[3]))
    elif "S1TREE " in l and pending:
        m = TREE.search(l)
        if not m:
            continue
        d = int(m[1])
        for k in [k for k in chain if k >= d]:
            del chain[k]
        chain[d] = (pending[1], pending[2], float(m[3]))
        if m[8] and m[8].split("?")[0].endswith(".svg") and m[2] == "true" and not any(w in m[8] for w in ("basilisk", "system-shutdown", "blank")):
            tx = ty = 0.0
            op = 1.0
            for k in sorted(chain):
                x, y, o = chain[k]
                tx, ty = f32(tx + f32(x)), f32(ty + f32(y))
                op *= o
            items.append(dict(src=m[8].split("?")[0].replace("file://", ""), source=(int(m[9]), int(m[10])), size=(float(m[6]), float(m[7])), origin=(tx, ty), opacity=op, depth=d))
        pending = None
out.mkdir(parents=True, exist_ok=True)
rects = {n: tuple(map(int, r)) for n, *r in re.findall(r"(\w+)=(\d+),(\d+),(\d+),(\d+)", scene.split('rects="', 1)[1])}
names = {"panel-clock": "clock", "panel-date": "date", "panel-sys": "cpu", "panel-ram": "memory", "panel-wifi": "wifi", "panel-net": "ping", "panel-battery": "battery", "panel-audio": "audio"}
done = {}
for it in items:
    base = Path(it["src"]).name
    stem = re.sub(r"-[0-9a-f]{20}\.svg$", "", base)
    name = names.get(stem) or ("layout" if base in ("EN.svg", "RU.svg", "UA.svg") else None)
    if not name or name not in rects:
        continue
    # the copy of the original's picture file (the scenario keeps sky-genmon/ and sky-layout-badges/)
    cand = list((run / "pixels/orig-genmon/pictures").glob(base)) + list((run / "pixels/orig-badges").glob(base))
    if not cand:
        print("no svg copy for", base); continue
    # the stray copies of the shared clock picture (workspace / power slots) are not the clock: keep the one that sits in the scene rectangle
    x0 = int(it["origin"][0] * dev[0] / logical[0])
    if name in done and abs(done[name][2] - rects[name][0]) <= abs(x0 - rects[name][0]):
        continue
    done[name] = (it, cand[0], x0)
masks = []
for l in open(run / "pixels/pixelcmp.out", errors="replace") if (run / "pixels/pixelcmp.out").exists() else []:
    m = re.match(r"PIXELS mask (\S+) \((-?\d+), (-?\d+), (-?\d+), (-?\d+)\)", l)
    if m:
        masks.append([int(m[i]) for i in range(2, 6)])
masks.append(list(rects["weather"]))   # its picture overlaps the battery crop (the art is not byte-equal, P66)
for name, (it, svg, _) in done.items():
    shutil.copy(svg, out / f"{name}.svg")
    meta = dict(item=name, svg=f"{name}.svg", source_size=list(it["source"]), size=list(it["size"]), origin=list(it["origin"]), opacity=it["opacity"],
                dpr=dev[0] / logical[0] if False else 1.4, window=dict(logical=list(logical), device=list(dev)), rect=list(rects[name]), mask=masks)
    crop = img.crop(rects[name])
    (out / f"{name}.rgb").write_bytes(crop.tobytes())
    (out / f"{name}.json").write_text(json.dumps(meta, indent=1))
    print("wrote", name, rects[name], meta["origin"], meta["opacity"])
