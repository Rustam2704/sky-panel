//! The cpu item (step 2.3b, inventory ITM-009): the four-segment chip glyph filled bottom to top by 25 % bands (`level` =
//! `ceil(pct / 25)`, at least 1), tooltip `CPU: N%`, click = btop (2.1b, [`CLICK_COMMAND`]). The percentage comes from
//! `data::proc::Sampler` every 2 s; the picture changes only when the band count does (D1-121), the tooltip every pass.
//! A pass that measured nothing (the sampler's first) leaves the picture as it was and the tooltip empty.
//! The picture is the SVG of `sysicons.py` (see [`super::sysicons`]), rasterised once per level.

use std::rc::Rc;

use tiny_skia::Pixmap;

use super::art::LevelArt;
use super::{Feed, Item};
use super::clock::Placed;
use super::sysicons::{BandIcon, Kind, SysColors, SysIcons};
use crate::render::frame::IRect;

pub use super::sysicons::CLICK_COMMAND;

pub struct CpuItem {
    icon: BandIcon,
    pct: Percent,
}

/// The percent the tooltip holds. The strip's pass and the shown tooltip measure over windows of their own.
#[derive(Default)]
struct Percent(Option<i64>);

impl Percent {
    /// The strip's pass: what it says stands, also that it measured nothing.
    fn pass(&mut self, pct: Option<i64>) {
        self.0 = pct;
    }

    /// The shown tooltip's reading: its first one has no window yet and takes no number away.
    fn tip(&mut self, pct: Option<i64>) {
        self.0 = pct.or(self.0);
    }

    fn tooltip(&self) -> String {
        self.0.map(crate::data::proc::cpu_tooltip).unwrap_or_default()
    }
}

impl CpuItem {
    /// `picture`: the logical rectangle of the picture (layout `Slot.picture`, natural size [`Kind::natural`] = 36 x 44).
    pub fn new(icons: &SysIcons, colors: &SysColors, picture: impl Into<Placed>, dpr: f64) -> CpuItem {
        CpuItem { icon: BandIcon::new(Kind::Cpu, icons, colors, picture, dpr), pct: Percent::default() }
    }

    /// A new pass of the sampler. The device rectangle that looks different now: the picture rectangle when the level moved,
    /// `None` when only the tooltip percent did.
    pub fn apply(&mut self, pct: Option<i64>) -> Option<IRect> {
        self.pct.pass(pct);
        self.icon.set_pct(pct? as f64)
    }

    /// `<tool>`: `CPU: N%`; empty until a pass has measured (the fallback of `panel-sys` printed `<tool></tool>`).
    pub fn tooltip(&self) -> String {
        self.pct.tooltip()
    }

    pub fn level(&self) -> u8 {
        self.icon.level()
    }

    /// The picture on screen now (premultiplied RGBA, before the item's opacity), for tests and the oracle comparison.
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.icon.picture()
    }
}

impl CpuItem {
    /// A picture of the collection in the place of the drawn icon (`None`: the drawn one).
    pub fn with_art(mut self, art: Option<Rc<LevelArt>>, colors: &SysColors) -> CpuItem {
        self.icon = self.icon.with_art(art, colors);
        self
    }
}

impl Item for CpuItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip()).filter(|t| !t.is_empty())
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Proc(sample) => self.apply(sample.cpu),
            // the shown tooltip's own 0.5 s window: the text follows, the picture keeps the strip's pass
            Feed::Tip(crate::data::proc::TipSample::Cpu(pct)) => {
                self.pct.tip(*pct);
                None
            }
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "cpu"
    }

    fn bounds(&self) -> IRect {
        self.icon.bounds()
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("cpu", self.icon.bounds())]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        self.icon.set_lit(lit)
    }

    fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        self.icon.set_hover(hover)
    }

    fn tick_period_ms(&self) -> Option<u32> {
        self.icon.tick_period_ms()
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        self.icon.on_tick(now_ms)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.icon.paint(canvas, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_that_measured_nothing_shows_no_number_and_takes_none_from_the_tooltip() {
        let mut pct = Percent::default();
        pct.pass(Some(80));
        pct.tip(None);
        assert_eq!(pct.tooltip(), "CPU: 80%", "the tooltip's first read");
        pct.pass(None);
        assert_eq!(pct.tooltip(), "", "not 0 %");
        pct.tip(Some(40));
        assert_eq!(pct.tooltip(), "CPU: 40%");
    }
}
