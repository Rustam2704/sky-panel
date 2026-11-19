#!/usr/bin/env python3
"""Merge a panel's event and Wayland wire logs by their shared u32 clock."""
import argparse
import re

MOD = 1 << 32
HALF = 1 << 31
STAMP = re.compile(r'^\[\s*(\d+)\.(\d{3})\]')


def stamp(line):
    match = STAMP.match(line)
    return int(match[1]) * 1000 + int(match[2]) if match else None


def distance(value, anchor):
    """Signed modular distance from anchor (runs are shorter than half a wrap)."""
    return (value - anchor + HALF) % MOD - HALF


def records(path, anchor):
    """Keep unstamped lines attached to the previous stamped line."""
    previous = None
    offset = 0
    current = None
    group = []
    with open(path, encoding='utf-8', errors='replace') as source:
        for line in source:
            value = stamp(line)
            if value is None:
                group.append(line)
                continue
            if current is not None:
                yield current, group
            elif group:
                yield float('-inf'), group
            if previous is None:
                offset = distance(value, anchor) - value
            elif previous - value > HALF:
                offset += MOD
            current = value + offset
            previous = value
            group = [line]
    if group:
        yield current if current is not None else float('-inf'), group


def merge(events_path, wire_path, after_us=None, before_us=None):
    """Yield lines in time order; wire wins ties and file order is preserved."""
    first = None
    for path in (wire_path, events_path):
        with open(path, encoding='utf-8', errors='replace') as source:
            first = next((s for line in source if (s := stamp(line)) is not None), None)
        if first is not None:
            break
    if first is None:
        first = 0
    cutoff = None if after_us is None else distance(int(after_us) % MOD, first)
    end = None if before_us is None else distance(int(before_us) % MOD, first)
    streams = [iter(records(path, first)) for path in (wire_path, events_path)]
    heads = [next(stream, None) for stream in streams]
    while any(head is not None for head in heads):
        index = 0 if heads[0] is not None and (heads[1] is None or heads[0][0] <= heads[1][0]) else 1
        time, lines = heads[index]
        if (cutoff is None or time >= cutoff) and (end is None or time < end):
            yield from lines
        heads[index] = next(streams[index], None)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('events')
    parser.add_argument('wire')
    parser.add_argument('--after-us', type=int)
    args = parser.parse_args()
    for item in merge(args.events, args.wire, after_us=args.after_us):
        print(item, end='')
