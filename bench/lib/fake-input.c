/* fake-input: bench-only input injector for the PRIVATE KWin (org_kde_kwin_fake_input; the bench KWin runs with
 * KWIN_WAYLAND_NO_PERMISSION_CHECKS=1; no host input device, no uinput). Superset of tools/spectre/fake-input/fake-click:
 *   fake-input move X Y                  absolute pointer motion (logical global px)
 *   fake-input left|right|middle X Y     motion + click
 *   fake-input lefthold X Y MS           motion + left press, release after MS ms at the same place
 *   fake-input scroll X Y STEPS          motion + vertical wheel (STEPS * 15.0, negative = up)
 *   fake-input hscroll X Y STEPS         motion + horizontal wheel (axis 1; STEPS * 15.0)
 *   fake-input tap X Y [HOLD_MS]         touch down + up (touch_* requests need fake_input v2+)
 *   fake-input swipe X0 Y0 X1 Y1 [MS]    one touch point, 10 motion steps
 *   fake-input tap2 X0 Y0 X1 Y1 [MS]     two touch points: 0 down at X0 Y0 and held, 1 down at X1 Y1 and up after MS, then 0 up
 *   fake-input hold X Y MS               motion, then keep the fake device (and its seat capabilities) alive for MS ms
 *   fake-input key CODE [CODE...]        press and release each evdev key code in turn (keyboard_key needs fake_input v4)
 *   fake-input keyhold MS CODE [CODE...] press the codes in order, keep them down for MS ms, release in reverse order (a held chord)
 *   fake-input chord CODE CODE [CODE...] hold the first code down while each of the others is pressed and released in turn
 * Build: lib/build.sh <outdir>. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client.h>
#include "fake-input-client.h"

static struct org_kde_kwin_fake_input *fake;
static uint32_t fake_version;
static void global(void *d, struct wl_registry *r, uint32_t name, const char *iface, uint32_t version) {
    if (!strcmp(iface, "org_kde_kwin_fake_input")) {
        fake_version = version < 4 ? version : 4;
        fake = wl_registry_bind(r, name, &org_kde_kwin_fake_input_interface, fake_version);
    }
}
static void remove_(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener listener = { global, remove_ };
static struct wl_display *display;
static void flush(unsigned ms) { wl_display_roundtrip(display); usleep(ms * 1000); }
static int usage(void) {
    fprintf(stderr, "usage: fake-input key CODE... | keyhold MS CODE... | chord CODE CODE... | move X Y | left|right|middle X Y | scroll X Y STEPS | hscroll X Y STEPS | hold X Y MS | tap X Y [HOLD_MS] | swipe X0 Y0 X1 Y1 [MS] | tap2 X0 Y0 X1 Y1 [MS]\n");
    return 2;
}

int main(int argc, char **argv) {
    if (argc < 3) return usage();
    const char *cmd = argv[1];
    int keys = !strcmp(cmd, "key"), chord = !strcmp(cmd, "chord");
    if (!keys && argc < 4) return usage();
    double x = keys ? 0 : atof(argv[2]), y = keys ? 0 : atof(argv[3]);
    display = wl_display_connect(NULL);
    if (!display) { fprintf(stderr, "no wayland display\n"); return 1; }
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!fake) { fprintf(stderr, "no org_kde_kwin_fake_input\n"); return 1; }
    org_kde_kwin_fake_input_authenticate(fake, "sky-panel-rust-bench", "panel input test");
    /* KWin creates the fake device (pointer+keyboard+touch caps) at bind and removes it at disconnect; clients bind wl_pointer/
     * wl_touch only after the capabilities event, so give them time before the first event or touch_down is lost */
    flush(250);
    if (keys) {
        if (fake_version < 4) { fprintf(stderr, "fake_input v%u has no keyboard_key\n", fake_version); return 3; }
        for (int i = 2; i < argc; ++i) {
            unsigned code = (unsigned)atoi(argv[i]);
            org_kde_kwin_fake_input_keyboard_key(fake, code, 1); flush(40);
            org_kde_kwin_fake_input_keyboard_key(fake, code, 0); flush(40);
        }
        wl_display_disconnect(display);
        return 0;
    }
    if (chord) {
        if (fake_version < 4) { fprintf(stderr, "fake_input v%u has no keyboard_key\n", fake_version); return 3; }
        org_kde_kwin_fake_input_keyboard_key(fake, (unsigned)atoi(argv[2]), 1); flush(60);
        for (int i = 3; i < argc; ++i) {
            org_kde_kwin_fake_input_keyboard_key(fake, (unsigned)atoi(argv[i]), 1); flush(40);
            org_kde_kwin_fake_input_keyboard_key(fake, (unsigned)atoi(argv[i]), 0); flush(300);
        }
        org_kde_kwin_fake_input_keyboard_key(fake, (unsigned)atoi(argv[2]), 0); flush(40);
        wl_display_disconnect(display);
        return 0;
    }
    if (!strcmp(cmd, "keyhold")) {
        if (fake_version < 4) { fprintf(stderr, "fake_input v%u has no keyboard_key\n", fake_version); return 3; }
        for (int i = 3; i < argc; ++i) { org_kde_kwin_fake_input_keyboard_key(fake, (unsigned)atoi(argv[i]), 1); flush(30); }
        flush((unsigned)atoi(argv[2]));
        for (int i = argc - 1; i >= 3; --i) { org_kde_kwin_fake_input_keyboard_key(fake, (unsigned)atoi(argv[i]), 0); flush(30); }
        wl_display_disconnect(display);
        return 0;
    }
    if (!strcmp(cmd, "tap2")) {
        if (fake_version < 2) { fprintf(stderr, "fake_input v%u has no touch requests\n", fake_version); return 3; }
        if (argc < 6) return usage();
        unsigned ms = argc > 6 ? (unsigned)atoi(argv[6]) : 120;
        org_kde_kwin_fake_input_touch_down(fake, 0, wl_fixed_from_double(x), wl_fixed_from_double(y));
        org_kde_kwin_fake_input_touch_frame(fake);
        flush(300);
        org_kde_kwin_fake_input_touch_down(fake, 1, wl_fixed_from_double(atof(argv[4])), wl_fixed_from_double(atof(argv[5])));
        org_kde_kwin_fake_input_touch_frame(fake);
        flush(ms);
        org_kde_kwin_fake_input_touch_up(fake, 1);
        org_kde_kwin_fake_input_touch_frame(fake);
        flush(300);
        org_kde_kwin_fake_input_touch_up(fake, 0);
        org_kde_kwin_fake_input_touch_frame(fake);
        flush(0);
        wl_display_disconnect(display);
        return 0;
    }
    if (!strcmp(cmd, "tap") || !strcmp(cmd, "swipe")) {
        if (fake_version < 2) { fprintf(stderr, "fake_input v%u has no touch requests\n", fake_version); return 3; }
        double x1 = x, y1 = y; unsigned ms = 80;
        if (!strcmp(cmd, "swipe")) {
            if (argc < 6) return usage();
            x1 = atof(argv[4]); y1 = atof(argv[5]); ms = argc > 6 ? (unsigned)atoi(argv[6]) : 300;
        } else if (argc > 4) ms = (unsigned)atoi(argv[4]);
        org_kde_kwin_fake_input_touch_down(fake, 0, wl_fixed_from_double(x), wl_fixed_from_double(y));
        org_kde_kwin_fake_input_touch_frame(fake);
        flush(strcmp(cmd, "swipe") ? ms : 30);
        if (!strcmp(cmd, "swipe")) {
            for (int i = 1; i <= 10; ++i) {
                org_kde_kwin_fake_input_touch_motion(fake, 0, wl_fixed_from_double(x + (x1 - x) * i / 10), wl_fixed_from_double(y + (y1 - y) * i / 10));
                org_kde_kwin_fake_input_touch_frame(fake);
                flush(ms / 10);
            }
        }
        org_kde_kwin_fake_input_touch_up(fake, 0);
        org_kde_kwin_fake_input_touch_frame(fake);
        flush(0);
    } else {
        org_kde_kwin_fake_input_pointer_motion_absolute(fake, wl_fixed_from_double(x), wl_fixed_from_double(y));
        flush(150);
        if (!strcmp(cmd, "hold")) {
            if (argc < 5) return usage();
            flush((unsigned)atoi(argv[4]));
        } else if (!strcmp(cmd, "lefthold")) {
            if (argc < 5) return usage();
            org_kde_kwin_fake_input_button(fake, 0x110, 1);
            flush((unsigned)atoi(argv[4]));
            org_kde_kwin_fake_input_button(fake, 0x110, 0);
            flush(0);
        } else if (!strcmp(cmd, "scroll")) {
            if (argc < 5) return usage();
            org_kde_kwin_fake_input_axis(fake, 0, wl_fixed_from_double(15.0 * atof(argv[4])));
            flush(0);
        } else if (!strcmp(cmd, "hscroll")) {
            if (argc < 5) return usage();
            org_kde_kwin_fake_input_axis(fake, 1, wl_fixed_from_double(15.0 * atof(argv[4])));
            flush(0);
        } else if (strcmp(cmd, "move")) {
            unsigned button = !strcmp(cmd, "right") ? 0x111 : !strcmp(cmd, "middle") ? 0x112 : !strcmp(cmd, "left") ? 0x110 : 0;
            if (!button) return usage();
            org_kde_kwin_fake_input_button(fake, button, 1);
            flush(80);
            org_kde_kwin_fake_input_button(fake, button, 0);
            flush(0);
        }
    }
    wl_display_disconnect(display);
    return 0;
}
