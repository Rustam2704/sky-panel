//! Bounding rectangles as QtSvg computes them for group rendering and masks (`QSvgNode::internalBounds`, `boundsOnStroke`,
//! `QPainterPath::boundingRect`, `QTransform::map(QPainterPath)`, `QPainterPathStroker::createStroke`, `QRectF::operator|`).

use super::bezier::{Bezier, PointF, RectF as BRect};
use super::path::{ElementType, FillRule, PainterPath};
use super::stroker::{self, JoinStyle, StrokeSink, Stroker};
use super::transform::{fuzzy_is_null, RectF, Transform, Tx};

/// `QRectF::operator|`
#[must_use]
pub fn united(a: RectF, b: RectF) -> RectF {
    if a.is_null() {
        return b;
    }
    if b.is_null() {
        return a;
    }
    let (mut left, mut right) = (a.x, a.x);
    if a.w < 0.0 {
        left += a.w;
    } else {
        right += a.w;
    }
    if b.w < 0.0 {
        left = left.min(b.x + b.w);
        right = right.max(b.x);
    } else {
        left = left.min(b.x);
        right = right.max(b.x + b.w);
    }
    let (mut top, mut bottom) = (a.y, a.y);
    if a.h < 0.0 {
        top += a.h;
    } else {
        bottom += a.h;
    }
    if b.h < 0.0 {
        top = top.min(b.y + b.h);
        bottom = bottom.max(b.y);
    } else {
        top = top.min(b.y);
        bottom = bottom.max(b.y + b.h);
    }
    RectF::new(left, top, right - left, bottom - top)
}

/// `qt_painterpath_bezier_extrema`
fn bezier_extrema(b: &Bezier) -> RectF {
    let (mut minx, mut maxx) = if b.x1 < b.x4 { (b.x1, b.x4) } else { (b.x4, b.x1) };
    let (mut miny, mut maxy) = if b.y1 < b.y4 { (b.y1, b.y4) } else { (b.y4, b.y1) };
    let a_of = |c1: f64, c2: f64, c3: f64, c4: f64| 3.0 * (-c1 + 3.0 * c2 - 3.0 * c3 + c4);
    let b_of = |c1: f64, c2: f64, c3: f64| 6.0 * (c1 - 2.0 * c2 + c3);
    let c_of = |c1: f64, c2: f64| 3.0 * (-c1 + c2);
    let check = |t: f64, minx: &mut f64, maxx: &mut f64, miny: &mut f64, maxy: &mut f64| {
        if (0.0..=1.0).contains(&t) {
            let p = b.point_at(t);
            if p.x < *minx {
                *minx = p.x;
            } else if p.x > *maxx {
                *maxx = p.x;
            }
            if p.y < *miny {
                *miny = p.y;
            } else if p.y > *maxy {
                *maxy = p.y;
            }
        }
    };
    // X
    {
        let ax = a_of(b.x1, b.x2, b.x3, b.x4);
        let bx = b_of(b.x1, b.x2, b.x3);
        let cx = c_of(b.x1, b.x2);
        if fuzzy_is_null(ax) {
            if !fuzzy_is_null(bx) {
                let t = -cx / bx;
                check(t, &mut minx, &mut maxx, &mut miny, &mut maxy);
            }
        } else {
            let tx = bx * bx - 4.0 * ax * cx;
            if tx >= 0.0 {
                let temp = tx.sqrt();
                let rcp = 1.0 / (2.0 * ax);
                let t1 = (-bx + temp) * rcp;
                check(t1, &mut minx, &mut maxx, &mut miny, &mut maxy);
                let t2 = (-bx - temp) * rcp;
                check(t2, &mut minx, &mut maxx, &mut miny, &mut maxy);
            }
        }
    }
    // Y
    {
        let ay = a_of(b.y1, b.y2, b.y3, b.y4);
        let by = b_of(b.y1, b.y2, b.y3);
        let cy = c_of(b.y1, b.y2);
        if fuzzy_is_null(ay) {
            if !fuzzy_is_null(by) {
                let t = -cy / by;
                check(t, &mut minx, &mut maxx, &mut miny, &mut maxy);
            }
        } else {
            let ty = by * by - 4.0 * ay * cy;
            if ty > 0.0 {
                let temp = ty.sqrt();
                let rcp = 1.0 / (2.0 * ay);
                let t1 = (-by + temp) * rcp;
                check(t1, &mut minx, &mut maxx, &mut miny, &mut maxy);
                let t2 = (-by - temp) * rcp;
                check(t2, &mut minx, &mut maxx, &mut miny, &mut maxy);
            }
        }
    }
    RectF::new(minx, miny, maxx - minx, maxy - miny)
}

/// `QPainterPath::boundingRect()` (`computeBoundingRect`).
#[must_use]
pub fn path_bounding_rect(path: &PainterPath) -> RectF {
    if path.elements.is_empty() {
        return RectF::new(0.0, 0.0, 0.0, 0.0);
    }
    let e = &path.elements;
    let (mut minx, mut maxx, mut miny, mut maxy) = (e[0].x, e[0].x, e[0].y, e[0].y);
    let mut i = 1;
    while i < e.len() {
        match e[i].kind {
            ElementType::MoveTo | ElementType::LineTo => {
                if e[i].x > maxx {
                    maxx = e[i].x;
                } else if e[i].x < minx {
                    minx = e[i].x;
                }
                if e[i].y > maxy {
                    maxy = e[i].y;
                } else if e[i].y < miny {
                    miny = e[i].y;
                }
            }
            ElementType::CurveTo => {
                let b = Bezier::from_points(
                    PointF { x: e[i - 1].x, y: e[i - 1].y },
                    PointF { x: e[i].x, y: e[i].y },
                    PointF { x: e[i + 1].x, y: e[i + 1].y },
                    PointF { x: e[i + 2].x, y: e[i + 2].y },
                );
                let r = bezier_extrema(&b);
                let (right, bottom) = (r.x + r.w, r.y + r.h);
                if r.x < minx {
                    minx = r.x;
                }
                if right > maxx {
                    maxx = right;
                }
                if r.y < miny {
                    miny = r.y;
                }
                if bottom > maxy {
                    maxy = bottom;
                }
                i += 2;
            }
            ElementType::CurveToData => {}
        }
        i += 1;
    }
    RectF::new(minx, miny, maxx - minx, maxy - miny)
}

/// `QTransform::map(QPainterPath)` for affine transforms (`None` for projective ones).
#[must_use]
pub fn map_path(t: &Transform, path: &PainterPath) -> Option<PainterPath> {
    if t.tx_type() >= Tx::Project {
        return None;
    }
    if t.tx_type() == Tx::None || path.elements.is_empty() {
        return Some(path.clone());
    }
    let mut copy = path.clone();
    for e in &mut copy.elements {
        let (x, y) = t.map(e.x, e.y);
        e.x = x;
        e.y = y;
    }
    Some(copy)
}

#[derive(Default)]
struct PathSink {
    path: PainterPath,
}

impl StrokeSink for PathSink {
    fn move_to(&mut self, x: f64, y: f64) {
        self.path.move_to(x, y);
    }
    fn line_to(&mut self, x: f64, y: f64) {
        self.path.line_to(x, y);
    }
    fn cubic_to(&mut self, c1: (f64, f64), c2: (f64, f64), e: (f64, f64)) {
        self.path.cubic_to(c1, c2, e);
    }
}

/// `QPainterPathStroker` with `setWidth(width)` (and the join style / miter limit when given) and `createStroke(path)`.
#[must_use]
pub fn create_stroke(path: &PainterPath, width: f64, join: Option<(JoinStyle, f64)>) -> PainterPath {
    if path.is_empty() {
        return path.clone();
    }
    let mut s = Stroker::new(PathSink::default());
    s.set_stroke_width(if width <= 0.0 { 1.0 } else { width });
    if let Some((j, m)) = join {
        s.set_join_style(j);
        s.set_miter_limit(m);
    }
    // QStrokerOps::strokePath with an identity matrix
    s.set_curve_threshold_from_transform(&stroker::Matrix::IDENTITY);
    s.begin();
    let e = &path.elements;
    let mut i = 0;
    while i < e.len() {
        match e[i].kind {
            ElementType::MoveTo => s.move_to(e[i].x, e[i].y),
            ElementType::LineTo => s.line_to(e[i].x, e[i].y),
            ElementType::CurveTo => {
                s.cubic_to(e[i].x, e[i].y, e[i + 1].x, e[i + 1].y, e[i + 2].x, e[i + 2].y);
                i += 2;
            }
            ElementType::CurveToData => {}
        }
        i += 1;
    }
    s.end();
    let mut stroke = s.into_sink().path;
    stroke.set_fill_rule(FillRule::Winding);
    stroke
}

/// `QSvgNode::boundsOnStroke`: `p->transform().map(stroke).boundingRect()`.
#[must_use]
pub fn bounds_on_stroke(t: &Transform, path: &PainterPath, width: f64, join: Option<(JoinStyle, f64)>) -> RectF {
    let stroke = create_stroke(path, width, join);
    map_path(t, &stroke).map_or(RectF::new(0.0, 0.0, 0.0, 0.0), |p| path_bounding_rect(&p))
}

/// `QPainterPath::addEllipse(rect)` of an otherwise empty path.
#[must_use]
pub fn ellipse_path(r: RectF) -> PainterPath {
    let mut path = PainterPath::new();
    if r.is_null() {
        return path;
    }
    let rect = BRect { x: r.x, y: r.y, w: r.w, h: r.h };
    let mut curves: Vec<PointF> = Vec::new();
    let start = stroker::qt_curves_for_arc(&rect, 0.0, -360.0, &mut curves);
    path.move_to(start.x, start.y);
    for c in curves.as_chunks::<3>().0 {
        path.cubic_to((c[0].x, c[0].y), (c[1].x, c[1].y), (c[2].x, c[2].y));
    }
    path
}
