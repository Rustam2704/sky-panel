#!/usr/bin/env python3
"""Aim helper of the input scenarios: reads the panel's own `event=hit-table` / `event=scene` log lines and prints where to put a fake
pointer (global logical px; the bench panel sits at the output's origin, the output is at 0,0).

  hitaim.py areas  <panel.log> <output>   -> one line per mouse area: `<key> <centre x> <centre y>`
  hitaim.py blank  <panel.log> <output>   -> `<x> <y>` of a point on the bar that no mouse area contains (between items)
  hitaim.py strip  <panel.log> <output>   -> `<x> <y>` of the centre of the workspace strip's first cell (no mouse area: M-gap/workspace)
"""
import re
import sys


def last(log, event, output):
    found = None
    for line in open(log, errors="replace"):
        if f"sky-panel: event={event} " in line and f"output={output}" in line:
            found = line
    return found


def areas(line):
    m = re.search(r'areas="([^"]*)"', line)
    out = []
    for item in (m.group(1).split() if m else []):
        key, rect = item.split("=")
        x, y, w, h = (float(v) for v in rect.split(","))
        out.append((key, x, y, w, h))
    return out


def centres(line):
    return [(k, x + w / 2, y + h / 2) for k, x, y, w, h in areas(line)]


def blank(line):
    rects = areas(line)
    for x in range(40, 2000, 7):
        if not any(rx <= x < rx + rw for _, rx, _, rw, _ in rects):
            return (float(x), 22.0)
    return None


def strip(scene_line, dpr):
    m = re.search(r"cells=(\d+),(\d+),(\d+),(\d+)", scene_line)
    if not m:
        return None
    x0, y0, x1, y1 = (int(v) for v in m.groups())
    return ((x0 + x1) / 2 / dpr, (y0 + y1) / 2 / dpr)


if __name__ == "__main__":
    mode, log, output = sys.argv[1:4]
    hit = last(log, "hit-table", output)
    if hit is None:
        sys.exit("no hit-table line for " + output)
    if mode == "areas":
        for k, x, y in centres(hit):
            print(k, f"{x:.1f}", f"{y:.1f}")
    elif mode == "blank":
        p = blank(hit)
        print(*p) if p else sys.exit("no blank point")
    elif mode == "strip":
        scene = last(log, "scene", output)
        dpr = float(re.search(r"dpr=([\d.]+)", scene).group(1))
        p = strip(scene, dpr)
        print(f"{p[0]:.1f} {p[1]:.1f}") if p else sys.exit("no strip cells")
    else:
        sys.exit("mode?")
