/* fake-drag: a left-button drag for the PRIVATE bench KWin (org_kde_kwin_fake_input, like lib/fake-input.c):
 *   fake-drag X0 Y0 X1 Y1 HOLD_MS X2 Y2
 * moves to X0,Y0, presses the left button, moves in 12 steps to X1,Y1, stays there HOLD_MS ms (one small motion every 50 ms, as a
 * hand never stands still), moves in 6 steps to X2,Y2 and releases there. Logical global px.
 * Build (dock-dnd scenario): gcc -I<dir of fake-input-client.h> fake-drag.c fake-input-protocol.c $(pkg-config --libs wayland-client) */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client.h>
#include "fake-input-client.h"

static struct org_kde_kwin_fake_input *fake;
static struct wl_display *display;
static void global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t version) {
    if (!strcmp(iface, "org_kde_kwin_fake_input")) fake = wl_registry_bind(r, name, &org_kde_kwin_fake_input_interface, version < 4 ? version : 4);
}
static void remove_(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener listener = { global, remove_ };
static void flush(unsigned ms) { wl_display_roundtrip(display); usleep(ms * 1000); }
static void to(double x, double y) { org_kde_kwin_fake_input_pointer_motion_absolute(fake, wl_fixed_from_double(x), wl_fixed_from_double(y)); }
static void glide(double x0, double y0, double x1, double y1, int steps, unsigned ms) {
    for (int i = 1; i <= steps; ++i) { to(x0 + (x1 - x0) * i / steps, y0 + (y1 - y0) * i / steps); flush(ms); }
}

int main(int argc, char **argv) {
    if (argc < 8) { fprintf(stderr, "usage: fake-drag X0 Y0 X1 Y1 HOLD_MS X2 Y2 [HOLD2_MS X3 Y3]\n"); return 2; }
    /* the optional second stop: hold at X2,Y2 for HOLD2_MS, then go to X3,Y3 and release there */
    int two = argc >= 11;
    unsigned hold2 = two ? (unsigned)atoi(argv[8]) : 0;
    double x3 = two ? atof(argv[9]) : 0, y3 = two ? atof(argv[10]) : 0;
    double x0 = atof(argv[1]), y0 = atof(argv[2]), x1 = atof(argv[3]), y1 = atof(argv[4]), x2 = atof(argv[6]), y2 = atof(argv[7]);
    unsigned hold = (unsigned)atoi(argv[5]);
    display = wl_display_connect(NULL);
    if (!display) { fprintf(stderr, "no wayland display\n"); return 1; }
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!fake) { fprintf(stderr, "no org_kde_kwin_fake_input\n"); return 1; }
    org_kde_kwin_fake_input_authenticate(fake, "sky-panel-rust-bench", "panel drag test");
    flush(250);
    to(x0, y0); flush(200);
    org_kde_kwin_fake_input_button(fake, 0x110, 1); flush(150);
    glide(x0, y0, x1, y1, 12, 40);
    for (unsigned t = 0; t < hold; t += 50) { to(x1 + (t / 50 % 2), y1); flush(50); }
    glide(x1, y1, x2, y2, 6, 40);
    if (two) {
        for (unsigned t = 0; t < hold2; t += 50) { to(x2 + (t / 50 % 2), y2); flush(50); }
        glide(x2, y2, x3, y3, 6, 40);
    }
    flush(100);
    org_kde_kwin_fake_input_button(fake, 0x110, 0); flush(200);
    wl_display_disconnect(display);
    return 0;
}
