#include <QtGui>
#include <cstdio>
// usage: textdump "text" family weight pixelsize
int main(int argc, char** argv) {
    QGuiApplication app(argc, argv);
    QString text = QString::fromUtf8(argv[1]);
    QFont font(QString::fromUtf8(argv[2]));
    font.setWeight(QFont::Weight(atoi(argv[3])));
    font.setPixelSize(atoi(argv[4]));
    font.setHintingPreference(QFont::PreferNoHinting);
    QTextLayout tl(text);
    QTextLayout::FormatRange r; r.start=0; r.length=text.size(); r.format.setFont(font); r.format.setForeground(QColor("black"));
    tl.setFormats({r});
    QTextOption op = tl.textOption(); op.setWrapMode(QTextOption::WrapAtWordBoundaryOrAnywhere); tl.setTextOption(op);
    tl.beginLayout();
    QTextLine line = tl.createLine();
    tl.endLayout();
    printf("ascent %.10f descent %.10f height %.10f natW %.10f\n", line.ascent(), line.descent(), line.height(), line.naturalTextWidth());
    QRectF nr = line.naturalTextRect();
    printf("natrect %.10f %.10f %.10f %.10f\n", nr.x(), nr.y(), nr.width(), nr.height());
    for (auto &gr : line.glyphRuns()) {
        QRawFont rf = gr.rawFont();
        printf("rawfont %s px %.4f ascent %.6f descent %.6f\n", qPrintable(rf.familyName()), rf.pixelSize(), rf.ascent(), rf.descent());
        auto idx = gr.glyphIndexes(); auto pos = gr.positions();
        for (int i=0;i<idx.size();++i) printf("glyph %u pos %.10f %.10f\n", idx[i], pos[i].x(), pos[i].y());
    }
    return 0;
}
