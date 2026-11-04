// Differential harness for the Rust port of QRasterizer::rasterizeLine (work/2026-11-04-panel-rust card 2R-rasterizer).
// Reads one case file (argv[1]) and prints a fixture: the case lines, the premultiplied colours, then the pixels
// that the REAL Qt raster engine produced through the public QPainter path (drawRect(QRectF) with NoPen = the
// rasterizeLine path of drawRects; drawLine(QLineF) with a thick solid pen = the LinesHint branch of stroke()).
//
// case file lines:
//   kind rect|line
//   aa 0|1
//   size W H
//   clip x y w h | clip none
//   bg 0xAARRGGBB          (straight alpha, premultiplied by Qt's qPremultiply)
//   color 0xAARRGGBB
//   xf m11 m22 dx dy       (QTransform(m11,0,0,m22,dx,dy); the engine's tx_noshear needs |m11| == |m22|)
//   rect x y w h
//   line x1 y1 x2 y2 penwidth flat|square
#include <QtGui/QImage>
#include <QtGui/QPainter>
#include <QtGui/QPen>
#include <QtGui/QTransform>
#include <QtGui/qrgb.h>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

int main(int argc, char **argv)
{
    if (argc < 2) return 2;
    std::ifstream in(argv[1]);
    std::string line, kind;
    int aa = 0, W = 0, H = 0, cx = 0, cy = 0, cw = 0, ch = 0;
    bool hasClip = false;
    unsigned bg = 0, color = 0xff000000;
    double m11 = 1, m22 = 1, dx = 0, dy = 0;
    double rx = 0, ry = 0, rw = 0, rh = 0;
    double l[4] = {0, 0, 0, 0}, penw = 0;
    bool square = false;
    std::vector<std::string> echo;
    while (std::getline(in, line)) {
        if (line.empty()) continue;
        echo.push_back(line);
        std::istringstream s(line);
        std::string k;
        s >> k;
        if (k == "kind") s >> kind;
        else if (k == "aa") s >> aa;
        else if (k == "size") s >> W >> H;
        else if (k == "clip") {
            std::string t;
            s >> t;
            if (t != "none") { cx = std::stoi(t); s >> cy >> cw >> ch; hasClip = true; }
        } else if (k == "bg") { std::string t; s >> t; bg = (unsigned)std::stoul(t, nullptr, 16); }
        else if (k == "color") { std::string t; s >> t; color = (unsigned)std::stoul(t, nullptr, 16); }
        else if (k == "xf") s >> m11 >> m22 >> dx >> dy;
        else if (k == "rect") s >> rx >> ry >> rw >> rh;
        else if (k == "line") { std::string cap; s >> l[0] >> l[1] >> l[2] >> l[3] >> penw >> cap; square = cap == "square"; }
    }

    QImage img(W, H, QImage::Format_ARGB32_Premultiplied);
    img.fill(QColor::fromRgba(bg));
    QRgb pbg = qPremultiply(bg), pcol = qPremultiply(color);
    {
        QPainter p(&img);
        p.setRenderHint(QPainter::Antialiasing, aa != 0);
        if (hasClip) p.setClipRect(QRect(cx, cy, cw, ch));
        p.setTransform(QTransform(m11, 0, 0, m22, dx, dy));
        if (kind == "rect") {
            p.setPen(Qt::NoPen);
            p.setBrush(QColor::fromRgba(color));
            p.drawRect(QRectF(rx, ry, rw, rh));
        } else {
            QPen pen(QColor::fromRgba(color), penw, Qt::SolidLine, square ? Qt::SquareCap : Qt::FlatCap, Qt::MiterJoin);
            p.setPen(pen);
            p.drawLine(QLineF(l[0], l[1], l[2], l[3]));
        }
    }
    for (auto &e : echo) printf("%s\n", e.c_str());
    printf("premult bg 0x%08x color 0x%08x\n", (unsigned)pbg, (unsigned)pcol);
    printf("expect\n");
    for (int y = 0; y < H; ++y) {
        const QRgb *row = reinterpret_cast<const QRgb *>(img.constScanLine(y));
        for (int x = 0; x < W; ++x) printf("%08x%c", (unsigned)row[x], x + 1 == W ? '\n' : ' ');
    }
    return 0;
}
