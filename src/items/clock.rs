//! The clock item (ITM-017, step 1.4 part): the wall-second tick, the colon that is on at even seconds, the damage of one second.
//!
//! The picture itself (`panel-clock-{on,off}.svg`, DSEG7 Classic Bold Italic, `clockface.py`) is Stage 2. Until then the item draws
//! a placeholder colon in the slot's picture rectangle, so the commit and its damage are real: the original repaints the whole
//! picture rectangle every second (the markup swaps `on`/`off`), and so does this item.

use tiny_skia::{Paint, Pixmap, Rect, Transform};

use super::Item;
use crate::layout::Rect as LRect;
use crate::render::frame::IRect;
use crate::theme::Rgb;

pub struct ClockItem {
    bounds: IRect,
    /// device rectangle of the colon (the placeholder's whole drawing)
    colon: [IRect; 2],
    colour: Rgb,
    /// what the picture shows now: (second parity is even, minute since the epoch)
    shown: Option<(bool, i64)>,
    /// how many times the picture was drawn (a tick without a change draws nothing)
    pub paints: u32,
    /// the item is lit (pointer over it, or its popup open): opacity 1.0 instead of 0.62 (LAY-012, step 1.5)
    lit: bool,
}

impl ClockItem {
    /// `picture`: the logical rectangle of the clock's picture in the panel (layout `Slot.picture`).
    pub fn new(picture: LRect, dpr: f64, colour: Rgb) -> ClockItem {
        let bounds = IRect::covering(picture.x, picture.y, picture.w, picture.h, dpr);
        let (cx, w) = ((bounds.x0 + bounds.x1) / 2, ((3.0 * dpr).round() as i32).max(1));
        let dot = |y: i32| IRect::new(cx - w / 2, y - w / 2, cx - w / 2 + w, y - w / 2 + w);
        let (h, y0) = (bounds.height(), bounds.y0);
        ClockItem { bounds, colon: [dot(y0 + h / 3), dot(y0 + 2 * h / 3)], colour, shown: None, paints: 0, lit: false }
    }

    /// `panel-clock-render`: the colon is on when `second % 2 == 0`.
    pub fn state_of(unix_secs: f64) -> (bool, i64) {
        let s = unix_secs.floor() as i64;
        (s.rem_euclid(2) == 0, s.div_euclid(60))
    }

    pub fn colon_on(&self) -> bool {
        self.shown.is_some_and(|(on, _)| on)
    }
}

impl Item for ClockItem {
    fn kind(&self) -> &str {
        "clock"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn wants_clock(&self) -> bool {
        true
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("clock", self.bounds)]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        Some(self.bounds)
    }

    fn on_second(&mut self, unix_secs: f64) -> Option<IRect> {
        let now = Self::state_of(unix_secs);
        if self.shown == Some(now) {
            return None;
        }
        self.shown = Some(now);
        Some(self.bounds)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.paints += 1;
        if !self.colon_on() {
            return;
        }
        let mut paint = Paint::default();
        // the clock item sits at the compact opacity 0.62, lit 1.0 (LAY-012); placeholder colour only
        let Rgb(r, g, b) = self.colour;
        paint.set_color_rgba8(r, g, b, (crate::wayland::input::opacity(self.lit) * 255.0).round() as u8);
        for dot in self.colon {
            let d = dot.intersect(clip).clip_to((canvas.width(), canvas.height()));
            if d.is_empty() {
                continue;
            }
            if let Some(rect) = Rect::from_ltrb(d.x0 as f32, d.y0 as f32, d.x1 as f32, d.y1 as f32) {
                canvas.fill_rect(rect, &paint, Transform::identity(), None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> ClockItem {
        ClockItem::new(LRect { x: 1917.78, y: 8.0, w: 86.43, h: 31.43 }, 1.4, Rgb(0xc6, 0xd0, 0xd9))
    }

    // parity: ITM-017 parity: G1-253
    #[test]
    fn the_colon_is_on_at_even_seconds() {
        assert!(ClockItem::state_of(1_700_000_000.2).0, "even second");
        assert!(!ClockItem::state_of(1_700_000_001.9).0, "odd second");
        // 1_699_999_980 = 28_333_333 * 60: a minute boundary
        assert_eq!(ClockItem::state_of(1_699_999_980.0 + 59.5).1, ClockItem::state_of(1_699_999_981.0).1, "same minute");
        assert_ne!(ClockItem::state_of(1_699_999_980.0 + 60.0).1, ClockItem::state_of(1_699_999_980.0 + 59.9).1);
        assert!(!ClockItem::state_of(-1.0).0, "before the epoch: second -1 is odd");
    }

    #[test]
    fn a_second_changes_the_picture_only_when_the_state_changes() {
        let mut c = item();
        let bounds = c.bounds();
        assert_eq!(c.on_second(10.0), Some(bounds), "first time: the picture is new");
        assert_eq!(c.on_second(10.7), None, "same second: nothing to draw");
        assert_eq!(c.on_second(11.0), Some(bounds), "colon flips");
        assert_eq!(c.on_second(12.0), Some(bounds));
        // a fixed time (SKY_FIXED_TIME) never changes: no damage at all
        let mut fixed = item();
        assert!(fixed.on_second(1_700_000_000.0).is_some());
        for _ in 0..5 {
            assert_eq!(fixed.on_second(1_700_000_000.0), None);
        }
    }

    #[test]
    fn a_time_jump_is_shown_at_the_next_tick() {
        let mut c = item();
        c.on_second(1_700_000_000.0);
        // the clock was set back an hour: the very next tick draws the new state (M8)
        assert!(c.on_second(1_700_000_000.0 - 3600.0 + 1.0).is_some());
    }

    // parity: LAY-012
    #[test]
    fn the_clock_is_dim_until_lit_and_a_change_of_light_damages_its_picture() {
        let alpha = |c: &mut ClockItem| {
            let mut pm = Pixmap::new(2900, 66).expect("pixmap");
            c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
            pm.pixels().iter().map(|p| p.alpha()).max().unwrap_or(0)
        };
        let mut c = item();
        c.on_second(10.0);
        assert_eq!(alpha(&mut c), 158, "0.62");
        assert_eq!(c.set_lit(true), Some(c.bounds()));
        assert_eq!(c.set_lit(true), None, "no change, no damage");
        assert_eq!(alpha(&mut c), 255, "1.0");
        assert_eq!(c.set_lit(false), Some(c.bounds()));
        assert_eq!(alpha(&mut c), 158);
    }

    #[test]
    fn the_colon_is_drawn_inside_the_bounds_and_only_when_on() {
        let mut c = item();
        let mut pm = Pixmap::new(2900, 66).expect("pixmap");
        c.on_second(10.0);
        c.paint_dynamic(&mut pm, IRect::full((2900, 66)));
        let lit: Vec<usize> = pm.pixels().iter().enumerate().filter(|(_, p)| p.alpha() != 0).map(|(i, _)| i).collect();
        assert!(!lit.is_empty());
        let b = c.bounds();
        assert!(lit.iter().all(|i| b.contains(&IRect::new((i % 2900) as i32, (i / 2900) as i32, (i % 2900) as i32 + 1, (i / 2900) as i32 + 1))));
        let mut off = Pixmap::new(2900, 66).expect("pixmap");
        c.on_second(11.0);
        c.paint_dynamic(&mut off, IRect::full((2900, 66)));
        assert!(off.pixels().iter().all(|p| p.alpha() == 0), "odd second: colon off");
    }
}
