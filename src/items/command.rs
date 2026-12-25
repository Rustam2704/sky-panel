//! The command item (step 2.1a, inventory ITM-020, ITX-001, ITX-013, IND-018, LAY-009, G1-180..G1-191): an own item of `panel.json` whose
//! `exec` runs through `sh -c` every `period` ms; the markup it prints is shown like any genmon markup.
//!
//! * the runs are [`crate::data::command::Hub`]'s (worker threads, one at a time per item, the first at once); the item asks the hub on
//!   its own tick ([`Item::tick_period_ms`] / [`Item::on_tick`]: the period, >= 500 ms, aligned to the wall clock for periods up to a
//!   second) and receives every result that differs from the last one as [`Feed::Command`];
//! * what the markup says (`tag()` of `main.qml`): `<img>` (an SVG: `<size>` or the measured size lays the slot out, the picture is
//!   drawn like every item picture), else `<txt>` (the indicator's fallback `Text`: Diablo 18 pt, `@COLOUR_LIGHT@`, centred in the slot
//!   with the gap offset, through the text engine), `<tool>` is the tooltip, `<css>` and `<click>` are not used by the indicator for an
//!   own item (the click is the item's `click` of `panel.json`, INP-007);
//! * the item has no look of its own: command panels get no `SKY_PANEL_KIND` (ITX-013), so `panel.json`'s item colour and font do not
//!   reach the text (the original colour is the theme's `light`).
//!
//! Rich text: the original's `Text` is `Text.RichText`. This item draws the text of the markup with its tags removed, entities decoded
//! and white space collapsed; bold, italic, colour spans and `<br>` are not translated (deviation M-2.1a-3).

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::apple::GlyphPicture;
use super::clock::{picture_box, Placed};
use super::{Feed, Item, StaticCx};
use crate::data::command::{Done, Hub};
use crate::data::markup;
use crate::layout::{Picture, Rect as LRect, SLOT_H};
use crate::render::frame::{blit_over, IRect};
use crate::render::text::{Run, TextEngine, TextStyle};
use crate::render::vector::{gpu, visible_picture_at};

/// `font.family: "Diablo"`, `font.pointSize: 18` (96 dpi: 24 logical px).
pub const FAMILY: &str = "Diablo";
pub const FONT_PX: f32 = 24.0;

/// What the fallback text needs and every command item shares: the text engine, the colour (`@COLOUR_LIGHT@`) and the font each
/// item was given in the settings.
pub struct CommandText {
    pub engine: RefCell<TextEngine>,
    pub colour: [u8; 4],
    /// the family of an item's own font, by the item's key; an item without one is written in [`FAMILY`]
    families: RefCell<HashMap<String, String>>,
}

impl CommandText {
    pub fn new(engine: TextEngine, colour: [u8; 4]) -> CommandText {
        CommandText { engine: RefCell::new(engine), colour, families: RefCell::default() }
    }

    /// The font files chosen for the items (key, file): all of them at once, at every change of the settings. A file that does not
    /// open or holds no font leaves its item in [`FAMILY`]; the names of those files are returned.
    pub fn set_fonts(&self, chosen: &[(String, PathBuf)]) -> Vec<PathBuf> {
        let mut engine = self.engine.borrow_mut();
        let (mut families, mut unread) = (HashMap::new(), Vec::new());
        for (key, file) in chosen {
            match engine.load_face(file, 0) {
                Ok(Some(family)) => drop(families.insert(key.clone(), family)),
                _ => unread.push(file.clone()),
            }
        }
        *self.families.borrow_mut() = families;
        unread
    }

    /// The family the item `key` is written in.
    pub fn family_of(&self, key: &str) -> String {
        self.families.borrow().get(key).cloned().unwrap_or_else(|| FAMILY.to_string())
    }

    fn style(&self, key: &str, dpr: f64, opacity: f64) -> TextStyle {
        TextStyle { family: self.family_of(key), size_px: FONT_PX, colour: self.colour, tabular_figures: false, bold: false, dpr, opacity }
    }
}

/// What the markup makes of the slot (what the layout reserves).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Natural {
    /// no markup yet, or an empty `<txt>`: the slot keeps only its gap terms
    Nothing,
    /// the fallback text, its `implicitWidth` in logical px
    Text(f64),
    /// a picture of this natural size (reference px)
    Picture(Picture),
}

impl Natural {
    /// `hasArt`: `imagePath()` is not empty and `pictureSize` is known (the size genmond measured or `<size>`); else the fallback text.
    pub fn of(done: Option<&Done>, text: Option<&CommandText>, dpr: f64) -> Natural {
        let Some(done) = done else { return Natural::Nothing };
        let path = done.markup.image_path();
        if !path.is_empty()
            && let Some((w, h)) = done.picture_size(&path)
        {
            return Natural::Picture(Picture { w: f64::from(w), h: f64::from(h), svg: path.ends_with(".svg") });
        }
        let plain = markup::one_line(&done.markup.txt());
        match text {
            Some(t) if !plain.is_empty() => {
                let width = t.engine.borrow_mut().shape(&plain, &t.style(&done.key, dpr, 1.0)).width;
                if width > 0.0 { Natural::Text(width) } else { Natural::Nothing }
            }
            _ => Natural::Nothing,
        }
    }
}

/// Where the picture of the slot is seen. Its size comes from a file of any program, so unlike the panel's own pictures it is cut to the
/// window ([`gpu::visible`]); a picture that is not seen at all keeps its box.
fn picture_bounds(placed: Placed, dpr: f64) -> IRect {
    let size = (placed.picture.w, placed.picture.h);
    gpu::visible(placed.node, size, &placed.view_at(dpr)).map_or_else(|| picture_box(placed, dpr).0, |(x0, y0, x1, y1)| IRect::new(x0, y0, x1, y1))
}

/// `qRound` of QQuickAnchors: half away from zero.
fn q_round(d: f64) -> f64 {
    if d >= 0.0 { (d + 0.5).floor() } else { (d - 0.5).ceil() }
}

/// Where the fallback `Text` of a `run_width` x `run_height` text sits: `anchors.centerIn: parent` (`qRound(parent / 2) - qRound(item / 2)`)
/// plus `horizontalCenterOffset`; the item's node origin is narrowed to `float` as Qt keeps it (the strip does the same).
pub fn text_origin(slot: &LRect, run_width: f64, run_height: f64, centre_off: f64) -> (f64, f64) {
    let local_x = q_round(slot.w / 2.0) - q_round(run_width / 2.0) + centre_off;
    let local_y = q_round(SLOT_H / 2.0) - q_round(run_height / 2.0);
    (f64::from(slot.x as f32) + f64::from(local_x as f32), f64::from(slot.y as f32) + f64::from(local_y as f32))
}

/// The text over a flat background as one picture of exactly `bounds` (device px of the window): the engine places the glyphs at
/// their real window position (`origin`, logical) and only shifts them by the whole pixels of `bounds`' corner, so the glyph
/// positions and subpixel phases are those of the panel (`run` is the shaped `text_picture` run).
pub fn render_text(engine: &mut TextEngine, run: &Run, style: &TextStyle, origin: (f64, f64), bounds: IRect, background: [u8; 4]) -> Option<Pixmap> {
    let (w, h) = (u32::try_from(bounds.width()).ok()?, u32::try_from(bounds.height()).ok()?);
    let mut scratch = Pixmap::new(w, h)?;
    if background != [0, 0, 0, 0] {
        for px in scratch.data_mut().as_chunks_mut::<4>().0 {
            *px = background;
        }
    }
    engine.draw_freetype_at(&mut scratch, run, style, origin.0, origin.1, (i64::from(bounds.x0), i64::from(bounds.y0)));
    Some(scratch)
}

/// The settings of one command item that the scene knows (`EffItem` + the command's `Config` row).
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    /// the widget key (`settings::item_keys`)
    pub key: String,
    pub period_ms: u32,
    /// `clickCommand` (`sh -c`, INP-007); empty = none
    pub click: String,
    /// `(effectiveGap - trayComp) / (2 * 1.4)`: `anchors.horizontalCenterOffset` of the fallback text
    pub centre_off: f64,
}

pub struct CommandItem {
    setup: Setup,
    hub: Option<Hub>,
    text: Option<Rc<CommandText>>,
    placed: Placed,
    slot: LRect,
    dpr: f64,
    bounds: IRect,
    /// what the layout was made for
    laid_out: Natural,
    natural: Natural,
    done: Option<Done>,
    /// the text on screen (picture mode: empty)
    shown_text: String,
    picture: Option<GlyphPicture>,
    /// the background under the text (sampled from the static layer)
    background: [u8; 4],
    ready: Option<(bool, Pixmap)>,
    lit: bool,
}

impl CommandItem {
    /// `placed`: the layout's picture rectangle for a picture, else the slot rectangle (`slot`); `laid_out` is the [`Natural`] the layout
    /// was made with (the scene lays the panel out again when the markup's natural size changes).
    pub fn new(setup: Setup, placed: impl Into<Placed>, slot: LRect, dpr: f64, text: Option<Rc<CommandText>>, hub: Option<Hub>, laid_out: Natural) -> CommandItem {
        let placed: Placed = placed.into();
        let slot_box = IRect::covering(slot.x, slot.y, slot.w, slot.h, dpr);
        let bounds = if matches!(laid_out, Natural::Picture(_)) { picture_bounds(placed, dpr) } else { slot_box };
        CommandItem { setup, hub, text, placed, slot, dpr, bounds, laid_out, natural: laid_out, done: None, shown_text: String::new(), picture: None, background: [0, 0, 0, 0], ready: None, lit: false }
    }

    pub fn key(&self) -> &str {
        &self.setup.key
    }

    /// `<tool>`: the tooltip main text, its markup made into lines of text.
    pub fn tooltip(&self) -> String {
        self.done.as_ref().map(|d| markup::lines(&d.markup.tool())).unwrap_or_default()
    }

    /// `clickCommand` of the item (INP-007).
    pub fn click_command(&self) -> &str {
        &self.setup.click
    }

    pub fn natural(&self) -> Natural {
        self.natural
    }

    /// The text on screen (empty for a picture or before the first run).
    pub fn shown_text(&self) -> &str {
        &self.shown_text
    }

    /// The picture on screen (premultiplied RGBA, before the item's opacity).
    pub fn drawn(&self) -> Option<&Pixmap> {
        self.picture.as_ref().and_then(GlyphPicture::drawn)
    }

    fn new_picture(&self, svg: Option<&str>) -> GlyphPicture {
        let size = (self.placed.picture.w, self.placed.picture.h);
        let drawn = svg.and_then(|svg| visible_picture_at(svg, size, self.placed.node, self.dpr, &self.placed.view_at(self.dpr)));
        let mut picture = GlyphPicture::from_pixmap(self.bounds, drawn.map(|(_, pixmap)| pixmap));
        picture.set_lit(self.lit);
        picture
    }

    /// Set the background the text is drawn over (the panel's, sampled by `paint_static`).
    pub fn set_background(&mut self, background: [u8; 4]) {
        if self.background != background {
            self.background = background;
            self.ready = None;
        }
    }

    /// The text picture at the current light (lazy: the engine is only needed when something is painted).
    fn text_picture(&mut self) -> Option<&Pixmap> {
        if self.shown_text.is_empty() {
            return None;
        }
        if self.ready.as_ref().map(|r| r.0) != Some(self.lit) {
            let text = self.text.clone()?;
            let style = text.style(&self.setup.key, self.dpr, crate::wayland::input::opacity(self.lit));
            let mut engine = text.engine.borrow_mut();
            let run = engine.shape(&self.shown_text, &style);
            let origin = text_origin(&self.slot, run.width, run.height, self.setup.centre_off);
            let pixmap = render_text(&mut engine, &run, &style, origin, self.bounds, self.background)?;
            self.ready = Some((self.lit, pixmap));
        }
        self.ready.as_ref().map(|r| &r.1)
    }

    /// `Panel.finished` -> the indicator's `setMarkup`: take what the hub published.
    fn apply(&mut self, done: &Done) -> Option<IRect> {
        if self.done.as_ref() == Some(done) {
            return None;
        }
        self.natural = Natural::of(Some(done), self.text.as_deref(), self.dpr);
        self.done = Some(done.clone());
        self.ready = None;
        self.shown_text.clear();
        self.picture = None;
        match self.natural {
            Natural::Picture(_) => {
                // SVG pictures only; a PNG is laid out (its size is known) but not drawn (deviation M-2.1a-4)
                let svg = done.picture.as_ref().filter(|s| s.path == done.markup.image_path());
                if matches!(self.laid_out, Natural::Picture(_)) {
                    self.picture = Some(self.new_picture(svg.map(|s| &*s.svg)));
                }
            }
            Natural::Text(_) => self.shown_text = markup::one_line(&done.markup.txt()),
            Natural::Nothing => {}
        }
        Some(self.bounds)
    }
}

impl Item for CommandItem {
    fn tooltip(&self, _now: f64) -> Option<String> {
        let text = CommandItem::tooltip(self);
        (!text.is_empty()).then_some(text)
    }

    fn kind(&self) -> &str {
        "command"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("command", self.bounds)]
    }

    fn paint_static(&mut self, cx: &mut StaticCx<'_>) {
        if let Some(px) = cx.layer.pixel(self.bounds.x0.max(0) as u32, self.bounds.y0.max(0) as u32) {
            self.set_background([px.red(), px.green(), px.blue(), px.alpha()]);
        }
    }

    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.ready = None;
        let drawn = match self.laid_out {
            Natural::Picture(_) => self.picture.as_mut().and_then(|p| p.set_lit(lit)).is_some(),
            _ => !self.shown_text.is_empty(),
        };
        drawn.then_some(self.bounds)
    }

    fn feed(&mut self, feed: &Feed, _now_ms: i64) -> Option<IRect> {
        match feed {
            Feed::Command(done) if done.key == self.setup.key => self.apply(done),
            _ => None,
        }
    }

    fn tick_period_ms(&self) -> Option<u32> {
        self.hub.as_ref().map(|_| self.setup.period_ms)
    }

    fn on_tick(&mut self, now_ms: i64) -> Option<IRect> {
        if let Some(hub) = &self.hub {
            hub.poll(&self.setup.key, now_ms);
        }
        None
    }

    fn needs_relayout(&self) -> bool {
        self.natural != self.laid_out
    }

    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        if matches!(self.laid_out, Natural::Picture(_)) {
            if let Some(picture) = &mut self.picture {
                picture.paint(canvas, clip);
            }
            return;
        }
        let bounds = self.bounds;
        if let Some(pixmap) = self.text_picture() {
            blit_over(canvas, pixmap, bounds.x0, bounds.y0, clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::command::Markup;

    /// An item is written in the font chosen for it and the others in the panel's; a file that is no font is named and changes
    /// nothing; the choice is taken back with the next list.
    #[test]
    fn a_command_item_is_written_in_the_font_chosen_for_it() {
        let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/setup/desktop/share/fonts");
        let text = CommandText::new(TextEngine::new(&[fonts.join("Diablo.ttf").as_path()]).expect("engine"), [255; 4]);
        assert_eq!(text.style("a", 1.0, 1.0).family, FAMILY);
        let no_font = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let unread = text.set_fonts(&[("a".into(), fonts.join("DiabloCyr.ttf")), ("b".into(), no_font.clone())]);
        assert_eq!(unread, [no_font]);
        assert_eq!((text.style("a", 1.4, 1.0).family.as_str(), text.style("b", 1.4, 1.0).family.as_str()), ("Diablo Cyr", FAMILY));
        // the width the layout reserves is asked under the item's key
        let done = Done { key: "a".into(), markup: Markup::new("<txt>42</txt>".to_string()), picture: None, png: None };
        assert!(matches!(Natural::of(Some(&done), Some(&text), 1.0), Natural::Text(w) if w > 0.0));
        assert!(text.set_fonts(&[]).is_empty());
        assert_eq!(text.style("a", 1.0, 1.0).family, FAMILY);
    }

    fn render_text_from_window_origin(engine: &mut TextEngine, text: &str, style: &TextStyle, origin: (f64, f64), bounds: IRect, background: [u8; 4]) -> Option<Pixmap> {
        let (w, h) = (u32::try_from(bounds.x1.max(1)).ok()?, u32::try_from(bounds.y1.max(1)).ok()?);
        let mut scratch = Pixmap::new(w, h)?;
        if background != [0, 0, 0, 0] {
            for px in scratch.data_mut().as_chunks_mut::<4>().0 {
                *px = background;
            }
        }
        let run = engine.shape(text, style);
        engine.draw(&mut scratch, &run, style, origin.0, origin.1, crate::render::text::Raster::Freetype);
        let (bw, bh) = (u32::try_from(bounds.width()).ok()?, u32::try_from(bounds.height()).ok()?);
        let mut out = Pixmap::new(bw.max(1), bh.max(1))?;
        let stride = w as usize * 4;
        for y in 0..bh as i32 {
            let sy = bounds.y0 + y;
            if sy < 0 || sy >= scratch.height() as i32 {
                continue;
            }
            for x in 0..bw as i32 {
                let sx = bounds.x0 + x;
                if sx < 0 || sx >= scratch.width() as i32 {
                    continue;
                }
                let s = sy as usize * stride + sx as usize * 4;
                let d = (y as usize * bw as usize + x as usize) * 4;
                out.data_mut()[d..d + 4].copy_from_slice(&scratch.data()[s..s + 4]);
            }
        }
        Some(out)
    }

    #[test]
    fn text_at_far_right_matches_window_origin_scratch() {
        let font = ["/usr/share/fonts/inter/Inter.ttc", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/TTF/DejaVuSans.ttf"]
            .into_iter()
            .map(std::path::Path::new)
            .find(|path| path.exists())
            .expect("a system font for the pixel comparison");
        let mut engine = TextEngine::new(&[font]).expect("text engine");
        let family = if font.to_string_lossy().contains("Inter") { "Inter" } else { "DejaVu Sans" };
        let style = TextStyle { family: family.into(), size_px: FONT_PX, colour: [72, 218, 249, 255], tabular_figures: false, bold: false, dpr: 1.4, opacity: 1.0 };
        let text = "hello 42";
        // `origin` is logical (x 1430.3 = device 2002.42: a fractional phase), `bounds` device px of the window
        let origin = (1430.3, 8.0);
        let bounds = IRect::new(2000, 0, 2130, 60);
        let run = engine.shape(text, &style);
        assert!(run.width > 0.0, "the run must have glyphs");
        let actual = render_text(&mut engine, &run, &style, origin, bounds, [0, 0, 0, 255]).expect("item picture");
        let old = render_text_from_window_origin(&mut engine, text, &style, origin, bounds, [0, 0, 0, 255]).expect("reference picture");
        assert_eq!((actual.width(), actual.height()), (130, 60));
        assert!(actual.data().as_chunks::<4>().0.iter().any(|px| *px != [0, 0, 0, 255]), "the comparison must include glyph pixels");
        assert_eq!(actual.data().iter().zip(old.data()).filter(|(a, b)| a != b).count(), 0, "first difference: {:?}", actual.data().iter().zip(old.data()).enumerate().find(|(_, (a, b))| a != b));
    }

    #[test]
    fn a_picture_larger_than_the_panel_is_drawn_where_it_is_seen() {
        let setup = Setup { key: "c1".into(), period_ms: 1000, click: String::new(), centre_off: 0.0 };
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16384" height="16384"><rect width="16384" height="16384" fill="#48daf9"/></svg>"##;
        let size = crate::data::command::svg_intrinsic_size(svg);
        let picture = Some(crate::data::command::Snapshot { path: "/a.svg".into(), svg: svg.into(), size });
        let done = Done { key: "c1".into(), markup: Markup::new("<img>/a.svg</img>"), picture, png: None };
        let natural = Natural::of(Some(&done), None, 1.4);
        assert_eq!(natural, Natural::Picture(Picture { w: 16384.0, h: 16384.0, svg: true }));
        let slot = LRect { x: 100.0, y: 4.0, w: 16384.0 / 1.4, h: 39.0 };
        let art = LRect { x: 100.0, y: -5800.0, w: 16384.0 / 1.4, h: 16384.0 / 1.4 };
        let placed = Placed::in_slot(&slot, art, gpu::View::window((2057, 47), (2880, 66)));
        let mut item = CommandItem::new(setup, placed, slot, 1.4, None, None, natural);
        item.apply(&done);
        let bounds = Item::bounds(&item);
        assert_eq!((bounds.x0, bounds.y0, bounds.x1, bounds.y1), (140, 0, 2880, 66));
        let drawn = item.drawn().expect("drawn");
        assert_eq!((drawn.width(), drawn.height()), (2740, 66));
        assert!(drawn.pixels().iter().all(|p| p.alpha() == 255));
        // larger still: not a picture
        let huge = Done { picture: None, markup: Markup::new("<img>/a.svg</img><size>100000,100000</size><txt></txt>"), ..done };
        assert_eq!(Natural::of(Some(&huge), None, 1.4), Natural::Nothing);
    }

    #[test]
    fn trait_tooltip_uses_command_markup() {
        let setup = Setup { key: "c1".into(), period_ms: 1000, click: String::new(), centre_off: 0.0 };
        let slot = LRect { x: 0.0, y: 4.0, w: 10.0, h: 39.0 };
        let mut item = CommandItem::new(setup, slot, slot, 1.0, None, None, Natural::Nothing);
        assert_eq!(Item::tooltip(&item, 0.0), None);
        let done = Done { key: "c1".into(), markup: Markup::new("<tool>Ready</tool>"), picture: None, png: None };
        item.apply(&done);
        assert_eq!(Item::tooltip(&item, 0.0).as_deref(), Some("Ready"));
    }

    #[test]
    fn the_tooltip_is_the_text_of_the_tool_markup() {
        let setup = Setup { key: "c1".into(), period_ms: 1000, click: String::new(), centre_off: 0.0 };
        let slot = LRect { x: 0.0, y: 4.0, w: 10.0, h: 39.0 };
        let mut item = CommandItem::new(setup, slot, slot, 1.0, None, None, Natural::Nothing);
        let done = |markup: &str| Done { key: "c1".into(), markup: Markup::new(markup), picture: None, png: None };
        item.apply(&done("<tool><b>Ready</b> &amp; set<br>go</tool>"));
        assert_eq!(Item::tooltip(&item, 0.0).as_deref(), Some("Ready & set\ngo"));
        item.apply(&done("<tool><b></b></tool>"));
        assert_eq!(Item::tooltip(&item, 0.0), None);
    }

    #[test]
    fn text_is_centred_by_qt_rounding_with_the_gap_offset() {
        let slot = LRect { x: 100.0, y: 4.0, w: 60.5, h: 39.0 };
        // qRound(30.25) - qRound(21.0) = 30 - 21; vertical: qRound(19.5) - qRound(15.0) = 20 - 15
        let (x, y) = text_origin(&slot, 42.0, 30.0, 1.5);
        assert!((x - (100.0 + 9.0 + 1.5)).abs() < 1e-6, "{x}");
        assert!((y - (4.0 + 5.0)).abs() < 1e-6, "{y}");
    }

    #[test]
    fn a_stale_result_for_another_key_is_ignored() {
        let setup = Setup { key: "c1".into(), period_ms: 1000, click: String::new(), centre_off: 0.0 };
        let slot = LRect { x: 0.0, y: 4.0, w: 10.0, h: 39.0 };
        let mut item = CommandItem::new(setup, slot, slot, 1.0, None, None, Natural::Nothing);
        let done = |key: &str| Done { key: key.into(), markup: Markup::new("<txt>x</txt>"), picture: None, png: None };
        assert_eq!(item.feed(&Feed::Command(Box::new(done("c2"))), 0), None);
        assert!(item.feed(&Feed::Command(Box::new(done("c1"))), 0).is_some());
        // the same result again: nothing changed
        assert_eq!(item.feed(&Feed::Command(Box::new(done("c1"))), 0), None);
    }
}
