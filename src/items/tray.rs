//! The hidden-tray button (step 1.3b, decisions D4, mockup `work/2026-11-04-panel-rust/oracle/tray-mockup`).
//!
//! * **Where:** the blank slot the stock kickoff leaves behind (`layout::Layout::tray_button`: slot x 57, y 4, 39 x 39 logical on the
//!   owner's panel; the picture box is 34.29 x 34.29 at the slot's top-left). Every other slot keeps the x and width of the 0.5
//!   oracle; the slot is reserved whether the tray is empty or full, so adding or removing a program's icon never moves anything.
//! * **What:** a chevron (11 x 6 logical, stroke 1.6, theme colour `text`), opacity 0.62 at rest and 1.0 while lit (pointer over it
//!   or the popup open: the owner's dim/lit rule), plus a 4 device px underline (`#39a3da`) at the bottom edge of the bar while the popup
//!   is open (indicator `main.qml:482,524-532`).
//! * **Empty tray:** the glyph is not drawn and the slot has no hit area (the slot itself stays 39 px). The first icon makes the
//!   glyph appear, the last one leaving makes it disappear (and closes the popup: it never opens empty). Paint change only.
//! * **Seam:** `paint_static` rasterises the chevron once per scene (the static work: no per-state rasterisation ever); the state
//!   changes (`apply`, `set_open`, `set_lit`) answer with the device rectangle that changed, and `paint_dynamic` composites the
//!   cached chevron with the state's opacity and the underline. No timers: every change is an event.
//! * **Data model:** [`TrayModel`] is the typed interface of the StatusNotifier host of step 4.1: the host feeds
//!   [`TrayEvent`]s, the model keeps the known-hidden ids and the icons that stand on the bar ([`chosen_key`]) out, remembers
//!   first-seen order (cell positions in the popup never reshuffle) and tells the button whether there is anything to show.

use std::cmp::Ordering;
use std::collections::HashMap;

use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Rect as SkRect, Stroke, Transform};

use crate::data::markup;
use crate::items::{Item, StaticCx};
use crate::layout::{self, Rect};
use crate::render::frame::IRect;
use crate::theme::Rgb;
use crate::tray::{ItemData, icon};

/// Id of the hit-test entry (`INP`: the table of the input step names entries by id).
pub const TRAY_HIT_ID: &str = "tray";
/// Opacity of an indicator at rest (indicator `main.qml:482`).
pub const IDLE_OPACITY: f32 = 0.62;
/// Underline colour while the popup is open (indicator `main.qml:530`).
pub const UNDERLINE: Rgb = Rgb(0x39, 0xa3, 0xda);
/// Underline thickness, device px.
pub const UNDERLINE_PX: i32 = 4;
/// Chevron half width / half height / stroke, logical px (0.13 mockup).
pub const CHEVRON_HALF_W: f64 = 5.5;
pub const CHEVRON_HALF_H: f64 = 3.0;
pub const CHEVRON_STROKE: f64 = 1.6;

/// SNI items the panel never shows (`sky-panel.js:21`: they would draw a cell in every stock tray; 04.11 drkonqi's "Crashed
/// Processes Viewer"). Matched on the exact id, as the stock `SystemTrayModel` does.
pub const HIDDEN_IDS: [&str; 5] = ["zoom", "blueman", "plasmashell_microphone", "TelegramDesktop", "Crashed Processes Viewer"];

/// Which of the live items `(service key, Id)` with the Id `id` has its own icon on the bar. Several programs may have one Id (two
/// copies of a program): it is the one that came to the bus first, so the picture, the click and the grid mean the same item whatever
/// order the items are looked through in, and a copy started later never takes the place; the others keep their cells in the grid.
pub fn chosen_key<'a>(items: impl Iterator<Item = (&'a str, &'a str)>, id: &str) -> Option<&'a str> {
    items.filter(|(_, other)| *other == id).map(|(key, _)| key).min_by(|a, b| in_bus_order(a, b))
}

/// The order in which the bus gave its names: the number of a connection grows (`:1.99` is before `:1.100`), so the digits of a key
/// are compared as a number and the rest as text.
fn in_bus_order(a: &str, b: &str) -> Ordering {
    fn digits(text: &[u8]) -> usize {
        text.iter().take_while(|c| c.is_ascii_digit()).count()
    }
    fn without_zeros(number: &[u8]) -> &[u8] {
        &number[number.iter().position(|c| *c != b'0').unwrap_or(number.len())..]
    }
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    loop {
        let (m, n) = (digits(x), digits(y));
        let (order, m, n) = if m > 0 && n > 0 {
            let (p, q) = (without_zeros(&x[..m]), without_zeros(&y[..n]));
            (p.len().cmp(&q.len()).then_with(|| p.cmp(q)), m, n)
        } else {
            match (x.first(), y.first()) {
                (Some(c), Some(d)) => (c.cmp(d), 1, 1),
                // the shorter one first; two keys that differ only in the zeros before a number, as texts
                (c, d) => return c.cmp(&d).then_with(|| a.cmp(b)),
            }
        };
        if order != Ordering::Equal {
            return order;
        }
        (x, y) = (&x[m..], &y[n..]);
    }
}

/// [`chosen_key`] over the host's records, which are kept by service key.
pub fn chosen_item<'a>(items: &'a HashMap<String, ItemData>, id: &str) -> Option<&'a ItemData> {
    chosen_key(items.values().map(|d| (d.key.as_str(), d.id.as_str())), id).and_then(|key| items.get(key))
}

/// One StatusNotifier item as the host (step 4.1) reports it. Only what the button and the popup grid need to be laid out; the
/// icon pixmap, tooltip and menu stay with the host, keyed by `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayEntry {
    /// The item's `Id` property (`zoom`, `Steam`, ...): the key of the hidden list and of every later event.
    pub id: String,
    /// The bus service + object path the host registered (`:1.123/StatusNotifierItem`): what `Activate` is sent to.
    pub service: String,
    pub title: String,
}

/// What the host tells the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// `StatusNotifierItemRegistered` (and the first read of its properties).
    Added(TrayEntry),
    /// A property of a known item changed (`NewTitle`, ...).
    Changed(TrayEntry),
    /// `StatusNotifierItemUnregistered` / the owner left the bus; the argument is the item's `service`.
    Removed(String),
}

/// The items the hidden tray holds, in first-seen order, without the known-hidden ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayModel {
    /// every item that may be shown, in the order they appeared: what is pinned changes, this order does not
    known: Vec<TrayEntry>,
    /// those of `known` that are not on the bar: of a pinned id one item is ([`chosen_key`])
    entries: Vec<TrayEntry>,
    pinned: Vec<String>,
}

impl TrayModel {
    pub fn new() -> TrayModel {
        TrayModel::default()
    }

    /// Whether an item with this id is never shown.
    pub fn is_hidden_id(id: &str) -> bool {
        HIDDEN_IDS.contains(&id)
    }

    /// Ids displayed by inline SNI views: of each, the item on the bar ([`chosen_key`]) is excluded from the hidden grid.
    pub fn set_pinned(&mut self, ids: &[String]) {
        self.pinned = ids.to_vec();
        self.show();
    }

    fn show(&mut self) -> bool {
        let on_bar: Vec<&str> = self.pinned.iter().filter_map(|id| chosen_key(self.known.iter().map(|e| (e.service.as_str(), e.id.as_str())), id)).collect();
        let entries: Vec<TrayEntry> = self.known.iter().filter(|e| !on_bar.contains(&e.service.as_str())).cloned().collect();
        let changed = entries != self.entries;
        self.entries = entries;
        changed
    }

    /// Apply one event; `true` when the list a view would draw changed.
    pub fn apply(&mut self, event: TrayEvent) -> bool {
        match event {
            // an item that renames itself to a hidden id leaves; a hidden one never enters
            TrayEvent::Added(e) | TrayEvent::Changed(e) if Self::is_hidden_id(&e.id) => self.known.retain(|x| x.service != e.service),
            TrayEvent::Added(e) | TrayEvent::Changed(e) => match self.known.iter_mut().find(|x| x.service == e.service) {
                Some(known) => *known = e,
                None => self.known.push(e),
            },
            TrayEvent::Removed(service) => self.known.retain(|x| x.service != service),
        }
        self.show()
    }

    pub fn entries(&self) -> &[TrayEntry] {
        &self.entries
    }

    /// Every item that may be shown, those on the bar too: what another model must be told to come to the same cells.
    pub fn known(&self) -> &[TrayEntry] {
        &self.known
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// One entry of the input step's hit-test table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrayHit {
    pub id: &'static str,
    /// Logical px, panel window coordinates.
    pub rect: Rect,
}

/// What a state change did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TrayChange {
    /// Device rectangle to repaint (`None`: no pixel is different).
    pub damage: Option<IRect>,
    /// The popup is open and must close now (the last icon left).
    pub close_popup: bool,
}

/// The button as an item of the scene.
pub struct TrayButton {
    slot: Rect,
    picture: Rect,
    dpr: f64,
    colour: Rgb,
    model: TrayModel,
    open: bool,
    lit: bool,
    /// device rectangle of the picture box (the chevron cache covers exactly this)
    box_px: IRect,
    bounds: IRect,
    underline: IRect,
    chevron: Option<Pixmap>,
    static_paints: u32,
}

impl TrayButton {
    /// `rects` from `Layout::tray_button`; `colour` is the theme's `text` token.
    pub fn new(rects: layout::TrayButtonRects, dpr: f64, colour: Rgb) -> TrayButton {
        let (slot, picture) = (rects.slot, rects.picture);
        let px = |v: f64| (v * dpr).round() as i32;
        // the mockup places the box at `round(x * dpr)` and sizes it as the distance between the two rounded edges
        let box_px = IRect::new(px(picture.x), px(picture.y), px(picture.x + picture.w), px(picture.y + picture.h));
        // at the bottom edge of the bar, like the underline of every other item (`Scene::underline_rect`)
        let bottom = px(f64::from(crate::geometry::HEIGHT));
        let underline = IRect::new(box_px.x0, bottom - UNDERLINE_PX, box_px.x1, bottom);
        let bounds = IRect::covering(slot.x, slot.y, slot.w, slot.h, dpr).union(box_px).union(underline);
        TrayButton { slot, picture, dpr, colour, model: TrayModel::new(), open: false, lit: false, box_px, bounds, underline, chevron: None, static_paints: 0 }
    }

    pub fn model(&self) -> &TrayModel {
        &self.model
    }

    pub fn set_pinned(&mut self, ids: &[String]) {
        self.model.set_pinned(ids);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The glyph is drawn (there is at least one icon).
    pub fn is_visible(&self) -> bool {
        !self.model.is_empty()
    }

    /// The hit-test entry: the slot while there is something to open, nothing while the tray is empty.
    pub fn hit(&self) -> Option<TrayHit> {
        self.is_visible().then_some(TrayHit { id: TRAY_HIT_ID, rect: self.slot })
    }

    /// Opacity the chevron is drawn with (the dim/lit rule: 0.62 at rest, 1.0 under the pointer or with the popup open).
    pub fn opacity(&self) -> f32 {
        if self.lit || self.open { 1.0 } else { IDLE_OPACITY }
    }

    /// A host event. The picture changes only when the tray becomes empty or non-empty.
    pub fn apply(&mut self, event: TrayEvent) -> TrayChange {
        let was_visible = self.is_visible();
        self.model.apply(event);
        let now_visible = self.is_visible();
        let mut close_popup = false;
        if !now_visible && self.open {
            // the popup never stays open empty: it closes, the underline goes out with it
            self.open = false;
            close_popup = true;
        }
        let changed = was_visible != now_visible;
        TrayChange { damage: changed.then_some(self.bounds), close_popup }
    }

    /// The popup opened or started closing (the underline lights on press and goes out when closing starts). Ignored while the
    /// tray is empty: there is nothing to open.
    pub fn set_open(&mut self, open: bool) -> Option<IRect> {
        if !self.is_visible() || self.open == open {
            return None;
        }
        self.open = open;
        Some(self.bounds)
    }

    /// The pointer entered / left (only the item under the pointer lights).
    pub fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit {
            return None;
        }
        self.lit = lit;
        self.is_visible().then_some(self.bounds)
    }

    /// The chevron in the picture box, full opacity, premultiplied: the 0.13 mockup's shape (centred, 11 x 6 logical, stroke 1.6,
    /// round joins and caps) rasterised with anti-aliasing at the output scale.
    fn rasterise(&self) -> Option<Pixmap> {
        let (w, h) = (u32::try_from(self.box_px.width()).ok()?, u32::try_from(self.box_px.height()).ok()?);
        let mut pm = Pixmap::new(w, h)?;
        let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
        let (hw, hh) = (CHEVRON_HALF_W * self.dpr, CHEVRON_HALF_H * self.dpr);
        let mut pb = PathBuilder::new();
        pb.move_to((cx - hw) as f32, (cy - hh) as f32);
        pb.line_to(cx as f32, (cy + hh) as f32);
        pb.line_to((cx + hw) as f32, (cy - hh) as f32);
        let path = pb.finish()?;
        let Rgb(r, g, b) = self.colour;
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(r, g, b, 255));
        paint.anti_alias = true;
        let stroke = Stroke { width: (CHEVRON_STROKE * self.dpr) as f32, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        Some(pm)
    }

    /// The device rectangle of the chevron's picture box.
    pub fn picture_px(&self) -> IRect {
        self.box_px
    }

    /// The device rectangle of the underline.
    pub fn underline_px(&self) -> IRect {
        self.underline
    }

    /// The logical picture box the layout gave.
    pub fn picture(&self) -> Rect {
        self.picture
    }
}

impl Item for TrayButton {
    fn kind(&self) -> &str {
        "tray"
    }

    fn bounds(&self) -> IRect {
        self.bounds
    }

    fn rects(&self) -> Vec<(&'static str, IRect)> {
        vec![("tray", self.bounds)]
    }

    /// The static work: rasterise the chevron once. Nothing is drawn into the layer (the slot is background until the first icon).
    fn paint_static(&mut self, _cx: &mut StaticCx<'_>) {
        self.chevron = self.rasterise();
        self.static_paints += 1;
    }

    fn static_paints(&self) -> u32 {
        self.static_paints
    }

    /// The state-dependent part: the chevron with the dim/lit opacity, then the underline while the popup is open.
    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        if !self.is_visible() {
            return;
        }
        let area = clip.clip_to((canvas.width(), canvas.height()));
        if let Some(chevron) = &self.chevron {
            let part = self.box_px.intersect(area);
            if !part.is_empty()
                && let Some(rect) = tiny_skia::IntRect::from_xywh(part.x0 - self.box_px.x0, part.y0 - self.box_px.y0, part.width() as u32, part.height() as u32)
                && let Some(piece) = chevron.clone_rect(rect)
            {
                let paint = PixmapPaint { opacity: self.opacity(), ..PixmapPaint::default() };
                canvas.draw_pixmap(part.x0, part.y0, piece.as_ref(), &paint, Transform::identity(), None);
            }
        }
        if self.open {
            let part = self.underline.intersect(area);
            if !part.is_empty()
                && let Some(rect) = SkRect::from_ltrb(part.x0 as f32, part.y0 as f32, part.x1 as f32, part.y1 as f32)
            {
                let Rgb(r, g, b) = UNDERLINE;
                let mut paint = Paint::default();
                paint.set_color_rgba8(r, g, b, 255);
                paint.anti_alias = false;
                let path = PathBuilder::from_rect(rect);
                canvas.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }
}

/// One inline view of a record owned by the tray host. It never opens a bus connection.
/// The theme icon of the indicator's application, drawn at the indicator's own device size.
pub struct ThemeArt {
    pub name: String,
    pub picture: Pixmap,
}

pub struct InlineSni {
    id: String,
    bounds: IRect,
    dpr: f64,
    data: Option<ItemData>,
    image: Option<Pixmap>,
    /// the application's theme icon: what its record shows when it names that icon
    art: Option<ThemeArt>,
    /// the same icon faded: the application does not run
    off: Option<Pixmap>,
    lit: bool,
}

impl InlineSni {
    pub fn new(id: String, picture: Rect, dpr: f64, data: Option<&ItemData>, art: Option<ThemeArt>) -> Self {
        let bounds = IRect::covering(picture.x, picture.y, picture.w, picture.h, dpr);
        let off = art.as_ref().map(|art| crate::render::vector::fade(&art.picture, 0.50));
        let mut item = Self { id, bounds, dpr, data: None, image: None, art, off, lit: false };
        item.update(data);
        item
    }

    pub fn update(&mut self, data: Option<&ItemData>) -> Option<IRect> {
        let data = data.filter(|d| d.id == self.id);
        let changed = self.data.as_ref().map(|d| (d.shown_icon(), &d.overlay)) != data.map(|d| (d.shown_icon(), &d.overlay));
        if changed {
            let px = self.bounds.height().max(0) as u32;
            self.image = data.and_then(|d| {
                let set = d.shown_icon();
                // the file the tray's worker found is for the popup's size, smaller than this place: the theme icon of the
                // application itself is the picture already made for it
                match self.art.as_ref().filter(|art| art.name == set.name && d.theme_path.is_empty()) {
                    Some(art) => Some(icon::with_overlay(art.picture.clone(), &d.overlay, px, self.dpr)),
                    None => icon::render_with_overlay(set, &d.overlay, px, self.dpr),
                }
            });
        }
        self.data = data.cloned();
        changed.then_some(self.bounds)
    }

    /// The record's `Title` as text (it is shown in the tooltip); `None` when it says nothing.
    pub fn title(&self) -> Option<String> {
        self.data.as_ref().map(|d| markup::lines(&d.title)).filter(|t| !t.is_empty())
    }

    pub fn running(&self) -> bool { self.data.is_some() }
}

impl Item for InlineSni {
    fn kind(&self) -> &str { "sni" }
    fn bounds(&self) -> IRect { self.bounds }
    fn rects(&self) -> Vec<(&'static str, IRect)> { vec![("sni", self.bounds)] }
    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        if self.lit == lit { None } else { self.lit = lit; Some(self.bounds) }
    }
    fn tooltip(&self, _now: f64) -> Option<String> { self.title() }
    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        let Some(image) = self.image.as_ref().or(self.off.as_ref()) else { return };
        let area = self.bounds.intersect(clip.clip_to((canvas.width(), canvas.height())));
        if area.is_empty() { return; }
        let Ok(w) = u32::try_from(area.width()) else { return };
        let Ok(h) = u32::try_from(area.height()) else { return };
        let Some(rect) = tiny_skia::IntRect::from_xywh(area.x0 - self.bounds.x0, area.y0 - self.bounds.y0, w, h) else { return };
        let Some(piece) = image.clone_rect(rect) else { return };
        let paint = PixmapPaint { opacity: if self.lit { 1.0 } else { IDLE_OPACITY }, ..PixmapPaint::default() };
        canvas.draw_pixmap(area.x0, area.y0, piece.as_ref(), &paint, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, service: &str) -> TrayEntry {
        TrayEntry { id: id.into(), service: service.into(), title: id.into() }
    }

    fn rects() -> layout::TrayButtonRects {
        layout::TrayButtonRects {
            slot: Rect { x: 57.0, y: 4.0, w: 39.0, h: 39.0 },
            picture: Rect { x: 57.0, y: 4.0, w: 48.0 / 1.4, h: 48.0 / 1.4 },
        }
    }

    fn button() -> TrayButton {
        TrayButton::new(rects(), 1.4, Rgb(0xc6, 0xd0, 0xd9))
    }

    // parity: PJS-006 (known ids never reach the model)
    #[test]
    fn known_hidden_ids_never_enter_and_a_rename_to_one_removes() {
        let mut m = TrayModel::new();
        for id in HIDDEN_IDS {
            assert!(!m.apply(TrayEvent::Added(entry(id, &format!(":1.{id}/SNI")))), "{id}");
        }
        assert!(m.is_empty());
        assert!(m.apply(TrayEvent::Added(entry("Steam", ":1.7/SNI"))));
        assert!(m.apply(TrayEvent::Changed(entry("zoom", ":1.7/SNI"))), "renamed to a hidden id: leaves");
        assert!(m.is_empty());
    }

    #[test]
    fn first_seen_order_survives_changes_and_removals() {
        let mut m = TrayModel::new();
        for (id, s) in [("a", ":1.1"), ("b", ":1.2"), ("c", ":1.3")] {
            assert!(m.apply(TrayEvent::Added(entry(id, s))));
        }
        assert!(!m.apply(TrayEvent::Added(entry("a", ":1.1"))), "same data again: no change");
        let mut b2 = entry("b", ":1.2");
        b2.title = "B!".into();
        assert!(m.apply(TrayEvent::Changed(b2)));
        assert!(m.apply(TrayEvent::Removed(":1.1".into())));
        assert!(!m.apply(TrayEvent::Removed(":1.1".into())));
        let ids: Vec<&str> = m.entries().iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["b", "c"]);
        assert_eq!(m.entries()[0].title, "B!");
    }

    #[test]
    fn empty_tray_has_no_hit_area_and_does_not_open() {
        let mut b = button();
        assert_eq!(b.hit(), None);
        assert_eq!(b.set_open(true), None);
        assert!(!b.is_open());
        let ch = b.apply(TrayEvent::Added(entry("Steam", ":1.7")));
        assert_eq!(ch.damage, Some(b.bounds()));
        assert_eq!(b.hit(), Some(TrayHit { id: "tray", rect: rects().slot }));
    }

    #[test]
    fn only_empty_to_non_empty_changes_the_picture_and_the_last_icon_closes_the_popup() {
        let mut b = button();
        b.apply(TrayEvent::Added(entry("a", ":1.1")));
        assert_eq!(b.apply(TrayEvent::Added(entry("b", ":1.2"))), TrayChange::default(), "second icon: same picture");
        assert_eq!(b.set_open(true), Some(b.bounds()));
        assert_eq!(b.apply(TrayEvent::Removed(":1.1".into())), TrayChange::default());
        let last = b.apply(TrayEvent::Removed(":1.2".into()));
        assert_eq!(last, TrayChange { damage: Some(b.bounds()), close_popup: true });
        assert!(!b.is_open() && !b.is_visible());
    }

    #[test]
    fn dim_lit_rule_and_no_damage_without_a_change() {
        let mut b = button();
        b.apply(TrayEvent::Added(entry("a", ":1.1")));
        assert_eq!(b.opacity(), IDLE_OPACITY);
        assert!(b.set_lit(true).is_some());
        assert_eq!(b.set_lit(true), None);
        assert_eq!(b.opacity(), 1.0);
        assert!(b.set_lit(false).is_some());
        b.set_open(true);
        assert_eq!(b.opacity(), 1.0, "open lights it");
    }

    #[test]
    fn device_boxes_follow_the_mockups_rounding() {
        let b = button();
        // mockup (2880 px wide): box x 80 w 48, slot bottom 60; the underline is the bar's last rows 62..66, under the slot
        assert_eq!(b.picture_px(), IRect::new(80, 6, 128, 54));
        assert_eq!(b.underline_px(), IRect::new(80, 62, 128, 66));
        assert!(b.bounds().contains(&b.picture_px()) && b.bounds().contains(&b.underline_px()));
        let one = TrayButton::new(rects(), 1.0, Rgb(1, 2, 3));
        assert_eq!(one.picture_px(), IRect::new(57, 4, 91, 38));
    }

    #[test]
    fn static_paint_rasterises_once_and_empty_draws_nothing() {
        let mut b = button();
        let mut layer = Pixmap::new(300, 70).expect("layer");
        b.paint_static(&mut StaticCx { layer: &mut layer, dpr: 1.4, text: None });
        assert_eq!(b.static_paints(), 1);
        let mut canvas = Pixmap::new(300, 70).expect("canvas");
        b.paint_dynamic(&mut canvas, IRect::full((300, 70)));
        assert!(canvas.pixels().iter().all(|p| p.alpha() == 0), "empty: not a pixel");
        b.apply(TrayEvent::Added(entry("a", ":1.1")));
        b.paint_dynamic(&mut canvas, IRect::full((300, 70)));
        assert!(canvas.pixels().iter().any(|p| p.alpha() > 0));
        assert_eq!(b.static_paints(), 1, "painting a state never rasterises again");
    }

    #[test]
    fn pinned_id_is_inline_only_and_does_not_light_the_chevron() {
        let mut b = button();
        b.set_pinned(&["org.example.Item".into()]);
        b.apply(TrayEvent::Added(entry("org.example.Item", ":1.2/SNI")));
        assert!(b.model().is_empty());
        assert_eq!(b.hit(), None);
        b.apply(TrayEvent::Added(entry("Steam", ":1.3/SNI")));
        assert_eq!(b.model().entries().len(), 1);
        assert_eq!(b.model().entries()[0].id, "Steam");
    }

    #[test]
    fn of_two_items_with_a_pinned_id_the_same_one_leaves_the_grid_in_any_order_of_arrival() {
        let services = |m: &TrayModel| m.entries().iter().map(|e| e.service.clone()).collect::<Vec<_>>();
        for order in [[":1.1", ":1.2"], [":1.2", ":1.1"]] {
            let mut m = TrayModel::new();
            m.set_pinned(&["chrome_status_icon_1".into()]);
            for service in order {
                m.apply(TrayEvent::Added(entry("chrome_status_icon_1", service)));
            }
            assert_eq!(services(&m), [":1.2"], "{order:?}");
            // the one on the bar leaves: the other one takes its place and leaves the grid
            assert!(m.apply(TrayEvent::Removed(":1.1".into())), "{order:?}");
            assert!(m.is_empty(), "{order:?}");
        }
    }

    /// What is pinned and unpinned again returns to its old place: the order is the one the items appeared in.
    #[test]
    fn pinning_keeps_the_order_items_appeared_in() {
        let mut m = TrayModel::new();
        for (i, id) in ["a", "b", "c", "d", "e"].iter().enumerate() { m.apply(TrayEvent::Added(entry(id, &format!(":1.{i}")))); }
        let ids = |m: &TrayModel| m.entries().iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        m.set_pinned(&["b".into(), "d".into()]);
        assert_eq!(ids(&m), ["a", "c", "e"]);
        m.set_pinned(&["a".into()]);
        assert_eq!(ids(&m), ["b", "c", "d", "e"]);
        assert!(!m.apply(TrayEvent::Changed(TrayEntry { title: "new".into(), ..entry("a", ":1.0") })), "a pinned item's news changes no cell");
        m.set_pinned(&[]);
        assert_eq!(ids(&m), ["a", "b", "c", "d", "e"]);
        assert_eq!(m.entries()[0].title, "new");
    }

    #[test]
    fn changing_an_inline_icon_damages_only_its_picture() {
        use crate::tray::IconSet;
        let picture = Rect { x: 100.0, y: 10.0, w: 37.0 / 1.4, h: 37.0 / 1.4 };
        let mut first = ItemData { id: "example.pin".into(), title: "Example".into(), ..ItemData::default() };
        first.icon = IconSet { name: "first".into(), ..IconSet::default() };
        let mut view = InlineSni::new("example.pin".into(), picture, 1.4, Some(&first), None);
        assert_eq!(view.update(Some(&first)), None);
        let mut second = first.clone();
        second.icon.name = "second".into();
        assert_eq!(view.update(Some(&second)), Some(view.bounds()));
        assert_eq!(view.title().as_deref(), Some("Example"));
    }

    #[test]
    fn application_indicator_fades_theme_art_until_its_live_sni_icon_arrives() {
        use crate::tray::{Argb, IconSet};
        let picture = Rect { x: 100.0, y: 10.0, w: 37.0, h: 37.0 };
        let mut theme = Pixmap::new(37, 37).expect("theme icon");
        theme.fill(Color::from_rgba8(20, 100, 220, 255));
        let off = crate::render::vector::fade(&theme, 0.50);
        let art = ThemeArt { name: "example".into(), picture: theme.clone() };
        let mut view = InlineSni::new("example.pin".into(), picture, 1.0, None, Some(art));
        assert!(!view.running());
        assert_eq!(view.bounds.height(), 37);
        assert_eq!(view.off.as_ref().expect("off art").data(), off.data());
        let live = ItemData {
            id: "example.pin".into(),
            icon: IconSet { pixmaps: vec![Argb { w: 1, h: 1, data: vec![255, 255, 0, 0] }], ..IconSet::default() },
            ..ItemData::default()
        };
        assert_eq!(view.update(Some(&live)), Some(view.bounds()));
        assert!(view.running());
        assert!(view.image.is_some());
        // running and naming its theme icon: the very picture of the application that does not run, not faded
        let named = ItemData { icon: IconSet { name: "example".into(), ..IconSet::default() }, ..live.clone() };
        view.update(Some(&named));
        assert_eq!(view.image.as_ref().expect("theme art").data(), theme.data());
        // an icon of that name in the item's own folder is another picture
        view.update(Some(&live));
        view.update(Some(&ItemData { theme_path: "/nonexistent".into(), ..named }));
        assert!(view.image.is_none());
        assert_eq!(view.update(None), Some(view.bounds()));
        assert!(!view.running());
    }

    #[test]
    fn an_inline_title_is_shown_without_its_markup() {
        let data = |title: &str| ItemData { key: "k".into(), id: "example.pin".into(), title: title.into(), ..ItemData::default() };
        let mut view = InlineSni::new("example.pin".into(), rects().picture, 1.0, Some(&data("<b>Mail</b> &amp; more")), None);
        assert_eq!(view.tooltip(0.0).as_deref(), Some("Mail & more"));
        view.update(Some(&data("<b></b>")));
        assert_eq!(view.tooltip(0.0), None);
    }
}
