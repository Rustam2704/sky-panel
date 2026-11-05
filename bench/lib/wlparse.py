#!/usr/bin/env python3
"""Parse a WAYLAND_DEBUG=1 client log into per-object histories grouped by wl_surface.
Copied from work/2026-11-04-panel-rust/30-system/S1-bench/wlparse.py (libwayland format, verified on plasmashell logs) and
extended for the wayland-backend (Rust) format `[ms.us][rs] -> iface@id.msg(args)` (read from wayland-backend 0.3.16
src/debug.rs) and verified on a real wayland-rs client log: work/2026-11-04-panel-rust/10-research/R3-src/lnp-dock-wldebug-nested-kwin.log.
Not yet verified on sky-panel itself (not built).
usage: wlparse.py LOG
Object keys are (id, serial): ids are reused after delete_id, serial increments on every `new id iface#N`.
Clock: CLOCK is 'wall' (UTC time of day, libwayland as seen here), 'rs' (microseconds mod 2^32) or 'mono'; use to_log_clock()
to convert a `date +%s.%N` mark into the log's clock."""
import re, sys, json, collections

LINE = re.compile(r'^\[\s*(?:(\d+):(\d+):(\d+)\.(\d+)|(\d+)\.(\d+))\](\[rs\])?(\[discarded\])?\s*(?:\{([^}]*)\}\s*)?(?:(->|<-)\s*)?(discarded )?(\S+?)[#@](\d+)\.(\w+),?\s*\((.*)\)\s*$')
NEWID = re.compile(r'new id (\S+?)#(\d+)')
REF = re.compile(r'([A-Za-z_][\w]*)#(\d+)')

class Obj:
    __slots__ = ('iface', 'id', 'serial', 'born', 'died', 'hist', 'surface')
    def __init__(self, iface, id_, serial, born):
        self.iface, self.id, self.serial, self.born, self.died = iface, id_, serial, born, None
        self.hist = []; self.surface = None
    def key(self): return f'{self.iface}#{self.id}.{self.serial}'

CLOCK = ['wall']

def tsec(m):
    if m[0] is not None:
        CLOCK[0] = 'wall'
        return int(m[0]) * 3600 + int(m[1]) * 60 + int(m[2]) + int(m[3]) / 10 ** len(m[3])
    # `[%7u.%03u]`: milliseconds (monotonic in libwayland; (epoch us mod 2^32)/1000 in wayland-backend) . remainder
    CLOCK[0] = 'rs' if m[6] else 'mono'
    return (int(m[4]) + int(m[5]) / 1000) / 1000

def to_log_clock(epoch):
    if CLOCK[0] == 'rs':
        return (int(epoch * 1e6) & 0xFFFFFFFF) / 1e6
    return epoch % 86400

LINENOS = []

def parse(path):
    del LINENOS[:]
    cur = {}          # id -> Obj
    serial = collections.Counter()
    allobjs = []
    events = []       # (t, dir, obj, method, args)
    def mk(iface, id_, t):
        serial[id_] += 1
        o = Obj(iface, id_, serial[id_], t); cur[id_] = o; allobjs.append(o); return o
    with open(path, errors='replace') as fh:
        lines = fh.readlines()
    prefix = None
    for lineno, raw in enumerate(lines, 1):
        # a log line of another thread (stderr, not line-synchronised with WAYLAND_DEBUG) can land at the end of a wire line
        # (found 05.11 when the shortcut thread registered while the panel created its slide objects): the wire text is what precedes it
        if raw.startswith('[') and '<' in raw:
            pre = re.match(r'(\[\s*\d+\.\d+\]\[[a-z]+\])<\d>sky-panel: ', raw)
            if pre:      # the log line came between the timestamp prefix and the wire text, which continues on the next line
                prefix = pre.group(1)
                continue
            raw = re.sub(r'<\d>sky-panel: .*$', '', raw)
        if prefix and raw[:4] in (' -> ', ' <- '):
            raw = prefix + raw
        prefix = None
        m = LINE.match(raw.rstrip('\n'))
        if not m: continue
        t = tsec((m.group(1), m.group(2), m.group(3), m.group(4), m.group(5), m.group(6), m.group(7)))
        queue = m.group(9); out = m.group(10) == '->'; disc = bool(m.group(11)) or bool(m.group(8))
        iface, id_, meth, args = m.group(12), int(m.group(13)), m.group(14), m.group(15)
        if m.group(7):
            # wayland-backend prints new ids like plain objects (`iface@id`): an id unknown to us, or known under another
            # interface, is a new object; rewrite to libwayland's `new id iface#id` so the rest of the parser is shared
            def fix(x):
                known = cur.get(int(x.group(2)))
                return (f'{x.group(1)}#{x.group(2)}' if known is not None and known.iface == x.group(1)
                        else f'new id {x.group(1)}#{x.group(2)}')
            args = re.sub(r'([A-Za-z_]\w*)@(\d+)', fix, args)
            args = re.sub(r'Some\((.*?)\)(?=,|$)', r'\1', args)   # Option<..> arguments
        if iface == 'wl_display' and meth == 'delete_id':
            did = int(args)
            if did in cur: cur[did].died = t; del cur[did]
            continue
        o = cur.get(id_)
        if o is not None and o.iface.startswith('[') :
            o.iface = iface
        if o is None or o.iface != iface:
            o = mk(iface, id_, t)
        newids = {int(ni.group(2)) for ni in NEWID.finditer(args)}
        surf = None
        for r in REF.finditer(args):
            ri, rid = r.group(1), int(r.group(2))
            ro = cur.get(rid)
            if ri == 'wl_surface' and ro is not None and ro.iface == 'wl_surface' and rid not in newids and ro is not o:
                surf = ro
        inherit = surf or (o if o.iface == 'wl_surface' else o.surface)
        for ni in NEWID.finditer(args):
            ni_iface, ni_id = ni.group(1), int(ni.group(2))
            no = mk(ni_iface, ni_id, t)
            no.hist.append((t, 'created-by', f'{o.key()}.{meth}'))
            if ni_iface != 'wl_surface' and not ni_iface.startswith(('wl_region','wl_callback','wl_buffer')):
                no.surface = inherit
        ev = (t, '->' if out else '<-', o, meth, args, queue, disc)
        events.append(ev); LINENOS.append(lineno)
        o.hist.append((t, ('->' if out else '<-') + ('discarded ' if disc else ''), f'{meth}({args})'))
        if meth == 'destroy' and out and o.died is None:
            o.hist.append((t, 'note', 'destroy requested'))
    return allobjs, events

def region_state(events):
    """snapshot rect lists at each wl_surface.set_input_region/set_opaque_region"""
    reg = {}; snaps = []
    cur_ids = {}
    for t, d, o, meth, args, q, disc in events:
        if o.iface == 'wl_compositor' and meth == 'create_region':
            m = NEWID.search(args); reg[int(m.group(2))] = []
        elif o.iface == 'wl_region':
            lst = reg.setdefault(o.id, [])
            if meth in ('add', 'subtract'):
                lst.append((('+' if meth == 'add' else '-'),) + tuple(int(x) for x in args.split(',')))
        elif o.iface == 'wl_surface' and meth in ('set_input_region', 'set_opaque_region'):
            m = re.search(r'wl_region#(\d+)', args)
            rects = list(reg.get(int(m.group(1)), [])) if m else None
            snaps.append((t, o.key(), meth, rects))
    return snaps

if __name__ == '__main__':
    objs, events = parse(sys.argv[1])
    print(len(objs), 'objects', len(events), 'events')
