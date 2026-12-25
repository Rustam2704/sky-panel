/// A held press on something that scrolls up and down: at `START` px from its start it scrolls instead of clicking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragScroll { y: f64, scroll: f64, moved: bool }

impl DragScroll {
    pub const START: f64 = 8.0;

    /// A press at `y` on a list that is scrolled by `scroll` px.
    pub fn begin(y: f64, scroll: f64) -> Self { Self { y, scroll, moved: false } }

    /// The requested unclamped scroll in px and whether this move first became a scroll; `None` while it is still a click.
    pub fn moved_to(&mut self, y: f64) -> Option<(f64, bool)> {
        let up = self.y - y;
        if !self.moved && up.abs() < Self::START { return None; }
        let began = !self.moved;
        self.moved = true;
        Some((self.scroll + up, began))
    }

    /// Has the press become a scroll.
    pub fn scrolling(&self) -> bool { self.moved }
}

#[cfg(test)]
mod tests {
    use super::DragScroll;

    #[test]
    fn a_press_scrolls_at_eight_px_and_begins_only_once() {
        let mut drag = DragScroll::begin(100.0, 25.0);
        assert_eq!(drag.moved_to(95.0), None);
        assert!(!drag.scrolling());
        assert_eq!(drag.moved_to(92.0), Some((33.0, true)));
        assert!(drag.scrolling());
        assert_eq!(drag.moved_to(60.0), Some((65.0, false)));
        assert_eq!(drag.moved_to(110.0), Some((15.0, false)));
    }
}
