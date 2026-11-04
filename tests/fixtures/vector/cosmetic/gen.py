#!/usr/bin/env python3
"""Generates cases.txt: jobs for harness.cpp (real QPainter on a QImage, as QtSvg paints strokes) + the pixels Qt produced.
usage: gen.py HARNESS_BINARY   (QT_QPA_PLATFORM=offscreen is set here)"""
import math, os, random, struct, subprocess, sys

def hd(v):  # double -> 16 hex digits of its IEEE bits
    return struct.pack('>d', float(v)).hex()

def arc_to_cubics(x0, y0, rx, ry, phi_deg, large, sweep, x1, y1):
    """SVG endpoint arc -> list of cubic segments ((c1),(c2),(e)) (any exact conversion will do for a stroker test)."""
    phi = math.radians(phi_deg)
    cp, sp = math.cos(phi), math.sin(phi)
    dx, dy = (x0 - x1) / 2, (y0 - y1) / 2
    x1p, y1p = cp * dx + sp * dy, -sp * dx + cp * dy
    rx, ry = abs(rx), abs(ry)
    lam = x1p ** 2 / rx ** 2 + y1p ** 2 / ry ** 2
    if lam > 1:
        rx *= math.sqrt(lam); ry *= math.sqrt(lam)
    num = rx ** 2 * ry ** 2 - rx ** 2 * y1p ** 2 - ry ** 2 * x1p ** 2
    den = rx ** 2 * y1p ** 2 + ry ** 2 * x1p ** 2
    co = math.sqrt(max(0, num / den)) * (-1 if large == sweep else 1)
    cxp, cyp = co * rx * y1p / ry, -co * ry * x1p / rx
    cx, cy = cp * cxp - sp * cyp + (x0 + x1) / 2, sp * cxp + cp * cyp + (y0 + y1) / 2
    def ang(ux, uy, vx, vy):
        a = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        return a
    t1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not sweep and dt > 0: dt -= 2 * math.pi
    if sweep and dt < 0: dt += 2 * math.pi
    n = max(1, int(math.ceil(abs(dt) / (math.pi / 2) - 1e-9)))
    d = dt / n
    out = []
    k = 4 / 3 * math.tan(d / 4)
    def pt(t):
        x, y = rx * math.cos(t), ry * math.sin(t)
        return cp * x - sp * y + cx, sp * x + cp * y + cy
    def dpt(t):
        x, y = -rx * math.sin(t), ry * math.cos(t)
        return cp * x - sp * y, sp * x + cp * y
    for i in range(n):
        ta, tb = t1 + i * d, t1 + (i + 1) * d
        pa, pb = pt(ta), pt(tb)
        da, db = dpt(ta), dpt(tb)
        out.append(((pa[0] + k * da[0], pa[1] + k * da[1]), (pb[0] - k * db[0], pb[1] - k * db[1]), pb))
    return out

class Case:
    def __init__(self, name, **kw):
        self.name = name
        self.size = kw.get('size', (32, 32)); self.bg = kw.get('bg', 0)
        self.width = kw.get('width', 0.7); self.cap = kw.get('cap', 0); self.cosmetic = kw.get('cosmetic', 0)
        self.dash = kw.get('dash', []); self.offset = kw.get('offset', 0.0)
        self.color = kw.get('color', (255, 0, 0, 0)); self.opacity = kw.get('opacity', 1.0)
        self.aa = kw.get('aa', 1); self.matrix = kw.get('matrix', (1, 0, 0, 1, 0, 0)); self.clip = kw.get('clip')
        self.path = []
        self.draws = []  # extra QPainter calls after the path: ('rect', x, y, w, h) ('polyline'|'polygon', [x, y, ..]) ('line', x1, y1, x2, y2) ('lines', [x1, y1, x2, y2, ..]) ('point', x, y)
    def M(self, x, y): self.path.append(('M', x, y)); return self
    def L(self, x, y): self.path.append(('L', x, y)); return self
    def C(self, *a): self.path.append(('C',) + a); return self
    def Z(self): self.path.append(('Z',)); return self
    def D(self, *d): self.draws.append(d); return self
    def A(self, x0, y0, rx, ry, rot, large, sweep, x1, y1):
        for c1, c2, e in arc_to_cubics(x0, y0, rx, ry, rot, large, sweep, x1, y1):
            self.C(c1[0], c1[1], c2[0], c2[1], e[0], e[1])
        return self
    def text(self):
        l = ['case ' + self.name, 'size %d %d' % self.size, 'bg %08x' % self.bg,
             'pen %s %d %d' % (hd(self.width), self.cap, self.cosmetic),
             'dash %d %s%s' % (len(self.dash), ''.join(hd(v) + ' ' for v in self.dash), hd(self.offset)),
             'color %d %d %d %d' % self.color, 'opacity ' + hd(self.opacity), 'aa %d' % self.aa,
             'matrix ' + ' '.join(hd(v) for v in self.matrix)]
        if self.clip: l.append('clip %d %d %d %d' % self.clip)
        l.append('path %d' % len(self.path))
        for e in self.path:
            l.append(e[0] + ''.join(' ' + hd(v) for v in e[1:]))
        for d in self.draws:
            if d[0] in ('polyline', 'polygon', 'lines'):
                l.append('%s %d %s' % (d[0], len(d[1]) // 2, ' '.join(hd(v) for v in d[1])))
            else:
                l.append(d[0] + ''.join(' ' + hd(v) for v in d[1:]))
        l.append('end')
        return '\n'.join(l)

cases = []
def add(c): cases.append(c); return c

# straight lines in all octants (from the centre), aliased and antialiased
for aa in (1, 0):
    for i in range(16):
        a = i * math.pi / 8 + 0.07
        c = add(Case('oct%02d-aa%d' % (i, aa), aa=aa))
        c.M(16.3, 15.6).L(16.3 + 11.4 * math.cos(a), 15.6 + 11.4 * math.sin(a))
# axis aligned, diagonal, short segments
for aa in (1, 0):
    add(Case('horiz-aa%d' % aa, aa=aa)).M(3.2, 10.5).L(27.8, 10.5)
    add(Case('horiz-half-aa%d' % aa, aa=aa)).M(3.0, 10.0).L(27.0, 10.0)
    add(Case('vert-aa%d' % aa, aa=aa)).M(10.5, 3.2).L(10.5, 27.8)
    add(Case('diag-aa%d' % aa, aa=aa)).M(4, 4).L(28, 28)
    add(Case('antidiag-aa%d' % aa, aa=aa)).M(28.5, 4.5).L(4.5, 28.5)
    for j, (dx, dy) in enumerate([(0.3, 0.2), (0.9, 0.0), (0.0, -0.8), (0.6, 0.6), (1.2, 0.4)]):
        add(Case('short%d-aa%d' % (j, aa), aa=aa)).M(12.4, 13.3).L(12.4 + dx, 13.3 + dy)
    add(Case('point-aa%d' % aa, aa=aa, cap=1)).M(9.4, 9.6).L(9.4, 9.6)
# closed polygons (Z), explicitly closed polylines, open polylines
for aa in (1, 0):
    add(Case('tri-closed-aa%d' % aa, aa=aa)).M(6.2, 5.3).L(26.1, 9.8).L(14.7, 26.4).Z()
    add(Case('sq-closed-aa%d' % aa, aa=aa)).M(6.5, 6.5).L(25.5, 6.5).L(25.5, 25.5).L(6.5, 25.5).Z()
    add(Case('sq-repeat-aa%d' % aa, aa=aa)).M(6, 6).L(25, 6).L(25, 25).L(6, 25).L(6, 6)
    add(Case('poly-open-aa%d' % aa, aa=aa)).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(23.6, 6.6).L(28.9, 19.3)
    add(Case('poly-small-steps-aa%d' % aa, aa=aa)).M(4.1, 4.2).L(5.0, 4.6).L(5.7, 5.7).L(6.2, 6.9).L(8.0, 7.1).L(9.1, 8.8).L(11.5, 9.0)
    add(Case('two-subpaths-aa%d' % aa, aa=aa)).M(4, 4).L(12, 9).L(5, 14).M(18, 6).L(27, 6).L(22, 15).Z()
# cubics, wifi fan arcs
for aa in (1, 0):
    add(Case('cubic-s-aa%d' % aa, aa=aa)).M(4.5, 24.5).C(10.5, 2.5, 20.5, 30.5, 27.5, 7.5)
    add(Case('cubic-loop-aa%d' % aa, aa=aa)).M(6, 20).C(30, 4, 2, 4, 26, 20)
    add(Case('cubic-closed-aa%d' % aa, aa=aa)).M(16, 5).C(30, 5, 30, 25, 16, 27).C(2, 25, 2, 5, 16, 5).Z()
    c = add(Case('wifi-inner-aa%d' % aa, aa=aa, size=(48, 48), matrix=(1.0, 0, 0, 1.0, -14.0, -22.0)))
    c.M(24.8, 31.1).A(24.8, 31.1, 3.8, 3.8, 0, 0, 1, 31.2, 31.1)
    c = add(Case('wifi-fan-aa%d' % aa, aa=aa, size=(48, 48), matrix=(1.15, 0, 0, 1.15, -18.5, -29.0)))
    c.M(21.5, 28.4).A(21.5, 28.4, 7.5, 7.5, 0, 0, 1, 34.5, 28.4)
    c.M(18.2, 25.1).A(18.2, 25.1, 11.5, 11.5, 0, 0, 1, 37.8, 25.1)
    c.M(14.8, 21.9).A(14.8, 21.9, 16.0, 16.0, 0, 0, 1, 41.2, 21.9)
# caps (flat/square/round) with open and closed paths, polylines and cubics
for aa in (1, 0):
    for cap, cn in ((0, 'flat'), (1, 'square'), (2, 'round')):
        add(Case('cap-%s-line-aa%d' % (cn, aa), aa=aa, cap=cap)).M(6.3, 8.4).L(25.7, 14.9)
        add(Case('cap-%s-poly-aa%d' % (cn, aa), aa=aa, cap=cap)).M(5.2, 22.6).L(12.8, 8.3).L(20.1, 20.4).L(27.4, 9.2)
        add(Case('cap-%s-cubic-aa%d' % (cn, aa), aa=aa, cap=cap)).M(5, 25).C(8, 2, 22, 2, 27, 25)
        add(Case('cap-%s-closed-aa%d' % (cn, aa), aa=aa, cap=cap)).M(8, 8).L(24, 10).L(14, 24).Z()
# dashed pens
for aa in (1, 0):
    add(Case('dash-line-aa%d' % aa, aa=aa, dash=[3.0, 2.0])).M(2.3, 8.4).L(29.7, 8.4)
    add(Case('dash-diag-aa%d' % aa, aa=aa, dash=[4.0, 3.0], offset=1.5)).M(3, 4).L(28, 27)
    add(Case('dash-poly-aa%d' % aa, aa=aa, dash=[2.0, 1.0, 5.0, 2.0])).M(4, 26).L(10, 6).L(20, 24).L(28, 8)
    add(Case('dash-closed-aa%d' % aa, aa=aa, dash=[3.0, 3.0], cap=1)).M(7, 7).L(25, 8).L(24, 25).L(8, 24).Z()
    add(Case('dash-cubic-aa%d' % aa, aa=aa, dash=[1.5, 1.5], offset=0.75)).M(4.5, 24.5).C(10.5, 2.5, 20.5, 30.5, 27.5, 7.5)
    add(Case('dash-rev-aa%d' % aa, aa=aa, dash=[3.0, 2.0])).M(29.7, 20.4).L(2.3, 20.4)
# transforms: scales, flips, fractional translations, rotation (cosmetic)
tr = [('s100', (1, 0, 0, 1, 0, 0)), ('s115', (1.15, 0, 0, 1.15, 0.3, 0.7)), ('s140', (1.4, 0, 0, 1.4, 0.25, 0.5)),
      ('s120', (1.2, 0, 0, 1.2, 0, 0)), ('flipx', (-1, 0, 0, 1, 31.4, 0.2)), ('flipy', (1, 0, 0, -1, 0.6, 31.1)),
      ('flipxy', (-1, 0, 0, -1, 31.7, 31.3)), ('frac', (1, 0, 0, 1, 0.37, 0.61)), ('rot', (0.92, 0.39, -0.39, 0.92, 4.2, 1.1))]
for n, m in tr:
    for aa in (1, 0):
        c = add(Case('xf-%s-aa%d' % (n, aa), aa=aa, matrix=m, width=0.7 if n != 'rot' else 0.6))
        c.M(3.3, 4.1).L(14.6, 20.2).L(21.4, 6.8).C(24, 10, 18, 22, 10, 21)
# colours, opacity, backgrounds
for aa in (1, 0):
    add(Case('alpha-aa%d' % aa, aa=aa, color=(128, 200, 40, 40))).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)
    add(Case('opacity-aa%d' % aa, aa=aa, opacity=0.5, color=(255, 20, 90, 200))).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)
    add(Case('opacity-alpha-aa%d' % aa, aa=aa, opacity=0.37, color=(200, 20, 90, 200))).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)
    add(Case('bg-opaque-aa%d' % aa, aa=aa, bg=0xff3366aa, color=(180, 255, 255, 255))).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)
    add(Case('bg-half-aa%d' % aa, aa=aa, bg=0x80402010, color=(255, 0, 0, 0), opacity=0.8)).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)
# cosmetic pens (width in device pixels), widths 0 / 0.5 / 1
for aa in (1, 0):
    for w, wn in ((1.0, '1'), (0.5, 'half'), (0.0, '0')):
        add(Case('cosm-%s-aa%d' % (wn, aa), aa=aa, width=w, cosmetic=1, matrix=(1.3, 0, 0, 1.3, 0.2, 0.4))).M(3.3, 4.1).L(14.6, 20.2).L(21.4, 6.8)
    add(Case('cosm-rot-aa%d' % aa, aa=aa, width=1.0, cosmetic=1, matrix=(0.9, 0.4, -0.4, 0.9, 4, 2))).M(3.3, 4.1).L(14.6, 20.2).L(21.4, 6.8).C(24, 10, 18, 22, 10, 21)
# rectangle clip (state->clip: FastDraw writers)
for aa in (1, 0):
    add(Case('clip-aa%d' % aa, aa=aa, clip=(5, 6, 20, 18))).M(2.2, 3.3).L(29.7, 27.1).L(3.0, 25.2).L(28.0, 4.4)
    add(Case('clip-dash-aa%d' % aa, aa=aa, clip=(4, 4, 24, 24), dash=[2.0, 1.0], opacity=0.6, color=(200, 30, 150, 60))).M(2.2, 3.3).L(29.7, 27.1).C(3, 25, 20, 2, 28, 4)
    add(Case('clip-closed-aa%d' % aa, aa=aa, clip=(8, 8, 16, 16), cap=1)).M(4, 4).L(28, 6).L(20, 28).Z()
# lines crossing the device rect edges (rough clipping)
for aa in (1, 0):
    add(Case('edge-left-aa%d' % aa, aa=aa)).M(-10.5, 12.5).L(12.5, 14.5)
    add(Case('edge-right-aa%d' % aa, aa=aa)).M(20.5, 3.5).L(48.5, 40.5)
    add(Case('edge-out-aa%d' % aa, aa=aa)).M(-10, -10).L(-1, 40).L(60, 20)
    add(Case('edge-cross-aa%d' % aa, aa=aa)).M(-5.3, 8.1).L(38.2, 12.7).L(14.2, -6.5).L(20.4, 41.3)
# QPainter::drawRect / drawPolyline / drawPolygon / drawLine / drawPoint (QRectVectorPath with ImplicitClose, polygon hints, drawLines, drawPoints)
for aa in (1, 0):
    add(Case('rect-aa%d' % aa, aa=aa)).D('rect', 5.5, 6.5, 20, 15)
    add(Case('rect-frac-aa%d' % aa, aa=aa, cap=1)).D('rect', 4.3, 5.7, 21.4, 12.9)
    add(Case('rect-dash-aa%d' % aa, aa=aa, dash=[2.0, 2.0])).D('rect', 4.3, 5.7, 21.4, 12.9)
    add(Case('rect-thin-aa%d' % aa, aa=aa)).D('rect', 8.2, 9.4, 0.6, 14.0)
    add(Case('polyline-aa%d' % aa, aa=aa, cap=2)).D('polyline', [4.2, 24.4, 10.8, 8.1, 17.3, 21.9, 27.6, 6.6])
    add(Case('polygon-aa%d' % aa, aa=aa)).D('polygon', [4.2, 24.4, 10.8, 8.1, 17.3, 21.9, 27.6, 6.6])
    add(Case('polygon-repeat-aa%d' % aa, aa=aa)).D('polygon', [6, 6, 25, 6, 25, 25, 6, 6])
    add(Case('line-aa%d' % aa, aa=aa)).D('line', 3.4, 5.1, 26.2, 17.9)
    add(Case('line-cap-aa%d' % aa, aa=aa, cap=1)).D('line', 3.4, 5.1, 26.2, 17.9)
    add(Case('line-dash-aa%d' % aa, aa=aa, dash=[3.0, 1.0])).D('line', 3.4, 5.1, 26.2, 17.9)
    add(Case('lines-aa%d' % aa, aa=aa, cap=1)).D('line', 3.4, 5.1, 26.2, 17.9).D('line', 26.2, 17.9, 4.0, 27.0).D('line', 4.0, 27.0, 3.4, 5.1)
    add(Case('drawlines-aa%d' % aa, aa=aa, cap=1)).D('lines', [3.4, 5.1, 26.2, 17.9, 26.2, 17.9, 4.0, 27.0, 4.0, 27.0, 3.4, 5.1])
    add(Case('drawlines-dash-aa%d' % aa, aa=aa, dash=[2.0, 1.0])).D('lines', [3.4, 5.1, 26.2, 17.9, 4.0, 27.0, 26.7, 26.1, 2.2, 3.3, 29.0, 3.7])
    add(Case('line-degenerate-aa%d' % aa, aa=aa)).D('line', 9.3, 9.7, 9.3, 9.7)
    add(Case('points-aa%d' % aa, aa=aa, opacity=0.9)).D('point', 5.3, 6.7).D('point', 5.8, 7.2).D('point', 20.5, 20.5).D('point', -1.5, 4.0)
    add(Case('line-xf-aa%d' % aa, aa=aa, matrix=(1.15, 0, 0, 1.15, 0.4, 0.2))).D('line', 3.4, 5.1, 22.2, 17.9)
# routing check: width 1.5 is not a cosmetic-stroker pen (Qt strokes it as a polygon), the Rust test asserts it differs
add(Case('notfast-w15-aa1', aa=1, width=1.5)).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)
add(Case('notfast-w15-aa0', aa=0, width=1.5)).M(4.2, 24.4).L(10.8, 8.1).L(17.3, 21.9).L(27.6, 6.6)

# random stress cases
rnd = random.Random(20261104)
for i in range(60):
    aa = i % 2
    kind = rnd.choice(['line', 'poly', 'cubic', 'closed', 'mixed'])
    m = rnd.choice([(1, 0, 0, 1, 0, 0), (1.15, 0, 0, 1.15, rnd.random(), rnd.random()), (1.4, 0, 0, 1.4, rnd.random(), rnd.random()),
                    (-1, 0, 0, 1, 32 + rnd.random(), rnd.random()), (1, 0, 0, -1, rnd.random(), 32 + rnd.random()), (1, 0, 0, 1, rnd.random(), rnd.random())])
    s = abs(m[0])
    c = Case('rand%02d-%s-aa%d' % (i, kind, aa), aa=aa, matrix=m, width=rnd.choice([0.5, 0.6, 0.7]) / max(s, 1.0),
             cap=rnd.choice([0, 0, 1, 2]), color=rnd.choice([(255, 0, 0, 0), (200, 60, 120, 200), (255, 255, 255, 255)]),
             opacity=rnd.choice([1.0, 1.0, 0.5, 0.73]), bg=rnd.choice([0, 0, 0xff102030]),
             dash=rnd.choice([[], [], [3.0, 2.0], [1.0, 1.0], [4.0, 1.0, 1.0, 1.0]]), offset=rnd.choice([0.0, 0.0, 1.3]))
    P = lambda: (rnd.uniform(1, 30), rnd.uniform(1, 30))
    x, y = P(); c.M(x, y)
    if kind == 'line':
        c.L(*P())
    elif kind in ('poly', 'closed'):
        for _ in range(rnd.randint(2, 6)): c.L(*P())
        if kind == 'closed': c.Z()
    elif kind == 'cubic':
        a, b, d = P(), P(), P(); c.C(a[0], a[1], b[0], b[1], d[0], d[1])
    else:
        c.L(*P()); a, b, d = P(), P(), P(); c.C(a[0], a[1], b[0], b[1], d[0], d[1]); c.L(*P())
        if rnd.random() < 0.4: c.Z()
    add(c)

if __name__ == '__main__':
    harness = sys.argv[1]
    inp = '\n'.join(c.text() for c in cases) + '\n'
    env = dict(os.environ, QT_QPA_PLATFORM='offscreen')
    out = subprocess.run([harness], input=inp, text=True, capture_output=True, env=env, check=True).stdout
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, 'cases.txt'), 'w') as f:
        f.write(out)
    print('%d cases' % len(cases))
