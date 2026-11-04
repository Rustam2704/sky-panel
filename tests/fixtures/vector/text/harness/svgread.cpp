#include <QtGui>
#include <QtSvg>
#include <cstdio>
// usage: svgread in.svg w h out.png   (QImageReader with scaledSize, the Qt Quick Image path)
int main(int argc, char** argv) {
    QGuiApplication app(argc, argv);
    QImageReader r(argv[1]);
    r.setScaledSize(QSize(atoi(argv[2]), atoi(argv[3])));
    QImage im;
    if (!r.read(&im)) { fprintf(stderr, "read failed %s\n", qPrintable(r.errorString())); return 1; }
    im.save(argv[4]);
    if (argc > 5) { QImage pm = im.convertToFormat(QImage::Format_ARGB32_Premultiplied); FILE* f = fopen(argv[5], "wb"); fwrite(pm.constBits(), 1, pm.sizeInBytes(), f); fclose(f); }
    return 0;
}
