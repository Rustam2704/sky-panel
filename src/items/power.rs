//! The power item (step 2.1a, inventory ITM-018, LAY-018, IND:576-588): the Papirus-Dark `system-shutdown.svg` as a Qt Quick `Image`,
//! `px(65)` square, anchored to the right edge of its `px(60)` slot with `rightMargin = px(-9)` (it overflows to the right) and centred
//! vertically (the layout's `Slot.glyph`); `smooth: false`; the slot's gap is `effectiveGap = leadingGap - 7` UNCLAMPED (-4 for the owner's
//! gap 3: a negative term, copied from the original and handled by the layout). No markup: no tooltip. The click opens the own menu
//! `session` (step 2.4a); the item has a popup, so it is lit while that menu is open (`hasPopup`).

use tiny_skia::Pixmap;

use super::apple::GlyphPicture;
use super::clock::Placed;
use super::Item;
use crate::render::frame::IRect;

/// `source: "/usr/share/icons/Papirus-Dark/48x48/categories/system-shutdown.svg"` (main.qml:583).
pub const SVG_FILE: &str = "/usr/share/icons/Papirus-Dark/48x48/categories/system-shutdown.svg";

pub struct PowerItem {
    glyph: GlyphPicture,
}

impl PowerItem {
    /// `placed`: the layout's `Slot.glyph` (65 reference px square); `svg`: the content of [`SVG_FILE`].
    pub fn new(placed: impl Into<Placed>, dpr: f64, svg: Option<&str>) -> PowerItem {
        PowerItem { glyph: GlyphPicture::from_svg(placed, dpr, svg) }
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.glyph.drawn()
    }
}

impl Item for PowerItem {
    fn kind(&self) -> &str {
        "power"
    }

    fn bounds(&self) -> IRect {
        self.glyph.bounds()
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("power", self.glyph.bounds())]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        self.glyph.set_lit(lit)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.glyph.paint(canvas, clip);
    }
}
