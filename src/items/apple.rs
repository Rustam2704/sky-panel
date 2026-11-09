//! The apple item (step 2.1a, inventory ITM-001, LAY-021, IND:565-575): the Papirus `basilisk2.svg` as a Qt Quick `Image`, `px(70)` square
//! in a `px(62)` slot at `x = px(-10)`; its visible pixels are centred vertically in the slot. `smooth: false`, at the indicator's
//! opacity (0.62, lit 1.0). There is no data chain and no markup: no tooltip text. The click opens Kickoff (INP-005, step 2.4a).
//!
//! The picture is drawn like Qt draws it (`render::vector`, byte-equal to the 0.6 references: `tests/icons_oracle.rs`,
//! `tests/vector_oracle.rs`). [`GlyphPicture`] is the one picture-with-light the glyph items of this step share (apple, power, launcher).

use tiny_skia::Pixmap;

use super::clock::{picture_box, Placed, Raster};
use super::Item;
use crate::layout::Rect as LRect;
use crate::render::frame::{blit_over, IRect};

/// `source: "file:///usr/share/icons/Papirus/48x48/apps/basilisk2.svg"` (main.qml:575).
pub const SVG_FILE: &str = "/usr/share/icons/Papirus/48x48/apps/basilisk2.svg";

/// A picture that does not change by itself and has the indicator's light: the opaque picture once, its faded copy per light.
pub(crate) struct GlyphPicture {
    bounds: IRect,
    picture: Option<Pixmap>,
    ready: Option<(bool, Pixmap)>,
    lit: bool,
}

impl GlyphPicture {
    /// The SVG at the item's logical rectangle (`None` / an SVG that cannot be drawn exactly: nothing is drawn, the slot stays).
    pub(crate) fn from_svg(placed: impl Into<Placed>, dpr: f64, svg: Option<&str>) -> GlyphPicture {
        let placed: Placed = placed.into();
        let (bounds, _) = picture_box(placed, dpr);
        let picture = svg.and_then(|s| Raster::new(&placed, dpr).svg(s));
        GlyphPicture { bounds, picture, ready: None, lit: false }
    }

    /// An already drawn picture whose device rectangle is `bounds`.
    pub(crate) fn from_pixmap(bounds: IRect, picture: Option<Pixmap>) -> GlyphPicture {
        GlyphPicture { bounds, picture, ready: None, lit: false }
    }

    pub(crate) fn bounds(&self) -> IRect {
        self.bounds
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity).
    pub(crate) fn drawn(&self) -> Option<&Pixmap> {
        self.picture.as_ref()
    }

    /// The light changed (LAY-012): the rectangle that looks different now, none while nothing is drawn.
    pub(crate) fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.ready = None;
        self.picture.as_ref().map(|_| self.bounds)
    }

    pub(crate) fn paint(&mut self, canvas: &mut Pixmap, clip: IRect) {
        let Some(picture) = &self.picture else { return };
        if self.ready.as_ref().map(|r| r.0) != Some(self.lit) {
            self.ready = Some((self.lit, super::clock::faded(picture, crate::wayland::input::opacity(self.lit))));
        }
        if let Some((_, shown)) = &self.ready {
            blit_over(canvas, shown, self.bounds.x0, self.bounds.y0, clip);
        }
    }
}

pub struct AppleItem {
    glyph: GlyphPicture,
}

impl AppleItem {
    /// `placed`: the layout's `Slot.glyph` (70 reference px square, [`Placed::in_slot`]); `svg`: the content of [`SVG_FILE`].
    pub fn new(placed: impl Into<Placed>, slot: &LRect, dpr: f64, svg: Option<&str>) -> AppleItem {
        let mut glyph = GlyphPicture::from_svg(placed, dpr, svg);
        if let Some(picture) = glyph.picture.as_ref() {
            // Scan the alpha rows once, after rasterisation. The source box includes transparent margins.
            let mut top = picture.height() as i32;
            let mut bottom = 0;
            for (i, pixel) in picture.pixels().iter().enumerate() {
                if pixel.alpha() != 0 {
                    let y = (i / picture.width() as usize) as i32;
                    top = top.min(y);
                    bottom = bottom.max(y + 1);
                }
            }
            if top < bottom {
                let visible_centre = f64::from(glyph.bounds.y0) + f64::from(top + bottom) / 2.0;
                let slot_centre = (slot.y + slot.h / 2.0) * dpr;
                let dy = (slot_centre - visible_centre).round() as i32;
                glyph.bounds.y0 += dy;
                glyph.bounds.y1 += dy;
            }
        }
        AppleItem { glyph }
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity), for tests and the oracle comparison.
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.glyph.drawn()
    }
}

impl Item for AppleItem {
    fn kind(&self) -> &str {
        "apple"
    }

    fn bounds(&self) -> IRect {
        self.glyph.bounds()
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("apple", self.glyph.bounds())]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        self.glyph.set_lit(lit)
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.glyph.paint(canvas, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_glyph_is_centred_without_moving_it_horizontally() {
        let picture = LRect { x: 7.0, y: 0.0, w: 20.0, h: 20.0 };
        let slot = LRect { x: 7.0, y: 4.0, w: 20.0, h: 20.0 };
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><path fill="#00ff00" d="M2 2h16v10H2z"/></svg>"##;
        let apple = AppleItem::new(picture, &slot, 1.0, Some(svg));
        let raster = apple.drawn().expect("raster");
        let top = raster.pixels().iter().position(|p| p.alpha() != 0).expect("visible") / raster.width() as usize;
        let bottom = raster.pixels().iter().rposition(|p| p.alpha() != 0).expect("visible") / raster.width() as usize + 1;
        let bounds = apple.bounds();
        assert_eq!(bounds.x0, 7);
        assert!((f64::from(bounds.y0) + (top + bottom) as f64 / 2.0 - (slot.y + slot.h / 2.0)).abs() <= 0.5);
    }
}
