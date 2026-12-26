//! The scroll bar of the panel's own menus: rustam's list bar (`rustam-tree`, `bars.rs`, owner 26.12; itself GTK4's overlay
//! indicator in libadwaita's look). A thin slider shows when the view scrolls or the pointer moves over it, swells into a wide
//! slider on a trough when the pointer comes near the edge, and fades out 2 s after the last scroll.
//!
//! - Fade: the opacity goes to 1 on a scroll or a move over the view, to 0 once [`HIDE_AFTER`] has passed since the last scroll and
//!   the pointer is not over the bar; each fade takes [`FADE`] on an ease-out cubic from where it stands.
//! - Over: the pointer within 5 px of the bar's strip (10 px once over), or the slider held. Over, the slider goes in [`SWELL`]
//!   (linear) from 3 px at 4 px from the edge to 8 px at 8 px from it, on a trough of white at 10 %.
//! - Colours: the slider white at 20 %, 40 % under the pointer, 60 % held; a 1 px line of rgb(0 0 12) around it at 33 %, 57 %
//!   over. The lane ends 9 px from the view's ends; the slider is fully rounded.
//! - A press on the slider holds it (its travel stands for the whole scroll), a press on the lane scrolls a page towards the
//!   press. A finger's press is not the bar's: a finger scrolls by moving.
//!
//! One difference from rustam: the shortest slider is GTK's own 40 px, not 160. The list of the Wi-Fi menu is at most 176 px
//! high: a 160 px slider would fill its lane and could not be dragged.
//!
//! The transitions are times, not stored frames: a look is a function of the time ([`Shown::opacity`], [`Shown::swell`]), and the
//! menu is drawn again only while one runs or when the time to hide comes ([`Shown::due`]). A still bar asks for nothing.

use std::time::{Duration, Instant};

use tiny_skia::{Color, Paint, PathBuilder, Pixmap, Stroke, Transform};

use super::kit::{self, R};

pub const FADE: Duration = Duration::from_millis(1000);
pub const HIDE_AFTER: Duration = Duration::from_millis(2000);
pub const SWELL: Duration = Duration::from_millis(200);
pub const FRAME: Duration = Duration::from_millis(16);
const THIN_MARGIN: f64 = 4.0;
const THIN_WIDTH: f64 = 3.0;
const WIDE_MARGIN: f64 = 8.0;
const WIDE_WIDTH: f64 = 8.0;
const END_MARGIN: f64 = 9.0;
const MIN_LEN: f64 = 40.0;
const NEAR: f64 = 5.0;
const FAR: f64 = 10.0;

/// The bar's strip across the view (its margins and its slider): what takes the pointer.
fn widget_width(over: bool) -> f64 {
    if over { 2.0 * WIDE_MARGIN + WIDE_WIDTH } else { 2.0 * THIN_MARGIN + THIN_WIDTH }
}
fn lerp(a: f64, b: f64, t: f64) -> f64 { a + (b - a) * t }

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ease { OutCubic, Linear }

/// A value going from `from` to `to` over `len` from `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ramp { from: f64, to: f64, start: Instant, len: Duration, ease: Ease }
impl Ramp {
    fn still(value: f64, at: Instant) -> Self {
        Self { from: value, to: value, start: at, len: Duration::ZERO, ease: Ease::Linear }
    }
    fn value(&self, now: Instant) -> f64 {
        let gone = now.saturating_duration_since(self.start);
        if gone >= self.len { return self.to; }
        let t = gone.as_secs_f64() / self.len.as_secs_f64();
        let eased = match self.ease {
            Ease::OutCubic => { let p = t - 1.0; p * p * p + 1.0 }
            Ease::Linear => t,
        };
        lerp(self.from, self.to, eased)
    }
    fn running(&self, now: Instant) -> bool { self.from != self.to && now < self.start + self.len }
    fn toward(self, to: f64, at: Instant, len: Duration, ease: Ease) -> Self {
        if self.to == to { self } else { Self { from: self.value(at), to, start: at, len, ease } }
    }
}

/// The bar of a view at one moment: `area` is the view's rectangle in the window, `content` the height of what it shows, `scroll`
/// how far that is scrolled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar { area: R, content: f64, scroll: f64 }
/// The slider held `at` px below its top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grab { at: f64 }
/// What a press on the bar's strip is: the slider is taken, or the view scrolls a page to the scroll named.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press { Thumb(Grab), Page(f64) }

impl Bar {
    /// `None` when the contents fit: there is no bar then.
    pub fn new(area: R, content: f64, scroll: f64) -> Option<Self> {
        (content > area.3 && area.3 > 2.0 * END_MARGIN).then_some(Self { area, content, scroll })
    }
    fn lane(&self) -> (f64, f64) { (self.area.1 + END_MARGIN, (self.area.3 - 2.0 * END_MARGIN).max(0.0)) }
    fn len(&self) -> f64 { let lane = self.lane().1; (lane * self.area.3 / self.content).max(MIN_LEN).min(lane) }
    fn travel(&self) -> f64 { self.content - self.area.3 }
    fn scroll_at(&self, down: f64) -> f64 {
        let room = self.lane().1 - self.len();
        if room <= 0.0 { self.scroll } else { (down / room).clamp(0.0, 1.0) * self.travel() }
    }
    /// The strip that takes the pointer: the lane's whole length, thin or (`over`) wide.
    pub fn track(&self, over: bool) -> R {
        let (top, lane) = self.lane();
        (self.area.0 + self.area.2 - widget_width(over), top, widget_width(over), lane)
    }
    /// The slider's part of the strip.
    pub fn thumb(&self, over: bool) -> R {
        let (x, top, w, lane) = self.track(over);
        let len = self.len();
        (x, top + (lane - len) * (self.scroll / self.travel()).clamp(0.0, 1.0), w, len)
    }
    /// A pointer's press at `p`; `None`: it is not on the strip (the 9 px at the lane's ends are not the bar's either).
    pub fn press(&self, p: (f64, f64), over: bool) -> Option<Press> {
        if !kit::inside(self.track(over), p) { return None; }
        let thumb = self.thumb(over);
        if kit::inside(thumb, p) { Some(Press::Thumb(Grab { at: p.1 - thumb.1 })) }
        else { Some(Press::Page((self.scroll + if p.1 < thumb.1 { -self.area.3 } else { self.area.3 }).clamp(0.0, self.travel()))) }
    }
}
impl Grab {
    /// The scroll that keeps the held point of the slider under the pointer at the height `y`.
    pub fn moved_to(&self, bar: &Bar, y: f64) -> f64 { bar.scroll_at(y - self.at - bar.lane().0) }
}

/// The look of a view's bar over time; the view that scrolls owns it and tells it every scroll and every move of the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown { fade: Ramp, swell: Ramp, over: bool, last: Instant, scroll: f64 }
impl Shown {
    /// A hidden bar.
    pub fn new(now: Instant) -> Self {
        Self { fade: Ramp::still(0.0, now), swell: Ramp::still(0.0, now), over: false, last: now, scroll: 0.0 }
    }
    /// The view's scroll now: a change of it shows the bar and puts off its hiding.
    pub fn scrolled(&mut self, scroll: f64, now: Instant) {
        if self.scroll != scroll {
            self.scroll = scroll;
            self.last = now;
            self.fade = self.fade.toward(1.0, now, FADE, Ease::OutCubic);
        }
    }
    /// The pointer is at `p` (`None`: it left) over a view whose bar is `bar` (`None`: nothing to scroll): a move over the view
    /// shows a hidden bar, near the edge it swells. True: the strip that takes the pointer changed its width.
    pub fn pointer(&mut self, bar: Option<&Bar>, p: Option<(f64, f64)>, held: bool, now: Instant) -> bool {
        let inside = bar.zip(p).is_some_and(|(bar, p)| kit::inside(bar.area, p));
        if inside && self.fade.to < 1.0 {
            self.last = now;
            self.fade = self.fade.toward(1.0, now, FADE, Ease::OutCubic);
        }
        let close = bar.zip(p).is_some_and(|(bar, p)| {
            inside && bar.area.0 + bar.area.2 - p.0 <= widget_width(self.over) + if self.over { FAR } else { NEAR }
        });
        let over = close || held;
        if over != self.over {
            self.over = over;
            self.swell = self.swell.toward(if over { 1.0 } else { 0.0 }, now, SWELL, Ease::Linear);
            if !over { self.last = self.last.max(now.checked_sub(HIDE_AFTER).unwrap_or(now)); }
            true
        } else { false }
    }
    fn hide_at(&self, held: bool) -> Option<Instant> {
        (self.fade.to > 0.0 && !self.over && !held).then_some(self.last + HIDE_AFTER)
    }
    /// The bar at `now`: a time to hide that has come starts the fade out, from that time.
    pub fn frame(&mut self, held: bool, now: Instant) {
        if let Some(at) = self.hide_at(held).filter(|at| *at <= now) {
            self.fade = Ramp { from: self.fade.value(at), to: 0.0, start: at, len: FADE, ease: Ease::OutCubic };
        }
    }
    /// When the bar wants to be drawn again: the next frame while a transition runs, else its time to hide; a hidden bar, or one
    /// under the pointer or held, asks for nothing.
    pub fn due(&self, held: bool, now: Instant) -> Option<Instant> {
        if self.fade.running(now) || self.swell.running(now) { Some(now + FRAME) } else { self.hide_at(held) }
    }
    pub fn over(&self) -> bool { self.over }
    pub fn opacity(&self, now: Instant) -> f64 { self.fade.value(now) }
    pub fn swell(&self, now: Instant) -> f64 { self.swell.value(now) }

    pub fn paint(&self, pm: &mut Pixmap, bar: &Bar, hot: bool, held: bool, now: Instant, dpr: f64) {
        let opacity = self.opacity(now);
        if opacity <= 0.0 { return; }
        let e = self.swell(now);
        let margin = (lerp(THIN_MARGIN, WIDE_MARGIN, e) * dpr).round() / dpr;
        let width = (lerp(THIN_WIDTH, WIDE_WIDTH, e) * dpr).round().max(1.0) / dpr;
        let x = bar.area.0 + bar.area.2 - margin - width;
        let (top, lane) = bar.lane();
        if e > 0.0 { kit::fill(pm, (x, top, width, lane), width / 2.0, [255, 255, 255], 0.10 * e * opacity, dpr); }
        let thumb = bar.thumb(self.over);
        let slider = (x, thumb.1, width, thumb.3);
        let outline_alpha = 0.95 * lerp(0.35, 0.60, e) * opacity;
        ring(pm, slider, width / 2.0, outline_alpha, dpr);
        let alpha = if held { 0.6 } else if hot { 0.4 } else { 0.2 };
        kit::fill(pm, slider, width / 2.0, [255, 255, 255], alpha * opacity, dpr);
    }
}

/// A line one device px wide around the slider `r`, outside it (`kit::outline` draws inside its rectangle and takes no alpha).
fn ring(pm: &mut Pixmap, r: R, radius: f64, alpha: f64, dpr: f64) {
    // the middle of the line runs half a px outside the slider
    let (x, y, w, h) = (r.0 * dpr - 0.5, r.1 * dpr - 0.5, r.2 * dpr + 1.0, r.3 * dpr + 1.0);
    let radius = radius * dpr + 0.5;
    let mut path = PathBuilder::new();
    let k = 0.552_284_8;
    path.move_to((x + radius) as f32, y as f32);
    path.line_to((x + w - radius) as f32, y as f32);
    path.cubic_to((x + w - radius + k * radius) as f32, y as f32, (x + w) as f32, (y + radius - k * radius) as f32, (x + w) as f32, (y + radius) as f32);
    path.line_to((x + w) as f32, (y + h - radius) as f32);
    path.cubic_to((x + w) as f32, (y + h - radius + k * radius) as f32, (x + w - radius + k * radius) as f32, (y + h) as f32, (x + w - radius) as f32, (y + h) as f32);
    path.line_to((x + radius) as f32, (y + h) as f32);
    path.cubic_to((x + radius - k * radius) as f32, (y + h) as f32, x as f32, (y + h - radius + k * radius) as f32, x as f32, (y + h - radius) as f32);
    path.line_to(x as f32, (y + radius) as f32);
    path.cubic_to(x as f32, (y + radius - k * radius) as f32, (x + radius - k * radius) as f32, y as f32, (x + radius) as f32, y as f32);
    path.close();
    if let Some(path) = path.finish() {
        let paint = Paint { shader: tiny_skia::Shader::SolidColor(Color::from_rgba8(0, 0, 12, (alpha * 255.0).round() as u8)), anti_alias: true, ..Paint::default() };
        pm.stroke_path(&path, &paint, &Stroke { width: 1.0, ..Stroke::default() }, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bar(scroll: f64) -> Bar { Bar::new((0.0, 0.0, 200.0, 176.0), 400.0, scroll).expect("scrolling view") }
    fn at(ms: u64) -> Instant { static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new(); *T0.get_or_init(Instant::now) + Duration::from_millis(ms) }

    #[test]
    fn fade_and_deadlines_follow_the_scroll() {
        let mut shown = Shown::new(at(0));
        assert_eq!(shown.due(false, at(0)), None);
        shown.scrolled(48.0, at(0));
        assert_eq!(shown.opacity(at(0)), 0.0);
        assert!((shown.opacity(at(100)) - 0.271).abs() < 1e-9);
        assert_eq!(shown.due(false, at(100)), Some(at(116)));
        assert_eq!(shown.opacity(at(1000)), 1.0);
        assert_eq!(shown.due(false, at(1000)), Some(at(2000)));
        shown.frame(false, at(2000));
        assert_eq!(shown.due(false, at(2000)), Some(at(2016)));
        shown.frame(false, at(3000));
        assert_eq!((shown.opacity(at(3000)), shown.due(false, at(3000))), (0.0, None));
    }

    #[test]
    fn pointer_reach_swell_and_held_bar() {
        let mut shown = Shown::new(at(0));
        let bar = bar(0.0);
        assert!(!shown.pointer(Some(&bar), Some((183.0, 40.0)), false, at(0)));
        assert!(shown.pointer(Some(&bar), Some((184.0, 40.0)), false, at(0)));
        assert_eq!((bar.thumb(false).2, bar.thumb(true).2), (11.0, 24.0));
        assert_eq!(shown.swell(at(100)), 0.5);
        assert_eq!(shown.swell(at(200)), 1.0);
        assert_eq!(shown.due(false, at(1000)), None);
        assert!(!shown.pointer(Some(&bar), Some((166.0, 40.0)), false, at(1000)));
        assert!(shown.pointer(Some(&bar), Some((165.0, 40.0)), false, at(1000)));
        assert!(shown.pointer(Some(&bar), None, true, at(1200)));
        assert_eq!(shown.due(true, at(2000)), None);
    }

    #[test]
    fn geometry_and_page_press() {
        let first = bar(0.0);
        assert_eq!(first.track(false), (189.0, 9.0, 11.0, 158.0));
        assert!((first.thumb(false).3 - 69.52).abs() < 1e-9);
        assert!((bar(224.0).thumb(false).1 + bar(224.0).thumb(false).3 - 167.0).abs() < 1e-9);
        assert_eq!(Bar::new((0.0, 0.0, 200.0, 176.0), 4000.0, 0.0).expect("bar").thumb(false).3, 40.0);
        let p = (195.0, 20.0);
        let Some(Press::Thumb(grab)) = first.press(p, false) else { panic!("thumb") };
        assert!(grab.moved_to(&first, 60.0) > 0.0);
        assert_eq!(first.press((195.0, 120.0), false), Some(Press::Page(176.0)));
        assert_eq!(bar(224.0).press((195.0, 20.0), false), Some(Press::Page(48.0)));
        assert_eq!(first.press((195.0, 4.0), false), None);
        assert_eq!(first.press((188.0, 100.0), false), None);
    }

    /// The line around the slider is one device px wide and lies outside it: the slider's own pixels keep their white.
    #[test]
    fn the_line_around_the_slider_is_one_px_outside_it() {
        let bar = bar(0.0);
        let mut shown = Shown::new(at(0));
        shown.scrolled(48.0, at(0));
        let mut pm = Pixmap::new(400, 352).expect("pixmap");
        shown.paint(&mut pm, &bar, false, false, at(1000), 2.0);
        // thin at 2x: the slider is 6 px wide, x 386..392; the row y = 80 crosses its straight part
        let row: Vec<(u8, u8)> = (383..395).map(|x| pm.pixel(x, 80).map_or((0, 0), |p| (p.alpha(), p.blue()))).collect();
        assert_eq!((row[0], row[1], row[10], row[11]), ((0, 0), (0, 0), (0, 0), (0, 0)), "nothing two px away: {row:?}");
        assert!(row[2].0 > 0 && row[2].1 < 16 && row[9].0 > 0 && row[9].1 < 16, "the dark line, one px on each side: {row:?}");
        assert!(row[3..9].iter().all(|p| *p == (51, 51)), "the slider's white at 20 %, untouched by the line: {row:?}");
    }

    #[test]
    #[ignore = "gallery"]
    fn gallery_looks() {
        use crate::wayland::gallery;
        let dpr = gallery::DPR;
        let (w, h, gap) = (150.0, 176.0, 16.0);
        let mut pm = Pixmap::new(((5.0 * (w + gap) + gap) * dpr) as u32, ((h + 2.0 * gap) * dpr) as u32).expect("canvas");
        pm.fill(Color::from_rgba8(5, 8, 11, 255));
        // the bar after a scroll, half swollen, under the pointer near the edge, with the pointer on the slider, held
        for (i, (swell_ms, hot, held)) in [(None, false, false), (Some(100), false, false), (Some(200), false, false), (Some(200), true, false), (Some(200), false, true)].into_iter().enumerate() {
            let x = gap + i as f64 * (w + gap);
            kit::boxed(&mut pm, (x, gap, w, h), 8.0, [11, 20, 24], 1.0, [38, 50, 56], dpr);
            for row in 0..5 { kit::fill(&mut pm, (x + 10.0, gap + 12.0 + f64::from(row) * 32.0, w - 40.0, 10.0), 3.0, [60, 76, 84], 1.0, dpr); }
            let bar = Bar::new((x, gap, w, h), 400.0, 60.0).expect("bar");
            let mut shown = Shown::new(at(0));
            shown.scrolled(60.0, at(0));
            if swell_ms.is_some() { shown.pointer(Some(&bar), Some((x + w - 6.0, gap + 40.0)), held, at(1000)); }
            shown.paint(&mut pm, &bar, hot, held, at(1000 + swell_ms.unwrap_or(0)), dpr);
        }
        gallery::save(Some(pm), "bar", "scroll-bar");
    }

    #[test]
    fn painting_is_thin_or_wide_and_hidden_pixels_stay_clear() {
        let bar = bar(0.0);
        let mut shown = Shown::new(at(0));
        let mut pm = Pixmap::new(200, 176).expect("pixmap");
        shown.paint(&mut pm, &bar, false, false, at(0), 1.0);
        assert!(pm.data().iter().all(|v| *v == 0));
        shown.scrolled(48.0, at(0));
        shown.paint(&mut pm, &bar, false, false, at(1000), 1.0);
        assert!(pm.pixel(193, 40).is_some_and(|p| p.alpha() > 0));
        assert_eq!(pm.pixel(185, 120).map(|p| p.alpha()), Some(0));
        assert_eq!(pm.pixel(193, 120).map(|p| p.alpha()), Some(0));
        let mut wide = Pixmap::new(200, 176).expect("pixmap");
        shown.pointer(Some(&bar), Some((195.0, 40.0)), false, at(1000));
        shown.paint(&mut wide, &bar, false, false, at(1200), 1.0);
        assert!(wide.pixel(185, 40).is_some_and(|p| p.alpha() > 0));
        assert!(wide.pixel(185, 120).is_some_and(|p| p.alpha() > 0));
    }
}
