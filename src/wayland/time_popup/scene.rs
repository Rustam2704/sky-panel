//! One layout of the clock menu for painting and hit testing (`timemenu.py` `View`, measured off-screen at scale 1).

use crate::data::strings::Strings;
use crate::data::time_menu::zone_rows;
use crate::wayland::kit::scale::{BUTTON, CAPTION_PT, GAP, GROUP, ICON, OPTICAL, PAD, ROW};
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
/// The face keeps its natural width (set where it is drawn); its place and height are fixed.
pub const FACE: R = (PAD, PAD, 372.0, 88.0);
const DATE_Y: f64 = 112.0;
const DATE_H: f64 = 25.0;
const ZONE_Y: f64 = 141.0;
/// The zones page's header: the back button at the left, the title after its glyph column, one line high.
const HEAD_Y: f64 = PAD;
/// The back button sticks out of the text column so that its glyph, not its plate, starts at `PAD`.
const BACK_X: f64 = PAD - OPTICAL;
const ROW_STEP: f64 = ROW + GAP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page { Main, Zones }

/// What a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { SyncNow, TimeZone, Calendar, Settings, Auto, Zone(&'static str), OtherZone, Back }

#[derive(Clone, Debug, PartialEq)]
pub struct Row { pub rect: R, pub icon: R, pub label: R, pub action: Action, pub text: String, pub icon_name: &'static str, pub marked: bool }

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

/// A symbolic calendar of one tone (the theme's `office-calendar` has a second, grey tone).
const CALENDAR: &str = "lucide-calendar-symbolic";
const GEAR: &str = "settings-symbolic";

/// The names of the zones page's rows, for the width of the page.
pub fn zone_labels(strings: &Strings, current_zone: Option<&str>) -> Vec<String> {
    std::iter::once(strings.t("clock.btn.zone_auto").to_string())
        .chain(zone_rows(current_zone).into_iter().map(|(zone, _)| zone.to_string()))
        .chain([strings.t("clock.btn.other_zone").to_string()]).collect()
}

/// The title of the zones page: the name of the main page's row without its ellipsis.
pub fn zones_title(strings: &Strings) -> String { strings.t("clock.btn.timezone").trim_end_matches('…').trim_end().to_string() }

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
    let entries: Vec<(Action, String, &'static str, bool)> = match page {
        Page::Main => vec![
            (Action::SyncNow, strings.t("clock.btn.sync_now").to_string(), "view-refresh-symbolic", false),
            (Action::TimeZone, strings.t("clock.btn.timezone").to_string(), "globe-symbolic", false),
            (Action::Calendar, strings.t("clock.btn.calendar").to_string(), CALENDAR, false),
            (Action::Settings, strings.t("clock.btn.datetime_settings").to_string(), GEAR, false),
        ],
        Page::Zones => std::iter::once((Action::Auto, strings.t("clock.btn.zone_auto").to_string(), "find-location-symbolic", auto))
            // a zone row has no icon: its name stands in the text column
            .chain(zone_rows(current_zone).into_iter().map(|(zone, marked)| (Action::Zone(zone), zone.to_string(), "", marked)))
            .chain([(Action::OtherZone, strings.t("clock.btn.other_zone").to_string(), GEAR, false),
                (Action::Back, strings.t("common.back").to_string(), "go-previous-symbolic", false)])
            .collect(),
    };
    let rows_y = match page {
        Page::Main => ZONE_Y + LINE + GROUP,
        Page::Zones => HEAD_Y + BUTTON + GROUP,
    };
    let list = entries.iter().filter(|e| e.0 != Action::Back).count();
    let rows: Vec<Row> = entries.into_iter().enumerate().map(|(i, (action, text, icon_name, marked))| {
        if action == Action::Back {
            // the back button is the zones page's header, not a list row (it stays last for the keyboard)
            let rect = (BACK_X, HEAD_Y, BUTTON, BUTTON);
            return Row { rect, icon: rect, label: (0.0, 0.0, 0.0, 0.0), action, text, icon_name, marked };
        }
        let y = rows_y + ROW_STEP * i as f64;
        Row { rect: row_plate(width, y, ROW), icon: (PAD, y + (ROW - ICON) / 2.0, ICON, ICON),
            label: (TEXT_X, y, PAD + inner - TEXT_X, ROW), action, text, icon_name, marked }
    }).collect();
    // the last row ends without the gap after it; nothing stands under the rows
    let end = rows_y + ROW_STEP * list as f64 - GAP;
    let head = (page == Page::Zones).then_some((TEXT_X, HEAD_Y, width - PAD - TEXT_X, BUTTON));
    Scene { page, rows, width: width as i32, height: (end + PAD).ceil() as i32,
        date: (PAD, DATE_Y, inner, DATE_H), zone: (PAD, ZONE_Y, inner, LINE), head }
}
