//! Geometry shared by the weather picture and its input handling.

use crate::data::weather_menu::{City, Row};
use crate::wayland::kit::{R, inside};

pub const WIDTH: i32 = 552;
pub const BASE_PT: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Location, More, Viewport, Bar, Search, WifiUpdate, City(usize), Back }

#[derive(Clone, Debug)]
pub struct Texts { pub title: String, pub fetching: String, pub footer: String, pub status: String,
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
    pub title: R, pub list: Option<R>, pub viewport: Option<R>, pub fetching: Option<R>, pub rows: Vec<RowBox>,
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
        Some((list.0 + 507.0, y, 13.0, length))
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
            if inside((list.0 + 506.0, list.1, 14.0, list.3), pos) { return Some(Hit::Bar); }
            if self.viewport.is_some_and(|r| inside(r, pos)) { return Some(Hit::Viewport); }
        }
        None
    }
}

pub fn build(rows: Option<&[Row]>, texts: Texts, icon_px: i32, scroll: f64, labels: (f64, f64)) -> Scene {
    let title = (16.0, 16.0, 520.0, 14.0);
    let (list, viewport, fetching, row_boxes, content, end) = if let Some(rows) = rows {
        let row_h = f64::from((icon_px + 8).max(60));
        let list_h = 10.0 * (row_h + 2.0);
        let list = (16.0, 42.0, 520.0, list_h);
        let viewport = (16.0, 42.0, 506.0, list_h);
        let content = (rows.len() as f64 * (row_h + 2.0) - 2.0).max(0.0);
        let boxes = rows.iter().enumerate().map(|(i, data)| {
            let y = i as f64 * (row_h + 2.0);
            let icon = f64::from(icon_px);
            RowBox { data: data.clone(), rect: (0.0, y, 506.0, row_h), time: (0.0, y, 56.0, row_h),
                icon: (66.0, y + (row_h - icon) / 2.0, icon, icon),
                condition: (76.0 + icon, y, (292.0 - icon).max(0.0), row_h),
                temperature: (378.0, y, 128.0, row_h) }
        }).collect();
        (Some(list), Some(viewport), None, boxes, content, list.1 + list.3)
    } else { (None, None, Some((16.0, 42.0, 520.0, 14.0)), Vec::new(), 0.0, 56.0) };
    let footer = (16.0, end + 12.0, 520.0, 13.0);
    let status = (!texts.status.is_empty()).then_some((16.0, footer.1 + footer.3 + 12.0, 520.0, 13.0));
    let buttons_y = status.map_or(footer.1 + footer.3 + 12.0, |r| r.1 + r.3 + 12.0);
    let (n1, n2) = (labels.0 + 26.0, labels.1 + 26.0);
    let extra = (506.0 - n1 - n2).max(0.0);
    let update = (16.0, buttons_y, n1 + extra / 2.0, 38.0);
    let more = (update.0 + update.2 + 14.0, buttons_y, n2 + extra / 2.0, 38.0);
    let height = (buttons_y + 54.0).ceil() as i32;
    let scroll = scroll.clamp(0.0, (content - list.map_or(0.0, |r| r.3)).max(0.0));
    Scene { title, list, viewport, fetching, rows: row_boxes, footer, status, update, more, height, content, scroll, texts,
        location: None }
}

pub fn build_location(mut scene: Scene, mut page: LocationScene) -> Scene {
    page.title = (16.0, 16.0, 520.0, 14.0);
    page.entry = (16.0, 42.0, 520.0, 38.0);
    page.update = (16.0, 92.0, 520.0, 38.0);
    // the status says what came of Update or a choice ("not found by Wi-Fi … choose a city:"): it stands above the list it
    // points to
    page.status = (!page.status_text.is_empty()).then_some((16.0, 142.0, 520.0, 13.0));
    let rows_y = page.status.map_or(142.0, |r| r.1 + r.3 + 12.0);
    for (i, (_, rect)) in page.rows.iter_mut().enumerate() {
        *rect = (16.0, rows_y + i as f64 * 44.0, 520.0, 38.0);
    }
    let end = if page.rows.is_empty() { rows_y + 14.0 } else { rows_y + page.rows.len() as f64 * 44.0 - 6.0 };
    page.message = page.rows.is_empty().then_some((16.0, rows_y, 520.0, 14.0));
    let back_y = end + 12.0;
    page.back = (16.0, back_y, scene.update.2, 38.0);
    scene.height = (back_y + 54.0).ceil() as i32;
    scene.list = None;
    scene.viewport = None;
    scene.rows.clear();
    scene.content = 0.0;
    scene.scroll = 0.0;
    scene.location = Some(page);
    scene
}
