#!/usr/bin/env python3
"""Generator of the fixtures of tests/vector_text.rs: SVGs that contain only <text> (+ masks) and the premultiplied Qt reference of
each (QImageReader + setScaledSize: what the oracle's svgread probe does), byte for byte.
Usage: make.py [build dir]   (default: a temporary cmake build of ./harness; needs Qt6 Gui + Svg and the owner's fontconfig/fonts:
Consolas lives in ~/.local/share/fonts, the same machine the panel oracle was made on)
Output per case: <name>.svg, <name>.argb32p (little endian ARGB32_Premultiplied words, W x H), and manifest.json."""
import json, os, subprocess, sys, tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def build() -> Path:
    if len(sys.argv) > 1:
        return Path(sys.argv[1])
    out = Path(tempfile.mkdtemp(prefix="vector-text-harness-"))
    subprocess.run(["cmake", "-S", str(HERE / "harness"), "-B", str(out), "-DCMAKE_BUILD_TYPE=Release"], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["cmake", "--build", str(out)], check=True, stdout=subprocess.DEVNULL)
    return out


def svg(w, h, body, view_box=None, defs=""):
    vb = view_box or f"0 0 {w} {h}"
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="{vb}">{defs}{body}</svg>'


def text(s, x=28.0, y=14, anchor="middle", size=13, weight=700, fill="black", family="Consolas", extra=""):
    return f'<text x="{x}" y="{y}" text-anchor="{anchor}" font-family="{family}" font-size="{size}" font-weight="{weight}" fill="{fill}"{extra}>{s}</text>'


MASK = '<mask id="unlit" maskUnits="userSpaceOnUse" x="0" y="0" width="56" height="35"><rect width="56" height="35" fill="white"/><path d="M28.0 33.0 L8.5 21.8 A22.5 22.5 0 0 1 47.5 21.8 Z" fill="black"/></mask>'

cases = []  # (name, svg text, output w, h)


def add(name, doc, w, h):
    cases.append((name, doc, w, h))


# the wifi strings, three scales of the real pictures (52x30 at 1.0, the 1.0094 / 1.4038 viewBox maps of the oracle) and a non-uniform one
for label, s in [("m97", "-97"), ("dashes", "---"), ("m102", "-102"), ("dbm", "-47 dBm"), ("digits", "0123456789"), ("zero", "0"), ("p5", "+5")]:
    for sw, sh in [(52, 30), (53, 31), (73, 42), (52, 42), (104, 60)]:
        add(f"{label}_{sw}x{sh}", svg(52, 30, text(s), "2 3 52 30"), sw, sh)

# anchors and fractional coordinates
for anchor in ["start", "middle", "end"]:
    for fx, fy in [(28.0, 14), (28.3, 14.4), (27.75, 13.6), (10.5, 20.25), (0.0, 12.0)]:
        add(f"anchor_{anchor}_{fx}_{fy}", svg(56, 30, text("-97", x=fx, y=fy, anchor=anchor)), 56, 30)
        add(f"anchor_{anchor}_{fx}_{fy}_x14", svg(56, 30, text("-97", x=fx, y=fy, anchor=anchor)), 78, 42)

# sizes
for size in [7, 9, 10, 11, 12, 13, 14, 16, 20, 24, 30]:
    add(f"size_{size}", svg(60, 40, text("-47 dBm", x=30, y=26, size=size)), 60, 40)
    add(f"size_{size}_x15", svg(60, 40, text("-47 dBm", x=30, y=26, size=size)), 90, 60)

# weights and other faces
for weight in [400, 700]:
    add(f"weight_{weight}", svg(60, 30, text("-97 dBm", x=30, y=20, weight=weight)), 60, 30)
add("family_sans", svg(80, 30, text("Hello -97 dBm", x=40, y=20, family="sans-serif", weight=400)), 80, 30)
add("family_missing", svg(80, 30, text("Hello -97", x=40, y=20, family="No Such Font Family", weight=400)), 80, 30)
add("family_mono_regular", svg(80, 30, text("jpqy gQ.,;", x=40, y=20, family="Consolas", weight=400, size=15)), 80, 30)

# colours, opacity
for label, fill, extra in [("alpha", "#48daf9", ' fill-opacity="0.5"'), ("red", "#ff5f57", ""), ("yellow", "#febc2e", ' opacity="0.62"'), ("nofill", "none", "")]:
    add(f"colour_{label}", svg(56, 30, text("-97", fill=fill, extra=extra)), 56, 30)
    add(f"colour_{label}_x14", svg(56, 30, text("-97", fill=fill, extra=extra)), 78, 42)
add("group_opacity", svg(56, 30, '<g opacity="0.62">' + text("-97", fill="#48daf9") + "</g>"), 56, 30)
add("overlap", svg(56, 30, text("-97", fill="black") + text("-97", fill="#48daf9", x=28.4)), 56, 30)

# whitespace handling of draw_helper (tabs, newlines, runs of spaces, leading / trailing)
for label, s in [("lead", "   -97   "), ("runs", "-47    dBm"), ("nl", "-47\n  dBm"), ("tab", "-47\tdBm")]:
    add(f"space_{label}", svg(70, 30, text(s, x=35)), 70, 30)

# masks (the bounding rect of the text is what the mask code maps)
for label, s in [("m97", "-97"), ("dbm", "-47 dBm"), ("m102", "-102")]:
    for sw, sh in [(52, 30), (73, 42)]:
        body = text(s, fill="black") + text(s, fill="#48daf9", extra=' mask="url(#unlit)"')
        add(f"mask_{label}_{sw}x{sh}", svg(52, 30, body, "2 3 52 30", defs=MASK), sw, sh)

# a transform on the text and on its group
add("transform_translate", svg(60, 30, '<g transform="translate(3.3 2.7)">' + text("-97", x=20, y=14) + "</g>"), 60, 30)
add("transform_scale", svg(80, 50, '<g transform="scale(1.5 1.5)">' + text("-97", x=25, y=16) + "</g>"), 80, 50)
add("transform_scale_nonuniform", svg(80, 50, '<g transform="scale(1.5 1.2)">' + text("-97", x=25, y=16) + "</g>"), 80, 50)
add("transform_rotate", svg(80, 50, '<g transform="rotate(12 40 25)">' + text("-97", x=40, y=25) + "</g>"), 80, 50)
# (a glyph box above the cache limit, e.g. scale(6) of 13 px, makes Qt fill glyph paths: not ported, see test huge_text_is_reported_unsupported)
# (font-style is not parsed by svg.rs yet: FontSpec.italic is never set, so italic cases are not fixtures)
add("kerning_sans", svg(100, 30, text("AVATAR Test To 97", x=50, y=20, family="sans-serif", weight=400)), 100, 30)
add("kerning_sans_x14", svg(100, 30, text("AVATAR Test To 97", x=50, y=20, family="sans-serif", weight=400)), 140, 42)

if __name__ == "__main__":
    build_dir = build()
    probe = build_dir / "svgread"
    manifest = []
    for name, doc, w, h in cases:
        (HERE / f"{name}.svg").write_text(doc)
        raw = HERE / f"{name}.argb32p"
        png = Path(tempfile.gettempdir()) / "vector-text-probe.png"
        subprocess.run([str(probe), str(HERE / f"{name}.svg"), str(w), str(h), str(png), str(raw)], check=True, env=dict(os.environ, QT_QPA_PLATFORM="offscreen"))
        manifest.append({"name": name, "w": w, "h": h})
    (HERE / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")
    print(len(manifest), "cases")
