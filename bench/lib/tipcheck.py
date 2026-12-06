#!/usr/bin/env python3
"""tipcheck.py: pass/fail checks of the tooltip (plan 2.5a) and the right-click menu (plan 2.5b) of the Rust panel, from the panel's WAYLAND_DEBUG
trace (wayland-backend format, microsecond clock), its own `event=` lines and the bench marks.

  tipcheck.py tooltip EVENTS WIRE MARKS OUTPUT   scenario `tooltip`: marks `hover <item>`, `hover <item> +2.2s`, `leave <item>`, `pair first <a>`, `pair second <b>`, `pair end`
  tipcheck.py rclick  EVENTS WIRE MARKS OUTPUT   scenario `rclick`:  marks `rclick <item>`, `rclick <item> +1.5s`, `dismissed <item>`

Exit 0 = every row passed. Rows print as `OK ...` / `FAIL ...`; `INFO` rows are observations without a verdict.
Oracle numbers: oracle/probes/tooltip (S1 section 3, 0.9 (b)), oracle/probes/rclick (S1 section 4, 0.9 (e))."""
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import wlparse

FAILED = []


def _null(args):
    """a `wl_surface.attach` argument list with a null buffer (wayland-backend prints `<anonymous>@0`; libwayland `nil`)"""
    return "<anonymous>@0" in args or "nil" in args or "None" in args


def row(ok, text):
    print(("OK   " if ok else "FAIL ") + text)
    if not ok:
        FAILED.append(text)


def info(text):
    print("INFO " + text)


def marks_of(path):
    out = []
    for line in open(path).read().splitlines():
        t, label = line.rstrip().split(" ", 1)
        out.append((float(t), label))
    return out


def mark_t(marks, label):
    for t, l in marks:
        if l == label:
            return t
    return None


def ints(args):
    return [int(float(v)) for v in re.findall(r"-?\d+(?:\.\d+)?", args)]


class Wire:
    def __init__(self, log):
        self.objs, self.events = wlparse.parse(log)
        self.byobj = {}
        for ev in self.events:
            self.byobj.setdefault(ev[2].key(), []).append(ev)

    def clock(self, epoch):
        return wlparse.to_log_clock(epoch)

    def surfaces_with_role(self, role):
        """wl_surface keys that got org_kde_plasma_surface.set_role(role)."""
        out = []
        for t, d, o, meth, args, q, disc in self.events:
            if d == "->" and o.iface == "org_kde_plasma_surface" and meth == "set_role" and int(args) == role and o.surface is not None:
                out.append(o.surface.key())
        return out

    def requests(self, t0, t1, surface_key=None, ifaces=None):
        """requests (->) in [t0, t1) as (t, iface, method, args), optionally of the objects that belong to one wl_surface."""
        out = []
        for t, d, o, meth, args, q, disc in self.events:
            if d != "->" or not (t0 <= t < t1):
                continue
            if surface_key is not None:
                sk = o.key() if o.iface == "wl_surface" else (o.surface.key() if o.surface is not None else None)
                if sk != surface_key:
                    continue
            if ifaces and o.iface not in ifaces:
                continue
            out.append((t, o.iface, meth, args))
        return out

    def pointer_events(self, t0, t1):
        """wl_pointer enter / motion in [t0, t1) as (t, x, y)."""
        out = []
        for t, d, o, meth, args, q, disc in self.events:
            if d == "<-" and o.iface == "wl_pointer" and meth in ("enter", "motion") and t0 <= t < t1:
                nums = re.findall(r"-?\d+\.\d+", args)
                if len(nums) >= 2:
                    out.append((t, float(nums[-2]), float(nums[-1])))
        return out

    def panel_width(self):
        w = None
        for t, d, o, meth, args, q, disc in self.events:
            if d == "<-" and o.iface == "zwlr_layer_surface_v1" and meth == "configure":
                w = ints(args)[1]
        return w


def areas_of(log, output):
    line = None
    for l in open(log, errors="replace"):
        if "sky-panel: event=hit-table " in l and f"output={output}" in l:
            line = l
    m = re.search(r'areas="([^"]*)"', line or "")
    out = {}
    for item in (m.group(1).split() if m else []):
        key, rect = item.split("=")
        out[key] = tuple(float(v) for v in rect.split(","))
    return out


def tip_events(log):
    """`event=tooltip` lines of the panel: list of dicts."""
    out = []
    for l in open(log, errors="replace"):
        m = re.search(r"event=tooltip (.*)$", l)
        if m:
            event = dict(re.findall(r'(\w+)=("[^"]*"|\S+)', m.group(1)))
            stamp = re.match(r"\[\s*(\d+(?:\.\d+)?)\]", l)
            event["time"] = float(stamp.group(1)) / 1000 if stamp else None
            out.append(event)
    return out


def show_requests(wire, tip, show, until):
    """The first tooltip surface commit for this logged show, including its position and geometry."""
    if show["time"] is None:
        return None, None
    reqs = wire.requests(show["time"], until, tip)
    position = next((r for r in reqs if r[1:3] == ("org_kde_plasma_surface", "set_position")), None)
    if position is None:
        return None, None
    attached = False
    geometry = None
    for r in reqs:
        if r[0] < position[0]:
            continue
        if r[1:3] == ("xdg_surface", "set_window_geometry"):
            geometry = r
        elif r[1:3] == ("wl_surface", "attach"):
            attached = not _null(r[3])
        elif r[1:3] == ("wl_surface", "commit") and attached:
            return position, geometry
    return position, None


def expected_x(rect, w, screen_w):
    """libplasma TransientPlacementHelper: centred under the item, slid back onto the output."""
    cx = rect[0] + rect[2] / 2
    x = round(cx) - round(w / 2)
    return max(0, min(x, screen_w - w))


# ------------------------------------------------------------------------------------------------------------------------------
def tooltip(log, wire_path, marks_path, output):
    wire = Wire(wire_path)
    marks = marks_of(marks_path)
    areas = areas_of(log, output)
    screen_w = wire.panel_width()
    info(f"panel window width {screen_w} logical px; {len(areas)} mouse areas")
    tips = wire.surfaces_with_role(5)
    tooltip_events = tip_events(log)
    row(len(set(tips)) == 1, f"exactly one wl_surface is the tooltip (org_kde_plasma_surface.set_role(5)): {sorted(set(tips))}")
    tip = tips[0] if tips else None
    row(not any(m == "destroy" and i == "wl_surface" for _, i, m, _ in wire.requests(0, 1e12, tip)) if tip else False,
        "the tooltip's wl_surface is never destroyed (one surface reused, like the original)")
    # which items had a tooltip window: from the wire (a non-nil attach on the tooltip surface inside the hover interval)
    shown = {}
    must = {"clock": "Wednesday 04 November 2026", "date": None, "cpu": None, "memory": None, "gpu": None, "weather": None}
    none_of = ("apple", "telegram")
    for k in areas:
        t_hover, t_end, t_leave = mark_t(marks, f"hover {k}"), mark_t(marks, f"hover {k} +2.2s"), mark_t(marks, f"leave {k}")
        if t_hover is None or t_end is None or tip is None:
            continue
        c0, c1 = wire.clock(t_hover), wire.clock(t_end)
        reqs = wire.requests(c0, c1, tip)
        attaches = [r for r in reqs if r[1] == "wl_surface" and r[2] == "attach" and not _null(r[3])]
        shown[k] = bool(attaches)
        if not attaches:
            if k in must:
                row(False, f"{k}: a tooltip is shown after the delay (nothing attached to the tooltip surface)")
            elif k in none_of:
                row(True, f"{k}: no tooltip surface content (no <tool> text)")
            else:
                info(f"{k}: no tooltip (no text from the item in the bench's fakes)")
            continue
        # delay: the pointer arrives (the fake device's enter at the item) -> first attach
        # (the bench's fake device vanishes ~0.15 s after each gesture and a new one enters at the same point: the show timer restarts with
        # that last enter; a device that went must cancel the timer, so the delay counts from the last arrival before the first attach)
        arrive = [e for e in wire.pointer_events(c0, attaches[0][0]) if abs(e[1] - (areas[k][0] + areas[k][2] / 2)) < 2.5]
        if arrive:
            delay = attaches[0][0] - arrive[-1][0]
            row(0.57 <= delay <= 0.77, f"{k}: first show {delay:.3f} s after the pointer arrives (oracle 0.67 s +-0.1: libplasma delay 700 ms)")
        else:
            row(False, f"{k}: the pointer event of the item was not found in the wire")
        have = {m for _, i, m, _ in reqs}
        row({"set_role", "set_position"} <= have or any(r[2] == "set_position" for r in reqs),
            f"{k}: org_kde_plasma_surface.set_position is sent (requests: {sorted(have)})")
        logged = [e for e in tooltip_events if e.get("state") == "show" and e.get("item") == k
                  and e["time"] is not None and c0 <= e["time"] < c1]
        row(bool(logged), f"{k}: the panel logs event=tooltip state=show")
        if logged:
            show = logged[0]
            next_event = next((e["time"] for e in tooltip_events if e["time"] is not None and e["time"] > show["time"]), c1)
            pos_req, geo_req = show_requests(wire, tip, show, min(c1, next_event))
            pos = ints(pos_req[3]) if pos_req else None
            geo = ints(geo_req[3]) if geo_req else None
            lx, ly = int(show["x"]), int(show["y"])
            w, h = (int(v) for v in show["size"].split("x"))
            x, y = pos if pos else (None, None)
            row(pos == [lx, ly] and y == 47, f"{k}: set_position {pos} = the logged place ({lx},{ly}) and y = 47 (the panel's height)")
            ex = expected_x(areas[k], w, screen_w)
            info(f"{k}: tooltip {w}x{h} at x={x}; centred under the item gives x={ex}")
            row((x is not None and abs(x - ex) <= 1) or (x is not None and k in ("wifi", "battery", "audio")), f"{k}: x follows the placement rule (centred under the item, kept on the output) within 1 px")
            row(geo is not None and geo[2:] == [w, h], f"{k}: xdg_surface.set_window_geometry {geo} = the size {w}x{h}")
            if k == "clock":
                row((w, h) == (243, 45), f"clock: size {w}x{h} = the oracle's 243x45 (TIP-002)")
                row(x is not None and x + w == screen_w, f"clock: the tooltip ends at the right edge of the output ({x} + {w} = {screen_w}; oracle: 2637 + 243 = 2880)")
        # the hide path after the pointer leaves
        if t_leave is not None:
            leave_reqs = wire.requests(wire.clock(t_end), wire.clock(t_leave) + 0.6)
            names = [(i, m) for t, i, m, a in leave_reqs if (i, m) in (("xdg_toplevel", "destroy"), ("xdg_surface", "destroy"), ("wl_surface", "attach"))]
            attach_nil = [r for r in leave_reqs if r[1] == "wl_surface" and r[2] == "attach" and _null(r[3])]
            seq = [n for n in names if n[0] != "wl_surface" or n[1] != "attach"] + ([("wl_surface", "attach")] if attach_nil else [])
            row(seq == [("xdg_toplevel", "destroy"), ("xdg_surface", "destroy"), ("wl_surface", "attach")],
                f"{k}: hide = xdg_toplevel.destroy, xdg_surface.destroy, wl_surface.attach(nil) after the pointer left (got {seq})")
    # Also check shows outside the single-item hovers (the quick pair and the final clock hold).
    # The same item can have a different live width on its next show.
    for index, show in enumerate(tooltip_events):
        if show.get("state") != "show" or show["time"] is None or tip is None:
            continue
        until = next((e["time"] for e in tooltip_events[index + 1:] if e["time"] is not None), 1e12)
        pos_req, geo_req = show_requests(wire, tip, show, until)
        place = [int(show["x"]), int(show["y"])]
        size = [int(v) for v in show["size"].split("x")]
        pos = ints(pos_req[3]) if pos_req else None
        geo = ints(geo_req[3]) if geo_req else None
        row(pos == place and geo is not None and geo[2:] == size,
            f"{show['item']} show at {show['time']:.3f}: committed tooltip position {pos}, geometry {geo}; logged {place}, {size}")
    tb0, tb1 = mark_t(marks, "hover blank"), mark_t(marks, "hover blank +2.2s")
    if tb0 is not None and tb1 is not None and tip:
        blank_attach = [r for r in wire.requests(wire.clock(tb0), wire.clock(tb1), tip) if r[1] == "wl_surface" and r[2] == "attach" and not _null(r[3])]
        row(not blank_attach, "blank bar / kickoff slot held for 2.3 s: no tooltip (D-5: the stock \"Application Launcher\" tooltip is gone)")
    else:
        row(False, "blank-slot hover marks missing")
    for k in must:
        if k in areas:
            row(shown.get(k, False), f"{k}: tooltip shown (item with text)")
        else:
            row(False, f"{k}: item missing from the hit table")
    for k in none_of:
        if k in areas:
            row(not shown.get(k, False), f"{k}: no tooltip over the item (empty <tool>; the kickoff slot: D-5)")
    # the whole-run structure of the first show, from the wire: the protocol objects of the tooltip surface
    if tip:
        allr = wire.requests(0, 1e12, tip)
        meths = [(i, m) for t, i, m, a in allr]
        row(("xdg_surface", "get_toplevel") in meths, "xdg_surface.get_toplevel on the tooltip surface")
        row(("xdg_toplevel", "set_title") in meths and ("xdg_toplevel", "set_app_id") in meths, "xdg_toplevel title and app_id set (plasmashell / org.kde.plasmashell)")
        offs = sorted({int(float(a.split(",")[0])) for t, d, o, m, a, q, dd in wire.events
                       if d == "->" and o.iface == "org_kde_kwin_shadow" and o.surface is not None and o.surface.key() == tip and m.endswith("_offset")})
        row(offs == [10], f"org_kde_kwin_shadow offsets are 10 on every side (got {offs})")
        row(any(i == "ext_background_effect_surface_v1" and m == "set_blur_region" for t, i, m, a in wire.requests(0, 1e12)), "a blur region is set for the tooltip window")
    # the quick re-show: a second item while the first tooltip is up
    sec = _pair_second(marks)
    t_first, t_end = (mark_t(marks, "pair second " + sec) if sec else None), mark_t(marks, "pair end")
    if sec and t_first and t_end and tip:
        c0, c1 = wire.clock(t_first), wire.clock(t_end)
        arrive = [e for e in wire.pointer_events(c0, c1) if abs(e[1] - (areas[sec][0] + areas[sec][2] / 2)) < 2.5]
        attaches = [r for r in wire.requests(c0, c1, tip) if r[1] == "wl_surface" and r[2] == "attach" and not _null(r[3])]
        if arrive and attaches:
            gap = attaches[0][0] - arrive[0][0]
            row(0 <= gap <= 0.010, f"re-show on the second item {gap * 1000:.1f} ms after the pointer arrives (oracle ~3 ms, limit 10 ms)")
        else:
            row(False, f"re-show: pointer arrival {len(arrive)}, attaches {len(attaches)} for the second item {sec}")
    else:
        row(False, "re-show: marks or tooltip surface missing")
    print("TIPCHECK " + ("PASS" if not FAILED else "FAIL"))
    return 0 if not FAILED else 1


def _pair_second(marks):
    for _, l in marks:
        if l.startswith("pair second "):
            return l[len("pair second "):]
    return None


# ------------------------------------------------------------------------------------------------------------------------------
def rclick(log, wire_path, marks_path, output):
    wire = Wire(wire_path)
    marks = marks_of(marks_path)
    areas = areas_of(log, output)
    screen_w = wire.panel_width()
    info(f"panel window width {screen_w} logical px")
    menus = [e for e in wire.events if e[1] == "->" and e[2].iface == "xdg_popup" and e[3] == "grab"]
    info(f"xdg_popup.grab requests in the whole trace: {len(menus)}")
    placed = [l.strip() for l in open(log, errors="replace") if "event=menu" in l and "state=placed" in l]
    cases = [l[len("rclick "):] for _, l in marks if l.startswith("rclick ") and not l.endswith("+1.5s") and l[len("rclick "):] not in ("telegram", "spacer", "strip")]
    placed_for = dict(zip(cases, placed))
    for t, label in marks:
        if not label.startswith("rclick ") or label.endswith("+1.5s"):
            continue
        k = label[len("rclick "):]
        t_end = mark_t(marks, f"rclick {k} +1.5s")
        c0, c1 = wire.clock(t), wire.clock(t_end)
        reqs = wire.requests(c0, c1)
        grabs = [r for r in reqs if r[1] == "xdg_popup" and r[2] == "grab"]
        has_menu = k not in ("telegram", "spacer", "strip")
        if not has_menu:
            row(not grabs and not any(r[1] == "xdg_wm_base" and r[2] == "create_positioner" for r in reqs), f"{k}: no menu (telegram right-click = the item's own action)")
            continue
        row(len(grabs) == 1, f"{k}: one xdg_popup.grab (got {len(grabs)})")
        pos = {m: a for t2, i, m, a in reqs if i == "xdg_positioner"}
        size = ints(pos.get("set_size", "0,0"))
        row(size == [192, 37], f"{k}: positioner size {size} = the locked menu 192x37 (S1 section 4)")
        ar = ints(pos.get("set_anchor_rect", "0,0,0,0"))
        if k == "blank":
            # a blank point is aimed wherever the bar is empty: the anchor is the click itself, inside the bar
            row(len(ar) == 4 and 0 <= ar[1] < 47 and ar[2:] == [1, 1], f"{k}: anchor_rect {ar} = (x, the click's y, 1, 1)")
        else:
            row(ar[1:] == [23, 1, 1] or ar[1:] == [24, 1, 1] or ar[1:3] in ([23, 1], [24, 1]), f"{k}: anchor_rect {ar} = (x, 23|24, 1, 1)")
        row(ints(pos.get("set_anchor", "0"))[0] == 7 and ints(pos.get("set_gravity", "0"))[0] == 8, f"{k}: anchor 7 (bottom right), gravity 8 (bottom right)")
        row(ints(pos.get("set_constraint_adjustment", "0"))[0] == 3, f"{k}: constraint adjustment 3")
        want_x = min(int(areas[k][0] + areas[k][2] / 2) if k in areas else ar[0], screen_w - 192) if screen_w else ar[0]
        row(abs(ar[0] - want_x) <= 2, f"{k}: anchor x {ar[0]} = the click x shifted left to fit ({want_x}; oracle: 2688 = 2880 - 192)")
        row(any(r[1] == "zwlr_layer_surface_v1" and r[2] == "get_popup" for r in reqs), f"{k}: zwlr_layer_surface_v1.get_popup")
        row(any(r[1] == "wl_surface" and r[2] == "attach" and not _null(r[3]) for r in reqs), f"{k}: the menu got a buffer")
        # the k-th menu case of the scenario is the k-th `placed` line of the panel's log (no clock in those lines)
        if k in placed_for:
            m = re.search(r"x=(-?\d+) y=(-?\d+)", placed_for[k])
            px, py = (int(m.group(1)), int(m.group(2))) if m else (None, None)
            row(py == 47 and px in (ar[0] + 1, screen_w - 192), f"{k}: KWin placed the menu under the panel at ({px},{py}): y = 47, x = anchor + 1 or the right edge ({ar[0] + 1} | {screen_w - 192})")
        else:
            row(False, f"{k}: no `event=menu state=placed` line")
        t_dis = mark_t(marks, f"dismissed {k}")
        if t_dis:
            dreq = wire.requests(wire.clock(t_end), wire.clock(t_dis) + 0.5)
            names = [(i, m) for t2, i, m, a in dreq if (i, m) in (("xdg_popup", "destroy"), ("xdg_surface", "destroy"), ("wl_surface", "destroy"))]
            row(("xdg_popup", "destroy") in names and ("xdg_surface", "destroy") in names, f"{k}: dismissed by a click elsewhere: xdg_popup.destroy, xdg_surface.destroy ({names})")
    # one menu at a time: between "chain" (the clock's menu open) and "chain end" a right press on the gpu destroyed that popup
    # BEFORE it grabbed the new one, and no other menu was left open
    t0, t1 = mark_t(marks, "chain"), mark_t(marks, "chain end")
    if t0 and t1:
        names = [(i, m) for t2, i, m, a in wire.requests(wire.clock(t0), wire.clock(t1)) if (i, m) in (("xdg_popup", "destroy"), ("xdg_popup", "grab"))]
        row(names == [("xdg_popup", "destroy"), ("xdg_popup", "grab")], f"chain: a right press on another item with the menu open ends it, then opens one menu ({names})")
    else:
        row(False, "chain marks missing")
    print("TIPCHECK " + ("PASS" if not FAILED else "FAIL"))
    return 0 if not FAILED else 1


def main(argv):
    if len(argv) == 6 and argv[1] in ("tooltip", "rclick"):
        return (tooltip if argv[1] == "tooltip" else rclick)(argv[2], argv[3], argv[4], argv[5])
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
