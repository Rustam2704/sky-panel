//! Geometry shared by the weather picture and its input handling.

use crate::data::weather_menu::{City, Row};
use crate::wayland::kit::{R, inside, row_plate, scale};

pub const WIDTH: i32 = 440;
const CONTENT: f64 = WIDTH as f64 - 2.0 * scale::PAD;
/// From the menu's edge to the sky, the hours and the footer's buttons.
const EDGE: f64 = 12.0;
const INNER: f64 = WIDTH as f64 - 2.0 * EDGE;
/// The sky with the weather of now.
pub const AREA: R = (EDGE, EDGE, INNER, 168.0);
/// One hour; [`VISIBLE`] of them with [`scale::GAP`] between fill the strip exactly.
const HOUR_W: f64 = 66.0;
const HOUR_H: f64 = 94.0;
pub const STRIDE: f64 = HOUR_W + scale::GAP;
const VISIBLE: f64 = 6.0;
/// The weather picture of an hour (the setup pictures are 128 px; they stay readable at this size).
const ICON: f64 = 38.0;
/// The fade at the cut edge of a strip that is being dragged.
pub const FADE: f64 = 12.0;
/// The scroll mark under the hours; the pointer takes it anywhere between them and the footer.
const MARK: f64 = 3.0;
const FOOTER: f64 = 24.0;
/// A picture button of the footer.
const FOOTER_BUTTON: f64 = 32.0;
/// A city on the place page.
const CITY_H: f64 = 32.0;
/// The back button of the place page: it sticks out of the text column so that its glyph starts at `PAD`.
const BACK_X: f64 = scale::PAD - scale::OPTICAL;
/// The place page's title starts after the glyph column: `PAD` + the icon column (28 in every menu).
const TITLE_X: f64 = scale::PAD + 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Location, More, Style, Hour(usize), Mark, Search, WifiUpdate, City(usize), Back }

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

/// The parts of one hour.
pub struct HourBox { pub plate: R, pub time: R, pub icon: R, pub temperature: R }

#[derive(Clone, Debug)]
pub struct Scene {
    /// the hours' window, absent while there are none
    pub strip: Option<R>, pub hours: Vec<Row>, pub scroll: f64,
    /// what the footer line says: the last action's status or else "Open-Meteo · updated …"
    pub footer: R, pub footer_text: String,
    pub place: R, pub more: R, pub style: R, pub height: i32, pub location: Option<LocationScene>,
}

impl Scene {
    pub fn max_scroll(&self) -> f64 { ((self.hours.len() as f64 - VISIBLE) * STRIDE).max(0.0) }
    /// The strip's edges cut an hour (it is held between two).
    pub fn cut(&self) -> bool { let r = self.scroll % STRIDE; r > 0.5 && r < STRIDE - 0.5 }
    /// Hour `i` where it is now, in the menu's coordinates.
    pub fn hour(&self, i: usize) -> HourBox {
        let (x, y) = (EDGE + i as f64 * STRIDE - self.scroll, self.strip.map_or(0.0, |s| s.1));
        HourBox {
            plate: (x, y, HOUR_W, HOUR_H), time: (x, y + 6.0, HOUR_W, 16.0),
            icon: (x + (HOUR_W - ICON) / 2.0, y + 25.0, ICON, ICON), temperature: (x, y + 66.0, HOUR_W, 20.0),
        }
    }
    /// The scroll mark's track.
    pub fn track(&self) -> Option<R> {
        self.strip.filter(|_| self.max_scroll() > 0.0).map(|s| (s.0, s.1 + s.3 + 6.0, s.2, MARK))
    }
    pub fn mark(&self) -> Option<R> {
        let track = self.track()?;
        let length = (track.2 * VISIBLE / self.hours.len() as f64).max(24.0);
        Some((track.0 + (track.2 - length) * self.scroll / self.max_scroll(), track.1, length, track.3))
    }
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        if let Some(page) = &self.location {
            if inside(page.entry, pos) { return Some(Hit::Search); }
            if inside(page.update, pos) { return Some(Hit::WifiUpdate); }
            if let Some((i, _)) = page.rows.iter().enumerate().find(|(_, (_, r))| inside(*r, pos)) { return Some(Hit::City(i)); }
            if inside(page.back, pos) { return Some(Hit::Back); }
            return None;
        }
        let button = [(Hit::Location, self.place), (Hit::More, self.more), (Hit::Style, self.style)].into_iter().find(|(_, r)| inside(*r, pos));
        if let Some((hit, _)) = button { return Some(hit); }
        let strip = self.strip?;
        if inside(strip, pos) {
            return (0..self.hours.len()).find(|i| inside(self.hour(*i).plate, pos)).map(Hit::Hour);
        }
        let under = strip.1 + strip.3;
        (self.track().is_some() && inside((strip.0, under, strip.2, self.footer.1 - under), pos)).then_some(Hit::Mark)
    }
    /// Where a control stands.
    pub fn rect(&self, hit: Hit) -> Option<R> {
        match (hit, &self.location) {
            (Hit::Location, _) => Some(self.place),
            (Hit::More, _) => Some(self.more),
            (Hit::Style, _) => Some(self.style),
            (Hit::Hour(i), _) => (i < self.hours.len()).then(|| self.hour(i).plate),
            (Hit::Mark, _) => self.mark(),
            (Hit::Search, Some(page)) => Some(page.entry),
            (Hit::WifiUpdate, Some(page)) => Some(page.update),
            (Hit::Back, Some(page)) => Some(page.back),
            (Hit::City(i), Some(page)) => page.rows.get(i).map(|(_, r)| *r),
            (Hit::Search | Hit::WifiUpdate | Hit::Back | Hit::City(_), None) => None,
        }
    }
}

/// The main page: the sky, the hours with the mark under them (nothing in their place while there are none), the footer.
pub fn build(hours: Option<&[Row]>, footer_text: String, scroll: f64) -> Scene {
    let top = AREA.1 + AREA.3 + 8.0;
    let strip = hours.is_some().then_some((EDGE, top, INNER, HOUR_H));
    let footer_y = strip.map_or(top, |s| s.1 + s.3 + 6.0 + MARK + 8.0);
    let button = |n: f64| (EDGE + INNER - n * FOOTER_BUTTON - (n - 1.0) * scale::GAP, footer_y, FOOTER_BUTTON, FOOTER);
    let (place, more, style) = (button(3.0), button(2.0), button(1.0));
    let mut scene = Scene {
        strip, hours: hours.map(<[Row]>::to_vec).unwrap_or_default(), scroll: 0.0,
        footer: (scale::PAD, footer_y, place.0 - scale::GAP * 2.0 - scale::PAD, FOOTER), footer_text,
        place, more, style, height: (footer_y + FOOTER + 10.0) as i32, location: None,
    };
    scene.scroll = scroll.clamp(0.0, scene.max_scroll());
    scene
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
        *rect = row_plate(f64::from(WIDTH), rows_y + i as f64 * (CITY_H + scale::GAP), CITY_H);
    }
    page.chosen = page.rows.iter().position(|(city, _)| city.place() == page.current_place);
    let end = if page.rows.is_empty() { rows_y + 14.0 } else { rows_y + page.rows.len() as f64 * (CITY_H + scale::GAP) - scale::GAP };
    page.message = page.rows.is_empty().then_some((scale::PAD, rows_y, CONTENT, 14.0));
    scene.height = (end + scale::PAD).ceil() as i32;
    scene.strip = None;
    scene.hours.clear();
    scene.location = Some(page);
    scene
}
