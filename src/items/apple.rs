//! The apple item (step 2.1a, inventory ITM-001, LAY-021, IND:565-575): the Papirus `basilisk2.svg` as a Qt Quick `Image`, `px(70)` square
//! in a `px(62)` slot at `x = px(-10)`, `y = round(-3 + (70 - box) / 2)` (the layout's `Slot.glyph`), `smooth: false`, at the indicator's
//! opacity (0.62, lit 1.0). There is no data chain and no markup: no tooltip text. The click opens Kickoff (INP-005, step 2.4a).
//!
//! The picture is drawn like Qt draws it (`render::vector`, byte-equal to the 0.6 references: `tests/icons_oracle.rs`,
//! `tests/vector_oracle.rs`). [`GlyphPicture`] is the one picture-with-light the glyph items of this step share (apple, power, launcher).

use tiny_skia::Pixmap;

use super::clock::{picture_box, Placed, Raster};
use super::Item;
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
    pub fn new(placed: impl Into<Placed>, dpr: f64, svg: Option<&str>) -> AppleItem {
        AppleItem { glyph: GlyphPicture::from_svg(placed, dpr, svg) }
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
