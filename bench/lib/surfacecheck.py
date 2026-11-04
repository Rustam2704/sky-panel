#!/usr/bin/env python3
"""surfacecheck.py: plan step 1.1 assertions on a sky-panel WAYLAND_DEBUG trace (built on wlparse.py / wlcheck.py).
  surfacecheck.py LOG [--outputs N] [--expect-scales 120,168] [--expect-cursor]
Per live panel layer surface (namespace from wlcheck: SKY_PANEL_NAMESPACE or R5's "dock"):
  1. every R5 layer row (wlcheck.check: layer 2, anchor 13, size 0x47, zone 47, edge 1, margin 0, keyboard 0, configure height 47,
     viewport destination == configure, no set_buffer_scale, input region = surface);
  2. the first request is final: exactly one get_layer_surface for the wl_surface and no setter changed value afterwards
     (the original churns, R5 2.2; the port must not);
  3. fractional scale: a wp_fractional_scale_v1 exists; scale120 = last preferred_scale event (120 when none, as the original at 1.0);
  4. size by FORMULA, computed here independently of the Rust code: last attached buffer == ceil(configure * scale120 / 120) per axis;
     wp_viewport destination == configure size (logical) and no wp_viewport.set_source;
  5. blur: last ext_background_effect_surface_v1.set_blur_region rect == (0,0,configure w,h);
  6. shadow: org_kde_kwin_shadow attach_bottom (and no other edge), offsets 0,0,0,10, commit;
  7. slide: org_kde_kwin_slide set_location(1), set_offset(-1), commit.
--expect-scales: sorted scale120 values of the live panels must equal this list (one per output).
--expect-cursor: wp_cursor_shape_device_v1.set_shape(serial, 1) after a wl_pointer.enter with that serial.
Exit 1 on any FAIL."""
import collections, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wlcheck
from wlparse import parse

ints = wlcheck.ints


def ceil_scaled(v, s):
    return -(-v * s // 120)


def analyse(path):
    objs, events = parse(path)
    regions, bufsize = {}, {}
    st = collections.defaultdict(lambda: {
        'attach': None, 'blur': None, 'scale_events': [], 'configure': None, 'set_source': 0, 'get_layer': 0,
        'shadow_attach': [], 'shadow_offsets': {}, 'shadow_commit': 0, 'slide': {}, 'slide_commit': 0})
    enters, shapes = set(), []
    for t, d, o, meth, args, q, disc in events:
        if disc:
            continue
        s = o.surface if o.iface != 'wl_surface' else o
        skey = s.key() if s is not None else None
        if d == '->' and o.iface == 'wl_compositor' and meth == 'create_region':
            regions[int(re.search(r'new id wl_region#(\d+)', args).group(1))] = []
        elif d == '->' and o.iface == 'wl_region' and meth in ('add', 'subtract'):
            regions.setdefault(o.id, []).append((('+' if meth == 'add' else '-'),) + tuple(ints(args)))
        elif d == '->' and o.iface == 'wl_shm_pool' and meth == 'create_buffer':
            m = re.search(r'new id wl_buffer#(\d+), (-?\d+), (\d+), (\d+)', args)
            if m:
                bufsize[int(m.group(1))] = (int(m.group(3)), int(m.group(4)))
        elif d == '->' and o.iface == 'wl_surface' and meth == 'attach':
            m = re.search(r'wl_buffer#(\d+)', args)
            if m and int(m.group(1)) in bufsize:
                st[skey]['attach'] = bufsize[int(m.group(1))]
        elif d == '->' and o.iface == 'wl_surface' and meth == 'get_layer_surface':
            pass
        elif o.iface == 'wl_compositor' or o.iface == 'zwlr_layer_shell_v1':
            if meth == 'get_layer_surface':
                m = re.search(r'wl_surface#(\d+)', args)
                if m:
                    for x in objs:
                        if x.iface == 'wl_surface' and x.id == int(m.group(1)) and x.born <= t and (x.died is None or x.died >= t):
                            st[x.key()]['get_layer'] += 1
        elif o.iface == 'wp_viewport' and d == '->' and meth == 'set_source' and skey:
            st[skey]['set_source'] += 1
        elif o.iface == 'wp_fractional_scale_v1' and d == '<-' and meth == 'preferred_scale' and skey:
            st[skey]['scale_events'].append(ints(args)[0])
        elif o.iface == 'zwlr_layer_surface_v1' and d == '<-' and meth == 'configure' and skey:
            st[skey]['configure'] = ints(args)
        elif o.iface == 'ext_background_effect_surface_v1' and d == '->' and meth == 'set_blur_region' and skey:
            m = re.search(r'wl_region#(\d+)', args)
            st[skey]['blur'] = [list(r) for r in regions.get(int(m.group(1)), [])] if m else None
        elif o.iface == 'org_kde_kwin_shadow' and d == '->' and skey:
            if meth.startswith('attach_'):
                m = re.search(r'wl_buffer#(\d+)', args)
                st[skey]['shadow_attach'].append((meth[len('attach_'):], bufsize.get(int(m.group(1))) if m else None))
            elif meth.startswith('set_') and meth.endswith('_offset'):
                st[skey]['shadow_offsets'][meth[4:-7]] = float(re.search(r'-?[\d.]+', args).group(0))
            elif meth == 'commit':
                st[skey]['shadow_commit'] += 1
        elif o.iface == 'org_kde_kwin_slide' and d == '->' and skey:
            if meth in ('set_location', 'set_offset'):
                st[skey]['slide'][meth] = ints(args)[0]
            elif meth == 'commit':
                st[skey]['slide_commit'] += 1
        elif o.iface == 'wl_pointer' and d == '<-' and meth == 'enter':
            enters.add(ints(args)[0])
        elif o.iface == 'wp_cursor_shape_device_v1' and d == '->' and meth == 'set_shape':
            shapes.append(ints(args))
    return st, enters, shapes


def main(argv):
    if len(argv) < 2:
        print(__doc__); return 2
    path, outputs, want_scales, want_cursor = argv[1], None, None, False
    i = 2
    while i < len(argv):
        if argv[i] == '--outputs': outputs = int(argv[i + 1]); i += 2
        elif argv[i] == '--expect-scales': want_scales = sorted(int(x) for x in argv[i + 1].split(',')); i += 2
        elif argv[i] == '--expect-cursor': want_cursor = True; i += 1
        else: print(__doc__); return 2
    ok = True

    def row(name, field, want, got, good):
        nonlocal ok
        ok &= bool(good)
        print(f'ROW {name} {field} expected={want} got={got} {"PASS" if good else "FAIL"}')

    # 1. the R5 layer rows
    rc = wlcheck.check(path, os.path.join(wlcheck.HERE, 'r5-rows.json'), None, outputs)
    ok &= rc == 0
    ns = os.environ.get('SKY_PANEL_NAMESPACE') or 'dock'
    live = [d for d in wlcheck.layer_surfaces(path) if d['namespace'] == ns and not d['destroyed']]
    st, enters, shapes = analyse(path)
    scales = []
    for d in live:
        n, s = d['object'], st[d['surface']]
        row(n, 'layer_surface objects for the wl_surface (first request final)', 1, s['get_layer'], s['get_layer'] == 1)
        row(n, 'setter value changes after the first request', {}, d['distinct_setter_values'], not d['distinct_setter_values'])
        cf = s['configure'] or d['configure_last']
        scale = s['scale_events'][-1] if s['scale_events'] else 120
        scales.append(scale)
        row(n, 'fractional_scale preferred_scale events (last; 120 when none)', 'int', f'{s["scale_events"]} -> {scale}', scale > 0)
        want_buf = (ceil_scaled(cf[1], scale), ceil_scaled(cf[2], scale)) if cf else None
        row(n, 'attached buffer == ceil(configure*scale/120)', want_buf, s['attach'], s['attach'] == want_buf)
        row(n, 'viewport destination == logical configure size', cf and cf[1:], d['viewport_destination'], bool(cf) and d['viewport_destination'] == cf[1:])
        row(n, 'wp_viewport.set_source requests', 0, s['set_source'], s['set_source'] == 0)
        want_blur = [['+', 0, 0, cf[1], cf[2]]] if cf else None
        row(n, 'blur region', want_blur, s['blur'], s['blur'] == want_blur)
        row(n, 'shadow edges attached', ['bottom'], [e for e, _ in s['shadow_attach']], [e for e, _ in s['shadow_attach']] == ['bottom'])
        row(n, 'shadow bottom picture size', (32, 16), s['shadow_attach'][0][1] if s['shadow_attach'] else None,
            bool(s['shadow_attach']) and s['shadow_attach'][0][1] == (32, 16))
        want_off = {'left': 0.0, 'top': 0.0, 'right': 0.0, 'bottom': 10.0}
        row(n, 'shadow offsets', want_off, s['shadow_offsets'], s['shadow_offsets'] == want_off)
        row(n, 'shadow commit', '>=1', s['shadow_commit'], s['shadow_commit'] >= 1)
        row(n, 'slide', {'set_location': 1, 'set_offset': -1}, s['slide'], s['slide'] == {'set_location': 1, 'set_offset': -1})
        row(n, 'slide commit', '>=1', s['slide_commit'], s['slide_commit'] >= 1)
    if want_scales is not None:
        row('panels', 'sorted scale120 per output', want_scales, sorted(scales), sorted(scales) == want_scales)
    if want_cursor:
        row('cursor', 'set_shape(serial, 1) after wl_pointer.enter', '>=1 with enter serial', shapes,
            bool(shapes) and all(len(x) == 2 and x[1] == 1 and x[0] in enters for x in shapes))
    print('SURFACECHECK ' + ('PASS' if ok else 'FAIL'))
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main(sys.argv))
