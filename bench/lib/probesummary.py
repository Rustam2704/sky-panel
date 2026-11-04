#!/usr/bin/env python3
"""probesummary.py PROBEWIRE.txt START_REGEX [--keys REGEX]: group the intervals of a probewire.py output into episodes (an episode starts at a mark label
matching START_REGEX and lasts until the next label that is not a `fake ...` / `shot ...` mark) and print one line per interesting request
per surface. Episodes without any matching request print «не найдено в трассе»."""
import re
import sys

path, start_re = sys.argv[1], re.compile(sys.argv[2])
keys = re.compile(sys.argv[sys.argv.index('--keys') + 1] if '--keys' in sys.argv else
                  r'set_role|set_position|get_toplevel|get_popup|set_anchor_rect|set_gravity|set_anchor\(|grab|popup_done|reposition|attach\(nil|attach\(buffer\)|\.destroy|set_keyboard_interactivity|'
                  r'org_kde_kwin_slide|org_kde_kwin_shadow.*(?:offset|commit)|set_blur_region|set_destination|set_window_geometry|set_size|set_title|set_app_id|closed')
episodes, cur, surf = [], None, None
for line in open(path, errors='replace'):
    line = line.rstrip('\n')
    m = re.match(r'### \[(\S+)\.\.(\S+)\] (.*)$', line)
    if m:
        label = m.group(3)
        if start_re.search(label):
            cur = {'label': label, 't0': float(m.group(1)), 'lines': []}
            episodes.append(cur)
        elif not re.match(r'(fake|shot) ', label):
            cur = None
        surf = None
        continue
    if cur is None:
        continue
    m = re.match(r'- (wl_surface#\d+\.\d+) born (\S+) \((.*?)\) roles=(\[.*?\])', line)
    if m:
        surf = f'{m.group(1)} {m.group(3)} roles={m.group(4)}'
        continue
    if line.lstrip().startswith('(no surface)'):
        if keys.search(line):
            m = re.match(r'\s*\(no surface\) L(\d+) ([+-][\d.]+)s (.*)$', line)
            cur['lines'].append(('(no surface: positioners, pointer)', float(m.group(2)) if m else 0.0, m.group(3) if m else line.strip()))
        continue
    if keys.search(line) and surf:
        m = re.match(r'\s+L(\d+) ([+-][\d.]+)s (.*)$', line)
        if m:
            cur['lines'].append((surf, float(m.group(2)), m.group(3)))
        else:
            cur['lines'].append((surf, 0.0, line.strip()))
    elif keys.search(line):
        cur['lines'].append(('(no surface)', 0.0, line.strip()))
for e in episodes:
    print(f"## {e['label']}")
    if not e['lines']:
        print('   не найдено в трассе')
        continue
    seen = set()
    last = None
    for surf, rel, text in e['lines']:
        if (surf, text) in seen:
            continue
        seen.add((surf, text))
        if surf != last:
            print(f'   {surf}')
            last = surf
        print(f'      {text[:170]}')
