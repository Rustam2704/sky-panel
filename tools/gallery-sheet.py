#!/usr/bin/env python3 -I
"""Joins target/gallery/<stage>/*.png into sheet.png: a grid on #444, the file name above each picture.

Usage: python3 -I tools/gallery-sheet.py [stage] [columns]   (stage defaults to $GALLERY_STAGE or "before")
The pictures are made by `GALLERY_STAGE=<stage> cargo test --lib gallery -- --ignored`.
"""
import os
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

BACKGROUND = (0x44, 0x44, 0x44, 255)
GAP = 40
LABEL = 44


def font():
    for name in ("/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/noto/NotoSans-Regular.ttf"):
        if Path(name).exists():
            return ImageFont.truetype(name, 28)
    return ImageFont.load_default()


def main():
    stage = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("GALLERY_STAGE", "before")
    columns = int(sys.argv[2]) if len(sys.argv) > 2 else 6
    root = Path(__file__).resolve().parent.parent / "target" / "gallery" / stage
    names = sorted(p for p in root.glob("*.png") if p.name != "sheet.png")
    if not names:
        sys.exit(f"no pictures in {root}")
    pictures = [(p.stem, Image.open(p).convert("RGBA")) for p in names]
    rows = [pictures[i:i + columns] for i in range(0, len(pictures), columns)]
    widths = [max((r[c][1].width for r in rows if c < len(r)), default=0) for c in range(columns)]
    heights = [max(p.height for _, p in r) for r in rows]
    sheet = Image.new("RGBA", (sum(widths) + GAP * (columns + 1), sum(h + LABEL for h in heights) + GAP * (len(rows) + 1)), BACKGROUND)
    draw = ImageDraw.Draw(sheet)
    text = font()
    y = GAP
    for row, height in zip(rows, heights):
        x = GAP
        for (name, picture), width in zip(row, widths):
            draw.text((x, y), name, fill=(255, 255, 255, 255), font=text)
            sheet.alpha_composite(picture, (x, y + LABEL))
            x += width + GAP
        y += height + LABEL + GAP
    out = root / "sheet.png"
    sheet.convert("RGB").save(out)
    print(out, sheet.size)


main()
