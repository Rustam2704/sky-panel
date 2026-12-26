//! What every own menu of the panel shares above its contents: no menu is higher than 40 % of the screen it opens on (owner
//! 18.12), what does not fit scrolls, and the name of a picture button is a hint over the menu. The body paints its whole
//! contents and answers in its own coordinates; this module owns the part of them that is seen.

use tiny_skia::{BlendMode, FillRule, Paint, Pixmap, PixmapPaint, Transform};
use std::time::Instant;

use super::input::{Button, Ev};
use super::drag::DragScroll;
use super::kit::{self, R};
use super::scrollbar::{Bar, Grab, Press, Shown};
use super::own_menu::{After, MenuBody, MenuKey};
use super::surfaces::Ui;

/// The part of the screen's height a menu may take.
const SCREEN_PART: f64 = 0.4;
/// One notch of the wheel over a menu that scrolls, in logical px.
const NOTCH: f64 = 48.0;
/// The corner radius of a menu.
const CORNER: f64 = 8.0;

/// The greatest height of a menu on a screen `screen` logical px high; a screen whose size is unknown sets no limit.
pub fn limit(screen: Option<i32>) -> i32 {
    screen.filter(|h| *h > 0).map_or(i32::MAX, |h| (f64::from(h) * SCREEN_PART).floor() as i32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuView {
    limit: i32,
    width: i32,
    content: i32,
    scroll: f64,
    grab: Option<DragScroll>,
    /// The slider of the bar is held; the pointer is over it.
    bar_grab: Option<Grab>,
    bar_hot: bool,
    bar_pressed: bool,
    bar_shown: Shown,
    /// What the last event brought into sight: a body that grew by that event is measured after it, so it is shown again then.
    shown: Option<R>,
}

impl MenuView {
    /// `width` and `content`: the size the body asks for (`MenuBody::size`).
    pub fn new(limit: i32, width: i32, content: i32, now: Instant) -> Self { Self { limit, width, content, scroll: 0.0, grab: None, bar_grab: None, bar_hot: false, bar_pressed: false, bar_shown: Shown::new(now), shown: None } }

    /// The contents have a new size; the scroll stays inside it.
    pub fn set_size(&mut self, width: i32, content: i32) {
        (self.width, self.content) = (width, content);
        self.scroll = self.scroll.clamp(0.0, self.travel());
        if let Some(r) = self.shown.take() { self.reveal(r); }
    }
    /// The height of the window.
    pub fn height(&self) -> i32 { self.content.min(self.limit) }
    fn travel(&self) -> f64 { f64::from(self.content - self.height()) }
    fn scroll_to(&mut self, scroll: f64) -> bool {
        let next = scroll.clamp(0.0, self.travel());
        std::mem::replace(&mut self.scroll, next) != next
    }
    /// The bar of a menu that scrolls, in a window `width` px wide.
    fn bar(&self, width: f64) -> Option<Bar> { Bar::new((0.0, 0.0, width, f64::from(self.height())), f64::from(self.content), self.scroll) }
    /// The pointer is at `p`: is the slider under it lit now, and did that change.
    fn point_bar(&mut self, p: Option<(f64, f64)>, now: Instant) -> bool {
        let bar = self.bar(f64::from(self.width));
        let due = self.bar_shown.due(self.bar_grab.is_some(), now);
        let over = self.bar_shown.pointer(bar.as_ref(), p, self.bar_grab.is_some(), now);
        let hot = bar.zip(p).is_some_and(|(bar, p)| kit::inside(bar.thumb(self.bar_shown.over()), p));
        let lit = std::mem::replace(&mut self.bar_hot, hot) != hot;
        over || lit || due != self.bar_shown.due(self.bar_grab.is_some(), now)
    }

    /// One event of the window: the scroll takes the wheel the body did not use and a drag that is not the body's.
    pub fn input(&mut self, body: &mut dyn MenuBody, ev: Ev, finger: bool, now: Instant) -> (bool, After) {
        let inner = |scroll: f64, p: (f64, f64)| (p.0, p.1 + scroll);
        let result = (|| match ev {
            Ev::Enter(p) => {
                let lit = self.point_bar(Some(p), now);
                let (changed, after) = body.input(Ev::Enter(inner(self.scroll, p)));
                (changed || lit, after)
            }
            Ev::Motion(p) => {
                let lit = self.point_bar(Some(p), now);
                if let Some((grab, bar)) = self.bar_grab.zip(self.bar(f64::from(self.width))) {
                    return (self.scroll_to(grab.moved_to(&bar, p.1)) || lit, After::Nothing);
                }
                if self.travel() > 0.0 && !body.dragging()
                    && let Some((want, began)) = self.grab.as_mut().and_then(|grab| grab.moved_to(p.1)) {
                    if began { let _ = body.input(Ev::Cancel); }
                    let changed = self.scroll_to(want);
                    return (changed || began, After::Nothing);
                }
                let (changed, after) = body.input(Ev::Motion(inner(self.scroll, p)));
                (changed || lit, after)
            }
            Ev::Button { button, down, pos } => {
                if button == Button::Left {
                    // the bar's press and its release are the bar's alone: the body under the strip hears neither
                    if down && !finger && let Some(press) = self.bar(f64::from(self.width)).and_then(|bar| bar.press(pos, self.bar_shown.over())) {
                        self.bar_pressed = true;
                        self.grab = None;
                        match press {
                            Press::Thumb(grab) => self.bar_grab = Some(grab),
                            Press::Page(want) => { self.scroll_to(want); }
                        }
                        return (true, After::Nothing);
                    }
                    if !down && std::mem::take(&mut self.bar_pressed) {
                        self.bar_grab = None;
                        self.point_bar(Some(pos), now);
                        return (true, After::Nothing);
                    }
                    let ended = self.grab.take();
                    if down { self.grab = Some(DragScroll::begin(pos.1, self.scroll)); }
                    // the body's press was cancelled when the scroll began: its release is nobody's click
                    else if ended.is_some_and(|g| g.scrolling()) { return (true, After::Nothing); }
                }
                let before = body.focus_rect();
                let (changed, after) = body.input(Ev::Button { button, down, pos: inner(self.scroll, pos) });
                // a click that opened a list: the list comes into sight
                let shown = body.focus_rect().filter(|r| Some(*r) != before).is_some_and(|r| self.show(r));
                (changed || shown, after)
            }
            Ev::Wheel { steps, pos } => {
                let (changed, after) = body.input(Ev::Wheel { steps, pos: inner(self.scroll, pos) });
                if changed || !matches!(after, After::Nothing) || !self.scroll_to(self.scroll - steps * NOTCH) { return (changed, after); }
                let _ = body.input(Ev::Motion(inner(self.scroll, pos)));
                (true, After::Nothing)
            }
            Ev::WheelX { steps, pos } => body.input(Ev::WheelX { steps, pos: inner(self.scroll, pos) }),
            Ev::Leave | Ev::Cancel => {
                let lit = self.bar_grab.is_some() || self.bar_hot || self.point_bar(None, now);
                (self.grab, self.bar_grab, self.bar_hot, self.bar_pressed) = (None, None, false, false);
                let (changed, after) = body.input(ev);
                (changed || lit, after)
            }
        })();
        self.bar_shown.scrolled(self.scroll, now);
        result
    }

    /// A key of the menu; the control it gave the focus to comes into sight.
    pub fn key(&mut self, body: &mut dyn MenuBody, key: MenuKey) -> (bool, After) {
        let (changed, after) = body.key(key);
        let shown = changed && body.focus_rect().is_some_and(|r| self.show(r));
        (changed || shown, after)
    }
    fn show(&mut self, r: R) -> bool { self.shown = Some(r); self.reveal(r) }
    /// Scrolls so that `r` of the contents is seen.
    pub fn reveal(&mut self, r: R) -> bool {
        let (top, bottom) = (r.1 - kit::scale::PAD, r.1 + r.3 + kit::scale::PAD);
        if top < self.scroll { self.scroll_to(top) } else { self.scroll_to(self.scroll.max(bottom - f64::from(self.height()))) }
    }

    /// The window's picture: the seen part of the contents in the menu's own frame, and the hint of the control under the pointer.
    pub fn picture(&self, body: &mut dyn MenuBody, ui: &mut Ui, dpr: f64, now: Instant) -> Option<Pixmap> {
        let whole = body.render(ui, dpr)?;
        let height = (f64::from(self.height()) * dpr).ceil() as u32;
        let mut pm = if whole.height() <= height { whole } else { self.seen(ui, &whole, height, dpr, now)? };
        if let Some(hint) = body.hint().filter(|_| !self.grab.is_some_and(|g| g.scrolling())) {
            let r = hint.rect;
            let window = (f64::from(pm.width()) / dpr, f64::from(self.height()));
            kit::hint(ui, &mut pm, window, (r.0, r.1 - self.scroll, r.2, r.3), &hint.title, &hint.note, dpr);
        }
        Some(pm)
    }

    fn seen(&self, ui: &Ui, whole: &Pixmap, height: u32, dpr: f64, now: Instant) -> Option<Pixmap> {
        let mut pm = Pixmap::new(whole.width(), height)?;
        pm.draw_pixmap(0, -((self.scroll * dpr).round() as i32), whole.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        let (w, h) = (f64::from(whole.width()) / dpr, f64::from(self.height()));
        // the contents' own frame is cut by the window: the corners are taken off again and the border is drawn around the window
        let clear = Paint { blend_mode: BlendMode::Clear, anti_alias: true, ..Paint::default() };
        if let Some(outside) = kit::around((0.0, 0.0, w, h), CORNER, dpr) {
            pm.fill_path(&outside, &clear, FillRule::EvenOdd, Transform::identity(), None);
        }
        kit::outline(&mut pm, (0.0, 0.0, w, h), CORNER, ui.sky.border, dpr);
        debug_assert!((h - f64::from(self.height())).abs() < 1e-9);
        if let Some(bar) = self.bar(w) { self.bar_shown.paint(&mut pm, &bar, self.bar_hot, self.bar_grab.is_some(), now, dpr); }
        Some(pm)
    }
    pub fn frame(&mut self, now: Instant) { self.bar_shown.scrolled(self.scroll, now); self.bar_shown.frame(self.bar_grab.is_some(), now); }
    pub fn due(&self, now: Instant) -> Option<Instant> { self.bar_shown.due(self.bar_grab.is_some(), now) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_time() -> Instant { static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new(); *T0.get_or_init(Instant::now) }
    use crate::wayland::kit::Hint;
    use crate::wayland::own_menu::Refresh;

    /// A menu 300 high that records what reaches it; a press in its first 40 px drags a slider.
    #[derive(Default)]
    struct Body { seen: Vec<Ev>, slider: bool, takes_wheel: bool, focus: Option<R> }
    impl MenuBody for Body {
        fn size(&mut self, _: &mut Ui) -> (i32, i32) { (200, 300) }
        fn opened(&mut self) {}
        fn closed(&mut self) {}
        fn refresh(&mut self) -> Refresh { Refresh::Same }
        fn input(&mut self, ev: Ev) -> (bool, After) {
            if let Ev::Button { down, pos, .. } = ev { self.slider = down && pos.1 < 40.0; }
            self.seen.push(ev);
            (matches!(ev, Ev::Wheel { .. }) && self.takes_wheel, After::Nothing)
        }
        fn key(&mut self, _: MenuKey) -> (bool, After) { (true, After::Nothing) }
        fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
            let mut pm = Pixmap::new((200.0 * dpr) as u32, (300.0 * dpr) as u32)?;
            kit::boxed(&mut pm, (0.0, 0.0, 200.0, 300.0), 8.0, ui.sky.background, 1.0, ui.sky.border, dpr);
            kit::fill(&mut pm, (0.0, 250.0, 200.0, 40.0), 0.0, [255, 0, 0], 1.0, dpr);
            Some(pm)
        }
        fn dragging(&self) -> bool { self.slider }
        fn focus_rect(&self) -> Option<R> { self.focus }
        fn hint(&self) -> Option<Hint> { None }
    }
    fn press(y: f64, down: bool) -> Ev { Ev::Button { button: Button::Left, down, pos: (10.0, y) } }

    #[test]
    fn a_menu_takes_at_most_two_fifths_of_its_screen() {
        assert_eq!(limit(Some(960)), 384);
        assert_eq!(limit(Some(489)), 195);
        assert_eq!(limit(None), i32::MAX);
        assert_eq!(MenuView::new(limit(Some(960)), 200, 562, test_time()).height(), 384);
        assert_eq!(MenuView::new(limit(Some(960)), 200, 192, test_time()).height(), 192, "a small menu keeps its height");
    }

    #[test]
    fn the_bar_is_pressed_and_dragged_without_a_word_to_the_body() {
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        let at = |y: f64, down: bool| Ev::Button { button: Button::Left, down, pos: (195.0, y) };
        // A lane press scrolls a page and keeps the release from the body.
        assert!(view.input(&mut body, at(190.0, true), false, test_time()).0);
        assert_eq!(view.scroll, 100.0, "the end of the lane is the end of the contents");
        assert!(view.input(&mut body, at(190.0, false), false, test_time()).0);
        assert!(body.seen.is_empty(), "{:?}", body.seen);
        // A press on the slider itself moves nothing; dragging it follows the pointer.
        view.input(&mut body, at(100.0, true), false, test_time());
        assert!(view.bar_grab.is_some());
        assert!(view.input(&mut body, Ev::Motion((60.0, 3.0)), false, test_time()).0);
        assert_eq!(view.scroll, 0.0);
        view.input(&mut body, at(3.0, false), false, test_time());
        assert_eq!((view.scroll, body.seen.len()), (0.0, 0));
        view.input(&mut body, Ev::Motion((195.0, 180.0)), false, test_time());
        assert_eq!(view.scroll, 0.0, "a slider that was let go does not follow the pointer");
        // beside the strip a press is the body's
        view.input(&mut body, Ev::Button { button: Button::Left, down: true, pos: (170.0, 100.0) }, false, test_time());
        assert!(matches!(body.seen.last(), Some(Ev::Button { down: true, .. })));
    }

    #[test]
    fn the_slider_is_lit_under_the_pointer_and_a_menu_that_fits_has_no_bar() {
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        view.input(&mut body, Ev::Motion((195.0, 50.0)), false, test_time());
        assert!(view.bar_hot);
        view.input(&mut body, Ev::Motion((195.0, 150.0)), false, test_time());
        assert!(!view.bar_hot, "the lane under the slider is not the slider");
        view.input(&mut body, Ev::Motion((195.0, 50.0)), false, test_time());
        view.input(&mut body, Ev::Leave, false, test_time());
        assert!(!view.bar_hot);
        let (mut fits, mut body) = (MenuView::new(400, 200, 300, test_time()), Body::default());
        fits.input(&mut body, Ev::Button { button: Button::Left, down: true, pos: (195.0, 100.0) }, false, test_time());
        assert!(fits.bar_grab.is_none() && body.seen.len() == 1, "the press at the right edge is the body's");
    }

    #[test]
    fn the_wheel_scrolls_what_the_body_leaves() {
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        assert!(view.input(&mut body, Ev::Wheel { steps: -1.0, pos: (10.0, 20.0) }, false, test_time()).0);
        assert_eq!(view.scroll, 48.0);
        assert_eq!(body.seen.last(), Some(&Ev::Motion((10.0, 68.0))), "the control now under the pointer lights");
        view.input(&mut body, Ev::Wheel { steps: -9.0, pos: (10.0, 20.0) }, false, test_time());
        assert_eq!(view.scroll, 100.0, "the end of the contents");
        assert!(!view.input(&mut body, Ev::Wheel { steps: -1.0, pos: (10.0, 20.0) }, false, test_time()).0);
        body.takes_wheel = true;
        view.input(&mut body, Ev::Wheel { steps: 1.0, pos: (10.0, 20.0) }, false, test_time());
        assert_eq!(view.scroll, 100.0, "a slider under the pointer keeps the wheel");
        view.set_size(200, 220);
        assert_eq!(view.scroll, 20.0);
    }

    #[test]
    fn a_drag_scrolls_and_does_not_click_and_a_slider_keeps_its_drag() {
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        view.input(&mut body, press(150.0, true), false, test_time());
        view.input(&mut body, Ev::Motion((10.0, 145.0)), false, test_time());
        assert_eq!(view.scroll, 0.0, "a finger that trembles still clicks");
        view.input(&mut body, Ev::Motion((10.0, 90.0)), false, test_time());
        assert_eq!((view.scroll, body.seen.last()), (60.0, Some(&Ev::Cancel)));
        let before = body.seen.len();
        view.input(&mut body, press(90.0, false), false, test_time());
        assert_eq!(body.seen.len(), before, "the release after a scroll reaches nothing");

        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        view.input(&mut body, press(20.0, true), false, test_time());
        view.input(&mut body, Ev::Motion((90.0, 120.0)), false, test_time());
        assert_eq!((view.scroll, body.seen.last()), (0.0, Some(&Ev::Motion((90.0, 120.0)))));
    }

    #[test]
    fn a_body_drag_keeps_the_page_still_from_the_press() {
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        view.input(&mut body, press(20.0, true), false, test_time());
        assert!(body.dragging());
        view.input(&mut body, Ev::Motion((10.0, 110.0)), false, test_time());
        view.input(&mut body, press(110.0, false), false, test_time());
        assert_eq!(view.scroll, 0.0);
        assert_eq!(body.seen.last(), Some(&press(110.0, false)));
        assert!(!body.seen.contains(&Ev::Cancel));
    }

    #[test]
    fn the_focus_comes_into_sight() {
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        body.focus = Some((0.0, 240.0, 50.0, 40.0));
        view.key(&mut body, MenuKey::Tab);
        assert_eq!(view.scroll, 96.0);
        body.focus = Some((0.0, 20.0, 50.0, 40.0));
        view.key(&mut body, MenuKey::BackTab);
        assert_eq!(view.scroll, 4.0);
    }

    #[test]
    fn what_a_key_opened_comes_into_sight_when_the_contents_have_grown() {
        let (mut view, mut body) = (MenuView::new(200, 200, 210, test_time()), Body::default());
        body.focus = Some((0.0, 160.0, 50.0, 130.0));
        view.key(&mut body, MenuKey::Enter);
        assert_eq!(view.scroll, 10.0, "the end of the contents as they were");
        view.set_size(200, 310);
        assert_eq!(view.scroll, 106.0);
        view.scroll_to(0.0);
        view.set_size(200, 310);
        assert_eq!(view.scroll, 0.0, "shown once");
    }

    #[test]
    fn the_seen_part_has_the_menus_corners() {
        let mut ui = crate::wayland::gallery::ui();
        let (mut view, mut body) = (MenuView::new(200, 200, 300, test_time()), Body::default());
        view.scroll_to(100.0);
        let pm = view.picture(&mut body, &mut ui, 2.0, test_time()).expect("picture");
        assert_eq!((pm.width(), pm.height()), (400, 400));
        assert_eq!(pm.pixel(0, 399).map(|p| p.alpha()), Some(0), "the corner is cut off");
        assert_eq!(pm.pixel(200, 320).map(|p| p.red()), Some(255), "what stands at 260 is seen at 160");
    }

    #[test]
    fn a_finger_reaches_the_body_and_a_wheel_bar_expires() {
        let t0 = test_time();
        let (mut view, mut body) = (MenuView::new(200, 200, 300, t0), Body::default());
        let pos = (195.0, 50.0);
        view.input(&mut body, Ev::Button { button: Button::Left, down: true, pos }, true, t0);
        assert!(view.bar_grab.is_none());
        assert!(matches!(body.seen.last(), Some(Ev::Button { down: true, .. })));
        view.input(&mut body, Ev::Button { button: Button::Left, down: false, pos }, true, t0);
        view.input(&mut body, Ev::Wheel { steps: -1.0, pos: (10.0, 20.0) }, false, t0);
        assert_eq!(view.due(t0), Some(t0 + super::super::scrollbar::FRAME));
        view.frame(t0 + super::super::scrollbar::HIDE_AFTER);
        view.frame(t0 + super::super::scrollbar::HIDE_AFTER + super::super::scrollbar::FADE);
        assert_eq!(view.due(t0 + super::super::scrollbar::HIDE_AFTER + super::super::scrollbar::FADE), None);
    }
}
