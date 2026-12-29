//! The scene of one panel: the laid-out items, the static layer, and the two ways to repaint (everything, or one rectangle).
//!
//! Invariant (tested): painting only the damage after every tick gives the same picture as painting everything at that moment.

use std::cell::{RefCell, RefMut};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tiny_skia::{Color, Paint, Pixmap, Transform};

use super::clock::{ClockItem, Placed};
use crate::render::vector::gpu::View;
use super::strip::{StripItem, StripModel};
use super::tray::{chosen_item, InlineSni, ThemeArt, TrayButton, TrayChange, TrayEvent};
use crate::tray::ItemData;
use super::live::{Dynamic, Feed, Live};
use super::{Item, Placeholder, StaticCx};
use crate::data::fire::FireIndex;
use crate::layout::{self, Params, Slot, SlotKind, TrayWidths};
use crate::render::frame::{copy_rect, Damage, IRect};
use crate::render::text::TextEngine;
use crate::settings::pyvalue::{self, Value};
use crate::settings::{self, Config, DesktopDirs, EffItem, Env, SystemFcMatch};
use crate::theme::{Palette, Rgb};
use crate::wayland::input::{Area, HitTable};

/// The colour Plasma drew under an open popup (`main.qml:526-533`, measured in the bench).
pub const UNDERLINE_COLOUR: Rgb = Rgb(0x39, 0xa3, 0xda);
/// Height of the underline in reference px (`4 / referencePxPerLogicalPx` logical).
const UNDERLINE_REF_PX: f64 = 4.0;

/// The fire the strip animates: the directory `/org/sky/Genmon/fire` names (default `~/.local/share/sky-desktop/fire`) and its
/// parsed `index.json`.
#[derive(Clone, Debug, Default)]
pub struct FireAssets {
    pub dir: PathBuf,
    pub index: FireIndex,
}

/// Everything the scenes of all panels share: the effective items of `panel.json`, colours, fonts, the fire, the test hooks.
pub struct SceneInputs {
    pub items: Vec<EffItem>,
    pub palette: Palette,
    pub text: Option<TextEngine>,
    pub fire: FireAssets,
    /// `SKY_FIXED_TIME`: the time every clock shows
    pub fixed_time: Option<f64>,
    /// Stage 2: the resources of the data items and the last fact of every data source
    pub live: Live,
    /// Step 3.2: the connector name of the output the scene about to be built is for (the dock's model is per output); set by the caller
    pub build_output: Option<String>,
}

impl SceneInputs {
    /// The displayed time: the fixed test time, else the wall clock.
    pub fn now(&self) -> f64 {
        self.fixed_time.unwrap_or_else(wall_seconds)
    }
}

/// The tray applications that have their own icon on the bar now: they, and only they, are not in the hidden tray.
pub fn inline_ids(items: &[EffItem]) -> Vec<String> {
    items.iter().filter(|i| i.visible).filter_map(|i| i.sni_id.clone()).collect()
}

/// The panel's faces: Diablo and Diablo Cyr from `$SKY_FONT_DIR` or `~/.local/share/fonts` (where `tools/desktop.py` installs them).
pub fn load_text_engine(env: &dyn Fn(&str) -> Option<String>) -> Result<TextEngine, String> {
    let dir = env("SKY_FONT_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| env("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".local/share/fonts")))
        .ok_or("neither SKY_FONT_DIR nor HOME is set")?;
    let (diablo, cyr) = (dir.join("Diablo.ttf"), dir.join("DiabloCyr.ttf"));
    // the phone state of the wifi item draws a Nerd Font glyph (ITM-005 fallback `Text`, LAY-009)
    let nerd = Path::new(super::sysicons::FONT);
    let mut files: Vec<&Path> = vec![diablo.as_path(), cyr.as_path()];
    if nerd.is_file() {
        files.push(nerd);
    }
    TextEngine::new(&files).map_err(|e| format!("fonts in {}: {e}", dir.display()))
}

/// Seconds since the epoch (the wall clock, `CLOCK_REALTIME`).
pub fn wall_seconds() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// The effective rows of the panel (`sky-panel-effective`): `panel.json` of the config dir through the loader of step 1.3a;
/// a file that fails any rule gives the built-in panel, as the original's `load()` does.
pub fn load_items(env: &dyn Fn(&str) -> Option<String>, theme_text: &str) -> Vec<EffItem> {
    let fc = SystemFcMatch;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let loader_env = Env { fc: &fc, cwd };
    let panel = settings::default_config_path(env);
    if let Some(why) = settings::unusable(&panel, &loader_env) {
        // the start is where the file enters: the built-in panel is shown and the reason is in the journal
        crate::log::error("panel-json-built-in", &[("file", &panel.display().to_string()), ("why", &why)]);
    }
    let cfg = settings::load_file(&panel, &loader_env);
    let theme = pyvalue::parse(theme_text).unwrap_or(Value::Object(Vec::new()));
    let desktop = DesktopDirs::from_env(env);
    match settings::effective(&cfg, &theme, &desktop) {
        Ok(rows) => rows,
        // a theme that lacks a token the look rules need: the built-in panel with the same theme, else nothing to show
        Err(_) => settings::effective(&Config::defaults(), &theme, &desktop).unwrap_or_default(),
    }
}

/// Device rectangle of everything a slot may paint (slot, picture, glyph, cells).
fn slot_bounds(slot: &Slot, dpr: f64, size: (u32, u32)) -> IRect {
    let cover = |r: &layout::Rect| IRect::covering(r.x, r.y, r.w, r.h, dpr);
    let mut b = cover(&slot.rect);
    for r in slot.picture.iter().chain(slot.glyph.iter()).chain(slot.cells.iter()) {
        b = b.union(cover(r));
    }
    b.clip_to(size)
}

/// The hidden-tray button in the item list: the scene keeps the other end of the `Rc` as the typed handle of the SNI host (4.1).
struct TrayItem(Rc<RefCell<TrayButton>>);

impl Item for TrayItem {
    fn kind(&self) -> &str {
        "tray"
    }
    fn bounds(&self) -> IRect {
        self.0.borrow().bounds()
    }
    fn paint_static(&mut self, cx: &mut StaticCx<'_>) {
        self.0.borrow_mut().paint_static(cx);
    }
    fn rects(&self) -> Vec<(&'static str, IRect)> {
        self.0.borrow().rects()
    }
    fn static_paints(&self) -> u32 {
        self.0.borrow().static_paints()
    }
    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) {
        self.0.borrow_mut().paint_dynamic(canvas, clip);
    }
    fn set_lit(&mut self, lit: bool) -> Option<IRect> {
        self.0.borrow_mut().set_lit(lit)
    }
}

/// The tray button's place in the scene: its typed handle and where its area goes in the hit table.
struct TrayHandle {
    button: Rc<RefCell<TrayButton>>,
    /// index of its item in `Scene::items`
    item: usize,
}

struct SniItem(Rc<RefCell<InlineSni>>);

impl Item for SniItem {
    fn kind(&self) -> &str { "sni" }
    fn bounds(&self) -> IRect { self.0.borrow().bounds() }
    fn rects(&self) -> Vec<(&'static str, IRect)> { self.0.borrow().rects() }
    fn paint_dynamic(&mut self, canvas: &mut Pixmap, clip: IRect) { self.0.borrow_mut().paint_dynamic(canvas, clip); }
    fn set_lit(&mut self, lit: bool) -> Option<IRect> { self.0.borrow_mut().set_lit(lit) }
    fn tooltip(&self, _now: f64) -> Option<String> { self.0.borrow().title() }
}

pub struct Scene {
    items: Vec<Box<dyn Item>>,
    base: Pixmap,
    size: (u32, u32),
    dpr: f64,
    /// Step 1.5: what a click can hit (from the layout) and the item whose popup underline is shown (an area of `hits`).
    hits: HitTable,
    underline: Option<usize>,
    /// the layout's areas without the tray's (it exists only while the tray has icons)
    layout_hits: HitTable,
    tray: Option<TrayHandle>,
    sni: Option<Rc<RefCell<InlineSni>>>,
    /// the data-driven layout inputs this scene was laid out with (a change of them lays the panel out again)
    dynamic: Dynamic,
}

impl Scene {
    /// Lay out the panel for a window of `logical` size drawn at `dpr` into a picture of `size` device px, and draw the static
    /// layer. `None` when the picture cannot be allocated.
    pub fn build(inputs: &mut SceneInputs, logical: (u32, u32), size: (u32, u32), dpr: f64) -> Option<Scene> {
        Self::build_with_sni(inputs, logical, size, dpr, &HashMap::new())
    }

    pub fn build_with_sni(inputs: &mut SceneInputs, logical: (u32, u32), size: (u32, u32), dpr: f64, sni_items: &HashMap<String, ItemData>) -> Option<Scene> {
        let selected = inputs.items.iter().find(|i| i.kind == "sni" && i.visible).and_then(|i| i.sni_id.as_deref());
        let selected_data = selected.and_then(|id| chosen_item(sni_items, id));
        let active_items: Vec<_> = inputs.items.iter().filter(|i| i.kind != "sni" || i.app.is_some() || selected_data.is_some()).cloned().collect();
        let dock_scale = inputs.items.iter().find(|i| i.kind == "dock").map_or(1.0, |i| i.scale);
        let dock_settings = super::dock::Settings::for_items(dock_scale, &inputs.items);
        let dock_icon_size = dock_settings.icon_size();
        let naturals = inputs.live.naturals(&inputs.items, inputs.now());
        let pic = |key: &str| if key == "sni" { Some(layout::Picture { w: dock_icon_size * layout::REF, h: dock_icon_size * layout::REF, svg: false }) } else { Live::picture_of(&naturals, key) };
        let phone_width = inputs.live.fallback_width("wifi", &mut inputs.text, dpr);
        // the own command items that show text: the text's implicit width
        let command_widths = inputs.live.command_widths(&inputs.items, dpr);
        let no_text = |key: &str| if key == "wifi" { phone_width } else { command_widths.get(key).copied().unwrap_or(0.0) };
        // the stock battery tray is as wide as the other two when it has its icon (a battery exists); TrayWidths::default() is the
        // machine without one
        let mut trays = TrayWidths::default();
        if inputs.live.dynamic().battery_present {
            trays.battery = trays.network;
        }
        let params = Params {
            window_width: f64::from(logical.0),
            trays,
            no_trays: false,
            // the dock's icon row: the shown slots of this output's dock model; seven (the 0.5 oracle) before it answered
            dock_row: inputs.live.dock_row(inputs.build_output.as_deref(), &dock_settings),
            picture: &pic,
            fallback_width: &no_text,
            strip_cells: inputs.live.dynamic().strip_cells,
            sni_icon_size: dock_icon_size,
        };
        let laid = layout::layout(&active_items, &params);
        let mut items: Vec<Box<dyn Item>> = Vec::new();
        let mut tray: Option<TrayHandle> = None;
        let mut sni = None;
        let tray_rects = laid.tray_button();
        for slot in &laid.slots {
            let SlotKind::Item(kind) = &slot.kind else { continue };
            let scale = inputs.items.iter().find(|i| i.key == slot.key).map_or(1.0, |i| i.scale);
            let item: Box<dyn Item> = match (kind.as_str(), slot.picture, tray_rects) {
                ("workspace", ..) => {
                    let model = StripModel::placeholder(slot.cells.len());
                    let mut strip = StripItem::new(slot.cells.clone(), scale, dpr, size, inputs.palette, model);
                    strip.set_fire(&inputs.fire, dpr);
                    Box::new(strip)
                }
                ("kickoff", _, Some(rects)) => {
                    let button = Rc::new(RefCell::new(TrayButton::new(rects, dpr, inputs.palette.text)));
                    let pinned = inline_ids(&inputs.items);
                    button.borrow_mut().set_pinned(&pinned);
                    tray = Some(TrayHandle { button: Rc::clone(&button), item: items.len() });
                    Box::new(TrayItem(button))
                }
                ("sni", Some(picture), _) => {
                    let entry = inputs.items.iter().find(|i| i.key == slot.key);
                    // drawn at the very size of its place: painting does not scale it
                    let side = IRect::covering(picture.x, picture.y, picture.w, picture.h, dpr).height().max(0) as u32;
                    let art = entry.and_then(|i| i.icon.as_deref().or(i.app.as_deref()))
                        .and_then(|name| Some(ThemeArt { name: name.to_string(), picture: inputs.live.application_icon(name, side)? }));
                    let view = Rc::new(RefCell::new(InlineSni::new(selected.unwrap_or_default().to_string(), picture, dpr, selected_data, art)));
                    sni = Some(Rc::clone(&view));
                    Box::new(SniItem(view))
                }
                // step 2.1a: apple, power, launcher (the glyph rectangle), command (picture or the slot for its text) and gap
                ("dock", ..) => {
                    let made = inputs.live.make_dock(&slot.rect, dock_settings.clone(), View::window(logical, size), dpr, size, inputs.build_output.as_deref());
                    made.unwrap_or_else(|| Box::new(Placeholder::new("dock", slot_bounds(slot, dpr, size))))
                }
                (k @ ("apple" | "power" | "launcher" | "command" | "gap"), picture, _) => {
                    let rect = picture.or(slot.glyph).unwrap_or(slot.rect);
                    let eff = inputs.items.iter().find(|i| i.key == slot.key);
                    let made = eff.and_then(|e| inputs.live.make_own_item(e, Placed::in_slot(&slot.rect, rect, View::window(logical, size)), &slot.rect, dpr));
                    made.unwrap_or_else(|| Box::new(Placeholder::new(k, slot_bounds(slot, dpr, size))))
                }
                (k, picture, _) => {
                    // an item without a picture draws nothing, except the wifi item in the phone state (its glyph is text; until the
                    // glyph can be measured the item keeps the slot)
                    let rect = picture.or(slot.glyph).or_else(|| (k == "wifi").then_some(slot.rect));
                    let made = rect.and_then(|r| inputs.live.make_item(k, Placed::in_slot(&slot.rect, r, View::window(logical, size)), dpr, scale));
                    match (made, k, picture) {
                        (Some(i), ..) => i,
                        // a bare scene (no resources loaded, unit tests) still has the step 1.4 clock
                        (None, "clock", Some(p)) => Box::new(ClockItem::new(p, dpr, inputs.palette.text)),
                        _ => Box::new(Placeholder::new(k, slot_bounds(slot, dpr, size))),
                    }
                }
            };
            items.push(item);
        }
        // the facts the sources already delivered: the new items start from them (before the static layer, the phone glyph needs it)
        let now_ms = (inputs.now() * 1000.0) as i64;
        for feed in inputs.live.replay() {
            for item in &mut items {
                item.feed(&feed, now_ms);
            }
        }
        let mut base = Pixmap::new(size.0, size.1)?;
        let Rgb(r, g, b) = inputs.palette.background;
        base.fill(Color::from_rgba8(r, g, b, 255));
        for item in &mut items {
            let mut cx = StaticCx { layer: &mut base, dpr, text: inputs.text.as_mut() };
            item.paint_static(&mut cx);
        }
        let mut layout_hits = HitTable::from_layout(&laid.slots);
        layout_hits.set_dock_rows(&inputs.live.dock_slots(inputs.build_output.as_deref(), &inputs.items));
        let dynamic = inputs.live.dynamic();
        let mut scene = Scene { items, base, size, dpr, hits: HitTable::default(), underline: None, layout_hits, tray, sni, dynamic };
        scene.hits = scene.hits_with_tray();
        Some(scene)
    }

    /// The layout's areas plus the tray's while it has icons (`TrayButton::hit()`; the kickoff slot itself is not ours, see
    /// `HitTable::from_layout`). The tray draws its own underline (its box, `TrayButton::set_open`), so its area has none here.
    fn hits_with_tray(&self) -> HitTable {
        let mut table = self.layout_hits.clone();
        if let Some(t) = &self.tray
            && let Some(hit) = t.button.borrow().hit()
        {
            let at = table.areas.iter().position(|a| a.item > t.item).unwrap_or(table.areas.len());
            table.areas.insert(at, Area { key: hit.id.to_string(), kind: "tray".to_string(), item: t.item, rect: hit.rect, slot: hit.rect, underline: None, anchor_x: None, owner: None });
        }
        table
    }

    /// The typed handle of the hidden-tray button (`None` when the layout has no kickoff slot): step 4.1 feeds `TrayModel` through
    /// it. After a change of `TrayButton::hit()` call [`Scene::tray_hits_changed`] (`tray_apply` does both).
    pub fn tray_mut(&self) -> Option<RefMut<'_, TrayButton>> {
        self.tray.as_ref().map(|t| t.button.borrow_mut())
    }

    /// One host event for the tray: the button changes, the hit table follows (an empty tray has no area, a non-empty one has).
    /// The caller gives the new table to `Interaction::replace_table` when `hit_table_changed` is true.
    pub fn tray_apply(&mut self, event: TrayEvent) -> (TrayChange, bool) {
        let Some(t) = &self.tray else { return (TrayChange::default(), false) };
        let change = t.button.borrow_mut().apply(event);
        let changed = self.tray_hits_changed();
        (change, changed)
    }

    /// The rows that stand in the dock's slots now (`Live::dock_slots`). True when the hit table changed; the caller gives it to
    /// `Interaction::replace_table`.
    pub fn dock_rows_changed(&mut self, rows: &[String]) -> bool {
        if !self.layout_hits.set_dock_rows(rows) {
            return false;
        }
        self.hits = self.hits_with_tray();
        true
    }

    pub fn sni_present(&self) -> bool { self.sni.is_some() }

    pub fn sni_update(&mut self, data: Option<&ItemData>) -> Option<IRect> {
        self.sni.as_ref()?.borrow_mut().update(data)
    }

    /// Rebuild the hit table from the tray's present state; the popup underline index is carried by key. True when it changed.
    pub fn tray_hits_changed(&mut self) -> bool {
        let table = self.hits_with_tray();
        if table == self.hits {
            return false;
        }
        let key = self.underline.and_then(|u| self.hits.areas.get(u)).map(|a| a.key.clone());
        self.underline = key.and_then(|k| table.areas.iter().position(|a| a.key == k));
        self.hits = table;
        true
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn dpr(&self) -> f64 {
        self.dpr
    }

    /// `name=x0,y0,x1,y1` for every reported rectangle of every item (the `scene` log line).
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        for (name, r) in self.items.iter().flat_map(|i| i.rects()) {
            parts.push(format!("{name}={},{},{},{}", r.x0, r.y0, r.x1, r.y1));
        }
        parts.join(" ")
    }

    pub fn kinds(&self) -> Vec<&str> {
        self.items.iter().map(|i| i.kind()).collect()
    }

    /// Everything: the static layer, then every item's dynamic part. The clocks are brought to `now` first, so the picture is the
    /// one a tick at `now` would give.
    pub fn paint_all(&mut self, canvas: &mut Pixmap, now: f64) {
        for item in &mut self.items {
            item.on_second(now);
        }
        self.paint_rect(canvas, IRect::full(self.size));
    }

    /// One rectangle: the static layer there, then the dynamic part of every item that reaches into it, then the popup underline.
    pub fn paint_rect(&mut self, canvas: &mut Pixmap, rect: IRect) {
        let rect = rect.clip_to(self.size);
        if rect.is_empty() {
            return;
        }
        copy_rect(canvas, &self.base, rect);
        for item in &mut self.items {
            if !item.bounds().intersect(rect).is_empty() {
                item.paint_dynamic(canvas, rect);
            }
        }
        if let Some(u) = self.underline_rect().map(|u| u.intersect(rect)).filter(|u| !u.is_empty()) {
            let Rgb(r, g, b) = UNDERLINE_COLOUR;
            let mut paint = Paint::default();
            paint.set_color_rgba8(r, g, b, 255);
            if let Some(fill) = tiny_skia::Rect::from_ltrb(u.x0 as f32, u.y0 as f32, u.x1 as f32, u.y1 as f32) {
                canvas.fill_rect(fill, &paint, Transform::identity(), None);
            }
        }
    }

    /// The hit-test table of this layout.
    pub fn hit_table(&self) -> &HitTable {
        &self.hits
    }

    /// The device rectangle of the underline: the width of the item's drawn picture, `4 / 1.4` logical px high, at the bottom edge of
    /// the bar, under the slot (owner 25.12: at the bottom of the slot, where Plasma had it, it lay over the foot of a picture as high
    /// as the slot; the strip between the slot and the menu is free), edges rounded to the nearest device pixel (a non-antialiased
    /// rectangle covers the pixels whose centre is inside).
    fn underline_rect(&self) -> Option<IRect> {
        let u = self.hits.areas.get(self.underline?)?.underline?;
        let bottom = f64::from(crate::geometry::HEIGHT);
        let top = bottom - UNDERLINE_REF_PX / layout::REF;
        let px = |v: f64| (v * self.dpr).round() as i32;
        Some(IRect::new(px(u.x), px(top), px(u.x + u.w), px(bottom)).clip_to(self.size))
    }

    /// The light of an item changed (an area of the hit table): the rectangle that looks different now.
    pub fn set_lit(&mut self, area: usize, on: bool) -> Option<IRect> {
        let a = self.hits.areas.get(area)?;
        let item = a.item;
        // a cell of the workspace strip lights alone (`HoverHandler` per cell, step 3.5): its key is `cell-<n>`
        if a.kind == "cell" || a.kind == "dock-slot" {
            let cell = a.key.rsplit('-').next().and_then(|n| n.parse::<usize>().ok())?.checked_sub(1)?;
            return self.items.get_mut(item)?.set_lit_cell(cell, on);
        }
        self.items.get_mut(item)?.set_lit(on)
    }

    /// The pointer came over an area of the hit table or left it: the rectangle that looks different now.
    pub fn set_hover(&mut self, area: usize, on: bool) -> Option<IRect> {
        let item = self.hits.areas.get(area)?.item;
        self.items.get_mut(item)?.set_hover(on)
    }

    /// Step 3.5: the connector name of this scene's output reaches the items that look themselves up by it (the strip).
    pub fn set_output(&mut self, name: Option<&str>) -> Damage {
        let mut damage = Damage::new();
        for item in &mut self.items {
            if let Some(r) = item.set_output(name) {
                damage.add(r);
            }
        }
        damage
    }

    /// Step 3.5: items whose static part changed (digits of the strip) draw it again into the static layer; the changed rectangles.
    /// Call before committing any damage that came from a fact or a light change.
    pub fn repaint_static(&mut self, text: Option<&mut TextEngine>) -> Damage {
        let mut text = text;
        let mut damage = Damage::new();
        for item in &mut self.items {
            let mut cx = StaticCx { layer: &mut self.base, dpr: self.dpr, text: text.as_deref_mut() };
            if let Some(r) = item.repaint_static(&mut cx) {
                damage.add(r);
            }
        }
        damage
    }

    /// Step 3.5: the cells of the workspace strip (panel-window logical px), if the scene has one.
    pub fn strip_cells(&self) -> Option<Vec<layout::Rect>> {
        self.items.iter().find_map(|i| i.cells()).map(<[layout::Rect]>::to_vec)
    }

    /// The `<tool>` text of the item of an area (step 2.5a); `None` = no tooltip.
    pub fn tooltip_of(&self, area: usize, now: f64) -> Option<String> {
        let item = self.hits.areas.get(area)?.item;
        self.items.get(item)?.tooltip(now)
    }

    /// The item whose popup underline is shown (an area of the hit table).
    pub fn underline(&self) -> Option<usize> {
        self.underline
    }

    /// The popup underline moved (`None` = no popup): old and new rectangles.
    pub fn set_underline(&mut self, area: Option<usize>) -> Damage {
        if self.underline == area {
            return Damage::new();
        }
        let old = self.underline_rect();
        let old_area = self.underline;
        self.underline = area;
        // the tray's underline is its own (`TrayButton::set_open`), the others' is drawn by `paint_rect`
        let tray = |s: &Scene, a: Option<usize>| a.and_then(|a| s.hits.areas.get(a)).is_some_and(|a| a.kind == "tray");
        let mut damage = Damage::new();
        if let Some(r) = old {
            damage.add(r);
        }
        if let Some(r) = self.underline_rect() {
            damage.add(r);
        }
        for (a, open) in [(old_area, false), (area, true)] {
            if tray(self, a)
                && let Some(t) = &self.tray
                && let Some(r) = t.button.borrow_mut().set_open(open)
            {
                damage.add(r);
            }
        }
        damage
    }

    /// A fact from a data source: the rectangles that changed in the items. A set, not their bounding box: one event that changes
    /// two far-apart items (net: wifi and ping; proc: cpu and memory) must not damage everything between them (P93).
    pub fn feed(&mut self, feed: &Feed, now_ms: i64) -> Damage {
        let mut damage = Damage::new();
        for item in &mut self.items {
            if let Some(r) = item.feed(feed, now_ms) {
                damage.add(r);
            }
        }
        damage
    }

    /// The smallest period (ms) any item wants its own tick at; `None` = no item wants one.
    pub fn tick_period_ms(&self) -> Option<u32> {
        self.items.iter().filter_map(|i| i.tick_period_ms()).min()
    }

    /// The items' own tick (`now_ms` = displayed wall clock): the rectangles that changed (a set, see [`Scene::feed`]).
    pub fn on_tick(&mut self, now_ms: i64) -> Damage {
        let mut damage = Damage::new();
        for item in &mut self.items {
            if let Some(r) = item.on_tick(now_ms) {
                damage.add(r);
            }
        }
        damage
    }

    /// The panel must be laid out again: an item's natural picture changed (the date's width), or the data-driven layout inputs
    /// (`live`: the wifi picture, the layout badge) are not the ones this scene was laid out with.
    pub fn needs_relayout(&self, live: &Live) -> bool {
        self.dynamic != live.dynamic() || self.items.iter().any(|i| i.needs_relayout())
    }

    /// A wall second: the rectangles that changed.
    pub fn on_second(&mut self, unix_secs: f64) -> Damage {
        let mut damage = Damage::new();
        for item in self.items.iter_mut().filter(|i| i.wants_clock()) {
            if let Some(r) = item.on_second(unix_secs) {
                damage.add(r);
            }
        }
        damage
    }

    /// One 60 ms fire step: the rectangles that changed.
    pub fn on_fire_tick(&mut self) -> Damage {
        let mut damage = Damage::new();
        for item in &mut self.items {
            if let Some(r) = item.on_fire_tick() {
                damage.add(r);
            }
        }
        damage
    }

    pub fn wants_clock(&self) -> bool {
        self.items.iter().any(|i| i.wants_clock())
    }

    pub fn fire_running(&self) -> bool {
        self.items.iter().any(|i| i.fire_running())
    }

    pub fn set_fire_visible(&mut self, visible: bool) {
        self.items.iter_mut().for_each(|i| i.set_fire_visible(visible));
    }

    /// New fire index / directory: the rectangles whose pictures may differ now.
    pub fn set_fire(&mut self, assets: &FireAssets) -> Damage {
        let dpr = self.dpr;
        let mut damage = Damage::new();
        for item in &mut self.items {
            if let Some(r) = item.set_fire(assets, dpr) {
                damage.add(r);
            }
        }
        damage
    }

    /// How often the digits were drawn into the static layer (not per tick); test and bench observable.
    pub fn static_paints(&self) -> u32 {
        self.items.iter().map(|i| i.static_paints()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Config;

    const THEME: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/setup/desktop/share/sky-desktop/theme.json");

    struct Scratch(crate::scratch::ScratchDir);
    impl Scratch {
        fn new() -> Scratch { Scratch(crate::scratch::ScratchDir::new("scene")) }
    }

    fn inputs(fire: FireAssets) -> SceneInputs {
        let text = std::fs::read_to_string(THEME).expect("theme");
        let theme = pyvalue::parse(&text).expect("theme json");
        let cfg = Config::defaults();
        let items = settings::effective(&cfg, &theme, &DesktopDirs { dirs: vec![] }).expect("effective");
        let palette = crate::theme::palette_from_json(&text).expect("palette");
        SceneInputs { items, palette, text: None, fire, fixed_time: None, live: Live::default(), build_output: None }
    }

    fn fire_dir() -> (Scratch, FireAssets) {
        let dir = Scratch::new();
        let mut sheet = Pixmap::new(35, 61 * 15).expect("sheet");
        for (i, px) in sheet.pixels_mut().iter_mut().enumerate() {
            *px = tiny_skia::PremultipliedColorU8::from_rgba((i / (35 * 61)) as u8 * 9 + 20, 10, 0, 255).expect("px");
        }
        sheet.save_png(dir.0.join("flame1-digit1.png")).expect("png");
        let mut spin = Pixmap::new(26, 26 * 8).expect("spin");
        spin.fill(tiny_skia::Color::from_rgba8(0, 200, 0, 255));
        spin.save_png(dir.0.join("spin.png")).expect("png");
        let index = FireIndex::parse(
            r#"{"frames":15,"spin":{"size":26},"sheets":{"flame1-digit1.png":{"width":35,"height":61,"above":30,"hole_x":10,"digit_width":10,"digit_height":28}}}"#,
        );
        let assets = FireAssets { dir: dir.0.path().to_path_buf(), index };
        (dir, assets)
    }

    fn build(dpr: f64, fire: FireAssets) -> (Scene, Pixmap) {
        let mut inp = inputs(fire);
        let logical = (2057u32, 47u32);
        let size = ((2057.0 * dpr).ceil() as u32, (47.0 * dpr).ceil() as u32);
        let scene = Scene::build(&mut inp, logical, size, dpr).expect("scene");
        (scene, Pixmap::new(size.0, size.1).expect("canvas"))
    }

    // every map has an order of its own, so several maps of several items are tried
    #[test]
    fn of_several_items_with_one_id_the_bar_shows_the_one_that_came_to_the_bus_first() {
        let (_d, fire) = fire_dir();
        let mut inp = inputs(fire);
        inp.items.iter_mut().find(|i| i.kind == "sni").expect("sni item").sni_id = Some("org.example.Item".into());
        for _ in 0..8 {
            // the numbers of the connections go from two digits to three: as texts, `:1.100` would be before `:1.97`
            let records: HashMap<String, ItemData> = (97..=104)
                .map(|n| ItemData { key: format!(":1.{n}/SNI"), id: "org.example.Item".into(), title: format!("copy {n}"), ..ItemData::default() })
                .map(|d| (d.key.clone(), d))
                .collect();
            let scene = Scene::build_with_sni(&mut inp, (2057, 47), (2880, 66), 1.4, &records).expect("scene");
            let at = scene.hit_table().areas.iter().position(|a| a.kind == "sni").expect("inline area");
            assert_eq!(scene.tooltip_of(at, 0.0).as_deref(), Some("copy 97"));
        }
    }

    #[test]
    fn application_sni_uses_the_dock_icon_size_and_keeps_its_slot() {
        let (_d, fire) = fire_dir();
        let mut inp = inputs(fire);
        let sni = inp.items.iter_mut().find(|i| i.kind == "sni").expect("sni item");
        sni.sni_id = Some("org.example.Item".into());
        sni.app = Some("org.example.Item".into());
        let (logical, size) = ((2057, 47), (2880, 66));
        let empty = Scene::build_with_sni(&mut inp, logical, size, 1.4, &HashMap::new()).expect("scene");
        assert!(empty.sni_present());
        let empty_sni = empty.hit_table().areas.iter().find(|a| a.kind == "sni").expect("pinned area");
        let dock_size = crate::items::dock::Settings::new(1.0).icon_size();
        let art = empty.sni.as_ref().expect("indicator").borrow().bounds();
        assert_eq!((art.width(), art.height()), (63, 63));
        assert_eq!(art.y0, 2);
        assert!(empty_sni.slot.w >= dock_size);
        assert!((f64::from(art.y0 + art.y1) / 2.0 - f64::from(size.1) / 2.0).abs() <= 0.5);

        let data = ItemData { key: ":1.2/SNI".into(), id: "org.example.Item".into(), title: "Example Item".into(), ..ItemData::default() };
        let records = HashMap::from([(data.key.clone(), data)]);
        let present = Scene::build_with_sni(&mut inp, logical, size, 1.4, &records).expect("scene");
        let sni = present.hit_table().areas.iter().find(|a| a.kind == "sni").expect("inline area");
        let telegram = present.hit_table().areas.iter().find(|a| a.kind == "telegram").expect("telegram");
        assert_eq!(sni.slot.w, empty_sni.slot.w);
        assert_eq!(present.sni.as_ref().expect("indicator").borrow().bounds(), art);
        assert!(sni.slot.right() <= telegram.slot.x);
        assert_eq!(present.tooltip_of(present.hit_table().areas.iter().position(|a| a.kind == "sni").expect("index"), 0.0).as_deref(), Some("Example Item"));

        inp.items.iter_mut().find(|i| i.kind == "sni").expect("sni").app = None;
        let unbound = Scene::build_with_sni(&mut inp, logical, size, 1.4, &HashMap::new()).expect("scene");
        assert!(!unbound.sni_present());
    }

    // parity: LIF-007 parity: STR-012 parity: ITM-017
    #[test]
    fn the_owner_panel_has_the_clock_and_the_strip_in_their_slots() {
        let (_d, fire) = fire_dir();
        let (scene, _) = build(1.4, fire);
        let kinds = scene.kinds();
        assert!(kinds.contains(&"clock") && kinds.contains(&"workspace") && kinds.contains(&"apple"), "{kinds:?}");
        assert!(scene.wants_clock() && scene.fire_running());
    }

    #[test]
    fn damage_only_repainting_equals_a_full_repaint() {
        for dpr in [1.4, 1.0] {
            let (_d, fire) = fire_dir();
            let (mut scene, mut canvas) = build(dpr, fire);
            scene.paint_all(&mut canvas, 100.0);
            let mut damage_total = Damage::new();
            for step in 1..=40u32 {
                // the two inputs arrive as separate events and are added to the pending damage separately
                let mut pending = scene.on_fire_tick();
                assert!(!pending.is_empty(), "a fire tick always changes something");
                if step % 5 == 0 {
                    pending.add_all(&scene.on_second(100.0 + f64::from(step / 5)));
                }
                damage_total.add_all(&pending);
                for r in pending.rects() {
                    scene.paint_rect(&mut canvas, *r);
                }
                // a full repaint of the same state
                let mut full = Pixmap::new(canvas.width(), canvas.height()).expect("pixmap");
                scene.paint_rect(&mut full, IRect::full(scene.size()));
                assert_eq!(canvas.data(), full.data(), "step {step} at {dpr}: the incremental picture differs");
            }
            // 1/s clock + 60 ms fire only ever touch a small part of the panel
            let all = i64::from(scene.size().0) * i64::from(scene.size().1);
            assert!(damage_total.area() * 10 < all, "damage {damage_total:?} is not a small part of {:?}", scene.size());
        }
    }

    /// An item that changes its rectangle on every fact and every tick.
    struct Changer(IRect);
    impl Item for Changer {
        fn kind(&self) -> &str {
            "changer"
        }
        fn bounds(&self) -> IRect {
            self.0
        }
        fn feed(&mut self, _feed: &Feed, _now_ms: i64) -> Option<IRect> {
            Some(self.0)
        }
        fn on_tick(&mut self, _now_ms: i64) -> Option<IRect> {
            Some(self.0)
        }
        fn wants_clock(&self) -> bool {
            true
        }
        fn on_second(&mut self, _unix_secs: f64) -> Option<IRect> {
            Some(self.0)
        }
    }

    /// P93: ONE event (or one tick) that changes two far-apart items damages two small rectangles, not the box between them.
    #[test]
    fn one_feed_or_tick_that_changes_two_far_apart_items_gives_two_rectangles() {
        let (_d, fire) = fire_dir();
        let (mut scene, _) = build(1.4, fire);
        let (left, right) = (IRect::new(100, 8, 140, 40), IRect::new(1500, 8, 1540, 40));
        scene.items = vec![Box::new(Changer(left)), Box::new(Changer(right))];
        let bounds_area = i64::from(left.union(right).width()) * i64::from(left.union(right).height());
        let fed = scene.feed(&Feed::Layout(None), 0);
        let ticked = scene.on_tick(0);
        for (what, damage) in [("feed", fed), ("tick", ticked)] {
            assert_eq!(damage.rects().len(), 2, "{what}: {:?}", damage.rects());
            assert_eq!(damage.rects(), &[left, right], "{what}");
            assert!(damage.area() * 10 < bounds_area, "{what}: the union is {} px, the box {bounds_area} px", damage.area());
        }
        // two neighbours still become one rectangle (the set merges what touches)
        scene.items = vec![Box::new(Changer(left)), Box::new(Changer(IRect::new(140, 8, 180, 40)))];
        assert_eq!(scene.feed(&Feed::Layout(None), 0).rects().len(), 1);
    }

    #[test]
    fn one_second_that_changes_two_far_apart_items_gives_two_rectangles() {
        let (_d, fire) = fire_dir();
        let (mut scene, _) = build(1.4, fire);
        let (left, right) = (IRect::new(100, 8, 140, 40), IRect::new(1500, 8, 1540, 40));
        scene.items = vec![Box::new(Changer(left)), Box::new(Changer(right))];
        let damage = scene.on_second(0.0);
        assert_eq!(damage.rects(), &[left, right]);
        assert!(damage.area() * 10 < i64::from(left.union(right).width()) * i64::from(left.union(right).height()));
    }

    #[test]
    fn the_pointer_and_not_a_finger_gives_the_power_item_its_look() {
        use crate::wayland::input::{Effect, Ev, Interaction, Source};
        let (_d, fire) = fire_dir();
        let (mut scene, _) = build(1.4, fire);
        let mut inter = Interaction::new(scene.hit_table().clone());
        let area = scene.hit_table().areas.iter().position(|a| a.kind == "power").expect("power area");
        // this scene has no theme files: the item itself goes into its place
        let (r, place) = (scene.hit_table().areas[area].rect, scene.hit_table().areas[area].item);
        scene.items[place] = Box::new(crate::items::power::PowerItem::new(r, 1.4, None, "#ffffff"));
        let over = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        inter.handle(Source::Touch, Ev::Motion(over));
        assert!(!inter.under_pointer(area));
        for (source, ev, hover) in [(Source::Pointer, Ev::Motion(over), true), (Source::Pen, Ev::Motion(over), true), (Source::Pen, Ev::Leave, true), (Source::Pointer, Ev::Leave, false)] {
            let fx = inter.handle(source, ev);
            assert!(fx.iter().any(|e| matches!(e, Effect::Hover { area: a, .. } if *a == area)), "{fx:?}");
            assert_eq!(inter.under_pointer(area), hover);
            let changed = scene.set_hover(area, hover);
            assert_eq!(changed.is_some(), source == Source::Pointer, "only the first arrival and the last departure change the picture");
        }
    }

    #[test]
    fn moving_underline_between_far_apart_items_gives_two_rectangles() {
        let (_d, fire) = fire_dir();
        let (mut scene, _) = build(1.4, fire);
        let areas = &scene.hit_table().areas;
        let (left, _) = areas.iter().enumerate().filter_map(|(i, a)| a.underline.map(|r| (i, r.x))).min_by(|a, b| a.1.total_cmp(&b.1)).expect("left underline");
        let (right, _) = areas.iter().enumerate().filter_map(|(i, a)| a.underline.map(|r| (i, r.x))).max_by(|a, b| a.1.total_cmp(&b.1)).expect("right underline");
        scene.set_underline(Some(left));
        let old = scene.underline_rect().expect("old underline");
        let damage = scene.set_underline(Some(right));
        let new = scene.underline_rect().expect("new underline");
        assert!(new.x0 - old.x1 > 100, "underlines should be far apart: {old:?}, {new:?}");
        assert_eq!(damage.rects(), &[old, new]);
    }

    // parity: LIF-007
    #[test]
    fn a_hidden_fire_leaves_nothing_to_tick_and_the_second_is_the_only_input() {
        let (_d, fire) = fire_dir();
        let (mut scene, _) = build(1.4, fire);
        scene.set_fire_visible(false);
        assert!(!scene.fire_running());
        assert!(scene.on_fire_tick().is_empty());
        let first = scene.on_second(10.0);
        assert!(scene.on_second(10.4).is_empty());
        assert!(!first.is_empty());
        scene.set_fire_visible(true);
        assert!(scene.fire_running());
    }

    #[test]
    fn the_clock_damage_is_the_clock_picture_and_the_fire_damage_lies_inside_the_strip_column() {
        let (_d, fire) = fire_dir();
        let (mut scene, _) = build(1.4, fire);
        let fire_rect = scene.on_fire_tick().rects()[0];
        let clock_rect = scene.on_second(5.0).rects()[0];
        assert!(fire_rect.intersect(clock_rect).is_empty());
        let cell = scene.strip_cells().expect("strip")[0];
        assert!(fire_rect.x0 >= (cell.x * 1.4) as i32 - 12 && fire_rect.x1 <= (cell.right() * 1.4) as i32 + 12, "{fire_rect:?}");
    }

    // parity: STR-012 (no glyph is rasterised per tick: the digits are drawn once into the static layer)
    #[test]
    #[cfg_attr(not(feature = "owner-samples"), ignore = "reads the owner's samples, Consolas or the GPU mask from ../setup")]
    fn ticks_do_not_rasterise_the_digits_again() {
        let fonts = concat!(env!("CARGO_MANIFEST_DIR"), "/../setup/desktop/share/fonts");
        let (d, c) = (format!("{fonts}/Diablo.ttf"), format!("{fonts}/DiabloCyr.ttf"));
        let (_dir, fire) = fire_dir();
        let mut inp = inputs(fire);
        inp.text = Some(TextEngine::new(&[std::path::Path::new(&d), std::path::Path::new(&c)]).expect("fonts"));
        let size = (2880u32, 66u32);
        let mut scene = Scene::build(&mut inp, (2057, 47), size, 1.4).expect("scene");
        assert_eq!(scene.static_paints(), 2, "the strip drew its digits once, the tray its chevron once");
        let mut canvas = Pixmap::new(size.0, size.1).expect("canvas");
        scene.paint_all(&mut canvas, 1.0);
        let digits_bounds = IRect::new(1298, 5, 1298 + 330, 60);
        let lit = |c: &Pixmap| c.pixels().iter().enumerate().filter(|(i, p)| {
            let (x, y) = ((i % 2880) as i32, (i / 2880) as i32);
            digits_bounds.contains(&IRect::new(x, y, x + 1, y + 1)) && (p.red() | p.green() | p.blue()) != 0
        }).count();
        assert!(lit(&canvas) > 100, "the digits are in the picture");
        for step in 0..60u32 {
            for &d in scene.on_fire_tick().rects() {
                scene.paint_rect(&mut canvas, d);
            }
            if step % 4 == 0 {
                for &d in scene.on_second(f64::from(step)).rects() {
                    scene.paint_rect(&mut canvas, d);
                }
            }
        }
        assert_eq!(scene.static_paints(), 2, "60 fire ticks and 15 seconds drew no glyph");
    }

    // parity: INP-001 parity: INP-002
    #[test]
    fn the_hit_table_of_the_default_panel_has_the_indicators_and_neither_gap_nor_strip() {
        let (_d, fire) = fire_dir();
        let (scene, _) = build(1.4, fire);
        let kinds: Vec<&str> = scene.hit_table().areas.iter().map(|a| a.kind.as_str()).collect();
        for k in ["apple", "wifi", "audio", "clock", "date", "power"] {
            assert!(kinds.contains(&k), "{k} in {kinds:?}");
        }
        for k in ["workspace", "gap", "kickoff", "spacer", "dock"] {
            assert!(!kinds.contains(&k), "{k} has no mouse area");
        }
        // step 3.3: the dock's shown slots are mouse areas of their own (`dock-slot`, 44 x 44 at y = 2), not one for the dock
        for a in scene.hit_table().areas.iter().filter(|a| a.kind == "dock-slot") {
            assert!(a.rect.y == 2.0 && a.rect.h == 44.0 && a.rect.w == 44.0, "{a:?}");
        }
        // every area lies inside the 47 px panel's slot band and inside the window
        for a in scene.hit_table().areas.iter().filter(|a| a.kind != "dock-slot") {
            assert!(a.rect.y == 4.0 && a.rect.h == 39.0 && a.rect.x >= 0.0 && a.rect.right() <= 2057.0, "{a:?}");
        }
    }

    // step 1.3b/1.5: the hidden-tray button sits in the kickoff slot; no icon = no hit area, an icon = an area that lights and underlines
    #[test]
    fn the_tray_button_has_a_hit_area_only_while_it_has_icons_and_lights_and_underlines_like_a_popup_item() {
        use crate::items::tray::{TrayEntry, TrayEvent};
        use crate::wayland::input::{Button, Effect, Ev, Interaction, Source};
        let (_d, fire) = fire_dir();
        let (mut scene, mut canvas) = build(1.4, fire);
        assert!(scene.kinds().contains(&"tray") && !scene.kinds().contains(&"kickoff"), "{:?}", scene.kinds());
        assert!(scene.hit_table().areas.iter().all(|a| a.key != "tray"), "empty tray: no area");
        let mut inter = Interaction::new(scene.hit_table().clone());
        let p = (57.0 + 19.0, 20.0);
        let fx = inter.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert!(fx.is_empty(), "empty tray: no press, no click: {fx:?}");

        let entry = TrayEntry { id: "Steam".into(), service: ":1.7/SNI".into(), title: "Steam".into() };
        let (change, table_changed) = scene.tray_apply(TrayEvent::Added(entry.clone()));
        assert!(change.damage.is_some() && table_changed);
        let area = scene.hit_table().areas.iter().position(|a| a.key == "tray").expect("tray area");
        assert_eq!(scene.hit_table().areas[area].rect, scene.tray_mut().expect("handle").hit().expect("hit").rect);
        scene.paint_all(&mut canvas, 1.0);
        let rest = canvas.data().to_vec();
        // the pointer is still at `p` from the first press: the new table puts it over the button at once (hover lights it)
        let restore = inter.replace_table(scene.hit_table().clone());
        assert!(restore.iter().any(|e| matches!(e, Effect::Lit { on: true, .. })), "{restore:?}");
        let lit_damage = restore.iter().filter_map(|e| if let Effect::Lit { area, on } = e { scene.set_lit(*area, *on) } else { None }).next().expect("damage");
        scene.paint_rect(&mut canvas, lit_damage);
        assert_ne!(canvas.data(), &rest[..], "lit is brighter than the 0.62 rest");
        let fx = inter.handle(Source::Pointer, Ev::Button { button: Button::Left, down: true, pos: p });
        assert!(fx.iter().any(|e| matches!(e, Effect::Press { .. })) && fx.iter().any(|e| matches!(e, Effect::Underline { on: true, .. })), "{fx:?}");
        let d = scene.set_underline(inter.underline());
        assert!(!d.is_empty(), "underline damage");
        for &r in d.rects() {
            scene.paint_rect(&mut canvas, r);
        }
        let tray_px = scene.tray_mut().expect("handle").underline_px();
        let at = ((tray_px.y0 + 1) as usize * canvas.width() as usize + (tray_px.x0 + 5) as usize) * 4;
        assert_eq!(&canvas.data()[at..at + 3], &[0x39, 0xa3, 0xda], "underline row of the tray");
        let fx = inter.handle(Source::Pointer, Ev::Button { button: Button::Left, down: false, pos: p });
        assert!(fx.iter().any(|e| matches!(e, Effect::Click { .. })));

        // the last icon leaves: the popup closes, the area goes
        let (change, table_changed) = scene.tray_apply(TrayEvent::Removed(entry.service));
        assert!(change.close_popup && table_changed);
        assert!(scene.hit_table().areas.iter().all(|a| a.key != "tray"));
    }

    // parity: LAY-011 parity: INP-003
    #[test]
    fn the_underline_is_4_ref_px_of_39a3da_under_the_picture_and_repaints_incrementally() {
        for dpr in [1.4, 1.0] {
            let (_d, fire) = fire_dir();
            let (mut scene, mut canvas) = build(dpr, fire);
            scene.paint_all(&mut canvas, 100.0);
            let before = canvas.clone();
            let area = scene.hit_table().areas.iter().position(|a| a.kind == "wifi").expect("wifi area");
            let pic = scene.hit_table().areas[area].underline.expect("wifi picture");
            let damage = scene.set_underline(Some(area));
            assert_eq!(damage.rects().len(), 1, "underline damage");
            scene.paint_rect(&mut canvas, damage.rects()[0]);
            // the rectangle: the picture's width, 4/1.4 logical px high, ending at the bar's bottom edge (47), under the slot (4..43)
            let (x0, x1) = ((pic.x * dpr).round() as i32, ((pic.x + pic.w) * dpr).round() as i32);
            let (y0, y1) = (((47.0 - 4.0 / 1.4) * dpr).round() as i32, (47.0 * dpr).round() as i32);
            assert!(f64::from(y0) >= 43.0 * dpr - 0.5, "clear of a picture as high as the slot, dpr {dpr}");
            assert_eq!(damage.rects(), &[IRect::new(x0, y0, x1, y1)], "dpr {dpr}");
            let px = |c: &Pixmap, x: i32, y: i32| {
                let p = c.pixel(x as u32, y as u32).expect("pixel");
                (p.red(), p.green(), p.blue(), p.alpha())
            };
            assert_eq!(px(&canvas, (x0 + x1) / 2, y0), (0x39, 0xa3, 0xda, 255));
            assert_eq!(px(&canvas, (x0 + x1) / 2, y1 - 1), (0x39, 0xa3, 0xda, 255));
            assert_eq!(px(&canvas, (x0 + x1) / 2, y0 - 1), px(&before, (x0 + x1) / 2, y0 - 1), "nothing above the rectangle changes");
            assert_eq!(px(&canvas, x1, y0), px(&before, x1, y0), "nothing right of the picture changes");
            if dpr == 1.4 {
                assert_eq!(y1 - y0, 4, "4 reference px at the reference scale");
            }
            // incremental == full
            let mut full = Pixmap::new(canvas.width(), canvas.height()).expect("pixmap");
            scene.paint_rect(&mut full, IRect::full(scene.size()));
            assert_eq!(canvas.data(), full.data(), "dpr {dpr}");
            // moving it: both rectangles are damage; clearing restores the picture
            let other = scene.hit_table().areas.iter().position(|a| a.kind == "audio").expect("audio area");
            let moved = scene.set_underline(Some(other));
            assert!(moved.rects().iter().any(|r| r.contains(&damage.rects()[0])));
            for &r in moved.rects() {
                scene.paint_rect(&mut canvas, r);
            }
            let cleared = scene.set_underline(None);
            assert!(!cleared.is_empty(), "cleared");
            for &r in cleared.rects() {
                scene.paint_rect(&mut canvas, r);
            }
            assert!(scene.set_underline(None).is_empty(), "idempotent");
            assert_eq!(canvas.data(), before.data(), "no trace of the underline is left");
        }
    }

    // parity: LAY-012
    #[test]
    fn lighting_the_clock_damages_only_its_picture_and_equals_a_full_repaint() {
        let (_d, fire) = fire_dir();
        let (mut scene, mut canvas) = build(1.4, fire);
        scene.paint_all(&mut canvas, 100.0);
        let clock = scene.hit_table().areas.iter().position(|a| a.kind == "clock").expect("clock area");
        let d = scene.set_lit(clock, true).expect("the clock draws its light");
        assert_eq!(scene.set_lit(clock, true), None);
        scene.paint_rect(&mut canvas, d);
        let mut full = Pixmap::new(canvas.width(), canvas.height()).expect("pixmap");
        scene.paint_rect(&mut full, IRect::full(scene.size()));
        assert_eq!(canvas.data(), full.data());
        // a placeholder has nothing to draw: its light changes nothing visible
        let wifi = scene.hit_table().areas.iter().position(|a| a.kind == "wifi").expect("wifi area");
        assert_eq!(scene.set_lit(wifi, true), None);
    }

    #[test]
    fn items_come_from_panel_json_or_the_builtin_panel() {
        let env = |k: &str| match k {
            "XDG_CONFIG_HOME" => Some("/nonexistent-config".to_string()),
            "XDG_DATA_HOME" => Some("/nonexistent-data".to_string()),
            _ => None,
        };
        let text = std::fs::read_to_string(THEME).expect("theme");
        let rows = load_items(&env, &text);
        let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
        assert!(kinds.contains(&"clock") && kinds.contains(&"workspace"), "{kinds:?}");
    }

    fn program(index: usize) -> crate::data::tasks::TopRow {
        crate::data::tasks::TopRow {
            index,
            key: format!("k{index}"),
            app_id: format!("app{index}"),
            app_name: format!("app{index}"),
            launcher_url: format!("applications:app{index}.desktop"),
            is_window: false,
            is_launcher: true,
            is_startup: false,
            is_group_parent: false,
            demanding: false,
            active: false,
            minimized: false,
            title: format!("app{index}"),
            icon: None,
            desktops: Vec::new(),
            child_count: 0,
            children: Vec::new(),
            uuid: String::new(),
            pinned: true,
        }
    }

    /// Every program of the dock has one mouse area, as wide as its icon's slot at the dock's size, and the area knows the program;
    /// each output by its own list.
    #[test]
    fn the_dock_has_one_area_for_each_program_at_every_size() {
        let (_d, fire) = fire_dir();
        let mut inp = inputs(fire);
        for (scale, side) in [(0.75, 33.0), (1.0, 44.0), (1.15, 51.0), (1.5, 66.0)] {
            inp.items.iter_mut().find(|i| i.kind == "dock").expect("dock").scale = scale;
            for (a, b) in [(4, 8), (8, 4), (0, 1), (200, 0)] {
                let mut feed = crate::items::dock::DockFeed::default();
                feed.views.insert("A".into(), (0..a).map(program).collect());
                feed.views.insert("B".into(), (0..b).map(program).collect());
                inp.live.remember(&Feed::Dock(Box::new(feed)));
                for (output, count) in [("A", a), ("B", b)] {
                    inp.build_output = Some(output.to_string());
                    let scene = Scene::build(&mut inp, (2057, 47), (2057, 47), 1.0).expect("scene");
                    let areas: Vec<&Area> = scene.hit_table().areas.iter().filter(|a| a.kind == "dock-slot").collect();
                    let owners: Vec<Option<String>> = areas.iter().map(|a| a.owner.clone()).collect();
                    let want: Vec<Option<String>> = (0..count).rev().map(|n| Some(format!("k{n}"))).collect();
                    assert_eq!(owners, want, "x{scale} {output}: the programs left to right, the first one rightmost");
                    assert!(areas.iter().all(|a| (a.rect.w, a.rect.h) == (side, side)), "x{scale} {output}");
                    assert!(areas.windows(2).all(|p| p[0].rect.right() == p[1].rect.x), "x{scale} {output}: no hole between the slots");
                }
            }
        }
    }
}
