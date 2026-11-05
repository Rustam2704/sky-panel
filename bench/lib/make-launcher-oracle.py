#!/usr/bin/env python3
"""make-launcher-oracle.py <pixels run dir> <out dir>: the launcher oracle of step 2.R2 (REGISTER P77) from the ORIGINAL plasmashell panel of a
`pixels` bench run (scenarios/pixels.sh, two outputs: Virtual-0 at 1.0, Virtual-1 at 1.4, the owner's launchers as launcher items).
For every launcher of both outputs it writes <out>/<dpr>/<n>-<app>.json + .rgb:
  * the original's own facts: the Kirigami.Icon item (size, the scene graph node origin = every ancestor's x/y narrowed to float and summed,
    the combined opacity of the chain: read from the item tree S1POS/S1TREE dump), the window (logical size, pixel buffer), the desktop
    file's `Icon=` (read here, in Python, not by the Rust code under test);
  * the device crop of the ORIGINAL's screenshot of that output (RGB over the black bar = the premultiplied colour), the rectangle of the
    Rust panel's launcher padded by PAD px (the padding is the bar's own black: the original's quad must not cover more).
tests/launcher_oracle.rs asks whether `launcher::icon_picture` turns (icon name, item, origin, window) into those pixels, byte for byte."""
import json, os, re, struct, sys
from pathlib import Path
from PIL import Image

PAD = 5
run, out = Path(sys.argv[1]), Path(sys.argv[2])
f32 = lambda v: struct.unpack("f", struct.pack("f", v))[0]

tree_lines = [l.split("qml: ", 1)[-1].rstrip("\n") for l in open(run / "pixels/tree.txt", errors="replace") if "S1POS " in l or "S1TREE" in l]
POS = re.compile(r" d=(\d+) cls=.*? x=(\S+) y=(\S+) scale=")
TREE = re.compile(r" d=(\d+) cls=(\S+).*? vis=(\w+) op=(\S+) lx=(\S+) ly=(\S+) w=(\S+) h=(\S+)")
blocks = []   # (winDpr, logical (w, h), [icon rows])
cur = None
chain, pending = {}, None
for l in tree_lines:
    if "S1TREE_BEGIN" in l:
        m = re.search(r"winDpr=([\d.]+)", l); w = re.search(r"win=(\d+)x(\d+)", l)
        cur = (float(m[1]), (int(w[1]), int(w[2])), []); blocks.append(cur); chain, pending = {}, None
    elif "S1POS " in l:
        m = POS.search(l)
        pending = (int(m[1]), float(m[2]), float(m[3]))
    elif "S1TREE " in l and pending and cur is not None:
        m = TREE.search(l)
        if not m:
            continue
        d = int(m[1])
        for k in [k for k in chain if k >= d]:
            del chain[k]
        chain[d] = (pending[1], pending[2], float(m[4]))
        pending = None
        if m[2] == "Icon" and m[3] == "true" and abs(float(m[7]) - 40 / 1.4) < 1e-6:
            tx = ty = 0.0
            op = 1.0
            for k in sorted(chain):
                x, y, o = chain[k]
                tx, ty = f32(tx + f32(x)), f32(ty + f32(y))
                op *= o
            cur[2].append(dict(size=(float(m[7]), float(m[8])), origin=(tx, ty), opacity=op, lx=float(m[5]), ly=float(m[6])))

apps = [i["app"] for i in json.load(open(run / "config/sky-desktop/panel.json"))["items"] if i["kind"] == "launcher"]

def desktop_icon(app):
    dirs = [os.path.expanduser("~/.local/share")] + ["/usr/local/share", "/usr/share"]
    for d in dirs:
        f = Path(d) / "applications" / f"{app}.desktop"
        if f.exists():
            sect = None
            for line in f.read_text(errors="replace").splitlines():
                if line.startswith("["):
                    sect = line.strip()
                elif sect == "[Desktop Entry]" and line.startswith("Icon="):
                    return line[5:].strip()
            return ""
    return ""

scenes = {}
for l in open(run / "panel.wl.log", errors="replace"):
    if "event=scene " in l:
        o = re.search(r"output=(\S+)", l)[1]
        scenes[o] = l
done = 0
for out_name, shot in (("Virtual-0", "orig-v0.png"), ("Virtual-1", "orig-v1.png")):
    scene = scenes[out_name]
    dpr = float(re.search(r"dpr=([\d.]+)", scene)[1])
    buf = re.search(r"buffer=(\d+)x(\d+)", scene)
    dev = (int(buf[1]), int(buf[2]))
    rects = [tuple(map(int, r)) for n, *r in re.findall(r"(\w+)=(\d+),(\d+),(\d+),(\d+)", scene.split('rects="', 1)[1]) if n == "launcher"]
    block = next(b for b in blocks if abs(b[0] - dpr) < 1e-3)
    icons = sorted(block[2], key=lambda i: i["lx"])
    assert len(icons) == len(apps) == len(rects), (out_name, len(icons), len(apps), len(rects))
    img = Image.open(run / shot).convert("RGB")
    d = out / f"{dpr:.1f}"
    d.mkdir(parents=True, exist_ok=True)
    for n, (app, icon, r) in enumerate(zip(apps, icons, rects)):
        box = (max(0, r[0] - PAD), max(0, r[1] - PAD), min(dev[0], r[2] + PAD), min(dev[1], r[3] + PAD))
        meta = dict(app=app, icon=desktop_icon(app), dpr=dpr, window=dict(logical=list(block[1]), device=list(dev)), size=list(icon["size"]), origin=list(icon["origin"]),
                    opacity=icon["opacity"], crop=list(box), output=out_name)
        (d / f"{n}-{app}.rgb").write_bytes(img.crop(box).tobytes())
        (d / f"{n}-{app}.json").write_text(json.dumps(meta, indent=1))
        done += 1
print(f"launcher oracle: {done} crops -> {out}")
