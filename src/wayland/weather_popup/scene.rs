//! Geometry shared by the weather picture and its input handling.

use crate::data::weather_menu::{City, Row};
use crate::wayland::kit::{R, inside, scale};

/// The menu's width: `PAD` + the list + `PAD`; the longest footer of the three languages still fits beside its two buttons.
pub const WIDTH: i32 = 440;
const CONTENT: f64 = WIDTH as f64 - 2.0 * scale::PAD;
/// The weather picture beside each hour (the setup pictures are 128 px; they stay readable at this size).
pub const ICON: f64 = 32.0;
/// One hour: the row itself and its place in the list (`GAP` between rows).
pub const ROW_H: f64 = scale::ROW + scale::GAP;
pub const STRIDE: f64 = ROW_H + scale::GAP;
/// Rows in view before the list scrolls.
const VISIBLE: f64 = 9.0;
/// The scroll bar's strip at the right of the list: a thin bar is drawn inside it, the whole strip takes the pointer.
pub const BAR_STRIP: f64 = 10.0;
/// Air on each side of a text button's label.
pub const BUTTON_AIR: f64 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Location, More, Viewport, Bar, Search, WifiUpdate, City(usize), Back }

#[derive(Clone, Debug)]
pub struct Texts { pub title: String, pub caption: String, pub fetching: String, pub footer: String, pub status: String,
    pub update: String, pub more: String }

#[derive(Clone, Debug)]
pub struct RowBox { pub data: Row, pub rect: R, pub time: R, pub icon: R, pub condition: R, pub temperature: R }

#[derive(Clone, Debug)]
pub struct LocationScene {
    pub title: R, pub entry: R, pub update: R, pub rows: Vec<(City, R)>,
    pub message: Option<R>, pub status: Option<R>, pub back: R,
    pub title_text: String, pub placeholder: String, pub update_text: String,
    pub message_text: String, pub status_text: String, pub back_text: String,
    pub current_place: String,
}

#[derive(Clone, Debug)]
pub struct Scene {
    pub title: R, pub caption: R, pub list: Option<R>, pub viewport: Option<R>, pub fetching: Option<R>, pub rows: Vec<RowBox>,
    pub footer: R, pub status: Option<R>, pub update: R, pub more: R, pub height: i32,
    pub content: f64, pub scroll: f64, pub texts: Texts, pub location: Option<LocationScene>,
}

impl Scene {
    pub fn max_scroll(&self) -> f64 { self.list.map_or(0.0, |r| (self.content - r.3).max(0.0)) }
    pub fn slider(&self) -> Option<R> {
        let list = self.list?;
        if self.max_scroll() <= 0.0 { return None; }
        let length = (list.3 * list.3 / self.content).max(24.0);
        let y = list.1 + (list.3 - length) * self.scroll / self.max_scroll();
        Some((list.0 + list.2 - BAR_STRIP, y, BAR_STRIP, length))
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
            if inside((list.0 + list.2 - BAR_STRIP, list.1, BAR_STRIP, list.3), pos) { return Some(Hit::Bar); }
            if self.viewport.is_some_and(|r| inside(r, pos)) { return Some(Hit::Viewport); }
        }
        None
    }
}

/// A text button of the width its label needs.
fn button_width(label: f64) -> f64 { label + 2.0 * BUTTON_AIR }

pub fn build(rows: Option<&[Row]>, texts: Texts, scroll: f64, labels: (f64, f64)) -> Scene {
    let title = (scale::PAD, scale::PAD, CONTENT, 18.0);
    let caption = (scale::PAD, title.1 + title.3 + 2.0, CONTENT, 14.0);
    let top = caption.1 + caption.3 + scale::GAP * 3.0;
    let (list, viewport, fetching, row_boxes, content, end) = if let Some(rows) = rows {
        let list_h = VISIBLE * STRIDE - scale::GAP;
        let list = (scale::PAD, top, CONTENT, list_h);
        let view_w = CONTENT - BAR_STRIP;
        let viewport = (scale::PAD, top, view_w, list_h);
        let content = (rows.len() as f64 * STRIDE - scale::GAP).max(0.0);
        let inner = 12.0;
        let time_w = 44.0;
        let icon_x = inner + time_w + 8.0;
        let temp_w = 64.0;
        let text_x = icon_x + ICON + 12.0;
        let boxes = rows.iter().enumerate().map(|(i, data)| {
            let y = i as f64 * STRIDE;
            RowBox { data: data.clone(), rect: (0.0, y, view_w, ROW_H), time: (inner, y, time_w, ROW_H),
                icon: (icon_x, y + (ROW_H - ICON) / 2.0, ICON, ICON),
                condition: (text_x, y, (view_w - inner - temp_w - 8.0 - text_x).max(0.0), ROW_H),
                temperature: (view_w - inner - temp_w, y, temp_w, ROW_H) }
        }).collect();
        (Some(list), Some(viewport), None, boxes, content, list.1 + list.3)
    } else {
        let fetching = (scale::PAD, top, CONTENT, 16.0);
        (None, None, Some(fetching), Vec::new(), 0.0, fetching.1 + fetching.3)
    };
    // the status says what the last Location action did; it stands over the buttons row it belongs to
    let status = (!texts.status.is_empty()).then_some((scale::PAD, end + scale::GROUP, CONTENT, 14.0));
    let buttons_y = status.map_or(end + scale::GROUP, |r| r.1 + r.3 + scale::GAP);
    let more_w = button_width(labels.1);
    let update_w = button_width(labels.0);
    let more = (scale::PAD + CONTENT - more_w, buttons_y, more_w, scale::BUTTON);
    let update = (more.0 - scale::GAP - update_w, buttons_y, update_w, scale::BUTTON);
    let footer = (scale::PAD, buttons_y, (update.0 - scale::GAP - scale::PAD).max(0.0), scale::BUTTON);
    let height = (buttons_y + scale::BUTTON + scale::PAD).ceil() as i32;
    let scroll = scroll.clamp(0.0, (content - list.map_or(0.0, |r| r.3)).max(0.0));
    Scene { title, caption, list, viewport, fetching, rows: row_boxes, footer, status, update, more, height, content, scroll, texts,
        location: None }
}

/// The page for choosing the place: the title, the search field, "Update", the cities, "Back". `widths` are the text widths of
/// the Update and Back labels.
pub fn build_location(mut scene: Scene, mut page: LocationScene, widths: (f64, f64)) -> Scene {
    page.title = (scale::PAD, scale::PAD, CONTENT, 18.0);
    page.entry = (scale::PAD, page.title.1 + page.title.3 + scale::GROUP - 2.0, CONTENT, scale::ROW);
    page.update = (scale::PAD, page.entry.1 + page.entry.3 + scale::GAP * 2.0, button_width(widths.0), scale::BUTTON);
    // the status says what came of Update or a choice ("not found by Wi-Fi … choose a city:"): it stands above the list it
    // points to
    let list_top = page.update.1 + page.update.3 + scale::GROUP;
    page.status = (!page.status_text.is_empty()).then_some((scale::PAD, list_top, CONTENT, 14.0));
    let rows_y = page.status.map_or(list_top, |r| r.1 + r.3 + scale::GAP * 2.0);
    for (i, (_, rect)) in page.rows.iter_mut().enumerate() {
        *rect = (scale::PAD, rows_y + i as f64 * (scale::ROW + scale::GAP), CONTENT, scale::ROW);
    }
    let end = if page.rows.is_empty() { rows_y + 14.0 } else { rows_y + page.rows.len() as f64 * (scale::ROW + scale::GAP) - scale::GAP };
    page.message = page.rows.is_empty().then_some((scale::PAD, rows_y, CONTENT, 14.0));
    let back_y = end + scale::GROUP;
    page.back = (scale::PAD, back_y, button_width(widths.1), scale::BUTTON);
    scene.height = (back_y + scale::BUTTON + scale::PAD).ceil() as i32;
    scene.list = None;
    scene.viewport = None;
    scene.rows.clear();
    scene.content = 0.0;
    scene.scroll = 0.0;
    scene.location = Some(page);
    scene
}
