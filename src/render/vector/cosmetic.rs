//! Translation of Qt 6.12.0's `QCosmeticStroker` (qtbase/src/gui/painting/qcosmeticstroker.cpp and qcosmeticstroker_p.h): the
//! raster engine strokes every pen whose device width is <= 1 px with it (`QRasterPaintEngine::stroke`, `s->flags.fast_pen`),
//! antialiased or not, writing pixels straight into the ARGB32_Premultiplied buffer. All arithmetic follows the C++ (the same
//! FDot16 = qint64 fixed point, 26.6 coordinates, truncating conversions), nothing is refactored.
//!
//! The target is always `Format_ARGB32_Premultiplied` and the composition mode `SourceOver`, as for the panel's pictures.

use super::path::{ElementType, VectorPath};
use super::transform::{Transform, Tx, fuzzy_compare};
use crate::render::frame::IRect;

/// `Qt::PenCapStyle` (the join style is irrelevant for the cosmetic stroker).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cap {
    Flat,
    Square,
    Round,
}

/// The parts of `QPen` the stroker reads.
#[derive(Clone, Debug)]
pub struct Pen {
    /// `QPen::widthF()` (`qpen_widthf`).
    pub width: f64,
    pub cap: Cap,
    /// `QPen::dashPattern()` (lengths in units of the width, the cosmetic stroker uses them unscaled); `None` or empty = solid.
    pub dash: Option<Vec<f64>>,
    pub dash_offset: f64,
    /// `QPen::setCosmetic(true)`; `QPen::isCosmetic()` is also true for width 0, see [`Pen::is_cosmetic`].
    pub cosmetic: bool,
}

impl Pen {
    /// `QPen::isCosmetic()`.
    #[must_use]
    pub fn is_cosmetic(&self) -> bool {
        self.cosmetic || self.width == 0.0
    }
}

/// `QRasterBuffer` of a `Format_ARGB32_Premultiplied` image.
pub struct Target<'a> {
    /// Row-major, stride = `width`.
    pub pixels: &'a mut [u32],
    pub width: i32,
    pub height: i32,
}

/// The parts of `QRasterPaintEngineState` the stroker reads.
#[derive(Clone, Debug)]
pub struct State {
    /// `s->matrix` (the painter's combined world * view matrix).
    pub matrix: Transform,
    /// `renderHints & QPainter::Antialiasing`.
    pub antialiased: bool,
    pub pen: Pen,
    /// `penData.solidColor.rgba64()`: the premultiplied `QRgba64` (red in bits 0..16, green 16..32, blue 32..48, alpha 48..64)
    /// with `intOpacity` already folded in, see [`solid_color_rgba64`].
    pub solid_color: u64,
    /// `s->intOpacity`, 0..=256. Only used by callers that build `solid_color` with [`solid_color_rgba64`].
    pub int_opacity: i32,
    /// `state->clip` when it is an enabled, non-empty rectangle clip (device pixels); `None` = no clip, the painter only has the
    /// base clip (the device rectangle). A rectangle clip makes the stroker use its `FastDraw` pixel writers.
    pub rect_clip: Option<IRect>,
}

/// `qPremultiplyWithExtraAlpha` for a colour with 16-bit straight channels (`QColor::rgba64()`, 8-bit channel `c` = `c * 257`):
/// `qPremultiply(combineAlpha256(c, intOpacity))`. Returns the `QRgba64` bits.
#[must_use]
pub fn solid_color_rgba64(r: u16, g: u16, b: u16, a: u16, int_opacity: i32) -> u64 {
    if int_opacity == 0 {
        return 0;
    }
    let alpha = (u32::from(a) * int_opacity as u32) >> 8;
    let c = rgba64(r, g, b, alpha as u16);
    premultiplied(c)
}

/// `QRgba64::fromRgba64(r, g, b, a)`.
fn rgba64(r: u16, g: u16, b: u16, a: u16) -> u64 {
    u64::from(r) | (u64::from(g) << 16) | (u64::from(b) << 32) | (u64::from(a) << 48)
}

/// `QRgba64::premultiplied()` (little-endian branch).
fn premultiplied(rgba: u64) -> u64 {
    let alpha_mask = 0xffff_u64 << 48;
    if rgba & alpha_mask == alpha_mask {
        return rgba;
    }
    if rgba & alpha_mask == 0 {
        return 0;
    }
    let a = (rgba >> 48) & 0xffff;
    let mut br = (rgba & 0xffff_0000_ffff).wrapping_mul(a);
    let mut ag = ((rgba >> 16) & 0xffff_0000_ffff).wrapping_mul(a);
    br = br.wrapping_add((br >> 16) & 0xffff_0000_ffff).wrapping_add(0x8000_0000_8000);
    ag = ag.wrapping_add((ag >> 16) & 0xffff_0000_ffff).wrapping_add(0x8000_0000_8000);
    br = (br >> 16) & 0xffff_0000_ffff;
    ag &= 0xffff_0000;
    (a << 48) | br | ag
}

/// `multiplyAlpha256(QRgba64, uint)` (qdrawhelper_p.h).
fn multiply_alpha256(rgba: u64, alpha256: u32) -> u64 {
    let ch = |shift: u32| -> u64 { ((((rgba >> shift) & 0xffff) as u32).wrapping_mul(alpha256) >> 8) as u16 as u64 };
    ch(0) | (ch(16) << 16) | (ch(32) << 32) | (ch(48) << 48)
}

/// `QRgba64::toArgb32()`.
fn to_argb32(rgba: u64) -> u32 {
    let c8 = |shift: u32| -> u32 {
        let v = (((rgba >> shift) & 0xffff) as u32) + 0x80;
        ((v - (v >> 8)) >> 8) & 0xff
    };
    (c8(48) << 24) | (c8(0) << 16) | (c8(16) << 8) | c8(32)
}

/// `QColor::rgba()` of a `QColor` holding `rgba` (`qt_div_257` per channel): the colour `blend_color_argb` reads.
fn rgba8_of_rgba64(rgba: u64) -> u32 {
    to_argb32(rgba)
}

/// `BYTE_MUL(x, a)` (qdrawhelper_p.h, 64-bit version): every 8-bit channel `c` becomes `(c*a + (c*a >> 8) + 0x80) >> 8`.
#[must_use]
pub(crate) fn byte_mul(x: u32, a: u32) -> u32 {
    let mut t = ((u64::from(x) | (u64::from(x) << 24)) & 0x00ff_00ff_00ff_00ff).wrapping_mul(u64::from(a));
    t = t.wrapping_add((t >> 8) & 0x00ff_00ff_00ff_00ff).wrapping_add(0x0080_0080_0080_0080) >> 8;
    t &= 0x00ff_00ff_00ff_00ff;
    (t as u32) | ((t >> 24) as u32)
}

fn q_alpha(c: u32) -> u32 {
    c >> 24
}

/// `sourceOver(d, color)` of the stroker and `comp_func_solid_SourceOver` for one pixel without extra coverage.
fn source_over(d: u32, color: u32) -> u32 {
    color.wrapping_add(byte_mul(d, q_alpha(!color)))
}

/// `qt_scaleForTransform` (qtransform.cpp): `(scale, tx_noshear)`.
fn scale_for_transform(t: &Transform) -> (f64, bool) {
    let ty = t.tx_type();
    if ty <= Tx::Translate {
        return (1.0, true);
    } else if ty == Tx::Scale {
        let x_scale = t.m11().abs();
        let y_scale = t.m22().abs();
        let scale = if x_scale < y_scale { y_scale } else { x_scale }; // qMax
        return (scale, fuzzy_compare(x_scale, y_scale));
    }
    // rotate then scale: compare columns
    let x_scale1 = t.m11() * t.m11() + t.m21() * t.m21();
    let y_scale1 = t.m12() * t.m12() + t.m22() * t.m22();
    // scale then rotate: compare rows
    let x_scale2 = t.m11() * t.m11() + t.m12() * t.m12();
    let y_scale2 = t.m21() * t.m21() + t.m22() * t.m22();
    // decide the order of rotate and scale operations
    if (x_scale1 - y_scale1).abs() > (x_scale2 - y_scale2).abs() {
        let scale = (if x_scale1 < y_scale1 { y_scale1 } else { x_scale1 }).sqrt();
        (scale, ty == Tx::Rotate && fuzzy_compare(x_scale1, y_scale1))
    } else {
        let scale = (if x_scale2 < y_scale2 { y_scale2 } else { x_scale2 }).sqrt();
        (scale, ty == Tx::Rotate && fuzzy_compare(x_scale2, y_scale2))
    }
}

/// `s->flags.fast_pen` as `QRasterPaintEngine::updatePen` computes it for a visible solid or dashed pen: the pen is drawn by the
/// cosmetic stroker (and only then). `solid_color` must not be fully transparent (`penData.blend` is null for that).
#[must_use]
pub fn is_fast_pen(state: &State) -> bool {
    if (state.solid_color >> 48) & 0xffff == 0 {
        return false;
    }
    let (txscale, tx_noshear) = scale_for_transform(&state.matrix);
    let cosmetic = state.pen.is_cosmetic();
    let pen_width = state.pen.width;
    (cosmetic && pen_width <= 1.0) || (!cosmetic && (tx_noshear || !state.antialiased) && pen_width * txscale <= 1.0)
}

/// `FDot16`.
type FDot16 = i64;

/// `toF26Dot6(x)`: `static_cast<int>((x) * 64.)`.
fn to_f26dot6(x: f64) -> i32 {
    (x * 64.0) as i32
}

fn fdot16_fixed_div(x: i32, y: i32) -> FDot16 {
    i64::from(x) * (1 << 16) / i64::from(y)
}

const CAP_BEGIN: i32 = 0x1;
const CAP_END: i32 = 0x2;

const TOP_TO_BOTTOM: i32 = 0x1;
const BOTTOM_TO_TOP: i32 = 0x2;
const LEFT_TO_RIGHT: i32 = 0x4;
const RIGHT_TO_LEFT: i32 = 0x8;
const VERTICAL_MASK: i32 = 0x3;
const HORIZONTAL_MASK: i32 = 0xc;

const NSPANS: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy, Debug)]
struct PointF {
    x: f64,
    y: f64,
}

/// `QT_FT_Span`.
#[derive(Clone, Copy, Debug)]
struct Span {
    x: i32,
    len: i32,
    y: i32,
    coverage: i32,
}

type StrokeLine<'a, 'b> = fn(&mut Stroker<'a, 'b>, f64, f64, f64, f64, i32) -> bool;

/// `QCosmeticStroker`.
struct Stroker<'a, 'b> {
    state: &'a State,
    /// `clip` (device pixels, inclusive bounds as in `QRect`: `left..=right`).
    clip_x0: i32,
    clip_y0: i32,
    clip_right: i32,
    clip_bottom: i32,
    xmin: f64,
    xmax: f64,
    ymin: f64,
    ymax: f64,
    stroke: StrokeLine<'a, 'b>,
    draw_caps: bool,
    pattern: Vec<i32>,
    reverse_pattern: Vec<i32>,
    pattern_size: i32,
    pattern_length: i32,
    pattern_offset: i32,
    spans: Vec<Span>,
    opacity: i32,
    /// `color` (fast draw only).
    color: u32,
    /// `penData.solidColor.rgba()`, the colour `blend_color_argb` blends.
    span_color: u32,
    pixels: &'b mut [u32],
    ppl: i32,
    last_dir: i32,
    last_pixel: Point,
    last_axis_aligned: bool,
}

/// `DrawPixel`.
trait PixelOp {
    fn draw(s: &mut Stroker<'_, '_>, x: i32, y: i32, coverage: i32);
}

struct RegularPixel;
struct Argb32Pixel;
struct Argb32OpaquePixel;

impl Stroker<'_, '_> {
    fn in_clip(&self, x: i32, y: i32) -> bool {
        !(x < self.clip_x0 || x > self.clip_right || y < self.clip_y0 || y > self.clip_bottom)
    }

    /// `blend(current_span, spans, &state->penData)` followed by `current_span = 0` where the C++ does that.
    fn flush(&mut self) {
        let color = self.span_color;
        let width = self.ppl;
        for sp in &self.spans {
            let row = i64::from(sp.y) * i64::from(width) + i64::from(sp.x);
            for i in 0..sp.len {
                let idx = row + i64::from(i);
                if let Some(px) = usize::try_from(idx).ok().and_then(|n| self.pixels.get_mut(n)) {
                    *px = blend_solid_source_over(*px, color, sp.coverage as u32);
                }
            }
        }
        self.spans.clear();
    }
}

/// `comp_func_solid_SourceOver` for one pixel (`blend_color_argb` with `funcSolid(target, 1, color, coverage)`).
fn blend_solid_source_over(dest: u32, color: u32, const_alpha: u32) -> u32 {
    if const_alpha == 255 && q_alpha(color) == 255 {
        return color;
    }
    let c = if const_alpha != 255 { byte_mul(color, const_alpha) } else { color };
    let d = byte_mul(dest, 255 - q_alpha(c));
    c.wrapping_add(d)
}

impl PixelOp for RegularPixel {
    fn draw(s: &mut Stroker<'_, '_>, x: i32, y: i32, coverage: i32) {
        if !s.in_clip(x, y) {
            return;
        }
        if let Some(last) = s.spans.last() {
            let lastx = last.x + last.len;
            let lasty = last.y;
            if s.spans.len() == NSPANS || y < lasty || (y == lasty && x < lastx) {
                s.flush();
            }
        }
        s.spans.push(Span { x, len: 1, y, coverage: (coverage * s.opacity) >> 8 });
    }
}

impl PixelOp for Argb32Pixel {
    fn draw(s: &mut Stroker<'_, '_>, x: i32, y: i32, coverage: i32) {
        if !s.in_clip(x, y) {
            return;
        }
        let offset = i64::from(x) + i64::from(s.ppl) * i64::from(y);
        let c = byte_mul(s.color, coverage as u32);
        if let Some(px) = usize::try_from(offset).ok().and_then(|n| s.pixels.get_mut(n)) {
            *px = source_over(*px, c);
        }
    }
}

impl PixelOp for Argb32OpaquePixel {
    fn draw(s: &mut Stroker<'_, '_>, x: i32, y: i32, _coverage: i32) {
        if !s.in_clip(x, y) {
            return;
        }
        let offset = i64::from(x) + i64::from(s.ppl) * i64::from(y);
        let color = s.color;
        if let Some(px) = usize::try_from(offset).ok().and_then(|n| s.pixels.get_mut(n)) {
            *px = source_over(*px, color);
        }
    }
}

/// `Dasher` / `NoDasher`.
trait Dash {
    fn new(s: &mut Stroker<'_, '_>, reverse: bool, start: i32, stop: i32) -> Self;
    fn on(&self) -> bool;
    fn adjust(&mut self, s: &Stroker<'_, '_>);
}

struct Dasher {
    reverse: bool,
    offset: i32,
    dash_index: i32,
    dash_on: i32,
}

impl Dasher {
    fn pattern<'s>(&self, s: &'s Stroker<'_, '_>) -> &'s [i32] {
        if self.reverse { &s.reverse_pattern } else { &s.pattern }
    }
}

impl Dash for Dasher {
    fn new(s: &mut Stroker<'_, '_>, reverse: bool, start: i32, stop: i32) -> Dasher {
        let delta = stop - start;
        let mut d = Dasher { reverse, offset: 0, dash_index: 0, dash_on: 0 };
        if reverse {
            d.offset = s.pattern_length - s.pattern_offset - delta - ((start & 63) - 32);
            d.dash_on = 0;
        } else {
            d.offset = s.pattern_offset - ((start & 63) - 32);
            d.dash_on = 1;
        }
        d.offset %= s.pattern_length;
        if d.offset < 0 {
            d.offset += s.pattern_length;
        }

        d.dash_index = 0;
        {
            let pattern = d.pattern(s);
            while d.dash_index < s.pattern_size - 1 && d.offset >= pattern[d.dash_index as usize] {
                d.dash_index += 1;
            }
        }

        s.pattern_offset += delta;
        s.pattern_offset %= s.pattern_length;
        d
    }

    fn on(&self) -> bool {
        (self.dash_index + self.dash_on) & 1 != 0
    }

    fn adjust(&mut self, s: &Stroker<'_, '_>) {
        self.offset += 64;
        if self.offset >= self.pattern(s)[self.dash_index as usize] {
            self.dash_index += 1;
            self.dash_index %= s.pattern_size;
        }
        self.offset %= s.pattern_length;
    }
}

struct NoDasher;

impl Dash for NoDasher {
    fn new(_s: &mut Stroker<'_, '_>, _reverse: bool, _start: i32, _stop: i32) -> NoDasher {
        NoDasher
    }
    fn on(&self) -> bool {
        true
    }
    fn adjust(&mut self, _s: &Stroker<'_, '_>) {}
}

fn swap_caps(caps: i32) -> i32 {
    ((caps & CAP_BEGIN) << 1) | ((caps & CAP_END) >> 1)
}

/// `capAdjust`: adjust the line by half a pixel.
fn cap_adjust(caps: i32, x1: &mut i32, x2: &mut i32, y: &mut FDot16, yinc: FDot16) {
    if caps & CAP_BEGIN != 0 {
        *x1 -= 32;
        *y -= yinc >> 1;
    }
    if caps & CAP_END != 0 {
        *x2 += 32;
    }
}

/// `drawLine<drawPixel, Dasher>`: "The hard part about this is dropout control and avoiding double drawing of points when the
/// drawing shifts from horizontal to vertical or back." The return value is the result of `clipLine` ("false" = completely
/// outside the device rect) or whether something was drawn.
fn draw_line_aliased<P: PixelOp, D: Dash>(
    stroker: &mut Stroker<'_, '_>,
    mut rx1: f64,
    mut ry1: f64,
    mut rx2: f64,
    mut ry2: f64,
    mut caps: i32,
) -> bool {
    let mut did_draw = (rx2 - rx1).abs() + (ry2 - ry1).abs() >= 1.0;

    if stroker.clip_line(&mut rx1, &mut ry1, &mut rx2, &mut ry2) {
        return true;
    }

    let mut x1 = to_f26dot6(rx1);
    let mut y1 = to_f26dot6(ry1);
    let mut x2 = to_f26dot6(rx2);
    let mut y2 = to_f26dot6(ry2);

    let dx = (x2 - x1).abs();
    let dy = (y2 - y1).abs();

    let mut last = stroker.last_pixel;

    if dx < dy {
        // vertical
        let mut dir = TOP_TO_BOTTOM;

        let mut swapped = false;
        if y1 > y2 {
            swapped = true;
            std::mem::swap(&mut y1, &mut y2);
            std::mem::swap(&mut x1, &mut x2);
            caps = swap_caps(caps);
            dir = BOTTOM_TO_TOP;
        }
        let xinc = fdot16_fixed_div(x2 - x1, y2 - y1);
        let mut x: FDot16 = i64::from(x1) * (1 << 10);

        if (stroker.last_dir ^ VERTICAL_MASK) == dir {
            caps |= if swapped { CAP_END } else { CAP_BEGIN };
        }

        cap_adjust(caps, &mut y1, &mut y2, &mut x, xinc);

        let mut y = (y1 + 32) >> 6;
        let mut ys = (y2 + 32) >> 6;
        let round = if xinc > 0 { 32 } else { 0 };

        // If capAdjust made us round away from what calculateLastPoint gave us, round back the other way so we start and end on
        // the right point.
        if (caps & CAP_BEGIN != 0) && stroker.last_pixel.y == y + 1 {
            y += 1;
        }

        if y != ys {
            x += (i64::from((y * (1 << 6)) + round - y1) * xinc) >> 6;

            // calculate first and last pixel and perform dropout control
            let mut first = Point { x: (x >> 16) as i32, y };
            last.x = ((x + i64::from(ys - y - 1) * xinc) >> 16) as i32;
            last.y = ys - 1;
            if swapped {
                std::mem::swap(&mut first, &mut last);
            }

            let axis_aligned = xinc.abs() < (1 << 14);
            if stroker.last_pixel.x > i32::MIN {
                if first.x == stroker.last_pixel.x && first.y == stroker.last_pixel.y {
                    // remove duplicated pixel
                    if swapped {
                        ys -= 1;
                    } else {
                        y += 1;
                        x += xinc;
                    }
                } else if stroker.last_dir != dir
                    && ((axis_aligned && stroker.last_axis_aligned && stroker.last_pixel.x != first.x && stroker.last_pixel.y != first.y)
                        || ((stroker.last_pixel.x - first.x).abs() > 1 || (stroker.last_pixel.y - first.y).abs() > 1))
                {
                    // have a missing pixel, insert it
                    if swapped {
                        ys += 1;
                    } else {
                        y -= 1;
                        x -= xinc;
                    }
                } else if stroker.last_dir == dir
                    && ((stroker.last_pixel.x - first.x).abs() <= 1 && (stroker.last_pixel.y - first.y).abs() > 1)
                {
                    x += xinc >> 1;
                    if swapped {
                        last.x = (x >> 16) as i32;
                    } else {
                        last.x = ((x + i64::from(ys - y - 1) * xinc) >> 16) as i32;
                    }
                }
            }
            stroker.last_dir = dir;
            stroker.last_axis_aligned = axis_aligned;

            let mut dasher = D::new(stroker, swapped, y * (1 << 6), ys * (1 << 6));

            loop {
                if dasher.on() {
                    P::draw(stroker, (x >> 16) as i32, y, 255);
                }
                dasher.adjust(stroker);
                x += xinc;
                y += 1;
                if y >= ys {
                    break;
                }
            }
            did_draw = true;
        }
    } else {
        // horizontal
        if dx == 0 {
            return true;
        }

        let mut dir = LEFT_TO_RIGHT;

        let mut swapped = false;
        if x1 > x2 {
            swapped = true;
            std::mem::swap(&mut x1, &mut x2);
            std::mem::swap(&mut y1, &mut y2);
            caps = swap_caps(caps);
            dir = RIGHT_TO_LEFT;
        }
        let yinc = fdot16_fixed_div(y2 - y1, x2 - x1);
        let mut y: FDot16 = i64::from(y1) * (1 << 10);

        if (stroker.last_dir ^ HORIZONTAL_MASK) == dir {
            caps |= if swapped { CAP_END } else { CAP_BEGIN };
        }

        cap_adjust(caps, &mut x1, &mut x2, &mut y, yinc);

        let mut x = (x1 + 32) >> 6;
        let mut xs = (x2 + 32) >> 6;
        let round = if yinc > 0 { 32 } else { 0 };

        // If capAdjust made us round away from what calculateLastPoint gave us, round back the other way so we start and end on
        // the right point.
        if (caps & CAP_BEGIN != 0) && stroker.last_pixel.x == x + 1 {
            x += 1;
        }

        if x != xs {
            y += (i64::from((x * (1 << 6)) + round - x1) * yinc) >> 6;

            // calculate first and last pixel to perform dropout control
            let mut first = Point { x, y: (y >> 16) as i32 };
            last.x = xs - 1;
            last.y = ((y + i64::from(xs - x - 1) * yinc) >> 16) as i32;
            if swapped {
                std::mem::swap(&mut first, &mut last);
            }

            let axis_aligned = yinc.abs() < (1 << 14);
            if stroker.last_pixel.x > i32::MIN {
                if first.x == stroker.last_pixel.x && first.y == stroker.last_pixel.y {
                    // remove duplicated pixel
                    if swapped {
                        xs -= 1;
                    } else {
                        x += 1;
                        y += yinc;
                    }
                } else if stroker.last_dir != dir
                    && ((axis_aligned && stroker.last_axis_aligned && stroker.last_pixel.x != first.x && stroker.last_pixel.y != first.y)
                        || ((stroker.last_pixel.x - first.x).abs() > 1 || (stroker.last_pixel.y - first.y).abs() > 1))
                {
                    // have a missing pixel, insert it
                    if swapped {
                        xs += 1;
                    } else {
                        x -= 1;
                        y -= yinc;
                    }
                } else if stroker.last_dir == dir
                    && ((stroker.last_pixel.x - first.x).abs() <= 1 && (stroker.last_pixel.y - first.y).abs() > 1)
                {
                    y += yinc >> 1;
                    if swapped {
                        last.y = (y >> 16) as i32;
                    } else {
                        last.y = ((y + i64::from(xs - x - 1) * yinc) >> 16) as i32;
                    }
                }
            }
            stroker.last_dir = dir;
            stroker.last_axis_aligned = axis_aligned;

            let mut dasher = D::new(stroker, swapped, x * (1 << 6), xs * (1 << 6));

            loop {
                if dasher.on() {
                    P::draw(stroker, x, (y >> 16) as i32, 255);
                }
                dasher.adjust(stroker);
                y += yinc;
                x += 1;
                if x >= xs {
                    break;
                }
            }
            did_draw = true;
        }
    }
    stroker.last_pixel = last;
    did_draw
}

/// `drawLineAA<drawPixel, Dasher>`.
fn draw_line_aa<P: PixelOp, D: Dash>(
    stroker: &mut Stroker<'_, '_>,
    mut rx1: f64,
    mut ry1: f64,
    mut rx2: f64,
    mut ry2: f64,
    mut caps: i32,
) -> bool {
    if stroker.clip_line(&mut rx1, &mut ry1, &mut rx2, &mut ry2) {
        return true;
    }

    let mut x1 = to_f26dot6(rx1);
    let mut y1 = to_f26dot6(ry1);
    let mut x2 = to_f26dot6(rx2);
    let mut y2 = to_f26dot6(ry2);

    let dx = x2 - x1;
    let dy = y2 - y1;

    // `static_cast<quint8>(v >> 8)`
    let alpha_of = |v: FDot16| -> u32 { u32::from((v >> 8) as u8) };

    if dx.abs() < dy.abs() {
        // vertical
        let xinc = fdot16_fixed_div(dx, dy);

        let mut swapped = false;
        if y1 > y2 {
            std::mem::swap(&mut y1, &mut y2);
            std::mem::swap(&mut x1, &mut x2);
            swapped = true;
            caps = swap_caps(caps);
        }

        let mut x: FDot16 = i64::from(x1 - 32) * (1 << 10);
        x -= (i64::from((y1 & 63) - 32) * xinc) >> 6;

        cap_adjust(caps, &mut y1, &mut y2, &mut x, xinc);

        let mut dasher = D::new(stroker, swapped, y1, y2);

        let mut y = y1 >> 6;
        let ys = y2 >> 6;

        let alpha_start: i32;
        let alpha_end: i32;
        if y == ys {
            alpha_start = y2 - y1;
            alpha_end = 0;
        } else {
            alpha_start = 64 - (y1 & 63);
            alpha_end = y2 & 63;
        }

        // draw first pixel
        if dasher.on() {
            let alpha = alpha_of(x);
            P::draw(stroker, (x >> 16) as i32, y, (((255 - alpha).wrapping_mul(alpha_start as u32)) >> 6) as i32);
            P::draw(stroker, (x >> 16) as i32 + 1, y, ((alpha.wrapping_mul(alpha_start as u32)) >> 6) as i32);
        }
        dasher.adjust(stroker);
        x += xinc;
        y += 1;
        if y < ys {
            loop {
                if dasher.on() {
                    let alpha = alpha_of(x);
                    P::draw(stroker, (x >> 16) as i32, y, (255 - alpha) as i32);
                    P::draw(stroker, (x >> 16) as i32 + 1, y, alpha as i32);
                }
                dasher.adjust(stroker);
                x += xinc;
                y += 1;
                if y >= ys {
                    break;
                }
            }
        }
        // draw last pixel
        if alpha_end != 0 && dasher.on() {
            let alpha = alpha_of(x);
            P::draw(stroker, (x >> 16) as i32, y, (((255 - alpha).wrapping_mul(alpha_end as u32)) >> 6) as i32);
            P::draw(stroker, (x >> 16) as i32 + 1, y, ((alpha.wrapping_mul(alpha_end as u32)) >> 6) as i32);
        }
    } else {
        // horizontal
        if dx == 0 {
            return true;
        }

        let yinc = fdot16_fixed_div(dy, dx);

        let mut swapped = false;
        if x1 > x2 {
            std::mem::swap(&mut x1, &mut x2);
            std::mem::swap(&mut y1, &mut y2);
            swapped = true;
            caps = swap_caps(caps);
        }

        let mut y: FDot16 = i64::from(y1 - 32) * (1 << 10);
        y -= (i64::from((x1 & 63) - 32) * yinc) >> 6;

        cap_adjust(caps, &mut x1, &mut x2, &mut y, yinc);

        let mut dasher = D::new(stroker, swapped, x1, x2);

        let mut x = x1 >> 6;
        let xs = x2 >> 6;

        let alpha_start: i32;
        let alpha_end: i32;
        if x == xs {
            alpha_start = x2 - x1;
            alpha_end = 0;
        } else {
            alpha_start = 64 - (x1 & 63);
            alpha_end = x2 & 63;
        }

        // draw first pixel
        if dasher.on() {
            let alpha = alpha_of(y);
            P::draw(stroker, x, (y >> 16) as i32, (((255 - alpha).wrapping_mul(alpha_start as u32)) >> 6) as i32);
            P::draw(stroker, x, (y >> 16) as i32 + 1, ((alpha.wrapping_mul(alpha_start as u32)) >> 6) as i32);
        }
        dasher.adjust(stroker);
        y += yinc;
        x += 1;
        // draw line
        if x < xs {
            loop {
                if dasher.on() {
                    let alpha = alpha_of(y);
                    P::draw(stroker, x, (y >> 16) as i32, (255 - alpha) as i32);
                    P::draw(stroker, x, (y >> 16) as i32 + 1, alpha as i32);
                }
                dasher.adjust(stroker);
                y += yinc;
                x += 1;
                if x >= xs {
                    break;
                }
            }
        }
        // draw last pixel
        if alpha_end != 0 && dasher.on() {
            let alpha = alpha_of(y);
            P::draw(stroker, x, (y >> 16) as i32, (((255 - alpha).wrapping_mul(alpha_end as u32)) >> 6) as i32);
            P::draw(stroker, x, (y >> 16) as i32 + 1, ((alpha.wrapping_mul(alpha_end as u32)) >> 6) as i32);
        }
    }
    true
}

const ALIASED: i32 = 0;
const ANTI_ALIASED: i32 = 1;
const SOLID: i32 = 0;
const DASHED: i32 = 2;
const REGULAR_DRAW: i32 = 0;
const FAST_DRAW: i32 = 4;

/// `strokeLine(strokeSelection)`.
fn stroke_line<'a, 'b>(stroke_selection: i32) -> StrokeLine<'a, 'b> {
    match stroke_selection {
        x if x == ALIASED | SOLID | REGULAR_DRAW => draw_line_aliased::<RegularPixel, NoDasher> as StrokeLine<'a, 'b>,
        x if x == ALIASED | SOLID | FAST_DRAW => draw_line_aliased::<Argb32OpaquePixel, NoDasher> as StrokeLine<'a, 'b>,
        x if x == ALIASED | DASHED | REGULAR_DRAW => draw_line_aliased::<RegularPixel, Dasher> as StrokeLine<'a, 'b>,
        x if x == ALIASED | DASHED | FAST_DRAW => draw_line_aliased::<Argb32OpaquePixel, Dasher> as StrokeLine<'a, 'b>,
        x if x == ANTI_ALIASED | SOLID | REGULAR_DRAW => draw_line_aa::<RegularPixel, NoDasher> as StrokeLine<'a, 'b>,
        x if x == ANTI_ALIASED | SOLID | FAST_DRAW => draw_line_aa::<Argb32Pixel, NoDasher> as StrokeLine<'a, 'b>,
        x if x == ANTI_ALIASED | DASHED | REGULAR_DRAW => draw_line_aa::<RegularPixel, Dasher> as StrokeLine<'a, 'b>,
        _ => draw_line_aa::<Argb32Pixel, Dasher> as StrokeLine<'a, 'b>,
    }
}

/// `QPointF * QTransform`.
fn map(m: &Transform, x: f64, y: f64) -> PointF {
    let (x, y) = m.map(x, y);
    PointF { x, y }
}

impl<'a, 'b> Stroker<'a, 'b> {
    /// `QCosmeticStroker::QCosmeticStroker(s, dr, dr_unclipped)` + `setup()`.
    fn new(state: &'a State, device_rect: IRect, device_rect_unclipped: IRect, target: &'b mut Target<'_>) -> Stroker<'a, 'b> {
        // setup(): a rectangle clip makes `blend = unclipped_blend` and intersects the clip
        let mut clip = device_rect;
        let fast = if let Some(r) = state.rect_clip {
            if !r.is_empty() {
                clip = clip.intersect(r);
                true
            } else {
                false
            }
        } else {
            false
        };
        // memory safety only: never write outside the buffer
        clip = clip.intersect(IRect::new(0, 0, target.width, target.height));

        let mut stroke_selection = 0;
        if fast {
            stroke_selection |= FAST_DRAW;
        }
        if state.antialiased {
            stroke_selection |= ANTI_ALIASED;
        }

        let mut pattern = Vec::new();
        let mut reverse_pattern = Vec::new();
        let mut pattern_size = 0;
        let mut pattern_length = 0;
        if let Some(pen_pattern) = state.pen.dash.as_ref().filter(|p| !p.is_empty() && p.len() <= 1024) {
            pattern_size = pen_pattern.len() as i32;
            pattern_length = 0;
            for v in pen_pattern {
                pattern_length += ((v * 64.0) as i32).clamp(1, 65536);
                pattern.push(pattern_length);
            }
            pattern_length = 0;
            for v in pen_pattern.iter().rev() {
                pattern_length += ((v * 64.0) as i32).clamp(1, 65536);
                reverse_pattern.push(pattern_length);
            }
            stroke_selection |= DASHED;
        }

        let stroke = stroke_line(stroke_selection);

        let width = state.pen.width;
        let mut opacity;
        if width == 0.0 {
            opacity = 256;
        } else if state.pen.is_cosmetic() {
            opacity = (256.0 * width) as i32;
        } else {
            let (txscale, _) = scale_for_transform(&state.matrix);
            opacity = (256.0 * width * txscale) as i32;
        }
        opacity = opacity.clamp(0, 256);

        let draw_caps = state.pen.cap != Cap::Flat;

        let mut color = 0;
        if stroke_selection & FAST_DRAW != 0 {
            color = to_argb32(multiply_alpha256(state.solid_color, opacity as u32));
        }

        let ppl = target.width;
        Stroker {
            state,
            clip_x0: clip.x0,
            clip_y0: clip.y0,
            clip_right: clip.x1 - 1,
            clip_bottom: clip.y1 - 1,
            // line drawing produces different results with different clips, so we need to clip consistently when painting to
            // the same device; setup FP clip bounds
            xmin: f64::from(device_rect_unclipped.x0 - 1),
            xmax: f64::from(device_rect_unclipped.x1 - 1 + 2),
            ymin: f64::from(device_rect_unclipped.y0 - 1),
            ymax: f64::from(device_rect_unclipped.y1 - 1 + 2),
            stroke,
            draw_caps,
            pattern,
            reverse_pattern,
            pattern_size,
            pattern_length,
            pattern_offset: 0,
            spans: Vec::with_capacity(NSPANS),
            opacity,
            color,
            span_color: rgba8_of_rgba64(state.solid_color),
            pixels: &mut *target.pixels,
            ppl,
            last_dir: 0,
            last_pixel: Point { x: i32::MIN, y: i32::MIN },
            last_axis_aligned: false,
        }
    }

    /// Returns true if the whole line gets clipped away.
    fn clip_line(&mut self, x1: &mut f64, y1: &mut f64, x2: &mut f64, y2: &mut f64) -> bool {
        if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
            return true;
        }
        // basic/rough clipping is done in floating point coordinates to avoid integer overflow problems.
        'clipped: {
            if *x1 < self.xmin {
                if *x2 <= self.xmin {
                    break 'clipped;
                }
                *y1 += (*y2 - *y1) / (*x2 - *x1) * (self.xmin - *x1);
                *x1 = self.xmin;
            } else if *x1 > self.xmax {
                if *x2 >= self.xmax {
                    break 'clipped;
                }
                *y1 += (*y2 - *y1) / (*x2 - *x1) * (self.xmax - *x1);
                *x1 = self.xmax;
            }
            if *x2 < self.xmin {
                self.last_pixel.x = i32::MIN;
                *y2 += (*y2 - *y1) / (*x2 - *x1) * (self.xmin - *x2);
                *x2 = self.xmin;
            } else if *x2 > self.xmax {
                self.last_pixel.x = i32::MIN;
                *y2 += (*y2 - *y1) / (*x2 - *x1) * (self.xmax - *x2);
                *x2 = self.xmax;
            }

            if *y1 < self.ymin {
                if *y2 <= self.ymin {
                    break 'clipped;
                }
                *x1 += (*x2 - *x1) / (*y2 - *y1) * (self.ymin - *y1);
                *y1 = self.ymin;
            } else if *y1 > self.ymax {
                if *y2 >= self.ymax {
                    break 'clipped;
                }
                *x1 += (*x2 - *x1) / (*y2 - *y1) * (self.ymax - *y1);
                *y1 = self.ymax;
            }
            if *y2 < self.ymin {
                self.last_pixel.x = i32::MIN;
                *x2 += (*x2 - *x1) / (*y2 - *y1) * (self.ymin - *y2);
                *y2 = self.ymin;
            } else if *y2 > self.ymax {
                self.last_pixel.x = i32::MIN;
                *x2 += (*x2 - *x1) / (*y2 - *y1) * (self.ymax - *y2);
                *y2 = self.ymax;
            }

            return false;
        }
        self.last_pixel.x = i32::MIN;
        true
    }

    fn call_stroke(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, caps: i32) -> bool {
        let f = self.stroke;
        f(self, x1, y1, x2, y2, caps)
    }

    /// `QCosmeticStroker::drawLine`.
    fn draw_line(&mut self, p1: (f64, f64), p2: (f64, f64)) {
        let start = map(&self.state.matrix, p1.0, p1.1);
        let end = map(&self.state.matrix, p2.0, p2.1);

        if start.x == end.x && start.y == end.y {
            self.draw_points(&[p1]);
            return;
        }

        self.pattern_offset = (self.state.pen.dash_offset * 64.0) as i32;
        self.last_pixel.x = i32::MIN;
        self.last_pixel.y = i32::MIN;

        let caps = if self.draw_caps { CAP_BEGIN | CAP_END } else { 0 };
        self.call_stroke(start.x, start.y, end.x, end.y, caps);

        self.flush();
    }

    /// `QCosmeticStroker::drawPoints` (the `QPoint` overload gives the same values: the conversion to double is exact).
    fn draw_points(&mut self, points: &[(f64, f64)]) {
        for &(x, y) in points {
            let p = map(&self.state.matrix, x, y);
            RegularPixel::draw(self, p.x.floor() as i32, p.y.floor() as i32, 255);
        }
        self.flush();
    }

    /// `QCosmeticStroker::calculateLastPoint`: determines the direction and last pixel of the closing segment of a closed
    /// contour for dropout control of its first segment.
    fn calculate_last_point(&mut self, mut rx1: f64, mut ry1: f64, mut rx2: f64, mut ry2: f64) {
        self.last_pixel.x = i32::MIN;
        self.last_pixel.y = i32::MIN;

        if self.clip_line(&mut rx1, &mut ry1, &mut rx2, &mut ry2) {
            return;
        }

        let mut x1 = to_f26dot6(rx1);
        let mut y1 = to_f26dot6(ry1);
        let mut x2 = to_f26dot6(rx2);
        let mut y2 = to_f26dot6(ry2);

        let dx = (x2 - x1).abs();
        let dy = (y2 - y1).abs();

        if dx < dy {
            // vertical
            let mut swapped = false;
            if y1 > y2 {
                swapped = true;
                std::mem::swap(&mut y1, &mut y2);
                std::mem::swap(&mut x1, &mut x2);
            }
            let xinc = fdot16_fixed_div(x2 - x1, y2 - y1);
            let mut x: FDot16 = i64::from(x1) * (1 << 10);

            let y = (y1 + 32) >> 6;
            let ys = (y2 + 32) >> 6;

            let round = if xinc > 0 { 32 } else { 0 };
            if y != ys {
                x += (i64::from((y * (1 << 6)) + round - y1) * xinc) >> 6;

                if swapped {
                    self.last_pixel.x = (x >> 16) as i32;
                    self.last_pixel.y = y;
                    self.last_dir = BOTTOM_TO_TOP;
                } else {
                    self.last_pixel.x = ((x + i64::from(ys - y - 1) * xinc) >> 16) as i32;
                    self.last_pixel.y = ys - 1;
                    self.last_dir = TOP_TO_BOTTOM;
                }
                self.last_axis_aligned = xinc.abs() < (1 << 14);
            }
        } else {
            // horizontal
            if dx == 0 {
                return;
            }

            let mut swapped = false;
            if x1 > x2 {
                swapped = true;
                std::mem::swap(&mut x1, &mut x2);
                std::mem::swap(&mut y1, &mut y2);
            }
            let yinc = fdot16_fixed_div(y2 - y1, x2 - x1);
            let mut y: FDot16 = i64::from(y1) * (1 << 10);

            let x = (x1 + 32) >> 6;
            let xs = (x2 + 32) >> 6;

            let round = if yinc > 0 { 32 } else { 0 };
            if x != xs {
                y += (i64::from((x * (1 << 6)) + round - x1) * yinc) >> 6;

                if swapped {
                    self.last_pixel.x = x;
                    self.last_pixel.y = (y >> 16) as i32;
                    self.last_dir = RIGHT_TO_LEFT;
                } else {
                    self.last_pixel.x = xs - 1;
                    self.last_pixel.y = ((y + i64::from(xs - x - 1) * yinc) >> 16) as i32;
                    self.last_dir = LEFT_TO_RIGHT;
                }
                self.last_axis_aligned = yinc.abs() < (1 << 14);
            }
        }
    }

    /// `QCosmeticStroker::drawPath`.
    fn draw_path(&mut self, path: &VectorPath) {
        if path.is_empty() {
            return;
        }
        let points = &path.points;
        let m = self.state.matrix.clone();

        if let Some(types) = &path.types {
            let end = types.len().min(points.len());
            let mut ti = 0usize;

            while ti < end {
                let start = ti;
                let mut p = map(&m, points[start].0, points[start].1);
                self.pattern_offset = (self.state.pen.dash_offset * 64.0) as i32;
                self.last_pixel.x = i32::MIN;
                self.last_pixel.y = i32::MIN;

                // subPath(): find out if the subpath is closed
                let mut e = ti + 1;
                while e < end {
                    if types[e] == ElementType::MoveTo {
                        break;
                    }
                    e += 1;
                }
                let offset = e - start - 1;
                let closed = points[start].0 == points[start + offset].0 && points[start].1 == points[start + offset].1;
                if closed {
                    // p[-4], p[-3] and p[-2], p[-1] relative to the element after the subpath
                    if e >= 2 {
                        let a = points[e - 2];
                        let b = points[e - 1];
                        let p1 = map(&m, a.0, a.1);
                        let p2 = map(&m, b.0, b.1);
                        self.calculate_last_point(p1.x, p1.y, p2.x, p2.y);
                    }
                }
                let mut caps = if !closed && self.draw_caps { CAP_BEGIN } else { 0 };

                ti += 1;

                while ti < e {
                    let p2 = map(&m, points[ti].0, points[ti].1);
                    match types[ti] {
                        ElementType::MoveTo | ElementType::CurveToData => {
                            // Q_ASSERT(!"Logic error"): the C++ does not advance either; a well-formed path never gets here
                            ti = e;
                        }
                        ElementType::LineTo => {
                            if !closed && self.draw_caps && ti == e - 1 {
                                caps |= CAP_END;
                            }
                            self.call_stroke(p.x, p.y, p2.x, p2.y, caps);
                            p = p2;
                            ti += 1;
                        }
                        ElementType::CurveTo => {
                            if !closed && self.draw_caps && ti + 3 == e {
                                caps |= CAP_END;
                            }
                            if ti + 2 >= end {
                                ti = e;
                                continue;
                            }
                            let p3 = map(&m, points[ti + 1].0, points[ti + 1].1);
                            let p4 = map(&m, points[ti + 2].0, points[ti + 2].1);
                            self.render_cubic(p, p2, p3, p4, caps);
                            p = p4;
                            ti += 3;
                        }
                    }
                    caps = 0;
                }
                ti = ti.max(e);
            }
        } else {
            // simple polygon
            let mut p = map(&m, points[0].0, points[0].1);
            let moved_to = p;
            self.pattern_offset = (self.state.pen.dash_offset * 64.0) as i32;
            self.last_pixel.x = i32::MIN;
            self.last_pixel.y = i32::MIN;

            let n = points.len();
            // handle closed path case
            let closed = path.has_implicit_close() || (points[0].0 == points[n - 1].0 && points[0].1 == points[n - 1].1);
            let mut caps = if !closed && self.draw_caps { CAP_BEGIN } else { 0 };
            if closed {
                let p2 = if points[0].0 == points[n - 1].0 && points[0].1 == points[n - 1].1 && n > 2 {
                    map(&m, points[n - 2].0, points[n - 2].1)
                } else {
                    map(&m, points[n - 1].0, points[n - 1].1)
                };
                self.calculate_last_point(p2.x, p2.y, p.x, p.y);
            }

            let fast_pen_aliased = !self.state.antialiased;
            let mut i = 1usize;
            while i < n {
                let p2 = map(&m, points[i].0, points[i].1);

                if !closed && self.draw_caps && i == n - 1 {
                    caps |= CAP_END;
                }

                let move_next_start = self.call_stroke(p.x, p.y, p2.x, p2.y, caps);

                // fix for gaps in polylines with fastpen and aliased in a sequence of points with small distances: if current
                // point p2 has been dropped out, keep last non dropped point p. However, if the line was completely outside the
                // devicerect, we still need to update p to avoid drawing the line after this one from a bad starting position.
                if !fast_pen_aliased || move_next_start || i == 1 || i == n - 1 {
                    p = p2;
                }
                i += 1;
                caps = 0;
            }
            if path.has_implicit_close() {
                self.call_stroke(p.x, p.y, moved_to.x, moved_to.y, 0);
            }
        }

        self.flush();
    }

    /// `QCosmeticStroker::renderCubic`.
    fn render_cubic(&mut self, p1: PointF, p2: PointF, p3: PointF, p4: PointF, caps: i32) {
        const MAX_SUB_DIVISIONS: i32 = 6;
        let mut points = [PointF { x: 0.0, y: 0.0 }; 3 * MAX_SUB_DIVISIONS as usize + 4];

        points[3] = p1;
        points[2] = p2;
        points[1] = p3;
        points[0] = p4;

        self.render_cubic_subdivision(&mut points, 0, MAX_SUB_DIVISIONS, caps);
    }

    /// `QCosmeticStroker::renderCubicSubdivision` (`points` + `base` = the C++ `points` pointer).
    fn render_cubic_subdivision(&mut self, points: &mut [PointF], base: usize, mut level: i32, caps: i32) {
        if level != 0 {
            let dx = points[base + 3].x - points[base].x;
            let dy = points[base + 3].y - points[base].y;
            let len = 0.25 * (dx.abs() + dy.abs());

            if (dx * (points[base].y - points[base + 2].y) - dy * (points[base].x - points[base + 2].x)).abs() >= len
                || (dx * (points[base].y - points[base + 1].y) - dy * (points[base].x - points[base + 1].x)).abs() >= len
            {
                split_cubic(&mut points[base..]);

                level -= 1;
                self.render_cubic_subdivision(points, base + 3, level, caps & CAP_BEGIN);
                self.render_cubic_subdivision(points, base, level, caps & CAP_END);
                return;
            }
        }

        self.call_stroke(points[base + 3].x, points[base + 3].y, points[base].x, points[base].y, caps);
    }
}

fn split_cubic(points: &mut [PointF]) {
    let half = 0.5;

    points[6].x = points[3].x;
    let mut c = points[1].x;
    let mut d = points[2].x;
    let mut a = (points[0].x + c) * half;
    points[1].x = a;
    let mut b = (points[3].x + d) * half;
    points[5].x = b;
    c = (c + d) * half;
    a = (a + c) * half;
    points[2].x = a;
    b = (b + c) * half;
    points[4].x = b;
    points[3].x = (a + b) * half;

    points[6].y = points[3].y;
    c = points[1].y;
    d = points[2].y;
    a = (points[0].y + c) * half;
    points[1].y = a;
    b = (points[3].y + d) * half;
    points[5].y = b;
    c = (c + d) * half;
    a = (a + c) * half;
    points[2].y = a;
    b = (b + c) * half;
    points[4].y = b;
    points[3].y = (a + b) * half;
}

/// `QCosmeticStroker stroker(s, d->deviceRect, d->deviceRectUnclipped); stroker.drawPath(path);` (`QRasterPaintEngine::stroke`
/// when `s->flags.fast_pen`; see [`is_fast_pen`]). `device_rect` is both rectangles (no clip set).
pub fn draw_path(state: &State, device_rect: IRect, target: &mut Target<'_>, path: &VectorPath) {
    if (state.solid_color >> 48) & 0xffff == 0 {
        // penData.blend is null: QRasterPaintEngine::stroke returns
        return;
    }
    let mut stroker = Stroker::new(state, device_rect, device_rect, target);
    stroker.draw_path(path);
}

/// `QCosmeticStroker::drawLine(p1, p2)` (as `drawLines` calls it).
pub fn draw_line(state: &State, device_rect: IRect, target: &mut Target<'_>, p1: (f64, f64), p2: (f64, f64)) {
    if (state.solid_color >> 48) & 0xffff == 0 {
        return;
    }
    let mut stroker = Stroker::new(state, device_rect, device_rect, target);
    stroker.draw_line(p1, p2);
}

/// `QCosmeticStroker::drawPoints` (both overloads).
pub fn draw_points(state: &State, device_rect: IRect, target: &mut Target<'_>, points: &[(f64, f64)]) {
    if (state.solid_color >> 48) & 0xffff == 0 {
        return;
    }
    let mut stroker = Stroker::new(state, device_rect, device_rect, target);
    stroker.draw_points(points);
}

/// A line `(p1, p2)` for [`draw_lines`].
pub type Line = ((f64, f64), (f64, f64));

/// `QRasterPaintEngine::drawLines`: one stroker for all lines (`stroker.drawLine(l.p1(), l.p2())` for each).
pub fn draw_lines(state: &State, device_rect: IRect, target: &mut Target<'_>, lines: &[Line]) {
    if (state.solid_color >> 48) & 0xffff == 0 {
        return;
    }
    let mut stroker = Stroker::new(state, device_rect, device_rect, target);
    for &(p1, p2) in lines {
        stroker.draw_line(p1, p2);
    }
}
