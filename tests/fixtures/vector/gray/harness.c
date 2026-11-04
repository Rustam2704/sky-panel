/* Differential harness: runs Qt's own qgrayraster.c exactly like QRasterPaintEnginePrivate::rasterize
   (pool 8192 on the first try, doubling up to 1 MiB, skip_spans on retry). Input on stdin:
     flags F / clip x0 y0 x1 y1 / points N / N lines "x y tag" / contours C / C ints
   Output: one line "B <count>" per callback, then "<y> <x> <len> <cov>" per span.  `harness --sizes` prints sizeof. */
#include "qgrayraster.c"
#include <stdint.h>

static void cb(int count, const QT_FT_Span *spans, void *user)
{
    (void)user;
    printf("B %d\n", count);
    for (int i = 0; i < count; i++)
        printf("%d %d %d %d\n", spans[i].y, spans[i].x, spans[i].len, spans[i].coverage);
}

int main(int argc, char **argv)
{
    if (argc > 1 && !strcmp(argv[1], "--sizes")) {
        printf("TWorker %zu TCell %zu PCell %zu\n", sizeof(TWorker), sizeof(TCell), sizeof(PCell));
        return 0;
    }
    QT_FT_Outline o; int flags; QT_FT_BBox clip; int n;
    if (scanf(" flags %d", &flags) != 1) return 2;
    if (scanf(" clip %d %d %d %d", &clip.xMin, &clip.yMin, &clip.xMax, &clip.yMax) != 4) return 2;
    if (scanf(" points %d", &n) != 1) return 2;
    o.n_points = n;
    o.points = malloc(sizeof(QT_FT_Vector) * (n + 1)); o.tags = malloc(n + 1);
    for (int i = 0; i < n; i++) { int t; if (scanf("%d %d %d", &o.points[i].x, &o.points[i].y, &t) != 3) return 2; o.tags[i] = (char)t; }
    if (scanf(" contours %d", &o.n_contours) != 1) return 2;
    o.contours = malloc(sizeof(int) * (o.n_contours + 1));
    for (int i = 0; i < o.n_contours; i++) if (scanf("%d", &o.contours[i]) != 1) return 2;
    o.flags = flags;

    QT_FT_Raster raster; gray_raster_new(&raster);
    unsigned long pool_size = MINIMUM_POOL_SIZE;
    unsigned char *pool_heap = NULL;
    unsigned char *base = malloc(pool_size + 0xf); pool_heap = base;
    base = (unsigned char *)(((uintptr_t)base + 0xf) & ~(uintptr_t)0xf);
    gray_raster_reset(raster, base, pool_size);
    QT_FT_Raster_Params rp; memset(&rp, 0, sizeof rp);
    rp.source = &o; rp.flags = QT_FT_RASTER_FLAG_CLIP; rp.user = NULL; rp.clip_box = clip;
    int rendered = 0, done = 0, error = 0;
    while (!done) {
        rp.flags |= (QT_FT_RASTER_FLAG_AA | QT_FT_RASTER_FLAG_DIRECT);
        rp.gray_spans = cb; rp.skip_spans = rendered;
        error = gray_raster_render(raster, &rp);
        if (error == -6) {
            pool_size *= 2;
            if (pool_size > 1024 * 1024) { printf("E oom\n"); break; }
            rendered += q_gray_rendered_spans(raster);
            free(pool_heap); pool_heap = malloc(pool_size + 0xf);
            base = (unsigned char *)(((uintptr_t)pool_heap + 0xf) & ~(uintptr_t)0xf);
            gray_raster_done(raster); gray_raster_new(&raster); gray_raster_reset(raster, base, pool_size);
        } else {
            if (error) printf("E %d\n", error);
            done = 1;
        }
    }
    return 0;
}
