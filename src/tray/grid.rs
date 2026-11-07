//! The popup of the hidden tray area: a grid of icon cells (step 4.1; mockup `oracle/tray-mockup`, notes section 3 and 4).
//!
//! Geometry (logical px, the 0.13 mockup): 4 columns of 44 px cells (= the dock slot width), pad 6, an icon of 32 px centred in its cell,
//! 188 x 100 for two rows. The popup's top-left is the tray slot's left edge directly under the panel. The grid grows downward only.
//!
//! No jump (CONVENTIONS, mockup section 4): a cell keeps its place for as long as the popup is open. The cells are assigned when it
//! opens, in first-seen order; an icon that disappears leaves an empty cell; a new icon takes the first empty cell, else a new row
//! below. Nothing reflows under the pointer.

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
        let Rgb(sr, sg, sb) = self.surface;
        let Rgb(br, bg, bb) = self.border;
        for (i, px) in pm.data_mut().chunks_exact_mut(4).enumerate() {
            let (x, y) = (i % w, i / w);
            let edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            let (r, g, b) = if edge { (br, bg, bb) } else { (sr, sg, sb) };
            px.copy_from_slice(&[r, g, b, 255]);
        }
    }
}

/// Icons rasterised at the popup's device size, kept until the item changes.
#[derive(Default)]
pub struct IconCache {
    map: HashMap<(String, u32), Option<Pixmap>>,
}

impl IconCache {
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
}

impl Grid {
    /// Cells for `keys` in order; at least one row.
    pub fn open(keys: &[String]) -> Grid {
        let rows = keys.len().div_ceil(COLS).max(1);
        let mut cells: Vec<Option<String>> = keys.iter().cloned().map(Some).collect();
        cells.resize(rows * COLS, None);
        Grid { cells, hover: None }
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
        true
    }

    /// Paint the popup into `pm` (device px, `dpr` per logical px).
    pub fn paint(&self, pm: &mut Pixmap, dpr: f64, look: &Look, items: &HashMap<String, ItemData>, cache: &mut IconCache) {
        look.paint_frame(pm);
        let px = |v: f64| (v * dpr).round();
        let icon_px = px(ICON) as u32;
        for (i, cell) in self.cells.iter().enumerate() {
            let Some(key) = cell else { continue };
            let (x, y, w, h) = self.cell_rect(i);
            if self.hover == Some(i) {
                fill_round(pm, px(x), px(y), px(x + w) - px(x), px(y + h) - px(y), RADIUS * dpr, (look.light.0, look.light.1, look.light.2), 0.22);
            }
            let Some(item) = items.get(key) else { continue };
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
}
