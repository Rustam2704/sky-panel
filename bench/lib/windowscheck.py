#!/usr/bin/env python3
"""Window-model check of the `windows` scenario (plan step 3.1): the panel's own model dump (SKY_DUMP_WINDOWS, `Model::dump`) against what the
bench KWin says about the same windows (`workspace.windowList()` printed as JSON by the scenario).

  windowscheck.py compare <dump.json> <kwin.json> [--expect-captions a,b,...] [--absent caption,...]

Every KWin window that is a normal window or a dialog and not skip-taskbar-by-role must appear in the dump with the same title, pid, the same
minimized / fullscreen / keep-above flags, the same screen and (size) geometry; the active flag follows `workspace.activeWindow`. The dump may
hold more rows than listed (windows KWin treats specially) but never fewer, and never a row with a title KWin does not have. Prints one
`OK ...` / `FAIL ...` line per check; exit 1 on any FAIL."""
import json
import sys


def load(path):
    with open(path) as f:
        return json.load(f)


def main(argv):
    if len(argv) < 4 or argv[1] != "compare":
        print(__doc__)
        return 2
    dump, kwin = load(argv[2]), load(argv[3])
    expect = absent = None
    for i, a in enumerate(argv):
        if a == "--expect-captions":
            expect = argv[i + 1].split(",")
        if a == "--absent":
            absent = argv[i + 1].split(",")
    rows = {w["title"]: w for w in dump["windows"]}
    fails = 0

    def check(ok, label, detail=""):
        nonlocal fails
        print(("OK   " if ok else "FAIL ") + label + ("" if ok else f" :: {detail}"))
        fails += 0 if ok else 1

    wanted = [w for w in kwin if w.get("normalWindow") or w.get("dialog")]
    for k in wanted:
        cap = k["caption"]
        if expect is not None and cap not in expect:
            continue
        r = rows.get(cap)
        check(r is not None, f"{cap}: in the model", f"titles in the model: {sorted(rows)}")
        if r is None:
            continue
        check(r["pid"] == k["pid"], f"{cap}: pid {k['pid']}", f"model {r['pid']}")
        check(r["app_id"] in (k.get("desktopFileName"), k.get("resourceClass"), k.get("resourceName")), f"{cap}: app_id {r['app_id']!r}",
              f"KWin desktopFileName={k.get('desktopFileName')!r} resourceClass={k.get('resourceClass')!r}")
        check(bool(r["minimized"]) == bool(k["minimized"]), f"{cap}: minimized={k['minimized']}", f"model {r['minimized']}")
        check(bool(r["fullscreen"]) == bool(k["fullScreen"]), f"{cap}: fullscreen={k['fullScreen']}", f"model {r['fullscreen']}")
        check(bool(r["keep_above"]) == bool(k["keepAbove"]), f"{cap}: keepAbove={k['keepAbove']}", f"model {r['keep_above']}")
        check(r["screen"] == k["output"], f"{cap}: screen {k['output']}", f"model {r['screen']}")
        check(bool(r["active"]) == bool(k["active"]), f"{cap}: active={k['active']}", f"model {r['active']}")
        g = r["geometry"]
        check(g[2] == k["width"] and g[3] == k["height"], f"{cap}: size {k['width']}x{k['height']}", f"model {g}")
        # the model's position is in global logical px as KWin's frame geometry
        check(abs(g[0] - k["x"]) <= 1 and abs(g[1] - k["y"]) <= 1, f"{cap}: position {k['x']},{k['y']}", f"model {g}")
    kw_titles = {k["caption"] for k in kwin}
    for t in rows:
        check(t in kw_titles, f"model row {t!r} exists in KWin", f"KWin captions: {sorted(kw_titles)}")
    for t in absent or []:
        check(t not in rows, f"{t}: gone from the model", "still present")
    if expect:
        for t in expect:
            check(t in rows, f"{t}: expected in the model", f"titles: {sorted(rows)}")
    return 1 if fails else 0


sys.exit(main(sys.argv))
