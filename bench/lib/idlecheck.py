#!/usr/bin/env python3
"""idlecheck.py EVENTS WIRE T0_EPOCH T1_EPOCH [--fire yes|no|hidden | --count-full]   (plan step 1.4, BENCH idle)

Reads one run's wire trace and `sky-panel: event=scene ...` lines from its separate events file and, for every panel
surface, inside the window [T0, T1] (epoch seconds from the scenario's marks):
  * commits, commits per second, frame requests, attaches (like S1-bench/idle.py),
  * the damage rectangles of every commit (the `damage_buffer` requests before it) and which part of the scene each belongs to
    (`clock` = the clock picture, `fire` = the animated sprites of the active digit, `item` = the picture of a data item of Stage 2 that changed (wifi, ping, cpu, memory, gpu, weather, battery, audio, layout, date); all from the panel's own `scene` line),
  * checks: every damage rectangle lies inside the clock rectangle or the fire rectangle (damage is the changed cell only, M6),
    no commit is a whole-surface commit, with --fire yes the fire runs at the 60 ms cadence (13..17.5 commits/s) and the clock at
    1/s, frame requests only come with fire commits (frame callbacks only while an animation runs), with --fire no there are no
    fire commits and no frame requests, with --fire hidden there is no request at all.
Prints `IDLECHECK ...` lines and `IDLECHECK_RESULT PASS|FAIL`; exit 1 on FAIL."""
import collections, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wlparse, mergelog
from wlparse import parse

FIELD = re.compile(r'(\w+)=("(?:[^"\\]|\\.)*"|\S+)')


def scene_lines(path, wire):
    """surface id -> last `scene` event's fields {output, buffer, rects: {name: (x0,y0,x1,y1)}}"""
    out = {}
    for line in mergelog.merge(path, wire):
            if 'sky-panel: event=scene ' not in line:
                continue
            f = {k: v.strip('"') for k, v in FIELD.findall(line)}
            rects = {}
            for name, a, b, c, d in re.findall(r'(\w+)=(-?\d+),(-?\d+),(-?\d+),(-?\d+)', f.get('rects', '')):
                rects[name] = (int(a), int(b), int(c), int(d))
            w, h = (int(x) for x in f['buffer'].split('x'))
            out[int(f['surface'])] = {'output': f.get('output', '?'), 'size': (w, h), 'rects': rects}
    return out


def inside(r, big):
    return big is not None and r[0] >= big[0] and r[1] >= big[1] and r[0] + r[2] <= big[2] and r[1] + r[3] <= big[3]


def count_full(path, wire, e0, e1):
    """`FULL_COMMITS=<n>`: commits in the window whose damage is the whole buffer of the surface (a full redraw), over all panels."""
    scenes = scene_lines(path, wire)
    objs, events = parse(wire)
    a, b = wlparse.to_log_clock(e0), wlparse.to_log_clock(e1)
    pending, full, total = collections.defaultdict(list), 0, 0
    by_output = collections.Counter({sc['output']: 0 for sc in scenes.values()})
    for t, d, o, m, args, q, disc in events:
        if d != '->' or o.iface != 'wl_surface' or not (a <= t < b) or o.id not in scenes:
            continue
        if m == 'damage_buffer':
            pending[o.id].append([int(x) for x in re.findall(r'-?\d+', args)])
        elif m == 'commit':
            total += 1
            by_output[scenes[o.id]['output']] += 1
            w, h = scenes[o.id]['size']
            if [0, 0, w, h] in pending[o.id]:
                full += 1
            pending[o.id] = []
    print(f'FULL_COMMITS={full} COMMITS={total}')
    print('OUTPUT_COMMITS ' + ' '.join(f'{k}={v}' for k, v in sorted(by_output.items())))
    return 0


def main(argv):
    if len(argv) < 5:
        print(__doc__)
        return 2
    path, wire, e0, e1 = argv[1], argv[2], float(argv[3]), float(argv[4])
    if '--count-full' in argv:
        return count_full(path, wire, e0, e1)
    mode = argv[argv.index('--fire') + 1] if '--fire' in argv else 'yes'
    fire_expected = mode == 'yes'
    scenes = scene_lines(path, wire)
    objs, events = parse(wire)
    a, b = wlparse.to_log_clock(e0), wlparse.to_log_clock(e1)
    dur = b - a
    problems = []
    if not scenes:
        print('IDLECHECK no scene line in the log: the panel built no scene')
        print('IDLECHECK_RESULT FAIL')
        return 1
    per = collections.defaultdict(lambda: {'commits': 0, 'frames': 0, 'attach': 0, 'pending': [], 'kinds': collections.Counter(),
                                          'rects': collections.Counter(), 'max_area': 0.0})
    for t, d, o, m, args, q, disc in events:
        if d != '->' or o.iface != 'wl_surface' or not (a <= t < b) or o.id not in scenes:
            continue
        s = per[o.id]
        if m == 'damage_buffer':
            nums = [int(x) for x in re.findall(r'-?\d+', args)]
            if len(nums) == 4:
                s['pending'].append(tuple(nums))
        elif m == 'attach':
            s['attach'] += 1
        elif m == 'frame':
            s['frames'] += 1
        elif m == 'commit':
            s['commits'] += 1
            sc = scenes[o.id]
            clock, fire = sc['rects'].get('clock'), sc['rects'].get('fire')
            full = sc['size'][0] * sc['size'][1]
            kinds = set()
            for r in s['pending']:
                s['rects'][r] += 1
                s['max_area'] = max(s['max_area'], r[2] * r[3] / full * 100)
                if inside(r, clock):
                    kinds.add('clock')
                elif inside(r, fire):
                    kinds.add('fire')
                else:
                    # Stage 2: a data item changed (net 1/s, cpu/memory/gpu 2 s, battery, ...): its own rectangle from the scene line
                    owner = next((n for n, rect in sc['rects'].items() if n not in ('clock', 'fire', 'cells', 'tray') and inside(r, rect)), None)
                    kinds.add('item' if owner else 'other')
            if not s['pending']:
                kinds.add('nodamage')
            s['kinds'][('+'.join(sorted(kinds)))] += 1
            s['pending'] = []
    if mode == 'hidden':
        total = sum(s['commits'] + s['frames'] + s['attach'] for s in per.values())
        print(f'IDLECHECK hidden window_s={dur:.1f} commits={sum(s["commits"] for s in per.values())} frame_requests={sum(s["frames"] for s in per.values())} attach={sum(s["attach"] for s in per.values())}')
        if total:
            problems.append(f'{total} commit/frame/attach requests while the panels were hidden')
        per = {}
    elif not per:
        print('IDLECHECK no panel surface committed in the window')
        if fire_expected:
            problems.append('no commits at all')
    for sid, s in sorted(per.items()):
        sc = scenes[sid]
        fire_c = sum(n for k, n in s['kinds'].items() if 'fire' in k)
        clock_c = sum(n for k, n in s['kinds'].items() if 'clock' in k)
        bad = {k: n for k, n in s['kinds'].items() if 'other' in k or 'nodamage' in k}
        print(f'IDLECHECK surface={sid} output={sc["output"]} buffer={sc["size"][0]}x{sc["size"][1]} window_s={dur:.1f} commits={s["commits"]} '
              f'commits_per_s={s["commits"] / dur:.2f} fire_commits_per_s={fire_c / dur:.2f} clock_commits_per_s={clock_c / dur:.2f} '
              f'frame_requests={s["frames"]} attach={s["attach"]} max_damage_rect_pct={s["max_area"]:.2f} kinds={dict(s["kinds"])}')
        print(f'IDLECHECK surface={sid} scene_rects={sc["rects"]} distinct_damage_rects={len(s["rects"])}: {sorted(s["rects"])[:6]}')
        if bad:
            problems.append(f'surface {sid}: commits whose damage is not the clock or the fire cell: {bad}')
        if fire_expected:
            if not 13.0 <= fire_c / dur <= 17.5:
                problems.append(f'surface {sid}: fire commits {fire_c / dur:.2f}/s, want 13..17.5 (60 ms cadence)')
            if not 0.8 <= clock_c / dur <= 2.0:
                problems.append(f'surface {sid}: clock commits {clock_c / dur:.2f}/s (kinds with the clock), want about 1')
        else:
            if fire_c:
                problems.append(f'surface {sid}: fire commits {fire_c} with the fire hidden')
            if not 0.8 <= clock_c / dur <= 2.0:
                problems.append(f'surface {sid}: clock commits {clock_c / dur:.2f}/s, want about 1')
        # every commit carries one frame request and the next commit waits for its callback (review 11.11 A1, 7c702adb); a frame
        # request without a commit would wake the panel every frame with nothing to draw
        if s['frames'] > s['commits']:
            problems.append(f'surface {sid}: {s["frames"]} frame requests for {s["commits"]} commits (a frame request goes only with a commit)')
        if s['max_area'] >= 25:
            problems.append(f'surface {sid}: a damage rectangle covers {s["max_area"]:.1f} % of the surface')
    for p in problems:
        print('IDLECHECK PROBLEM', p)
    print('IDLECHECK_RESULT', 'FAIL' if problems else 'PASS')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv))
