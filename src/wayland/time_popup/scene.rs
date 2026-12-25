//! One layout of the clock menu for painting and hit testing (`timemenu.py` `View`, measured off-screen at scale 1).

use crate::data::strings::Strings;
use crate::data::time_menu::zone_rows;
use crate::wayland::kit::scale::{BUTTON, CAPTION_PT, GAP, GROUP, ICON, OPTICAL, PAD, ROW};
use crate::render::menu_icons::Glyph;
use crate::wayland::kit::{R, inside, row_plate};

/// The menu is as wide as its widest line (the seven-segment face or the date) plus `PAD` on each side, never narrower than this:
/// the zones page and the rows need room too.
pub const MIN_WIDTH: f64 = 360.0;
/// Row names (the actions, the zones).
pub use crate::wayland::kit::scale::TITLE_PT as ROW_PT;
/// The zone line and the status.
pub const SMALL_PT: f64 = CAPTION_PT;
/// A caption line's box.
const LINE: f64 = 14.0;
/// Where a row's name starts: `PAD` and the icon column (28 in every menu); a zone row has no icon and keeps the column.
pub const TEXT_X: f64 = PAD + 28.0;
/// The zones page is as wide as its widest row needs, but not narrower than this (the header's status, "Time zone: Asia/Tbilisi", needs room too).
const ZONES_MIN_WIDTH: f64 = 340.0;
/// The panel font's size of the date (`Diablo 18`).
pub const DATE_PT: f64 = 18.0;
/// The face is drawn this much of its natural size: the settings gear stands to the right of it.
pub const FACE_SCALE: f64 = 0.88;
/// The digits start 8 below the top of the face's picture (88 high at its natural size) and end 8 above its bottom.
const FACE_BLANK: f64 = 8.0 * FACE_SCALE;
/// Where the face's picture stands: its digits, not its blank edge, start at `PAD`.
pub const FACE_AT: (f64, f64) = (PAD, PAD - FACE_BLANK);
const DATE_Y: f64 = 94.0;
const DATE_H: f64 = 25.0;
const ZONE_Y: f64 = 123.0;
/// The rows of the zones page are lower and closer than a menu's rows: nine of them and the header fit 40 % of the main screen.
const ZONE_ROW: f64 = 32.0;
const ZONE_GAP: f64 = 2.0;
/// Between the zones page's header and its rows.
const HEAD_GAP: f64 = 10.0;
/// The zones page's header: the back button at the left, the title after its glyph column, one line high.
const HEAD_Y: f64 = PAD;
/// The back button sticks out of the text column so that its glyph, not its plate, starts at `PAD`.
const BACK_X: f64 = PAD - OPTICAL;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page { Main, Zones }

/// What a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { SyncNow, TimeZone, Calendar, Settings, Auto, Zone(&'static str), OtherZone, Back }

impl Action {
    /// A picture button in the head of the page; its name is a hint. The others are rows with their names written.
    pub fn is_button(self) -> bool { matches!(self, Action::Settings | Action::OtherZone | Action::Back) }
}

/// The picture of a row: the panel's own glyph (a row of the list) or an icon of the theme (a button of the head).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picture { Own(Glyph), Theme(&'static str) }

#[derive(Clone, Debug, PartialEq)]
pub struct Row { pub rect: R, pub icon: R, pub label: R, pub action: Action, pub text: String, pub picture: Option<Picture>, pub marked: bool }

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub page: Page, pub rows: Vec<Row>, pub width: i32, pub height: i32,
    /// the date line and the zone line of the main page
    pub date: R, pub zone: R,
    /// the zones page: where the title is written beside the back button
    pub head: Option<R>,
}

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<usize> { self.rows.iter().position(|row| inside(row.rect, pos)) }
}

const GEAR: &str = "preferences-system-symbolic";

/// The names of the zones page's rows, for the width of the page.
pub fn zone_labels(strings: &Strings, current_zone: Option<&str>) -> Vec<String> {
    std::iter::once(strings.t("clock.btn.zone_auto").to_string())
        .chain(zone_rows(current_zone).into_iter().map(|(zone, _)| zone.to_string())).collect()
}

/// The title of the zones page: the name of the main page's row without its ellipsis.
pub fn zones_title(strings: &Strings) -> String { strings.t("clock.btn.timezone").trim_end_matches('…').trim_end().to_string() }

/// How wide the menu is for a face `face` wide at its natural size and a date `date` wide: the gear stands beside the face.
pub fn content_width(face: f64, date: f64) -> f64 { (face * FACE_SCALE + GAP + BUTTON - OPTICAL).max(date) }

/// `auto`: the zone follows the weather place ("Auto", the first row of the zones page, is marked). `content` is the width of the
/// widest line of the main page (the face, the date); the menu is that and `PAD` twice wide. `zones` is the width of the widest
/// row of the zones page: that page is as wide as it needs, never wider than the main one.
pub fn build(page: Page, strings: &Strings, current_zone: Option<&str>, auto: bool, content: f64, zones: f64) -> Scene {
    let main_width = (content.max(MIN_WIDTH) + 2.0 * PAD).ceil();
    let width = match page {
        Page::Main => main_width,
        Page::Zones => (TEXT_X + zones + PAD).ceil().max(ZONES_MIN_WIDTH).min(main_width),
    };
    let inner = width - 2.0 * PAD;
    // the gear's glyph, not its plate, ends at `PAD` from the right edge
    let gear_x = width - PAD + OPTICAL - BUTTON;
    let entries: Vec<(Action, String, Option<Picture>, bool)> = match page {
        Page::Main => vec![
            (Action::SyncNow, strings.t("clock.btn.sync_now").to_string(), Some(Picture::Own(Glyph::Sync)), false),
            (Action::TimeZone, strings.t("clock.btn.timezone").to_string(), Some(Picture::Own(Glyph::Globe)), false),
            (Action::Calendar, strings.t("clock.btn.calendar").to_string(), Some(Picture::Own(Glyph::Calendar)), false),
            (Action::Settings, strings.t("clock.btn.datetime_settings").to_string(), Some(Picture::Theme(GEAR)), false),
        ],
        Page::Zones => std::iter::once((Action::Auto, strings.t("clock.btn.zone_auto").to_string(), Some(Picture::Own(Glyph::Place)), auto))
            // a zone row has no icon: its name stands in the text column
            .chain(zone_rows(current_zone).into_iter().map(|(zone, marked)| (Action::Zone(zone), zone.to_string(), None, marked)))
            .chain([(Action::OtherZone, strings.t("clock.btn.other_zone").to_string(), Some(Picture::Theme(GEAR)), false),
                (Action::Back, strings.t("common.back").to_string(), Some(Picture::Theme("go-previous-symbolic")), false)])
            .collect(),
    };
    let rows_y = match page {
        Page::Main => ZONE_Y + LINE + GROUP,
        Page::Zones => HEAD_Y + BUTTON + HEAD_GAP,
    };
    let (row_h, gap) = match page { Page::Main => (ROW, GAP), Page::Zones => (ZONE_ROW, ZONE_GAP) };
    let list = entries.iter().filter(|e| !e.0.is_button()).count();
    let rows: Vec<Row> = entries.into_iter().enumerate().map(|(i, (action, text, picture, marked))| {
        if action.is_button() {
            // the buttons of the head are no list rows (they stay last for the keyboard)
            let rect = (if action == Action::Back { BACK_X } else { gear_x }, HEAD_Y, BUTTON, BUTTON);
            return Row { rect, icon: rect, label: (0.0, 0.0, 0.0, 0.0), action, text, picture, marked };
        }
        let y = rows_y + (row_h + gap) * i as f64;
        Row { rect: row_plate(width, y, row_h), icon: (PAD, y + (row_h - ICON) / 2.0, ICON, ICON),
            label: (TEXT_X, y, PAD + inner - TEXT_X, row_h), action, text, picture, marked }
    }).collect();
    // the last row ends without the gap after it; nothing stands under the rows
    let end = rows_y + (row_h + gap) * list as f64 - gap;
    let head = (page == Page::Zones).then_some((TEXT_X, HEAD_Y, gear_x - TEXT_X, BUTTON));
    Scene { page, rows, width: width as i32, height: (end + PAD).ceil() as i32,
        date: (PAD, DATE_Y, inner, DATE_H), zone: (PAD, ZONE_Y, inner, LINE), head }
}
