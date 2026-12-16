//! The GPU item (step 2.2e, inventory ITM-011, D2-061..D2-091): the catgirl silhouette filled with four load bands.
//!
//! The original (`desktop-hosts/spectre/bin/panel-gpu`) rendered five PNG pictures with Pillow at `round(40 * scale)` px:
//! the alpha of `gpu/catgirl-mask-1024.png` resized with LANCZOS to 8x the size, a colour image of four horizontal bands
//! (level 1..4 lights the bottom bands, the lit band's colour, the dark ones `muted`; a black pinstripe at the top of bands
//! 1..3), the colour image pasted through the mask on transparent, resized LANCZOS down. This file draws the same picture
//! directly: [`pillow`] is a translation of Pillow's resampling (`libImaging/Resample.c`, 8 bit, 22 bit coefficients,
//! horizontal pass then vertical, rounding to 8 bit between them) and of the premultiplied-alpha conversions Pillow does
//! for RGBA, so the pixels equal Pillow's (the 0.7 fixture PNGs are compared bit for bit).
//!
//! The item is an indicator: no click, no popup (the stock context menu comes with 2.5b). Its picture changes only when the
//! level changes, so it draws in the dynamic layer from the pixmap of the level it shows and answers a new reading with
//! the device rectangle that looks different (`None` when only the percent in the tooltip moved).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::{IntRect, Pixmap, PixmapPaint, Transform};

use super::{Feed, Item};
use crate::data::gpu::Reading;
use crate::layout::{Picture, Rect as LRect};
use crate::render::frame::IRect;
use crate::settings::pyvalue::{Value, round_half_even};
use crate::theme::{Rgb, parse_hex};

/// `ICON_PX`: the head is a square of 40 reference px at scale 1.0.
pub const ICON_PX: f64 = 40.0;
/// supersampling factor, then LANCZOS down (render.py of the design handoff)
const SS: usize = 8;

type PictureKey = (u32, u8, Option<u8>);

/// `max(1, int(round(ICON_PX * scale)))` (Python's round: half to even).
pub fn size_for_scale(scale: f64) -> u32 {
    (round_half_even(ICON_PX * scale) as i64).max(1) as u32
}

/// The natural picture of the item for the layout (`<size>` of the PNG: `size` x `size`, `.png`: the layout applies no item scale).
pub fn natural_picture(scale: f64) -> Picture {
    let s = f64::from(size_for_scale(scale));
    Picture { w: s, h: s, svg: false }
}

/// Where `gpu/catgirl-mask-1024.png` lives: `$SKY_DESKTOP_SHARE`, else the installed copy `~/.local/share/sky-desktop`.
pub fn mask_path(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let share = match env("SKY_DESKTOP_SHARE").filter(|s| !s.is_empty()) {
        Some(s) => PathBuf::from(s),
        None => PathBuf::from(env("HOME").filter(|h| !h.is_empty())?).join(".local/share/sky-desktop"),
    };
    Some(share.join("gpu/catgirl-mask-1024.png"))
}

/// The five colours of the picture: bands 1..4 bottom to top (`light`, `success`, `warning`, `danger`) and `muted`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuColors {
    pub bands: [Rgb; 4],
    pub muted: Rgb,
}

impl GpuColors {
    /// From `look("gpu")` of the settings (`Value` object: the theme's `#rrggbb` tokens with the look's `light`/`muted`
    /// overrides already applied; an item colour replaces `light`, as `sky_theme` does for the renderer).
    pub fn from_look(look: &Value) -> Option<GpuColors> {
        let hex = |k: &str| look.get(k).and_then(Value::as_str).and_then(|s| parse_hex(s).ok());
        let light = look.get("color").filter(|c| c.truthy()).and_then(Value::as_str).and_then(|s| parse_hex(s).ok()).or_else(|| hex("light"))?;
        Some(GpuColors { bands: [light, hex("success")?, hex("warning")?, hex("danger")?], muted: hex("muted")? })
    }
}

/// The silhouette: the alpha channel of the mask picture.
#[derive(Clone, Debug)]
pub struct GpuMask {
    alpha: Vec<u8>,
    w: usize,
    h: usize,
    vector: Option<PathBuf>,
}

impl GpuMask {
    pub fn from_png(bytes: &[u8]) -> Option<GpuMask> {
        let pm = Pixmap::decode_png(bytes).ok()?;
        Some(GpuMask { alpha: pm.pixels().iter().map(|p| p.alpha()).collect(), w: pm.width() as usize, h: pm.height() as usize, vector: None })
    }

    pub fn load(path: &Path) -> Option<GpuMask> {
        let source = crate::render::icons::picture_source(path)?;
        if source.extension().and_then(|s| s.to_str()) == Some("svg") {
            return Some(GpuMask { alpha: Vec::new(), w: 0, h: 0, vector: Some(source) });
        }
        GpuMask::from_png(&std::fs::read(source).ok()?)
    }
}

/// The pictures of every (size, level) the panel has needed, rendered once (`ensure_icons`).
pub struct GpuArt {
    mask: GpuMask,
    colors: GpuColors,
    shapes: RefCell<HashMap<u32, Rc<Vec<u8>>>>,
    pictures: RefCell<HashMap<PictureKey, Rc<Pixmap>>>,
}

impl GpuArt {
    pub fn new(mask: GpuMask, colors: GpuColors) -> GpuArt {
        GpuArt { mask, colors, shapes: RefCell::new(HashMap::new()), pictures: RefCell::new(HashMap::new()) }
    }

    /// `icon_image(mask, lit, size)` as straight (non-premultiplied) RGBA, `size * size * 4` bytes: what Pillow saves to the PNG.
    pub fn render_rgba(&self, size: u32, lit: u8) -> Vec<u8> {
        let size = size.max(1) as usize;
        let shape = self.shape(size as u32);
        icon_rgba(&shape, size, lit.min(4) as usize, &self.colors)
    }

    pub fn render_rgba_split(&self, size: u32, left_lit: u8, right: Option<u8>) -> Vec<u8> {
        let Some(right) = right else { return self.render_rgba(size, left_lit) };
        let size = size.max(1) as usize;
        let shape = self.shape(size as u32);
        icon_rgba_split(&shape, size, left_lit.min(4) as usize, right.min(4) as usize, &self.colors)
    }

    fn shape(&self, size: u32) -> Rc<Vec<u8>> {
        if let Some(s) = self.shapes.borrow().get(&size) {
            return Rc::clone(s);
        }
        let big = size as usize * SS;
        let shape = if let Some(path) = &self.mask.vector {
            crate::render::icons::rasterize_svg_file(path, big as u32, big as u32)
                .map(|pm| pm.pixels().iter().map(|p| p.alpha()).collect())
                .unwrap_or_else(|| vec![0; big * big])
        } else {
            pillow::resize(&self.mask.alpha, self.mask.w, self.mask.h, 1, big, big)
        };
        let shape = Rc::new(shape);
        self.shapes.borrow_mut().insert(size, Rc::clone(&shape));
        shape
    }

    /// The picture of `lit` bands (0..4) at `size` px as a premultiplied pixmap (the straight PNG premultiplied the way a
    /// PNG loader does it).
    pub fn picture(&self, size: u32, lit: u8) -> Option<Rc<Pixmap>> {
        self.picture_split(size, lit, None)
    }

    pub fn picture_split(&self, size: u32, left_lit: u8, right: Option<u8>) -> Option<Rc<Pixmap>> {
        let key = (size.max(1), left_lit.min(4), right.map(|n| n.min(4)));
        if let Some(p) = self.pictures.borrow().get(&key) {
            return Some(Rc::clone(p));
        }
        let rgba = self.render_rgba_split(key.0, key.1, key.2);
        let pm = Rc::new(pixmap_from_straight(&rgba, key.0, key.0)?);
        self.pictures.borrow_mut().insert(key, Rc::clone(&pm));
        Some(pm)
    }
}

fn icon_rgba_split(shape: &[u8], size: usize, left_lit: usize, right_lit: usize, colors: &GpuColors) -> Vec<u8> {
    let big = size * SS;
    let mut rgb = vec![0u8; big * big * 3];
    let band = big as f64 / 4.0;
    let mut gap = big as f64 / 26.0;
    if size < 26 { gap = gap.max(SS as f64 * 0.5); }
    for i in 0..4 {
        let bottom = big as f64 - i as f64 * band;
        let top = bottom - band;
        let (y0, y1) = ((top + if i < 3 { gap } else { 0.0 }) as i64, bottom as i64);
        for (x0, x1, lit) in [(0, big / 2, left_lit), (big / 2, big, right_lit)] {
            let Rgb(r, g, b) = if i < lit { colors.bands[i] } else { colors.muted };
            for y in y0.max(0)..=y1.min(big as i64 - 1) {
                for x in x0..x1 {
                    let o = (y as usize * big + x) * 3;
                    rgb[o..o + 3].copy_from_slice(&[r, g, b]);
                }
            }
        }
    }
    let width = gap as usize;
    let x0 = (big - width) / 2;
    for y in 0..big {
        for x in x0..x0 + width {
            rgb[(y * big + x) * 3..(y * big + x) * 3 + 3].fill(0);
        }
    }
    let mut out = vec![0u8; big * big * 4];
    for (i, &m) in shape.iter().enumerate() {
        let m = u32::from(m);
        for c in 0..3 {
            out[i * 4 + c] = pillow::div255(u32::from(rgb[i * 3 + c]) * m) as u8;
        }
        out[i * 4 + 3] = pillow::div255(255 * m) as u8;
    }
    pillow::resize_rgba(&out, big, big, size, size)
}

/// A premultiplied pixmap from straight RGBA bytes (tiny-skia's rounding, the one `Pixmap::load_png` applies).
pub fn pixmap_from_straight(rgba: &[u8], w: u32, h: u32) -> Option<Pixmap> {
    let mut pm = Pixmap::new(w, h)?;
    for (dst, src) in pm.pixels_mut().iter_mut().zip(rgba.as_chunks::<4>().0) {
        *dst = tiny_skia::ColorU8::from_rgba(src[0], src[1], src[2], src[3]).premultiply();
    }
    Some(pm)
}

/// Pillow's `ImageDraw.rectangle([x0, y0, x1, y1], fill)` on an RGB image: float coordinates are cut to integers and both ends
/// are inside the rectangle; what falls outside the picture is dropped.
fn fill_rect(rgb: &mut [u8], big: usize, y0: f64, y1: f64, colour: Rgb) {
    let (y0, y1) = (y0 as i64, y1 as i64);
    let Rgb(r, g, b) = colour;
    for y in y0.max(0)..=y1.min(big as i64 - 1) {
        for x in 0..big {
            let o = (y as usize * big + x) * 3;
            rgb[o..o + 3].copy_from_slice(&[r, g, b]);
        }
    }
}

/// `icon_image` (the picture of the design handoff's `render.py`): `shape` is the mask already resized to `8 * size`.
fn icon_rgba(shape: &[u8], size: usize, lit: usize, colors: &GpuColors) -> Vec<u8> {
    let big = size * SS;
    let mut rgb = vec![0u8; big * big * 3];
    let band = big as f64 / 4.0;
    let mut gap = (SS * size) as f64 / 26.0;
    if size < 26 {
        gap = gap.max(SS as f64 * 0.5);
    }
    for i in 0..4 {
        let bottom = big as f64 - i as f64 * band;
        let top = bottom - band;
        let colour = if i < lit { colors.bands[i] } else { colors.muted };
        fill_rect(&mut rgb, big, top + if i < 3 { gap } else { 0.0 }, bottom, colour);
    }
    // out = Image.new("RGBA", transparent); out.paste(colour, mask=shape): per channel DIV255(dst * (255 - m) + src * m), dst = 0
    // and the colour image's alpha is 255
    let mut out = vec![0u8; big * big * 4];
    for (i, &m) in shape.iter().enumerate() {
        let m = u32::from(m);
        for c in 0..3 {
            out[i * 4 + c] = pillow::div255(u32::from(rgb[i * 3 + c]) * m) as u8;
        }
        out[i * 4 + 3] = pillow::div255(255 * m) as u8;
    }
    pillow::resize_rgba(&out, big, big, size, size)
}

/// Pillow's resampling, translated: `Image.resize(size, Image.LANCZOS)` of an `L` image, and of an `RGBA` one (which Pillow
/// does through premultiplied `RGBa`).
pub mod pillow {
    const PRECISION_BITS: u32 = 32 - 8 - 2;

    /// `DIV255(a)`: `a / 255` rounded, as Pillow's integer macro.
    pub fn div255(a: u32) -> u32 {
        let tmp = a + 128;
        ((tmp >> 8) + tmp) >> 8
    }

    /// `lanczos_filter`: the sinc windowed by sinc(x / 3), support 3.
    fn lanczos(x: f64) -> f64 {
        fn sinc(x: f64) -> f64 {
            if x == 0.0 {
                1.0
            } else {
                let p = x * std::f64::consts::PI;
                p.sin() / p
            }
        }
        if (-3.0..3.0).contains(&x) { sinc(x) * sinc(x / 3.0) } else { 0.0 }
    }

    struct Coeffs {
        /// `(xmin, count)` per output pixel
        bounds: Vec<(usize, usize)>,
        /// `ksize` fixed point coefficients per output pixel
        k: Vec<i32>,
        ksize: usize,
    }

    /// `precompute_coeffs` + `normalize_coeffs_8bpc` for the whole input range.
    fn coeffs(in_size: usize, out_size: usize) -> Coeffs {
        let scale = in_size as f64 / out_size as f64;
        let filterscale = scale.max(1.0);
        let support = 3.0 * filterscale;
        let ksize = support.ceil() as usize * 2 + 1;
        let mut bounds = Vec::with_capacity(out_size);
        let mut k = vec![0i32; out_size * ksize];
        for xx in 0..out_size {
            let center = (xx as f64 + 0.5) * scale;
            let ss = 1.0 / filterscale;
            let xmin = ((center - support + 0.5) as i64).max(0);
            let xmax = (((center + support + 0.5) as i64).min(in_size as i64) - xmin).max(0);
            let mut w: Vec<f64> = (0..xmax).map(|x| lanczos(((x + xmin) as f64 - center + 0.5) * ss)).collect();
            let ww: f64 = w.iter().sum();
            if ww != 0.0 {
                for v in &mut w {
                    *v /= ww;
                }
            }
            for (x, v) in w.iter().enumerate() {
                let fixed = f64::from(1u32 << PRECISION_BITS) * v;
                k[xx * ksize + x] = if *v < 0.0 { (-0.5 + fixed) as i32 } else { (0.5 + fixed) as i32 };
            }
            bounds.push((xmin as usize, xmax as usize));
        }
        Coeffs { bounds, k, ksize }
    }

    fn clip8(acc: i64) -> u8 {
        (acc >> PRECISION_BITS).clamp(0, 255) as u8
    }

    /// `ImagingResample`: `ch` interleaved 8 bit channels, horizontal pass first, then vertical.
    pub fn resize(src: &[u8], w: usize, h: usize, ch: usize, out_w: usize, out_h: usize) -> Vec<u8> {
        let mut cur = src.to_vec();
        let (mut cw, mut chh) = (w, h);
        if out_w != w {
            let c = coeffs(w, out_w);
            let mut next = vec![0u8; out_w * chh * ch];
            for y in 0..chh {
                for xx in 0..out_w {
                    let (xmin, n) = c.bounds[xx];
                    let k = &c.k[xx * c.ksize..xx * c.ksize + n];
                    for cc in 0..ch {
                        let mut acc: i64 = 1 << (PRECISION_BITS - 1);
                        for (i, kv) in k.iter().enumerate() {
                            acc += i64::from(cur[(y * cw + xmin + i) * ch + cc]) * i64::from(*kv);
                        }
                        next[(y * out_w + xx) * ch + cc] = clip8(acc);
                    }
                }
            }
            cur = next;
            cw = out_w;
        }
        if out_h != chh {
            let c = coeffs(chh, out_h);
            let mut next = vec![0u8; cw * out_h * ch];
            for yy in 0..out_h {
                let (ymin, n) = c.bounds[yy];
                let k = &c.k[yy * c.ksize..yy * c.ksize + n];
                for x in 0..cw {
                    for cc in 0..ch {
                        let mut acc: i64 = 1 << (PRECISION_BITS - 1);
                        for (i, kv) in k.iter().enumerate() {
                            acc += i64::from(cur[((ymin + i) * cw + x) * ch + cc]) * i64::from(*kv);
                        }
                        next[(yy * cw + x) * ch + cc] = clip8(acc);
                    }
                }
            }
            cur = next;
            chh = out_h;
        }
        debug_assert_eq!(cur.len(), cw * chh * ch);
        cur
    }

    /// `Image.resize` of an RGBA image: `convert("RGBa")` (`MULDIV255`), resample the four channels, `convert("RGBA")`
    /// (`CLIP8(255 * c / alpha)`, alpha 0 and 255 copied).
    pub fn resize_rgba(src: &[u8], w: usize, h: usize, out_w: usize, out_h: usize) -> Vec<u8> {
        let mut pre = src.to_vec();
        for px in pre.as_chunks_mut::<4>().0 {
            let a = u32::from(px[3]);
            for c in &mut px[..3] {
                *c = div255(u32::from(*c) * a) as u8;
            }
        }
        let mut out = resize(&pre, w, h, 4, out_w, out_h);
        for px in out.as_chunks_mut::<4>().0 {
            let a = u32::from(px[3]);
            if a != 0 && a != 255 {
                for c in &mut px[..3] {
                    *c = ((255 * u32::from(*c)) / a).min(255) as u8;
                }
            }
        }
        out
    }
}

/// The item in the panel.
pub struct GpuItem {
    art: Option<Rc<GpuArt>>,
    logical: (f64, f64),
    dpr: f64,
    /// device rectangle of the drawn picture (`device_size` square)
    shown_at: IRect,
    bounds: IRect,
    reading: Reading,
    /// the shown tooltip's own 0.5 s reading (its text only); the strip's next pass clears it
    tip: Option<Reading>,
    /// the picture of the level shown, at device size
    drawn: Option<Pixmap>,
    lit: bool,
    pub paints: u32,
}

impl GpuItem {
    /// `picture`: the logical rectangle of the picture in the panel (layout `Slot.picture`, `size / 1.4` square); `art`:
    /// `None` when the mask could not be loaded (the original then shows no picture at all).
    pub fn new(picture: LRect, dpr: f64, _scale: f64, art: Option<Rc<GpuArt>>) -> GpuItem {
        let bounds = IRect::covering(picture.x, picture.y, picture.w, picture.h, dpr);
        let dev = crate::render::icons::picture_device_size((picture.w, picture.h), dpr).0 as i32;
        let (x0, y0) = ((picture.x * dpr).round() as i32, (picture.y * dpr).round() as i32);
        let mut item = GpuItem {
            art,
            logical: (picture.w, picture.h),
            dpr,
            shown_at: IRect::new(x0, y0, x0 + dev, y0 + dev),
            bounds,
            reading: Reading::ABSENT,
            tip: None,
            drawn: None,
            lit: false,
            paints: 0,
        };
        item.drawn = item.make_picture(0, None);
        item
    }

    fn make_picture(&self, level: u8, right: Option<u8>) -> Option<Pixmap> {
        let art = self.art.as_ref()?;
        let device = crate::render::icons::picture_device_size(self.logical, self.dpr).0;
        Some(art.picture_split(device, level, right)?.as_ref().clone())
    }

    /// The panel's scale used for the layout (kept for tests).
    pub fn dpr(&self) -> f64 {
        self.dpr
    }

    pub fn reading(&self) -> &Reading {
        &self.reading
    }

    pub fn tooltip(&self) -> String {
        self.tip.as_ref().unwrap_or(&self.reading).tooltip()
    }

    /// A new poll result. The device rectangle that looks different now: the picture rectangle when the level changed.
    pub fn apply(&mut self, reading: Reading) -> Option<IRect> {
        let changed = reading.level != self.reading.level
            || reading.dgpu.picture_level() != self.reading.dgpu.picture_level()
            || std::mem::discriminant(&reading.dgpu) != std::mem::discriminant(&self.reading.dgpu);
        self.reading = reading;
        self.tip = None;
        if !changed {
            return None;
        }
        self.drawn = self.make_picture(self.reading.level.clamp(0, 4) as u8, self.reading.dgpu.picture_level());
        Some(self.bounds)
    }

    /// The device pixels of the picture at the present level (tests and the oracle comparison).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.drawn.as_ref()
    }
}

impl Item for GpuItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip())
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Gpu(reading) => self.apply(reading.clone()),
            Feed::Tip(crate::data::proc::TipSample::Gpu(r)) => {
                self.tip = Some(r.clone());
                None
            }
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "gpu"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("gpu", self.bounds)]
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
        // the GPU scene graph multiplies the texel by qt_Opacity per 8-bit channel (`vector::fade`), tiny-skia's opacity rounds otherwise
        let part = crate::render::vector::fade(&part, crate::wayland::input::opacity(self.lit));
        let paint = PixmapPaint::default();
        canvas.draw_pixmap(area.x0, area.y0, part.as_ref(), &paint, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_picture_uses_independent_bands_and_a_black_centre() {
        let colors = GpuColors { bands: [Rgb(12, 150, 220), Rgb(20, 200, 40), Rgb(240, 180, 30), Rgb(250, 50, 60)], muted: Rgb(80, 90, 100) };
        let art = GpuArt::new(GpuMask { alpha: vec![255], w: 1, h: 1, vector: None }, colors);
        let size = 208;
        let rgba = art.render_rgba_split(size, 4, Some(0));
        let pixel = |x: usize, y: usize| &rgba[(y * size as usize + x) * 4..(y * size as usize + x) * 4 + 4];
        assert_eq!(pixel(52, 180), &[12, 150, 220, 255]);
        assert_eq!(pixel(156, 180), &[80, 90, 100, 255]);
        assert_eq!(pixel(104, 180), &[0, 0, 0, 255]);
        assert_eq!(art.render_rgba_split(40, 3, None), art.render_rgba(40, 3));
    }

    #[test]
    fn split_item_redraws_for_picture_state_changes_only() {
        let colors = GpuColors { bands: [Rgb(12, 150, 220); 4], muted: Rgb(80, 90, 100) };
        let art = Rc::new(GpuArt::new(GpuMask { alpha: vec![255], w: 1, h: 1, vector: None }, colors));
        let mut item = item(1.4, Some(art));
        let reading = |percent, dgpu| Reading { level: 2, percent: Some(percent), present: true, dgpu };
        assert!(item.apply(reading(30.0, crate::data::gpu::Dgpu::Sleeping)).is_some());
        assert!(item.apply(reading(31.0, crate::data::gpu::Dgpu::NoData)).is_some());
        assert!(item.apply(reading(31.0, crate::data::gpu::Dgpu::Load { percent: 40.0, level: 2 })).is_some());
        assert_eq!(item.apply(reading(31.0, crate::data::gpu::Dgpu::Load { percent: 41.0, level: 2 })), None);
        assert!(item.apply(reading(31.0, crate::data::gpu::Dgpu::None)).is_some());
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn gpu_picture_is_composed_and_cached_at_each_output_size() {
        let art = Rc::new(art());
        let logical = ICON_PX / 1.4;
        let mut sizes = Vec::new();
        for dpr in [1.0, 1.5, 2.0] {
            let item = GpuItem::new(LRect { x: 0.0, y: 0.0, w: logical, h: logical }, dpr, 1.0, Some(Rc::clone(&art)));
            let size = crate::render::icons::picture_device_size((logical, logical), dpr).0;
            assert_eq!((item.drawn().unwrap().width(), item.drawn().unwrap().height()), (size, size));
            sizes.push(size);
        }
        let a = art.picture(sizes[0], 0).unwrap();
        let b = art.picture(sizes[1], 0).unwrap();
        assert!(!Rc::ptr_eq(&a, &b));
        assert!(Rc::ptr_eq(&a, &art.picture(sizes[0], 0).unwrap()));
    }
    use crate::settings::{Env, FcFailure, FcMatch, LookOf, load_text, look};
    use serde_json::Value as J;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    const MASK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/desktop-hosts/spectre/share/sky-desktop/gpu/catgirl-mask-1024.png");
    const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");
    const PICS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/work/2026-11-04-panel-rust/oracle/pictures");
    const THRESHOLDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/oracle/thresholds.json");

    fn theme() -> Value {
        crate::settings::pyvalue::parse(&std::fs::read_to_string(THEME).expect("theme")).expect("theme json")
    }

    struct NoFc;
    impl FcMatch for NoFc {
        fn file_of(&self, _: &str) -> Result<String, FcFailure> {
            Err(FcFailure::Other("no fc-match in tests".into()))
        }
    }

    fn colors() -> GpuColors {
        let cfg = load_text(None, &Env { fc: &NoFc, cwd: PathBuf::from("/") });
        GpuColors::from_look(&look(LookOf::Name("gpu"), &cfg, &theme()).expect("look")).expect("colours")
    }

    fn art() -> GpuArt {
        GpuArt::new(GpuMask::load(Path::new(MASK)).expect("mask"), colors())
    }

    /// The split icon for review (owner 16.12): `target/gpu-split-pictures/`, one row per right-half state, left lit 0..4.
    #[test]
    #[ignore = "writes pictures for review"]
    fn split_pictures() {
        let art = art();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/gpu-split-pictures");
        std::fs::create_dir_all(&root).expect("picture directory");
        for right in [None, Some(0), Some(1), Some(2), Some(3), Some(4)] {
            for left in 0..=4 {
                let rgba = art.render_rgba_split(128, left, right);
                let png = tiny_skia::Pixmap::from_vec(rgba, tiny_skia::IntSize::from_wh(128, 128).expect("size")).expect("pixmap");
                let name = right.map_or_else(|| format!("igpu-only-{left}.png"), |r| format!("left-{left}-right-{r}.png"));
                png.save_png(root.join(name)).expect("save png");
            }
        }
    }

    #[test]
    fn colours_are_the_theme_tokens_of_the_original() {
        let c = colors();
        // COLORS = THEME light, success, warning, danger; MUTED = THEME muted (D2-063)
        assert_eq!(c.bands, [Rgb(0x48, 0xda, 0xf9), Rgb(0x28, 0xc8, 0x40), Rgb(0xfe, 0xbc, 0x2e), Rgb(0xff, 0x5f, 0x57)]);
        assert_eq!(c.muted, Rgb(0x5b, 0x6b, 0x76));
    }

    /// The pictures equal the Pillow PNGs of the 0.7 fixtures pixel for pixel (premultiplied the way the PNG loader does).
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn pictures_are_bit_equal_to_pillow() {
        let art = art();
        let mut n = 0;
        for size in [30u32, 40, 48, 52, 60] {
            for lit in 0..=4u8 {
                let want = Pixmap::load_png(format!("{FIXTURES}/gpu-L{lit}-{size}.png")).expect("fixture png");
                let got = art.picture(size, lit).expect("picture");
                assert_eq!((got.width(), got.height()), (size, size));
                let bad = got.pixels().iter().zip(want.pixels()).filter(|(a, b)| a != b).count();
                assert_eq!(bad, 0, "L{lit} size {size}: {bad} pixels differ");
                n += 1;
            }
        }
        assert_eq!(n, 25);
    }

    #[test]
    fn sizes_follow_the_item_scale_like_python_round() {
        // look/* cases of the fixture: scale -> the PNG size the original named
        for (scale, size) in [(1.0, 40), (1.5, 60), (1.2, 48), (1.3, 52), (1.0125, 40), (0.75, 30)] {
            assert_eq!(size_for_scale(scale), size, "scale {scale}");
        }
        assert_eq!(size_for_scale(0.0), 1);
        assert_eq!(natural_picture(1.5), Picture { w: 60.0, h: 60.0, svg: false });
    }

    /// `panel_settings.look("gpu")["scale"]` of the fixture's panel.json (clamped to 0.75, broken file = 1.0) gives the sizes
    /// of the fixture's pictures.
    #[test]
    fn scales_of_the_look_fixture_cases() {
        let v: J = serde_json::from_str(&std::fs::read_to_string(format!("{FIXTURES}/gpu.json")).expect("fixture")).expect("json");
        let mut n = 0;
        for c in v["cases"].as_array().expect("cases") {
            let name = c["name"].as_str().expect("name");
            if !name.starts_with("look/") {
                continue;
            }
            let text = match &c["input"]["panel_json"] {
                J::Null => None,
                J::String(s) => Some(s.clone()),
                other => Some(other.to_string()),
            };
            let cfg = load_text(text.as_deref(), &Env { fc: &NoFc, cwd: PathBuf::from("/") });
            let scale = look(LookOf::Name("gpu"), &cfg, &theme()).expect("look").get("scale").and_then(|s| s.to_float().ok()).expect("scale");
            let step = &c["expected"]["steps"][0];
            let first = step["pictures"].as_object().expect("pictures").keys().next().expect("a picture").clone();
            let want: u32 = first.trim_end_matches(".png").rsplit('-').next().and_then(|s| s.parse().ok()).expect("size");
            assert_eq!(size_for_scale(scale), want, "{name}");
            n += 1;
        }
        assert_eq!(n, 7);
    }

    fn json(path: &str) -> J {
        serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("json")
    }

    /// The method of `thresholds.json`: composite over black (premultiplied = over black), blur both, per-channel difference.
    fn diff(a: &Pixmap, b: &Pixmap) -> (f64, f64, f64) {
        assert_eq!((a.width(), a.height()), (b.width(), b.height()), "size is exact");
        let (w, h) = (a.width() as usize, a.height() as usize);
        let rgb = |p: &Pixmap| -> Vec<[f64; 3]> { p.pixels().iter().map(|q| [f64::from(q.red()), f64::from(q.green()), f64::from(q.blue())]).collect() };
        let blur = |v: Vec<[f64; 3]>| -> Vec<[f64; 3]> {
            let k = [1.0, 2.0, 1.0];
            let mut tmp = v.clone();
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0.0; 3];
                    for (i, kk) in k.iter().enumerate() {
                        let xx = (x as i64 + i as i64 - 1).clamp(0, w as i64 - 1) as usize;
                        for c in 0..3 {
                            acc[c] += v[y * w + xx][c] * kk / 4.0;
                        }
                    }
                    tmp[y * w + x] = acc;
                }
            }
            let mut out = tmp.clone();
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0.0; 3];
                    for (i, kk) in k.iter().enumerate() {
                        let yy = (y as i64 + i as i64 - 1).clamp(0, h as i64 - 1) as usize;
                        for c in 0..3 {
                            acc[c] += tmp[yy * w + x][c] * kk / 4.0;
                        }
                    }
                    out[y * w + x] = acc;
                }
            }
            out
        };
        let (ra, rb) = (blur(rgb(a)), blur(rgb(b)));
        let (mut sum, mut max, mut bad) = (0.0, 0.0f64, 0usize);
        for (pa, pb) in ra.iter().zip(&rb) {
            let mut m = 0.0f64;
            for c in 0..3 {
                let d = (pa[c] - pb[c]).abs();
                sum += d;
                m = m.max(d);
            }
            max = max.max(m);
            if m > 32.0 {
                bad += 1;
            }
        }
        (sum / (3.0 * (w * h) as f64), max, bad as f64 / (w * h) as f64)
    }

    /// The panel's pictures against what Qt drew (oracle 0.6) at both scales: DPR 1.4 draws the PNG 1:1, DPR 1.0 has Qt
    /// scale it to `round(size / 1.4)` px.
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn pictures_are_inside_the_oracle_thresholds() {
        let th = &json(THRESHOLDS)["items"]["gpu"]["threshold"];
        let (t_mae, t_max, t_bad) = (th["mae"].as_f64().expect("mae"), th["max_delta"].as_f64().expect("max"), th["bad_fraction_gt32"].as_f64().expect("bad"));
        let art = Rc::new(art());
        let mut worst = (0.0f64, 0.0f64, 0.0f64);
        let mut n = 0;
        for dpr in [1.4, 1.0] {
            for size in [30u32, 40, 48, 52, 60] {
                for lit in 0..=4i64 {
                    let dir = if dpr == 1.4 { "dpr1.4" } else { "dpr1.0" };
                    let prefix = format!("gpu-L{lit}-{size}.png-");
                    let file = std::fs::read_dir(format!("{PICS}/{dir}/gpu")).expect("dir").flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|f| f.to_string_lossy().starts_with(&prefix))).expect("oracle picture");
                    let want = Pixmap::load_png(&file).expect("png");
                    let side = f64::from(size) / 1.4;
                    let mut item = GpuItem::new(LRect { x: 100.0, y: 10.0, w: side, h: side }, dpr, f64::from(size) / ICON_PX, Some(Rc::clone(&art)));
                    item.apply(Reading { level: lit, percent: Some(50.0), present: true, dgpu: crate::data::gpu::Dgpu::None });
                    let got = item.drawn().expect("drawn");
                    // The reference of DPR 1.4 at size 30 (item scale 0.75, 21.43 logical px) lacks its last row and column: Qt snapped
                    // the fractional rectangle of the grabbed item to 29 px (fractional placement is not part of the oracle, 0.6
                    // caveat). Everything else of that picture is compared; deviations.md records the cut.
                    let cut = |p: &Pixmap| p.clone_rect(IntRect::from_xywh(0, 0, p.width() - 1, p.height() - 1).expect("rect")).expect("crop");
                    let d = if dpr == 1.4 && size == 30 { diff(&cut(got), &cut(&want)) } else { diff(got, &want) };
                    println!("dpr {dpr} size {size} L{lit}: mae {:.3} max {:.0} bad {:.4}", d.0, d.1, d.2);
                    if dpr == 1.4 {
                        worst = (worst.0.max(d.0), worst.1.max(d.1), worst.2.max(d.2));
                    } else {
                        let direct = art.picture(got.width(), lit as u8).expect("device picture");
                        assert_eq!(got.data(), direct.data(), "dpr {dpr} size {size} L{lit} is composed at device size");
                    }
                    n += 1;
                }
            }
        }
        assert_eq!(n, 50);
        println!("worst: mae {:.3} (<= {t_mae}) max {:.0} (<= {t_max}) bad {:.4} (<= {t_bad})", worst.0, worst.1, worst.2);
        assert!(worst.0 <= t_mae && worst.1 <= t_max && worst.2 <= t_bad);
    }

    fn item(dpr: f64, art: Option<Rc<GpuArt>>) -> GpuItem {
        let side = 40.0 / 1.4;
        GpuItem::new(LRect { x: 100.0, y: 10.0, w: side, h: side }, dpr, 1.0, art)
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn a_reading_changes_pixels_only_when_the_level_changes() {
        let mut it = item(1.4, Some(Rc::new(art())));
        let r = |level, p| Reading { level, percent: Some(p), present: true, dgpu: crate::data::gpu::Dgpu::None };
        assert_eq!(it.apply(Reading::ABSENT), None, "level 0 -> 0: same picture");
        let rect = it.apply(r(2, 30.0)).expect("level 2 draws");
        assert_eq!(rect, it.bounds());
        assert_eq!(it.apply(r(2, 31.0)), None, "only the tooltip moves");
        assert_eq!(it.tooltip(), "GPU 31 %");
        assert!(it.apply(r(0, 0.0)).is_some());
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn the_picture_is_drawn_at_the_compact_opacity_and_lit() {
        let mut it = item(1.4, Some(Rc::new(art())));
        it.apply(Reading { level: 4, percent: Some(90.0), present: true, dgpu: crate::data::gpu::Dgpu::None });
        let b = it.bounds();
        let mut canvas = Pixmap::new(300, 100).expect("canvas");
        it.paint_dynamic(&mut canvas, b);
        let quiet: u32 = canvas.pixels().iter().map(|p| u32::from(p.alpha())).sum();
        assert!(quiet > 0);
        assert_eq!(it.set_lit(true), Some(b));
        assert_eq!(it.set_lit(true), None);
        let mut canvas2 = Pixmap::new(300, 100).expect("canvas");
        it.paint_dynamic(&mut canvas2, b);
        let lit: u32 = canvas2.pixels().iter().map(|p| u32::from(p.alpha())).sum();
        // 0.62 vs 1.0
        assert!(f64::from(quiet) < f64::from(lit) * 0.7 && f64::from(quiet) > f64::from(lit) * 0.55, "{quiet} {lit}");
    }

    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn painting_is_limited_to_the_clip() {
        let mut it = item(1.4, Some(Rc::new(art())));
        it.apply(Reading { level: 3, percent: Some(60.0), present: true, dgpu: crate::data::gpu::Dgpu::None });
        let b = it.bounds();
        let clip = IRect::new(b.x0 + 5, b.y0 + 5, b.x0 + 15, b.y0 + 15);
        let mut canvas = Pixmap::new(300, 100).expect("canvas");
        it.paint_dynamic(&mut canvas, clip);
        for y in 0..100i32 {
            for x in 0..300i32 {
                let inside = x >= clip.x0 && x < clip.x1 && y >= clip.y0 && y < clip.y1;
                if !inside {
                    assert_eq!(canvas.pixel(x as u32, y as u32).expect("px").alpha(), 0, "({x},{y})");
                }
            }
        }
    }

    #[test]
    fn without_a_mask_nothing_is_drawn() {
        let mut it = item(1.4, None);
        it.apply(Reading { level: 3, percent: Some(60.0), present: true, dgpu: crate::data::gpu::Dgpu::None });
        let mut canvas = Pixmap::new(300, 100).expect("canvas");
        it.paint_dynamic(&mut canvas, it.bounds());
        assert!(canvas.pixels().iter().all(|p| p.alpha() == 0));
        assert!(it.drawn().is_none());
    }

    #[test]
    fn the_mask_path_follows_the_share() {
        let env = |k: &str| match k {
            "HOME" => Some("/home/u".to_string()),
            "SKY_DESKTOP_SHARE" => None,
            _ => None,
        };
        assert_eq!(mask_path(env), Some(PathBuf::from("/home/u/.local/share/sky-desktop/gpu/catgirl-mask-1024.png")));
        let env2 = |k: &str| (k == "SKY_DESKTOP_SHARE").then(|| "/x".to_string());
        assert_eq!(mask_path(env2), Some(PathBuf::from("/x/gpu/catgirl-mask-1024.png")));
    }

    #[test]
    fn the_item_has_no_click_and_no_popup() {
        // an indicator: nothing but picture, bounds and light (IND-007: gpu is not in the popup kinds; INP rows: no <click>)
        let it = item(1.4, None);
        assert_eq!(it.kind(), "gpu");
        assert!(!it.wants_clock() && !it.fire_running());
    }
}
