//! The scrollbar of the panel's own menus, in the look and with the manners of the terminal's bar in rustam
//! (`crates/rustam/src/term/scrollbar.rs`, owner 26.12): a slider 8 px wide with 4 px corners, 3 px from the edge and from the
//! ends of its lane, #3a4048 and #5a6068 under the pointer or in a drag, never shorter than 32 px, so it is easy to take with
//! the pointer or a finger. A press on the slider drags it; a press on the lane beside it brings the slider's middle under
//! the press and drags from there. The trough and its line are not drawn: the menu's own background is behind the slider.

use tiny_skia::Pixmap;

use super::kit::{self, R};

const GAP: f64 = 3.0;
const SLIDER: f64 = 8.0;
const RADIUS: f64 = 4.0;
const MIN_LEN: f64 = 32.0;
/// The strip at the right edge whose presses are the bar's: the slider and the gaps beside it.
pub const WIDTH: f64 = GAP + SLIDER + GAP;
const REST: [u8; 3] = [0x3a, 0x40, 0x48];
const HOT: [u8; 3] = [0x5a, 0x60, 0x68];

/// The bar of a view: `area` is the view's rectangle in the window, `content` the height of what it shows, `scroll` how far
/// that is scrolled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    area: R,
    content: f64,
    scroll: f64,
}

/// The slider held `at` px below its top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grab {
    at: f64,
}

impl Bar {
    /// `None` when the contents fit: there is no bar then.
    pub fn new(area: R, content: f64, scroll: f64) -> Option<Bar> {
        (content > area.3 && area.3 > 2.0 * GAP).then_some(Bar { area, content, scroll })
    }

    /// The lane the slider runs in: its top and its height.
    fn lane(&self) -> (f64, f64) {
        (self.area.1 + GAP, self.area.3 - 2.0 * GAP)
    }

    /// The slider's length: the part of the lane the view is of the contents, at least [`MIN_LEN`].
    fn len(&self) -> f64 {
        let lane = self.lane().1;
        (lane * self.area.3 / self.content).max(MIN_LEN).min(lane)
    }

    /// How far the contents can be scrolled.
    fn travel(&self) -> f64 {
        self.content - self.area.3
    }

    pub fn slider(&self) -> R {
        let ((top, lane), len) = (self.lane(), self.len());
        let down = (lane - len) * (self.scroll / self.travel()).clamp(0.0, 1.0);
        (self.area.0 + self.area.2 - GAP - SLIDER, top + down, SLIDER, len)
    }

    /// Is `p` on the bar's strip?
    pub fn over(&self, p: (f64, f64)) -> bool {
        kit::inside((self.area.0 + self.area.2 - WIDTH, self.area.1, WIDTH, self.area.3), p)
    }

    /// Is `p` on the slider itself (it is lit then)?
    pub fn over_slider(&self, p: (f64, f64)) -> bool {
        let slider = self.slider();
        self.over(p) && p.1 >= slider.1 && p.1 < slider.1 + slider.3
    }

    /// The scroll that puts the slider's top `down` px below the lane's top.
    fn scroll_at(&self, down: f64) -> f64 {
        let room = self.lane().1 - self.len();
        if room <= 0.0 { self.scroll } else { (down / room).clamp(0.0, 1.0) * self.travel() }
    }

    /// A press at the height `y` of the strip: what holds the slider from now on, and the scroll the press asks for at once.
    pub fn press(&self, y: f64) -> (Grab, f64) {
        let slider = self.slider();
        if y >= slider.1 && y < slider.1 + slider.3 {
            return (Grab { at: y - slider.1 }, self.scroll);
        }
        let grab = Grab { at: slider.3 / 2.0 };
        (grab, grab.moved_to(self, y))
    }

    pub fn paint(&self, pm: &mut Pixmap, hot: bool, dpr: f64) {
        kit::fill(pm, self.slider(), RADIUS, if hot { HOT } else { REST }, 1.0, dpr);
    }
}

impl Grab {
    /// The scroll that keeps the held point of the slider under the pointer at the height `y`.
    pub fn moved_to(&self, bar: &Bar, y: f64) -> f64 {
        bar.scroll_at(y - self.at - bar.lane().0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view 106 high (a lane of 100) over 400 px of contents.
    fn bar(scroll: f64) -> Bar {
        Bar::new((0.0, 10.0, 200.0, 106.0), 400.0, scroll).expect("the contents do not fit")
    }

    #[test]
    fn contents_that_fit_have_no_bar() {
        assert_eq!(Bar::new((0.0, 0.0, 200.0, 106.0), 106.0, 0.0), None);
        assert!(Bar::new((0.0, 0.0, 200.0, 106.0), 107.0, 0.0).is_some());
    }

    #[test]
    fn the_slider_is_never_shorter_than_32_px_and_runs_the_whole_lane() {
        // 100 * 106 / 400 = 26.5 would be too short to take
        assert_eq!(bar(0.0).slider(), (189.0, 13.0, 8.0, 32.0));
        assert_eq!(bar(294.0).slider(), (189.0, 81.0, 8.0, 32.0), "the end of the contents is the end of the lane");
        assert_eq!(bar(147.0).slider().1, 47.0);
        let long = Bar::new((0.0, 0.0, 200.0, 106.0), 212.0, 0.0).expect("bar");
        assert_eq!(long.slider().3, 50.0, "half of the contents is seen: half of the lane");
    }

    #[test]
    fn the_strip_is_14_px_at_the_right_edge_and_the_slider_is_lit_only_under_the_pointer() {
        let bar = bar(0.0);
        assert!(bar.over((186.0, 60.0)) && bar.over((199.9, 10.0)) && !bar.over((185.9, 60.0)) && !bar.over((190.0, 116.0)));
        assert!(bar.over_slider((190.0, 44.9)) && !bar.over_slider((190.0, 45.0)) && !bar.over_slider((180.0, 20.0)));
    }

    #[test]
    fn a_press_on_the_slider_holds_it_where_it_was_pressed() {
        let bar = bar(0.0);
        let (grab, scroll) = bar.press(23.0);
        assert_eq!((grab, scroll), (Grab { at: 10.0 }, 0.0), "the press itself moves nothing");
        // 34 px down the lane of 68 px of travel: half of the contents' travel
        assert_eq!(grab.moved_to(&bar, 57.0), 147.0);
        assert_eq!(grab.moved_to(&bar, 500.0), 294.0);
        assert_eq!(grab.moved_to(&bar, -500.0), 0.0);
    }

    #[test]
    fn a_press_on_the_lane_brings_the_middle_of_the_slider_under_it_and_holds_it_there() {
        let bar = bar(0.0);
        let (grab, scroll) = bar.press(63.0);
        // the slider's top comes to 63 - 16 = 47: 34 px down the lane
        assert_eq!((grab, scroll), (Grab { at: 16.0 }, 147.0));
        assert_eq!(Bar::new((0.0, 10.0, 200.0, 106.0), 400.0, scroll).expect("bar").slider().1, 47.0);
        assert_eq!(grab.moved_to(&bar, 113.0), 294.0, "and it is dragged from there");
    }
}
