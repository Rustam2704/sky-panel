//! Geometry shared by the weather picture and its input handling.

use crate::data::weather_menu::{City, Row};
use crate::wayland::kit::{R, inside, row_plate, scale};

/// The menu's width: `PAD` + the list + `PAD`; the footer text and the two ghost buttons share the last line.
pub const WIDTH: i32 = 440;
const CONTENT: f64 = WIDTH as f64 - 2.0 * scale::PAD;
/// The weather picture beside each hour (the setup pictures are 128 px; they stay readable at this size).
pub const ICON: f64 = 32.0;
/// One hour: the row itself and its place in the list (`GAP` between rows).
pub const ROW_H: f64 = scale::ROW + scale::GAP;
pub const STRIDE: f64 = ROW_H + scale::GAP;
/// Rows in view before the list scrolls.
const VISIBLE: f64 = 9.0;
/// The scroll bar's strip: the field right of the row plates (which end at `WIDTH - INSET`), where the bar is drawn, and the
/// 4 px of the plate before it, so that the pointer takes the bar a little before it. The numbers end at `WIDTH - PAD`: the
/// bar starts 8 px after them.
pub const BAR_STRIP: f64 = scale::INSET + 4.0;
/// Where the bar's own drawing starts: right of the plates.
pub const BAR_X: f64 = WIDTH as f64 - scale::INSET;
/// The list's own left edge: its row plates reach `INSET` out of the text column.
const LIST_X: f64 = scale::PAD - scale::INSET;
/// The list's width: from plate edge to plate edge.
const LIST_W: f64 = WIDTH as f64 - 2.0 * LIST_X;
/// The fade at the cut edge of a scrolled list (instead of a half row).
pub const FADE: f64 = 12.0;
/// The back button of the place page: it sticks out of the text column so that its glyph starts at `PAD`.
const BACK_X: f64 = scale::PAD - scale::OPTICAL;
/// The place page's title starts after the glyph column: `PAD` + the icon column (28 in every menu).
const TITLE_X: f64 = scale::PAD + 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Location, More, Viewport, Bar, Search, WifiUpdate, City(usize), Back }

#[derive(Clone, Debug)]
/// `footer`: what the footer line says now, the last action's status or else "Open-Meteo · updated …".
pub struct Texts { pub title: String, pub caption: String, pub fetching: String, pub footer: String, pub update: String, pub more: String }

#[derive(Clone, Debug)]
pub struct RowBox { pub data: Row, pub rect: R, pub time: R, pub icon: R, pub condition: R, pub temperature: R }

#[derive(Clone, Debug)]
pub struct LocationScene {
    pub title: R, pub entry: R, pub update: R, pub rows: Vec<(City, R)>,
    pub message: Option<R>, pub status: Option<R>, pub back: R,
    /// the row of the current place (one, even when several cities carry the same name)
    pub chosen: Option<usize>,
    pub title_text: String, pub placeholder: String, pub update_text: String,
    pub message_text: String, pub status_text: String,
    pub current_place: String,
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub title: R, pub caption: R, pub list: Option<R>, pub viewport: Option<R>, pub fetching: Option<R>, pub rows: Vec<RowBox>,
    pub footer: R, pub update: R, pub more: R, pub height: i32,
    pub content: f64, pub scroll: f64, pub texts: Texts, pub location: Option<LocationScene>,
}

impl Scene {
    /// The list's top edge cuts a row (the list is scrolled between two rows).
    pub fn cut_top(&self) -> bool { let r = self.scroll % STRIDE; r > 0.5 && r < ROW_H - 0.5 }
    /// The list's bottom edge cuts a row.
    pub fn cut_bottom(&self) -> bool {
        let Some(list) = self.list else { return false };
        let r = (self.scroll + list.3) % STRIDE;
        r > 0.5 && r < ROW_H - 0.5
    }
    pub fn max_scroll(&self) -> f64 { self.list.map_or(0.0, |r| (self.content - r.3).max(0.0)) }
    pub fn slider(&self) -> Option<R> {
        let list = self.list?;
        if self.max_scroll() <= 0.0 { return None; }
        let length = (list.3 * list.3 / self.content).max(24.0);
        let y = list.1 + (list.3 - length) * self.scroll / self.max_scroll();
        Some((WIDTH as f64 - BAR_STRIP, y, BAR_STRIP, length))
    }
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        if let Some(page) = &self.location {
            if inside(page.entry, pos) { return Some(Hit::Search); }
            if inside(page.update, pos) { return Some(Hit::WifiUpdate); }
            if let Some((i, _)) = page.rows.iter().enumerate().find(|(_, (_, r))| inside(*r, pos)) { return Some(Hit::City(i)); }
            if inside(page.back, pos) { return Some(Hit::Back); }
            return None;
        }
        if inside(self.update, pos) { return Some(Hit::Location); }
        if inside(self.more, pos) { return Some(Hit::More); }
        if let Some(list) = self.list {
            if inside((WIDTH as f64 - BAR_STRIP, list.1, BAR_STRIP, list.3), pos) { return Some(Hit::Bar); }
            if self.viewport.is_some_and(|r| inside(r, pos)) { return Some(Hit::Viewport); }
        }
        None
    }
}

/// `buttons`: the widths of the Location and the more buttons ([`kit::text_button_width`]).
pub fn build(rows: Option<&[Row]>, texts: Texts, scroll: f64, buttons: (f64, f64)) -> Scene {
    let title = (scale::PAD, scale::PAD, CONTENT, 18.0);
    let caption = (scale::PAD, title.1 + title.3 + 2.0, CONTENT, 14.0);
    let top = caption.1 + caption.3 + scale::GAP * 3.0;
    let (list, viewport, fetching, row_boxes, content, end) = if let Some(rows) = rows {
        let list_h = VISIBLE * STRIDE - scale::GAP;
        let list = (LIST_X, top, LIST_W, list_h);
        let viewport = list;
        let content = (rows.len() as f64 * STRIDE - scale::GAP).max(0.0);
        // inside a plate the text starts at INSET (= PAD of the menu) and the numbers end INSET before its edge
        let inset = scale::INSET;
        let time_w = 44.0;
        let icon_x = inset + time_w + 8.0;
        let temp_w = 64.0;
        let text_x = icon_x + ICON + 12.0;
        let boxes = rows.iter().enumerate().map(|(i, data)| {
            let y = i as f64 * STRIDE;
            let plate = row_plate(f64::from(WIDTH), y, ROW_H);
            RowBox { data: data.clone(), rect: (plate.0 - LIST_X, plate.1, plate.2, plate.3), time: (inset, y, time_w, ROW_H),
                icon: (icon_x, y + (ROW_H - ICON) / 2.0, ICON, ICON),
                condition: (text_x, y, (LIST_W - inset - temp_w - 8.0 - text_x).max(0.0), ROW_H),
                temperature: (LIST_W - inset - temp_w, y, temp_w, ROW_H) }
        }).collect();
        (Some(list), Some(viewport), None, boxes, content, list.1 + list.3)
    } else {
        let fetching = (scale::PAD, top, CONTENT, 16.0);
        (None, None, Some(fetching), Vec::new(), 0.0, fetching.1 + fetching.3)
    };
    // one line: the footer text (the status of the last Location action takes the place of "updated …") and the two buttons
    let buttons_y = end + scale::GROUP;
    // a ghost button's TEXT stands on the column: its box reaches BUTTON_TEXT_INSET beyond it
    let more = (scale::PAD + CONTENT + scale::BUTTON_TEXT_INSET - buttons.1, buttons_y, buttons.1, scale::BUTTON);
    let update = (more.0 - scale::GAP - buttons.0, buttons_y, buttons.0, scale::BUTTON);
    let footer = (scale::PAD, buttons_y, (update.0 - scale::GAP - scale::PAD).max(0.0), scale::BUTTON);
    let height = (buttons_y + scale::BUTTON + scale::PAD).ceil() as i32;
    let scroll = scroll.clamp(0.0, (content - list.map_or(0.0, |r| r.3)).max(0.0));
    Scene { title, caption, list, viewport, fetching, rows: row_boxes, footer, update, more, height, content, scroll, texts,
        location: None }
}

/// The page for choosing the place: the back button and the title, the search field, "Update", the cities. `update_w` is the width
/// of the Update button.
pub fn build_location(mut scene: Scene, mut page: LocationScene, update_w: f64) -> Scene {
    let header = scale::BUTTON;
    page.back = (BACK_X, scale::PAD, scale::BUTTON, scale::BUTTON);
    page.title = (TITLE_X, scale::PAD, WIDTH as f64 - scale::PAD - TITLE_X, header);
    // the search field and "Update (by Wi-Fi)" share one line: the button is the field's neighbour, not a plate hanging under it
    let line = scale::PAD + header + scale::GROUP;
    page.update = (scale::PAD + CONTENT - update_w, line + (scale::ROW - scale::BUTTON) / 2.0, update_w, scale::BUTTON);
    page.entry = (scale::PAD, line, (page.update.0 - scale::GAP * 2.0 - scale::PAD).max(0.0), scale::ROW);
    // the status says what came of Update or a choice ("not found by Wi-Fi … choose a city:"): it stands above the list it
    // points to
    let list_top = page.entry.1 + page.entry.3 + scale::GROUP;
    page.status = (!page.status_text.is_empty()).then_some((scale::PAD, list_top, CONTENT, 14.0));
    let rows_y = page.status.map_or(list_top, |r| r.1 + r.3 + scale::GAP * 2.0);
    for (i, (_, rect)) in page.rows.iter_mut().enumerate() {
        *rect = row_plate(f64::from(WIDTH), rows_y + i as f64 * (scale::ROW + scale::GAP), scale::ROW);
    }
    page.chosen = page.rows.iter().position(|(city, _)| city.place() == page.current_place);
    let end = if page.rows.is_empty() { rows_y + 14.0 } else { rows_y + page.rows.len() as f64 * (scale::ROW + scale::GAP) - scale::GAP };
    page.message = page.rows.is_empty().then_some((scale::PAD, rows_y, CONTENT, 14.0));
    scene.height = (end + scale::PAD).ceil() as i32;
    scene.list = None;
    scene.viewport = None;
    scene.rows.clear();
    scene.content = 0.0;
    scene.scroll = 0.0;
    scene.location = Some(page);
    scene
}
