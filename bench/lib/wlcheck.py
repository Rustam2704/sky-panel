#!/usr/bin/env python3
"""wlcheck.py: WAYLAND_DEBUG trace tools for the Rust panel bench (built on wlparse.py).
  wlcheck.py layers LOG                      final layer-surface state per wl_surface (JSON lines)
  wlcheck.py check LOG [--rows R5-rows.json] [--namespace NS] [--outputs N]
                                             compare every live panel layer surface with the R5 rows; exit 1 on a mismatch
  wlcheck.py idle LOG T0_EPOCH T1_EPOCH      commits/frames per surface inside the window
  wlcheck.py episodes LOG MARKS              per interval between `date +%s.%N label` marks: surfaces created and their role requests
Env: SKY_PANEL_NAMESPACE overrides the namespace row (default from rows file, R5: "dock")."""
import collections, json, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wlparse
from wlparse import parse, LINENOS, region_state

HERE = os.path.dirname(os.path.abspath(__file__))


def ints(args):
    return [int(x) for x in re.findall(r'-?\d+', args)]


def layer_surfaces(path):
    """list of dicts, one per zwlr_layer_surface_v1 object (alive or destroyed)."""
    objs, events = parse(path)
    by = collections.defaultdict(list)
    for ei, ev in enumerate(events):
        by[ev[2].key()].append((ei,) + ev)
    snaps = region_state(events)
    ctor = {}
    for t, d, o, meth, args, q, disc in events:
        if meth == 'get_layer_surface' and d == '->':
            m = re.search(r'new id zwlr_layer_surface_v1#(\d+)', args)
            parts = [x.strip() for x in re.sub(r'Some\((.*?)\)(?=,|$)', r'\1', args).split(',')]
            ctor[(int(m.group(1)), t)] = (parts[3], parts[4].strip('"'), t, args)
    out = []
    for o in objs:
        if o.iface != 'zwlr_layer_surface_v1':
            continue
        layer, ns, t0, args = ctor.get((o.id, o.born), ('?', '?', o.born, ''))
        d = {'object': o.key(), 'namespace': ns, 'layer': int(layer) if layer.isdigit() else layer, 'born': o.born,
             'destroyed': o.died is not None or any(x[4] == 'destroy' and x[2] == '->' for x in by[o.key()]), 'surface': o.surface.key() if o.surface else None}
        last = {}
        distinct = collections.defaultdict(list)
        buf = 0
        for ei, t, dr, oo, meth, a, q, disc in by[o.key()]:
            if dr == '->' and meth.startswith('set_'):
                last[meth] = a
                if a not in distinct[meth]:
                    distinct[meth].append(a)
        d['anchor'] = ints(last['set_anchor'])[0] if 'set_anchor' in last else None
        d['size'] = ints(last['set_size']) if 'set_size' in last else None
        d['exclusive_zone'] = ints(last['set_exclusive_zone'])[0] if 'set_exclusive_zone' in last else None
        d['exclusive_edge'] = ints(last['set_exclusive_edge'])[0] if 'set_exclusive_edge' in last else None
        d['margin'] = ints(last['set_margin']) if 'set_margin' in last else None
        d['keyboard_interactivity'] = ints(last['set_keyboard_interactivity'])[0] if 'set_keyboard_interactivity' in last else None
        d['distinct_setter_values'] = {k: v for k, v in distinct.items() if len(v) > 1}
        confs = [ints(a) for ei, t, dr, oo, meth, a, q, disc in by[o.key()] if meth == 'configure' and not disc]
        d['configure_last'] = confs[-1] if confs else None
        s = o.surface
        d['viewport_destination'] = None
        d['set_buffer_scale_requests'] = 0
        d['input_region'] = None
        if s is not None:
            for k in objs:
                if k.surface is s and k.iface == 'wp_viewport':
                    for ei, t, dr, oo, meth, a, q, disc in by[k.key()]:
                        if meth == 'set_destination':
                            d['viewport_destination'] = ints(a)
            d['set_buffer_scale_requests'] = sum(1 for x in by[s.key()] if x[4] == 'set_buffer_scale' and x[2] == '->')
            ir = [x for x in snaps if x[1] == s.key() and x[2] == 'set_input_region']
            if ir:
                d['input_region'] = ir[-1][3]
        out.append(d)
    return out


def check(path, rows_path, namespace, outputs):
    with open(rows_path) as fh:
        rows = json.load(fh)['panel']
    ns = namespace or os.environ.get('SKY_PANEL_NAMESPACE') or rows['namespace']
    ok = True

    def row(name, field, want, got, good):
        nonlocal ok
        ok &= bool(good)
        print(f'ROW {name} {field} expected={want} got={got} {"PASS" if good else "FAIL"}')

    live = [d for d in layer_surfaces(path) if d['namespace'] == ns and not d['destroyed']]
    if outputs is not None:
        row('panels', 'live_layer_surfaces_with_namespace_' + ns, outputs, len(live), len(live) == outputs)
    elif not live:
        row('panels', 'live_layer_surfaces_with_namespace_' + ns, '>=1', 0, False)
    for d in live:
        n = d['object']
        for field in ('layer', 'anchor', 'size', 'exclusive_zone', 'exclusive_edge', 'margin', 'keyboard_interactivity'):
            row(n, field, rows[field], d[field], d[field] == rows[field])
        cf = d['configure_last']
        row(n, 'configure_height', rows['configure_height'], cf and cf[-1], bool(cf) and cf[-1] == rows['configure_height'])
        vd = d['viewport_destination']
        row(n, 'viewport_destination == configure', cf and cf[1:], vd, bool(cf) and vd == cf[1:])
        row(n, 'set_buffer_scale_requests', rows['set_buffer_scale_requests'], d['set_buffer_scale_requests'], d['set_buffer_scale_requests'] == 0)
        want = [['+', 0, 0, cf[1], cf[2]]] if cf else None
        got = [list(r) for r in d['input_region']] if d['input_region'] else None
        row(n, 'input_region', rows['input_region'], got, got == want)
        if d['distinct_setter_values']:
            print(f'INFO {n} setter churn (R5 2.2: plasmashell has it at startup; not a parity failure): {json.dumps(d["distinct_setter_values"])}')
    print('WLCHECK ' + ('PASS' if ok else 'FAIL'))
    return 0 if ok else 1


def episodes(path, marks):
    objs, events = parse(path)
    ms = []
    with open(marks) as fh:
        mark_lines = fh.read().splitlines()
    for l in mark_lines:
        t, label = l.rstrip().split(' ', 1)
        ms.append((wlparse.to_log_clock(float(t)), label))
    ms.append((1e12, 'end-of-log'))
    keep = set('get_layer_surface set_anchor set_size set_margin set_exclusive_zone set_exclusive_edge set_keyboard_interactivity get_popup get_toplevel '
               'set_title set_app_id set_parent set_role set_position set_panel_takes_focus set_skip_switcher set_skip_taskbar set_location set_offset '
               'set_anchor_rect set_gravity set_constraint_adjustment set_reactive set_input_region configure popup_done closed grab destroy'.split())
    byid = collections.defaultdict(list)
    for ei, (t, d, o, meth, args, q, disc) in enumerate(events):
        byid[o.key()].append((ei, t, d, o, meth, args, disc))
    surfs = [o for o in objs if o.iface == 'wl_surface']
    for i, (t0, label) in enumerate(ms[:-1]):
        t1 = ms[i + 1][0]
        print(f'\n### [{t0:.3f}..{t1:.3f}] {label}')
        for s in surfs:
            if not (t0 <= s.born < t1):
                continue
            ks = [o for o in objs if o.surface is s]
            roles = sorted({k.iface for k in ks if k.iface.startswith(('xdg_', 'zwlr_layer', 'org_kde_plasma_surface', 'wl_subsurface', 'zwp_input_popup'))})
            print(f'- {s.key()} born {s.born:.3f} roles={roles}')
            for k in ks:
                for ei, t, d, o, meth, args, disc in byid[k.key()]:
                    if meth in keep:
                        print(f'    L{LINENOS[ei]} {t - t0:+.3f}s {d} {o.iface}#{o.id}.{meth}({args[:120]})')


def idle(path, e0, e1):
    """wl_surface commit/frame/attach counts per surface in [e0, e1] (epoch seconds), like S1-bench/idle.py."""
    import statistics
    objs, events = parse(path)
    a, b = wlparse.to_log_clock(e0), wlparse.to_log_clock(e1)
    lab = {}
    for t, d, o, m, args, q, disc in events:
        if m == 'get_layer_surface':
            sid = int(re.search(r'wl_surface#(\d+)', args).group(1))
            lab[sid] = args.split(',')[-1].strip().strip('"')
    c = collections.defaultdict(collections.Counter); times = collections.defaultdict(list)
    for t, d, o, m, args, q, disc in events:
        if a <= t < b and d == '->' and o.iface == 'wl_surface' and m in ('commit', 'frame', 'attach', 'damage_buffer'):
            k = f'{o.key()} ({lab.get(o.id, "?")})'
            c[k][m] += 1
            if m == 'commit':
                times[k].append(t)
    dur = b - a
    print(f'IDLE_WINDOW_S={dur:.2f}')
    for k, v in sorted(c.items()):
        iv = sorted((y - x) * 1000 for x, y in zip(times[k], times[k][1:]))
        med = statistics.median(iv) if iv else float('nan')
        print(f'IDLE {k} commits={v["commit"]} commits_per_s={v["commit"] / dur:.2f} frame={v["frame"]} attach={v["attach"]} median_interval_ms={med:.1f}')
    if not c:
        print('IDLE no surface commits in the window')


def main(argv):
    if len(argv) == 5 and argv[1] == 'idle':
        idle(argv[2], float(argv[3]), float(argv[4])); return 0
    if len(argv) >= 3 and argv[1] == 'layers':
        for d in layer_surfaces(argv[2]):
            print(json.dumps(d))
        return 0
    if len(argv) >= 3 and argv[1] == 'check':
        rows, ns, outputs = os.path.join(HERE, 'r5-rows.json'), None, None
        i = 3
        while i < len(argv):
            if argv[i] == '--rows': rows = argv[i + 1]
            elif argv[i] == '--namespace': ns = argv[i + 1]
            elif argv[i] == '--outputs': outputs = int(argv[i + 1])
            else: print(__doc__); return 2
            i += 2
        return check(argv[2], rows, ns, outputs)
    if len(argv) == 4 and argv[1] == 'episodes':
        episodes(argv[2], argv[3]); return 0
    print(__doc__)
    return 2


if __name__ == '__main__':
    sys.exit(main(sys.argv))
