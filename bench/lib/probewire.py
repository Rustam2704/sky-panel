#!/usr/bin/env python3
"""probewire.py LOG MARKS [--from-start] [--layer-only]: for every mark interval, every wayland object that saw traffic, grouped by wl_surface.
A probe tool for plan step 0.9: unlike `wlcheck.py episodes` it prints ALL requests/events of every object attached to a surface
(role objects, shadow/slide/blur/contrast/cursor, viewport, plasma surface ...) except the per-frame noise, which is counted.
It also prints surfaces born BEFORE the interval that got role/hide traffic (attach(nil), destroy, set_keyboard_interactivity,
popup_done, unmap) and pointer-level cursor-shape requests. LINE numbers refer to LOG.
Noise (counted, not listed): commit, frame, damage*, set_buffer_scale, set_input_region, set_opaque_region, set_buffer_transform, viewport.set_*,
wl_callback.done, wl_buffer.release, ping/pong, enter/leave, motion, axis*, frame, tablet/touch repeats."""
import collections
import sys

import wlparse
from wlcheck import parse

NOISE = {'commit', 'frame', 'damage', 'damage_buffer', 'set_buffer_scale', 'set_input_region', 'set_opaque_region', 'set_buffer_transform',
         'done', 'release', 'ping', 'pong', 'enter', 'leave', 'motion', 'axis', 'axis_source', 'axis_discrete', 'axis_value120', 'axis_stop',
         'preferred_buffer_scale', 'preferred_buffer_transform', 'modifiers', 'key', 'keymap', 'repeat_info', 'delete_id', 'sync'}
HIDE = {'attach', 'destroy', 'popup_done', 'unmap', 'closed', 'set_keyboard_interactivity', 'ack_configure', 'configure', 'set_visible'}


def main(argv):
    log, marks = argv[1], argv[2]
    objs, events = parse(log)
    ms = []
    for line in open(marks).read().splitlines():
        t, label = line.rstrip().split(' ', 1)
        ms.append((wlparse.to_log_clock(float(t)), label))
    if '--from-start' in argv:
        ms.insert(0, (0.0, 'start-of-log'))
    layer_only = '--layer-only' in argv
    ms.append((1e12, 'end-of-log'))
    surf_of = {}
    for o in objs:
        if o.iface == 'wl_surface':
            surf_of[o.key()] = o
    by = collections.defaultdict(list)       # surface key -> events
    nosurf = []
    for ei, (t, d, o, meth, args, q, disc) in enumerate(events):
        s = o if o.iface == 'wl_surface' else o.surface
        if s is None:
            nosurf.append((ei, t, d, o, meth, args))
        else:
            by[s.key()].append((ei, t, d, o, meth, args))
    for i, (t0, label) in enumerate(ms[:-1]):
        t1 = ms[i + 1][0]
        print(f'\n### [{t0:.3f}..{t1:.3f}] {label}')
        for key, evs in by.items():
            inside = [e for e in evs if t0 <= e[1] < t1]
            if not inside:
                continue
            s = surf_of[key]
            if layer_only and not any(o.iface == 'zwlr_layer_surface_v1' and o.surface is s for o in objs):
                continue
            born_in = t0 <= s.born < t1
            interesting = [e for e in inside if e[4] not in NOISE and not (e[4] == 'attach' and 'nil' not in e[5])]
            if not born_in:
                interesting = [e for e in interesting if e[4] in HIDE or e[3].iface in ('org_kde_plasma_surface', 'org_kde_kwin_slide', 'org_kde_kwin_shadow',
                               'org_kde_kwin_blur', 'ext_background_effect_surface_v1', 'zwlr_layer_surface_v1', 'xdg_popup', 'xdg_positioner', 'xdg_toplevel')]
                # periodic churn of old surfaces without hide/role traffic is not interesting
                if not interesting and not any(e[4] == 'attach' and 'nil' not in e[5] and 'zwlr_layer_surface_v1' not in {o.iface for o in objs if o.surface is s} for e in inside):
                    continue
            roles = sorted({o.iface for o in objs if o.surface is s and o.iface.startswith(('xdg_', 'zwlr_layer', 'org_kde_plasma_surface'))})
            # a reused popup/tooltip surface shown again sends no new role/position requests: show the buffers it got
            shown = [e for e in inside if e[4] == 'attach' and 'nil' not in e[5]]
            if not born_in and shown and 'zwlr_layer_surface_v1' not in roles:
                interesting = interesting + [(shown[0][0], shown[0][1], shown[0][2], shown[0][3], 'attach(buffer) first of %d' % len(shown), shown[0][5])]
            counts = collections.Counter(e[4] for e in inside if e[4] in ('commit', 'frame'))
            print(f'- {key} born {s.born:.3f}{" (this interval)" if born_in else " (earlier)"} roles={roles} commits={counts.get("commit", 0)}')
            for ei, t, d, o, meth, args in interesting:
                print(f'    L{wlparse.LINENOS[ei]} {t - t0:+.3f}s {d} {o.iface}#{o.id}.{meth}({args[:150]})')
        ns = [e for e in nosurf if t0 <= e[1] < t1 and e[4] not in NOISE and e[3].iface in ('wp_cursor_shape_device_v1', 'org_kde_plasma_shell', 'xdg_wm_base', 'zwlr_layer_shell_v1', 'xdg_positioner')]
        for ei, t, d, o, meth, args in ns:
            print(f'  (no surface) L{wlparse.LINENOS[ei]} {t - t0:+.3f}s {d} {o.iface}#{o.id}.{meth}({args[:150]})')


if __name__ == '__main__':
    main(sys.argv)
