#!/usr/bin/env python3
"""Dock-model check of the `dock` scenario (plan step 3.2): the rows of every panel's dock model (SKY_DUMP_DOCK, `tasks::dump_rows`)
against (a) an explicit expectation of the row sequence and (b) what the bench KWin says about the same windows.

  dockcheck.py compare <dock.json> <kwin-windows.json> --main Virtual-0 [--main OUTPUT ...] [--expect OUTPUT=SPEC ...] [--note text]

SPEC = rows separated by `|`:  L:<app>  launcher row,  S:<app>  startup row,  W:<app>:<title>  one window,  G:<app>:<title>,<title>  group
(titles in the group's order). A row may end with `!` and flags: `m` minimized (all windows for a group), `u` demanding attention (any).
(b): the titles of the window rows of a panel named by `--main` (repeatable: a panel without filterByScreen; since 08.11 the dock's
by_screen setting is off by default, so every panel) are the captions of every normal window of KWin; the titles on a COPY panel
(filterByScreen) are those whose output is that panel's. Prints one `OK ...` / `FAIL ...` line per check; exit 1 on any FAIL."""
import json
import sys


def describe(r):
    flags = ("m" if r["minimized"] else "") + ("u" if r["demanding"] else "")
    tail = "!" + flags if flags else ""
    if r["launcher"]:
        return f"L:{r['app_id']}{tail}"
    if r["startup"]:
        return f"S:{r['app_id']}{tail}"
    if r["group"]:
        return f"G:{r['app_id']}:{','.join(r['titles'])}{tail}"
    return f"W:{r['app_id']}:{r['titles'][0] if r['titles'] else ''}{tail}"


def main(argv):
    if len(argv) < 4 or argv[1] != "compare":
        print(__doc__)
        return 2
    dump = json.load(open(argv[2]))
    kwin = json.load(open(argv[3]))
    every_output = {argv[i + 1] for i, a in enumerate(argv) if a == "--main"}
    expects = {}
    for i, a in enumerate(argv):
        if a == "--expect":
            out, spec = argv[i + 1].split("=", 1)
            expects[out] = spec
    fails = 0

    def check(ok, label, detail=""):
        nonlocal fails
        print(("OK   " if ok else "FAIL ") + label + ("" if ok else f" :: {detail}"))
        fails += 0 if ok else 1

    panels = {p["output"]: p for p in dump["panels"]}
    normal = [w for w in kwin if w.get("normalWindow")]
    for out, spec in expects.items():
        p = panels.get(out)
        check(p is not None, f"{out}: a dock model exists", f"panels: {sorted(panels)}")
        if p is None:
            continue
        got = "|".join(describe(r) for r in p["rows"])
        check(got == spec, f"{out}: rows {spec}", f"model {got}")
    for out, p in panels.items():
        titles = sorted(t for r in p["rows"] if r["window"] for t in r["titles"])
        want = sorted(w["caption"] for w in normal if out in every_output or w["output"] == out)
        check(titles == want, f"{out}: window titles equal KWin's ({'all outputs' if out in every_output else 'own output only'}): {want}", f"model {titles}")
        idx = [r["index"] for r in p["rows"]]
        check(idx == list(range(len(idx))), f"{out}: row indexes are 0..n-1 in order", f"{idx}")
    return 1 if fails else 0


sys.exit(main(sys.argv))
