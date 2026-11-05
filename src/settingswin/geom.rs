//! Logical-pixel rectangles of the settings window's widget kit.

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.0 < self.right() && p.1 >= self.y && p.1 < self.bottom()
    }

    pub fn inset(&self, d: f64) -> Rect {
        Rect::new(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        Rect::new(x, y, (r - x).max(0.0), (b - y).max(0.0))
    }

    /// The same rectangle moved by `(dx, dy)`.
    pub fn moved(&self, dx: f64, dy: f64) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// `(left part of width w, the rest)`.
    pub fn split_left(&self, w: f64) -> (Rect, Rect) {
        let w = w.min(self.w).max(0.0);
        (Rect::new(self.x, self.y, w, self.h), Rect::new(self.x + w, self.y, self.w - w, self.h))
    }

    /// `(the rest, right part of width w)`.
    pub fn split_right(&self, w: f64) -> (Rect, Rect) {
        let w = w.min(self.w).max(0.0);
        (Rect::new(self.x, self.y, self.w - w, self.h), Rect::new(self.right() - w, self.y, w, self.h))
    }

    /// A rectangle of height `h` centred vertically in this one (integer halves).
    pub fn centre_y(&self, h: f64) -> Rect {
        Rect::new(self.x, self.y + ((self.h - h) / 2.0).trunc(), self.w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_is_half_open() {
        let r = Rect::new(10.0, 10.0, 5.0, 5.0);
        assert!(r.contains((10.0, 10.0)));
        assert!(!r.contains((15.0, 12.0)));
        assert!(!r.contains((12.0, 15.0)));
    }

    #[test]
    fn intersect_of_disjoint_is_empty() {
        let a = Rect::new(0.0, 0.0, 5.0, 5.0);
        let b = Rect::new(10.0, 10.0, 5.0, 5.0);
        let i = a.intersect(&b);
        assert!(i.w == 0.0 && i.h == 0.0);
    }

    #[test]
    fn splits_keep_the_whole() {
        let (a, b) = Rect::new(0.0, 0.0, 100.0, 10.0).split_left(30.0);
        assert_eq!((a.w, b.x, b.w), (30.0, 30.0, 70.0));
        let (a, b) = Rect::new(0.0, 0.0, 100.0, 10.0).split_right(30.0);
        assert_eq!((a.w, b.x, b.w), (70.0, 70.0, 30.0));
    }
}
