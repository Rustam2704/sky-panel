//! The weather item (step 2.2f, inventory ITM-012 / ITX-006, D2-095..D2-147, D2-158..D2-176): the weather PNG of `bin/panel-weather`
//! drawn in-process.
//!
//! The original composed a 92 x 56 px picture (at scale 1.0) with cairo and fontTools and wrote it to `$XDG_RUNTIME_DIR/panel-weather.png`:
//! an opaque black canvas, the Meteocons-like 128 x 128 icon (RGB, black background) fitted by its INK box into a square slot of
//! `h_icon` px (`ink_box`: a pixel counts when one of its premultiplied B, G, R bytes is > 8) and centred in it, painted with
//! `paint_with_alpha(.5)` when the reading is stale, then the temperature as two tabular Consolas digits (sign by colour: warm
//! above zero, cold below, plain at zero, `muted` when stale or without data; `min(99, abs(temp))`, one digit right aligned), or,
//! without data, a 3 px dash.
//!
//! cairo's default filter (`GOOD`) scales an image down with a box filter: every destination pixel is the average of the source over
//! its footprint (`1/factor` px wide, centred on the pixel centre, fractional edges weighted by area, outside the image transparent).
//! [`draw_icon`] is that average (a probe against pycairo 1.29 / cairo 1.18.6 over four icons and the factors .5, .625, .375 and
//! .686 at a fractional offset differs by at most 1 of 255 per channel). The digits are the glyph outlines filled with tiny-skia's
//! anti-aliased non-zero fill, placed exactly as the original's `translate(text_x + i * digit_cell, baseline)` +
//! `scale(s, -s)` (fontTools' `CairoPen`).
//!
//! The picture is the PNG of the layout: `natural_picture` is its size (`ceil(text_x + 2 * digit_cell)` x `h_canvas`, `.png`: the
//! layout applies no item scale), drawn 1:1 at DPR 1.4 and scaled with Qt's own smooth scaler otherwise (`smooth: true`, the one smooth item).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::{Color, FillRule, IntRect, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Transform};

use super::clock::Placed;
use super::{Feed, Item};
use crate::data::date::Strings;
use crate::data::weather::{Snapshot, icon_file, tooltip};
use crate::layout::Picture;
use crate::render::vector::gpu::View;
use crate::render::frame::IRect;
use crate::render::glyphs::{OutlineFont, PathCmd, bounds};
use crate::settings::pyvalue::{Value, round_half_even};
use crate::theme::{Rgb, parse_hex};

/// `HEIGHT`: the canvas, `ICON_HEIGHT`: the icon's square slot, `NUMBER_PX`: the em of the digits (reference px at scale 1.0).
pub const HEIGHT: f64 = 56.0;
pub const ICON_HEIGHT: f64 = 48.0;
pub const NUMBER_PX: f64 = 34.0;
/// `DIGIT_CELL` / `DIGIT_TOP` of Consolas in font units over `unitsPerEm` (2048): the advance of every digit and the top of a digit's ink.
const CONSOLAS_CELL_UNITS: f64 = 1126.0;
const CONSOLAS_TOP_UNITS: f64 = 1325.0;
const CONSOLAS_EM: f64 = 2048.0;

/// `look("weather")` of `panel.json`: `scale`, `text_scale`, `font` (a file that exists).
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub scale: f64,
    pub text_scale: f64,
    pub font: Option<PathBuf>,
}

impl Look {
    pub const DEFAULT: Look = Look { scale: 1.0, text_scale: 1.0, font: None };

    /// From the `Value` `settings::look` returns. The original assigns `scale`, `text_scale` and the font in turn inside one `try`;
    /// a value that cannot be a float stops the sequence (the earlier ones are kept).
    pub fn from_look(look: &Value) -> Look {
        let mut out = Look::DEFAULT;
        let Some(scale) = look.get("scale").map_or(Some(1.0), |v| v.to_float().ok()) else { return out };
        out.scale = scale;
        let Some(text_scale) = look.get("text_scale").map_or(Some(1.0), |v| v.to_float().ok()) else { return out };
        out.text_scale = text_scale;
        if let Some(f) = look.get("font").filter(|f| f.truthy()).map(Value::py_str) {
            let p = PathBuf::from(f);
            if p.is_file() {
                out.font = Some(p);
            }
        }
        out
    }
}

/// The four theme colours the picture uses (`THEME["light"|"warning"|"text"|"muted"]` after `sky_theme`'s `look("weather")` override).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub light: Rgb,
    pub warning: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
}

impl Colors {
    /// From `look("weather")`: its `light` (replaced by the item's `color`), `warning`, `text`, `muted` tokens.
    pub fn from_look(look: &Value) -> Option<Colors> {
        let hex = |k: &str| look.get(k).and_then(Value::as_str).and_then(|s| parse_hex(s).ok());
        let light = look.get("color").filter(|c| c.truthy()).and_then(Value::as_str).and_then(|s| parse_hex(s).ok()).or_else(|| hex("light"))?;
        Some(Colors { light, warning: hex("warning")?, text: hex("text")?, muted: hex("muted")? })
    }

    /// `temperature_colour(temp, colour)` with `colour` = DIM when `dim`, else ACCENT (`light`).
    pub fn digits(&self, temp: Option<i64>, dim: bool) -> Rgb {
        let dim = dim || self.light == self.muted;
        match temp {
            None => self.muted,
            Some(_) if dim => self.muted,
            Some(t) if t > 0 => self.warning,
            Some(t) if t < 0 => self.light,
            Some(_) => self.text,
        }
    }
}

/// Where the weather PNGs live: `$SKY_DESKTOP_SHARE/weather`, else `~/.local/share/sky-desktop/weather`.
pub fn icons_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
        Some(s) => PathBuf::from(s),
        None => PathBuf::from(env("HOME").filter(|h| !h.is_empty())?).join(".local/share/sky-desktop"),
    };
    Some(share.join("weather"))
}

/// `NUMBER_FONT`: `~/.local/share/fonts/consola.ttf`, else `<share>/../fonts/consola.ttf` when that exists.
pub fn number_font(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let home = PathBuf::from(env("HOME").filter(|h| !h.is_empty())?);
    let installed = home.join(".local/share/fonts/consola.ttf");
    if installed.is_file() {
        return Some(installed);
    }
    let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
        Some(s) => PathBuf::from(s),
        None => home.join(".local/share/sky-desktop"),
    };
    let beside = share.parent().map(|p| p.join("fonts/consola.ttf")).filter(|p| p.is_file());
    Some(beside.unwrap_or(installed))
}

/// The geometry of one picture (`draw()` lines 295-325).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub h_canvas: u32,
    pub h_icon: u32,
    pub gap_inner: u32,
    pub num_px: f64,
    pub digit_cell: f64,
    pub digit_top: f64,
    /// `icon_width + gap_inner`
    pub text_x: f64,
    /// `ceil(text_x + 2 * digit_cell)`
    pub width: u32,
}

impl Metrics {
    /// `scale != 1.0` -> `int(round(x * scale))`, else x (the same at 1.0). `override_cell_top`: `(advance("0") / upem, ymax("0") / upem)` of
    /// an override font, else Consolas' fixed numbers.
    pub fn new(look: &Look, gap_inner: i64, override_cell_top: Option<(f64, f64)>) -> Metrics {
        let r = |x: f64| round_half_even(x * look.scale).max(1.0) as u32;
        let h_canvas = r(HEIGHT);
        let h_icon = r(ICON_HEIGHT);
        let gap = round_half_even(gap_inner as f64 * look.scale).max(0.0) as u32;
        let num_px = NUMBER_PX * look.scale * look.text_scale;
        let (cell, top) = override_cell_top.unwrap_or((CONSOLAS_CELL_UNITS / CONSOLAS_EM, CONSOLAS_TOP_UNITS / CONSOLAS_EM));
        let (digit_cell, digit_top) = (cell * num_px, top * num_px);
        let text_x = f64::from(h_icon + gap);
        Metrics { h_canvas, h_icon, gap_inner: gap, num_px, digit_cell, digit_top, text_x, width: (text_x + 2.0 * digit_cell).ceil().max(1.0) as u32 }
    }

    /// The picture the layout measures (`<size>` = the PNG's header).
    pub fn picture(&self) -> Picture {
        Picture { w: f64::from(self.width), h: f64::from(self.h_canvas), svg: false }
    }
}

/// An icon PNG with its ink box.
pub struct Icon {
    pm: Pixmap,
    /// `(x0, y0, x1, y1)` of `ink_box`
    pub ink: (i32, i32, i32, i32),
}

/// `ink_box(source)`: the bounding box of the pixels whose first three (premultiplied) bytes are not all <= 8; the whole image when none.
pub fn ink_box(pm: &Pixmap) -> (i32, i32, i32, i32) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for (i, p) in pm.pixels().iter().enumerate() {
        if p.red() > 8 || p.green() > 8 || p.blue() > 8 {
            let (x, y) = ((i as i32) % w, (i as i32) / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    if x1 == i32::MIN { (0, 0, w, h) } else { (x0, y0, x1, y1) }
}

impl Icon {
    pub fn pixmap(&self) -> &Pixmap { &self.pm }
    pub fn load(path: &Path) -> Option<Icon> {
        Self::load_at(path, 48)
    }

    fn load_at(path: &Path, device_slot: u32) -> Option<Icon> {
        let source = crate::render::icons::picture_source(path)?;
        let pm = if source.extension().and_then(|s| s.to_str()) == Some("svg") {
            crate::render::icons::rasterize_svg_file(&source, device_slot, device_slot)?
        } else {
            Pixmap::load_png(source).ok()?
        };
        let ink = ink_box(&pm);
        Some(Icon { pm, ink })
    }
}

/// `ctx.translate(tx, ty); ctx.scale(f, f); set_source_surface(icon); paint_with_alpha(alpha)` over the opaque black `canvas`, cairo's
/// box filter: each pixel = the area-weighted mean of the premultiplied source over its footprint in source space, times `alpha`.
pub fn draw_icon(canvas: &mut Pixmap, icon: &Pixmap, factor: f64, tx: f64, ty: f64, alpha: f64) {
    let (sw, sh) = (icon.width() as i64, icon.height() as i64);
    let span = 1.0 / factor;
    let (cw, ch) = (canvas.width() as i64, canvas.height() as i64);
    let (dx0, dx1) = ((tx.floor() as i64).max(0), (((tx + sw as f64 * factor).ceil()) as i64).min(cw));
    let (dy0, dy1) = ((ty.floor() as i64).max(0), (((ty + sh as f64 * factor).ceil()) as i64).min(ch));
    let src = icon.pixels();
    let width = canvas.width() as usize;
    let dst = canvas.pixels_mut();
    for y in dy0..dy1 {
        let (sy0, sy1) = ((y as f64 - ty) / factor, (y as f64 + 1.0 - ty) / factor);
        for x in dx0..dx1 {
            let (sx0, sx1) = ((x as f64 - tx) / factor, (x as f64 + 1.0 - tx) / factor);
            let mut acc = [0.0f64; 3];
            for j in (sy0.floor() as i64).max(0)..(sy1.ceil() as i64).min(sh) {
                let wy = sy1.min((j + 1) as f64) - sy0.max(j as f64);
                if wy <= 0.0 {
                    continue;
                }
                for i in (sx0.floor() as i64).max(0)..(sx1.ceil() as i64).min(sw) {
                    let wx = sx1.min((i + 1) as f64) - sx0.max(i as f64);
                    if wx <= 0.0 {
                        continue;
                    }
                    let p = src[(j * sw + i) as usize];
                    let wgt = wx * wy;
                    acc[0] += f64::from(p.red()) * wgt;
                    acc[1] += f64::from(p.green()) * wgt;
                    acc[2] += f64::from(p.blue()) * wgt;
                }
            }
            let c = |v: f64| ((v / (span * span)) * alpha + 0.5).floor().clamp(0.0, 255.0) as u8;
            dst[y as usize * width + x as usize] = tiny_skia::PremultipliedColorU8::from_rgba(c(acc[0]), c(acc[1]), c(acc[2]), 255).unwrap_or(dst[y as usize * width + x as usize]);
        }
    }
}

/// The digits' outline of one character as a tiny-skia path in font units (y up).
fn glyph_path(cmds: &[PathCmd]) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    for c in cmds {
        match *c {
            PathCmd::Move(x, y) => pb.move_to(x as f32, y as f32),
            PathCmd::Line(x, y) => pb.line_to(x as f32, y as f32),
            PathCmd::Quad(x1, y1, x, y) => pb.quad_to(x1 as f32, y1 as f32, x as f32, y as f32),
            PathCmd::Cubic(x1, y1, x2, y2, x, y) => pb.cubic_to(x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32),
            PathCmd::Close => pb.close(),
        }
    }
    pb.finish()
}

/// What the picture shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub code: Option<i64>,
    pub temp: Option<i64>,
    pub is_day: bool,
    pub dim: bool,
}

impl Shown {
    /// `draw(None, None, DIM)`
    pub const NO_DATA: Shown = Shown { code: None, temp: None, is_day: true, dim: true };

    pub fn of(snap: &Snapshot) -> Shown {
        match &snap.reading {
            Some(r) => Shown { code: Some(r.code), temp: Some(r.temp), is_day: r.is_day, dim: snap.stale },
            None => Shown::NO_DATA,
        }
    }
}

/// Everything `draw()` needs, loaded once: the icons directory, the digits' font, the metrics and the colours.
type WeatherIconCache = HashMap<(String, u32), Option<Rc<Icon>>>;

pub struct WeatherArt {
    dir: PathBuf,
    metrics: Metrics,
    colors: Colors,
    font: RefCell<OutlineFont>,
    icons: RefCell<WeatherIconCache>,
}

impl WeatherArt {
    /// The digits' font: the override of `look`, else the default Consolas file. A font that does not open or cannot draw every digit
    /// (an icon font, a font of colour pictures) is skipped for the next candidate (the original raises and draws nothing: deviation
    /// M-2.2f-7). `None` when no candidate is left.
    pub fn new(look: &Look, colors: Colors, gap_inner: i64, icons: &Path, default_font: &Path) -> Option<WeatherArt> {
        let mut candidates: Vec<(&Path, bool)> = Vec::new();
        if let Some(f) = &look.font {
            candidates.push((f, true));
        }
        candidates.push((default_font, false));
        for (path, is_override) in candidates {
            let Ok(mut font) = OutlineFont::open(path) else { continue };
            if !('1'..='9').all(|digit| font.y_bounds_of(digit).is_some()) {
                continue;
            }
            let Some((zero, (.., top))) = font.glyph('0').and_then(|g| bounds(&g.path).map(|b| (g, b))) else { continue };
            let upem = f64::from(font.units_per_em());
            let cell_top = is_override.then(|| (f64::from(zero.advance) / upem, top / upem));
            return Some(WeatherArt { dir: icons.to_path_buf(), metrics: Metrics::new(look, gap_inner, cell_top), colors, font: RefCell::new(font), icons: RefCell::new(HashMap::new()) });
        }
        None
    }

    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    fn icon(&self, name: &str, device_slot: u32) -> Option<Rc<Icon>> {
        let key = (name.to_string(), device_slot);
        if let Some(i) = self.icons.borrow().get(&key) {
            return i.clone();
        }
        // a picture that could not be read is not remembered: the file may be there at the next reading
        let icon = Rc::new(Icon::load_at(&self.dir.join(name), device_slot)?);
        self.icons.borrow_mut().insert(key, Some(Rc::clone(&icon)));
        Some(icon)
    }

    /// `draw(code, temp, colour, is_day)`: the picture at the PNG's own size (opaque, premultiplied = straight).
    pub fn render(&self, shown: &Shown) -> Option<Pixmap> {
        self.render_at(shown, self.metrics.width, self.metrics.h_canvas)
    }

    /// Compose the icon and digits at the output's device size from their original sources.
    pub fn render_at(&self, shown: &Shown, width: u32, height: u32) -> Option<Pixmap> {
        let m = &self.metrics;
        let (sx, sy) = (f64::from(width) / f64::from(m.width), f64::from(height) / f64::from(m.h_canvas));
        let device_slot = (f64::from(m.h_icon) * sy).round().max(1.0) as u32;
        let icon = self.icon(&icon_file(shown.code, shown.is_day), device_slot)?;
        let mut canvas = Pixmap::new(width, height)?;
        canvas.fill(Color::BLACK);
        let (x0, y0, x1, y1) = icon.ink;
        let (ink_w, ink_h) = (f64::from(x1 - x0), f64::from(y1 - y0));
        let h_icon = f64::from(m.h_icon);
        let factor = h_icon / ink_h.max(ink_w);
        let tx = (h_icon - ink_w * factor) / 2.0 - f64::from(x0) * factor;
        let ty = (f64::from(m.h_canvas) - h_icon) / 2.0 + (h_icon - ink_h * factor) / 2.0 - f64::from(y0) * factor;
        draw_icon(&mut canvas, &icon.pm, factor * sy, tx * sx, ty * sy, if shown.dim { 0.5 } else { 1.0 });
        let Rgb(r, g, b) = self.colors.digits(shown.temp, shown.dim);
        let mut paint = Paint::default();
        paint.set_color_rgba8(r, g, b, 255);
        paint.anti_alias = true;
        let baseline = (f64::from(m.h_canvas) + m.digit_top) / 2.0 - 0.5;
        match shown.temp {
            None => {
                let rect = Rect::from_xywh(((m.text_x + m.digit_cell + 1.0) * sx) as f32, ((baseline - m.digit_top / 2.0 - 1.5) * sy) as f32, ((m.digit_cell - 2.0) * sx) as f32, (3.0 * sy) as f32)?;
                canvas.fill_rect(rect, &paint, Transform::identity(), None);
            }
            Some(t) => {
                let number = t.unsigned_abs().min(99).to_string();
                let mut font = self.font.borrow_mut();
                let scale = (m.num_px / f64::from(font.units_per_em())) as f32;
                let first = 2 - number.len() as i64;
                for (i, digit) in number.chars().enumerate() {
                    let Some(path) = font.glyph(digit).and_then(|g| glyph_path(&g.path)) else { continue };
                    let x = m.text_x + (first + i as i64) as f64 * m.digit_cell;
                    canvas.fill_path(&path, &paint, FillRule::Winding, Transform::from_row(scale * sx as f32, 0.0, 0.0, -scale * sy as f32, (x * sx) as f32, (baseline * sy) as f32), None);
                }
            }
        }
        Some(canvas)
    }
}

/// `QImage::scaled(dw, dh, Qt::IgnoreAspectRatio, Qt::SmoothTransformation)`, which is what Qt Quick's `Image` does to a PNG when
/// `sourceSize` is set (`QQuickPixmapReader` -> `QImageReader::setScaledSize`; the PNG handler has no `ScaledSize`, so
/// `QImageReader::read` calls `image->scaled(scaledSize, IgnoreAspectRatio, SmoothTransformation)`, qimagereader.cpp:1239-1241):
/// `qSmoothScaleImage` of qtbase/src/gui/painting/qimagescale.cpp (Imlib2's smooth scaler: area averaging when a side shrinks, bilinear
/// when it grows), the ARGB variant (`qt_qimageScaleAARGBA*`) on premultiplied pixels. The same arithmetic as the SSE4.1 build
/// (`qimagescale_sse4.cpp`): 14-bit weights, `>> 4` before the vertical weights, 32-bit wrap-around sums.
mod qtscale {
    use tiny_skia::{Pixmap, PremultipliedColorU8};

    type Px = [u32; 4];

    /// `qimageCalcXPoints` / the row index of `qimageCalcYPoints`.
    fn points(sw: i64, dw: i64) -> Vec<usize> {
        let up = dw >= sw;
        let mut val: i64 = if up { 0x8000 * sw / dw - 0x8000 } else { 0 };
        let inc = (sw << 16) / dw;
        (0..dw)
            .map(|_| {
                let p = (val >> 16).max(0) as usize;
                val += inc;
                p
            })
            .collect()
    }

    /// `qimageCalcApoints`
    fn apoints(s: i64, d: i64, up: bool) -> Vec<i64> {
        let inc = (s << 16) / d;
        let mut out = Vec::with_capacity(d as usize);
        if up {
            let mut val: i64 = 0x8000 * s / d - 0x8000;
            for _ in 0..d {
                let pos = val >> 16;
                out.push(if pos < 0 || pos >= s - 1 { 0 } else { (val >> 8) & 0xff });
                val += inc;
            }
        } else {
            let mut val: i64 = 0;
            let cp = ((d << 14) + s - 1) / s;
            for _ in 0..d {
                let ap = ((0x10000 - (val & 0xffff)) * cp) >> 16;
                out.push(ap | (cp << 16));
                val += inc;
            }
        }
        out
    }

    /// `qt_qimageScaleAARGBA_helper`: the weighted sum of `1 << 14` of weight along one axis.
    fn helper(src: &[Px], mut pos: usize, xyap: i64, cxy: i64, step: usize) -> [i64; 4] {
        let mut acc = [0i64; 4];
        let add = |acc: &mut [i64; 4], p: &Px, w: i64| {
            for c in 0..4 {
                acc[c] += i64::from(p[c]) * w;
            }
        };
        add(&mut acc, &src[pos], xyap);
        let mut j = (1 << 14) - xyap;
        while j > cxy {
            pos += step;
            add(&mut acc, &src[pos], cxy);
            j -= cxy;
        }
        pos += step;
        add(&mut acc, &src[pos], j);
        acc
    }

    fn lerp256(x: &Px, a: i64, y: &Px, b: i64) -> Px {
        let mut o = [0u32; 4];
        for c in 0..4 {
            o[c] = ((i64::from(x[c]) * a + i64::from(y[c]) * b) >> 8) as u32 & 0xff;
        }
        o
    }

    /// `interpolate_4_pixels`: vertical first, then horizontal, each `>> 8`.
    fn lerp4(tl: &Px, tr: &Px, bl: &Px, br: &Px, dx: i64, dy: i64) -> Px {
        let left = lerp256(tl, 256 - dy, bl, dy);
        let right = lerp256(tr, 256 - dy, br, dy);
        lerp256(&left, 256 - dx, &right, dx)
    }

    pub fn scale(src: &Pixmap, dw: u32, dh: u32) -> Option<Pixmap> {
        let (w, h) = (src.width() as usize, src.height() as usize);
        if dw == 0 || dh == 0 {
            return None;
        }
        let px: Vec<Px> = src.pixels().iter().map(|p| [u32::from(p.red()), u32::from(p.green()), u32::from(p.blue()), u32::from(p.alpha())]).collect();
        let (sw, sh, dwi, dhi) = (w as i64, h as i64, i64::from(dw), i64::from(dh));
        let (xup, yup) = (dwi >= sw, dhi >= sh);
        let xpoints = points(sw, dwi);
        let ypoints: Vec<usize> = points(sh, dhi).into_iter().map(|r| r * w).collect();
        let xap = apoints(sw, dwi, xup);
        let yap = apoints(sh, dhi, yup);
        let mut out = Pixmap::new(dw, dh)?;
        let dst = out.pixels_mut();
        for y in 0..dh as usize {
            for x in 0..dw as usize {
                let sptr = ypoints[y] + xpoints[x];
                let o: Px = match (xup, yup) {
                    (true, true) => {
                        let (xa, ya) = (xap[x], yap[y]);
                        if ya > 0 {
                            if xa > 0 {
                                lerp4(&px[sptr], &px[sptr + 1], &px[sptr + w], &px[sptr + w + 1], xa, ya)
                            } else {
                                lerp256(&px[sptr], 256 - ya, &px[sptr + w], ya)
                            }
                        } else if xa > 0 {
                            lerp256(&px[sptr], 256 - xa, &px[sptr + 1], xa)
                        } else {
                            px[sptr]
                        }
                    }
                    (true, false) => {
                        let (cy, ya) = (yap[y] >> 16, yap[y] & 0xffff);
                        let mut v = helper(&px, sptr, ya, cy, w);
                        let xa = xap[x];
                        if xa > 0 {
                            let r = helper(&px, sptr + 1, ya, cy, w);
                            for c in 0..4 {
                                v[c] = (v[c] * (256 - xa) + r[c] * xa) >> 8;
                            }
                        }
                        [(v[0] >> 14) as u32 & 0xff, (v[1] >> 14) as u32 & 0xff, (v[2] >> 14) as u32 & 0xff, (v[3] >> 14) as u32 & 0xff]
                    }
                    (false, true) => {
                        let (cx, xa) = (xap[x] >> 16, xap[x] & 0xffff);
                        let mut v = helper(&px, sptr, xa, cx, 1);
                        let ya = yap[y];
                        if ya > 0 {
                            let r = helper(&px, sptr + w, xa, cx, 1);
                            for c in 0..4 {
                                v[c] = (v[c] * (256 - ya) + r[c] * ya) >> 8;
                            }
                        }
                        [(v[0] >> 14) as u32 & 0xff, (v[1] >> 14) as u32 & 0xff, (v[2] >> 14) as u32 & 0xff, (v[3] >> 14) as u32 & 0xff]
                    }
                    (false, false) => {
                        let (cy, ya) = ((yap[y] >> 16), (yap[y] & 0xffff));
                        let (cx, xa) = ((xap[x] >> 16), (xap[x] & 0xffff));
                        // 32-bit wrap-around sums, logical shift: the SSE4.1 path (`_mm_mullo_epi32`, `_mm_srli_epi32`)
                        let row = |pos: usize| -> [u32; 4] {
                            let v = helper(&px, pos, xa, cx, 1);
                            [(v[0] >> 4) as u32, (v[1] >> 4) as u32, (v[2] >> 4) as u32, (v[3] >> 4) as u32]
                        };
                        let mut pos = sptr;
                        let mut acc = row(pos).map(|v| v.wrapping_mul(ya as u32));
                        let mut j = (1i64 << 14) - ya;
                        while j > cy {
                            pos += w;
                            let r = row(pos);
                            for c in 0..4 {
                                acc[c] = acc[c].wrapping_add(r[c].wrapping_mul(cy as u32));
                            }
                            j -= cy;
                        }
                        pos += w;
                        let r = row(pos);
                        for c in 0..4 {
                            acc[c] = acc[c].wrapping_add(r[c].wrapping_mul(j as u32));
                        }
                        acc.map(|v| (v >> 24).min(255))
                    }
                };
                dst[y * dw as usize + x] = PremultipliedColorU8::from_rgba(o[0] as u8, o[1] as u8, o[2] as u8, o[3] as u8).unwrap_or(dst[y * dw as usize + x]);
            }
        }
        Some(out)
    }
}

/// `QQuickImageProviderWithOptions::loadSize` for a raster format without `preserveAspectRatio` (qquickimageprovider.cpp:666-705): a
/// side that the request makes SMALLER yields a ratio, the smaller of the two wins, the size is the original times that ratio
/// (`qRound`); a request that is not smaller anywhere does not scale (the GPU/renderer scales up later).
fn load_size(orig: (u32, u32), req: (u32, u32)) -> Option<(u32, u32)> {
    let mut ratio = 0.0f64;
    if req.0 > 0 && req.0 < orig.0 {
        ratio = f64::from(req.0) / f64::from(orig.0);
    }
    if req.1 > 0 && req.1 < orig.1 {
        let hr = f64::from(req.1) / f64::from(orig.1);
        if ratio == 0.0 || hr < ratio {
            ratio = hr;
        }
    }
    (ratio > 0.0).then(|| ((f64::from(orig.0) * ratio).round() as u32, (f64::from(orig.1) * ratio).round() as u32))
}

/// What Qt Quick does with the weather PNG at output scale `dpr` (indicator main.qml:540-586: `Image { width: naturalWidth / 1.4;
/// height: naturalHeight / 1.4; sourceSize: round(logical * dpr); smooth: true; fillMode: Stretch }`), two stages, each from the Qt
/// source: (1) the pixmap reader loads the PNG at `loadSize(...)` with `QImage::scaled(IgnoreAspectRatio, SmoothTransformation)`
/// (qimagereader.cpp:1239-1241 -> [`qtscale`]) when the request is smaller than the file (the texture); (2) the GPU scene graph draws
/// the texture as one quad with bilinear filtering (`vector::gpu::draw_texture`, called by the item with the node's real origin).
pub fn texture(src: &Pixmap, logical_w: f64, logical_h: f64, dpr: f64) -> Option<Pixmap> {
    let (dw, dh) = (((logical_w * dpr).round() as u32).max(1), ((logical_h * dpr).round() as u32).max(1));
    Some(match load_size((src.width(), src.height()), (dw, dh)) {
        Some(s) if s != (src.width(), src.height()) => qtscale::scale(src, s.0, s.1)?,
        _ => src.clone(),
    })
}

/// The same two stages on the SOFTWARE scene graph at the window origin (the 0.6 oracle's setting, kept for `tests/weather_fixtures.rs`):
/// the quad of `texture` is drawn into the item's FRACTIONAL device rectangle with tiny-skia's bilinear sampler. A probe against the 0.6
/// oracle pictures at DPR 1.0 (4 sizes, 15 pictures): at most 3 grey levels apart. The panel itself runs on the GPU path (`WeatherItem`).
pub fn device_picture(src: &Pixmap, logical_w: f64, logical_h: f64, dpr: f64) -> Option<Pixmap> {
    let (fw, fh) = (logical_w * dpr, logical_h * dpr);
    let (dw, dh) = ((fw.round() as u32).max(1), (fh.round() as u32).max(1));
    let texture = texture(src, logical_w, logical_h, dpr)?;
    let (sx, sy) = (fw / f64::from(texture.width()), fh / f64::from(texture.height()));
    if (texture.width(), texture.height()) == (dw, dh) && (sx - 1.0).abs() < 1e-3 && (sy - 1.0).abs() < 1e-3 {
        return Some(texture);
    }
    let mut out = Pixmap::new(dw, dh)?;
    let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
    out.draw_pixmap(0, 0, texture.as_ref(), &paint, Transform::from_scale(sx as f32, sy as f32), None);
    Some(out)
}

/// The item in the panel: an indicator (click = menu `weather`, step 2.4a; tooltip step 2.5a).
pub struct WeatherItem {
    art: Option<Rc<WeatherArt>>,
    dpr: f64,
    /// logical size of the picture (layout `Slot.picture`)
    logical: (f64, f64),
    /// the node of the picture in the panel window and the window (`vector::gpu`)
    origin: (f64, f64),
    view: View,
    /// device rectangle of the drawn picture
    shown_at: IRect,
    bounds: IRect,
    snapshot: Snapshot,
    shown: Shown,
    drawn: Option<Pixmap>,
    lit: bool,
    pub paints: u32,
    strings: Option<RefCell<Strings>>,
    lang: &'static str,
}

impl WeatherItem {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`: the PNG size / 1.4); `art`: `None` when the
    /// icons or the font could not be loaded (the original then draws nothing).
    pub fn new(picture: impl Into<Placed>, dpr: f64, art: Option<Rc<WeatherArt>>) -> WeatherItem {
        let placed: Placed = picture.into();
        let picture = placed.picture;
        let (view, origin) = (placed.view_at(dpr), placed.node);
        let (x0, y0, x1, y1) = crate::render::vector::picture_rect((picture.w, picture.h), origin, &view).unwrap_or_else(|| {
            let (x, y) = ((picture.x * dpr).round() as i32, (picture.y * dpr).round() as i32);
            (x, y, x + ((picture.w * dpr).round() as i32).max(1), y + ((picture.h * dpr).round() as i32).max(1))
        });
        let env = crate::data::clock::process_env;
        let lang = crate::data::date::lang_of(crate::data::date::read_lang(&env).as_deref());
        let strings = crate::data::clock::share_dir(&env).map(|d| {
            let mut s = Strings::new(&d.join("strings"));
            let _ = s.t(lang, "weather.tip.credit", &[]);
            let _ = s.t("en", "weather.tip.credit", &[]);
            RefCell::new(s)
        });
        let mut item = WeatherItem {
            art,
            dpr,
            logical: (picture.w, picture.h),
            origin,
            view,
            shown_at: IRect::new(x0, y0, x1, y1),
            bounds: IRect::covering(picture.x, picture.y, picture.w, picture.h, dpr).union(IRect::new(x0, y0, x1, y1)),
            snapshot: Snapshot::EMPTY,
            shown: Shown::NO_DATA,
            drawn: None,
            lit: false,
            paints: 0,
            strings,
            lang,
        };
        item.drawn = item.make_picture();
        item
    }

    /// Supply a custom `Strings` instance and language (tests and custom share setups).
    pub fn with_strings(mut self, mut strings: Strings, lang: &'static str) -> WeatherItem {
        let _ = strings.t(lang, "weather.tip.credit", &[]);
        let _ = strings.t("en", "weather.tip.credit", &[]);
        self.strings = Some(RefCell::new(strings));
        self.lang = lang;
        self
    }

    pub fn lang(&self) -> &'static str {
        self.lang
    }

    fn make_picture(&self) -> Option<Pixmap> {
        let art = self.art.as_ref()?;
        let size = crate::render::icons::picture_device_size(self.logical, self.dpr);
        let tex = art.render_at(&self.shown, size.0, size.1)?;
        let (_, pm) = crate::render::vector::gpu::draw_texture(&tex, self.logical, self.origin, &self.view, crate::render::vector::gpu::Filter::Linear)?;
        Some(pm)
    }

    pub fn dpr(&self) -> f64 {
        self.dpr
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// The `<tool>` text for `now` (epoch seconds).
    pub fn tooltip(&self, strings: &mut Strings, lang: &str, now: f64) -> String {
        tooltip(strings, lang, &self.snapshot, now)
    }

    /// The current tooltip using the retained strings and language.
    pub fn current_tooltip(&self, now: f64) -> Option<String> {
        let strings = self.strings.as_ref()?;
        let mut strings = strings.borrow_mut();
        Some(self.tooltip(&mut strings, self.lang, now))
    }

    /// A new snapshot from the data worker. The device rectangle that looks different now: the picture rectangle when the picture
    /// changed (code, temperature, day/night, dim); a new age, wind or the offline note change only the tooltip.
    pub fn apply(&mut self, snapshot: Snapshot) -> Option<IRect> {
        let shown = Shown::of(&snapshot);
        self.snapshot = snapshot;
        let env = crate::data::clock::process_env;
        let lang = crate::data::date::lang_of(crate::data::date::read_lang(&env).as_deref());
        if lang != self.lang {
            self.lang = lang;
            if let Some(s) = &self.strings {
                let mut strings = s.borrow_mut();
                let _ = strings.t(lang, "weather.tip.credit", &[]);
                let _ = strings.t("en", "weather.tip.credit", &[]);
            }
        }
        if self.strings.is_none() {
            self.strings = crate::data::clock::share_dir(&env).map(|d| {
                let mut s = Strings::new(&d.join("strings"));
                let _ = s.t(lang, "weather.tip.credit", &[]);
                let _ = s.t("en", "weather.tip.credit", &[]);
                RefCell::new(s)
            });
        }
        if shown == self.shown {
            return None;
        }
        self.shown = shown;
        self.drawn = self.make_picture();
        Some(self.bounds)
    }

    /// The device pixels of the picture now shown (tests and the oracle comparison).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.drawn.as_ref()
    }
}

impl Item for WeatherItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        self.current_tooltip(now)
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Weather(snapshot) => self.apply(snapshot.clone()),
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "weather"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("weather", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        Some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.paints += 1;
        let Some(pm) = &self.drawn else { return };
        let area = self.shown_at.intersect(clip).clip_to((canvas.width(), canvas.height()));
        if area.is_empty() {
            return;
        }
        let local = IntRect::from_xywh(area.x0 - self.shown_at.x0, area.y0 - self.shown_at.y0, area.width() as u32, area.height() as u32);
        let Some(part) = local.and_then(|r| pm.clone_rect(r)) else { return };
        let part = crate::render::vector::fade(&part, crate::wayland::input::opacity(self.lit));
        let paint = PixmapPaint::default();
        canvas.draw_pixmap(area.x0, area.y0, part.as_ref(), &paint, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the fonts of the owner's machine (DSEG7, DejaVu, Noto Sans) or his samples")]
    fn weather_picture_is_composed_at_each_output_size() {
        let env = |k: &str| std::env::var(k).ok();
        let icons = icons_dir(&env).expect("weather icons");
        let font = number_font(&env).expect("weather font");
        let colors = Colors { light: Rgb(255, 255, 255), warning: Rgb(255, 50, 0), text: Rgb(255, 255, 255), muted: Rgb(80, 80, 80) };
        let art = WeatherArt::new(&Look::DEFAULT, colors, 6, &icons, &font).expect("art");
        let logical = (92.0 / 1.4, 56.0 / 1.4);
        for dpr in [1.0, 1.5, 2.0] {
            let size = crate::render::icons::picture_device_size(logical, dpr);
            let pm = art.render_at(&Shown::NO_DATA, size.0, size.1).expect("picture");
            assert_eq!((pm.width(), pm.height()), size);
        }
        let first = art.icon("not-available.png", 40).expect("first scale");
        let second = art.icon("not-available.png", 60).expect("second scale");
        assert!(!Rc::ptr_eq(&first, &second));
        assert!(Rc::ptr_eq(&first, &art.icon("not-available.png", 40).expect("cached first scale")));
    }

    #[test]
    fn metrics_at_scale_one_are_the_92_by_56_picture() {
        let m = Metrics::new(&Look::DEFAULT, 6, None);
        assert_eq!((m.h_canvas, m.h_icon, m.gap_inner, m.width), (56, 48, 6, 92));
        assert!((m.digit_cell - 18.693359375).abs() < 1e-12 && (m.digit_top - 21.9970703125).abs() < 1e-12);
        assert_eq!(m.picture(), Picture { w: 92.0, h: 56.0, svg: false });
    }

    #[test]
    fn the_digit_font_is_the_installed_file_then_the_one_beside_the_share() {
        // parity: D2-096
        let root = sky_testbus::ScratchDir::new("weather-font");
        let (home, share) = (root.join("home"), root.join("local/share/sky-desktop"));
        std::fs::create_dir_all(&share).expect("share");
        std::fs::create_dir_all(&home).expect("home");
        let env = |k: &str| match k {
            "HOME" => Some(home.to_string_lossy().into_owned()),
            "SKY_DESKTOP_SHARE" => Some(share.to_string_lossy().into_owned()),
            _ => None,
        };
        let installed = home.join(".local/share/fonts/consola.ttf");
        assert_eq!(number_font(&env), Some(installed.clone()), "nothing exists: the installed path (the original then fails to open it)");
        let beside = root.join("local/share/fonts/consola.ttf");
        std::fs::create_dir_all(beside.parent().expect("dir")).expect("fonts");
        std::fs::write(&beside, b"x").expect("write");
        assert_eq!(number_font(&env), Some(beside), "the copy next to the share");
        std::fs::create_dir_all(installed.parent().expect("dir")).expect("fonts");
        std::fs::write(&installed, b"x").expect("write");
        assert_eq!(number_font(&env), Some(installed), "the installed copy wins");
        assert_eq!(icons_dir(&env), Some(share.join("weather")));
    }

    #[test]
    fn digit_colours_follow_the_sign_and_the_dim() {
        let c = Colors { light: Rgb(1, 1, 1), warning: Rgb(2, 2, 2), text: Rgb(3, 3, 3), muted: Rgb(4, 4, 4) };
        assert_eq!(c.digits(Some(5), false), c.warning);
        assert_eq!(c.digits(Some(-5), false), c.light);
        assert_eq!(c.digits(Some(0), false), c.text);
        assert_eq!(c.digits(Some(5), true), c.muted);
        assert_eq!(c.digits(None, false), c.muted);
    }

    #[test]
    fn the_box_filter_of_a_flat_icon_is_flat() {
        let mut icon = Pixmap::new(8, 8).expect("icon");
        icon.fill(Color::from_rgba8(100, 50, 200, 255));
        let mut canvas = Pixmap::new(8, 8).expect("canvas");
        canvas.fill(Color::BLACK);
        draw_icon(&mut canvas, &icon, 0.5, 2.0, 2.0, 1.0);
        let p = canvas.pixel(3, 3).expect("pixel");
        assert_eq!((p.red(), p.green(), p.blue()), (100, 50, 200));
        assert_eq!(canvas.pixel(0, 0).map(|p| p.red()), Some(0));
    }

    #[test]
    fn weather_item_tooltip_retains_strings_across_hover_calls() {
        let root = sky_testbus::ScratchDir::new("weather-strings");
        let strings_dir = root.join("strings");
        std::fs::create_dir_all(&strings_dir).expect("strings dir");
        let en_json = r#"{
            "weather.tip.credit": "Test Credit",
            "weather.tip.no_data": "No Weather Data",
            "weather.tip.just_now": "just now",
            "weather.tip.minutes": "{0} minutes ago",
            "weather.tip.hours": "{0} hours ago",
            "weather.tip.offline": "offline",
            "weather.wmo.0": "clear sky",
            "weather.tip.body": "Body: {0}, temp {1}, age {7}{8}"
        }"#;
        std::fs::write(strings_dir.join("en.json"), en_json).expect("write en.json");

        let strings = Strings::new(&strings_dir);
        let rect = crate::layout::Rect { x: 0.0, y: 0.0, w: 92.0, h: 56.0 };
        let item = WeatherItem::new(rect, 1.0, None).with_strings(strings, "en");

        // Remove the translation file from disk: subsequent hover queries MUST use the retained in-memory Strings catalog
        std::fs::remove_dir_all(&root).expect("remove dir");

        // First hover on empty snapshot
        let tip1 = Item::tooltip(&item, 1000.0);
        assert_eq!(tip1, Some("No Weather Data\nTest Credit".to_string()));

        // Second hover query also uses retained strings without failing due to deleted files
        let tip2 = Item::tooltip(&item, 1050.0);
        assert_eq!(tip2, Some("No Weather Data\nTest Credit".to_string()));
    }

    #[test]
    fn weather_item_tooltip_updates_on_apply_and_calculates_age_dynamically() {
        let root = sky_testbus::ScratchDir::new("weather-apply-strings");
        let strings_dir = root.join("strings");
        std::fs::create_dir_all(&strings_dir).expect("strings dir");
        let en_json = r#"{
            "weather.tip.credit": "Test Credit",
            "weather.tip.no_data": "No Weather Data",
            "weather.tip.just_now": "just now",
            "weather.tip.minutes": "{0} minutes ago",
            "weather.tip.hours": "{0} hours ago",
            "weather.tip.offline": "offline",
            "weather.wmo.0": "clear sky",
            "weather.tip.body": "Body: {0}, temp {1}, age {7}{8}"
        }"#;
        std::fs::write(strings_dir.join("en.json"), en_json).expect("write en.json");

        let strings = Strings::new(&strings_dir);
        let rect = crate::layout::Rect { x: 0.0, y: 0.0, w: 92.0, h: 56.0 };
        let mut item = WeatherItem::new(rect, 1.0, None).with_strings(strings, "en");

        let snap = Snapshot {
            reading: Some(crate::data::weather::Reading {
                code: 0,
                is_day: true,
                temp: 20,
                feels: 20,
                tmin: 15,
                tmax: 25,
                wind: "5".into(),
                humidity: "50".into(),
                fetched: 1000.0,
            }),
            offline: false,
            stale: false,
        };
        item.apply(snap);

        // Delete the strings directory from disk to prove hovers don't do disk I/O
        std::fs::remove_dir_all(&root).expect("remove dir");

        // Hover at fetched + 30s -> "just now"
        let tip_recent = Item::tooltip(&item, 1030.0).expect("tooltip");
        assert_eq!(tip_recent, "Body: Clear sky, temp +20, age just now\nTest Credit");

        // Hover at fetched + 600s -> "10 minutes ago" computed dynamically from now
        let tip_10m = Item::tooltip(&item, 1600.0).expect("tooltip");
        assert_eq!(tip_10m, "Body: Clear sky, temp +20, age 10 minutes ago\nTest Credit");

        // Hover at fetched + 7200s -> "2 hours ago" computed dynamically from now
        let tip_2h = Item::tooltip(&item, 8200.0).expect("tooltip");
        assert_eq!(tip_2h, "Body: Clear sky, temp +20, age 2 hours ago\nTest Credit");
    }

    /// A font without digits is chosen: the default one draws them, in its own measure.
    #[test]
    fn a_font_without_digits_is_passed_over_like_one_that_does_not_open() {
        let root = sky_testbus::ScratchDir::new("weather-no-digits");
        let diablo = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/fonts/Diablo.ttf"));
        // the same font with its character map under a tag nobody reads
        let mut bytes = std::fs::read(diablo).expect("font");
        let tag = bytes.windows(4).position(|w| w == b"cmap").expect("cmap");
        bytes[tag..tag + 4].copy_from_slice(b"cmaq");
        let no_digits = root.join("symbols.ttf");
        std::fs::write(&no_digits, bytes).expect("write");
        assert!(OutlineFont::open(&no_digits).expect("the font opens").glyph('0').is_none());
        let colors = Colors { light: Rgb(255, 255, 255), warning: Rgb(255, 50, 0), text: Rgb(255, 255, 255), muted: Rgb(80, 80, 80) };
        let look = |font: &Path| Look { font: Some(font.to_path_buf()), ..Look::DEFAULT };
        let art = WeatherArt::new(&look(&no_digits), colors, 6, &root, diablo).expect("the default font");
        assert_eq!(*art.metrics(), Metrics::new(&Look::DEFAULT, 6, None));
        let own = WeatherArt::new(&look(diablo), colors, 6, &root, &no_digits).expect("the chosen font");
        assert_ne!(own.metrics().digit_cell, art.metrics().digit_cell, "a chosen font has its own measure");
        assert!(WeatherArt::new(&look(&no_digits), colors, 6, &root, &no_digits).is_none(), "no font is left");
    }
}
