#!/usr/bin/env python3
"""dnd-source.py TITLE: a GTK 3 window (app_id rust-bench-drag) whose whole area is a drag source of one file URI (text/uri-list),
like a file icon dragged out of Dolphin. Prints `drag-begin` / `drag-end` / `drag-failed <result>` on stdout. Bench only (dock-dnd)."""
import sys

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

GLib.set_prgname("rust-bench-drag")
title = sys.argv[1] if len(sys.argv) > 1 else "rust-bench-drag"
win = Gtk.Window(title=title)
win.set_default_size(400, 300)
box = Gtk.EventBox()
box.add(Gtk.Label(label="drag me"))
box.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, [Gtk.TargetEntry.new("text/uri-list", 0, 0)], Gdk.DragAction.COPY)
box.connect("drag-data-get", lambda _w, _c, data, _i, _t: data.set_uris(["file:///etc/hostname"]))
box.connect("drag-begin", lambda *_: print("drag-begin", flush=True))
box.connect("drag-end", lambda *_: print("drag-end", flush=True))
box.connect("drag-failed", lambda _w, _c, result: print(f"drag-failed {result.value_nick}", flush=True) or False)
win.add(box)
win.connect("destroy", Gtk.main_quit)
win.show_all()
GLib.timeout_add_seconds(170, Gtk.main_quit)
Gtk.main()
