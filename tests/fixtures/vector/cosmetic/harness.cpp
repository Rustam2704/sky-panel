// Differential harness for the Rust port of QCosmeticStroker (card 2R-cosmetic).
// stdin: cases; stdout: the same cases with a "px" section appended (pixels that differ from the background).
// Case format (one token per field, doubles as 16 hex digits = IEEE bits):
//   case NAME / size W H / bg HEX32 / pen WIDTH CAP COSMETIC / dash N V.. OFFSET / color A R G B / opacity D / aa 0|1
//   / matrix 6xD / clip X Y W H (optional) / path N / M x y | L x y | C x y x y x y | Z
//   then optional draw commands run after the path: rect X Y W H | polyline N x y.. | polygon N x y.. | lines N x1 y1 x2 y2.. | line X1 Y1 X2 Y2 | point X Y
//   (QPainter::drawRect / drawPolyline / drawPolygon / drawLine / drawPoint with QRectF/QPointF/QLineF) / end
#include <QtGui/QImage>
#include <QtGui/QPainter>
#include <QtGui/QPainterPath>
#include <QtGui/QPen>
#include <QtGui/QGuiApplication>
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <cstdint>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

static double hd(const std::string &s)
{
    uint64_t u = strtoull(s.c_str(), nullptr, 16);
    double d; memcpy(&d, &u, 8); return d;
}

int main(int argc, char **argv)
{
    QGuiApplication app(argc, argv);
    std::string line;
    std::vector<std::string> block;
    while (std::getline(std::cin, line)) {
        if (line.empty()) continue;
        block.push_back(line);
        if (line != "end") continue;
        int W = 0, H = 0; uint32_t bg = 0; double pw = 1; int cap = 0, cosm = 0; std::vector<double> dash; double doff = 0;
        int ca = 255, cr = 0, cg = 0, cb = 0; double opacity = 1; int aa = 0; double m[6] = {1, 0, 0, 1, 0, 0};
        std::vector<std::vector<double>> rects, lines, points; std::vector<std::pair<bool, std::vector<double>>> polys; std::vector<int> order; bool haveClip = false; int cx = 0, cy = 0, cw = 0, ch = 0; QPainterPath path;
        for (size_t i = 0; i < block.size(); ++i) {
            std::istringstream ss(block[i]); std::string k; ss >> k;
            if (k == "size") ss >> W >> H;
            else if (k == "bg") { std::string s; ss >> s; bg = (uint32_t)strtoul(s.c_str(), nullptr, 16); }
            else if (k == "pen") { std::string s; ss >> s >> cap >> cosm; pw = hd(s); }
            else if (k == "dash") { int n; ss >> n; for (int j = 0; j < n; ++j) { std::string s; ss >> s; dash.push_back(hd(s)); } std::string s; ss >> s; doff = hd(s); }
            else if (k == "color") ss >> ca >> cr >> cg >> cb;
            else if (k == "opacity") { std::string s; ss >> s; opacity = hd(s); }
            else if (k == "aa") ss >> aa;
            else if (k == "matrix") { for (int j = 0; j < 6; ++j) { std::string s; ss >> s; m[j] = hd(s); } }
            else if (k == "clip") { haveClip = true; ss >> cx >> cy >> cw >> ch; }
            else if (k == "rect" || k == "line") { std::vector<double> v(4); for (int j = 0; j < 4; ++j) { std::string s; ss >> s; v[j] = hd(s); } (k == "rect" ? rects : lines).push_back(v); order.push_back(k == "rect" ? 1 : 2); }
            else if (k == "point") { std::vector<double> v(2); for (int j = 0; j < 2; ++j) { std::string s; ss >> s; v[j] = hd(s); } points.push_back(v); order.push_back(3); }
            else if (k == "polyline" || k == "polygon" || k == "lines") { int n; ss >> n; std::vector<double> v; for (int j = 0; j < 2 * n; ++j) { std::string s; ss >> s; v.push_back(hd(s)); } polys.push_back({k == "polygon", v}); order.push_back(k == "lines" ? 5 : 4); if (k == "lines") polys.back().first = false; }
            else if (k == "path") {
                int n; ss >> n;
                for (int j = 0; j < n; ++j) {
                    std::istringstream es(block[++i]); std::string op; es >> op; std::string a[6];
                    if (op == "M") { es >> a[0] >> a[1]; path.moveTo(hd(a[0]), hd(a[1])); }
                    else if (op == "L") { es >> a[0] >> a[1]; path.lineTo(hd(a[0]), hd(a[1])); }
                    else if (op == "C") { for (int q = 0; q < 6; ++q) es >> a[q]; path.cubicTo(hd(a[0]), hd(a[1]), hd(a[2]), hd(a[3]), hd(a[4]), hd(a[5])); }
                    else if (op == "Z") path.closeSubpath();
                }
            }
        }
        QImage img(W, H, QImage::Format_ARGB32_Premultiplied);
        img.fill((uint)bg);
        {
            QPainter p(&img);
            p.setRenderHint(QPainter::Antialiasing, aa != 0);
            QPen pen(QBrush(QColor(cr, cg, cb, ca)), pw, Qt::SolidLine, cap == 0 ? Qt::FlatCap : cap == 1 ? Qt::SquareCap : Qt::RoundCap, Qt::SvgMiterJoin);
            pen.setMiterLimit(4);
            if (cosm) pen.setCosmetic(true);
            if (!dash.empty()) { QList<qreal> d; for (double v : dash) d.append(v); pen.setDashPattern(d); pen.setDashOffset(doff); }
            p.setPen(pen);
            p.setBrush(Qt::NoBrush);
            if (haveClip) p.setClipRect(QRect(cx, cy, cw, ch));
            p.setTransform(QTransform(m[0], m[1], m[2], m[3], m[4], m[5]));
            p.setOpacity(opacity);
            if (!path.isEmpty()) p.drawPath(path);
            size_t ri = 0, li = 0, pi = 0, yi = 0;
            for (int o : order) {
                if (o == 1) { auto &v = rects[ri++]; p.drawRect(QRectF(v[0], v[1], v[2], v[3])); }
                else if (o == 2) { auto &v = lines[li++]; p.drawLine(QLineF(v[0], v[1], v[2], v[3])); }
                else if (o == 3) { auto &v = points[pi++]; p.drawPoint(QPointF(v[0], v[1])); }
                else if (o == 5) { auto &pp = polys[yi++]; QList<QLineF> ls; for (size_t j = 0; j + 3 < pp.second.size(); j += 4) ls.append(QLineF(pp.second[j], pp.second[j + 1], pp.second[j + 2], pp.second[j + 3])); p.drawLines(ls.constData(), ls.size()); }
                else { auto &pp = polys[yi++]; QList<QPointF> pts; for (size_t j = 0; j + 1 < pp.second.size(); j += 2) pts.append(QPointF(pp.second[j], pp.second[j + 1]));
                       if (pp.first) p.drawPolygon(pts.constData(), pts.size()); else p.drawPolyline(pts.constData(), pts.size()); }
            }
        }
        for (auto &b : block) { if (b != "end") printf("%s\n", b.c_str()); }
        std::vector<std::string> px;
        for (int y = 0; y < H; ++y) {
            const uint32_t *row = reinterpret_cast<const uint32_t *>(img.constScanLine(y));
            for (int x = 0; x < W; ++x) if (row[x] != bg) { char buf[64]; snprintf(buf, sizeof buf, "%d %d %08x", x, y, row[x]); px.push_back(buf); }
        }
        printf("px %zu\n", px.size());
        for (auto &s : px) printf("%s\n", s.c_str());
        printf("end\n");
        block.clear();
    }
    return 0;
}
