/* input-probe: reference Wayland client for the bench. Opens one 400x300 xdg_toplevel (shm buffer) at the compositor's choice of
 * position, binds wl_seat, follows capability changes and prints every pointer/touch/key event as `PROBE <event> ...` on stdout.
 * It proves an injection path (fake_input -> KWin seat -> client) independent of sky-panel.
 *   input-probe SECONDS            run for SECONDS, then exit */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/mman.h>
#include <time.h>
#include <wayland-client.h>
#include "xdg-shell-client.h"

static struct wl_compositor *comp; static struct wl_shm *shm; static struct xdg_wm_base *wm; static struct wl_seat *seat;
static struct wl_surface *surf; static struct wl_pointer *ptr; static struct wl_touch *touch; static struct wl_keyboard *kbd; static int configured;
static struct wl_buffer *buf;

static void ping(void *d, struct xdg_wm_base *b, uint32_t s) { xdg_wm_base_pong(b, s); }
static const struct xdg_wm_base_listener wml = { ping };
static void xs_conf(void *d, struct xdg_surface *x, uint32_t serial) {
    xdg_surface_ack_configure(x, serial);
    if (!configured) { configured = 1; wl_surface_attach(surf, buf, 0, 0); wl_surface_commit(surf); }
}
static const struct xdg_surface_listener xsl = { xs_conf };
static void tl_conf(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *s) {}
static void tl_close(void *d, struct xdg_toplevel *t) { exit(0); }
static const struct xdg_toplevel_listener tll = { tl_conf, tl_close };

static void p_enter(void *d, struct wl_pointer *p, uint32_t s, struct wl_surface *su, wl_fixed_t x, wl_fixed_t y) { printf("PROBE pointer_enter %.0f %.0f\n", wl_fixed_to_double(x), wl_fixed_to_double(y)); fflush(stdout); }
static void p_leave(void *d, struct wl_pointer *p, uint32_t s, struct wl_surface *su) { printf("PROBE pointer_leave\n"); fflush(stdout); }
static void p_motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t x, wl_fixed_t y) {}
static void p_button(void *d, struct wl_pointer *p, uint32_t s, uint32_t t, uint32_t b, uint32_t st) { printf("PROBE pointer_button %u %u\n", b, st); fflush(stdout); }
static void p_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a, wl_fixed_t v) { printf("PROBE pointer_axis %u %.1f\n", a, wl_fixed_to_double(v)); fflush(stdout); }
static void p_frame(void *d, struct wl_pointer *p) {}
static void p_as(void *d, struct wl_pointer *p, uint32_t a) {}
static void p_ast(void *d, struct wl_pointer *p, uint32_t a, uint32_t b) {}
static void p_ad(void *d, struct wl_pointer *p, uint32_t a, int32_t b) {}
static void p_av(void *d, struct wl_pointer *p, uint32_t a, int32_t b) {}
static const struct wl_pointer_listener pl = { p_enter, p_leave, p_motion, p_button, p_axis, p_frame, p_as, p_ast, p_ad, p_av };
static void t_down(void *d, struct wl_touch *t, uint32_t s, uint32_t tm, struct wl_surface *su, int32_t id, wl_fixed_t x, wl_fixed_t y) { printf("PROBE touch_down %d %.0f %.0f\n", id, wl_fixed_to_double(x), wl_fixed_to_double(y)); fflush(stdout); }
static void t_up(void *d, struct wl_touch *t, uint32_t s, uint32_t tm, int32_t id) { printf("PROBE touch_up %d\n", id); fflush(stdout); }
static void t_motion(void *d, struct wl_touch *t, uint32_t tm, int32_t id, wl_fixed_t x, wl_fixed_t y) { printf("PROBE touch_motion %d %.0f %.0f\n", id, wl_fixed_to_double(x), wl_fixed_to_double(y)); fflush(stdout); }
static void t_frame(void *d, struct wl_touch *t) {}
static void t_cancel(void *d, struct wl_touch *t) { printf("PROBE touch_cancel\n"); fflush(stdout); }
static void t_shape(void *d, struct wl_touch *t, int32_t i, wl_fixed_t a, wl_fixed_t b) {}
static void t_orient(void *d, struct wl_touch *t, int32_t i, wl_fixed_t o) {}
static const struct wl_touch_listener tl = { t_down, t_up, t_motion, t_frame, t_cancel, t_shape, t_orient };
static void k_map(void *d, struct wl_keyboard *k, uint32_t f, int32_t fd, uint32_t s) { close(fd); }
static void k_enter(void *d, struct wl_keyboard *k, uint32_t s, struct wl_surface *su, struct wl_array *a) { printf("PROBE key_enter\n"); fflush(stdout); }
static void k_leave(void *d, struct wl_keyboard *k, uint32_t s, struct wl_surface *su) { printf("PROBE key_leave\n"); fflush(stdout); }
static void k_key(void *d, struct wl_keyboard *k, uint32_t s, uint32_t t, uint32_t c, uint32_t st) { printf("PROBE key %u %u\n", c, st); fflush(stdout); }
static void k_mods(void *d, struct wl_keyboard *k, uint32_t s, uint32_t a, uint32_t b, uint32_t c, uint32_t g) {}
static void k_rep(void *d, struct wl_keyboard *k, int32_t r, int32_t dl) {}
static const struct wl_keyboard_listener kl = { k_map, k_enter, k_leave, k_key, k_mods, k_rep };
static void s_caps(void *d, struct wl_seat *s, uint32_t c) {
    printf("PROBE seat_capabilities %u\n", c); fflush(stdout);
    if ((c & WL_SEAT_CAPABILITY_POINTER) && !ptr) { ptr = wl_seat_get_pointer(s); wl_pointer_add_listener(ptr, &pl, NULL); }
    if (!(c & WL_SEAT_CAPABILITY_POINTER) && ptr) { wl_pointer_release(ptr); ptr = NULL; }
    if ((c & WL_SEAT_CAPABILITY_KEYBOARD) && !kbd) { kbd = wl_seat_get_keyboard(s); wl_keyboard_add_listener(kbd, &kl, NULL); }
    if (!(c & WL_SEAT_CAPABILITY_KEYBOARD) && kbd) { wl_keyboard_release(kbd); kbd = NULL; }
    if ((c & WL_SEAT_CAPABILITY_TOUCH) && !touch) { touch = wl_seat_get_touch(s); wl_touch_add_listener(touch, &tl, NULL); }
    if (!(c & WL_SEAT_CAPABILITY_TOUCH) && touch) { wl_touch_release(touch); touch = NULL; }
}
static void s_name(void *d, struct wl_seat *s, const char *n) {}
static const struct wl_seat_listener sl = { s_caps, s_name };
static void reg(void *d, struct wl_registry *r, uint32_t n, const char *i, uint32_t v) {
    if (!strcmp(i, "wl_compositor")) comp = wl_registry_bind(r, n, &wl_compositor_interface, 4);
    else if (!strcmp(i, "wl_shm")) shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
    else if (!strcmp(i, "xdg_wm_base")) { wm = wl_registry_bind(r, n, &xdg_wm_base_interface, 1); xdg_wm_base_add_listener(wm, &wml, NULL); }
    else if (!strcmp(i, "wl_seat")) { seat = wl_registry_bind(r, n, &wl_seat_interface, 5); wl_seat_add_listener(seat, &sl, NULL); }
}
static void reg_rm(void *d, struct wl_registry *r, uint32_t n) {}
static const struct wl_registry_listener rl = { reg, reg_rm };

int main(int argc, char **argv) {
    int secs = argc > 1 ? atoi(argv[1]) : 20;
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) { fprintf(stderr, "no display\n"); return 1; }
    wl_registry_add_listener(wl_display_get_registry(dpy), &rl, NULL);
    wl_display_roundtrip(dpy);
    if (!comp || !shm || !wm || !seat) { fprintf(stderr, "missing globals\n"); return 1; }
    int w = 400, h = 300, fd = memfd_create("probe", 0);
    ftruncate(fd, w * h * 4);
    uint32_t *px = mmap(NULL, w * h * 4, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    for (int i = 0; i < w * h; ++i) px[i] = 0xff146190;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, w * h * 4);
    buf = wl_shm_pool_create_buffer(pool, 0, w, h, w * 4, WL_SHM_FORMAT_ARGB8888);
    surf = wl_compositor_create_surface(comp);
    struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(wm, surf);
    xdg_surface_add_listener(xs, &xsl, NULL);
    struct xdg_toplevel *tp = xdg_surface_get_toplevel(xs);
    xdg_toplevel_add_listener(tp, &tll, NULL);
    xdg_toplevel_set_title(tp, "rust-bench-input-probe");
    xdg_toplevel_set_app_id(tp, "rust-bench-input-probe");
    wl_surface_commit(surf);
    time_t end = time(NULL) + secs;
    while (time(NULL) < end) {
        wl_display_flush(dpy);
        if (wl_display_prepare_read(dpy) != 0) { wl_display_dispatch_pending(dpy); continue; }
        struct { int fd; short events, revents; } pfd = { wl_display_get_fd(dpy), 1, 0 };
        extern int poll(void *, unsigned long, int);
        poll(&pfd, 1, 200);
        if (pfd.revents & 1) wl_display_read_events(dpy); else wl_display_cancel_read(dpy);
        wl_display_dispatch_pending(dpy);
    }
    printf("PROBE done\n");
    return 0;
}
