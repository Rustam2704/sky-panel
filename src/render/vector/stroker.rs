//! Port of Qt 6.12.0 `QStroker` (qstroker.cpp / qstroker_p.h): the stroker QPainter's raster engine runs for every
//! solid pen (`QPaintEngineEx::stroke`, non-cosmetic branch). It turns a path into the outline of the stroke as
//! move/line/cubic elements which the raster engine then fills.
//!
//! Every double is computed in the same order as in C++ (no refactoring of the arithmetic, no fused multiply-add);
//! helper names are the C++ names in snake_case. Differentially tested against libQt6Gui in
//! tests/vector_stroker.rs.
//!
//! Not ported (the panel's pictures use no dashes): `QDashStroker` with `QSubpathFlatIterator`, the clip rect, and
//! the convenience drivers `QStrokerOps::strokePath / strokePolygon / strokeEllipse`. `QFIXED_IS_*` variants are
//! not compiled in Qt either: `qfixed` is `qreal` (f64), so `qt_real_to_fixed` / `qt_fixed_to_real` are identities.
//!
//! Call order contract (see QPaintEngineEx::stroke): `set_join_style`, `set_cap_style`, `set_miter_limit`,
//! `set_stroke_width` (width 0 -> 1 is the caller's job), `set_force_open`, `set_curve_threshold_from_transform`,
//! `begin`, `move_to` / `line_to` / `cubic_to` per element, `line_to(first point)` if the path has an implicit
//! close, `end`.

#![allow(clippy::needless_range_loop)] // index loops mirror the C++ `for (int i...)` loops
#![allow(clippy::enum_variant_names, clippy::manual_clamp)] // literal transcription of the C++ statements

use std::ops::{Add, Sub};

use super::bezier::{
    Bezier, IntersectionType, LineF, PointF, RectF, q_degrees_to_radians, q_fuzzy_compare, q_fuzzy_is_null,
};

/// `QT_PATH_KAPPA` of qstroker_p.h.
pub const QT_PATH_KAPPA: f64 = 0.5522847498;

/// The three hooks (`qStrokerMoveToHook`, `qStrokerLineToHook`, `qStrokerCubicToHook`) as one trait; in Qt they
/// append to the stroke handler's point / element-type buffers (cubic = 3 entries).
pub trait StrokeSink {
    fn move_to(&mut self, x: f64, y: f64);
    fn line_to(&mut self, x: f64, y: f64);
    fn cubic_to(&mut self, c1: (f64, f64), c2: (f64, f64), e: (f64, f64));
}

/// `Qt::PenJoinStyle` (the four values QStroker maps).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinStyle {
    Miter,
    Bevel,
    Round,
    SvgMiter,
}

/// `Qt::PenCapStyle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapStyle {
    Flat,
    Square,
    Round,
}

/// `QStroker::LineJoinMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineJoinMode {
    FlatJoin,
    SquareJoin,
    MiterJoin,
    RoundJoin,
    RoundCap,
    SvgMiterJoin,
}

/// Affine transform `QTransform(m11, m12, m21, m22, dx, dy)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix {
    pub m11: f64,
    pub m12: f64,
    pub m21: f64,
    pub m22: f64,
    pub dx: f64,
    pub dy: f64,
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix { m11: 1.0, m12: 0.0, m21: 0.0, m22: 1.0, dx: 0.0, dy: 0.0 };
}

/// `QTransform::TransformationType` of an affine transform (values of the Qt enum).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TransformationType {
    TxNone = 0,
    TxTranslate = 1,
    TxScale = 2,
    TxRotate = 4,
    TxShear = 8,
}

/// `QTransform::type()` evaluated from scratch (a freshly constructed `QTransform(m11, ..., dy)` has every
/// "dirty" level set), with `m13 = m23 = 0` and `m33 = 1`.
fn transform_type(m: &Matrix) -> TransformationType {
    if !q_fuzzy_is_null(m.m12) || !q_fuzzy_is_null(m.m21) {
        let dot = m.m11 * m.m21 + m.m12 * m.m22;
        return if q_fuzzy_is_null(dot) { TransformationType::TxRotate } else { TransformationType::TxShear };
    }
    if !q_fuzzy_is_null(m.m11 - 1.) || !q_fuzzy_is_null(m.m22 - 1.) {
        return TransformationType::TxScale;
    }
    if !q_fuzzy_is_null(m.dx) || !q_fuzzy_is_null(m.dy) {
        return TransformationType::TxTranslate;
    }
    TransformationType::TxNone
}

/// `qt_scaleForTransform` (qtransform.cpp): `(scale, return value)`. "scale is set to the max of x and y scaling
/// factors".
pub fn scale_for_transform(transform: &Matrix) -> (f64, bool) {
    let ty = transform_type(transform);
    if ty <= TransformationType::TxTranslate {
        return (1.0, true);
    } else if ty == TransformationType::TxScale {
        let x_scale = transform.m11.abs();
        let y_scale = transform.m22.abs();
        let scale = if x_scale < y_scale { y_scale } else { x_scale }; // qMax(a, b) = (a < b) ? b : a
        return (scale, q_fuzzy_compare(x_scale, y_scale));
    }

    // rotate then scale: compare columns
    let x_scale1 = transform.m11 * transform.m11 + transform.m21 * transform.m21;
    let y_scale1 = transform.m12 * transform.m12 + transform.m22 * transform.m22;

    // scale then rotate: compare rows
    let x_scale2 = transform.m11 * transform.m11 + transform.m12 * transform.m12;
    let y_scale2 = transform.m21 * transform.m21 + transform.m22 * transform.m22;

    // decide the order of rotate and scale operations
    if (x_scale1 - y_scale1).abs() > (x_scale2 - y_scale2).abs() {
        let scale = (if x_scale1 < y_scale1 { y_scale1 } else { x_scale1 }).sqrt();
        (scale, ty == TransformationType::TxRotate && q_fuzzy_compare(x_scale1, y_scale1))
    } else {
        let scale = (if x_scale2 < y_scale2 { y_scale2 } else { x_scale2 }).sqrt();
        (scale, ty == TransformationType::TxRotate && q_fuzzy_compare(x_scale2, y_scale2))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// elements and subpath iterators

/// `QPainterPath::ElementType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementType {
    MoveTo,
    LineTo,
    CurveTo,
    CurveToData,
}

/// `QStrokerOps::Element`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Element {
    pub ty: ElementType,
    pub x: f64,
    pub y: f64,
}

impl Element {
    #[inline]
    fn is_move_to(&self) -> bool {
        self.ty == ElementType::MoveTo
    }
    #[inline]
    fn is_line_to(&self) -> bool {
        self.ty == ElementType::LineTo
    }
    #[inline]
    fn is_curve_to(&self) -> bool {
        self.ty == ElementType::CurveTo
    }
}

/// `qfixed2d`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fixed2d {
    x: f64,
    y: f64,
}

impl Fixed2d {
    /// `qfixed2d::operator==` (plain `qFuzzyCompare` per coordinate; NOT the zero-safe QPointF variant).
    #[inline]
    fn fuzzy_eq(&self, o: &Fixed2d) -> bool {
        q_fuzzy_compare(self.x, o.x) && q_fuzzy_compare(self.y, o.y)
    }
}

/// The two iterator classes of qstroker.cpp behind one interface.
trait SubpathIterator {
    fn has_next(&self) -> bool;
    fn next(&mut self) -> Element;
}

/// `QSubpathForwardIterator`.
struct SubpathForwardIterator<'a> {
    path: &'a [Element],
    pos: usize,
}

impl<'a> SubpathForwardIterator<'a> {
    fn new(path: &'a [Element]) -> Self {
        SubpathForwardIterator { path, pos: 0 }
    }
}

impl SubpathIterator for SubpathForwardIterator<'_> {
    #[inline]
    fn has_next(&self) -> bool {
        self.pos < self.path.len()
    }

    #[inline]
    fn next(&mut self) -> Element {
        let e = self.path[self.pos];
        self.pos += 1;
        e
    }
}

/// `QSubpathBackwardIterator`.
struct SubpathBackwardIterator<'a> {
    path: &'a [Element],
    /// `m_pos`, may become -1.
    pos: isize,
}

impl<'a> SubpathBackwardIterator<'a> {
    fn new(path: &'a [Element]) -> Self {
        SubpathBackwardIterator { path, pos: path.len() as isize - 1 }
    }
}

impl SubpathIterator for SubpathBackwardIterator<'_> {
    #[inline]
    fn has_next(&self) -> bool {
        self.pos >= 0
    }

    fn next(&mut self) -> Element {
        let mut ce = self.path[self.pos as usize]; // current element

        if self.pos == self.path.len() as isize - 1 {
            self.pos -= 1;
            ce.ty = ElementType::MoveTo;
            return ce;
        }

        let pe = self.path[(self.pos + 1) as usize]; // previous element

        match pe.ty {
            ElementType::LineTo => {
                ce.ty = ElementType::LineTo;
            }
            ElementType::CurveToData => {
                // First control point?
                if ce.ty == ElementType::CurveTo {
                    ce.ty = ElementType::CurveToData;
                } else {
                    // Second control point then
                    ce.ty = ElementType::CurveTo;
                }
            }
            ElementType::CurveTo => {
                ce.ty = ElementType::CurveToData;
            }
            // qWarning("QSubpathReverseIterator::next: Case %d unhandled"): ce.type is left unchanged
            ElementType::MoveTo => {}
        }
        self.pos -= 1;

        ce
    }
}

/// `adapted_angle_on_x`: `QLineF::angleTo` between the x axis and `line`.
#[inline]
fn adapted_angle_on_x(line: &LineF) -> f64 {
    LineF::new(0., 0., 1., 0.).angle_to(line)
}

// ---------------------------------------------------------------------------------------------------------------
// arcs (qt_t_for_arc_angle, qt_find_ellipse_coords, qt_curves_for_arc)

/// `qt_t_for_arc_angle`: for an angle in [0 .. 90] the parameter t of the prototype cubic arc segment (Newton's
/// method on the x and y equations, averaged).
pub fn qt_t_for_arc_angle(angle: f64) -> f64 {
    const K: f64 = QT_PATH_KAPPA;
    if q_fuzzy_is_null(angle) {
        return 0.0;
    }

    if q_fuzzy_compare(angle, 90.0) {
        return 1.0;
    }

    let radians = q_degrees_to_radians(angle);
    let cos_angle = radians.cos();
    let sin_angle = radians.sin();

    // initial guess
    let mut tc = angle / 90.;
    // do some iterations of newton's method to approximate cosAngle
    // finds the zero of the function b.pointAt(tc).x() - cosAngle
    tc -= ((((2. - 3. * K) * tc + 3. * (K - 1.)) * tc) * tc + 1. - cos_angle) // value
        / (((6. - 9. * K) * tc + 6. * (K - 1.)) * tc); // derivative
    tc -= ((((2. - 3. * K) * tc + 3. * (K - 1.)) * tc) * tc + 1. - cos_angle) // value
        / (((6. - 9. * K) * tc + 6. * (K - 1.)) * tc); // derivative

    // initial guess
    let mut ts = tc;
    // do some iterations of newton's method to approximate sinAngle
    // finds the zero of the function b.pointAt(tc).y() - sinAngle
    ts -= ((((3. * K - 2.) * ts - 6. * K + 3.) * ts + 3. * K) * ts - sin_angle)
        / (((9. * K - 6.) * ts + 12. * K - 6.) * ts + 3. * K);
    ts -= ((((3. * K - 2.) * ts - 6. * K + 3.) * ts + 3. * K) * ts - sin_angle)
        / (((9. * K - 6.) * ts + 12. * K - 6.) * ts + 3. * K);

    // use the average of the t that best approximates cosAngle
    // and the t that best approximates sinAngle
    0.5 * (tc + ts)
}

/// `qt_find_ellipse_coords` (qpainterpath.cpp): start and end point of the arc.
pub fn qt_find_ellipse_coords(r: &RectF, angle: f64, length: f64) -> (PointF, PointF) {
    if r.w == 0. && r.h == 0. {
        return (PointF::default(), PointF::default());
    }

    let w2 = r.w / 2.;
    let h2 = r.h / 2.;

    let angles = [angle, angle + length];
    let mut out = [PointF::default(); 2];

    for i in 0..2 {
        let theta = angles[i] - 360. * (angles[i] / 360.).floor();
        let mut t = theta / 90.;
        // truncate
        let quadrant = t as i32;
        t -= quadrant as f64;

        t = qt_t_for_arc_angle(90. * t);

        // swap x and y?
        if quadrant & 1 != 0 {
            t = 1. - t;
        }

        let (a, b, c, d) = Bezier::coefficients(t);
        let mut p = PointF::new(a + b + c * QT_PATH_KAPPA, d + c + b * QT_PATH_KAPPA);

        // left quadrants
        if quadrant == 1 || quadrant == 2 {
            p.x = -p.x;
        }

        // top quadrants
        if quadrant == 0 || quadrant == 1 {
            p.y = -p.y;
        }

        // r.center() + QPointF(w2 * p.x(), h2 * p.y())
        let center = PointF::new(r.x + r.w / 2., r.y + r.h / 2.);
        out[i] = center.add(PointF::new(w2 * p.x, h2 * p.y));
    }
    (out[0], out[1])
}

/// `qt_curves_for_arc`: the cubicTo control points (3 per curve) of the arc, appended to `curves`; returns the
/// starting point of the arc.
pub fn qt_curves_for_arc(rect: &RectF, start_angle: f64, sweep_length: f64, curves: &mut Vec<PointF>) -> PointF {
    curves.clear();
    if rect.x.is_nan()
        || rect.y.is_nan()
        || rect.w.is_nan()
        || rect.h.is_nan()
        || start_angle.is_nan()
        || sweep_length.is_nan()
    {
        // qWarning("QPainterPath::arcTo: Adding arc where a parameter is NaN, results are undefined");
        return PointF::default();
    }

    if rect.w == 0. && rect.h == 0. {
        return PointF::default();
    }

    let x = rect.x;
    let y = rect.y;

    let w = rect.w;
    let w2 = rect.w / 2.;
    let w2k = w2 * QT_PATH_KAPPA;

    let h = rect.h;
    let h2 = rect.h / 2.;
    let h2k = h2 * QT_PATH_KAPPA;

    let mut points = [PointF::default(); 16];
    // start point
    points[0] = PointF::new(x + w, y + h2);

    // 0 -> 270 degrees
    points[1] = PointF::new(x + w, y + h2 + h2k);
    points[2] = PointF::new(x + w2 + w2k, y + h);
    points[3] = PointF::new(x + w2, y + h);

    // 270 -> 180 degrees
    points[4] = PointF::new(x + w2 - w2k, y + h);
    points[5] = PointF::new(x, y + h2 + h2k);
    points[6] = PointF::new(x, y + h2);

    // 180 -> 90 degrees
    points[7] = PointF::new(x, y + h2 - h2k);
    points[8] = PointF::new(x + w2 - w2k, y);
    points[9] = PointF::new(x + w2, y);

    // 90 -> 0 degrees
    points[10] = PointF::new(x + w2 + w2k, y);
    points[11] = PointF::new(x + w, y + h2 - h2k);
    points[12] = PointF::new(x + w, y + h2);

    let mut sweep_length = sweep_length;
    if sweep_length > 360. {
        sweep_length = 360.;
    } else if sweep_length < -360. {
        sweep_length = -360.;
    }

    // Special case fast paths
    if start_angle == 0.0 {
        if sweep_length == 360.0 {
            for i in (0..=11).rev() {
                curves.push(points[i]);
            }
            return points[12];
        } else if sweep_length == -360.0 {
            for p in points.iter().take(13).skip(1) {
                curves.push(*p);
            }
            return points[0];
        }
    }

    let mut start_segment = (start_angle / 90.).floor() as i32;
    let mut end_segment = ((start_angle + sweep_length) / 90.).floor() as i32;

    let mut start_t = (start_angle - start_segment.wrapping_mul(90) as f64) / 90.;
    let mut end_t = (start_angle + sweep_length - end_segment.wrapping_mul(90) as f64) / 90.;

    let delta: i32 = if sweep_length > 0. { 1 } else { -1 };
    if delta < 0 {
        start_t = 1. - start_t;
        end_t = 1. - end_t;
    }

    // avoid empty start segment
    if q_fuzzy_is_null(start_t - 1.) {
        start_t = 0.;
        start_segment += delta;
    }

    // avoid empty end segment
    if q_fuzzy_is_null(end_t) {
        end_t = 1.;
        end_segment -= delta;
    }

    start_t = qt_t_for_arc_angle(start_t * 90.);
    end_t = qt_t_for_arc_angle(end_t * 90.);

    let split_at_start = !q_fuzzy_is_null(start_t);
    let split_at_end = !q_fuzzy_is_null(end_t - 1.);

    let end = end_segment + delta;

    // empty arc?
    if start_segment == end {
        let quadrant = 3 - ((start_segment % 4) + 4) % 4;
        let j = (3 * quadrant) as usize;
        return if delta > 0 { points[j + 3] } else { points[j] };
    }

    let (start_point, end_point) = qt_find_ellipse_coords(rect, start_angle, sweep_length);

    let mut i = start_segment;
    while i != end {
        let quadrant = 3 - ((i % 4) + 4) % 4;
        let j = (3 * quadrant) as usize;

        let mut b = if delta > 0 {
            Bezier::from_points(points[j + 3], points[j + 2], points[j + 1], points[j])
        } else {
            Bezier::from_points(points[j], points[j + 1], points[j + 2], points[j + 3])
        };

        // empty arc?
        if start_segment == end_segment && q_fuzzy_compare(start_t, end_t) {
            return start_point;
        }

        if i == start_segment {
            if i == end_segment && split_at_end {
                b = b.bezier_on_interval(start_t, end_t);
            } else if split_at_start {
                b = b.bezier_on_interval(start_t, 1.);
            }
        } else if i == end_segment && split_at_end {
            b = b.bezier_on_interval(0., end_t);
        }

        // push control points
        curves.push(b.pt2());
        curves.push(b.pt3());
        curves.push(b.pt4());
        i += delta;
    }

    // Q_ASSERT(*point_count > 0): the loop ran at least once here
    let last = curves.len() - 1;
    curves[last] = end_point;

    start_point
}

// ---------------------------------------------------------------------------------------------------------------
// QStroker

/// `QStroker` plus the `QStrokerOps` base state it uses; the hooks are the `StrokeSink` the stroker owns.
pub struct Stroker<S: StrokeSink> {
    sink: S,
    // QStrokerOps
    elements: Vec<Element>,
    curve_threshold: f64,
    dash_threshold: f64,
    // QStroker
    stroke_width: f64,
    miter_limit: f64,
    cap_style: LineJoinMode,
    join_style: LineJoinMode,
    back1_x: f64,
    back1_y: f64,
    back2_x: f64,
    back2_y: f64,
    force_open: bool,
}

impl<S: StrokeSink> Stroker<S> {
    /// `QStroker::QStroker()` + `QStrokerOps::QStrokerOps()` (curve threshold 0.25, width 1, miter limit 2,
    /// square cap, bevel join).
    pub fn new(sink: S) -> Self {
        Stroker {
            sink,
            elements: Vec::new(),
            curve_threshold: 0.25,
            dash_threshold: 0.25,
            stroke_width: 1.0,
            miter_limit: 2.0,
            cap_style: LineJoinMode::SquareJoin,
            join_style: LineJoinMode::FlatJoin,
            back1_x: 0.0,
            back1_y: 0.0,
            back2_x: 0.0,
            back2_y: 0.0,
            force_open: false,
        }
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    pub fn into_sink(self) -> S {
        self.sink
    }

    /// `QStroker::setStrokeWidth`: also sets the curve threshold `qBound(0.00025, 1.0 / width, 0.25)`.
    pub fn set_stroke_width(&mut self, width: f64) {
        self.stroke_width = width;
        // qBound(min, val, max) = qMax(min, qMin(max, val)), qMin(a, b) = (a < b) ? a : b, qMax(a, b) = (a < b) ? b : a
        let val = 1.0 / width;
        let q_min = if 0.25 < val { 0.25 } else { val };
        self.curve_threshold = if 0.00025 < q_min { q_min } else { 0.00025 };
    }

    pub fn stroke_width(&self) -> f64 {
        self.stroke_width
    }

    /// `QStroker::setCapStyle` (`joinModeForCap`).
    pub fn set_cap_style(&mut self, cap_style: CapStyle) {
        self.cap_style = Self::join_mode_for_cap(cap_style);
    }

    /// `QStroker::setJoinStyle` (`joinModeForJoin`).
    pub fn set_join_style(&mut self, style: JoinStyle) {
        self.join_style = Self::join_mode_for_join(style);
    }

    pub fn set_miter_limit(&mut self, length: f64) {
        self.miter_limit = length;
    }

    pub fn miter_limit(&self) -> f64 {
        self.miter_limit
    }

    pub fn set_force_open(&mut self, state: bool) {
        self.force_open = state;
    }

    pub fn force_open(&self) -> bool {
        self.force_open
    }

    pub fn cap_style_mode(&self) -> LineJoinMode {
        self.cap_style
    }

    pub fn join_style_mode(&self) -> LineJoinMode {
        self.join_style
    }

    pub fn set_curve_threshold(&mut self, threshold: f64) {
        self.curve_threshold = threshold;
    }

    pub fn curve_threshold(&self) -> f64 {
        self.curve_threshold
    }

    /// `QStrokerOps::setCurveThresholdFromTransform`: sets the DASH threshold only (the solid stroker's curve
    /// threshold comes from `set_stroke_width`); kept for parity, the dasher is not ported.
    pub fn set_curve_threshold_from_transform(&mut self, transform: &Matrix) {
        let (scale, _) = scale_for_transform(transform);
        self.dash_threshold = if scale == 0. { 0.5 } else { 0.5 / scale };
    }

    pub fn dash_threshold(&self) -> f64 {
        self.dash_threshold
    }

    fn join_mode_for_cap(style: CapStyle) -> LineJoinMode {
        match style {
            CapStyle::Flat => LineJoinMode::FlatJoin,
            CapStyle::Square => LineJoinMode::SquareJoin,
            CapStyle::Round => LineJoinMode::RoundCap,
        }
    }

    fn join_mode_for_join(style: JoinStyle) -> LineJoinMode {
        match style {
            JoinStyle::Bevel => LineJoinMode::FlatJoin,
            JoinStyle::Miter => LineJoinMode::MiterJoin,
            JoinStyle::SvgMiter => LineJoinMode::SvgMiterJoin,
            JoinStyle::Round => LineJoinMode::RoundJoin,
        }
    }

    /// `QStrokerOps::begin`.
    pub fn begin(&mut self) {
        self.elements.clear();
    }

    /// `QStrokerOps::end`.
    pub fn end(&mut self) {
        if self.elements.len() > 1 {
            self.process_current_subpath();
        }
    }

    /// `QStrokerOps::moveTo`.
    pub fn move_to(&mut self, x: f64, y: f64) {
        if self.elements.len() > 1 {
            self.process_current_subpath();
        }
        self.elements.clear();
        self.elements.push(Element { ty: ElementType::MoveTo, x, y });
    }

    /// `QStrokerOps::lineTo`.
    pub fn line_to(&mut self, x: f64, y: f64) {
        self.elements.push(Element { ty: ElementType::LineTo, x, y });
    }

    /// `QStrokerOps::cubicTo`.
    pub fn cubic_to(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, ex: f64, ey: f64) {
        self.elements.push(Element { ty: ElementType::CurveTo, x: x1, y: y1 });
        self.elements.push(Element { ty: ElementType::CurveToData, x: x2, y: y2 });
        self.elements.push(Element { ty: ElementType::CurveToData, x: ex, y: ey });
    }

    /// `QStroker::emitMoveTo`.
    pub fn emit_move_to(&mut self, x: f64, y: f64) {
        self.back2_x = self.back1_x;
        self.back2_y = self.back1_y;
        self.back1_x = x;
        self.back1_y = y;
        self.sink.move_to(x, y);
    }

    /// `QStroker::emitLineTo`.
    pub fn emit_line_to(&mut self, x: f64, y: f64) {
        self.back2_x = self.back1_x;
        self.back2_y = self.back1_y;
        self.back1_x = x;
        self.back1_y = y;
        self.sink.line_to(x, y);
    }

    /// `QStroker::emitCubicTo`.
    pub fn emit_cubic_to(&mut self, c1x: f64, c1y: f64, c2x: f64, c2y: f64, ex: f64, ey: f64) {
        if c2x == ex && c2y == ey {
            if c1x == ex && c1y == ey {
                self.back2_x = self.back1_x;
                self.back2_y = self.back1_y;
            } else {
                self.back2_x = c1x;
                self.back2_y = c1y;
            }
        } else {
            self.back2_x = c2x;
            self.back2_y = c2y;
        }
        self.back1_x = ex;
        self.back1_y = ey;
        self.sink.cubic_to((c1x, c1y), (c2x, c2y), (ex, ey));
    }

    /// `QStroker::processCurrentSubpath`: strokes the currently built up subpath.
    fn process_current_subpath(&mut self) {
        // the iterators borrow the element list while the sides emit into the stroker: take it out meanwhile
        let elements = std::mem::take(&mut self.elements);

        let mut fw_start_tangent = LineF::default();
        let mut bw_start_tangent = LineF::default();

        let mut fwit = SubpathForwardIterator::new(&elements);
        let mut bwit = SubpathBackwardIterator::new(&elements);

        let fwclosed = qt_stroke_side(&mut fwit, self, false, &mut fw_start_tangent);
        let bwclosed = qt_stroke_side(&mut bwit, self, !fwclosed, &mut bw_start_tangent);

        if !bwclosed && !fw_start_tangent.is_null() {
            let cap = self.cap_style;
            self.join_points(elements[0].x, elements[0].y, &fw_start_tangent, cap);
        }

        self.elements = elements;
    }

    /// `QStroker::joinPoints`.
    pub fn join_points(&mut self, focal_x: f64, focal_y: f64, next_line: &LineF, join: LineJoinMode) {
        // points connected already, don't join
        if q_fuzzy_compare(self.back1_x, next_line.x1()) && q_fuzzy_compare(self.back1_y, next_line.y1()) {
            return;
        }
        let prev_line = LineF::new(self.back2_x, self.back2_y, self.back1_x, self.back1_y);
        let (ty, isect) = prev_line.intersects(next_line);

        if join == LineJoinMode::FlatJoin {
            let short_cut = LineF::from_points(prev_line.p2(), next_line.p1());
            let angle = short_cut.angle_to(&prev_line);
            if ty == IntersectionType::BoundedIntersection || (angle > 90. && !q_fuzzy_compare(angle, 90.)) {
                self.emit_line_to(focal_x, focal_y);
                self.emit_line_to(next_line.x1(), next_line.y1());
                return;
            }
            self.emit_line_to(next_line.x1(), next_line.y1());
        } else if join == LineJoinMode::MiterJoin {
            let applied_miter_limit = self.stroke_width * self.miter_limit;

            // If we are on the inside, do the short cut...
            let short_cut = LineF::from_points(prev_line.p2(), next_line.p1());
            let angle = short_cut.angle_to(&prev_line);
            if ty == IntersectionType::BoundedIntersection || (angle > 90. && !q_fuzzy_compare(angle, 90.)) {
                self.emit_line_to(focal_x, focal_y);
                self.emit_line_to(next_line.x1(), next_line.y1());
                return;
            }
            let miter_line = LineF::from_points(PointF::new(self.back1_x, self.back1_y), isect);
            if ty == IntersectionType::NoIntersection || miter_line.length() > applied_miter_limit {
                let mut l1 = prev_line;
                l1.set_length(applied_miter_limit);
                l1.translate_xy(prev_line.dx(), prev_line.dy());

                let mut l2 = *next_line;
                l2.set_length(applied_miter_limit);
                let (l2dx, l2dy) = (l2.dx(), l2.dy());
                l2.translate_xy(-l2dx, -l2dy);

                self.emit_line_to(l1.x2(), l1.y2());
                self.emit_line_to(l2.x1(), l2.y1());
                self.emit_line_to(next_line.x1(), next_line.y1());
            } else {
                self.emit_line_to(isect.x, isect.y);
                self.emit_line_to(next_line.x1(), next_line.y1());
            }
        } else if join == LineJoinMode::SquareJoin {
            let offset = self.stroke_width / 2.;

            let mut l1 = prev_line;
            let dp = PointF::dot_product(
                PointF::new(prev_line.dx(), prev_line.dy()),
                PointF::new(next_line.dx(), next_line.dy()),
            );
            if dp > 0. {
                // same direction, means that prevLine is from a bezier that has been "reversed" by shifting
                l1 = LineF::from_points(prev_line.p2(), prev_line.p1());
            } else {
                let (dx, dy) = (l1.dx(), l1.dy());
                l1.translate_xy(dx, dy);
            }
            l1.set_length(offset);
            let mut l2 = LineF::from_points(next_line.p2(), next_line.p1());
            let (dx, dy) = (l2.dx(), l2.dy());
            l2.translate_xy(dx, dy);
            l2.set_length(offset);
            self.emit_line_to(l1.x2(), l1.y2());
            self.emit_line_to(l2.x2(), l2.y2());
            self.emit_line_to(l2.x1(), l2.y1());
        } else if join == LineJoinMode::RoundJoin {
            let offset = self.stroke_width / 2.;

            let short_cut = LineF::from_points(prev_line.p2(), next_line.p1());
            let angle = short_cut.angle_to(&prev_line);
            if (ty == IntersectionType::BoundedIntersection || (angle > 90.01)) && next_line.length() > offset {
                self.emit_line_to(focal_x, focal_y);
                self.emit_line_to(next_line.x1(), next_line.y1());
                return;
            }
            let l1_on_x = adapted_angle_on_x(&prev_line);
            let l2_on_x = adapted_angle_on_x(next_line);

            let sweep_length = (l2_on_x - l1_on_x).abs();

            let mut curves: Vec<PointF> = Vec::with_capacity(15);

            let _curve_start = qt_curves_for_arc(
                &RectF { x: focal_x - offset, y: focal_y - offset, w: offset * 2., h: offset * 2. },
                l1_on_x + 90.,
                -sweep_length,
                &mut curves,
            );

            // (line to the beginning of the arc segment: commented out in Qt, "should not be needed")

            let point_count = curves.len();
            let mut i = 0;
            while i < point_count {
                self.emit_cubic_to(
                    curves[i].x,
                    curves[i].y,
                    curves[i + 1].x,
                    curves[i + 1].y,
                    curves[i + 2].x,
                    curves[i + 2].y,
                );
                i += 3;
            }

            // line to the end of the arc segment, (should also not be needed).
            self.emit_line_to(next_line.x1(), next_line.y1());

        // Same as round join except we know its 180 degrees. Can also optimize this
        // later based on the addEllipse logic
        } else if join == LineJoinMode::RoundCap {
            let offset = self.stroke_width / 2.;

            // first control line
            let mut l1 = prev_line;
            let dp = PointF::dot_product(
                PointF::new(prev_line.dx(), prev_line.dy()),
                PointF::new(next_line.dx(), next_line.dy()),
            );
            if dp > 0. {
                // same direction, means that prevLine is from a bezier that has been "reversed" by shifting
                l1 = LineF::from_points(prev_line.p2(), prev_line.p1());
            } else {
                let (dx, dy) = (l1.dx(), l1.dy());
                l1.translate_xy(dx, dy);
            }
            l1.set_length(QT_PATH_KAPPA * offset);

            // second control line, find through normal between prevLine and focal.
            let mut l2 = LineF::new(focal_x, focal_y, prev_line.x2(), prev_line.y2());
            let (dx, dy) = (-l2.dy(), l2.dx());
            l2.translate_xy(dx, dy);
            l2.set_length(QT_PATH_KAPPA * offset);

            self.emit_cubic_to(l1.x2(), l1.y2(), l2.x2(), l2.y2(), l2.x1(), l2.y1());

            // move so that it matches
            l2 = LineF::new(l2.x1(), l2.y1(), l2.x1() - l2.dx(), l2.y1() - l2.dy());

            // last line is parallel to l1 so just shift it down.
            l1.translate_xy(next_line.x1() - l1.x1(), next_line.y1() - l1.y1());

            self.emit_cubic_to(l2.x2(), l2.y2(), l1.x2(), l1.y2(), l1.x1(), l1.y1());
        } else if join == LineJoinMode::SvgMiterJoin {
            let short_cut = LineF::from_points(prev_line.p2(), next_line.p1());
            let angle = short_cut.angle_to(&prev_line);
            if ty == IntersectionType::BoundedIntersection || (angle > 90. && !q_fuzzy_compare(angle, 90.)) {
                self.emit_line_to(focal_x, focal_y);
                self.emit_line_to(next_line.x1(), next_line.y1());
                return;
            }
            let miter_line = LineF::from_points(PointF::new(focal_x, focal_y), isect);
            if ty == IntersectionType::NoIntersection || miter_line.length() > (self.stroke_width * self.miter_limit) / 2. {
                self.emit_line_to(next_line.x1(), next_line.y1());
            } else {
                self.emit_line_to(isect.x, isect.y);
                self.emit_line_to(next_line.x1(), next_line.y1());
            }
        }
        // else: Q_ASSERT(!"QStroker::joinPoints(), bad join style...") (unreachable, all modes are handled)
    }
}

/// `qt_stroke_side`: strokes a subpath side using `it` as source. Returns true if the subpath side was closed. If
/// `cap_first` is true, `join_points` with the cap mode connects the first segment instead of a move_to.
fn qt_stroke_side<I: SubpathIterator, S: StrokeSink>(
    it: &mut I,
    stroker: &mut Stroker<S>,
    cap_first: bool,
    start_tangent: &mut LineF,
) -> bool {
    // Used in CurveToElement section below.
    const MAX_OFFSET: usize = 16;
    let mut offset_curves = [Bezier::default(); MAX_OFFSET];

    let first_element = it.next(); // The initial move to
    debug_assert!(first_element.is_move_to());

    let start = Fixed2d { x: first_element.x, y: first_element.y };

    let mut prev = start;

    let mut first = true;

    let offset = stroker.stroke_width() / 2.;

    while it.has_next() {
        let e = it.next();

        // LineToElement
        if e.is_line_to() {
            let mut line = LineF::new(prev.x, prev.y, e.x, e.y);
            if !line.p1().fuzzy_eq(line.p2()) {
                let mut normal = line.normal_vector();
                normal.set_length(offset);
                line.translate_xy(normal.dx(), normal.dy());

                // If we are starting a new subpath, move to correct starting point.
                if first {
                    if cap_first {
                        let cap = stroker.cap_style_mode();
                        stroker.join_points(prev.x, prev.y, &line, cap);
                    } else {
                        stroker.emit_move_to(line.x1(), line.y1());
                    }
                    *start_tangent = line;
                    first = false;
                } else {
                    let join = stroker.join_style_mode();
                    stroker.join_points(prev.x, prev.y, &line, join);
                }

                // Add the stroke for this line.
                stroker.emit_line_to(line.x2(), line.y2());
                prev = Fixed2d { x: e.x, y: e.y };
            }

        // CurveToElement
        } else if e.is_curve_to() {
            let cp2 = it.next(); // control point 2
            let ep = it.next(); // end point

            let bezier = Bezier::from_points(
                PointF::new(prev.x, prev.y),
                PointF::new(e.x, e.y),
                PointF::new(cp2.x, cp2.y),
                PointF::new(ep.x, ep.y),
            );
            // the C++ parameter is `float threshold`
            let count = bezier.shifted(&mut offset_curves, MAX_OFFSET as i32, offset, stroker.curve_threshold() as f32);

            if count != 0 {
                // If we are starting a new subpath, move to correct starting point
                let mut tangent = bezier.start_tangent();
                tangent.translate(offset_curves[0].pt1().sub(bezier.pt1()));
                if first {
                    let pt = offset_curves[0].pt1();
                    if cap_first {
                        let cap = stroker.cap_style_mode();
                        stroker.join_points(prev.x, prev.y, &tangent, cap);
                    } else {
                        stroker.emit_move_to(pt.x, pt.y);
                    }
                    *start_tangent = tangent;
                    first = false;
                } else {
                    let join = stroker.join_style_mode();
                    stroker.join_points(prev.x, prev.y, &tangent, join);
                }

                // Add these beziers
                for curve in offset_curves.iter().take(count as usize) {
                    let cp1 = curve.pt2();
                    let cp2 = curve.pt3();
                    let ep = curve.pt4();
                    stroker.emit_cubic_to(cp1.x, cp1.y, cp2.x, cp2.y, ep.x, ep.y);
                }
            }

            prev = Fixed2d { x: ep.x, y: ep.y };
        }
    }

    if start.fuzzy_eq(&prev) && !stroker.force_open() {
        // closed subpath, join first and last point
        // don't join empty subpaths
        if !first {
            let join = stroker.join_style_mode();
            stroker.join_points(prev.x, prev.y, start_tangent, join);
        }
        true
    } else {
        // open subpath
        false
    }
}
