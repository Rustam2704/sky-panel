//! The cpu item (step 2.3b, inventory ITM-009): the four-segment chip glyph filled bottom to top by 25 % bands (`level` =
//! `ceil(pct / 25)`, at least 1), tooltip `CPU: N%`, click = btop (2.1b, [`CLICK_COMMAND`]). The percentage comes from
//! `data::proc::Sampler` every 2 s; the picture changes only when the band count does (D1-121), the tooltip every pass.
//! The picture is the SVG of `sysicons.py` (see [`super::sysicons`]), rasterised once per level.

use tiny_skia::Pixmap;

use super::{Feed, Item};
use super::clock::Placed;
use super::sysicons::{BandIcon, Kind, SysColors, SysIcons};
use crate::render::frame::IRect;

pub use super::sysicons::CLICK_COMMAND;

pub struct CpuItem {
    icon: BandIcon,
    pct: Option<i64>,
}

impl CpuItem {
    /// `picture`: the logical rectangle of the picture (layout `Slot.picture`, natural size [`Kind::natural`] = 36 x 44).
    pub fn new(icons: &SysIcons, colors: &SysColors, picture: impl Into<Placed>, dpr: f64) -> CpuItem {
        CpuItem { icon: BandIcon::new(Kind::Cpu, icons, colors, picture, dpr), pct: None }
    }

    /// A new pass of the sampler. The device rectangle that looks different now: the picture rectangle when the level moved,
    /// `None` when only the tooltip percent did.
    pub fn apply(&mut self, pct: i64) -> Option<IRect> {
        self.pct = Some(pct);
        self.icon.set_pct(pct as f64)
    }

    /// `<tool>`: `CPU: N%`; empty until the first pass (the fallback of `panel-sys` printed `<tool></tool>`).
    pub fn tooltip(&self) -> String {
        self.pct.map(crate::data::proc::cpu_tooltip).unwrap_or_default()
    }

    pub fn level(&self) -> u8 {
        self.icon.level()
    }

    /// The picture on screen now (premultiplied RGBA, before the item's opacity), for tests and the oracle comparison.
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.icon.picture()
    }
}

impl Item for CpuItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip())
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Proc(sample) => self.apply(sample.cpu),
            // the shown tooltip's own 0.5 s window: the text follows, the picture keeps the strip's pass
            Feed::Tip(crate::data::proc::TipSample::Cpu(pct)) => {
                self.pct = Some(*pct);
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

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.icon.paint(canvas, clip);
    }
}
