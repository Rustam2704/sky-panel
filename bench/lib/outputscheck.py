#!/usr/bin/env python3
"""outputscheck.py: plan steps 1.2 / 1.8 assertions on a sky-panel run's separate event and wire logs.
  outputscheck.py state EVENTS WIRE BEFORE_US --expect Virtual-0:main,Virtual-1:copy [--clamshell true|false]
      the live panels before BEFORE_US, from THREE independent sources, must all equal the expectation:
        wire   live zwlr_layer_surface_v1 objects (namespace dock), each named by the `wl_output.name` event of the wl_output
               the layer surface was created on (never by the panel's own claim);
        events panel-add / panel-remove lines;
        roster the last `outputs` line (main / copies / clamshell).
      The expectation comes from the scenario (kscreen-doctor's enabled outputs), never from the panel.
  outputscheck.py fingerprint EVENTS WIRE [BEFORE_US]    JSON: per output name the final surface values (layer rows, configure, buffer, scale,
                                            viewport, blur, shadow, slide) of the live panels
  outputscheck.py same A B                  exit 1 when two fingerprint files differ
Exit 1 on any FAIL; every row is printed."""
import json, os, re, sys
import mergelog
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

NAME = re.compile(r'wl_output[#@](\d+)\.name,? \((?:Some\()?"([^"]*)"\)?\)')
GETLAYER = re.compile(r'get_layer_surface\((?:new id )?zwlr_layer_surface_v1[#@](\d+), wl_surface[#@](\d+), (?:Some\()?(?:wl_output[#@](\d+)|nil|None)\)?, (\d+), (?:Some\()?"([^"]*)"')
DESTROY = re.compile(r'zwlr_layer_surface_v1[#@](\d+)\.destroy\(\)')
EVENT = re.compile(r'sky-panel: event=(\S+)(.*)$')
KV = re.compile(r'(\w+)=("(?:[^"\\]|\\.)*"|\S+)')


def kvs(rest):
    out = {}
    for k, v in KV.findall(rest):
        out[k] = json.loads(v) if v.startswith('"') else v
    return out


def replay(path, wire_path, before_us=None):
    names, wire, panels, roster, hooks = {}, {}, {}, None, None
    for n, line in enumerate(mergelog.merge(path, wire_path, before_us=before_us), 1):
            line = line.rstrip('\n')
            m = EVENT.search(line)
            if m:
                ev, f = m.group(1), kvs(m.group(2))
                if ev == 'panel-add':
                    panels[f['panel']] = (f['output'], f['role'])
                elif ev == 'panel-remove':
                    panels.pop(f['panel'], None)
                elif ev == 'outputs':
                    roster = f
                elif ev == 'start':
                    hooks = f
                continue
            m = NAME.search(line)
            if m:
                names[int(m.group(1))] = m.group(2)
                continue
            m = GETLAYER.search(line)
            if m:
                lid, sid, oid, layer, ns = int(m.group(1)), int(m.group(2)), m.group(3), int(m.group(4)), m.group(5)
                wire[lid] = {'name': names.get(int(oid)) if oid else None, 'surface': sid, 'ns': ns, 'layer': layer, 'created_line': n}
                continue
            m = DESTROY.search(line)
            if m:
                wire.pop(int(m.group(1)), None)
    live = sorted(wire.values(), key=lambda d: d['created_line'])   # ids are reused: key by id, order by creation
    return live, panels, roster, hooks


def state(argv):
    path, wire_path, before_us = argv[0], argv[1], int(argv[2])
    expect, clam = None, None
    i = 3
    while i < len(argv):
        if argv[i] == '--expect':
            expect = dict(x.split(':') for x in argv[i + 1].split(',') if x); i += 2
        elif argv[i] == '--clamshell':
            clam = argv[i + 1]; i += 2
        else:
            print(__doc__); return 2
    live, panels, roster, _ = replay(path, wire_path, before_us)
    ok = True

    def row(field, want, got, good):
        nonlocal ok
        ok &= bool(good)
        print(f'ROW {field} expected={want} got={got} {"PASS" if good else "FAIL"}')

    want_names = sorted(expect)
    wire_names = sorted(str(d['name']) for d in live if d['ns'] == 'dock')
    row('wire: live dock layer surfaces, named by their wl_output.name', want_names, wire_names, wire_names == want_names)
    row('wire: every live layer surface sits on a named wl_output', 0, sum(1 for d in live if d['name'] is None), all(d['name'] for d in live))
    ev_names = sorted(o for o, _ in panels.values())
    row('events: panel-add minus panel-remove', want_names, ev_names, ev_names == want_names)
    roles = {o: r for o, r in panels.values()}
    row('events: role of each panel', expect, roles, roles == expect)
    if roster is None:
        row('roster: an `outputs` line exists', 'yes', 'no', False)
    else:
        mains = sorted(x for x in roster['main'].split(',') if x != 'none')
        copies = sorted(x for x in roster['copies'].split(',') if x != 'none')
        row('roster: main', sorted(o for o, r in expect.items() if r == 'main'), mains, mains == sorted(o for o, r in expect.items() if r == 'main'))
        row('roster: copies', sorted(o for o, r in expect.items() if r == 'copy'), copies, copies == sorted(o for o, r in expect.items() if r == 'copy'))
        if clam is not None:
            row('roster: clamshell', clam, roster['clamshell'], roster['clamshell'] == clam)
    print('OUTPUTSCHECK ' + ('PASS' if ok else 'FAIL'))
    return 0 if ok else 1


def fingerprint(argv):
    import wlcheck, surfacecheck
    path, wire_path = argv[:2]
    upto = int(argv[2]) if len(argv) > 2 else None
    live, _, _, _ = replay(path, wire_path, upto)
    if upto is not None:   # other parsers read whole files, so cut the wire trace at the requested instant
        import tempfile
        with tempfile.NamedTemporaryFile('w', suffix='.wl.log', delete=False) as cut:
            cut.writelines(line for line in mergelog.merge(path, wire_path, before_us=upto) if 'sky-panel: event=' not in line)
        wire_path = cut.name
    live = [d for d in live if d['ns'] == 'dock']
    layers = [d for d in wlcheck.layer_surfaces(wire_path) if d['namespace'] == 'dock' and not d['destroyed']]
    st, _, _ = surfacecheck.analyse(wire_path)
    out = {}
    for w, l in zip(live, layers):
        s = st[l['surface']]
        scale = s['scale_events'][-1] if s['scale_events'] else 120
        out[w['name']] = {
            'layer': l['layer'], 'anchor': l['anchor'], 'size': l['size'], 'exclusive_zone': l['exclusive_zone'],
            'exclusive_edge': l['exclusive_edge'], 'margin': l['margin'], 'keyboard': l['keyboard_interactivity'],
            'configure': (s['configure'] or l['configure_last'] or [None])[1:], 'viewport': l['viewport_destination'],
            'scale120': scale, 'buffer': list(s['attach']) if s['attach'] else None, 'blur': s['blur'],
            'shadow': {'edges': [e for e, _ in s['shadow_attach']], 'offsets': s['shadow_offsets']}, 'slide': s['slide'],
            'get_layer_surface_requests': s['get_layer']}
    if upto is not None:
        os.unlink(wire_path)
    print(json.dumps(out, sort_keys=True, indent=1))
    return 0 if out else 1


def same(argv):
    a, b = (json.load(open(p)) for p in argv[:2])
    print('FINGERPRINT ' + ('SAME' if a == b else 'DIFFERENT'))
    if a != b:
        for k in sorted(set(a) | set(b)):
            if a.get(k) != b.get(k):
                print(f'  {k}: {a.get(k)} != {b.get(k)}')
    return 0 if a == b and a else 1


if __name__ == '__main__':
    cmd = sys.argv[1] if len(sys.argv) > 1 else ''
    fn = {'state': state, 'fingerprint': fingerprint, 'same': same}.get(cmd)
    if not fn or len(sys.argv) < 3:
        print(__doc__); sys.exit(2)
    sys.exit(fn(sys.argv[2:]))
