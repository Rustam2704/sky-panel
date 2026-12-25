//! The power item (step 2.1a, inventory ITM-018, LAY-018, IND:576-588): the Papirus-Dark `system-shutdown.svg`, anchored to the right
//! edge of its `px(60)` slot (it overflows to the right) and centred vertically (the layout's `Slot.glyph`); the slot's gap is
//! `effectiveGap = leadingGap - 7` UNCLAMPED (-4 for the owner's gap 3: a negative term, copied from the original and handled by the
//! layout). The original showed the theme's 48 px drawing in a `px(65)` box with `rightMargin = px(-9)`; that drawing's arc is not
//! symmetric (its right end stands further from the bar than the left one), so since 06.12.2026 the item shows the 64 px drawing of the
//! same icon (the one Plasma shows for its Lock/Logout widget) in a `px(60)` box with the margin `px(-6)`: the red disc keeps its size
//! and place. No markup: no tooltip. The click opens the own menu `session` (step 2.4a); the item has a popup, so it is lit while
//! that menu is open (`hasPopup`).
//!
//! Since 18.12.2026 (owner: no red at rest) the red disc is what the item shows under the pointer. At rest, and while its menu is open
//! with the pointer elsewhere, it is the same power sign alone, in the theme's text colour and as high as the speaker beside it.

use tiny_skia::Pixmap;

use super::apple::GlyphPicture;
use super::art::{Skull, sized};
use super::clock::Placed;
use super::Item;
use crate::render::frame::IRect;

/// The theme's `system-shutdown` at 64 px (the original: `.../48x48/categories/system-shutdown.svg`, main.qml:583).
pub const SVG_FILE: &str = "/usr/share/icons/Papirus-Dark/64x64/apps/system-shutdown.svg";

/// The disc's own sign without the disc: the bar and the arc of the theme's drawing (stroke 6, radius 18 of 64) at 0.915 of their
/// size, so that the ink is 27 logical px high in the 60 reference px box, and centred in it.
fn sign(ink: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\"><path fill=\"none\" stroke=\"{ink}\" stroke-width=\"5.5\" \
         stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M22.85 19.2A16.5 16.5 0 1 0 41.15 19.2M32 14.7V31\"/></svg>"
    )
}

pub struct PowerItem {
    rest: GlyphPicture,
    disc: GlyphPicture,
    hover: bool,
}

impl PowerItem {
    /// `placed`: the layout's `Slot.glyph` (60 reference px square); `svg`: the content of [`SVG_FILE`] (without it the sign stays
    /// under the pointer too); `ink`: the theme's text colour.
    pub fn new(placed: impl Into<Placed>, dpr: f64, svg: Option<&str>, ink: &str) -> PowerItem {
        let (placed, sign) = (placed.into(), sign(ink));
        PowerItem { rest: GlyphPicture::from_svg(placed, dpr, Some(&sign)), disc: GlyphPicture::from_svg(placed, dpr, svg.or(Some(&sign))), hover: false }
    }

    /// The skull in the place of the sign and the disc (`None`: the sign and the disc).
    pub fn with_skull(mut self, skull: Option<&Skull>) -> PowerItem {
        if let Some(skull) = skull {
            let bounds = self.rest.bounds();
            let (w, h) = ((bounds.x1 - bounds.x0).max(1) as u32, (bounds.y1 - bounds.y0).max(1) as u32);
            self.rest = GlyphPicture::from_pixmap(bounds, sized(&skull.rest, w, h));
            self.disc = GlyphPicture::from_pixmap(bounds, sized(&skull.lit, w, h));
        }
        self
    }

    fn glyph(&self) -> &GlyphPicture {
        if self.hover { &self.disc } else { &self.rest }
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.glyph().drawn()
    }
}

impl Item for PowerItem {
    fn kind(&self) -> &str {
        "power"
    }

    fn bounds(&self) -> IRect {
        self.rest.bounds()
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("power", self.rest.bounds())]
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        let changed = [self.rest.set_lit(lit), self.disc.set_lit(lit)];
        changed.into_iter().flatten().next()
    }

    fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        (std::mem::replace(&mut self.hover, hover) != hover).then(|| self.bounds())
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        if self.hover { self.disc.paint(canvas, clip) } else { self.rest.paint(canvas, clip) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Rect as LRect;

    const DISC: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><circle fill="#f44336" cx="32" cy="32" r="29"/></svg>"##;

    fn item(dpr: f64) -> PowerItem {
        PowerItem::new(LRect { x: 4.0, y: 0.0, w: 60.0 / 1.4, h: 60.0 / 1.4 }, dpr, Some(DISC), "#dfe8ee")
    }
    fn painted(item: &mut PowerItem) -> Pixmap {
        let mut canvas = Pixmap::new(60, 44).expect("canvas");
        item.paint_dynamic(&mut canvas, IRect::new(0, 0, 60, 44));
        canvas
    }
    fn red(canvas: &Pixmap) -> usize {
        canvas.pixels().iter().filter(|p| p.red() > p.blue().saturating_add(40)).count()
    }

    #[test]
    fn the_disc_is_red_only_under_the_pointer() {
        let mut power = item(1.0);
        let rest = painted(&mut power);
        assert_eq!(red(&rest), 0);
        // the open menu lights the item and does not bring the disc
        assert_eq!(power.set_lit(true), Some(power.bounds()));
        let lit = painted(&mut power);
        assert_eq!(red(&lit), 0);
        assert_ne!(lit.data(), rest.data());
        assert_eq!(power.set_hover(true), Some(power.bounds()));
        assert_eq!(power.set_hover(true), None);
        assert!(red(&painted(&mut power)) > 1000);
        power.set_hover(false);
        power.set_lit(false);
        assert_eq!(painted(&mut power).data(), rest.data());
    }

    #[test]
    fn the_sign_is_as_high_as_the_speaker_and_in_the_middle() {
        let canvas = painted(&mut item(1.0));
        let rows: Vec<usize> = (0..44).filter(|y| canvas.pixels()[y * 60..(y + 1) * 60].iter().any(|p| p.alpha() > 60)).collect();
        let (top, bottom) = (rows[0], rows[rows.len() - 1] + 1);
        assert!((26..=27).contains(&(bottom - top)), "{top}..{bottom}");
        assert!(((top + bottom) as f64 / 2.0 - 30.0 / 1.4).abs() <= 1.0, "{top}..{bottom}");
    }

    /// The item beside the sound item on the bar: at rest, with its menu open, under the pointer.
    #[test]
    #[ignore = "gallery"]
    fn gallery() {
        use crate::items::audio::{AudioColors, AudioStyle, MuteMark, svg_for_state};
        use crate::data::pulse::{AudioState, Recording};
        use crate::wayland::gallery;
        let dpr = gallery::DPR;
        let mut glyphs = crate::render::glyphs::Glyphs::with_override(std::path::Path::new("/usr/share/fonts/TTF/DejaVuSans.ttf"), 1.0).expect("font");
        let colour = |c: &str| c.to_string();
        let style = AudioStyle::new(AudioColors { foreground: colour("#dfe8ee"), muted: colour("#6b7780"), light: colour("#48daf9"), success: colour("#5fd38d"), warning: colour("#e5c07b"), danger: colour("#e06c75") }, MuteMark::Cross, &mut glyphs);
        let state = AudioState { available: true, source_available: true, volume: 80, muted: false, mic: 50, mic_muted: false, recording: Recording::No, devices: 0, connection: 0 };
        let svg = std::fs::read_to_string(SVG_FILE).expect("icon theme");
        let mut canvas = Pixmap::new((390.0 * dpr) as u32, (44.0 * dpr) as u32).expect("canvas");
        canvas.fill(tiny_skia::Color::from_rgba8(5, 8, 11, 255));
        let whole = IRect::new(0, 0, canvas.width() as i32, canvas.height() as i32);
        for (i, (lit, hover)) in [(false, false), (true, false), (true, true)].into_iter().enumerate() {
            let x = 10.0 + 130.0 * i as f64;
            let audio = LRect { x, y: (44.0 - 38.0 / 1.4) / 2.0, w: 85.5 / 1.4, h: 38.0 / 1.4 };
            GlyphPicture::from_svg(audio, dpr, Some(&svg_for_state(&style, &state))).paint(&mut canvas, whole);
            let mut power = PowerItem::new(LRect { x: x + 66.0, y: (44.0 - 60.0 / 1.4) / 2.0, w: 60.0 / 1.4, h: 60.0 / 1.4 }, dpr, Some(&svg), "#dfe8ee");
            power.set_lit(lit);
            power.set_hover(hover);
            power.paint_dynamic(&mut canvas, whole);
        }
        gallery::save(Some(canvas), "bar", "power-rest-open-hover");
    }
}
