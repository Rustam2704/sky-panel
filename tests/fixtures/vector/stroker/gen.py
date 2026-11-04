#!/usr/bin/env python3
"""Generates the fixtures of tests/vector_stroker.rs: every NAME.txt = job + '---' + output of the real Qt (libQt6Gui
QStroker / QBezier) printed by the C++ harness (work scratchpad stroker-diff/harness.cpp, build.sh).
Usage: gen.py [path/to/harness]   (default: $QSTROKER_HARNESS)"""
import math, os, random, subprocess, sys

HARNESS = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("QSTROKER_HARNESS", "harness")
OUT = os.path.dirname(os.path.abspath(__file__))
KAPPA = 0.5522847498
SCALE = 1.46667


def f(v):
    return repr(float(v))


def write(name, job_lines):
    job = "\n".join(job_lines) + "\n"
    tmp = os.path.join(OUT, ".job.tmp")
    open(tmp, "w").write(job)
    out = subprocess.run([HARNESS, tmp], capture_output=True, text=True, check=True).stdout
    os.remove(tmp)
    open(os.path.join(OUT, name + ".txt"), "w").write(job + "---\n" + out)


def stroke(name, width, join, cap, miter, els, force_open=False, implicit_close=False, matrix=None):
    head = "pen %s %s %s %s" % (f(width), join, cap, f(miter))
    if force_open:
        head += " force_open"
    if implicit_close:
        head += " implicit_close"
    lines = [head]
    if matrix:
        lines.append("matrix " + " ".join(f(v) for v in matrix))
    for e in els:
        lines.append(e[0] + " " + " ".join(f(v) for v in e[1:]))
    write(name, lines)


def M(x, y): return ("M", x, y)
def L(x, y): return ("L", x, y)
def C(a, b, c, d, e, g): return ("C", a, b, c, d, e, g)


def poly(pts, closed=False):
    els = [M(*pts[0])] + [L(*p) for p in pts[1:]]
    if closed:
        els.append(L(*pts[0]))
    return els


def quad(p0, q, p1):
    """quadratic -> cubic like QtSvg / QPainterPath::quadTo"""
    c1 = (p0[0] + 2.0 * (q[0] - p0[0]) / 3.0, p0[1] + 2.0 * (q[1] - p0[1]) / 3.0)
    c2 = (q[0] + (p1[0] - q[0]) / 3.0, q[1] + (p1[1] - q[1]) / 3.0)
    return C(c1[0], c1[1], c2[0], c2[1], p1[0], p1[1])


def circle(cx, cy, r):
    k = r * KAPPA
    return [M(cx + r, cy),
            C(cx + r, cy + k, cx + k, cy + r, cx, cy + r),
            C(cx - k, cy + r, cx - r, cy + k, cx - r, cy),
            C(cx - r, cy - k, cx - k, cy - r, cx, cy - r),
            C(cx + k, cy - r, cx + r, cy - k, cx + r, cy)]


def rrect(x, y, w, h, r):
    k = r * KAPPA
    return [M(x + r, y), L(x + w - r, y),
            C(x + w - r + k, y, x + w, y + r - k, x + w, y + r), L(x + w, y + h - r),
            C(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h), L(x + r, y + h),
            C(x + r - k, y + h, x, y + h - r + k, x, y + h - r), L(x, y + r),
            C(x, y + r - k, x + r - k, y, x + r, y)]


JOINS = ["miter", "bevel", "round", "svgmiter"]
CAPS = ["flat", "square", "round"]

# --- open zigzag: every join x cap
zig = [(10, 10), (40, 12), (25, 40), (60, 38), (62, 10)]
for j in JOINS:
    for c in CAPS:
        stroke("zigzag_%s_%s" % (j, c), 3.0, j, c, 4, poly(zig))

# --- closed polygons (implicit close and explicit return), every join, miter limit 4 and 10
tri = [(10, 40), (50, 40), (30, 8)]
for j in JOINS:
    for m in (4, 10):
        stroke("tri_implicit_%s_m%d" % (j, m), 2.5, j, "flat", m, poly(tri), implicit_close=True)
rect = [(5, 5), (45, 5), (45, 30), (5, 30)]
for j in JOINS:
    for w in (0.7, 1.8, 6):
        stroke("rect_explicit_%s_w%s" % (j, str(w).replace(".", "_")), w, j, "square", 4, poly(rect, closed=True))

# --- sharp chevrons: miter limit exceeded or not
for ang in (10, 20, 45, 100):
    a = math.radians(ang)
    pts = [(10, 10), (60, 30), (10 + 50 * math.cos(2 * math.atan2(20, 50) - a) * 1.0, 30 + 50 * math.sin(2 * math.atan2(20, 50) - a))]
    for j in ("miter", "svgmiter"):
        for m in (4, 10):
            stroke("chevron_%d_%s_m%d" % (ang, j, m), 3.0, j, "flat", m, poly(pts))

# --- widths and hairlines
for w in (0.1, 0.3, 0.5, 0.7, 1.0, 1.5, 2.0, 4.5, 6.0):
    stroke("width_%s" % str(w).replace(".", "_"), w, "round", "round", 4, poly([(4, 4), (30, 10), (12, 28)]))
stroke("width_zero_is_one", 0.0, "round", "flat", 4, poly([(4, 4), (30, 10), (12, 28)]))

# --- single points, zero length segments
for c in CAPS:
    stroke("point_%s" % c, 4.0, "round", c, 4, [M(10, 10), L(10, 10)])
    stroke("point_nearly_%s" % c, 4.0, "round", c, 4, [M(10, 10), L(10 + 1e-14, 10)])
stroke("moveto_only", 4.0, "round", "round", 4, [M(10, 10)])
stroke("zero_seg_middle_miter", 3.0, "miter", "flat", 4, [M(5, 5), L(30, 5), L(30, 5), L(30, 25)])
stroke("zero_seg_middle_round", 3.0, "round", "round", 4, [M(5, 5), L(30, 5), L(30, 5), L(30, 25)])
stroke("zero_seg_start", 3.0, "miter", "square", 4, [M(5, 5), L(5, 5), L(30, 25)])
stroke("zero_seg_end", 3.0, "bevel", "round", 4, [M(5, 5), L(30, 25), L(30, 25)])
stroke("backtrack_180", 3.0, "round", "flat", 4, [M(5, 5), L(40, 5), L(10, 5)])
stroke("backtrack_180_miter", 3.0, "miter", "flat", 4, [M(5, 5), L(40, 5), L(10, 5)])
stroke("collinear", 3.0, "miter", "flat", 4, [M(5, 5), L(20, 5), L(40, 5)])

# --- repeated moveTo, subpaths
stroke("repeated_moveto", 2.0, "round", "round", 4, [M(1, 1), M(5, 5), L(20, 5), M(30, 30), M(31, 31), L(50, 40), L(60, 10)])
stroke("two_subpaths", 2.0, "miter", "square", 4, poly([(5, 5), (30, 5), (30, 20)]) + poly([(40, 5), (60, 5), (60, 20)]))

# --- last point == first point (closed detection), force_open, implicit close of an already closed path
stroke("closed_by_equal_end", 2.0, "round", "flat", 4, poly(tri, closed=True))
stroke("closed_by_equal_end_forceopen", 2.0, "round", "flat", 4, poly(tri, closed=True), force_open=True)
stroke("closed_by_equal_end_forceopen_square", 2.0, "miter", "square", 4, poly(tri, closed=True), force_open=True)
stroke("closed_implicit_on_closed", 2.0, "miter", "flat", 4, poly(tri, closed=True), implicit_close=True)
stroke("almost_closed", 2.0, "miter", "flat", 4, poly(tri) + [L(10 + 1e-9, 40)])

# --- curves
stroke("quad_simple", 3.0, "round", "flat", 4, [M(5, 30), quad((5, 30), (30, 0), (55, 30))])
stroke("quad_thin", 0.7, "round", "flat", 4, [M(5, 30), quad((5, 30), (30, 0), (55, 30))])
stroke("quad_wide", 8.0, "miter", "round", 4, [M(5, 30), quad((5, 30), (30, 0), (55, 30))])
for j in JOINS:
    stroke("circle_%s" % j, 2.0, j, "flat", 4, circle(30, 30, 20))
stroke("circle_small_wide", 6.0, "round", "flat", 4, circle(30, 30, 3))
stroke("circle_thin", 0.7, "round", "flat", 4, circle(30, 30, 12))
stroke("circle_tiny", 1.8, "round", "flat", 4, circle(30, 30, 0.4))
for c in CAPS:
    stroke("halfcircle_%s" % c, 3.0, "round", c, 4, [M(10, 30), C(10, 30 - 20 * KAPPA * 2, 50, 30 - 20 * KAPPA * 2, 50, 30)])
stroke("arc_quarter_open", 2.5, "miter", "square", 4, [M(30, 10), C(30 + 20 * KAPPA, 10, 50, 30 - 20 * KAPPA, 50, 30)])
stroke("s_curve", 2.0, "round", "flat", 4, [M(5, 30), C(30, 30, 20, 5, 45, 5)])
stroke("s_curve_wide", 5.0, "miter", "flat", 4, [M(5, 30), C(40, 40, 10, -10, 45, 5)])
stroke("cusp", 2.0, "round", "flat", 4, [M(10, 30), C(50, 0, 0, 0, 40, 30)])
stroke("cusp_miter", 2.0, "miter", "flat", 4, [M(10, 30), C(50, 0, 0, 0, 40, 30)])
stroke("loop", 2.0, "round", "round", 4, [M(10, 30), C(70, 0, -10, 0, 50, 30)])
stroke("deg_c1_eq_start", 2.0, "round", "flat", 4, [M(10, 30), C(10, 30, 30, 5, 50, 30)])
stroke("deg_c2_eq_end", 2.0, "round", "flat", 4, [M(10, 30), C(30, 5, 50, 30, 50, 30)])
stroke("deg_both_ctrl_eq", 2.0, "miter", "square", 4, [M(10, 30), C(10, 30, 50, 30, 50, 30)])
stroke("deg_all_equal", 2.0, "round", "round", 4, [M(10, 30), C(10, 30, 10, 30, 10, 30)])
stroke("deg_tiny", 2.0, "round", "round", 4, [M(10, 30), C(10.01, 30, 10.02, 30.01, 10.03, 30.02)])
stroke("deg_collinear", 2.0, "round", "flat", 4, [M(10, 30), C(20, 30, 30, 30, 40, 30)])
stroke("deg_collinear_overshoot", 2.0, "round", "flat", 4, [M(10, 30), C(60, 30, -10, 30, 40, 30)])
stroke("curve_then_line_miter", 3.0, "miter", "flat", 4, [M(5, 5), C(30, 5, 45, 15, 45, 30), L(10, 40)])
stroke("curve_then_line_round", 3.0, "round", "flat", 4, [M(5, 5), C(30, 5, 45, 15, 45, 30), L(10, 40)])
stroke("curve_curve_cusp_join", 3.0, "miter", "flat", 4, [M(5, 5), C(30, 5, 45, 15, 45, 30), C(45, 45, 30, 5, 5, 5)])
stroke("curve_closed_with_line", 2.5, "round", "flat", 4, [M(10, 10), C(30, 0, 50, 10, 50, 30), L(10, 30)], implicit_close=True)
stroke("big_curve", 3.0, "round", "round", 4, [M(0, 0), C(400, 0, 400, 300, 0, 300)])
stroke("big_curve_thin", 0.7, "miter", "flat", 4, [M(0, 0), C(400, 0, 400, 300, 0, 300)])

# --- closed rounded rects (KAPPA), implicit and explicit close
for w in (0.7, 1.8, 4.0):
    for j in ("round", "miter"):
        stroke("rrect_%s_w%s" % (j, str(w).replace(".", "_")), w, j, "flat", 4, rrect(2, 4, 16, 22, 2))
stroke("rrect_implicit", 1.8, "round", "flat", 4, rrect(2, 4, 16, 22, 2)[:-1] + [C(2, 4 + 2 - 2 * KAPPA, 2 + 2 - 2 * KAPPA, 4, 4, 4)], implicit_close=True)

# --- the battery picture: scale(1.46667) translate(-1.1 0); body rect rx=2 + cap path M7 4V2h6v2 (stroke 1.8, round join, flat cap)
bm = (SCALE, 0.0, 0.0, SCALE, SCALE * -1.1, 0.0)
stroke("battery_body", 1.8, "round", "flat", 4, rrect(2, 4, 16, 22, 2), matrix=bm)
stroke("battery_body_square_cap", 1.8, "round", "square", 2, rrect(2, 4, 16, 22, 2), matrix=bm)
stroke("battery_nub", 1.8, "round", "flat", 4, [M(7, 4), L(7, 2), L(13, 2), L(13, 4)], matrix=bm)
stroke("battery_nub_default_miter", 1.8, "miter", "flat", 4, [M(7, 4), L(7, 2), L(13, 2), L(13, 4)], matrix=bm)
stroke("battery_nub_plain_matrix", 1.8, "round", "flat", 4, [M(7, 4), L(7, 2), L(13, 2), L(13, 4)])
bolt = [(19, 1.65), (9, 16.287), (15, 16.287), (13, 26.35), (23, 11.713), (17, 11.713)]
stroke("battery_bolt", 1.1, "round", "flat", 4, poly(bolt, closed=True), matrix=bm)
stroke("battery_bolt_implicit", 1.1, "round", "flat", 4, poly(bolt), implicit_close=True, matrix=bm)
stroke("battery_bolt_miter", 1.1, "miter", "flat", 4, poly(bolt, closed=True), matrix=bm)

# --- transform scale 1.46667 and others (only the dash threshold depends on the matrix)
for i, m in enumerate([(SCALE, 0, 0, SCALE, 0, 0), (2, 0, 0, 1, 3, 4), (0, 1, -1, 0, 0, 0), (1, 0.5, 0, 1, 0, 0), (1, 0, 0, 1, 5, 5), (0, 0, 0, 0, 0, 0)]):
    stroke("matrix_%d" % i, 2.0, "round", "round", 4, [M(5, 30), quad((5, 30), (30, 0), (55, 30)), L(60, 60)], matrix=m)

# --- seeded random polylines and curves
rng = random.Random(20261104)
for i in range(40):
    n = rng.randint(2, 6)
    els = [M(round(rng.uniform(0, 60), 3), round(rng.uniform(0, 60), 3))]
    for _ in range(n):
        if rng.random() < 0.5:
            els.append(L(round(rng.uniform(0, 60), 3), round(rng.uniform(0, 60), 3)))
        else:
            els.append(C(*[round(rng.uniform(0, 60), 3) for _ in range(6)]))
    stroke("random_%02d" % i, round(rng.choice([0.7, 1, 1.8, 2.5, 3, 4.5, 6, 9]), 2), rng.choice(JOINS), rng.choice(CAPS),
           rng.choice([2, 4, 10]), els, force_open=rng.random() < 0.15, implicit_close=rng.random() < 0.3)
for i in range(10):
    # un-rounded coordinates: full-precision doubles
    els = [M(rng.uniform(0, 60), rng.uniform(0, 60))]
    for _ in range(rng.randint(1, 4)):
        els.append(C(*[rng.uniform(0, 60) for _ in range(6)]))
    stroke("random_full_%02d" % i, rng.uniform(0.5, 7), rng.choice(JOINS), rng.choice(CAPS), rng.choice([2, 4, 10]), els,
           matrix=(SCALE, 0, 0, SCALE, 0, 0))

# --- QBezier::addToPolygon / toPolygon
curves = {
    "flat_line": (0, 0, 10, 0, 20, 0, 30, 0), "quarter": (50, 0, 50, 27.6, 27.6, 50, 0, 50),
    "s": (0, 0, 40, 0, -20, 20, 20, 20), "tiny": (0, 0, 0.1, 0.1, 0.2, 0.1, 0.3, 0), "loop": (0, 0, 60, 40, -40, 40, 20, 0),
    "big": (0, 0, 400, 0, 400, 300, 0, 300), "degenerate": (5, 5, 5, 5, 5, 5, 5, 5), "cusp": (0, 0, 50, 50, -50, 50, 0, 0),
}
for name, c in curves.items():
    for th in (0.25, 0.5, 0.01, 2.0):
        write("poly_%s_t%s" % (name, str(th).replace(".", "_")), ["poly %s %s" % (f(th), " ".join(f(v) for v in c))])
# --- QBezier::shifted (offsets incl. semicircle case and give-up path)
for name, c in curves.items():
    for off in (0.35, 1.0, 3.0):
        for th in (0.25, 0.01):
            write("shift_%s_o%s_t%s" % (name, str(off).replace(".", "_"), str(th).replace(".", "_")),
                  ["shift %s %s %s" % (f(off), f(th), " ".join(f(v) for v in c))])
write("shift_semicircle", ["shift 5 0.25 10 10 20 10 20 10.5 10 10.5"])
write("shift_semicircle2", ["shift 3 0.25 10 10 10.2 10.1 9.8 10.1 10 10"])
write("shift_reverse_tiny", ["shift 2 0.25 0 0 1 0.2 -1 0.2 0 0"])
# --- bounds / length / bezierOnInterval / getSubRange / pointAt / tAtLength
for i, (name, c) in enumerate(curves.items()):
    for t0, t1 in ((0.0, 1.0), (0.2, 0.8), (0.0, 0.5), (0.3, 1.0)):
        write("misc_%s_%s_%s" % (name, str(t0).replace(".", "_"), str(t1).replace(".", "_")),
              ["misc %s %s %s" % (" ".join(f(v) for v in c), f(t0), f(t1)) + " 7.5"][0:1])
# --- qt_scaleForTransform
mats = [(1, 0, 0, 1, 0, 0), (1.46667, 0, 0, 1.46667, 3, 4), (2, 0, 0, 3, 0, 0), (-2, 0, 0, 2, 0, 0), (0, 1, -1, 0, 0, 0),
        (math.cos(0.5) * 2, math.sin(0.5) * 2, -math.sin(0.5) * 2, math.cos(0.5) * 2, 0, 0), (1, 0.5, 0, 1, 0, 0),
        (1, 0.2, 0.7, 1, 0, 0), (0, 0, 0, 0, 0, 0), (1.0000000000001, 0, 0, 1, 1e-13, 0), (3, 1, 1, 3, 2, 2), (0.5, 0, 0, 0.5, 0, 0)]
for i, m in enumerate(mats):
    write("scale_%02d" % i, ["scale " + " ".join(f(v) for v in m)])

# --- extra sweeps closing coverage gaps found by mutation checks (round-join inner-angle threshold, semicircle test)
rng2 = random.Random(77)
for i in range(30):
    turn = rng2.uniform(60, 130) * rng2.choice([-1, 1])
    a = math.radians(turn)
    p0, p1 = (10.0, 20.0), (40.0, 20.0)
    p2 = (p1[0] + 30 * math.cos(a), p1[1] + 30 * math.sin(a))
    stroke("roundjoin_sweep_%02d" % i, rng2.choice([1.8, 3.0, 8.0]), "round", "flat", 4, poly([p0, p1, p2]))
for i in range(40):
    s = rng2.choice([0.02, 0.05, 0.08])
    c = [rng2.uniform(-s, s) for _ in range(8)]
    write("shift_tiny_random_%02d" % i, ["shift 1.0 0.25 %s" % " ".join(f(v) for v in c)])
for i in range(10):
    s = rng2.choice([0.02, 0.05])
    els = [M(10 + rng2.uniform(-s, s), 10 + rng2.uniform(-s, s)),
           C(*[10 + rng2.uniform(-s, s) for _ in range(6)])]
    stroke("tiny_curve_random_%02d" % i, 1.0, "round", rng2.choice(CAPS), 4, els)
# tiny turns: the round join's inner-side test uses angle > 90.01 (angle = 90 + turn/2 on the inner side)
for i, turn in enumerate((0.01, 0.03, 0.05, 0.1, 0.2, 0.5, 0.9, 1.1, 1.5, 3.0)):
    for sgn in (1, -1):
        a = math.radians(turn * sgn)
        p0, p1 = (10.0, 20.0), (40.0, 20.0)
        p2 = (p1[0] + 30 * math.cos(a), p1[1] + 30 * math.sin(a))
        stroke("roundjoin_tiny_turn_%02d_%s" % (i, "p" if sgn > 0 else "n"), 2.0, "round", "flat", 4, poly([p0, p1, p2]))
for i in range(40):
    s = rng2.choice([0.3, 0.6, 0.95])
    c = [rng2.uniform(-s, s) for _ in range(8)]
    write("shift_semicircle_random_%02d" % i, ["shift 20.0 0.25 %s" % " ".join(f(v) for v in c)])
# short first segment + tiny turn: the intersection is unbounded so the angle > 90.01 test decides
for i, turn in enumerate((0.05, 0.3, 0.7, 1.0, 2.0, 5.0)):
    for sgn in (1, -1):
        for seg in (0.02, 0.2):
            a = math.radians(turn * sgn)
            p0, p1 = (10.0, 20.0), (10.0 + seg, 20.0)
            p2 = (p1[0] + 30 * math.cos(a), p1[1] + 30 * math.sin(a))
            stroke("roundjoin_short_seg_%02d_%s_%s" % (i, "p" if sgn > 0 else "n", str(seg).replace(".", "_")), 8.0, "round", "flat", 4, poly([p0, p1, p2]))
# near-U-turns: on the inner side angle = 180 - turn/2, so 90.01 < angle <= 90.5 means turn in [179, 179.98]
for i, turn in enumerate((170, 175, 178, 178.9, 179.0, 179.2, 179.5, 179.9, 179.97, 179.99, 180)):
    for sgn in (1, -1):
        a = math.radians(turn * sgn)
        p0, p1 = (10.0, 20.0), (40.0, 20.0)
        p2 = (p1[0] + 30 * math.cos(a), p1[1] + 30 * math.sin(a))
        stroke("roundjoin_uturn_%02d_%s" % (i, "p" if sgn > 0 else "n"), 3.0, "round", "flat", 4, poly([p0, p1, p2]))
