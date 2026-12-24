//! The part of `QPainter` + `QRasterPaintEngine` that QSvgRenderer exercises: state (transform, pen, brush, opacity,
//! composition mode, render hints), `drawPath`, `drawRoundedRect`, `drawEllipse`, fills through the outline mapper and the
//! gray scan converter, strokes through `QStroker`, span blending into an ARGB32_Premultiplied image.
//!
//! Sources: qpainter.cpp, qpaintengineex.cpp (`stroke`, `draw`, `drawRoundedRect`, `drawEllipse`), qpaintengine_raster.cpp
//! (`fill`, `stroke`, `updatePen`, `rasterize`), qoutlinemapper.cpp, qdrawhelper.cpp (`blend_color_argb`,
//! `blend_vertical_gradient_argb`).

use super::bezier::{Bezier, PointF};
use super::color::{byte_mul, premultiply_with_extra_alpha, Color};
use super::gradient::{color_table32, gradient_clamp, LinearGradient, Spread, GRADIENT_STOPTABLE_SIZE};
use super::gray::{self, ClipBox, Outline, Span, Vector};
use super::path::{ElementType, FillRule, PainterPath, VectorPath};
use super::stroker::{self, CapStyle, JoinStyle, StrokeSink, Stroker};
use super::transform::{fuzzy_compare, RectF, Transform, Tx};

/// `QImage::Format_ARGB32_Premultiplied`.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: i32,
    pub height: i32,
    pub data: Vec<u32>,
}

impl Image {
    #[must_use]
    pub fn new(width: i32, height: i32) -> Image {
        Image { width, height, data: vec![0; (width.max(0) as usize) * (height.max(0) as usize)] }
    }

    /// Like [`Image::new`] for a size that comes from a file: `None` when the pixel count does not fit.
    #[must_use]
    pub fn try_new(width: i32, height: i32) -> Option<Image> {
        let len = (width.max(0) as usize).checked_mul(height.max(0) as usize)?;
        (len <= isize::MAX as usize / 4).then(|| Image { width, height, data: vec![0; len] })
    }
}

#[derive(Clone, Debug)]
pub enum BrushStyle {
    None,
    Solid(Color),
    LinearGradient(LinearGradient),
}

#[derive(Clone, Debug)]
pub struct Brush {
    pub style: BrushStyle,
    /// `QBrush::transform()`
    pub transform: Transform,
}

impl Brush {
    #[must_use]
    pub fn none() -> Brush {
        Brush { style: BrushStyle::None, transform: Transform::new() }
    }
    #[must_use]
    pub fn solid(c: Color) -> Brush {
        Brush { style: BrushStyle::Solid(c), transform: Transform::new() }
    }
    #[must_use]
    pub fn is_none(&self) -> bool {
        matches!(self.style, BrushStyle::None)
    }
}

#[derive(Clone, Debug)]
pub struct Pen {
    pub brush: Brush,
    /// `QPen::widthF()`
    pub width: f64,
    pub cap: CapStyle,
    pub join: JoinStyle,
    pub miter_limit: f64,
    pub cosmetic: bool,
    /// `Qt::NoPen` when false (style != SolidLine).
    pub solid: bool,
}

impl Pen {
    /// `QPen(Qt::NoBrush, 1, Qt::SolidLine, Qt::FlatCap, Qt::SvgMiterJoin)` with miterLimit 4 (QSvgNode::initPainter).
    #[must_use]
    pub fn svg_default() -> Pen {
        Pen { brush: Brush::none(), width: 1.0, cap: CapStyle::Flat, join: JoinStyle::SvgMiter, miter_limit: 4.0, cosmetic: false, solid: true }
    }
    /// `QPen::isCosmetic()`
    #[must_use]
    pub fn is_cosmetic(&self) -> bool {
        self.cosmetic || self.width == 0.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositionMode {
    SourceOver,
    DestinationOut,
}

#[derive(Clone, Debug)]
struct State {
    world: Transform,
    pen: Pen,
    brush: Brush,
    opacity: f64,
    mode: CompositionMode,
    antialiased: bool,
}

pub struct Painter<'a> {
    pub image: &'a mut Image,
    st: State,
    stack: Vec<State>,
    /// Qt code paths the port does not have yet were asked for (each entry names one); empty for every picture of the panel
    /// once the step is complete.
    pub unsupported: Vec<String>,
}

/// `QPainter::drawRoundedRect(.., Qt::RelativeSize)` input.
#[derive(Clone, Copy, Debug)]
pub struct RoundedRect {
    pub rect: RectF,
    pub x_radius: f64,
    pub y_radius: f64,
}

const KAPPA: f64 = 0.552_284_749_8;

/// `qt_scaleForTransform(transform, &scale)`: `(scale, tx_noshear)`.
#[must_use]
pub fn scale_for_transform(t: &Transform) -> (f64, bool) {
    let ty = t.tx_type();
    if ty <= Tx::Translate {
        return (1.0, true);
    } else if ty == Tx::Scale {
        let x_scale = t.m11().abs();
        let y_scale = t.m22().abs();
        let scale = if x_scale < y_scale { y_scale } else { x_scale };
        return (scale, fuzzy_compare(x_scale, y_scale));
    }
    let x_scale1 = t.m11() * t.m11() + t.m21() * t.m21();
    let y_scale1 = t.m12() * t.m12() + t.m22() * t.m22();
    let x_scale2 = t.m11() * t.m11() + t.m12() * t.m12();
    let y_scale2 = t.m21() * t.m21() + t.m22() * t.m22();
    if (x_scale1 - y_scale1).abs() > (x_scale2 - y_scale2).abs() {
        let s = (if x_scale1 < y_scale1 { y_scale1 } else { x_scale1 }).sqrt();
        (s, ty == Tx::Rotate && fuzzy_compare(x_scale1, y_scale1))
    } else {
        let s = (if x_scale2 < y_scale2 { y_scale2 } else { x_scale2 }).sqrt();
        (s, ty == Tx::Rotate && fuzzy_compare(x_scale2, y_scale2))
    }
}

/// What a brush becomes for the span blend (`QSpanData::setup`).
enum Fill {
    Solid(u32),
    /// Vertical linear gradient with `txop <= TxScale`: `blend_vertical_gradient_argb`.
    VerticalGradient { table: Vec<u32>, spread: Spread, yinc: i32, off: i32 },
    /// Any other linear gradient: `blend_src_generic` with `qt_fetch_linear_gradient`.
    Gradient(Box<GradientData>),
}

/// `QSpanData` fields a linear gradient needs (`m11..dy` = the inverse matrix of `setupMatrix`).
struct GradientData {
    table: Vec<u32>,
    spread: Spread,
    /// `LinearGradientValues`
    dx: f64,
    dy: f64,
    off: f64,
    l: f64,
    m11: f64,
    m12: f64,
    m13: f64,
    m21: f64,
    m22: f64,
    m23: f64,
    m33: f64,
    tdx: f64,
    tdy: f64,
    /// `gradient.alphaColor`
    alpha_color: bool,
}

fn rect_intersects(a: &RectF, b: &RectF) -> bool {
    // QRectF::intersects
    let (mut l1, mut r1) = (a.x, a.x);
    if a.w < 0.0 {
        l1 += a.w;
    } else {
        r1 += a.w;
    }
    if l1 == r1 {
        return false;
    }
    let (mut l2, mut r2) = (b.x, b.x);
    if b.w < 0.0 {
        l2 += b.w;
    } else {
        r2 += b.w;
    }
    if l2 == r2 {
        return false;
    }
    if l1 >= r2 || l2 >= r1 {
        return false;
    }
    let (mut t1, mut b1) = (a.y, a.y);
    if a.h < 0.0 {
        t1 += a.h;
    } else {
        b1 += a.h;
    }
    if t1 == b1 {
        return false;
    }
    let (mut t2, mut b2) = (b.y, b.y);
    if b.h < 0.0 {
        t2 += b.h;
    } else {
        b2 += b.h;
    }
    if t2 == b2 {
        return false;
    }
    !(t1 >= b2 || t2 >= b1)
}

/// `QPointF::operator==` (fuzzy)
fn point_eq(a: (f64, f64), b: (f64, f64)) -> bool {
    let eq = |p: f64, q: f64| if p == 0.0 || q == 0.0 { super::transform::fuzzy_is_null(p - q) } else { fuzzy_compare(p, q) };
    eq(a.0, b.0) && eq(a.1, b.1)
}

/// `QVectorPath::isRect` for a polygon of `points`
fn is_rect_polygon(pts: &[(f64, f64)]) -> bool {
    let n = pts.len();
    (n == 5 && pts[0] == pts[4] && pts[0].0 == pts[3].0 && pts[1].0 == pts[2].0 && pts[0].1 == pts[1].1 && pts[2].1 == pts[3].1 && pts[0].0 != pts[1].0 && pts[0].1 != pts[2].1)
        || (n == 4 && pts[0].0 == pts[3].0 && pts[1].0 == pts[2].0 && pts[0].1 == pts[1].1 && pts[2].1 == pts[3].1 && pts[0].0 != pts[1].0 && pts[0].1 != pts[2].1)
}

fn rect_contains_point(r: &RectF, x: f64, y: f64) -> bool {
    // QRectF::contains(QPointF)
    let (mut l, mut rr) = (r.x, r.x);
    if r.w < 0.0 {
        l += r.w;
    } else {
        rr += r.w;
    }
    if l == rr {
        return false;
    }
    if x < l || x > rr {
        return false;
    }
    let (mut t, mut b) = (r.y, r.y);
    if r.h < 0.0 {
        t += r.h;
    } else {
        b += r.h;
    }
    if t == b {
        return false;
    }
    !(y < t || y > b)
}

fn q_round_f(d: f64) -> i32 {
    super::color::q_round(d)
}

/// How far (device px) an outline may reach over the picture before it is clipped: `mw` of `QOutlineMapper::setClipRect`.
const CLIP_MARGIN: f64 = 1024.0;

/// A rectangle by its edges, device px.
#[derive(Clone, Copy, Debug)]
struct Edges {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Edges {
    /// `m_clip_trigger_rect`: the device rectangle with [`CLIP_MARGIN`] on every side.
    fn around((x, y, w, h): (i32, i32, i32, i32)) -> Edges {
        let (x, y, w, h) = (f64::from(x), f64::from(y), f64::from(w), f64::from(h));
        Edges { left: x - CLIP_MARGIN, top: y - CLIP_MARGIN, right: x + w + CLIP_MARGIN, bottom: y + h + CLIP_MARGIN }
    }

    /// False for a point that is not a number too.
    fn contains(&self, (x, y): (f64, f64)) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// The part of a closed contour inside `edges` (Sutherland-Hodgman, one side after the other): what lay outside runs along the
/// edges, so every point inside keeps its winding number. Empty when the contour does not reach the inside. The scan converter walks
/// a sloping edge row by row, also where nothing is seen, so an outline must not reach further than this (`QOutlineMapper::clipElements`,
/// "avoid rasterizing outside cliprect"; it cuts with a path intersection at the device rectangle itself).
fn clip_contour(contour: &[(f64, f64)], edges: &Edges) -> Vec<(f64, f64)> {
    // what is not a number is 0 for the scan converter; beyond any coordinate a file can mean, differences stay finite
    let real = |v: f64| if v.is_nan() { 0.0 } else { v.clamp(-1e150, 1e150) };
    let mut points: Vec<(f64, f64)> = contour.iter().map(|&(x, y)| (real(x), real(y))).collect();
    type Swap = fn((f64, f64)) -> (f64, f64);
    let (as_is, swapped): (Swap, Swap) = (|p| p, |(x, y)| (y, x));
    // the coordinate a side is on comes first; `sign` turns "at most" into "at least"
    for (view, bound, sign) in [(as_is, edges.left, 1.0), (as_is, edges.right, -1.0), (swapped, edges.top, 1.0), (swapped, edges.bottom, -1.0)] {
        let inside = |p: (f64, f64)| (view(p).0 - bound) * sign >= 0.0;
        // from the inner end, whichever way the edge runs: two contours that share an edge are cut at the same point
        let cut = |inner: (f64, f64), outer: (f64, f64)| {
            let ((a, b), (c, d)) = (view(inner), view(outer));
            view((bound, b + (d - b) * ((bound - a) / (c - a))))
        };
        let Some(&last) = points.last() else { break };
        let mut from = last;
        let mut kept = Vec::with_capacity(points.len() + 4);
        for &to in &points {
            match (inside(from), inside(to)) {
                (true, true) => kept.push(to),
                (true, false) => kept.push(cut(from, to)),
                (false, true) => kept.extend([cut(to, from), to]),
                (false, false) => {}
            }
            from = to;
        }
        points = kept;
    }
    points
}

/// `QOutlineMapper::convertPath(QVectorPath)` + `endOutline`; a contour that reaches over [`Edges::around`] the picture is clipped.
struct Mapped {
    points: Vec<Vector>,
    tags: Vec<u8>,
    contours: Vec<i32>,
    flags: u32,
}

fn convert_path(vp: &VectorPath, m: &Transform, clip_rect: (i32, i32, i32, i32), curve_threshold: f64) -> Option<Mapped> {
    let mut elements: Vec<(f64, f64)> = Vec::with_capacity(vp.points.len() * 2);
    let mut types: Vec<ElementType> = Vec::with_capacity(vp.points.len() * 2);
    let mut subpath_start = 0usize;
    let count = vp.points.len();
    let vtypes = vp.types.as_ref();
    let clip = RectF::new(f64::from(clip_rect.0), f64::from(clip_rect.1), f64::from(clip_rect.2), f64::from(clip_rect.3));

    fn close_subpath(elements: &mut Vec<(f64, f64)>, types: &mut Vec<ElementType>, subpath_start: usize) {
        if !elements.is_empty() && elements[elements.len() - 1] != elements[subpath_start] {
            let pt = elements[subpath_start];
            elements.push(pt);
            types.push(ElementType::LineTo);
        }
    }

    if let Some(vt) = vtypes {
        let mut index = 0usize;
        while index < count {
            match vt[index] {
                ElementType::MoveTo => {
                    if index == count - 1 {
                        index += 1;
                        continue;
                    }
                    close_subpath(&mut elements, &mut types, subpath_start);
                    subpath_start = elements.len();
                    elements.push(vp.points[index]);
                    types.push(ElementType::MoveTo);
                }
                ElementType::LineTo => {
                    elements.push(vp.points[index]);
                    types.push(ElementType::LineTo);
                }
                ElementType::CurveTo => {
                    let (cp1, cp2, ep) = (vp.points[index], vp.points[index + 1], vp.points[index + 2]);
                    index += 2;
                    if elements.is_empty() {
                        index += 1;
                        continue;
                    }
                    let last = elements[elements.len() - 1];
                    let bezier = Bezier::from_points(
                        PointF { x: last.0, y: last.1 },
                        PointF { x: cp1.0, y: cp1.1 },
                        PointF { x: cp2.0, y: cp2.1 },
                        PointF { x: ep.0, y: ep.1 },
                    );
                    let mut outside = false;
                    let (mex, mey) = m.map(ep.0, ep.1);
                    if !rect_contains_point(&clip, mex, mey) {
                        let b = bezier.bounds();
                        let potential = m.map_rect(RectF::new(b.x, b.y, b.w, b.h));
                        outside = !rect_intersects(&potential, &clip);
                    }
                    if outside {
                        elements.push(ep);
                        types.push(ElementType::LineTo);
                    } else {
                        bezier.add_to_polygon(&mut elements, curve_threshold);
                        while types.len() < elements.len() {
                            types.push(ElementType::LineTo);
                        }
                    }
                }
                ElementType::CurveToData => {}
            }
            index += 1;
        }
    } else {
        elements.extend_from_slice(&vp.points);
    }
    close_subpath(&mut elements, &mut types, subpath_start);
    if elements.is_empty() {
        return None;
    }

    // transform
    if m.is_identity() {
        // nothing
    } else if m.tx_type() < Tx::Project {
        for e in &mut elements {
            *e = m.map(e.0, e.1);
        }
    } else {
        // projective transforms are not produced by QtSvg for the panel's pictures
        return None;
    }

    let mut points = Vec::with_capacity(elements.len());
    let mut contours: Vec<i32> = Vec::new();
    let fixed = |f: f64| -> i32 { q_round_f(f * 64.0) };
    let edges = Edges::around(clip_rect);
    let mut start = 0;
    while start < elements.len() {
        // a contour ends before the next `MoveTo`; a plain polygon (no types) is one
        let len = types[(start + 1).min(types.len())..].iter().position(|t| *t == ElementType::MoveTo).map_or(elements.len() - start, |n| n + 1);
        let contour = &elements[start..start + len];
        start += len;
        let clipped;
        let contour = if contour.iter().all(|p| edges.contains(*p)) {
            contour
        } else {
            clipped = clip_contour(contour, &edges);
            &clipped
        };
        if !contour.is_empty() {
            points.extend(contour.iter().map(|e| Vector { x: fixed(e.0), y: fixed(e.1) }));
            contours.push(points.len() as i32 - 1);
        }
    }
    if points.is_empty() {
        return None;
    }
    let tags = vec![gray::TAG_ON; points.len()];
    let flags = if vp.has_winding_fill() { 0 } else { gray::FLAG_EVEN_ODD_FILL };
    Some(Mapped { points, tags, contours, flags })
}

/// `StrokeHandler` of qpaintengineex.cpp.
#[derive(Default)]
struct StrokeHandler {
    pts: Vec<(f64, f64)>,
    types: Vec<ElementType>,
}

impl StrokeSink for StrokeHandler {
    fn move_to(&mut self, x: f64, y: f64) {
        self.pts.push((x, y));
        self.types.push(ElementType::MoveTo);
    }
    fn line_to(&mut self, x: f64, y: f64) {
        self.pts.push((x, y));
        self.types.push(ElementType::LineTo);
    }
    fn cubic_to(&mut self, c1: (f64, f64), c2: (f64, f64), e: (f64, f64)) {
        self.pts.push(c1);
        self.pts.push(c2);
        self.pts.push(e);
        self.types.push(ElementType::CurveTo);
        self.types.push(ElementType::CurveToData);
        self.types.push(ElementType::CurveToData);
    }
}

/// `funcSolid` for SourceOver / DestinationOut on ARGB32_Premultiplied (qcompositionfunctions.cpp).
fn blend_solid(dest: &mut [u32], color: u32, const_alpha: u32, mode: CompositionMode) {
    match mode {
        CompositionMode::SourceOver => {
            if (const_alpha & (color >> 24)) == 255 {
                for d in dest.iter_mut() {
                    *d = color;
                }
            } else {
                let mut c = color;
                if const_alpha != 255 {
                    c = byte_mul(c, const_alpha);
                }
                let ialpha = (!c) >> 24;
                for d in dest.iter_mut() {
                    *d = c.wrapping_add(byte_mul(*d, ialpha));
                }
            }
        }
        CompositionMode::DestinationOut => {
            let mut sai = (!color) >> 24;
            if const_alpha != 255 {
                sai = byte_mul_u8(sai, const_alpha);
                sai += 255 - const_alpha;
            }
            for d in dest.iter_mut() {
                *d = byte_mul(*d, sai);
            }
        }
    }
}

fn pixel_real_unclamped(g: &GradientData, v: f64) -> u32 {
    // GradientBase32::fetchSingle(qreal) = qt_gradient_pixel: int(pos * (size - 1) + 0.5)
    let ipos = (v * (GRADIENT_STOPTABLE_SIZE as f64 - 1.0) + 0.5) as i32;
    g.table[gradient_clamp(g.spread, ipos)]
}

/// `INTERPOLATE_PIXEL_255(x, a, y, b)` of qdrawhelper_p.h.
fn interpolate_pixel_255(x: u32, a: u32, y: u32, b: u32) -> u32 {
    let mut t = (x & 0x00ff_00ff).wrapping_mul(a).wrapping_add((y & 0x00ff_00ff).wrapping_mul(b));
    t = (t.wrapping_add((t >> 8) & 0x00ff_00ff).wrapping_add(0x0080_0080)) >> 8;
    t &= 0x00ff_00ff;
    let mut x2 = ((x >> 8) & 0x00ff_00ff).wrapping_mul(a).wrapping_add(((y >> 8) & 0x00ff_00ff).wrapping_mul(b));
    x2 = x2.wrapping_add((x2 >> 8) & 0x00ff_00ff).wrapping_add(0x0080_0080);
    x2 &= 0xff00_ff00;
    x2 | t
}

/// `comp_func_SourceOver(dest, src, 1, const_alpha)` / `comp_func_Source` for one pixel (qcompositionfunctions.cpp).
fn comp_pixel(d: u32, s: u32, const_alpha: u32, source_mode: bool) -> u32 {
    if source_mode {
        if const_alpha == 255 {
            return s;
        }
        let ia = 255 - const_alpha;
        return interpolate_pixel_255(s, const_alpha, d, ia);
    }
    if const_alpha == 255 {
        let a = s >> 24;
        if a == 255 {
            s
        } else if a == 0 {
            d
        } else {
            s.wrapping_add(byte_mul(d, (!s) >> 24))
        }
    } else {
        let sc = byte_mul(s, const_alpha);
        let dm = byte_mul(d, (!sc) >> 24);
        sc.wrapping_add(dm)
    }
}

/// `BYTE_MUL` on a scalar: `Argb32Operations::multiplyAlpha8bit(OptimalScalar, a)`.
fn byte_mul_u8(v: u32, a: u32) -> u32 {
    // scalar form of BYTE_MUL: (v * a + ((v * a) >> 8) + 0x80) >> 8
    let t = v * a;
    (t + (t >> 8) + 0x80) >> 8
}

impl<'a> Painter<'a> {
    #[must_use]
    pub fn new(image: &'a mut Image) -> Painter<'a> {
        Painter {
            image,
            st: State {
                world: Transform::new(),
                pen: Pen { brush: Brush::solid(Color::rgb(0, 0, 0)), width: 1.0, cap: CapStyle::Square, join: JoinStyle::Bevel, miter_limit: 2.0, cosmetic: false, solid: true },
                brush: Brush::none(),
                opacity: 1.0,
                mode: CompositionMode::SourceOver,
                antialiased: false,
            },
            stack: Vec::new(),
            unsupported: Vec::new(),
        }
    }

    pub fn save(&mut self) {
        self.stack.push(self.st.clone());
    }
    pub fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.st = s;
        }
    }
    pub fn set_antialiasing(&mut self, on: bool) {
        self.st.antialiased = on;
    }
    #[must_use]
    pub fn world_transform(&self) -> Transform {
        self.st.world.clone()
    }
    /// `setWorldTransform(t, combine)`.
    pub fn set_world_transform(&mut self, t: &Transform, combine: bool) {
        if combine {
            self.st.world = t.mul(&self.st.world);
        } else {
            self.st.world = t.clone();
        }
    }
    /// `QPainter::resetTransform()`
    pub fn reset_transform(&mut self) {
        self.st.world = Transform::new();
    }
    #[must_use]
    pub fn is_antialiased(&self) -> bool {
        self.st.antialiased
    }
    /// `QPainter::drawImage(QRect(x, y, w, h), image)` for an ARGB32_Premultiplied image at its own size, identity world
    /// transform, SourceOver: `QRasterPaintEnginePrivate::drawImage` with `qt_blend_argb32_on_argb32`.
    pub fn draw_image_over(&mut self, x: i32, y: i32, img: &Image) {
        let const_alpha = self.int_opacity();
        if const_alpha == 0 {
            return;
        }
        let m_alpha = ((const_alpha as u32) * 255) >> 8;
        for iy in 0..img.height {
            let dy = y + iy;
            if dy < 0 || dy >= self.image.height {
                continue;
            }
            for ix in 0..img.width {
                let dx = x + ix;
                if dx < 0 || dx >= self.image.width {
                    continue;
                }
                let s = img.data[(iy * img.width + ix) as usize];
                let d = &mut self.image.data[(dy * self.image.width + dx) as usize];
                if const_alpha == 256 || m_alpha == 255 {
                    if s >= 0xff00_0000 {
                        *d = s;
                    } else if s != 0 {
                        *d = s.wrapping_add(byte_mul(*d, (!s) >> 24));
                    }
                } else if s != 0 {
                    let sm = byte_mul(s, m_alpha);
                    *d = sm.wrapping_add(byte_mul(*d, (!sm) >> 24));
                }
            }
        }
    }
    pub fn translate(&mut self, dx: f64, dy: f64) {
        self.st.world.translate(dx, dy);
    }
    pub fn scale(&mut self, sx: f64, sy: f64) {
        self.st.world.scale(sx, sy);
    }
    #[must_use]
    pub fn pen(&self) -> &Pen {
        &self.st.pen
    }
    pub fn set_pen(&mut self, p: Pen) {
        self.st.pen = p;
    }
    #[must_use]
    pub fn brush(&self) -> &Brush {
        &self.st.brush
    }
    pub fn set_brush(&mut self, b: Brush) {
        self.st.brush = b;
    }
    #[must_use]
    pub fn opacity(&self) -> f64 {
        self.st.opacity
    }
    pub fn set_opacity(&mut self, o: f64) {
        self.st.opacity = o.clamp(0.0, 1.0);
    }
    pub fn set_composition_mode(&mut self, m: CompositionMode) {
        self.st.mode = m;
    }

    fn int_opacity(&self) -> i32 {
        (self.st.opacity * 256.0) as i32
    }

    fn device_rect(&self) -> (i32, i32, i32, i32) {
        (0, 0, self.image.width, self.image.height)
    }

    /// `QSpanData::setup` for the engine's brush / pen data. `None` = `blend == nullptr`.
    fn span_fill(&self, brush: &Brush, matrix_for_brush: &Transform) -> Option<Fill> {
        let alpha = self.int_opacity();
        match &brush.style {
            BrushStyle::None => None,
            BrushStyle::Solid(c) => {
                let sc = premultiply_with_extra_alpha(*c, alpha);
                if sc.alpha_f() <= 0.0 && self.st.mode == CompositionMode::SourceOver {
                    return None;
                }
                Some(Fill::Solid(sc.to_argb32()))
            }
            BrushStyle::LinearGradient(g) => {
                let table = color_table32(g, alpha);
                // updateMatrixData: brush.transform() * m (setupMatrix) or the translate-only shortcut
                let m = matrix_for_brush;
                let inv = if brush.transform.tx_type() > Tx::None {
                    let combined = brush.transform.mul(m);
                    let mut delta = Transform::new();
                    delta.translate(1.0 / 65536.0, 1.0 / 65536.0);
                    delta.mul(&combined).inverted().0
                } else if m.tx_type() <= Tx::Translate {
                    let mut t = Transform::new();
                    t.translate(-m.dx(), -m.dy());
                    t
                } else {
                    let mut delta = Transform::new();
                    delta.translate(1.0 / 65536.0, 1.0 / 65536.0);
                    delta.mul(m).inverted().0
                };
                let txop = inv.tx_type();
                if txop <= Tx::Scale && g.final_stop.0 == g.start.0 {
                    // getLinearGradientValues + calculate_fixed_gradient_factors
                    let mut dx = g.final_stop.0 - g.start.0;
                    let mut dy = g.final_stop.1 - g.start.1;
                    let l = dx * dx + dy * dy;
                    let mut off = 0.0;
                    if l != 0.0 {
                        dx /= l;
                        dy /= l;
                        off = -dx * g.start.0 - dy * g.start.1;
                    }
                    let gss = (GRADIENT_STOPTABLE_SIZE - 1) as f64;
                    let fixpt = 256.0;
                    let ryinc = dy * inv.m22() * gss * fixpt;
                    let roff = (dy * (inv.m22() * 0.5 + inv.dy()) + off) * gss * fixpt;
                    let limit = f64::from(i32::MAX) - fixpt;
                    if ryinc.abs() < limit && roff.abs() < limit {
                        return Some(Fill::VerticalGradient { table, spread: g.spread, yinc: ryinc as i32, off: roff as i32 });
                    }
                }
                let mut dx = g.final_stop.0 - g.start.0;
                let mut dy = g.final_stop.1 - g.start.1;
                let l = dx * dx + dy * dy;
                let mut off = 0.0;
                if l != 0.0 {
                    dx /= l;
                    dy /= l;
                    off = -dx * g.start.0 - dy * g.start.1;
                }
                let alpha_color = !g.stops.iter().all(|s| s.1.a == 0xffff) || alpha != 256;
                Some(Fill::Gradient(Box::new(GradientData {
                    table,
                    spread: g.spread,
                    dx,
                    dy,
                    off,
                    l,
                    m11: inv.m11(),
                    m12: inv.m12(),
                    m13: inv.m13(),
                    m21: inv.m21(),
                    m22: inv.m22(),
                    m23: inv.m23(),
                    m33: inv.m33(),
                    tdx: inv.dx(),
                    tdy: inv.dy(),
                    alpha_color,
                })))
            }
        }
    }

    fn blend_spans(&mut self, fill: &Fill, spans: &[Span]) {
        if let Fill::Gradient(g) = fill {
            self.blend_gradient_spans(g, spans);
            return;
        }
        let w = self.image.width;
        let mode = self.st.mode;
        for s in spans {
            if s.len == 0 || s.y < 0 || s.y >= self.image.height {
                continue;
            }
            let x0 = s.x.max(0);
            let x1 = (s.x + s.len as i32).min(w);
            if x1 <= x0 {
                continue;
            }
            let row = (s.y as usize) * (w as usize);
            let dest = &mut self.image.data[row + x0 as usize..row + x1 as usize];
            let color = match fill {
                Fill::Solid(c) => *c,
                Fill::Gradient(_) => unreachable!(),
                Fill::VerticalGradient { table, spread, yinc, off } => {
                    let fixed = yinc.wrapping_mul(s.y).wrapping_add(*off);
                    let ipos = (fixed.wrapping_add(128)) >> 8;
                    table[gradient_clamp(*spread, ipos)]
                }
            };
            blend_solid(dest, color, u32::from(s.coverage), mode);
        }
    }

    /// `blend_src_generic` -> `handleSpans<BlendSrcGeneric>` with `qt_fetch_linear_gradient` (qdrawhelper.cpp 4156, 3519).
    fn blend_gradient_spans(&mut self, g: &GradientData, spans: &[Span]) {
        const BUFFER_SIZE: i32 = 2048;
        if self.st.mode != CompositionMode::SourceOver {
            self.unsupported.push("gradient with another composition mode".into());
            return;
        }
        // getOperator: SourceOver with an opaque source becomes Source
        let source_mode = !g.alpha_color;
        let solid_source = source_mode; // op.mode == Source && const_alpha == 256
        let w = self.image.width;
        let n = spans.len();
        let mut c = 0usize;
        let mut coverage = 0i32;
        let mut src_buf = vec![0u32; BUFFER_SIZE as usize];
        while c < n {
            if spans[c].len == 0 {
                c += 1;
                continue;
            }
            let mut x = spans[c].x;
            let y = spans[c].y;
            let mut right = x + spans[c].len as i32;
            let fetch_dest = !solid_source || spans[c].coverage < 255;
            let mut i = c + 1;
            while i < n && spans[i].y == y && spans[i].x == right && fetch_dest == (!solid_source || spans[i].coverage < 255) {
                right += spans[i].len as i32;
                i += 1;
            }
            let mut length = right - x;
            while length > 0 {
                let mut l = length.min(BUFFER_SIZE);
                length -= l;
                let process_x = x;
                let process_length = l;
                self.fetch_linear_gradient(g, &mut src_buf, y, process_x, process_length);
                let mut offset = 0i32;
                while l > 0 {
                    if x == spans[c].x {
                        coverage = (i32::from(spans[c].coverage) * 256) >> 8;
                    }
                    let right_c = spans[c].x + spans[c].len as i32;
                    let len = l.min(right_c - x);
                    // handler.process: op.func(dest + offset, src + offset, len, coverage)
                    if y >= 0 && y < self.image.height {
                        let row = (y as usize) * (w as usize);
                        for k in 0..len {
                            let px = x + k;
                            if px < 0 || px >= w {
                                continue;
                            }
                            let d = &mut self.image.data[row + px as usize];
                            let s = src_buf[(offset + k) as usize];
                            *d = comp_pixel(*d, s, coverage as u32, source_mode);
                        }
                    }
                    l -= len;
                    x += len;
                    offset += len;
                    if x == right_c {
                        c += 1;
                    }
                }
            }
        }
    }

    /// `qt_fetch_linear_gradient_template<GradientBase32, uint>`
    fn fetch_linear_gradient(&self, g: &GradientData, buffer: &mut [u32], y: i32, x: i32, length: i32) {
        const FIXPT_SIZE: f64 = 256.0;
        let fixpt_max = (i32::MAX >> 9) as f64;
        let size = GRADIENT_STOPTABLE_SIZE as f64;
        let table_at = |ipos: i32| g.table[gradient_clamp(g.spread, ipos)];
        let pixel_fixed = |fixed: i32| table_at((fixed.wrapping_add(128)) >> 8);
        let pixel_real = |v: f64| table_at((v * (size - 1.0) + 0.5) as i32);
        let (mut t, mut inc);
        let mut affine = true;
        let (mut rx, mut ry) = (0.0f64, 0.0f64);
        if g.l == 0.0 {
            t = 0.0;
            inc = 0.0;
        } else {
            rx = g.m21 * (f64::from(y) + 0.5) + g.m11 * (f64::from(x) + 0.5) + g.tdx;
            ry = g.m22 * (f64::from(y) + 0.5) + g.m12 * (f64::from(x) + 0.5) + g.tdy;
            t = g.dx * rx + g.dy * ry + g.off;
            inc = g.dx * g.m11 + g.dy * g.m12;
            affine = g.m13 == 0.0 && g.m23 == 0.0;
            if affine {
                t *= size - 1.0;
                inc *= size - 1.0;
            }
        }
        let len = length as usize;
        if affine {
            if inc > -1e-5 && inc < 1e-5 {
                let v = if t.abs() < fixpt_max { pixel_fixed((t * FIXPT_SIZE) as i32) } else { pixel_real(t / size) };
                for b in &mut buffer[..len] {
                    *b = v;
                }
            } else if t.abs() < fixpt_max && inc.abs() < fixpt_max && (t + inc * f64::from(length)).abs() < fixpt_max {
                let mut t_fixed = (t * FIXPT_SIZE) as i32;
                let inc_fixed = (inc * FIXPT_SIZE) as i32;
                for b in &mut buffer[..len] {
                    *b = pixel_fixed(t_fixed);
                    t_fixed = t_fixed.wrapping_add(inc_fixed);
                }
            } else {
                for b in &mut buffer[..len] {
                    *b = pixel_real(t / size);
                    t += inc;
                }
            }
        } else {
            let mut rw = g.m23 * (f64::from(y) + 0.5) + g.m13 * (f64::from(x) + 0.5) + g.m33;
            for b in &mut buffer[..len] {
                let xx = rx / rw;
                let yy = ry / rw;
                let tt = (g.dx * xx + g.dy * yy) + g.off;
                *b = pixel_real_unclamped(g, tt);
                rx += g.m11;
                ry += g.m12;
                rw += g.m13;
                if rw == 0.0 {
                    rw += g.m13;
                }
            }
        }
    }

    /// `QRasterPaintEngine::fill(const QVectorPath &, const QBrush &)` for the antialiased painter.
    fn fill(&mut self, vp: &VectorPath, brush: &Brush) {
        if vp.is_empty() {
            return;
        }
        let matrix = self.st.world.clone();
        let Some(fill) = self.span_fill(brush, &matrix) else { return };
        let cp_rect = vp.control_point_rect();
        let path_device_rect = matrix.map_rect(cp_rect);
        let (dx, dy, dw, dh) = self.device_rect();
        let dev = RectF::new(f64::from(dx), f64::from(dy), f64::from(dw), f64::from(dh));
        if !rect_intersects(&path_device_rect, &dev) || !(path_device_rect.w > 0.0 && path_device_rect.h > 0.0) {
            return;
        }
        let (scale, _) = scale_for_transform(&matrix);
        let curve_threshold = if scale == 0.0 { 0.25 } else { 0.25 / scale };
        let Some(m) = convert_path(vp, &matrix, self.device_rect(), curve_threshold) else { return };
        let outline = Outline { points: &m.points, tags: &m.tags, contours: &m.contours, flags: m.flags };
        let clip = ClipBox { x_min: dx, y_min: dy, x_max: dx + dw, y_max: dy + dh };
        // the C code blends inside the span callback; collecting the batches first gives the same pixels (spans never
        // overlap within one render)
        let mut batches: Vec<Vec<Span>> = Vec::new();
        let done = gray::render(&outline, clip, &mut |spans: &[Span]| {
            batches.push(spans.to_vec());
        });
        // Qt draws what it had and says "Rasterization of primitive failed"
        if let Err(e) = done {
            crate::log::warn("raster-failed", &[("error", &format!("{e:?}"))]);
        }
        for b in &batches {
            self.blend_spans(&fill, b);
        }
    }

    /// `QPaintEngineEx::stroke` (the generic branch; fast pens and LinesHint go elsewhere, see `stroke`).
    fn stroke_generic(&mut self, vp: &VectorPath, pen: &Pen) {
        let width = if pen.width == 0.0 { 1.0 } else { pen.width };
        let mut stroker = Stroker::new(StrokeHandler::default());
        stroker.set_join_style(pen.join);
        stroker.set_cap_style(pen.cap);
        stroker.set_miter_limit(pen.miter_limit);
        stroker.set_stroke_width(width);
        stroker.set_force_open(vp.has_explicit_open());
        let m = &self.st.world;
        stroker.set_curve_threshold_from_transform(&stroker::Matrix { m11: m.m11(), m12: m.m12(), m21: m.m21(), m22: m.m22(), dx: m.dx(), dy: m.dy() });
        stroker.begin();
        let mut flags = VectorPath::WINDING_FILL;
        if vp.points.len() > 2 {
            flags |= VectorPath::NON_CONVEX_SHAPE;
        }
        if pen.cap == CapStyle::Round || pen.join == JoinStyle::Round {
            flags |= VectorPath::CURVED_SHAPE;
        }
        match &vp.types {
            Some(types) => {
                let mut i = 0usize;
                while i < vp.points.len() {
                    match types[i] {
                        ElementType::MoveTo => {
                            stroker.move_to(vp.points[i].0, vp.points[i].1);
                            i += 1;
                        }
                        ElementType::LineTo => {
                            stroker.line_to(vp.points[i].0, vp.points[i].1);
                            i += 1;
                        }
                        ElementType::CurveTo => {
                            let (a, b, c) = (vp.points[i], vp.points[i + 1], vp.points[i + 2]);
                            stroker.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
                            flags |= VectorPath::CURVED_SHAPE;
                            i += 3;
                        }
                        ElementType::CurveToData => {
                            i += 1;
                        }
                    }
                }
                if vp.has_implicit_close() {
                    stroker.line_to(vp.points[0].0, vp.points[0].1);
                }
            }
            None => {
                stroker.move_to(vp.points[0].0, vp.points[0].1);
                for p in &vp.points[1..] {
                    stroker.line_to(p.0, p.1);
                }
                if vp.has_implicit_close() {
                    stroker.line_to(vp.points[0].0, vp.points[0].1);
                }
            }
        }
        stroker.end();
        let handler = stroker.into_sink();
        if handler.types.is_empty() {
            return;
        }
        let stroke_path = VectorPath { points: handler.pts, types: Some(handler.types), hints: flags };
        self.fill(&stroke_path, &pen.brush);
    }

    /// `QRasterPaintEngine::stroke`.
    fn stroke(&mut self, vp: &VectorPath, pen: &Pen) {
        if vp.is_empty() || !pen.solid || pen.brush.is_none() {
            return;
        }
        let matrix = self.st.world.clone();
        let Some(_fill) = self.span_fill(&pen.brush, &matrix) else { return };
        let (txscale, tx_noshear) = scale_for_transform(&matrix);
        let cosmetic = pen.is_cosmetic();
        let pen_width = pen.width;
        let aa = self.st.antialiased;
        let fast_pen = (cosmetic && pen_width <= 1.0) || (!cosmetic && (tx_noshear || !aa) && pen_width * txscale <= 1.0);
        if fast_pen {
            self.stroke_cosmetic(vp, pen);
            return;
        }
        let non_complex_pen = pen.cap != CapStyle::Round && tx_noshear;
        if non_complex_pen && vp.shape() == VectorPath::LINES_HINT {
            self.stroke_lines_hint(vp, pen, &matrix, txscale);
            return;
        }
        self.stroke_generic(vp, pen);
    }

    /// The `LinesHint` branch of `QRasterPaintEngine::stroke`: every 2-point line through `QRasterizer::rasterizeLine`
    /// (solid pens; dashed lines are not translated).
    fn stroke_lines_hint(&mut self, vp: &VectorPath, pen: &Pen, matrix: &Transform, txscale: f64) {
        use super::rasterizer;
        let Some(fill) = self.span_fill(&pen.brush, matrix) else { return };
        let width = if pen.is_cosmetic() { if pen.width == 0.0 { 1.0 } else { pen.width } } else { pen.width * txscale };
        let (w, h) = (self.image.width, self.image.height);
        let mut batches: Vec<Vec<Span>> = Vec::new();
        let mut sink = |spans: &[rasterizer::Span]| {
            batches.push(spans.iter().map(|s| Span { x: s.x, y: s.y, len: s.len, coverage: s.coverage }).collect());
        };
        let clip = rasterizer::IRect { x: 0, y: 0, w, h };
        for pair in vp.points.as_chunks::<2>().0 {
            let (p1, p2) = (matrix.map(pair[0].0, pair[0].1), matrix.map(pair[1].0, pair[1].1));
            if point_eq(p1, p2) {
                if pen.cap != CapStyle::Flat {
                    let delta = (width / 2.0, 0.0);
                    rasterizer::rasterize_line((p1.0 - delta.0, p1.1 - delta.1), (p1.0 + delta.0, p1.1 + delta.1), 1.0, false, self.st.antialiased, clip, &mut sink);
                }
                continue;
            }
            let len = (p2.0 - p1.0).hypot(p2.1 - p1.1);
            rasterizer::rasterize_line(p1, p2, width / len, pen.cap == CapStyle::Square, self.st.antialiased, clip, &mut sink);
        }
        for b in &batches {
            self.blend_spans(&fill, b);
        }
    }

    /// `QPainter::drawLine(QLineF)`: `QRasterPaintEngine::drawLines`.
    pub fn draw_line(&mut self, p1: (f64, f64), p2: (f64, f64)) {
        let pen = self.st.pen.clone();
        if !pen.solid || pen.brush.is_none() {
            return;
        }
        let matrix = self.st.world.clone();
        let (txscale, tx_noshear) = scale_for_transform(&matrix);
        let cosmetic = pen.is_cosmetic();
        let fast_pen = (cosmetic && pen.width <= 1.0) || (!cosmetic && (tx_noshear || !self.st.antialiased) && pen.width * txscale <= 1.0);
        if fast_pen {
            self.stroke_cosmetic_line(&pen, p1, p2);
            return;
        }
        // QPaintEngineEx::drawLines: LinesHint path of one line through stroke()
        let vp = VectorPath { points: vec![p1, p2], types: Some(vec![ElementType::MoveTo, ElementType::LineTo]), hints: VectorPath::LINES_HINT };
        self.stroke(&vp, &pen);
    }

    /// `QPainter::drawPolygon(points, fillRule)` / `drawPolyline(points)`: `QRasterPaintEngine::drawPolygon`.
    pub fn draw_polygon(&mut self, points: &[(f64, f64)], winding: bool, polyline: bool) {
        if points.len() < 2 {
            return;
        }
        if !polyline && is_rect_polygon(points) {
            let (a, c) = (points[0], points[2]);
            self.draw_rect(RectF::new(a.0, a.1, c.0 - a.0, c.1 - a.1));
            return;
        }
        let flags = if polyline {
            VectorPath::POLYGON_HINT | VectorPath::EXPLICIT_OPEN
        } else if winding {
            VectorPath::POLYGON_HINT | VectorPath::WINDING_FILL | VectorPath::IMPLICIT_CLOSE
        } else {
            VectorPath::POLYGON_HINT | VectorPath::ODD_EVEN_FILL | VectorPath::IMPLICIT_CLOSE
        };
        let vp = VectorPath { points: points.to_vec(), types: None, hints: flags };
        if !polyline {
            let brush = self.st.brush.clone();
            if !brush.is_none() {
                self.fill(&vp, &brush);
            }
        }
        let pen = self.st.pen.clone();
        if pen.solid && !pen.brush.is_none() {
            self.stroke(&vp, &pen);
        }
    }

    /// `QCosmeticStroker::drawLine`
    fn stroke_cosmetic_line(&mut self, pen: &Pen, p1: (f64, f64), p2: (f64, f64)) {
        use super::cosmetic;
        let BrushStyle::Solid(c) = &pen.brush.style else {
            self.unsupported("cosmetic stroke with a gradient pen");
            return;
        };
        let int_opacity = self.int_opacity();
        let sc = premultiply_with_extra_alpha(*c, int_opacity);
        let solid_color = u64::from(sc.r) | (u64::from(sc.g) << 16) | (u64::from(sc.b) << 32) | (u64::from(sc.a) << 48);
        let state = cosmetic::State {
            matrix: self.st.world.clone(),
            antialiased: self.st.antialiased,
            pen: cosmetic::Pen {
                width: pen.width,
                cap: match pen.cap {
                    CapStyle::Flat => cosmetic::Cap::Flat,
                    CapStyle::Square => cosmetic::Cap::Square,
                    CapStyle::Round => cosmetic::Cap::Round,
                },
                dash: None,
                dash_offset: 0.0,
                cosmetic: pen.cosmetic,
            },
            solid_color,
            int_opacity,
            rect_clip: None,
        };
        let (w, h) = (self.image.width, self.image.height);
        let mut target = cosmetic::Target { pixels: &mut self.image.data, width: w, height: h };
        cosmetic::draw_line(&state, crate::render::frame::IRect::new(0, 0, w, h), &mut target, p1, p2);
    }

    /// `QCosmeticStroker stroker(s, d->deviceRect, d->deviceRectUnclipped); stroker.drawPath(path);`
    fn stroke_cosmetic(&mut self, vp: &VectorPath, pen: &Pen) {
        use super::cosmetic;
        let BrushStyle::Solid(c) = &pen.brush.style else {
            self.unsupported("cosmetic stroke with a gradient pen");
            return;
        };
        let int_opacity = self.int_opacity();
        let sc = premultiply_with_extra_alpha(*c, int_opacity);
        let solid_color = u64::from(sc.r) | (u64::from(sc.g) << 16) | (u64::from(sc.b) << 32) | (u64::from(sc.a) << 48);
        let state = cosmetic::State {
            matrix: self.st.world.clone(),
            antialiased: self.st.antialiased,
            pen: cosmetic::Pen {
                width: pen.width,
                cap: match pen.cap {
                    CapStyle::Flat => cosmetic::Cap::Flat,
                    CapStyle::Square => cosmetic::Cap::Square,
                    CapStyle::Round => cosmetic::Cap::Round,
                },
                dash: None,
                dash_offset: 0.0,
                cosmetic: pen.cosmetic,
            },
            solid_color,
            int_opacity,
            rect_clip: None,
        };
        let (w, h) = (self.image.width, self.image.height);
        let mut target = cosmetic::Target { pixels: &mut self.image.data, width: w, height: h };
        cosmetic::draw_path(&state, crate::render::frame::IRect::new(0, 0, w, h), &mut target, vp);
    }

    fn unsupported(&mut self, what: &str) {
        self.unsupported.push(what.to_string());
    }

    /// `QPaintEngineEx::draw(const QVectorPath &)`.
    fn draw(&mut self, vp: &VectorPath) {
        let brush = self.st.brush.clone();
        if !brush.is_none() {
            self.fill(vp, &brush);
        }
        let pen = self.st.pen.clone();
        if pen.solid && !pen.brush.is_none() {
            self.stroke(vp, &pen);
        }
    }

    /// `QPainter::drawPath` (extended engine: `QPaintEngineEx::drawPath`).
    pub fn draw_path(&mut self, path: &PainterPath) {
        if path.is_empty() {
            return;
        }
        let vp = path.vector_path();
        self.draw(&vp);
    }

    /// `QPainter::drawRoundedRect(rect, xRadius, yRadius, Qt::RelativeSize)`.
    pub fn draw_rounded_rect_relative(&mut self, r: RoundedRect) {
        let (mut xr, mut yr) = (r.x_radius, r.y_radius);
        if xr <= 0.0 || yr <= 0.0 {
            self.unsupported("drawRect (QRasterizer)");
            return;
        }
        let rect = r.rect;
        let (x1, x2, y1, y2) = (rect.x, rect.right(), rect.y, rect.bottom());
        xr = xr * rect.w / 200.0;
        yr = yr * rect.h / 200.0;
        xr = xr.min(rect.w / 2.0);
        yr = yr.min(rect.h / 2.0);
        let pts: Vec<(f64, f64)> = vec![
            (x1 + xr, y1),
            (x2 - xr, y1),
            (x2 - (1.0 - KAPPA) * xr, y1),
            (x2, y1 + (1.0 - KAPPA) * yr),
            (x2, y1 + yr),
            (x2, y2 - yr),
            (x2, y2 - (1.0 - KAPPA) * yr),
            (x2 - (1.0 - KAPPA) * xr, y2),
            (x2 - xr, y2),
            (x1 + xr, y2),
            (x1 + (1.0 - KAPPA) * xr, y2),
            (x1, y2 - (1.0 - KAPPA) * yr),
            (x1, y2 - yr),
            (x1, y1 + yr),
            (x1, y1 + (1.0 - KAPPA) * yr),
            (x1 + (1.0 - KAPPA) * xr, y1),
            (x1 + xr, y1),
        ];
        use ElementType::{CurveTo as C, CurveToData as D, LineTo as L, MoveTo as M};
        let types = vec![M, L, C, D, D, L, C, D, D, L, C, D, D, L, C, D, D];
        let vp = VectorPath { points: pts, types: Some(types), hints: VectorPath::ROUNDED_RECT_HINT };
        self.draw(&vp);
    }

    /// `QPainter::drawEllipse(QRectF)` (antialiased: `QPaintEngineEx::drawEllipse`).
    pub fn draw_ellipse(&mut self, r: RectF) {
        let rect = super::bezier::RectF { x: r.x, y: r.y, w: r.w, h: r.h };
        let mut curves: Vec<PointF> = Vec::new();
        let start = stroker::qt_curves_for_arc(&rect, 0.0, -360.0, &mut curves);
        if curves.is_empty() {
            return;
        }
        let mut pts = vec![(start.x, start.y)];
        pts.extend(curves.iter().map(|c| (c.x, c.y)));
        use ElementType::{CurveTo as C, CurveToData as D, MoveTo as M};
        let types = vec![M, C, D, D, C, D, D, C, D, D, C, D, D];
        let vp = VectorPath { points: pts, types: Some(types[..].to_vec()), hints: VectorPath::AREA_SHAPE | VectorPath::CURVED_SHAPE };
        self.draw(&vp);
    }

    /// `QPainter::drawRect(QRectF)`: `QRasterPaintEngine::drawRects` (QRasterizer; ported by the rasterizer module).
    pub fn draw_rect(&mut self, r: RectF) {
        use super::rasterizer;
        let matrix = self.st.world.clone();
        let (_, tx_noshear) = scale_for_transform(&matrix);
        if !tx_noshear {
            // QPaintEngineEx::drawRects(const QRectF *): the rectangle as a 5 point RectangleHint polygon through draw()
            let right = r.x + r.w;
            let bottom = r.y + r.h;
            let vp = VectorPath {
                points: vec![(r.x, r.y), (right, r.y), (right, bottom), (r.x, bottom), (r.x, r.y)],
                types: None,
                hints: VectorPath::RECTANGLE_HINT,
            };
            self.draw(&vp);
            return;
        }
        let brush = self.st.brush.clone();
        if let Some(fill) = self.span_fill(&brush, &matrix) {
            let rect = r.normalized();
            if !rect.is_empty() {
                let (ax, ay) = matrix.map((rect.x + rect.x) * 0.5, (rect.y + (rect.y + rect.h)) * 0.5);
                let (bx, by) = matrix.map(((rect.x + rect.w) + (rect.x + rect.w)) * 0.5, (rect.y + (rect.y + rect.h)) * 0.5);
                let (w, h) = (self.image.width, self.image.height);
                let mut batches: Vec<Vec<Span>> = Vec::new();
                rasterizer::rasterize_line(
                    (ax, ay),
                    (bx, by),
                    rect.h / rect.w,
                    false,
                    self.st.antialiased,
                    rasterizer::IRect { x: 0, y: 0, w, h },
                    &mut |spans: &[rasterizer::Span]| {
                        batches.push(spans.iter().map(|s| Span { x: s.x, y: s.y, len: s.len, coverage: s.coverage }).collect());
                    },
                );
                for b in &batches {
                    self.blend_spans(&fill, b);
                }
            }
        }
        let pen = self.st.pen.clone();
        if pen.solid && !pen.brush.is_none() {
            // QRectVectorPath: 4 points, RectangleHint | ImplicitClose
            let right = r.x + r.w;
            let bottom = r.y + r.h;
            let vp = VectorPath {
                points: vec![(r.x, r.y), (right, r.y), (right, bottom), (r.x, bottom)],
                types: None,
                hints: VectorPath::RECTANGLE_HINT | VectorPath::IMPLICIT_CLOSE,
            };
            self.stroke(&vp, &pen);
        }
    }

    /// `QPainter::fillPath`-like helper used by the mask code: fill `path` with `brush` (no pen).
    pub fn fill_path(&mut self, path: &PainterPath, brush: &Brush) {
        if path.is_empty() {
            return;
        }
        let vp = path.vector_path();
        self.fill(&vp, brush);
    }

    #[must_use]
    pub fn fill_rule_hint(rule: FillRule) -> bool {
        rule == FillRule::Winding
    }

    /// `QPainter::compositionMode()`.
    #[must_use]
    pub fn composition_mode(&self) -> CompositionMode {
        self.st.mode
    }

    /// `QRasterPaintEngine::alphaPenBlt` for an 8-bit coverage map (`depth == 8`, no clip but the device rect): the glyph bitmap `map`
    /// (`w` x `h`, rows `w` bytes apart) is blended at `(x, y)` with the pen colour `brush` (the pen of `QTextLine::draw` is
    /// `QPen(foreground brush, 0)`) through `QSpanData::setup` (painter opacity, composition mode) and the solid span function. The
    /// `fast_text` branch (`qt_alphamapblit_argb32` -> `blend_pixel`) and the span branch give the same bytes for a solid colour, so one
    /// code path (runs of equal non-zero coverage, as `alphaPenBlt` builds its spans) serves both. A brush that is not solid is
    /// not a text pen of the panel: recorded as unsupported.
    pub fn blend_a8_map(&mut self, brush: &Brush, x: i32, y: i32, w: usize, h: usize, map: &[u8]) {
        if !matches!(brush.style, BrushStyle::Solid(_)) {
            if !brush.is_none() {
                self.unsupported("text pen that is not a solid colour");
            }
            return;
        }
        let world = self.st.world.clone();
        let Some(fill) = self.span_fill(brush, &world) else { return };
        let mut spans: Vec<Span> = Vec::new();
        for row in 0..h {
            let line = &map[row * w..row * w + w];
            let mut col = 0;
            while col < w {
                let coverage = line[col];
                if coverage == 0 {
                    col += 1;
                    continue;
                }
                let start = col;
                col += 1;
                while col < w && line[col] == coverage {
                    col += 1;
                }
                spans.push(Span { x: x + start as i32, y: y + row as i32, len: (col - start) as u32, coverage });
            }
        }
        if !spans.is_empty() {
            self.blend_spans(&fill, &spans);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::svg::SvgDocument;
    use super::*;

    fn draw(body: &str, (w, h): (i32, i32)) -> Image {
        let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">{body}</svg>"##);
        let (image, unsupported) = SvgDocument::parse(svg.as_bytes()).expect("parses").render_scaled(w, h);
        assert_eq!(unsupported, Vec::<String>::new(), "{body}");
        image
    }

    fn path(d: &str, attributes: &str) -> String {
        format!(r##"<path d="{d}" fill="#48daf9" {attributes}/>"##)
    }

    /// FNV-1a of the pixels
    fn hash(image: &Image) -> u64 {
        image.data.iter().flat_map(|p| p.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    }

    /// Pictures whose outlines stay near the picture: their pixels are those of the port before outlines were clipped.
    #[test]
    fn an_outline_near_the_picture_is_drawn_as_it_always_was() {
        let pictures: [(&str, u64); 5] = [
            (r##"<rect x="3" y="2" width="40" height="20" rx="4" fill="#48daf9"/><circle cx="30" cy="16" r="9.3" fill="#ff5555" opacity="0.5"/>"##, 0xe281_e0bd_3a74_bdba),
            (r##"<path d="M4 40C10 -20 50 80 60 4L33.3 41.7z" fill="#fff" stroke="#1e66f5" stroke-width="2.5" stroke-linejoin="round"/>"##, 0x4f98_813e_c1bc_5348),
            (r##"<path d="M2 2H60V44H2zM10 10V36H50V10z" fill="#a6e3a1"/><polyline points="1,40 12,8.5 23,33 41,3 63,45" fill="none" stroke="#fff" stroke-width="1.7"/>"##, 0x500d_2fb3_8bc0_08df),
            // over the edges of the picture, inside the margin
            (r##"<path d="M-900 -30L70 20L20 1000z" fill="#f38ba8"/><ellipse cx="60" cy="48" rx="300" ry="21.5" fill="#fab387" fill-opacity="0.7"/>"##, 0x251c_b94a_76d2_6be9),
            (r##"<g transform="rotate(17 30 20) scale(0.8)"><path d="M0 0L30 5A12 9 20 0 1 44 30Q20 60 3 33z" fill="#cba6f7" stroke="#000"/></g>"##, 0x0db2_81c3_2cd7_c222),
        ];
        let drawn: Vec<u64> = pictures.iter().map(|(body, _)| hash(&draw(body, (64, 48)))).collect();
        let kept: Vec<u64> = pictures.iter().map(|p| p.1).collect();
        assert_eq!(drawn, kept, "{drawn:#018x?}");
    }

    /// A point far outside costs nothing and changes nothing that is seen: the shape cut by hand has the same pixels.
    #[test]
    fn a_shape_with_a_far_point_is_drawn_like_the_same_shape_cut_by_hand() {
        let same: [(&str, &str, &str); 7] = [
            ("M0 0L300 3e7L0 3e7Z", "M0 0L0.0104 1040L0 1040Z", ""),
            ("M0 0L5 30000000L10 0z", "M0 0L0.0001733 1040L9.9998267 1040L10 0z", ""),
            ("M0 0L4294967295 4294967295L0 4294967295z", "M0 0L1040 1040L0 1040z", ""),
            ("M3 4294967295L3 -4294967295L9.5 -4294967295L9.5 4294967295z", "M3 1000L3 -1000L9.5 -1000L9.5 1000z", ""),
            ("M-1e30 -1e30L1e30 -1e30L1e30 1e30L-1e30 1e30zM4 4L12 4L12 12L4 12z", "M0 0H16V16H0zM4 4L12 4L12 12L4 12z", r#"fill-rule="evenodd""#),
            ("M-1e9 -1e9L1e9 -1e9L1e9 1e9L-1e9 1e9zM4 4L4 12L12 12L12 4z", "M0 0H16V16H0zM4 4L4 12L12 12L12 4z", ""),
            ("M5 5L3e7 5", "M5 5L1040 5", r##"stroke="#fff" stroke-width="3""##),
        ];
        for (far, near, attributes) in same {
            assert_eq!(draw(&path(far, attributes), (16, 16)).data, draw(&path(near, attributes), (16, 16)).data, "{far}");
        }
    }

    fn outline(contours: &[Vec<(f64, f64)>], m: &Transform) -> Option<Mapped> {
        let mut vp = VectorPath { points: Vec::new(), types: Some(Vec::new()), hints: VectorPath::WINDING_FILL };
        for contour in contours {
            for (i, p) in contour.iter().enumerate() {
                vp.points.push(*p);
                vp.types.get_or_insert_default().push(if i == 0 { ElementType::MoveTo } else { ElementType::LineTo });
            }
        }
        convert_path(&vp, m, (0, 0, 16, 16), 0.25)
    }

    /// The scan converter takes a step for every row and column of an edge: none is longer than the picture and its margin.
    #[test]
    fn no_outline_reaches_further_than_the_margin() {
        let far = [0.0, 5.0, -3e7, 3e7, 4_294_967_295.0, -1e30, 1e128, f64::MAX, f64::INFINITY, f64::NEG_INFINITY, f64::NAN];
        let limit = (16 + 1024) * 64;
        for x in far {
            for y in far {
                for shape in [vec![(0.0, 0.0), (x, y), (0.0, y)], vec![(x, y), (8.0, 8.0), (y, x), (-x, 3.0)]] {
                    let Some(m) = outline(&[shape], &Transform::from_scale(1.5, 1.0)) else { continue };
                    assert!(m.points.iter().all(|p| (-1024 * 64..=limit).contains(&p.x) && (-1024 * 64..=limit).contains(&p.y)), "{x} {y}: {:?}", m.points);
                    assert_eq!((m.tags.len(), m.contours.last().copied()), (m.points.len(), Some(m.points.len() as i32 - 1)));
                }
            }
        }
    }

    #[test]
    fn a_contour_outside_is_dropped_and_its_neighbour_inside_is_not_touched() {
        let near = vec![(1.0, 1.0), (9.3, 2.0), (4.0, 1039.9), (1.0, 1.0)];
        let ident = Transform::new();
        let alone = outline(std::slice::from_ref(&near), &ident).expect("drawn").points;
        // past one side; past a corner without reaching it; all the way round it is another matter: that covers the picture
        let left = vec![(-5000.0, 3.0), (-1025.0, 900.0), (-9e9, 7.0)];
        let corner = vec![(1000.0, 3000.0), (3000.0, 1000.0), (3000.0, 3000.0)];
        for outside in [left, corner] {
            assert!(outline(std::slice::from_ref(&outside), &ident).is_none());
            let both = outline(&[outside, near.clone()], &ident).expect("drawn");
            assert_eq!((both.points, both.contours), (alone.clone(), vec![3]));
        }
        let round = vec![(-9e9, -9e9), (9e9, -9e9), (9e9, 9e9), (-9e9, 9e9)];
        assert_eq!(outline(&[round], &ident).expect("drawn").points.len(), 4);
        // a contour that only touches the corner has no area there
        let touching = vec![(1040.0, 1040.0), (5000.0, 1040.0), (1040.0, 5000.0)];
        assert!(outline(&[touching], &ident).is_none_or(|m| m.points.iter().all(|p| *p == Vector { x: 1040 * 64, y: 1040 * 64 })));
    }

    /// Nested, crossing and opposite contours: both fill rules see the winding number they saw.
    #[test]
    fn clipping_keeps_the_winding_number_of_every_point_of_the_picture() {
        fn winding(contour: &[(f64, f64)], (x, y): (f64, f64)) -> i32 {
            let ends = contour.iter().zip(contour.iter().cycle().skip(1));
            ends.map(|(a, b)| {
                if (a.1 <= y) == (b.1 <= y) || a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1)) <= x { 0 } else if a.1 <= y { 1 } else { -1 }
            })
            .sum()
        }
        let edges = Edges::around((0, 0, 16, 16));
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = |span: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as f64 / f64::from(1u32 << 31) - 0.5) * 2.0 * span
        };
        let mut wound = 0;
        for round in 0..4000 {
            let span = [60.0, 1500.0, 4000.0, 1e6][round % 4];
            let contour: Vec<(f64, f64)> = (0..3 + round % 7).map(|_| (random(span), random(span))).collect();
            let clipped = clip_contour(&contour, &edges);
            for _ in 0..8 {
                let p = (8.0 + random(8.0), 8.0 + random(8.0));
                let want = winding(&contour, p);
                wound += i32::from(want != 0);
                assert_eq!(winding(&clipped, p), want, "{p:?} of {contour:?}");
            }
        }
        assert!(wound > 1000, "the shapes cover the picture: {wound}");
    }
}
