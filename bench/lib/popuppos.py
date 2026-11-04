#!/usr/bin/env python3
"""popuppos.py LOG MARKS: for every episode that starts at a mark `OPEN <case>` and ends at the next `CLOSE ...`/`OPEN ...`/`end` mark, print the
applet-popup surface(s) that got org_kde_plasma_surface.set_role(7) in it: LAST set_position (global logical px) and LAST xdg_surface.set_window_geometry
(logical w x h), the number of set_position requests, and the surface key. `OPEN <case>`: none found -> «не найдено в трассе».
Output lines: POPUP <case> | role=7 pos=(x,y) size=WxH set_positions=N surface=wl_surface#N.M"""
import re
import sys

import wlparse
from wlcheck import parse

log, marks = sys.argv[1], sys.argv[2]
objs, events = parse(log)
ms = []
for line in open(marks).read().splitlines():
    t, label = line.rstrip().split(' ', 1)
    ms.append((wlparse.to_log_clock(float(t)), label))
ms.append((1e12, 'end'))
for i, (t0, label) in enumerate(ms[:-1]):
    if not label.startswith('OPEN '):
        continue
    t1 = next(t for t, l in ms[i + 1:] if l.startswith(('CLOSE', 'OPEN', 'end')))
    roles = {}   # plasma-surface key -> (surface key, role); roles are set once per surface, a reused popup keeps role 7
    for t, d, o, meth, args, q, disc in events:
        if d == '->' and o.iface == 'org_kde_plasma_surface' and meth == 'set_role':
            roles[o.key()] = (o.surface.key() if o.surface else '?', int(args))
    found = False
    for psk, (sk, role) in roles.items():
        if role != 7:
            continue
        pos, geo, n, shown = None, None, 0, False
        for t, d, o, meth, args, q, disc in events:
            if t >= t1 or d != '->':
                continue
            if o.iface == 'org_kde_plasma_surface' and o.key() == psk and meth == 'set_position':
                pos = tuple(int(v) for v in args.split(','))
                n += t >= t0
            if o.iface == 'xdg_surface' and o.surface is not None and o.surface.key() == sk and meth == 'set_window_geometry':
                geo = tuple(int(v) for v in args.split(','))
            if t >= t0 and o.iface == 'wl_surface' and o.key() == sk and meth == 'attach' and 'nil' not in args:
                shown = True
        if n == 0 and not shown:
            continue
        found = True
        how = 'set_position in the interval' if n else 'shown again with the position of an earlier set_position (no new request)'
        print(f"POPUP {label[5:]} | role=7 pos={pos} size={'%dx%d' % (geo[2], geo[3]) if geo else None} set_positions={n} surface={sk} [{how}]")
    if not found:
        print(f"POPUP {label[5:]} | не найдено в трассе (no role-7 plasma surface got set_position or a buffer in the interval)")
