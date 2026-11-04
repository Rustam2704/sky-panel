#!/usr/bin/env python3
"""scene scenario checker: every data item of the panel drew its first picture.
itemcheck.py <screenshot.png> <panel log> <output name> [--scale S]
The `scene` line of the panel log gives the device rectangle of every item (`rects`); the screenshot is the output's pixels
(device px). An item draws when its rectangle holds ink: pixels that differ from the panel background (the most common colour of the
panel's strip)."""
import re, sys
from collections import Counter
from PIL import Image

png, log, output = sys.argv[1:4]
lines = [l for l in open(log, errors="replace") if "event=scene " in l and f"output={output} " in l]
if not lines:
    print(f"FAIL no scene line for {output}"); sys.exit(1)
line = lines[-1]
rects = {}
for name, x0, y0, x1, y1 in re.findall(r"(\w+)=(\d+),(\d+),(\d+),(\d+)", line.split('rects="', 1)[1]):
    rects[name] = tuple(map(int, (x0, y0, x1, y1)))
img = Image.open(png).convert("RGB")
w, h = img.size
bg = Counter(img.crop((0, 0, w, 8)).getdata()).most_common(1)[0][0]
want = ["wifi", "ping", "cpu", "memory", "gpu", "weather", "battery", "audio", "layout", "date", "clock"]
rc = 0
for k in want:
    if k not in rects:
        print(f"FAIL {k}: no rectangle in the scene line"); rc = 1; continue
    x0, y0, x1, y1 = rects[k]
    ink = sum(1 for p in img.crop((x0, y0, min(x1, w), min(y1, h))).getdata() if sum(abs(a - b) for a, b in zip(p, bg)) > 30)
    ok = ink >= 20
    print(f"{'OK  ' if ok else 'FAIL'} {k}: rect={x0},{y0},{x1},{y1} ink_pixels={ink}")
    rc |= 0 if ok else 1
sys.exit(rc)
