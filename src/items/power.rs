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
use super::art::{ButtonArt, sized};
use super::clock::Placed;
use super::Item;
use crate::render::frame::{IRect, blit_over};

/// The theme's `system-shutdown` at 64 px (the original: `.../48x48/categories/system-shutdown.svg`, main.qml:583).
pub const SVG_FILE: &str = "/usr/share/icons/Papirus-Dark/64x64/apps/system-shutdown.svg";

/// The disc's own sign without the disc: the bar and the arc of the theme's drawing (stroke 6, radius 18 of 64) at 0.915 of their
/// size, so that the ink is 27 logical px high in the 60 reference px box, and centred in it.
pub(crate) fn sign(ink: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"64\" viewBox=\"0 0 64 64\"><path fill=\"none\" stroke=\"{ink}\" stroke-width=\"5.5\" \
         stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M22.85 19.2A16.5 16.5 0 1 0 41.15 19.2M32 14.7V31\"/></svg>"
    )
}

/// How long one picture of a turning sign stands (the game turns its pentagram at 20 pictures a second; here it is calmer).
const TURN_MS: u32 = 80;

pub struct PowerItem {
    rest: GlyphPicture,
    /// under the pointer: the disc, or the pictures of the collection that turn
    over: Vec<GlyphPicture>,
    turn: usize,
    hover: bool,
    /// The time of the first tick under the pointer: the turning begins there, at the first picture, every time the pointer
    /// comes (owner 26.12).
    began: Option<i64>,
}

impl PowerItem {
    /// `placed`: the layout's `Slot.glyph` (60 reference px square); `svg`: the content of [`SVG_FILE`] (without it the sign stays
    /// under the pointer too); `ink`: the theme's text colour.
    pub fn new(placed: impl Into<Placed>, dpr: f64, svg: Option<&str>, ink: &str) -> PowerItem {
        let (placed, sign) = (placed.into(), sign(ink));
        PowerItem { rest: GlyphPicture::from_svg(placed, dpr, Some(&sign)), over: vec![GlyphPicture::from_svg(placed, dpr, svg.or(Some(&sign)))], turn: 0, hover: false, began: None }
    }

    /// Pictures of the collection in the place of the sign and the disc (`None`: the sign and the disc).
    pub fn with_art(mut self, art: Option<&ButtonArt>) -> PowerItem {
        if let Some(art) = art {
            let bounds = self.rest.bounds();
            let picture = |p: &Pixmap| {
                // as high as its room; the room is square, a picture need not be
                let part = (f64::from(bounds.width()) / f64::from(p.width())).min(f64::from(bounds.height()) / f64::from(p.height()));
                let size = |v: u32| ((f64::from(v) * part).round() as u32).max(1);
                let small = sized(p, size(p.width()), size(p.height()))?;
                let mut out = Pixmap::new(bounds.width() as u32, bounds.height() as u32)?;
                let at = |room: i32, own: u32| (room - own as i32) / 2;
                blit_over(&mut out, &small, at(bounds.width(), small.width()), at(bounds.height(), small.height()), IRect::new(0, 0, bounds.width(), bounds.height()));
                Some(out)
            };
            self.rest = GlyphPicture::from_pixmap(bounds, picture(&art.rest));
            self.over = art.lit.iter().map(|p| GlyphPicture::from_pixmap(bounds, picture(p))).collect();
        }
        self
    }

    fn glyph(&self) -> &GlyphPicture {
        self.over.get(self.turn).filter(|_| self.hover).unwrap_or(&self.rest)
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
        let over: Vec<_> = self.over.iter_mut().map(|p| p.set_lit(lit)).collect();
        self.rest.set_lit(lit).or(over.into_iter().flatten().next())
    }

    fn set_hover(&mut self, hover: bool) -> Option<IRect> {
        let changed = std::mem::replace(&mut self.hover, hover) != hover;
        if changed {
            (self.turn, self.began) = (0, None);
        }
        changed.then(|| self.bounds())
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        match self.over.get_mut(self.turn).filter(|_| self.hover) {
            Some(over) => over.paint(canvas, clip),
            None => self.rest.paint(canvas, clip),
        }
    }

    /// The pictures of the collection turn under the pointer, as in the game; at rest nothing is drawn again.
    fn tick_period_ms(&self) -> Option<u32> {
        (self.hover && self.over.len() > 1).then_some(TURN_MS)
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        self.tick_period_ms()?;
        // the first tick comes one period after the pointer: the second picture is due then
        let began = *self.began.get_or_insert(now_ms - i64::from(TURN_MS));
        let turn = (now_ms - began).div_euclid(i64::from(TURN_MS)).rem_euclid(self.over.len() as i64) as usize;
        (std::mem::replace(&mut self.turn, turn) != turn).then(|| self.bounds())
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

    #[test]
    fn a_picture_with_several_turns_under_the_pointer_and_stands_at_rest() {
        let plain = |rgb: [u8; 3]| {
            let mut p = Pixmap::new(30, 20).expect("pixmap");
            p.data_mut().as_chunks_mut::<4>().0.fill([rgb[0], rgb[1], rgb[2], 255]);
            p
        };
        let art = ButtonArt { rest: plain([200, 200, 200]), lit: vec![plain([200, 0, 0]), plain([0, 200, 0])] };
        let mut power = item(1.0).with_art(Some(&art));
        assert_eq!((power.tick_period_ms(), red(&painted(&mut power))), (None, 0));
        // as wide as its room, not stretched to its height
        let canvas = painted(&mut power);
        assert_eq!((canvas.pixel(8, 21).map(|p| p.alpha() > 0), canvas.pixel(8, 2).map(|p| p.alpha())), (Some(true), Some(0)));
        power.set_hover(true);
        assert_eq!(power.tick_period_ms(), Some(TURN_MS));
        assert!(red(&painted(&mut power)) > 500);
        assert_eq!(power.on_tick(i64::from(TURN_MS)), Some(power.bounds()));
        assert_eq!((red(&painted(&mut power)), power.on_tick(i64::from(TURN_MS) + 1)), (0, None));
        power.set_hover(false);
        assert_eq!((power.tick_period_ms(), power.on_tick(0)), (None, None));
    }

    #[test]
    fn every_hover_begins_the_turning_at_the_first_picture() {
        let plain = |rgb: [u8; 3]| {
            let mut p = Pixmap::new(20, 20).expect("pixmap");
            p.data_mut().as_chunks_mut::<4>().0.fill([rgb[0], rgb[1], rgb[2], 255]);
            p
        };
        let art = ButtonArt { rest: plain([200, 200, 200]), lit: vec![plain([200, 0, 0]), plain([0, 200, 0]), plain([0, 0, 200])] };
        let mut power = item(1.0).with_art(Some(&art));
        let period = i64::from(TURN_MS);
        power.set_hover(true);
        power.on_tick(1000);
        power.on_tick(1000 + period);
        assert_eq!(power.turn, 2);
        power.set_hover(false);
        assert_eq!(power.set_hover(true), Some(power.bounds()));
        assert_eq!(power.turn, 0, "the first picture stands under the pointer at once, not the one the last turning ended on");
        // the clock stands in the middle of a period of the old turning: the new one goes on from its own first picture
        assert_eq!(power.on_tick(1000 + period + 50), Some(power.bounds()));
        assert_eq!(power.turn, 1);
        assert_eq!((power.on_tick(1000 + 2 * period + 49), power.turn), (None, 1));
        power.on_tick(1000 + 2 * period + 50);
        power.on_tick(1000 + 3 * period + 50);
        assert_eq!(power.turn, 0, "after the last picture the first one again");
    }
}
