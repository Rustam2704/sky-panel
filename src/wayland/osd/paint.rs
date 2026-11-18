//! The picture of the layout badge (osd/hud.py:30-45 + sky-osd:76-94, numbers measured in OSD-0 tables A-C): a box with a 2 px
//! border of the layout's colour, radius 24, padding 20 / 32, the name in the panel font at 48 px with 4 px between the glyphs.
//! Everything is laid out in logical px and drawn under `Transform::from_scale(dpr, dpr)`.

use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Transform};

use crate::data::layout_osd::Look;
use crate::render::text::{Raster, TextEngine, TextStyle};

/// The logical geometry, measured once at dpr 1 (GTK measures once, sky-osd:76-80).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geom {
    pub label_w: f64,
    pub label_h: f64,
    pub baseline: f64,
    pub size: (u32, u32),
}

/// hud.py:39 `border-width`.
pub const BORDER: f64 = 2.0;
/// hud.py:39 `padding: 20px 32px`.
pub const PAD_X: f64 = 32.0;
pub const PAD_Y: f64 = 20.0;
/// hud.py:39 `border-radius` (the outer edge; the background's inner edge is 2 px less).
pub const RADIUS: f64 = 24.0;
/// hud.py:38 `font-size: 48px` (the CSS px size as it is).
pub const FONT_PX: f32 = 48.0;
/// hud.py:38 `letter-spacing`: Pango puts it only BETWEEN glyphs (OSD-0 A).
pub const LETTER_SPACING: f64 = 4.0;
/// hud.py:31: the border of a name without its own class.
pub const BORDER_ALPHA: f64 = 0.35;

/// The badge's text style at `dpr`.
pub fn style(family: &str, colour: [u8; 4], dpr: f64) -> TextStyle {
    TextStyle { family: family.to_string(), size_px: FONT_PX, colour, tabular_figures: false, bold: false, dpr, opacity: 1.0 }
}

fn width_with(engine: &mut TextEngine, style: &TextStyle, name: &str) -> f64 {
    let mut width = 0.0;
    let mut glyphs = 0u32;
    for c in name.chars() {
        width += engine.shape(&c.to_string(), style).width.round();
        glyphs += 1;
    }
    width + LETTER_SPACING * f64::from(glyphs.saturating_sub(1))
}

/// The label's text width: the sum of the per-glyph advances, each rounded to a whole px as Pango does under GTK 3 (OSD-0 A: the
/// old widths are exact sums, U 40 + A 35 + 4 = 79), + `LETTER_SPACING` * (glyphs - 1), at dpr 1.
pub fn text_width(engine: &mut TextEngine, family: &str, name: &str) -> f64 {
    width_with(engine, &style(family, [0, 0, 0, 255], 1.0), name)
}

/// The label is as wide as the widest of `names` (sky-osd:76-80); its height is the font's line box.
pub fn measure(engine: &mut TextEngine, family: &str, names: &[&str]) -> Geom {
    let st = style(family, [0, 0, 0, 255], 1.0);
    let label_w = names.iter().map(|n| width_with(engine, &st, n)).fold(0.0, f64::max).ceil();
    let probe = engine.shape("E", &st);
    let label_h = probe.height.ceil();
    let w = 2.0 * (BORDER + PAD_X) + label_w;
    let h = 2.0 * (BORDER + PAD_Y) + label_h;
    Geom { label_w, label_h, baseline: probe.baseline, size: (w as u32, h as u32) }
}

/// The device size of the picture: `ceil(logical * dpr)` (the rule of `Placement::buffer_size`).
pub fn device_size(geom: &Geom, dpr: f64) -> (u32, u32) {
    ((f64::from(geom.size.0) * dpr).ceil() as u32, (f64::from(geom.size.1) * dpr).ceil() as u32)
}

/// A closed rounded rectangle: lines between the corners, each corner the cubic Bezier arc cairo draws for GTK
/// (`k = 0.5522847 * r`).
fn rounded(pb: &mut PathBuilder, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let (x, y, w, h, r) = (x as f32, y as f32, w as f32, h as f32, r as f32);
    let k = 0.552_284_7 * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

fn path(f: impl FnOnce(&mut PathBuilder)) -> Option<Path> {
    let mut pb = PathBuilder::new();
    f(&mut pb);
    pb.finish()
}

fn solid(rgba: [u8; 4]) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    paint.anti_alias = true;
    paint
}

/// The straight picture WITHOUT the window opacity (the old PNGs are without it too); None when the pixmap cannot be made.
pub fn paint(engine: &mut TextEngine, family: &str, geom: &Geom, name: &str, look: Look, background: [u8; 3], dpr: f64) -> Option<Pixmap> {
    let (dw, dh) = device_size(geom, dpr);
    let mut pm = Pixmap::new(dw, dh)?;
    let (w, h) = (f64::from(geom.size.0), f64::from(geom.size.1));
    let t = Transform::from_scale(dpr as f32, dpr as f32);
    let inner = |pb: &mut PathBuilder| rounded(pb, BORDER, BORDER, w - 2.0 * BORDER, h - 2.0 * BORDER, RADIUS - BORDER);
    // the background inside the border only (OSD-0 B: no black under the faint border of "other")
    let back = path(inner)?;
    pm.fill_path(&back, &solid([background[0], background[1], background[2], 255]), FillRule::Winding, t, None);
    // the border ring: outer and inner edge in one even-odd path
    let ring = path(|pb| {
        rounded(pb, 0.0, 0.0, w, h, RADIUS);
        inner(pb);
    })?;
    pm.fill_path(&ring, &solid(look.border), FillRule::EvenOdd, t, None);
    // the name, glyph by glyph, centred in the label (GTK centres the layout in the label's width)
    let st = style(family, [look.text[0], look.text[1], look.text[2], 255], dpr);
    let mut x = BORDER + PAD_X + ((geom.label_w - text_width(engine, family, name)) / 2.0).floor();
    let y = BORDER + PAD_Y;
    for c in name.chars() {
        let run = engine.shape(&c.to_string(), &st);
        engine.draw(&mut pm, &run, &st, x, y, Raster::Freetype);
        x += run.width.round() + LETTER_SPACING;
    }
    Some(pm)
}
