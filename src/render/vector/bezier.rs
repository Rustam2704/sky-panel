//! Port of Qt 6.12.0 `QBezier` (qbezier_p.h / qbezier.cpp) plus the `QPointF` / `QLineF` pieces it and `QStroker`
//! use (qpoint.h, qline.h, qline.cpp, qnumeric.h, qmath.h).
//!
//! Every double is computed in the same order as in the C++ code (no refactoring of the arithmetic, no fused
//! multiply-add): the panel must reproduce the pixels of Qt's raster engine bit for bit. Function names are the
//! C++ names in snake_case. Differentially tested against the real libQt6Gui in tests/vector_stroker.rs.

#![allow(clippy::needless_range_loop)] // index loops mirror the C++ `for (int i...)` loops
#![allow(clippy::field_reassign_with_default, clippy::neg_multiply, clippy::manual_clamp)] // literal transcription of the C++ statements

use std::f64::consts::{FRAC_1_PI, PI};
use std::ops::{Add, Div, Mul, Neg, Sub};

// ---------------------------------------------------------------------------------------------------------------
// qnumeric.h / qmath.h helpers

/// `qFuzzyCompare(double, double)` (qnumeric.h): not valid when either argument is exactly 0.
#[inline]
pub fn q_fuzzy_compare(p1: f64, p2: f64) -> bool {
    (p1 - p2).abs() * 1000000000000. <= min_of(p1.abs(), p2.abs())
}

/// `QtPrivate::min` (a < b ? a : b); differs from `f64::min` for NaN.
#[inline]
fn min_of(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

/// `qFuzzyIsNull(double)`.
#[inline]
pub fn q_fuzzy_is_null(d: f64) -> bool {
    d.abs() <= 0.000000000001
}

/// `QtPrivate::fuzzyCompare` (qnumeric.h, 6.12): the zero-safe variant used by `qFuzzyCompare(QPointF, QPointF)`.
#[inline]
pub fn q_private_fuzzy_compare(lhs: f64, rhs: f64) -> bool {
    if lhs == 0.0 || rhs == 0.0 {
        q_fuzzy_is_null(lhs - rhs)
    } else {
        q_fuzzy_compare(lhs, rhs)
    }
}

/// `qDegreesToRadians(double)`.
#[inline]
pub fn q_degrees_to_radians(degrees: f64) -> f64 {
    degrees * (PI / 180.0)
}

/// `qRadiansToDegrees(double)`.
#[inline]
pub fn q_radians_to_degrees(radians: f64) -> f64 {
    radians * (180.0 / PI)
}

// ---------------------------------------------------------------------------------------------------------------
// QPointF

/// `QPointF`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointF {
    pub x: f64,
    pub y: f64,
}

impl PointF {
    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        PointF { x, y }
    }

    /// `QPointF::dotProduct`.
    #[inline]
    pub fn dot_product(p1: PointF, p2: PointF) -> f64 {
        p1.x * p2.x + p1.y * p2.y
    }

    /// `qFuzzyCompare(QPointF, QPointF)` = the `operator==` of QPointF in Qt 6.12.
    #[inline]
    pub fn fuzzy_eq(self, o: PointF) -> bool {
        q_private_fuzzy_compare(self.x, o.x) && q_private_fuzzy_compare(self.y, o.y)
    }
}

impl Add for PointF {
    type Output = PointF;
    /// `operator+(QPointF, QPointF)`.
    #[inline]
    fn add(self, o: PointF) -> PointF {
        PointF::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for PointF {
    type Output = PointF;
    /// `operator-(QPointF, QPointF)`.
    #[inline]
    fn sub(self, o: PointF) -> PointF {
        PointF::new(self.x - o.x, self.y - o.y)
    }
}

impl Mul<f64> for PointF {
    type Output = PointF;
    /// `operator*(QPointF, qreal)` / `operator*(qreal, QPointF)`.
    #[inline]
    fn mul(self, c: f64) -> PointF {
        PointF::new(self.x * c, self.y * c)
    }
}

impl Div<f64> for PointF {
    type Output = PointF;
    /// `operator/(QPointF, qreal)` and `operator/=`.
    #[inline]
    fn div(self, c: f64) -> PointF {
        PointF::new(self.x / c, self.y / c)
    }
}

impl Neg for PointF {
    type Output = PointF;
    /// unary `operator-`.
    #[inline]
    fn neg(self) -> PointF {
        PointF::new(-self.x, -self.y)
    }
}

/// `QRectF` as far as `QBezier::bounds` needs it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

// ---------------------------------------------------------------------------------------------------------------
// QLineF

/// `QLineF::IntersectionType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntersectionType {
    NoIntersection,
    BoundedIntersection,
    UnboundedIntersection,
}

/// `QLineF`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineF {
    pub pt1: PointF,
    pub pt2: PointF,
}

impl LineF {
    #[inline]
    pub const fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        LineF { pt1: PointF::new(x1, y1), pt2: PointF::new(x2, y2) }
    }

    #[inline]
    pub const fn from_points(p1: PointF, p2: PointF) -> Self {
        LineF { pt1: p1, pt2: p2 }
    }

    /// `QLineF::isNull` = `qFuzzyCompare(pt1, pt2)`.
    #[inline]
    pub fn is_null(&self) -> bool {
        self.pt1.fuzzy_eq(self.pt2)
    }

    #[inline]
    pub fn p1(&self) -> PointF {
        self.pt1
    }
    #[inline]
    pub fn p2(&self) -> PointF {
        self.pt2
    }
    #[inline]
    pub fn x1(&self) -> f64 {
        self.pt1.x
    }
    #[inline]
    pub fn y1(&self) -> f64 {
        self.pt1.y
    }
    #[inline]
    pub fn x2(&self) -> f64 {
        self.pt2.x
    }
    #[inline]
    pub fn y2(&self) -> f64 {
        self.pt2.y
    }
    #[inline]
    pub fn dx(&self) -> f64 {
        self.pt2.x - self.pt1.x
    }
    #[inline]
    pub fn dy(&self) -> f64 {
        self.pt2.y - self.pt1.y
    }

    /// `QLineF::length` = `qHypot(dx(), dy())` (libm hypot, like std::hypot).
    #[inline]
    pub fn length(&self) -> f64 {
        self.dx().hypot(self.dy())
    }

    /// `QLineF::setLength`.
    pub fn set_length(&mut self, len: f64) {
        let old_length = self.length();
        // Scale len by dx() / length() and dy() / length(), two O(1) quantities.
        if old_length > 0.0 {
            self.pt2 = PointF::new(
                self.pt1.x + len * (self.dx() / old_length),
                self.pt1.y + len * (self.dy() / old_length),
            );
        }
    }

    /// `QLineF::angle`.
    pub fn angle(&self) -> f64 {
        let dx = self.pt2.x - self.pt1.x;
        let dy = self.pt2.y - self.pt1.y;

        let theta = q_radians_to_degrees((-dy).atan2(dx));

        let theta_normalized = if theta < 0.0 { theta + 360.0 } else { theta };

        if q_fuzzy_compare(theta_normalized, 360.0) { 0.0 } else { theta_normalized }
    }

    /// `QLineF::angleTo`.
    pub fn angle_to(&self, l: &LineF) -> f64 {
        if self.is_null() || l.is_null() {
            return 0.0;
        }

        let a1 = self.angle();
        let a2 = l.angle();

        let delta = a2 - a1;
        let delta_normalized = if delta < 0.0 { delta + 360.0 } else { delta };

        if q_fuzzy_compare(delta, 360.0) { 0.0 } else { delta_normalized }
    }

    /// `QLineF::unitVector`.
    pub fn unit_vector(&self) -> LineF {
        let x = self.dx();
        let y = self.dy();

        let len = x.hypot(y);
        LineF::from_points(self.p1(), PointF::new(self.pt1.x + x / len, self.pt1.y + y / len))
    }

    /// `QLineF::normalVector`.
    #[inline]
    pub fn normal_vector(&self) -> LineF {
        LineF::from_points(self.p1(), self.p1().add(PointF::new(self.dy(), -self.dx())))
    }

    /// `QLineF::intersects`; the returned point is `QPointF()` unless the C++ code assigned it.
    pub fn intersects(&self, l: &LineF) -> (IntersectionType, PointF) {
        let mut isect = PointF::default();
        // implementation is based on Graphics Gems III's "Faster Line Segment Intersection"
        let a = self.pt2.sub(self.pt1);
        let b = l.pt1.sub(l.pt2);
        let c = self.pt1.sub(l.pt1);

        let denominator = a.y * b.x - a.x * b.y;
        if denominator == 0.0 || !denominator.is_finite() {
            return (IntersectionType::NoIntersection, isect);
        }

        let reciprocal = 1.0 / denominator;
        let na = (b.y * c.x - b.x * c.y) * reciprocal;
        isect = self.pt1.add(a.mul(na));

        #[allow(clippy::manual_range_contains)] // NaN must fall through like `na < 0 || na > 1`
        if na < 0.0 || na > 1.0 {
            return (IntersectionType::UnboundedIntersection, isect);
        }

        let nb = (a.x * c.y - a.y * c.x) * reciprocal;
        #[allow(clippy::manual_range_contains)]
        if nb < 0.0 || nb > 1.0 {
            return (IntersectionType::UnboundedIntersection, isect);
        }

        (IntersectionType::BoundedIntersection, isect)
    }

    /// `QLineF::pointAt`.
    #[inline]
    pub fn point_at(&self, t: f64) -> PointF {
        PointF::new(
            self.pt1.x + (self.pt2.x - self.pt1.x) * t,
            self.pt1.y + (self.pt2.y - self.pt1.y) * t,
        )
    }

    /// `QLineF::translate(const QPointF &)`.
    #[inline]
    pub fn translate(&mut self, p: PointF) {
        self.pt1 = self.pt1.add(p);
        self.pt2 = self.pt2.add(p);
    }

    /// `QLineF::translate(qreal, qreal)`.
    #[inline]
    pub fn translate_xy(&mut self, dx: f64, dy: f64) {
        self.translate(PointF::new(dx, dy));
    }
}

// ---------------------------------------------------------------------------------------------------------------
// QBezier

/// `QBezier`: cubic Bezier with the four control points `(x1,y1) .. (x4,y4)`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bezier {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    pub x3: f64,
    pub y3: f64,
    pub x4: f64,
    pub y4: f64,
}

/// `enum ShiftResult` of qbezier.cpp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShiftResult {
    Ok,
    Discard,
    Split,
    Circle,
}

/// `#define KAPPA qreal(0.5522847498)` of qbezier.cpp.
const KAPPA: f64 = 0.5522847498;

impl Bezier {
    /// `QBezier::fromPoints`.
    #[inline]
    pub fn from_points(p1: PointF, p2: PointF, p3: PointF, p4: PointF) -> Bezier {
        Bezier { x1: p1.x, y1: p1.y, x2: p2.x, y2: p2.y, x3: p3.x, y3: p3.y, x4: p4.x, y4: p4.y }
    }

    #[inline]
    pub fn pt1(&self) -> PointF {
        PointF::new(self.x1, self.y1)
    }
    #[inline]
    pub fn pt2(&self) -> PointF {
        PointF::new(self.x2, self.y2)
    }
    #[inline]
    pub fn pt3(&self) -> PointF {
        PointF::new(self.x3, self.y3)
    }
    #[inline]
    pub fn pt4(&self) -> PointF {
        PointF::new(self.x4, self.y4)
    }

    /// `QBezier::coefficients`: returns `(a, b, c, d)`.
    #[inline]
    pub fn coefficients(t: f64) -> (f64, f64, f64, f64) {
        let m_t = 1. - t;
        let mut b = m_t * m_t;
        let mut c = t * t;
        let d = c * t;
        let a = b * m_t;
        b *= 3. * t;
        c *= 3. * m_t;
        (a, b, c, d)
    }

    /// `QBezier::pointAt` ("numerically more stable").
    #[inline]
    pub fn point_at(&self, t: f64) -> PointF {
        let m_t = 1. - t;
        let x;
        {
            let mut a = self.x1 * m_t + self.x2 * t;
            let mut b = self.x2 * m_t + self.x3 * t;
            let c = self.x3 * m_t + self.x4 * t;
            a = a * m_t + b * t;
            b = b * m_t + c * t;
            x = a * m_t + b * t;
        }
        let y;
        {
            let mut a = self.y1 * m_t + self.y2 * t;
            let mut b = self.y2 * m_t + self.y3 * t;
            let c = self.y3 * m_t + self.y4 * t;
            a = a * m_t + b * t;
            b = b * m_t + c * t;
            y = a * m_t + b * t;
        }
        PointF::new(x, y)
    }

    /// `QBezier::normalVector`.
    #[inline]
    pub fn normal_vector(&self, t: f64) -> PointF {
        let m_t = 1. - t;
        let a = m_t * m_t;
        let b = t * m_t;
        let c = t * t;

        PointF::new(
            (self.y2 - self.y1) * a + (self.y3 - self.y2) * b + (self.y4 - self.y3) * c,
            -(self.x2 - self.x1) * a - (self.x3 - self.x2) * b - (self.x4 - self.x3) * c,
        )
    }

    /// `QBezier::derivedAt`.
    #[inline]
    pub fn derived_at(&self, t: f64) -> PointF {
        // p'(t) = 3 * (-(1-2t+t^2) * p0 + (1 - 4 * t + 3 * t^2) * p1 + (2 * t - 3 * t^2) * p2 + t^2 * p3)
        let m_t = 1. - t;

        let d = t * t;
        let a = -m_t * m_t;
        let b = 1. - 4. * t + 3. * d;
        let c = 2. * t - 3. * d;

        PointF::new(
            a * self.x1 + b * self.x2 + c * self.x3 + d * self.x4,
            a * self.y1 + b * self.y2 + c * self.y3 + d * self.y4,
        )
        .mul(3.0)
    }

    /// `QBezier::secondDerivedAt`.
    #[inline]
    pub fn second_derived_at(&self, t: f64) -> PointF {
        let a = 2. - 2. * t;
        let b = -4. + 6. * t;
        let c = 2. - 6. * t;
        let d = 2. * t;

        PointF::new(
            a * self.x1 + b * self.x2 + c * self.x3 + d * self.x4,
            a * self.y1 + b * self.y2 + c * self.y3 + d * self.y4,
        )
        .mul(3.0)
    }

    /// `QBezier::midPoint`.
    #[inline]
    pub fn mid_point(&self) -> PointF {
        PointF::new(
            (self.x1 + self.x4 + 3. * (self.x2 + self.x3)) / 8.,
            (self.y1 + self.y4 + 3. * (self.y2 + self.y3)) / 8.,
        )
    }

    /// `QBezier::midTangent`.
    #[inline]
    pub fn mid_tangent(&self) -> LineF {
        let mid = self.mid_point();
        let dir = LineF::from_points(
            LineF::new(self.x1, self.y1, self.x2, self.y2).point_at(0.5),
            LineF::new(self.x3, self.y3, self.x4, self.y4).point_at(0.5),
        );
        LineF::new(mid.x - dir.dx(), mid.y - dir.dy(), mid.x + dir.dx(), mid.y + dir.dy())
    }

    /// `QBezier::startTangent`.
    #[inline]
    pub fn start_tangent(&self) -> LineF {
        let mut tangent = LineF::from_points(self.pt1(), self.pt2());
        if tangent.is_null() {
            tangent = LineF::from_points(self.pt1(), self.pt3());
        }
        if tangent.is_null() {
            tangent = LineF::from_points(self.pt1(), self.pt4());
        }
        tangent
    }

    /// `QBezier::endTangent`.
    #[inline]
    pub fn end_tangent(&self) -> LineF {
        let mut tangent = LineF::from_points(self.pt4(), self.pt3());
        if tangent.is_null() {
            tangent = LineF::from_points(self.pt4(), self.pt2());
        }
        if tangent.is_null() {
            tangent = LineF::from_points(self.pt4(), self.pt1());
        }
        tangent
    }

    /// `QBezier::split`: `(first half, second half)`.
    pub fn split(&self) -> (Bezier, Bezier) {
        let mid = |lhs: PointF, rhs: PointF| lhs.add(rhs).mul(0.5);

        let mid_12 = mid(self.pt1(), self.pt2());
        let mid_23 = mid(self.pt2(), self.pt3());
        let mid_34 = mid(self.pt3(), self.pt4());
        let mid_12_23 = mid(mid_12, mid_23);
        let mid_23_34 = mid(mid_23, mid_34);
        let mid_12_23_23_34 = mid(mid_12_23, mid_23_34);

        (
            Bezier::from_points(self.pt1(), mid_12, mid_12_23, mid_12_23_23_34),
            Bezier::from_points(mid_12_23_23_34, mid_23_34, mid_34, self.pt4()),
        )
    }

    /// `QBezier::parameterSplitLeft`: `self` becomes the right part, the left part is returned.
    pub fn parameter_split_left(&mut self, t: f64) -> Bezier {
        let mut left = Bezier::default();
        left.x1 = self.x1;
        left.y1 = self.y1;

        left.x2 = self.x1 + t * (self.x2 - self.x1);
        left.y2 = self.y1 + t * (self.y2 - self.y1);

        left.x3 = self.x2 + t * (self.x3 - self.x2); // temporary holding spot
        left.y3 = self.y2 + t * (self.y3 - self.y2); // temporary holding spot

        self.x3 = self.x3 + t * (self.x4 - self.x3);
        self.y3 = self.y3 + t * (self.y4 - self.y3);

        self.x2 = left.x3 + t * (self.x3 - left.x3);
        self.y2 = left.y3 + t * (self.y3 - left.y3);

        left.x3 = left.x2 + t * (left.x3 - left.x2);
        left.y3 = left.y2 + t * (left.y3 - left.y2);

        self.x1 = left.x3 + t * (self.x2 - left.x3);
        left.x4 = self.x1;
        self.y1 = left.y3 + t * (self.y2 - left.y3);
        left.y4 = self.y1;
        left
    }

    /// `QBezier::bounds`.
    pub fn bounds(&self) -> RectF {
        let mut xmin = self.x1;
        let mut xmax = self.x1;
        if self.x2 < xmin {
            xmin = self.x2;
        } else if self.x2 > xmax {
            xmax = self.x2;
        }
        if self.x3 < xmin {
            xmin = self.x3;
        } else if self.x3 > xmax {
            xmax = self.x3;
        }
        if self.x4 < xmin {
            xmin = self.x4;
        } else if self.x4 > xmax {
            xmax = self.x4;
        }

        let mut ymin = self.y1;
        let mut ymax = self.y1;
        if self.y2 < ymin {
            ymin = self.y2;
        } else if self.y2 > ymax {
            ymax = self.y2;
        }
        if self.y3 < ymin {
            ymin = self.y3;
        } else if self.y3 > ymax {
            ymax = self.y3;
        }
        if self.y4 < ymin {
            ymin = self.y4;
        } else if self.y4 > ymax {
            ymax = self.y4;
        }
        RectF { x: xmin, y: ymin, w: xmax - xmin, h: ymax - ymin }
    }

    /// `QBezier::toPolygon`: the start point followed by `add_to_polygon`.
    pub fn to_polygon(&self, bezier_flattening_threshold: f64) -> Vec<(f64, f64)> {
        // flattening is done by splitting the bezier until we can replace the segment by a straight
        // line. We split further until the control points are close enough to the line connecting the
        // boundary points.
        let mut polygon = vec![(self.x1, self.y1)];
        self.add_to_polygon(&mut polygon, bezier_flattening_threshold);
        polygon
    }

    /// `QBezier::addToPolygon` (both overloads are the same code): appends the flattened points AFTER the start
    /// point (the start point itself is not appended), the last one is the end point `(x4, y4)`.
    pub fn add_to_polygon(&self, polygon: &mut Vec<(f64, f64)>, bezier_flattening_threshold: f64) {
        let mut beziers = [Bezier::default(); 10];
        let mut levels = [0i32; 10];
        beziers[0] = *self;
        levels[0] = 9;
        let mut top: isize = 0;

        while top >= 0 {
            let t = top as usize;
            let b = beziers[t];
            // check if we can pop the top bezier curve from the stack
            let y4y1 = b.y4 - b.y1;
            let x4x1 = b.x4 - b.x1;
            let mut l = x4x1.abs() + y4y1.abs();
            let d;
            if l > 1. {
                d = ((x4x1) * (b.y1 - b.y2) - (y4y1) * (b.x1 - b.x2)).abs()
                    + ((x4x1) * (b.y1 - b.y3) - (y4y1) * (b.x1 - b.x3)).abs();
            } else {
                d = (b.x1 - b.x2).abs() + (b.y1 - b.y2).abs() + (b.x1 - b.x3).abs() + (b.y1 - b.y3).abs();
                l = 1.;
            }
            if d < bezier_flattening_threshold * l || levels[t] == 0 {
                // good enough, we pop it off and add the endpoint
                polygon.push((b.x4, b.y4));
                top -= 1;
            } else {
                // split, second half of the polygon goes lower into the stack
                let (first, second) = b.split();
                beziers[t + 1] = first;
                beziers[t] = second;
                levels[t] -= 1;
                levels[t + 1] = levels[t];
                top += 1;
            }
        }
    }

    /// `QBezier::getSubRange`.
    pub fn get_sub_range(&self, t0: f64, t1: f64) -> Bezier {
        let mut result;

        // cut at t1
        if q_fuzzy_is_null(t1 - 1.) {
            result = *self;
        } else {
            let mut temp = *self;
            result = temp.parameter_split_left(t1);
        }

        // cut at t0
        if !q_fuzzy_is_null(t0) {
            let _temp = result.parameter_split_left(t0 / t1);
        }

        result
    }

    /// `QBezier::bezierOnInterval`.
    pub fn bezier_on_interval(&self, t0: f64, t1: f64) -> Bezier {
        if t0 == 0. && t1 == 1. {
            return *self;
        }

        let mut bezier = *self;

        let _left_of_t0 = bezier.parameter_split_left(t0);
        let true_t = (t1 - t0) / (1. - t0);
        bezier.parameter_split_left(true_t)
    }

    /// `QBezier::shifted`: offsets the curve by `offset` into `curve_segments`, returns the number of segments
    /// written. `threshold` is a `float` in C++ (so it is rounded to f32 on entry and after each `*= 1.5`).
    pub fn shifted(&self, curve_segments: &mut [Bezier], max_segments: i32, offset: f64, threshold: f32) -> i32 {
        let mut threshold = threshold;
        if q_fuzzy_compare(self.x1, self.x2)
            && q_fuzzy_compare(self.x1, self.x3)
            && q_fuzzy_compare(self.x1, self.x4)
            && q_fuzzy_compare(self.y1, self.y2)
            && q_fuzzy_compare(self.y1, self.y3)
            && q_fuzzy_compare(self.y1, self.y4)
        {
            return 0;
        }

        let max_segments = max_segments - 1;
        let mut beziers = [Bezier::default(); 10];
        let mut b: isize;
        let mut o: usize;

        // the C++ `redo:` label; `break 'redo` below is `goto give_up` (stack_segments overflow), the
        // normal loop exit falls through into the same `give_up:` block with b == -1
        'redo: loop {
            beziers[0] = *self;
            b = 0;
            o = 0;

            while b >= 0 {
                let stack_segments = (b + 1) as i32;
                if stack_segments == 10 || (o as i32) == max_segments - stack_segments {
                    threshold = (threshold as f64 * 1.5) as f32;
                    if threshold as f64 > 2.0 {
                        break 'redo; // goto give_up
                    }
                    continue 'redo; // goto redo
                }
                let bi = b as usize;
                let res = shift(&beziers[bi], &mut curve_segments[o], offset, threshold as f64);
                if res == ShiftResult::Discard {
                    b -= 1;
                } else if res == ShiftResult::Ok {
                    o += 1;
                    b -= 1;
                } else if res == ShiftResult::Circle && max_segments - (o as i32) >= 2 {
                    // add semi circle
                    if add_circle(&beziers[bi], offset, &mut curve_segments[o..o + 2]) {
                        o += 2;
                    }
                    b -= 1;
                } else {
                    let (first, second) = beziers[bi].split();
                    beziers[bi + 1] = first;
                    beziers[bi] = second;
                    b += 1;
                }
            }
            break;
        }

        // give_up:
        while b >= 0 {
            let res = shift(&beziers[b as usize], &mut curve_segments[o], offset, threshold as f64);

            // if res isn't Ok or Split then *o is undefined
            if res == ShiftResult::Ok || res == ShiftResult::Split {
                o += 1;
            }

            b -= 1;
        }

        o as i32
    }

    /// `QBezier::length`.
    pub fn length(&self, error: f64) -> f64 {
        let mut length = 0.0;
        self.add_if_close(&mut length, error);
        length
    }

    /// `QBezier::addIfClose`.
    pub fn add_if_close(&self, length: &mut f64, error: f64) {
        let mut len = 0.0; // arc length

        len += LineF::new(self.x1, self.y1, self.x2, self.y2).length();
        len += LineF::new(self.x2, self.y2, self.x3, self.y3).length();
        len += LineF::new(self.x3, self.y3, self.x4, self.y4).length();

        let chord = LineF::new(self.x1, self.y1, self.x4, self.y4).length(); // chord length

        if (len - chord) > error {
            let halves = self.split(); // split in two
            halves.0.add_if_close(length, error); // try left side
            halves.1.add_if_close(length, error); // try right side
            return;
        }

        *length += len;
    }

    /// `QBezier::tAtLength`.
    pub fn t_at_length(&self, l: f64) -> f64 {
        let len = self.length(0.01);
        let mut t = 1.0;
        let error = 0.01;
        if l > len || q_fuzzy_compare(l, len) {
            return t;
        }

        t *= 0.5;
        let mut last_bigger = 1.0;
        loop {
            let mut right = *self;
            let left = right.parameter_split_left(t);
            let l_len = left.length(0.01);
            if (l_len - l).abs() < error {
                break;
            }

            if l_len < l {
                t += (last_bigger - t) * 0.5;
            } else {
                last_bigger = t;
                t -= t * 0.5;
            }
        }
        t
    }

    /// `QBezier::tForY`.
    pub fn t_for_y(&self, t0: f64, t1: f64, y: f64) -> f64 {
        let (mut t0, mut t1) = (t0, t1);
        let mut py0 = self.point_at(t0).y;
        let mut py1 = self.point_at(t1).y;

        if py0 > py1 {
            std::mem::swap(&mut py0, &mut py1);
            std::mem::swap(&mut t0, &mut t1);
        }

        if py0 >= y {
            return t0;
        } else if py1 <= y {
            return t1;
        }

        let mut lt = t0;
        let mut dt;
        loop {
            let t = 0.5 * (t0 + t1);

            let (a, b, c, d) = Bezier::coefficients(t);
            let yt = a * self.y1 + b * self.y2 + c * self.y3 + d * self.y4;

            if yt < y {
                t0 = t;
            } else {
                t1 = t;
            }
            dt = lt - t;
            lt = t;
            if dt.abs() <= 1e-7 {
                break;
            }
        }

        t0
    }

    /// `QBezier::stationaryYPoints`: returns the count and updates `t0` / `t1` like the C++ out-parameters.
    pub fn stationary_y_points(&self, t0: &mut f64, t1: &mut f64) -> i32 {
        // y(t) = (1 - t)^3 * y1 + 3 * (1 - t)^2 * t * y2 + 3 * (1 - t) * t^2 * y3 + t^3 * y4
        let a = -self.y1 + 3. * self.y2 - 3. * self.y3 + self.y4;
        let b = 2. * self.y1 - 4. * self.y2 + 2. * self.y3;
        let c = -self.y1 + self.y2;

        if q_fuzzy_is_null(a) {
            if q_fuzzy_is_null(b) {
                return 0;
            }

            *t0 = -c / b;
            return (*t0 > 0. && *t0 < 1.) as i32;
        }

        let reciprocal = b * b - 4. * a * c;

        if q_fuzzy_is_null(reciprocal) {
            *t0 = -b / (2. * a);
            return (*t0 > 0. && *t0 < 1.) as i32;
        } else if reciprocal > 0. {
            let temp = reciprocal.sqrt();

            *t0 = (-b - temp) / (2. * a);
            *t1 = (-b + temp) / (2. * a);

            if *t1 < *t0 {
                std::mem::swap(t0, t1);
            }

            let mut count = 0usize;
            let mut t = [0., 1.];

            if *t0 > 0. && *t0 < 1. {
                t[count] = *t0;
                count += 1;
            }
            if *t1 > 0. && *t1 < 1. {
                t[count] = *t1;
                count += 1;
            }

            *t0 = t[0];
            *t1 = t[1];

            return count as i32;
        }

        0
    }
}

/// `good_offset` of qbezier.cpp.
fn good_offset(b1: &Bezier, b2: &Bezier, offset: f64, threshold: f64) -> ShiftResult {
    let o2 = offset * offset;
    let max_dist_line = threshold * offset * offset;
    let max_dist_normal = threshold * offset;
    let divisions: i32 = 4;
    let spacing = 1.0 / divisions as f64;
    let mut t = spacing;
    let mut i = 1;
    while i < divisions {
        let p1 = b1.point_at(t);
        let p2 = b2.point_at(t);
        let mut d = (p1.x - p2.x) * (p1.x - p2.x) + (p1.y - p2.y) * (p1.y - p2.y);
        if (d - o2).abs() > max_dist_line {
            return ShiftResult::Split;
        }

        let normal_point = b1.normal_vector(t);
        let l = normal_point.x.abs() + normal_point.y.abs();
        if l != 0.0 {
            d = (normal_point.x * (p1.y - p2.y) - normal_point.y * (p1.x - p2.x)).abs() / l;
            if d > max_dist_normal {
                return ShiftResult::Split;
            }
        }
        i += 1;
        t += spacing;
    }
    ShiftResult::Ok
}

/// `shift` of qbezier.cpp. `shifted` is only written where the C++ writes `*shifted`.
fn shift(orig: &Bezier, shifted: &mut Bezier, offset: f64, threshold: f64) -> ShiftResult {
    let mut map = [0usize; 4];
    let p1_p2_equal = q_fuzzy_compare(orig.x1, orig.x2) && q_fuzzy_compare(orig.y1, orig.y2);
    let p2_p3_equal = q_fuzzy_compare(orig.x2, orig.x3) && q_fuzzy_compare(orig.y2, orig.y3);
    let p3_p4_equal = q_fuzzy_compare(orig.x3, orig.x4) && q_fuzzy_compare(orig.y3, orig.y4);

    let mut points = [PointF::default(); 4];
    let mut np: usize = 0;
    points[np] = PointF::new(orig.x1, orig.y1);
    map[0] = 0;
    np += 1;
    if !p1_p2_equal {
        points[np] = PointF::new(orig.x2, orig.y2);
        np += 1;
    }
    map[1] = np - 1;
    if !p2_p3_equal {
        points[np] = PointF::new(orig.x3, orig.y3);
        np += 1;
    }
    map[2] = np - 1;
    if !p3_p4_equal {
        points[np] = PointF::new(orig.x4, orig.y4);
        np += 1;
    }
    map[3] = np - 1;
    if np == 1 {
        return ShiftResult::Discard;
    }

    let b = orig.bounds();
    if np == 4 && b.w < 0.1 * offset && b.h < 0.1 * offset {
        let l = (orig.x1 - orig.x2) * (orig.x1 - orig.x2)
            + (orig.y1 - orig.y2) * (orig.y1 - orig.y2) * (orig.x3 - orig.x4) * (orig.x3 - orig.x4)
            + (orig.y3 - orig.y4) * (orig.y3 - orig.y4);
        let dot = (orig.x1 - orig.x2) * (orig.x3 - orig.x4) + (orig.y1 - orig.y2) * (orig.y3 - orig.y4);
        if dot < 0. && dot * dot < 0.8 * l {
            // the points are close and reverse dirction. Approximate the whole
            // thing by a semi circle
            return ShiftResult::Circle;
        }
    }

    let mut points_shifted = [PointF::default(); 4];

    let prev = LineF::from_points(PointF::default(), points[1].sub(points[0]));
    if prev.length() == 0.0 {
        return ShiftResult::Discard;
    }
    let mut prev_normal = prev.normal_vector().unit_vector().p2();

    points_shifted[0] = points[0].add(prev_normal.mul(offset));

    let mut i = 1;
    while i + 1 < np {
        let next = LineF::from_points(PointF::default(), points[i + 1].sub(points[i]));
        let next_normal = next.normal_vector().unit_vector().p2();

        let normal_sum = prev_normal.add(next_normal);

        let r = 1.0 + prev_normal.x * next_normal.x + prev_normal.y * next_normal.y;

        if q_fuzzy_is_null(r) {
            points_shifted[i] = points[i].add(prev_normal.mul(offset));
        } else {
            let k = offset / r;
            points_shifted[i] = points[i].add(normal_sum.mul(k));
        }

        prev_normal = next_normal;
        i += 1;
    }

    points_shifted[np - 1] = points[np - 1].add(prev_normal.mul(offset));

    *shifted = Bezier::from_points(
        points_shifted[map[0]],
        points_shifted[map[1]],
        points_shifted[map[2]],
        points_shifted[map[3]],
    );

    if np > 2 {
        return good_offset(orig, shifted, offset, threshold);
    }
    ShiftResult::Ok
}

/// `addCircle` of qbezier.cpp: writes two segments into `o`.
fn add_circle(b: &Bezier, offset: f64, o: &mut [Bezier]) -> bool {
    let mut normals = [PointF::default(); 3];

    normals[0] = PointF::new(b.y2 - b.y1, b.x1 - b.x2);
    let mut dist = (normals[0].x * normals[0].x + normals[0].y * normals[0].y).sqrt();
    if q_fuzzy_is_null(dist) {
        return false;
    }
    normals[0] = normals[0].div(dist);
    normals[2] = PointF::new(b.y4 - b.y3, b.x3 - b.x4);
    dist = (normals[2].x * normals[2].x + normals[2].y * normals[2].y).sqrt();
    if q_fuzzy_is_null(dist) {
        return false;
    }
    normals[2] = normals[2].div(dist);

    normals[1] = PointF::new(b.x1 - b.x2 - b.x3 + b.x4, b.y1 - b.y2 - b.y3 + b.y4);
    normals[1] = normals[1].div(-1.0 * (normals[1].x * normals[1].x + normals[1].y * normals[1].y).sqrt());

    let mut angles = [0.0f64; 2];
    let mut sign = 1.;
    for i in 0..2 {
        let mut cos_a = normals[i].x * normals[i + 1].x + normals[i].y * normals[i + 1].y;
        if cos_a > 1. {
            cos_a = 1.;
        }
        if cos_a < -1. {
            cos_a = -1.;
        }
        angles[i] = cos_a.acos() * FRAC_1_PI;
    }

    if angles[0] + angles[1] > 1. {
        // more than 180 degrees
        normals[1] = normals[1].neg();
        angles[0] = 1. - angles[0];
        angles[1] = 1. - angles[1];
        sign = -1.;
    }

    let mut circle = [PointF::default(); 3];
    circle[0] = PointF::new(b.x1, b.y1).add(normals[0].mul(offset));
    circle[1] = PointF::new(0.5 * (b.x1 + b.x4), 0.5 * (b.y1 + b.y4)).add(normals[1].mul(offset));
    circle[2] = PointF::new(b.x4, b.y4).add(normals[2].mul(offset));

    for i in 0..2 {
        let kappa = 2.0 * KAPPA * sign * offset * angles[i];

        let seg = &mut o[i];
        seg.x1 = circle[i].x;
        seg.y1 = circle[i].y;
        seg.x2 = circle[i].x - normals[i].y * kappa;
        seg.y2 = circle[i].y + normals[i].x * kappa;
        seg.x3 = circle[i + 1].x + normals[i + 1].y * kappa;
        seg.y3 = circle[i + 1].y - normals[i + 1].x * kappa;
        seg.x4 = circle[i + 1].x;
        seg.y4 = circle[i + 1].y;
    }
    true
}
