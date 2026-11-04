// Differential harness for the Rust port of QStroker / QBezier (work/2026-11-04-panel-rust card 2R-stroker).
// Reads one job file (argv[1]) and prints the emitted elements with %.17g.
// Job kinds (first line):
//   stroke:   "pen <width> <join miter|bevel|round|svgmiter> <cap flat|square|round> <miterlimit> [force_open] [implicit_close]"
//             optional "matrix m11 m12 m21 m22 dx dy", then M x y / L x y / C c1x c1y c2x c2y ex ey
//             call sequence = QPaintEngineEx::stroke non-cosmetic branch
//   poly:     "poly <threshold> x1 y1 x2 y2 x3 y3 x4 y4"       -> QBezier::addToPolygon(QDataBuffer) + toPolygon
//   shift:    "shift <offset> <threshold> x1 y1 ... x4 y4"     -> QBezier::shifted(16 slots)
//   scale:    "scale m11 m12 m21 m22 dx dy"                   -> qt_scaleForTransform
//   misc:     "misc x1 y1 ... x4 y4 t0 t1"                    -> bounds, length, bezierOnInterval, getSubRange, pointAt, tAtLength
#include <QtGui/private/qstroker_p.h>
#include <QtGui/private/qbezier_p.h>
#include <QtGui/qpolygon.h>
#include <QtGui/qtransform.h>
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <string>
#include <vector>
#include <fstream>
#include <sstream>

static void hMove(qreal x, qreal y, void *) { printf("M %.17g %.17g\n", x, y); }
static void hLine(qreal x, qreal y, void *) { printf("L %.17g %.17g\n", x, y); }
static void hCubic(qreal a, qreal b, qreal c, qreal d, qreal e, qreal f, void *)
{ printf("C %.17g %.17g %.17g %.17g %.17g %.17g\n", a, b, c, d, e, f); }

static void pr(const char *tag, const QBezier &b)
{ printf("%s %.17g %.17g %.17g %.17g %.17g %.17g %.17g %.17g\n", tag, b.x1, b.y1, b.x2, b.y2, b.x3, b.y3, b.x4, b.y4); }

int main(int argc, char **argv)
{
    if (argc < 2) { fprintf(stderr, "usage: harness job\n"); return 2; }
    std::ifstream in(argv[1]);
    std::string line;
    std::vector<std::vector<std::string>> rows;
    while (std::getline(in, line)) {
        if (line == "---") break;
        if (line.empty() || line[0] == '#') continue;
        std::istringstream ss(line);
        std::vector<std::string> t; std::string w;
        while (ss >> w) t.push_back(w);
        if (!t.empty()) rows.push_back(t);
    }
    if (rows.empty()) return 2;
    auto num = [](const std::string &s) { return strtod(s.c_str(), nullptr); };
    const std::string kind = rows[0][0];

    if (kind == "pen") {
        const auto &p = rows[0];
        double width = num(p[1]);
        Qt::PenJoinStyle join = Qt::MiterJoin;
        if (p[2] == "bevel") join = Qt::BevelJoin; else if (p[2] == "round") join = Qt::RoundJoin;
        else if (p[2] == "svgmiter") join = Qt::SvgMiterJoin;
        Qt::PenCapStyle cap = Qt::FlatCap;
        if (p[3] == "square") cap = Qt::SquareCap; else if (p[3] == "round") cap = Qt::RoundCap;
        double miter = num(p[4]);
        bool force_open = false, implicit_close = false;
        for (size_t i = 5; i < p.size(); ++i) { if (p[i] == "force_open") force_open = true; if (p[i] == "implicit_close") implicit_close = true; }
        QTransform m;
        std::vector<std::vector<std::string>> els;
        for (size_t i = 1; i < rows.size(); ++i) {
            if (rows[i][0] == "matrix") m = QTransform(num(rows[i][1]), num(rows[i][2]), num(rows[i][3]), num(rows[i][4]), num(rows[i][5]), num(rows[i][6]));
            else els.push_back(rows[i]);
        }
        QStroker stroker;
        stroker.setMoveToHook(hMove); stroker.setLineToHook(hLine); stroker.setCubicToHook(hCubic);
        // QPaintEngineEx::stroke: setJoinStyle, setCapStyle, setMiterLimit, setStrokeWidth, setForceOpen
        stroker.setJoinStyle(join);
        stroker.setCapStyle(cap);
        stroker.setMiterLimit(miter);
        if (width == 0) stroker.setStrokeWidth(1); else stroker.setStrokeWidth(width);
        stroker.setForceOpen(force_open);
        stroker.setCurveThresholdFromTransform(m);
        stroker.begin(nullptr);
        double fx = 0, fy = 0; bool have_first = false;
        for (auto &e : els) {
            if (e[0] == "M") { double x = num(e[1]), y = num(e[2]); if (!have_first) { fx = x; fy = y; have_first = true; } stroker.moveTo(x, y); }
            else if (e[0] == "L") { stroker.lineTo(num(e[1]), num(e[2])); }
            else if (e[0] == "C") { stroker.cubicTo(num(e[1]), num(e[2]), num(e[3]), num(e[4]), num(e[5]), num(e[6])); }
        }
        if (implicit_close) stroker.lineTo(fx, fy);
        stroker.end();
        return 0;
    }
    if (kind == "poly") {
        const auto &p = rows[0];
        double th = num(p[1]);
        QBezier b = QBezier::fromPoints(QPointF(num(p[2]), num(p[3])), QPointF(num(p[4]), num(p[5])), QPointF(num(p[6]), num(p[7])), QPointF(num(p[8]), num(p[9])));
        QDataBuffer<QPointF> buf(0);
        b.addToPolygon(buf, th);
        for (int i = 0; i < buf.size(); ++i) printf("P %.17g %.17g\n", buf.at(i).x(), buf.at(i).y());
        QPolygonF poly = b.toPolygon(th);
        for (int i = 0; i < poly.size(); ++i) printf("T %.17g %.17g\n", poly.at(i).x(), poly.at(i).y());
        return 0;
    }
    if (kind == "shift") {
        const auto &p = rows[0];
        double off = num(p[1]); double th = num(p[2]);
        QBezier b = QBezier::fromPoints(QPointF(num(p[3]), num(p[4])), QPointF(num(p[5]), num(p[6])), QPointF(num(p[7]), num(p[8])), QPointF(num(p[9]), num(p[10])));
        QBezier out[16];
        int n = b.shifted(out, 16, off, float(th));
        printf("N %d\n", n);
        for (int i = 0; i < n; ++i) pr("B", out[i]);
        return 0;
    }
    if (kind == "scale") {
        const auto &p = rows[0];
        QTransform m(num(p[1]), num(p[2]), num(p[3]), num(p[4]), num(p[5]), num(p[6]));
        qreal s = -12345; bool r = qt_scaleForTransform(m, &s);
        printf("S %.17g %d\n", s, int(r));
        return 0;
    }
    if (kind == "misc") {
        const auto &p = rows[0];
        QBezier b = QBezier::fromPoints(QPointF(num(p[1]), num(p[2])), QPointF(num(p[3]), num(p[4])), QPointF(num(p[5]), num(p[6])), QPointF(num(p[7]), num(p[8])));
        double t0 = num(p[9]), t1 = num(p[10]);
        QRectF r = b.bounds();
        printf("R %.17g %.17g %.17g %.17g\n", r.x(), r.y(), r.width(), r.height());
        printf("L %.17g %.17g\n", b.length(), b.length(0.5));
        pr("I", b.bezierOnInterval(t0, t1));
        pr("G", b.getSubRange(t0, t1));
        QPointF pt = b.pointAt(t0);
        printf("P %.17g %.17g\n", pt.x(), pt.y());
        printf("A %.17g\n", b.tAtLength(num(p[11])));
        return 0;
    }
    return 2;
}
