#!/usr/bin/env python3
"""Generates the case list for tests/vector_rasterizer.rs and runs the C++ harness (real Qt 6.12 raster engine)
on each case, writing one fixture per case into the given directory.
usage: gen.py <harness-binary> <out-dir>"""
import math, os, random, subprocess, sys, tempfile

harness, out = sys.argv[1], sys.argv[2]
os.makedirs(out, exist_ok=True)
for f in os.listdir(out):
    if f.endswith('.txt'):
        os.remove(os.path.join(out, f))
rnd = random.Random(20261104)
cases = []
SCALES = [1.0, 1.0094, 1.4038, 1.4667, 2.0, 0.75, 3.3, -1.0, -1.4038]
COLORS = ['0xffe05020', '0xff102030', '0xff00ff00', '0x80ff8000', '0xc03060c0', '0x40ffffff', '0xffffffff']
BGS = ['0x00000000', '0xff404040', '0xff808080', '0xffcccccc']


def fmt(v):
    return repr(float(v))


def add(name, kind, aa, W, H, clip, bg, color, xf, geom):
    t = f"kind {kind}\naa {aa}\nsize {W} {H}\n"
    t += "clip none\n" if clip is None else "clip %d %d %d %d\n" % clip
    t += f"bg {bg}\ncolor {color}\nxf {fmt(xf[0])} {fmt(xf[0])} {fmt(xf[1])} {fmt(xf[2])}\n"
    t += geom + "\n"
    cases.append((name, t))


def rect(name, aa, xf, r, clip=None, bg='0xff404040', color='0xffe05020', W=24, H=20):
    add(name, 'rect', aa, W, H, clip, bg, color, xf, "rect %s %s %s %s" % tuple(fmt(v) for v in r))


def line(name, aa, xf, p, w, cap, clip=None, bg='0xff404040', color='0xffe05020', W=24, H=20):
    add(name, 'line', aa, W, H, clip, bg, color, xf,
        "line %s %s %s %s %s %s" % (fmt(p[0]), fmt(p[1]), fmt(p[2]), fmt(p[3]), fmt(w), cap))


# --- hand picked rectangles -------------------------------------------------------------------------------------
for aa in (1, 0):
    for s in (1.0, 1.0094, 1.4038, 1.4667, 2.0):
        rect(f"rect-frac-s{s}-aa{aa}", aa, (s, 0.3, 0.7), (2.3, 3.4, 7.6, 5.1))
        rect(f"rect-int-s{s}-aa{aa}", aa, (s, 0.0, 0.0), (2, 3, 7, 5))
    rect(f"rect-tiny-a-aa{aa}", aa, (1.0, 0, 0), (3.2, 3.3, 0.4, 0.5))
    rect(f"rect-tiny-b-aa{aa}", aa, (1.0, 0, 0), (3.5, 4.5, 0.9, 0.2))
    rect(f"rect-tiny-c-aa{aa}", aa, (1.0, 0, 0), (3.7, 4.9, 0.3, 0.3))
    rect(f"rect-tiny-scaled-aa{aa}", aa, (1.4667, 0.1, 0.2), (3.1, 3.1, 0.5, 0.5))
    rect(f"rect-wide-aa{aa}", aa, (1.0, 0.25, 0.5), (0.5, 8.2, 22.6, 1.3))
    rect(f"rect-tall-aa{aa}", aa, (1.0, 0.5, 0.25), (9.2, 0.5, 1.3, 18.6))
    rect(f"rect-neg-offset-aa{aa}", aa, (1.0, -3.4, -2.6), (2.0, 2.0, 12.3, 9.9))
    rect(f"rect-neg-scale-aa{aa}", aa, (-1.0, 20.5, 15.5), (3.2, 2.4, 9.1, 6.3))
    rect(f"rect-neg-scale2-aa{aa}", aa, (-1.4038, 25.0, 18.0), (3.2, 2.4, 9.1, 6.3))
    rect(f"rect-clip-partial-aa{aa}", aa, (1.0, 0.0, 0.0), (-3.4, -2.7, 14.9, 12.2))
    rect(f"rect-clip-right-aa{aa}", aa, (1.0, 0.0, 0.0), (15.5, 11.5, 20.3, 15.9))
    rect(f"rect-clip-all-aa{aa}", aa, (1.0, 0.0, 0.0), (-5.0, -4.0, 40.0, 40.0))
    rect(f"rect-outside-aa{aa}", aa, (1.0, 0.0, 0.0), (30.0, 3.0, 5.0, 5.0))
    rect(f"rect-touch-left-aa{aa}", aa, (1.0, 0.0, 0.0), (0.0, 2.5, 6.5, 4.5))
    rect(f"rect-touch-right-aa{aa}", aa, (1.0, 0.0, 0.0), (17.5, 2.5, 6.5, 4.5))
    rect(f"rect-touch-top-bottom-aa{aa}", aa, (1.0, 0.0, 0.0), (4.5, 0.0, 6.5, 20.0))
    rect(f"rect-clipped-inner-aa{aa}", aa, (1.0, 0.0, 0.0), (1.3, 1.6, 20.4, 16.7), clip=(4, 3, 12, 9))
    rect(f"rect-clipped-edge-aa{aa}", aa, (1.0, 0.0, 0.0), (4.0, 3.0, 12.0, 9.0), clip=(4, 3, 12, 9))
    rect(f"rect-clipped-1px-aa{aa}", aa, (1.0, 0.0, 0.0), (1.5, 1.5, 20.0, 15.0), clip=(5, 5, 1, 1))
    rect(f"rect-clipped-scaled-aa{aa}", aa, (1.4667, 0.4, 0.2), (0.6, 0.3, 12.3, 9.8), clip=(3, 2, 15, 11))
    rect(f"rect-translucent-aa{aa}", aa, (1.0094, 0.2, 0.4), (2.5, 2.5, 8.25, 6.75), color='0x80ff8000')
    rect(f"rect-translucent-bg0-aa{aa}", aa, (1.0, 0.0, 0.0), (2.5, 2.5, 8.25, 6.75), color='0xc03060c0', bg='0x00000000')
    rect(f"rect-half-px-aa{aa}", aa, (1.0, 0.0, 0.0), (2.5, 2.5, 5.0, 5.0))
    rect(f"rect-q26-aa{aa}", aa, (1.0, 0.0, 0.0), (2.0 + 1 / 128, 3.0, 5.0, 4.0 + 1 / 70))

# --- random rectangles ------------------------------------------------------------------------------------------
for i in range(60):
    s = rnd.choice(SCALES)
    aa = rnd.choice((0, 1, 1))
    w = rnd.choice((rnd.uniform(0.1, 1.5), rnd.uniform(1, 8), rnd.uniform(3, 10)))
    h = rnd.choice((rnd.uniform(0.1, 1.5), rnd.uniform(1, 7), rnd.uniform(3, 9)))
    x = rnd.uniform(-2, 6)
    y = rnd.uniform(-2, 6)
    # place the DEVICE rectangle: the left/top device edge lands in [-3, 14] / [-3, 10]
    dx = rnd.uniform(-3, 14) - min(s * x, s * (x + w))
    dy = rnd.uniform(-3, 10) - min(s * y, s * (y + h))
    clip = rnd.choice((None, None, (rnd.randint(0, 6), rnd.randint(0, 6), rnd.randint(1, 16), rnd.randint(1, 13))))
    rect(f"rect-rand-{i:02d}", aa, (s, dx, dy), (x, y, w, h), clip=clip,
         color=rnd.choice(COLORS), bg=rnd.choice(BGS))

# --- lines ------------------------------------------------------------------------------------------------------
cx0, cy0 = 12.0, 10.0
for aa in (1, 0):
    for k in range(16):
        ang = k * math.pi / 8
        L = 8.0 + (k % 3)
        p = (cx0 - L * math.cos(ang), cy0 - L * math.sin(ang), cx0 + L * math.cos(ang), cy0 + L * math.sin(ang))
        p = tuple(round(v, 3) for v in p)
        line(f"line-dir{k:02d}-w3-aa{aa}", aa, (1.0, 0.0, 0.0), p, 3.0, 'flat')
    for w in (1.5, 2.0, 4.7, 9.0):
        line(f"line-w{w}-diag-aa{aa}", aa, (1.0, 0.0, 0.0), (3.5, 4.5, 19.5, 13.5), w, 'flat')
        line(f"line-w{w}-diag-sq-aa{aa}", aa, (1.0, 0.0, 0.0), (5.5, 4.5, 17.5, 13.5), w, 'square')
        line(f"line-w{w}-horiz-aa{aa}", aa, (1.0, 0.0, 0.0), (2.0, 9.3, 21.0, 9.3), w, 'flat')
        line(f"line-w{w}-vert-aa{aa}", aa, (1.0, 0.0, 0.0), (10.4, 1.0, 10.4, 18.0), w, 'flat')
        line(f"line-w{w}-horiz-sq-aa{aa}", aa, (1.0, 0.0, 0.0), (4.0, 9.3, 19.0, 9.3), w, 'square')
        line(f"line-w{w}-vert-sq-aa{aa}", aa, (1.0, 0.0, 0.0), (10.4, 3.0, 10.4, 16.0), w, 'square')
    line(f"line-scaled-aa{aa}", aa, (1.4038, 0.5, 0.5), (2.2, 3.1, 12.7, 8.3), 2.5, 'flat')
    line(f"line-scaled-sq-aa{aa}", aa, (1.4667, 0.1, 0.2), (2.2, 3.1, 12.7, 8.3), 2.5, 'square')
    line(f"line-clipped-aa{aa}", aa, (1.0, 0.0, 0.0), (-6.0, -3.0, 30.0, 25.0), 3.5, 'flat')
    line(f"line-clipped-sq-aa{aa}", aa, (1.0, 0.0, 0.0), (-6.0, 4.0, 30.0, 6.5), 3.5, 'square')
    line(f"line-clip-rect-aa{aa}", aa, (1.0, 0.0, 0.0), (1.0, 1.0, 22.0, 18.0), 4.0, 'square', clip=(4, 4, 10, 9))
    line(f"line-outside-aa{aa}", aa, (1.0, 0.0, 0.0), (30.0, 1.0, 40.0, 5.0), 4.0, 'flat')
    line(f"line-zero-flat-aa{aa}", aa, (1.0, 0.0, 0.0), (10.0, 8.0, 10.0, 8.0), 5.0, 'flat')
    line(f"line-zero-square-aa{aa}", aa, (1.0, 0.0, 0.0), (10.0, 8.0, 10.0, 8.0), 5.0, 'square')
    line(f"line-translucent-aa{aa}", aa, (1.0, 0.0, 0.0), (3.0, 3.0, 20.0, 15.0), 3.0, 'flat', color='0x80ff8000')
for i in range(40):
    s = rnd.choice([1.0, 1.0094, 1.4038, 2.0, 0.75 * 2])
    aa = rnd.choice((0, 1, 1))
    p = (rnd.uniform(-2, 22), rnd.uniform(-2, 18), rnd.uniform(-2, 22), rnd.uniform(-2, 18))
    w = rnd.uniform(1.1, 8)
    if rnd.random() < 0.15:
        p = (p[0], p[1], p[2], p[1])
    elif rnd.random() < 0.15:
        p = (p[0], p[1], p[0], p[3])
    clip = rnd.choice((None, None, (rnd.randint(0, 6), rnd.randint(0, 6), rnd.randint(1, 16), rnd.randint(1, 13))))
    line(f"line-rand-{i:02d}", aa, (s, rnd.uniform(-2, 2), rnd.uniform(-2, 2)), p, w, rnd.choice(('flat', 'square')),
         clip=clip, color=rnd.choice(COLORS), bg=rnd.choice(BGS))

with tempfile.TemporaryDirectory() as td:
    for n, (name, text) in enumerate(cases):
        cf = os.path.join(td, "c.case")
        open(cf, 'w').write(text)
        res = subprocess.run([harness, cf], capture_output=True, text=True, check=True)
        open(os.path.join(out, f"{n:03d}-{name}.txt"), 'w').write(res.stdout)
print(len(cases), "cases")
