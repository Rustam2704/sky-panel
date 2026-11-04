#!/usr/bin/env python3
"""Regenerates the *.txt cases here by running Qt's own qgrayraster.c (see README). Usage: gen.py <harness-binary>"""
import math, os, random, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
HARNESS = sys.argv[1]
ON, CONIC, CUBIC = 1, 0, 2
KAPPA = 0.5522847498
cases = []  # (name, flags, clip, points[(x,y,tag)], contours[last idx])


def add(name, pts, contours, flags=0, clip=(0, 0, 200, 200)):
    cases.append((name, flags, clip, pts, contours))


def f(v):  # qreal pixels -> 26.6
    return int(math.floor(v * 64 + 0.5))


def poly(pts):
    return [(x, y, ON) for x, y in pts]


def rrect(x, y, w, h, r, close_dup=True):
    """Qt's QPainterPath::addRoundedRect: four cubics with KAPPA, as the outline mapper would hand them over."""
    k = r * KAPPA
    x2, y2 = x + w, y + h
    seq = [(x + r, y)]
    segs = [
        [(x2 - r + k, y), (x2, y + r - k), (x2, y + r)],
    ]
    P = [(x + r, y, ON), (x2 - r, y, ON)]
    P += [(x2 - r + k, y, CUBIC), (x2, y + r - k, CUBIC), (x2, y + r, ON)]
    P += [(x2, y2 - r, ON)]
    P += [(x2, y2 - r + k, CUBIC), (x2 - r + k, y2, CUBIC), (x2 - r, y2, ON)]
    P += [(x + r, y2, ON)]
    P += [(x + r - k, y2, CUBIC), (x, y2 - r + k, CUBIC), (x, y2 - r, ON)]
    P += [(x, y + r, ON)]
    P += [(x, y + r - k, CUBIC), (x + r - k, y, CUBIC)]
    if close_dup:
        P += [(x + r, y, ON)]
    return [(f(a), f(b), t) for a, b, t in P]


def circle(cx, cy, r):
    k = r * KAPPA
    P = [(cx + r, cy, ON),
         (cx + r, cy + k, CUBIC), (cx + k, cy + r, CUBIC), (cx, cy + r, ON),
         (cx - k, cy + r, CUBIC), (cx - r, cy + k, CUBIC), (cx - r, cy, ON),
         (cx - r, cy - k, CUBIC), (cx - k, cy - r, CUBIC), (cx, cy - r, ON),
         (cx + k, cy - r, CUBIC), (cx + r, cy - k, CUBIC), (cx + r, cy, ON)]
    return [(f(a), f(b), t) for a, b, t in P]


def star(cx, cy, r, n, step, rot=0.0):
    return poly([(f(cx + r * math.cos(rot + 2 * math.pi * step * i / n)), f(cy + r * math.sin(rot + 2 * math.pi * step * i / n)))
                 for i in range(n)])


rnd = random.Random(20261104)

# 1. random polygons, both fill rules, various clips
for i in range(24):
    n = rnd.randint(4, 60)
    pts = poly([(rnd.randint(-100 * 64, 300 * 64), rnd.randint(-100 * 64, 300 * 64)) for _ in range(n)])
    w, h = rnd.choice([(200, 200), (320, 320), (150, 90), (400, 60)])
    clip = (0, 0, w, h) if i % 3 else (rnd.randint(-40, 20), rnd.randint(-40, 20), rnd.randint(60, 300), rnd.randint(60, 300))
    add("random-poly-%02d-%s" % (i, "eo" if i % 2 else "nz"), pts, [n - 1], 2 if i % 2 else 0, clip)

# 2. the Qt painter's 4 px rounded rects (40 of them), fractional origins, with and without the duplicated end point
for i in range(40):
    x = rnd.choice([0, 1, 3.5, 7.25, 10 + rnd.random()]) + rnd.random() * (i % 2)
    y = rnd.choice([0, 1, 2.5, 5.125]) + rnd.random() * ((i // 2) % 2)
    w = rnd.choice([9, 10, 16, 21, 24.5, 33, 48 + rnd.random()])
    h = rnd.choice([9, 10, 14, 16, 20, 22.75, 32])
    P = rrect(x, y, w, h, 4, close_dup=(i % 4 != 3))
    add("rrect4-%02d" % i, P, [len(P) - 1], 0, (0, 0, 80, 60))

# 3. other round rects, one in each fill rule, partly outside
for i, (x, y, w, h, r) in enumerate([(5.3, 5.7, 90, 40, 12), (-10, -10, 60, 60, 20), (150, 30, 100, 100, 30), (20.5, 20.5, 3, 3, 1.5)]):
    P = rrect(x, y, w, h, r)
    add("rrect-big-%d" % i, P, [len(P) - 1], 2 if i % 2 else 0, (0, 0, 200, 120))

# 4. circles by four cubics: the 200x200 px one, and shifted/clipped ones
for i, (cx, cy, r, clip) in enumerate([(100.0, 100.0, 100.0, (0, 0, 200, 200)), (100.3, 99.7, 100.0, (0, 0, 200, 200)),
                                        (60.0, 60.0, 100.0, (0, 0, 200, 200)), (12.5, 12.5, 11.5, (0, 0, 25, 25))]):
    P = circle(cx, cy, r)
    add("circle-%d" % i, P, [len(P) - 1], 0, clip)

# 5. self-intersecting stars
for i, (n, step) in enumerate([(5, 2), (7, 3), (9, 4), (11, 5), (6, 2), (13, 6)]):
    P = star(100.37, 100.61, 90, n, step, 0.1 * i)
    add("star-%d-%s" % (n, "eo" if i % 2 == 0 else "nz"), P, [len(P) - 1], 2 if i % 2 == 0 else 0, (0, 0, 200, 200))

# 6. negative coordinates, partly outside the clip
add("negative-triangle", poly([(-50 * 64, -50 * 64), (-5 * 64 + 17, -40 * 64 + 3), (-20 * 64, -3 * 64 - 9)]), [2], 0, (-60, -60, 0, 0))
add("negative-quad-clipped", poly([(-30 * 64 - 5, -20 * 64), (50 * 64, -25 * 64 + 7), (40 * 64 + 3, 30 * 64), (-35 * 64, 28 * 64 + 1)]), [3], 0, (0, 0, 40, 40))
add("negative-shifted-clip", poly([(-100 * 64, -100 * 64), (100 * 64, -90 * 64), (90 * 64, 100 * 64), (-95 * 64, 80 * 64)]), [3], 2, (-50, -50, 50, 50))
add("negative-eo-hole", poly([(-80 * 64, -80 * 64), (80 * 64, -80 * 64), (80 * 64, 80 * 64), (-80 * 64, 80 * 64),
                              (-30 * 64, -30 * 64), (30 * 64, -30 * 64), (30 * 64, 30 * 64), (-30 * 64, 30 * 64)]), [3, 7], 2, (-100, -100, 100, 100))
for i in range(6):
    n = rnd.randint(4, 12)
    pts = poly([(rnd.randint(-20 * 64, 120 * 64), rnd.randint(-20 * 64, 120 * 64)) for _ in range(n)])
    add("clip-partial-%d" % i, pts, [n - 1], (i % 2) * 2, (10 + i * 3, 12, 70 + i * 5, 60 + i))

# 7. degenerate
add("empty", [], [], 0, (0, 0, 10, 10))
add("one-point", poly([(5 * 64, 5 * 64)]), [0], 0, (0, 0, 10, 10))
add("two-points-line", poly([(5 * 64, 5 * 64), (50 * 64, 40 * 64)]), [1], 0, (0, 0, 100, 100))
add("horizontal-line", poly([(5 * 64, 20 * 64), (50 * 64, 20 * 64), (20 * 64, 20 * 64)]), [2], 0, (0, 0, 100, 100))
add("vertical-sliver", poly([(10 * 64, 5 * 64), (10 * 64 + 1, 5 * 64), (10 * 64 + 1, 60 * 64 + 7), (10 * 64, 60 * 64 + 7)]), [3], 0, (0, 0, 100, 100))
add("zero-area-spike", poly([(5 * 64, 5 * 64), (80 * 64, 70 * 64), (5 * 64, 5 * 64), (80 * 64, 70 * 64)]), [3], 2, (0, 0, 100, 100))
add("huge-lines", poly([(-(1 << 25), -(1 << 25)), (1 << 25, -(1 << 25) + 640), (1 << 25, 1 << 25), (-(1 << 25) + 320, (1 << 25) - 7)]), [3], 0, (0, 0, 120, 100))
add("huge-lines-eo", poly([(-(1 << 24), 3), (1 << 24, 5), (1 << 24, 100 * 64), (-(1 << 24), 90 * 64 + 1)]), [3], 2, (0, 0, 300, 120))
add("huge-lines-2pow30", poly([(-(1 << 30), -(1 << 30)), (1 << 30, -(1 << 30) + 6400), (1 << 30, 1 << 30)]), [2], 0, (0, 0, 100, 100))
add("huge-cubic", [(-(1 << 25), 0, ON), (-(1 << 24), 1 << 25, CUBIC), (1 << 24, -(1 << 25), CUBIC), (1 << 25, 64 * 50, ON), (0, 64 * 90, ON)], [4], 0, (0, 0, 200, 100))
add("huge-cubic-2pow29", [(-(1 << 29), 0, ON), (-(1 << 28), 1 << 29, CUBIC), (1 << 28, -(1 << 29), CUBIC), (1 << 29, 64 * 50, ON), (0, 64 * 90, ON)], [4], 0, (0, 0, 200, 100))
add("clip-outside", poly([(0, 0), (50 * 64, 0), (50 * 64, 50 * 64)]), [2], 0, (100, 100, 200, 200))
add("clip-empty", poly([(0, 0), (50 * 64, 0), (50 * 64, 50 * 64)]), [2], 0, (10, 10, 10, 30))

# 8. many contours with opposite winding
def ring(cx, cy, r, ccw):
    n = 12
    pts = [(f(cx + r * math.cos(2 * math.pi * i / n)), f(cy + r * math.sin(2 * math.pi * i / n))) for i in range(n)]
    return poly(pts if ccw else pts[::-1])

for k, (flags, hole_ccw) in enumerate([(0, False), (0, True), (2, False), (2, True)]):
    P, C = [], []
    for j in range(5):
        r = ring(100.3, 100.9, 90 - 15 * j, ccw=(j % 2 == 0) == (not hole_ccw))
        P += r
        C.append(len(P) - 1)
    add("rings-%d" % k, P, C, flags, (0, 0, 200, 200))
add("many-small-contours", sum([poly([(i * 4 * 64 + 20, j * 4 * 64 + 20), (i * 4 * 64 + 150, j * 4 * 64 + 40), (i * 4 * 64 + 90, j * 4 * 64 + 210)]) for i in range(10) for j in range(10)], []),
    [3 * i + 2 for i in range(100)], 0, (0, 0, 120, 120))

# 9. conic (quadratic) tags: normal, starting with a conic control, all-conic contour, conic run (implied on points)
add("conic-simple", [(10 * 64, 10 * 64, ON), (80 * 64, 10 * 64, CONIC), (80 * 64, 70 * 64, ON), (10 * 64, 70 * 64, ON)], [3], 0, (0, 0, 100, 100))
add("conic-first-and-last-on", [(80 * 64, 10 * 64, CONIC), (80 * 64, 70 * 64, ON), (10 * 64, 70 * 64, ON), (10 * 64, 10 * 64, ON)], [3], 0, (0, 0, 100, 100))
add("conic-all-conic", [(50 * 64 + 3, 5 * 64, CONIC), (95 * 64, 50 * 64, CONIC), (50 * 64, 95 * 64 + 7, CONIC), (5 * 64, 50 * 64, CONIC)], [3], 0, (0, 0, 100, 100))
add("conic-run-implied", [(10 * 64, 50 * 64, ON), (10 * 64, 10 * 64, CONIC), (50 * 64, 10 * 64, CONIC), (90 * 64, 10 * 64, CONIC), (90 * 64, 50 * 64, ON), (50 * 64, 90 * 64, CONIC)], [5], 2, (0, 0, 100, 100))

# 10. a cubic ending at the contour start through v_start (no duplicated end point), start on ctrl point of conic
add("cubic-closes-at-start", [(10 * 64, 50 * 64, ON), (10 * 64, 0, CUBIC), (90 * 64, 0, CUBIC), (90 * 64, 50 * 64, ON), (90 * 64, 100 * 64, CUBIC), (10 * 64, 100 * 64, CUBIC)], [5], 0, (0, 0, 100, 110))

# 11. big drawings: force the 8192-byte pool to overflow (band splitting and the skip_spans retries)
def zigzag(n, w, h, seed):
    r = random.Random(seed)
    return poly([((i * w * 64) // n + r.randint(-300, 300), (h * 64 if i % 2 else 0) + r.randint(-200, 200)) for i in range(n)])

add("pool-zigzag-600", zigzag(120, 600, 80, 1) + poly([(600 * 64, 500 * 64), (0, 500 * 64)]), [121], 0, (0, 0, 600, 600))
add("pool-circles-eo", sum([circle(150 + 4 * i, 150, 140 - 2 * i) for i in range(20)], []), [13 * (i + 1) - 1 for i in range(20)], 2, (0, 0, 300, 300))
add("pool-star-big", star(300.2, 300.4, 295, 41, 17, 0.3), [40], 0, (0, 0, 600, 600))
add("pool-star-big-eo", star(300.2, 300.4, 295, 41, 17, 0.3), [40], 2, (0, 0, 600, 600))

def strip(x0, width, y0, step=1.5, amp=5.4):
    """Thin zig-zag band (a few rows high, `width` px wide): thousands of distinct cells per row -> pool overflow."""
    n = int(width / step)
    top = [(f(x0 + i * step), f(y0 + (0.3 if i % 2 == 0 else amp))) for i in range(n)]
    return poly(top + [(f(x0 + width), f(y0 + 40)), (f(x0), f(y0 + 40))])

# retries: first an ordinary big shape (more than 256 spans get flushed first), then the strip that overflows the 8192-byte pool
bigshape = circle(150, 150, 140)
for w in (700, 3000):
    S2 = strip(0, w, 320)
    add("pool-retry-strip-%d" % w, bigshape + S2, [len(bigshape) - 1, len(bigshape) + len(S2) - 1], 0, (0, 0, w + 10, 400))
S3 = strip(0, 80000, 5, 1.5, 0.9)
add("pool-oom-80000", S3, [len(S3) - 1], 0, (0, 0, 80100, 60))

# 12. invalid outlines
add("invalid-cubic-first", [(0, 0, CUBIC), (64, 0, CUBIC), (64, 64, ON)], [2], 0, (0, 0, 10, 10))
add("invalid-bad-cubic-pair", [(0, 0, ON), (640, 0, CUBIC), (640, 640, ON), (0, 640, ON)], [3], 0, (0, 0, 10, 10))

with open(os.path.join(HERE, "README.txt"), "w") as fh:
    fh.write("Cases are generated by gen.py from Qt 6.12.0 qgrayraster.c via the C harness (see work/2026-11-04-panel-rust/cards/2R-gray.md; "
             "harness source: tests/fixtures/vector/gray/harness.c): python3 gen.py <path to compiled harness>.\n")

os.makedirs(os.path.join(HERE, "slow"), exist_ok=True)  # cases that take ~30 s in a debug build live in slow/ (ignored test)
for d in (HERE, os.path.join(HERE, "slow")):
    for name in os.listdir(d):
        if name.endswith(".txt") and name != "README.txt":
            os.remove(os.path.join(d, name))

for idx, (name, flags, clip, pts, contours) in enumerate(cases):
    inp = "flags %d\nclip %d %d %d %d\npoints %d\n" % ((flags,) + tuple(clip) + (len(pts),))
    inp += "".join("%d %d %d\n" % p for p in pts)
    inp += "contours %d\n%s\n" % (len(contours), " ".join(map(str, contours)))
    out = subprocess.run([HARNESS], input=inp, capture_output=True, text=True, check=True).stdout
    sub = "slow" if name.startswith("pool-oom") else ""
    with open(os.path.join(HERE, sub, "%03d-%s.txt" % (idx, name)), "w") as fh:
        fh.write(inp + "expect\n" + out)
print(len(cases), "cases")
