#!/usr/bin/env python3
"""retrycheck.py LOG-SLICE LABEL (review R-13, kickoff-host steps 6 / 6b): every output that answered no-screen / no-desktop in the slice of the
panel's log must have been reported by the KWin script (`kickoff-host-desktop-ready`) and then asked again (`status=added|present`).
Prints EMPTY_ANSWER lines for the answers the race produced (none = the panel was not early, nothing to retry), RETRY lines for the retries,
STUCK for an output left without a host. Exit 1 on STUCK."""
import re
import sys

state = {}
for line in open(sys.argv[1], encoding="utf-8", errors="replace"):
    m = re.search(r"event=kickoff-host output=(\S+) status=(\S+)", line)
    if m:
        out, status = m[1], m[2]
        if status in ("no-screen", "no-desktop"):
            state[out] = "asked-empty"
            print(f"EMPTY_ANSWER {sys.argv[2]} {out} {status}")
        elif state.get(out) == "ready":
            print(f"RETRY {sys.argv[2]} {out} {status} after desktop-ready")
            state[out] = "done"
        continue
    m = re.search(r"event=kickoff-host-desktop-ready output=(\S+)", line)
    if m and state.get(m[1]) == "asked-empty":
        state[m[1]] = "ready"
stuck = [f"{o}:{s}" for o, s in state.items() if s in ("asked-empty", "ready")]
if stuck:
    print("STUCK " + " ".join(stuck))
sys.exit(1 if stuck else 0)
