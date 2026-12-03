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
use std::rc::Rc;

use tiny_skia::Pixmap;

use super::apple::GlyphPicture;
use super::clock::{picture_box, Placed};
use super::{Feed, Item, StaticCx};
use crate::data::command::{Done, Hub};
use crate::layout::{Picture, Rect as LRect, SLOT_H};
use crate::render::frame::{blit_over, IRect};
use crate::render::text::{Run, TextEngine, TextStyle};

/// `font.family: "Diablo"`, `font.pointSize: 18` (96 dpi: 24 logical px).
pub const FAMILY: &str = "Diablo";
pub const FONT_PX: f32 = 24.0;

/// What the fallback text needs and every command item shares: the text engine and the colour (`@COLOUR_LIGHT@`).
pub struct CommandText {
    pub engine: RefCell<TextEngine>,
    pub colour: [u8; 4],
}

impl CommandText {
    fn style(&self, dpr: f64, opacity: f64) -> TextStyle {
        TextStyle { family: FAMILY.to_string(), size_px: FONT_PX, colour: self.colour, tabular_figures: false, bold: false, dpr, opacity }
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
        if !path.is_empty() {
            let size = done.picture.as_ref().filter(|s| s.path == path).and_then(|s| s.size).or_else(|| done.markup.picture_size()).or(done.png);
            if let Some((w, h)) = size {
                return Natural::Picture(Picture { w: f64::from(w), h: f64::from(h), svg: path.ends_with(".svg") });
            }
        }
        let plain = plain_text(&done.markup.txt());
        match text {
            Some(t) if !plain.is_empty() => {
                let width = t.engine.borrow_mut().shape(&plain, &t.style(dpr, 1.0)).width;
                if width > 0.0 { Natural::Text(width) } else { Natural::Nothing }
            }
            _ => Natural::Nothing,
        }
    }
}

/// The text a `Text.RichText` shows for the content of `<txt>`: tags dropped, the common entities decoded, white space collapsed.
pub fn plain_text(rich: &str) -> String {
    // One pass over the text (P3-8: the output of a command is not ours, and looking for the end of every `<` from scratch made
    // a text of lone `<` cost its length squared, twice per result, on the main thread). `rest` only shrinks, so once no `>` is
    // left ahead none will be found later either.
    let mut out = String::with_capacity(rich.len());
    let mut rest = rich;
    let mut tag_end_ahead = true;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            '<' => {
                // a tag runs to the next '>'; a lone '<' is text
                match (is_tag_start(after) && tag_end_ahead).then(|| after.find('>')).flatten() {
                    Some(end) => rest = &after[end + 1..],
                    None => {
                        if is_tag_start(after) {
                            tag_end_ahead = false;
                        }
                        out.push('<');
                        rest = after;
                    }
                }
            }
            '&' => {
                // an entity name is short: its `;` is looked for in the next ten characters only
                let name_end = after.char_indices().take(10).find(|(_, c)| *c == ';').map(|(i, _)| i);
                match name_end.and_then(|end| decode_entity(&after[..end]).map(|d| (end, d))) {
                    Some((end, decoded)) => {
                        out.push(decoded);
                        rest = &after[end + 1..];
                    }
                    None => {
                        out.push('&');
                        rest = after;
                    }
                }
            }
            c => {
                out.push(c);
                rest = after;
            }
        }
    }
    // HTML collapses white space; the paragraph drops it at both ends. `&nbsp;` (U+00A0) is not collapsed.
    let mut collapsed = String::with_capacity(out.len());
    let mut space = false;
    for c in out.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            space = true;
            continue;
        }
        if space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        space = false;
        collapsed.push(c);
    }
    collapsed
}

pub(crate) fn is_tag_start(after: &str) -> bool {
    after.as_bytes().first().is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'))
}

fn decode_entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => {
            let digits = name.strip_prefix('#')?;
            let code = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => digits.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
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
    /// the widget key (`safe_key(id)`)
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
        let bounds = if matches!(laid_out, Natural::Picture(_)) { picture_box(placed, dpr).0 } else { slot_box };
        CommandItem { setup, hub, text, placed, slot, dpr, bounds, laid_out, natural: laid_out, done: None, shown_text: String::new(), picture: None, background: [0, 0, 0, 0], ready: None, lit: false }
    }

    pub fn key(&self) -> &str {
        &self.setup.key
    }

    /// `<tool>`: the tooltip main text.
    pub fn tooltip(&self) -> String {
        self.done.as_ref().map(|d| d.markup.tool()).unwrap_or_default()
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
        let mut picture = GlyphPicture::from_svg(self.placed, self.dpr, svg);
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
            let style = text.style(self.dpr, crate::wayland::input::opacity(self.lit));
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
            Natural::Text(_) => self.shown_text = plain_text(&done.markup.txt()),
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

    // P3-8: lone `<` and bare `&` are text, and a long run of them costs its length (the old code looked ahead from each one)
    #[test]
    fn plain_text_takes_a_long_run_of_lone_marks_in_one_pass() {
        assert_eq!(plain_text("a<b>c<"), "ac<");
        assert_eq!(plain_text("<<x"), "<<x");
        assert_eq!(plain_text("1 < 2 <i>and</i> 3 > 2"), "1 < 2 and 3 > 2");
        assert_eq!(plain_text("&&amp;&lt;&nosuchentity;&"), "&&<&nosuchentity;&");
        let marks = "<".repeat(200_000) + &"&".repeat(200_000);
        assert_eq!(plain_text(&marks), marks);
    }

    #[test]
    fn plain_text_is_what_rich_text_shows_without_formatting() {
        assert_eq!(plain_text("hello 42"), "hello 42");
        assert_eq!(plain_text("<b>a</b> &amp; <span style=\"color:red\">b</span>"), "a & b");
        assert_eq!(plain_text("  a \n\t b  "), "a b");
        assert_eq!(plain_text("1 &lt; 2 &#x41;&#66;&nbsp;"), "1 < 2 AB\u{a0}");
        assert_eq!(plain_text("a < b"), "a < b");
        assert_eq!(plain_text("fish &chips"), "fish &chips");
        assert_eq!(plain_text(""), "");
    }

    #[test]
    fn tag_start_requires_markup_leader() {
        assert_eq!(plain_text("1 < 2 <br> 3"), "1 < 2 3");
        assert_eq!(plain_text("a<b>c</b>"), "ac");
        assert!(!is_tag_start(" 2"));
        assert!(is_tag_start("b>"));
        let marks = "<".repeat(200_000);
        assert_eq!(plain_text(&marks), marks);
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
