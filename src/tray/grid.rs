//! The popup of the hidden tray area: a grid of icon cells (step 4.1; mockup `oracle/tray-mockup`, notes section 3 and 4).
//!
//! Geometry (logical px, the 0.13 mockup): 4 columns of 44 px cells (= the dock slot width), pad 6, an icon of 32 px centred in its cell,
//! 188 x 100 for two rows. The popup's top-left is the tray slot's left edge directly under the panel. The grid grows downward only.
//!
//! No jump (CONVENTIONS, mockup section 4): a cell keeps its place for as long as the popup is open. The cells are assigned when it
//! opens, in first-seen order; an icon that disappears leaves an empty cell; a new icon takes the first empty cell, else a new row
//! below. Nothing reflows under the pointer.

use std::cell::Cell;
use std::collections::HashMap;

use tiny_skia::{Pixmap, PixmapPaint, Transform};

use super::icon;
use super::menu::fill_round;
use super::ItemData;
use crate::theme::Rgb;

pub const COLS: usize = 4;
pub const CELL: f64 = 44.0;
pub const PAD: f64 = 6.0;
pub const ICON: f64 = 32.0;
pub const RADIUS: f64 = 4.0;

/// The colours of the popups: theme tokens `surface`, `border`, `text`, `light` (the mockup's table; no new colours).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub surface: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub light: Rgb,
}

impl Default for Look {
    fn default() -> Look {
        Look { surface: Rgb(0x12, 0x17, 0x1a), border: Rgb(0x1e, 0x26, 0x2c), text: Rgb(0xc6, 0xd0, 0xd9), light: Rgb(0x48, 0xda, 0xf9) }
    }
}

impl Look {
    /// Tokens of a theme.json text; an absent or malformed token keeps the repo theme's value.
    pub fn from_theme_text(text: &str) -> Look {
        let mut look = Look::default();
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(text) else { return look };
        let pick = |k: &str, into: &mut Rgb| {
            if let Some(v) = map.get(k).and_then(|v| v.as_str()).and_then(|s| crate::theme::parse_hex(s).ok()) {
                *into = v;
            }
        };
        pick("surface", &mut look.surface);
        pick("border", &mut look.border);
        pick("text", &mut look.text);
        pick("light", &mut look.light);
        look
    }

    /// Fill the whole picture with the surface colour and draw a 1 device px border.
    pub fn paint_frame(&self, pm: &mut Pixmap) {
        let (w, h) = (pm.width() as usize, pm.height() as usize);
        if w == 0 || h == 0 {
            return;
        }
        let Rgb(sr, sg, sb) = self.surface;
        let Rgb(br, bg, bb) = self.border;
        let surface_px = [sr, sg, sb, 255];
        let border_px = [br, bg, bb, 255];
        let data = pm.data_mut();
        for px in data.chunks_exact_mut(4) {
            px.copy_from_slice(&surface_px);
        }
        for x in 0..w {
            data[x * 4..x * 4 + 4].copy_from_slice(&border_px);
            let bot_idx = ((h - 1) * w + x) * 4;
            data[bot_idx..bot_idx + 4].copy_from_slice(&border_px);
        }
        for y in 0..h {
            let left_idx = (y * w) * 4;
            data[left_idx..left_idx + 4].copy_from_slice(&border_px);
            let right_idx = (y * w + w - 1) * 4;
            data[right_idx..right_idx + 4].copy_from_slice(&border_px);
        }
    }
}

/// Icons rasterised at the popup's device size, kept until the item changes.
#[derive(Default)]
pub struct IconCache {
    map: HashMap<(String, u32), Option<Pixmap>>,
}

impl IconCache {
    /// Pre-rasterise and cache an item's icon at `px` device size before popup display.
    pub fn populate(&mut self, item: &ItemData, px: u32, dpr: f64) {
        self.map.entry((item.key.clone(), px)).or_insert_with(|| icon::render_with_overlay(item.shown_icon(), &item.overlay, px, dpr));
    }

    /// Pre-rasterise and cache icons for all `items` at `px` device size before popup display.
    pub fn populate_all(&mut self, items: &HashMap<String, ItemData>, px: u32, dpr: f64) {
        for item in items.values() {
            self.populate(item, px, dpr);
        }
    }

    /// Whether an item's icon has already been pre-rendered into the cache.
    pub fn contains(&self, key: &str, px: u32) -> bool {
        self.map.contains_key(&(key.to_string(), px))
    }

    pub fn get(&mut self, item: &ItemData, px: u32, dpr: f64) -> Option<&Pixmap> {
        self.map.entry((item.key.clone(), px)).or_insert_with(|| icon::render_with_overlay(item.shown_icon(), &item.overlay, px, dpr)).as_ref()
    }

    /// The item changed (a new icon): its pictures are made again.
    pub fn invalidate(&mut self, key: &str) {
        self.map.retain(|(k, _), _| k != key);
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// A change of the grid's shape that the popup surface must follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// same rows
    Same,
    /// a new row was added: the popup must grow
    Grown,
}

/// Cell assignment of an open popup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grid {
    cells: Vec<Option<String>>,
    hover: Option<usize>,
    pressed: Option<usize>,
    last_painted_hover: Cell<Option<usize>>,
    last_painted_pressed: Cell<Option<usize>>,
    needs_full_paint: Cell<bool>,
    last_painted_size: Cell<(u32, u32)>,
}

impl Grid {
    /// Cells for `keys` in order; at least one row.
    pub fn open(keys: &[String]) -> Grid {
        let rows = keys.len().div_ceil(COLS).max(1);
        let mut cells: Vec<Option<String>> = keys.iter().cloned().map(Some).collect();
        cells.resize(rows * COLS, None);
        Grid {
            cells,
            hover: None,
            pressed: None,
            last_painted_hover: Cell::new(None),
            last_painted_pressed: Cell::new(None),
            needs_full_paint: Cell::new(true),
            last_painted_size: Cell::new((0, 0)),
        }
    }

    pub fn rows(&self) -> usize {
        self.cells.len() / COLS
    }

    /// Follow the model while open: vanished keys leave their cell empty, new ones take the first empty cell or open a row.
    /// `(did anything change on screen, did the shape change)`.
    pub fn sync(&mut self, keys: &[String]) -> (bool, Shape) {
        let mut changed = false;
        for c in &mut self.cells {
            if c.as_ref().is_some_and(|k| !keys.contains(k)) {
                *c = None;
                changed = true;
            }
        }
        let mut shape = Shape::Same;
        for k in keys {
            if self.cells.iter().flatten().any(|c| c == k) {
                continue;
            }
            match self.cells.iter().position(Option::is_none) {
                Some(i) => self.cells[i] = Some(k.clone()),
                None => {
                    let first_new = self.cells.len();
                    self.cells.resize(first_new + COLS, None);
                    self.cells[first_new] = Some(k.clone());
                    shape = Shape::Grown;
                }
            }
            changed = true;
        }
        if self.hover.is_some_and(|h| self.key_at(h).is_none()) {
            self.hover = None;
        }
        if self.pressed.is_some_and(|p| self.key_at(p).is_none()) {
            self.pressed = None;
        }
        if changed {
            self.needs_full_paint.set(true);
        }
        (changed, shape)
    }

    /// No cell holds an icon.
    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(Option::is_none)
    }

    pub fn key_at(&self, cell: usize) -> Option<&str> {
        self.cells.get(cell).and_then(|c| c.as_deref())
    }

    pub fn cell_of(&self, key: &str) -> Option<usize> {
        self.cells.iter().position(|c| c.as_deref() == Some(key))
    }

    /// Logical size of the popup.
    pub fn size(&self) -> (f64, f64) {
        (2.0 * PAD + COLS as f64 * CELL, 2.0 * PAD + self.rows() as f64 * CELL)
    }

    /// Logical rectangle `(x, y, w, h)` of a cell inside the popup.
    pub fn cell_rect(&self, cell: usize) -> (f64, f64, f64, f64) {
        let (col, row) = ((cell % COLS) as f64, (cell / COLS) as f64);
        (PAD + col * CELL, PAD + row * CELL, CELL, CELL)
    }

    /// The cell holding an icon under the logical point.
    pub fn cell_at(&self, x: f64, y: f64) -> Option<usize> {
        let (cx, cy) = (x - PAD, y - PAD);
        if cx < 0.0 || cy < 0.0 {
            return None;
        }
        let (col, row) = ((cx / CELL) as usize, (cy / CELL) as usize);
        if col >= COLS {
            return None;
        }
        let i = row * COLS + col;
        self.key_at(i).map(|_| i)
    }

    pub fn hover(&self) -> Option<usize> {
        self.hover
    }

    pub fn set_hover(&mut self, hover: Option<usize>) -> bool {
        let hover = hover.filter(|i| self.key_at(*i).is_some());
        if self.hover == hover {
            return false;
        }
        self.hover = hover;
        if self.pressed.is_some() && self.pressed != self.hover {
            self.pressed = None;
        }
        true
    }

    pub fn pressed(&self) -> Option<usize> {
        self.pressed
    }

    pub fn set_pressed(&mut self, pressed: Option<usize>) -> bool {
        let pressed = pressed.filter(|i| self.key_at(*i).is_some());
        if self.pressed == pressed {
            return false;
        }
        self.pressed = pressed;
        true
    }

    pub fn mark_dirty(&self) {
        self.needs_full_paint.set(true);
    }

    /// Device rectangle `(x, y, w, h)` of a cell inside the popup.
    pub fn cell_rect_px(&self, cell: usize, dpr: f64) -> (i32, i32, u32, u32) {
        let px = |v: f64| (v * dpr).round() as i32;
        let (x, y, w, h) = self.cell_rect(cell);
        let x0 = px(x);
        let y0 = px(y);
        let x1 = px(x + w);
        let y1 = px(y + h);
        (x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
    }

    /// Fill the cell's background device rectangle with the look's surface colour.
    pub fn clear_cell(&self, pm: &mut Pixmap, cell: usize, dpr: f64, look: &Look) {
        let (cx, cy, cw, ch) = self.cell_rect_px(cell, dpr);
        if cw == 0 || ch == 0 {
            return;
        }
        let Rgb(sr, sg, sb) = look.surface;
        let surface_color = tiny_skia::Color::from_rgba8(sr, sg, sb, 255);
        if let Some(rect) = tiny_skia::Rect::from_xywh(cx as f32, cy as f32, cw as f32, ch as f32) {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color(surface_color);
            paint.blend_mode = tiny_skia::BlendMode::Source;
            let path = tiny_skia::PathBuilder::from_rect(rect);
            pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }
    }

    /// Preload icons for all cells in the grid into `cache` so `paint` avoids disk reads or resvg calls.
    pub fn preload_icons(&self, items: &HashMap<String, ItemData>, cache: &mut IconCache, dpr: f64) {
        let px = (ICON * dpr).round() as u32;
        for key in self.cells.iter().flatten() {
            if let Some(item) = items.get(key) {
                cache.populate(item, px, dpr);
            }
        }
    }

    /// Redraw a single cell (surface background, pressed/hover highlight, and icon).
    pub fn paint_cell(&self, pm: &mut Pixmap, cell: usize, dpr: f64, look: &Look, items: &HashMap<String, ItemData>, cache: &mut IconCache) {
        self.clear_cell(pm, cell, dpr, look);
        let Some(key) = self.cells.get(cell).and_then(|c| c.as_ref()) else {
            return;
        };
        let px = |v: f64| (v * dpr).round();
        let (x, y, w, h) = self.cell_rect(cell);
        if self.pressed == Some(cell) {
            fill_round(pm, px(x), px(y), px(x + w) - px(x), px(y + h) - px(y), RADIUS * dpr, (look.light.0, look.light.1, look.light.2), 0.35);
        } else if self.hover == Some(cell) {
            fill_round(pm, px(x), px(y), px(x + w) - px(x), px(y + h) - px(y), RADIUS * dpr, (look.light.0, look.light.1, look.light.2), 0.22);
        }
        let icon_px = px(ICON) as u32;
        let Some(item) = items.get(key) else { return };
        if let Some(img) = cache.get(item, icon_px, dpr) {
            let (ix, iy) = (px(x + (CELL - ICON) / 2.0) as i32, px(y + (CELL - ICON) / 2.0) as i32);
            pm.draw_pixmap(ix, iy, img.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        } else {
            // an item without any usable icon still gets a cell: a ring in the text colour (the stock tray shows `image-missing`)
            let (cx, cy) = (px(x + CELL / 2.0) as f32, px(y + CELL / 2.0) as f32);
            if let Some(c) = tiny_skia::PathBuilder::from_circle(cx, cy, (ICON * dpr / 3.0) as f32) {
                let mut paint = tiny_skia::Paint::default();
                paint.set_color_rgba8(look.text.0, look.text.1, look.text.2, 120);
                paint.anti_alias = true;
                let stroke = tiny_skia::Stroke { width: (1.6 * dpr) as f32, ..tiny_skia::Stroke::default() };
                pm.stroke_path(&c, &paint, &stroke, Transform::identity(), None);
            }
        }
    }

    /// Paint the popup into `pm` (device px, `dpr` per logical px).
    pub fn paint(&self, pm: &mut Pixmap, dpr: f64, look: &Look, items: &HashMap<String, ItemData>, cache: &mut IconCache) {
        let (w, h) = (pm.width(), pm.height());
        let size_changed = self.last_painted_size.get() != (w, h);
        if self.needs_full_paint.get() || size_changed {
            look.paint_frame(pm);
            self.preload_icons(items, cache, dpr);
            for i in 0..self.cells.len() {
                self.paint_cell(pm, i, dpr, look, items, cache);
            }
            self.last_painted_hover.set(self.hover);
            self.last_painted_pressed.set(self.pressed);
            self.last_painted_size.set((w, h));
            self.needs_full_paint.set(false);
        } else {
            let prev_h = self.last_painted_hover.get();
            let curr_h = self.hover;
            let prev_p = self.last_painted_pressed.get();
            let curr_p = self.pressed;
            if prev_h != curr_h || prev_p != curr_p {
                let mut damaged = [prev_h, curr_h, prev_p, curr_p];
                damaged.sort_unstable();
                let mut last = None;
                for cell in damaged.into_iter().flatten() {
                    if last != Some(cell) && cell < self.cells.len() {
                        self.paint_cell(pm, cell, dpr, look, items, cache);
                        last = Some(cell);
                    }
                }
                self.last_painted_hover.set(curr_h);
                self.last_painted_pressed.set(curr_p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_mockup_size_for_eight_icons_and_one_row_for_few() {
        let g = Grid::open(&keys(&["a", "b", "c", "d", "e", "f", "g", "h"]));
        assert_eq!(g.size(), (188.0, 100.0), "pad 6 + 4 x 44 + pad 6 wide, pad 6 + 2 x 44 + pad 6 high");
        let one = Grid::open(&keys(&["a"]));
        assert_eq!(one.size(), (188.0, 56.0));
        assert_eq!(Grid::open(&[]).rows(), 1);
        assert_eq!(Grid::open(&keys(&["a", "b", "c", "d", "e"])).rows(), 2);
    }

    #[test]
    fn cells_do_not_move_while_open() {
        let mut g = Grid::open(&keys(&["a", "b", "c"]));
        assert_eq!((g.cell_of("a"), g.cell_of("b"), g.cell_of("c")), (Some(0), Some(1), Some(2)));
        // b leaves: its cell stays empty, c stays where it is
        assert_eq!(g.sync(&keys(&["a", "c"])), (true, Shape::Same));
        assert_eq!((g.cell_of("a"), g.cell_of("b"), g.cell_of("c")), (Some(0), None, Some(2)));
        // d arrives: the first free cell is b's
        assert_eq!(g.sync(&keys(&["a", "c", "d"])), (true, Shape::Same));
        assert_eq!(g.cell_of("d"), Some(1));
        // nothing changed: nothing to draw
        assert_eq!(g.sync(&keys(&["a", "c", "d"])), (false, Shape::Same));
        // e fills the row, f opens a new row below
        g.sync(&keys(&["a", "c", "d", "e"]));
        assert_eq!(g.rows(), 1);
        assert_eq!(g.sync(&keys(&["a", "c", "d", "e", "f"])), (true, Shape::Grown));
        assert_eq!((g.rows(), g.cell_of("f")), (2, Some(4)));
        // the grid never shrinks while open
        g.sync(&keys(&["a"]));
        assert_eq!(g.rows(), 2);
        assert!(!g.is_empty());
        g.sync(&[]);
        assert!(g.is_empty());
    }

    #[test]
    fn hit_testing_finds_only_cells_with_icons() {
        let mut g = Grid::open(&keys(&["a", "b"]));
        assert_eq!(g.cell_at(6.0 + 22.0, 6.0 + 22.0), Some(0));
        assert_eq!(g.cell_at(6.0 + 44.0 + 1.0, 10.0), Some(1));
        assert_eq!(g.cell_at(6.0 + 2.0 * 44.0 + 5.0, 10.0), None, "an empty cell");
        assert_eq!(g.cell_at(3.0, 10.0), None, "the pad");
        assert_eq!(g.cell_at(6.0 + 4.0 * 44.0 + 1.0, 10.0), None, "right of the last column");
        assert!(g.set_hover(Some(1)));
        assert!(!g.set_hover(Some(1)));
        assert!(g.set_hover(Some(3)), "pointing at an empty cell takes the light off the icon");
        assert_eq!(g.hover(), None, "an empty cell does not light");
        g.set_hover(Some(1));
        g.sync(&keys(&["a"]));
        assert_eq!(g.hover(), None, "the hovered icon left");
    }

    #[test]
    fn the_theme_tokens_are_read_with_the_repo_values_as_defaults() {
        let l = Look::from_theme_text(r##"{"surface": "#102030", "light": "nope"}"##);
        assert_eq!(l.surface, Rgb(0x10, 0x20, 0x30));
        assert_eq!(l.light, Look::default().light, "a malformed token keeps the default");
        assert_eq!(Look::from_theme_text("garbage"), Look::default());
    }

    #[test]
    fn paint_draws_the_frame_the_hover_and_the_icon() {
        let mut g = Grid::open(&keys(&["a"]));
        let mut items = HashMap::new();
        let mut it = ItemData { key: "a".into(), ..ItemData::default() };
        it.icon.pixmaps.push(super::super::Argb { w: 2, h: 2, data: [255u8, 255, 0, 0].repeat(4) });
        items.insert("a".to_string(), it);
        let dpr = 1.4;
        let (w, h) = g.size();
        let mut pm = Pixmap::new((w * dpr).ceil() as u32, (h * dpr).ceil() as u32).expect("pixmap");
        let mut cache = IconCache::default();
        let look = Look::default();
        g.paint(&mut pm, dpr, &look, &items, &mut cache);
        let px = |pm: &Pixmap, x: f64, y: f64| pm.pixel((x * dpr) as u32, (y * dpr) as u32).expect("pixel");
        assert_eq!(px(&pm, 0.0, 10.0).red(), look.border.0, "1 px border");
        assert_eq!(px(&pm, 100.0, 20.0).red(), look.surface.0, "surface");
        let icon_c = px(&pm, 6.0 + 22.0, 6.0 + 22.0);
        assert_eq!((icon_c.red(), icon_c.green(), icon_c.blue()), (255, 0, 0), "the red 2x2 pixmap scaled over the cell centre");
        assert_eq!(cache.len(), 1);
        g.set_hover(Some(0));
        g.paint(&mut pm, dpr, &look, &items, &mut cache);
        let lit = px(&pm, 7.0, 7.0);
        assert!(lit.blue() > look.surface.2, "the cell corner is lit: {lit:?}");
        assert_eq!(cache.len(), 1, "the icon is not made again");
        cache.invalidate("a");
        assert!(cache.is_empty());
    }

    #[test]
    fn grid_pressed_state_and_cache_prepopulation() {
        let mut g = Grid::open(&keys(&["a", "b"]));
        assert_eq!(g.pressed(), None);
        assert!(g.set_pressed(Some(0)));
        assert_eq!(g.pressed(), Some(0));
        assert!(!g.set_pressed(Some(0)), "idempotent");
        assert!(g.set_pressed(Some(5)), "pointing at an empty cell takes the press off the icon");
        assert_eq!(g.pressed(), None, "an empty cell cannot be pressed");

        // moving hover to another cell clears pressed
        g.set_hover(Some(1));
        assert_eq!(g.pressed(), None);

        g.set_pressed(Some(1));
        assert_eq!(g.pressed(), Some(1));
        assert!(g.set_pressed(None));
        assert_eq!(g.pressed(), None);

        // Prepopulate cache
        let mut items = HashMap::new();
        let mut it_a = ItemData { key: "a".into(), ..ItemData::default() };
        it_a.icon.pixmaps.push(super::super::Argb { w: 2, h: 2, data: [255u8, 255, 0, 0].repeat(4) });
        let mut it_b = ItemData { key: "b".into(), ..ItemData::default() };
        it_b.icon.pixmaps.push(super::super::Argb { w: 2, h: 2, data: [255u8, 0, 255, 0].repeat(4) });
        items.insert("a".to_string(), it_a);
        items.insert("b".to_string(), it_b);

        let mut cache = IconCache::default();
        assert!(!cache.contains("a", 32));
        assert!(!cache.contains("b", 32));
        cache.populate_all(&items, 32, 1.0);
        assert!(cache.contains("a", 32));
        assert!(cache.contains("b", 32));
        assert_eq!(cache.len(), 2);

        // Paint with pressed cell draws stronger highlight than hover
        let (w, h) = g.size();
        let dpr = 1.0;
        let mut pm = Pixmap::new(w.ceil() as u32, h.ceil() as u32).expect("pixmap");
        let look = Look::default();
        g.set_hover(Some(0));
        g.paint(&mut pm, dpr, &look, &items, &mut cache);
        let px = |pm: &Pixmap, x: f64, y: f64| pm.pixel(x as u32, y as u32).expect("pixel");
        let hover_lit = px(&pm, 7.0, 7.0);

        g.set_pressed(Some(0));
        g.paint(&mut pm, dpr, &look, &items, &mut cache);
        let press_lit = px(&pm, 7.0, 7.0);
        assert!(press_lit.blue() > hover_lit.blue(), "pressed tint is stronger than hover: {press_lit:?} vs {hover_lit:?}");

        // Cell 1 was untouched while cell 0 toggled hover/press
        let cell_1_px = px(&pm, PAD + CELL + 1.0, PAD + 1.0);
        assert_eq!(cell_1_px.red(), look.surface.0, "cell 1 remained at surface color");
    }
}
