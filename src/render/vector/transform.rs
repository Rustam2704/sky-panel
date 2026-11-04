//! Translation of Qt 6.12's `QTransform` (qtbase/src/gui/painting/qtransform.cpp/.h): the same lazy type tracking (`m_type`,
//! `m_dirty`) and the same operation order, because the raster engine picks code paths by `type()` and the doubles must agree bit
//! for bit.

use std::cell::Cell;

/// `qFuzzyIsNull(double)`.
#[must_use]
pub fn fuzzy_is_null(d: f64) -> bool {
    d.abs() <= 0.000_000_000_001
}

/// `qFuzzyCompare(double, double)`.
#[must_use]
pub fn fuzzy_compare(p1: f64, p2: f64) -> bool {
    (p1 - p2).abs() * 1_000_000_000_000.0 <= p1.abs().min(p2.abs())
}

/// `QTransform::TransformationType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tx {
    None = 0,
    Translate = 1,
    Scale = 2,
    Rotate = 4,
    Shear = 8,
    Project = 16,
}

impl Tx {
    fn from_u8(v: u8) -> Tx {
        match v {
            0 => Tx::None,
            1 => Tx::Translate,
            2 => Tx::Scale,
            4 => Tx::Rotate,
            8 => Tx::Shear,
            _ => Tx::Project,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Transform {
    /// `m_matrix[row][col]`
    m: [[f64; 3]; 3],
    ty: Cell<u8>,
    dirty: Cell<u8>,
}

impl Default for Transform {
    fn default() -> Self {
        Transform::new()
    }
}

impl PartialEq for Transform {
    fn eq(&self, o: &Transform) -> bool {
        self.m == o.m
    }
}

impl Transform {
    #[must_use]
    pub fn new() -> Transform {
        Transform { m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], ty: Cell::new(0), dirty: Cell::new(0) }
    }

    /// `QTransform(h11, h12, h21, h22, dx, dy)`.
    #[must_use]
    pub fn from_affine(h11: f64, h12: f64, h21: f64, h22: f64, dx: f64, dy: f64) -> Transform {
        Transform { m: [[h11, h12, 0.0], [h21, h22, 0.0], [dx, dy, 1.0]], ty: Cell::new(0), dirty: Cell::new(Tx::Shear as u8) }
    }

    /// `QTransform(h11 .. h33)`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn from_matrix(h11: f64, h12: f64, h13: f64, h21: f64, h22: f64, h23: f64, h31: f64, h32: f64, h33: f64) -> Transform {
        Transform { m: [[h11, h12, h13], [h21, h22, h23], [h31, h32, h33]], ty: Cell::new(0), dirty: Cell::new(Tx::Project as u8) }
    }

    #[must_use]
    pub fn from_translate(dx: f64, dy: f64) -> Transform {
        let t = Transform::from_matrix(1.0, 0.0, 0.0, 0.0, 1.0, 0.0, dx, dy, 1.0);
        t.ty.set(if dx == 0.0 && dy == 0.0 { Tx::None } else { Tx::Translate } as u8);
        t.dirty.set(0);
        t
    }

    #[must_use]
    pub fn from_scale(sx: f64, sy: f64) -> Transform {
        let t = Transform::from_matrix(sx, 0.0, 0.0, 0.0, sy, 0.0, 0.0, 0.0, 1.0);
        t.ty.set(if sx == 1.0 && sy == 1.0 { Tx::None } else { Tx::Scale } as u8);
        t.dirty.set(0);
        t
    }

    #[must_use]
    pub fn m11(&self) -> f64 {
        self.m[0][0]
    }
    #[must_use]
    pub fn m12(&self) -> f64 {
        self.m[0][1]
    }
    #[must_use]
    pub fn m13(&self) -> f64 {
        self.m[0][2]
    }
    #[must_use]
    pub fn m21(&self) -> f64 {
        self.m[1][0]
    }
    #[must_use]
    pub fn m22(&self) -> f64 {
        self.m[1][1]
    }
    #[must_use]
    pub fn m23(&self) -> f64 {
        self.m[1][2]
    }
    #[must_use]
    pub fn m33(&self) -> f64 {
        self.m[2][2]
    }
    #[must_use]
    pub fn dx(&self) -> f64 {
        self.m[2][0]
    }
    #[must_use]
    pub fn dy(&self) -> f64 {
        self.m[2][1]
    }

    /// `QTransform::type()`.
    #[must_use]
    pub fn tx_type(&self) -> Tx {
        let dirty = self.dirty.get();
        let ty = self.ty.get();
        if dirty == 0 || dirty < ty {
            return Tx::from_u8(ty);
        }
        let m = &self.m;
        let mut step = Tx::from_u8(dirty);
        let r = loop {
            match step {
                Tx::Project => {
                    if !fuzzy_is_null(m[0][2]) || !fuzzy_is_null(m[1][2]) || !fuzzy_is_null(m[2][2] - 1.0) {
                        break Tx::Project;
                    }
                    step = Tx::Shear;
                }
                Tx::Shear | Tx::Rotate => {
                    if !fuzzy_is_null(m[0][1]) || !fuzzy_is_null(m[1][0]) {
                        let dot = m[0][0] * m[1][0] + m[0][1] * m[1][1];
                        break if fuzzy_is_null(dot) { Tx::Rotate } else { Tx::Shear };
                    }
                    step = Tx::Scale;
                }
                Tx::Scale => {
                    if !fuzzy_is_null(m[0][0] - 1.0) || !fuzzy_is_null(m[1][1] - 1.0) {
                        break Tx::Scale;
                    }
                    step = Tx::Translate;
                }
                Tx::Translate => {
                    if !fuzzy_is_null(m[2][0]) || !fuzzy_is_null(m[2][1]) {
                        break Tx::Translate;
                    }
                    step = Tx::None;
                }
                Tx::None => break Tx::None,
            }
        };
        self.ty.set(r as u8);
        self.dirty.set(0);
        r
    }

    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.tx_type() == Tx::None
    }

    #[must_use]
    pub fn is_affine(&self) -> bool {
        self.tx_type() < Tx::Project
    }

    #[must_use]
    pub fn is_rotating(&self) -> bool {
        self.tx_type() >= Tx::Rotate
    }

    #[must_use]
    pub fn determinant(&self) -> f64 {
        let m = &self.m;
        m[0][0] * (m[2][2] * m[1][1] - m[2][1] * m[1][2]) - m[1][0] * (m[2][2] * m[0][1] - m[2][1] * m[0][2])
            + m[2][0] * (m[1][2] * m[0][1] - m[1][1] * m[0][2])
    }

    #[must_use]
    pub fn adjoint(&self) -> Transform {
        let m = &self.m;
        let h11 = m[1][1] * m[2][2] - m[1][2] * m[2][1];
        let h21 = m[1][2] * m[2][0] - m[1][0] * m[2][2];
        let h31 = m[1][0] * m[2][1] - m[1][1] * m[2][0];
        let h12 = m[0][2] * m[2][1] - m[0][1] * m[2][2];
        let h22 = m[0][0] * m[2][2] - m[0][2] * m[2][0];
        let h32 = m[0][1] * m[2][0] - m[0][0] * m[2][1];
        let h13 = m[0][1] * m[1][2] - m[0][2] * m[1][1];
        let h23 = m[0][2] * m[1][0] - m[0][0] * m[1][2];
        let h33 = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        Transform::from_matrix(h11, h12, h13, h21, h22, h23, h31, h32, h33)
    }

    /// `QTransform::inverted` (returns the identity and `false` when singular).
    #[must_use]
    pub fn inverted(&self) -> (Transform, bool) {
        let mut invert = Transform::new();
        let mut inv = true;
        match self.tx_type() {
            Tx::None => {}
            Tx::Translate => {
                invert.m[2][0] = -self.m[2][0];
                invert.m[2][1] = -self.m[2][1];
            }
            Tx::Scale => {
                inv = !fuzzy_is_null(self.m[0][0]);
                inv &= !fuzzy_is_null(self.m[1][1]);
                if inv {
                    invert.m[0][0] = 1.0 / self.m[0][0];
                    invert.m[1][1] = 1.0 / self.m[1][1];
                    invert.m[2][0] = -self.m[2][0] * invert.m[0][0];
                    invert.m[2][1] = -self.m[2][1] * invert.m[1][1];
                }
            }
            _ => {
                let det = self.determinant();
                inv = !fuzzy_is_null(det);
                if inv {
                    // adjoint() / det: `operator/=(div)` multiplies every element by 1/div (qtransform.h:266)
                    let a = self.adjoint();
                    let d = 1.0 / det;
                    for r in 0..3 {
                        for c in 0..3 {
                            invert.m[r][c] = a.m[r][c] * d;
                        }
                    }
                }
            }
        }
        if inv {
            invert.ty.set(self.ty.get());
            invert.dirty.set(self.dirty.get());
        }
        (invert, inv)
    }

    pub fn translate(&mut self, dx: f64, dy: f64) -> &mut Self {
        if dx == 0.0 && dy == 0.0 {
            return self;
        }
        match self.tx_type() {
            Tx::None => {
                self.m[2][0] = dx;
                self.m[2][1] = dy;
            }
            Tx::Translate => {
                self.m[2][0] += dx;
                self.m[2][1] += dy;
            }
            Tx::Scale => {
                self.m[2][0] += dx * self.m[0][0];
                self.m[2][1] += dy * self.m[1][1];
            }
            t @ (Tx::Project | Tx::Shear | Tx::Rotate) => {
                if t == Tx::Project {
                    self.m[2][2] += dx * self.m[0][2] + dy * self.m[1][2];
                }
                self.m[2][0] += dx * self.m[0][0] + dy * self.m[1][0];
                self.m[2][1] += dy * self.m[1][1] + dx * self.m[0][1];
            }
        }
        if self.dirty.get() < Tx::Translate as u8 {
            self.dirty.set(Tx::Translate as u8);
        }
        self
    }

    pub fn scale(&mut self, sx: f64, sy: f64) -> &mut Self {
        if sx == 1.0 && sy == 1.0 {
            return self;
        }
        match self.tx_type() {
            Tx::None | Tx::Translate => {
                self.m[0][0] = sx;
                self.m[1][1] = sy;
            }
            t @ (Tx::Project | Tx::Rotate | Tx::Shear | Tx::Scale) => {
                if t == Tx::Project {
                    self.m[0][2] *= sx;
                    self.m[1][2] *= sy;
                }
                if t != Tx::Scale {
                    self.m[0][1] *= sx;
                    self.m[1][0] *= sy;
                }
                self.m[0][0] *= sx;
                self.m[1][1] *= sy;
            }
        }
        if self.dirty.get() < Tx::Scale as u8 {
            self.dirty.set(Tx::Scale as u8);
        }
        self
    }

    pub fn shear(&mut self, sh: f64, sv: f64) -> &mut Self {
        if sh == 0.0 && sv == 0.0 {
            return self;
        }
        match self.tx_type() {
            Tx::None | Tx::Translate => {
                self.m[0][1] = sv;
                self.m[1][0] = sh;
            }
            Tx::Scale => {
                self.m[0][1] = sv * self.m[1][1];
                self.m[1][0] = sh * self.m[0][0];
            }
            t @ (Tx::Project | Tx::Rotate | Tx::Shear) => {
                if t == Tx::Project {
                    let tm13 = sv * self.m[1][2];
                    let tm23 = sh * self.m[0][2];
                    self.m[0][2] += tm13;
                    self.m[1][2] += tm23;
                }
                let tm11 = sv * self.m[1][0];
                let tm22 = sh * self.m[0][1];
                let tm12 = sv * self.m[1][1];
                let tm21 = sh * self.m[0][0];
                self.m[0][0] += tm11;
                self.m[0][1] += tm12;
                self.m[1][0] += tm21;
                self.m[1][1] += tm22;
            }
        }
        if self.dirty.get() < Tx::Shear as u8 {
            self.dirty.set(Tx::Shear as u8);
        }
        self
    }

    /// `QTransform::rotate(a)` about the Z axis, degrees.
    pub fn rotate(&mut self, a: f64) -> &mut Self {
        if a == 0.0 {
            return self;
        }
        let (mut sina, mut cosa) = (0.0f64, 0.0f64);
        if a == 90.0 || a == -270.0 {
            sina = 1.0;
        } else if a == 270.0 || a == -90.0 {
            sina = -1.0;
        } else if a == 180.0 {
            cosa = -1.0;
        } else {
            let b = a * (std::f64::consts::PI / 180.0);
            sina = b.sin();
            cosa = b.cos();
        }
        match self.tx_type() {
            Tx::None | Tx::Translate => {
                self.m[0][0] = cosa;
                self.m[0][1] = sina;
                self.m[1][0] = -sina;
                self.m[1][1] = cosa;
            }
            Tx::Scale => {
                let tm11 = cosa * self.m[0][0];
                let tm12 = sina * self.m[1][1];
                let tm21 = -sina * self.m[0][0];
                let tm22 = cosa * self.m[1][1];
                self.m[0][0] = tm11;
                self.m[0][1] = tm12;
                self.m[1][0] = tm21;
                self.m[1][1] = tm22;
            }
            t @ (Tx::Project | Tx::Rotate | Tx::Shear) => {
                if t == Tx::Project {
                    let tm13 = cosa * self.m[0][2] + sina * self.m[1][2];
                    let tm23 = -sina * self.m[0][2] + cosa * self.m[1][2];
                    self.m[0][2] = tm13;
                    self.m[1][2] = tm23;
                }
                let tm11 = cosa * self.m[0][0] + sina * self.m[1][0];
                let tm12 = cosa * self.m[0][1] + sina * self.m[1][1];
                let tm21 = -sina * self.m[0][0] + cosa * self.m[1][0];
                let tm22 = -sina * self.m[0][1] + cosa * self.m[1][1];
                self.m[0][0] = tm11;
                self.m[0][1] = tm12;
                self.m[1][0] = tm21;
                self.m[1][1] = tm22;
            }
        }
        if self.dirty.get() < Tx::Rotate as u8 {
            self.dirty.set(Tx::Rotate as u8);
        }
        self
    }

    /// `QTransform::operator*` (`self * o`: `self` is applied first).
    #[must_use]
    pub fn mul(&self, o: &Transform) -> Transform {
        let other_type = o.tx_type();
        if other_type == Tx::None {
            return self.clone();
        }
        let this_type = self.tx_type();
        if this_type == Tx::None {
            return o.clone();
        }
        let a = &self.m;
        let b = &o.m;
        let mut t = Transform::new();
        let ty = this_type.max(other_type);
        match ty {
            Tx::None => {}
            Tx::Translate => {
                t.m[2][0] = a[2][0] + b[2][0];
                t.m[2][1] = a[2][1] + b[2][1];
            }
            Tx::Scale => {
                t.m[0][0] = a[0][0] * b[0][0];
                t.m[1][1] = a[1][1] * b[1][1];
                t.m[2][0] = a[2][0] * b[0][0] + b[2][0];
                t.m[2][1] = a[2][1] * b[1][1] + b[2][1];
            }
            Tx::Rotate | Tx::Shear => {
                let m11 = a[0][0] * b[0][0] + a[0][1] * b[1][0];
                let m12 = a[0][0] * b[0][1] + a[0][1] * b[1][1];
                let m21 = a[1][0] * b[0][0] + a[1][1] * b[1][0];
                let m22 = a[1][0] * b[0][1] + a[1][1] * b[1][1];
                let m31 = a[2][0] * b[0][0] + a[2][1] * b[1][0] + b[2][0];
                let m32 = a[2][0] * b[0][1] + a[2][1] * b[1][1] + b[2][1];
                t.m[0][0] = m11;
                t.m[0][1] = m12;
                t.m[1][0] = m21;
                t.m[1][1] = m22;
                t.m[2][0] = m31;
                t.m[2][1] = m32;
            }
            Tx::Project => {
                let m11 = a[0][0] * b[0][0] + a[0][1] * b[1][0] + a[0][2] * b[2][0];
                let m12 = a[0][0] * b[0][1] + a[0][1] * b[1][1] + a[0][2] * b[2][1];
                let m13 = a[0][0] * b[0][2] + a[0][1] * b[1][2] + a[0][2] * b[2][2];
                let m21 = a[1][0] * b[0][0] + a[1][1] * b[1][0] + a[1][2] * b[2][0];
                let m22 = a[1][0] * b[0][1] + a[1][1] * b[1][1] + a[1][2] * b[2][1];
                let m23 = a[1][0] * b[0][2] + a[1][1] * b[1][2] + a[1][2] * b[2][2];
                let m31 = a[2][0] * b[0][0] + a[2][1] * b[1][0] + a[2][2] * b[2][0];
                let m32 = a[2][0] * b[0][1] + a[2][1] * b[1][1] + a[2][2] * b[2][1];
                let m33 = a[2][0] * b[0][2] + a[2][1] * b[1][2] + a[2][2] * b[2][2];
                t.m = [[m11, m12, m13], [m21, m22, m23], [m31, m32, m33]];
            }
        }
        t.dirty.set(ty as u8);
        t.ty.set(ty as u8);
        t
    }

    /// `QTransform::do_map`.
    #[must_use]
    pub fn map(&self, x: f64, y: f64) -> (f64, f64) {
        let t = self.tx_type();
        let m = &self.m;
        match t {
            Tx::None => (x, y),
            Tx::Translate => (x + m[2][0], y + m[2][1]),
            Tx::Scale => (m[0][0] * x + m[2][0], m[1][1] * y + m[2][1]),
            Tx::Rotate | Tx::Shear | Tx::Project => {
                let mut nx = m[0][0] * x + m[1][0] * y + m[2][0];
                let mut ny = m[0][1] * x + m[1][1] * y + m[2][1];
                if t == Tx::Project {
                    let mut w = m[0][2] * x + m[1][2] * y + m[2][2];
                    let near_clip = 0.000_001;
                    if w < near_clip {
                        w = near_clip;
                    }
                    w = 1.0 / w;
                    nx *= w;
                    ny *= w;
                }
                (nx, ny)
            }
        }
    }

    /// `QTransform::mapRect(QRectF)` for rectangles given as (x, y, w, h).
    #[must_use]
    pub fn map_rect(&self, r: RectF) -> RectF {
        let t = self.tx_type();
        if t <= Tx::Translate {
            return RectF { x: r.x + self.m[2][0], y: r.y + self.m[2][1], w: r.w, h: r.h };
        }
        if t <= Tx::Scale {
            let mut x = self.m[0][0] * r.x + self.m[2][0];
            let mut y = self.m[1][1] * r.y + self.m[2][1];
            let mut w = self.m[0][0] * r.w;
            let mut h = self.m[1][1] * r.h;
            if w < 0.0 {
                w = -w;
                x -= w;
            }
            if h < 0.0 {
                h = -h;
                y -= h;
            }
            return RectF { x, y, w, h };
        }
        let (x0, y0) = self.map(r.x, r.y);
        let (mut xmin, mut ymin, mut xmax, mut ymax) = (x0, y0, x0, y0);
        for (px, py) in [(r.x + r.w, r.y), (r.x + r.w, r.y + r.h), (r.x, r.y + r.h)] {
            let (x, y) = self.map(px, py);
            xmin = xmin.min(x);
            ymin = ymin.min(y);
            xmax = xmax.max(x);
            ymax = ymax.max(y);
        }
        RectF { x: xmin, y: ymin, w: xmax - xmin, h: ymax - ymin }
    }
}

/// `QRectF` (x, y, width, height); `right()` = x + w, `bottom()` = y + h as in Qt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    #[must_use]
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> RectF {
        RectF { x, y, w, h }
    }
    #[must_use]
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    #[must_use]
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    /// `QRectF::isNull` (both width and height null, fuzzy).
    #[must_use]
    pub fn is_null(&self) -> bool {
        self.w == 0.0 && self.h == 0.0
    }
    /// `QRectF::isEmpty`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    /// `QRectF::normalized`.
    #[must_use]
    pub fn normalized(&self) -> RectF {
        let mut r = *self;
        if self.w < 0.0 {
            r.x += self.w;
            r.w = -self.w;
        }
        if self.h < 0.0 {
            r.y += self.h;
            r.h = -self.h;
        }
        r
    }
}
