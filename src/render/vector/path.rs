//! `QPainterPath` (qpainterpath.cpp, the parts QtSvg uses) and `QVectorPath` (qvectorpath_p.h).

use super::transform::{fuzzy_compare, RectF};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementType {
    MoveTo,
    LineTo,
    CurveTo,
    CurveToData,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Element {
    pub x: f64,
    pub y: f64,
    pub kind: ElementType,
}

/// `Qt::FillRule`: `Winding` = `WindingFill`, `OddEven` = `OddEvenFill`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillRule {
    OddEven,
    Winding,
}

#[derive(Clone, Debug)]
pub struct PainterPath {
    pub elements: Vec<Element>,
    require_move_to: bool,
    c_start: usize,
    /// `hasWindingFill` of the private data (a default path is OddEven: `QPainterPathPrivate` initialises it to false).
    pub winding_fill: bool,
    has_data: bool,
}

impl Default for PainterPath {
    fn default() -> Self {
        PainterPath::new()
    }
}

fn is_valid_coord(c: f64) -> bool {
    // qpainterpath.cpp:40 isValidCoord
    c.is_finite() && c.abs() < 1e128
}

impl PainterPath {
    #[must_use]
    pub fn new() -> PainterPath {
        PainterPath { elements: Vec::new(), require_move_to: false, c_start: 0, winding_fill: false, has_data: false }
    }

    fn ensure_data(&mut self) {
        if !self.has_data {
            self.elements.push(Element { x: 0.0, y: 0.0, kind: ElementType::MoveTo });
            self.has_data = true;
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.has_data || (self.elements.len() == 1 && self.elements[0].kind == ElementType::MoveTo)
    }

    pub fn set_fill_rule(&mut self, rule: FillRule) {
        // QPainterPath::setFillRule: ensureData, detach, d->hasWindingFill = (rule == Qt::WindingFill)
        self.ensure_data();
        self.winding_fill = rule == FillRule::Winding;
    }

    #[must_use]
    pub fn fill_rule(&self) -> FillRule {
        if self.winding_fill { FillRule::Winding } else { FillRule::OddEven }
    }

    fn last(&self) -> Element {
        self.elements[self.elements.len() - 1]
    }

    fn maybe_move_to(&mut self) {
        if self.require_move_to {
            let mut e = self.last();
            e.kind = ElementType::MoveTo;
            self.elements.push(e);
            self.require_move_to = false;
        }
    }

    pub fn move_to(&mut self, x: f64, y: f64) {
        if !is_valid_coord(x) || !is_valid_coord(y) {
            return;
        }
        self.ensure_data();
        self.require_move_to = false;
        let n = self.elements.len();
        if self.elements[n - 1].kind == ElementType::MoveTo {
            self.elements[n - 1].x = x;
            self.elements[n - 1].y = y;
        } else {
            self.elements.push(Element { x, y, kind: ElementType::MoveTo });
        }
        self.c_start = self.elements.len() - 1;
    }

    pub fn line_to(&mut self, x: f64, y: f64) {
        if !is_valid_coord(x) || !is_valid_coord(y) {
            return;
        }
        self.ensure_data();
        self.maybe_move_to();
        let l = self.last();
        if x == l.x && y == l.y {
            return;
        }
        self.elements.push(Element { x, y, kind: ElementType::LineTo });
    }

    pub fn cubic_to(&mut self, c1: (f64, f64), c2: (f64, f64), e: (f64, f64)) {
        for p in [c1, c2, e] {
            if !is_valid_coord(p.0) || !is_valid_coord(p.1) {
                return;
            }
        }
        self.ensure_data();
        let l = self.last();
        if l.x == c1.0 && l.y == c1.1 && c1 == c2 && c2 == e {
            return;
        }
        self.maybe_move_to();
        self.elements.push(Element { x: c1.0, y: c1.1, kind: ElementType::CurveTo });
        self.elements.push(Element { x: c2.0, y: c2.1, kind: ElementType::CurveToData });
        self.elements.push(Element { x: e.0, y: e.1, kind: ElementType::CurveToData });
    }

    pub fn quad_to(&mut self, c: (f64, f64), e: (f64, f64)) {
        for p in [c, e] {
            if !is_valid_coord(p.0) || !is_valid_coord(p.1) {
                return;
            }
        }
        self.ensure_data();
        let prev = self.last();
        if prev.x == c.0 && prev.y == c.1 && c == e {
            return;
        }
        let c1 = ((prev.x + 2.0 * c.0) / 3.0, (prev.y + 2.0 * c.1) / 3.0);
        let c2 = ((e.0 + 2.0 * c.0) / 3.0, (e.1 + 2.0 * c.1) / 3.0);
        self.cubic_to(c1, c2, e);
    }

    pub fn close_subpath(&mut self) {
        if self.is_empty() {
            return;
        }
        // QPainterPathPrivate::close()
        self.require_move_to = true;
        let first = self.elements[self.c_start];
        let n = self.elements.len();
        let last = self.elements[n - 1];
        if first.x != last.x || first.y != last.y {
            let fuzzy = fuzzy_compare(first.x, last.x) && fuzzy_compare(first.y, last.y);
            if fuzzy {
                self.elements[n - 1].x = first.x;
                self.elements[n - 1].y = first.y;
            } else {
                self.elements.push(Element { x: first.x, y: first.y, kind: ElementType::LineTo });
            }
        }
    }

    /// `QPainterPath::addRect` (rect with valid coordinates, not null).
    pub fn add_rect(&mut self, r: RectF) {
        if r.is_null() {
            return;
        }
        self.ensure_data();
        self.move_to(r.x, r.y);
        self.elements.push(Element { x: r.x + r.w, y: r.y, kind: ElementType::LineTo });
        self.elements.push(Element { x: r.x + r.w, y: r.y + r.h, kind: ElementType::LineTo });
        self.elements.push(Element { x: r.x, y: r.y + r.h, kind: ElementType::LineTo });
        self.elements.push(Element { x: r.x, y: r.y, kind: ElementType::LineTo });
        self.require_move_to = true;
    }

    /// `QPainterPath::controlPointRect` (min/max over every element).
    #[must_use]
    pub fn control_point_rect(&self) -> RectF {
        if !self.has_data {
            return RectF::new(0.0, 0.0, 0.0, 0.0);
        }
        let e0 = self.elements[0];
        let (mut minx, mut maxx, mut miny, mut maxy) = (e0.x, e0.x, e0.y, e0.y);
        for e in &self.elements[1..] {
            if e.x > maxx {
                maxx = e.x;
            } else if e.x < minx {
                minx = e.x;
            }
            if e.y > maxy {
                maxy = e.y;
            } else if e.y < miny {
                miny = e.y;
            }
        }
        RectF::new(minx, miny, maxx - minx, maxy - miny)
    }

    /// `QPainterPathPrivate::vectorPath()`.
    #[must_use]
    pub fn vector_path(&self) -> VectorPath {
        let mut points = Vec::with_capacity(self.elements.len());
        let mut types = Vec::with_capacity(self.elements.len());
        let mut flags = 0u32;
        let mut is_lines = true;
        for (i, e) in self.elements.iter().enumerate() {
            types.push(e.kind);
            points.push((e.x, e.y));
            if e.kind == ElementType::CurveTo {
                flags |= VectorPath::CURVED_SHAPE;
            }
            let want = if i % 2 == 0 { ElementType::MoveTo } else { ElementType::LineTo };
            is_lines = is_lines && e.kind == want;
        }
        flags |= if self.winding_fill { VectorPath::WINDING_FILL } else { VectorPath::ODD_EVEN_FILL };
        if is_lines {
            flags |= VectorPath::LINES_SHAPE;
        } else {
            flags |= VectorPath::AREA_SHAPE;
            // NonConvexShapeMask is only a hint for other engines; the raster engine does not read it
            flags |= VectorPath::NON_CONVEX_SHAPE;
        }
        VectorPath { points, types: Some(types), hints: flags }
    }
}

/// `QVectorPath`.
#[derive(Clone, Debug)]
pub struct VectorPath {
    pub points: Vec<(f64, f64)>,
    pub types: Option<Vec<ElementType>>,
    pub hints: u32,
}

impl VectorPath {
    pub const AREA_SHAPE: u32 = 0x0001;
    pub const NON_CONVEX_SHAPE: u32 = 0x0002;
    pub const CURVED_SHAPE: u32 = 0x0004;
    pub const LINES_SHAPE: u32 = 0x0008;
    pub const RECTANGLE_SHAPE: u32 = 0x0010;
    pub const SHAPE_MASK: u32 = 0x001f;
    pub const ODD_EVEN_FILL: u32 = 0x1000;
    pub const WINDING_FILL: u32 = 0x2000;
    pub const IMPLICIT_CLOSE: u32 = 0x4000;
    pub const EXPLICIT_OPEN: u32 = 0x8000;
    pub const RECTANGLE_HINT: u32 = Self::AREA_SHAPE | Self::RECTANGLE_SHAPE;
    pub const LINES_HINT: u32 = Self::LINES_SHAPE;
    pub const POLYGON_HINT: u32 = Self::AREA_SHAPE | Self::NON_CONVEX_SHAPE;
    pub const ARBITRARY_SHAPE_HINT: u32 = Self::AREA_SHAPE | Self::NON_CONVEX_SHAPE | Self::CURVED_SHAPE;
    pub const ROUNDED_RECT_HINT: u32 = Self::AREA_SHAPE | Self::CURVED_SHAPE;

    #[must_use]
    pub fn shape(&self) -> u32 {
        self.hints & Self::SHAPE_MASK
    }
    #[must_use]
    pub fn has_implicit_close(&self) -> bool {
        self.hints & Self::IMPLICIT_CLOSE != 0
    }
    #[must_use]
    pub fn has_explicit_open(&self) -> bool {
        self.hints & Self::EXPLICIT_OPEN != 0
    }
    #[must_use]
    pub fn has_winding_fill(&self) -> bool {
        self.hints & Self::WINDING_FILL != 0
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
    /// `QVectorPath::controlPointRect`.
    #[must_use]
    pub fn control_point_rect(&self) -> RectF {
        if self.points.is_empty() {
            return RectF::new(0.0, 0.0, 0.0, 0.0);
        }
        let (mut x1, mut y1) = self.points[0];
        let (mut x2, mut y2) = (x1, y1);
        for &(x, y) in &self.points[1..] {
            if x < x1 {
                x1 = x;
            } else if x > x2 {
                x2 = x;
            }
            if y < y1 {
                y1 = y;
            } else if y > y2 {
                y2 = y;
            }
        }
        RectF::new(x1, y1, x2 - x1, y2 - y1)
    }
}
