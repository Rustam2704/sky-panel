//! The memory item (step 2.3b, inventory ITM-010): the chip glyph with four bars filled left to right by 25 % bands, tooltip
//! `Memory: USED of TOTAL MB (P%)`, click = btop (2.1b, [`CLICK_COMMAND`]). Data: `data::proc::Sampler` every 2 s (used =
//! `MemTotal - MemAvailable`). Same picture rules as the cpu item ([`super::sysicons`]).

use std::rc::Rc;

use tiny_skia::Pixmap;

use super::art::LevelArt;
use super::{Feed, Item};
use super::clock::Placed;
use super::sysicons::{BandIcon, Kind, SysColors, SysIcons};
use crate::data::proc::Memory;
use crate::render::frame::IRect;

pub use super::sysicons::CLICK_COMMAND;

pub struct MemoryItem {
    icon: BandIcon,
    reading: Option<Memory>,
}

impl MemoryItem {
    /// `picture`: the logical rectangle of the picture (layout `Slot.picture`, natural size [`Kind::natural`] = 38 x 44).
    pub fn new(icons: &SysIcons, colors: &SysColors, picture: impl Into<Placed>, dpr: f64) -> MemoryItem {
        MemoryItem { icon: BandIcon::new(Kind::Memory, icons, colors, picture, dpr), reading: None }
    }

    /// A new pass of the sampler; the device rectangle that looks different now (`None` when only the tooltip changed).
    pub fn apply(&mut self, reading: Memory) -> Option<IRect> {
        self.reading = Some(reading);
        self.icon.set_pct(reading.pct as f64)
    }

    /// `<tool>`: empty until the first pass (the fallback of `panel-ram` printed `<tool></tool>`).
    pub fn tooltip(&self) -> String {
        self.reading.map(|m| m.tooltip()).unwrap_or_default()
    }

    pub fn level(&self) -> u8 {
        self.icon.level()
    }

    /// The picture on screen now (premultiplied RGBA, before the item's opacity), for tests and the oracle comparison.
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.icon.picture()
    }
}

impl MemoryItem {
    /// A picture of the collection in the place of the drawn icon (`None`: the drawn one).
    pub fn with_art(mut self, art: Option<Rc<LevelArt>>, colors: &SysColors) -> MemoryItem {
        self.icon = self.icon.with_art(art, colors);
        self
    }
}

impl Item for MemoryItem {
    fn tooltip(&self, now: f64) -> Option<String> {
        let _ = now;
        Some(self.tooltip()).filter(|t| !t.is_empty())
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Proc(sample) => self.apply(sample.memory),
            // the shown tooltip's fresh reading: the text follows, the picture keeps the strip's pass
            Feed::Tip(crate::data::proc::TipSample::Memory(m)) => {
                self.reading = Some(*m);
                None
            }
            _ => None,
        }
    }

    fn kind(&self) -> &str {
        "memory"
    }

    fn bounds(&self) -> IRect {
        self.icon.bounds()
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("memory", self.icon.bounds())]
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
