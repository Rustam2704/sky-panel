//! One layout of the clock menu for painting and hit testing (`timemenu.py` `View`, measured off-screen at scale 1).

use crate::data::strings::Strings;
use crate::data::time_menu::zone_rows;
use crate::wayland::kit::scale::{CAPTION_PT, GAP, GROUP, ICON, PAD, ROW};
use crate::wayland::kit::{R, inside};

pub const WIDTH: i32 = 432;
/// Row names (the actions, the zones).
pub use crate::wayland::kit::scale::TITLE_PT as ROW_PT;
/// The zone line and the status.
pub const SMALL_PT: f64 = CAPTION_PT;
/// The inside width: from the left padding to the right one.
const INNER: f64 = WIDTH as f64 - 2.0 * PAD;
/// A caption line's box.
const LINE: f64 = 14.0;
/// Inside a row: the text and the icon start 12 px from its edge, 12 px between the icon and the name.
const ROW_PAD: f64 = 12.0;
/// The panel font's size of the date (`Diablo 18`).
pub const DATE_PT: f64 = 18.0;
pub const FACE: R = (PAD, PAD, 372.0, 88.0);
pub const DATE: R = (PAD, 112.0, INNER, 25.0);
pub const ZONE: R = (PAD, 141.0, INNER, LINE);
const ROWS_Y: f64 = ZONE.1 + LINE + GROUP;
const ROW_STEP: f64 = ROW + GAP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page { Main, Zones }

/// What a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { SyncNow, TimeZone, Calendar, Settings, Auto, Zone(&'static str), OtherZone, Back }

#[derive(Clone, Debug, PartialEq)]
pub struct Row { pub rect: R, pub icon: R, pub label: R, pub action: Action, pub text: String, pub icon_name: &'static str, pub marked: bool }

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub page: Page, pub rows: Vec<Row>, pub status: R, pub height: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<usize> { self.rows.iter().position(|row| inside(row.rect, pos)) }
}

const ZONE_ICON: &str = "preferences-system-time-symbolic";

/// `auto`: the zone follows the weather place ("Auto", the first row of the zones page, is marked).
pub fn build(page: Page, strings: &Strings, current_zone: Option<&str>, auto: bool) -> Scene {
    let entries: Vec<(Action, String, &'static str, bool)> = match page {
        Page::Main => vec![
            (Action::SyncNow, strings.t("clock.btn.sync_now").to_string(), "view-refresh-symbolic", false),
            (Action::TimeZone, strings.t("clock.btn.timezone").to_string(), ZONE_ICON, false),
            (Action::Calendar, strings.t("clock.btn.calendar").to_string(), "x-office-calendar-symbolic", false),
            (Action::Settings, strings.t("clock.btn.datetime_settings").to_string(), ZONE_ICON, false),
        ],
        Page::Zones => std::iter::once((Action::Auto, strings.t("clock.btn.zone_auto").to_string(), "find-location-symbolic", auto))
            .chain(zone_rows(current_zone).into_iter().map(|(zone, marked)| (Action::Zone(zone), zone.to_string(), ZONE_ICON, marked)))
            .chain([(Action::OtherZone, strings.t("clock.btn.other_zone").to_string(), "utilities-terminal-symbolic", false),
                (Action::Back, strings.t("common.back").to_string(), "go-previous-symbolic", false)])
            .collect(),
    };
    let rows: Vec<Row> = entries.into_iter().enumerate().map(|(i, (action, text, icon_name, marked))| {
        let y = ROWS_Y + ROW_STEP * i as f64;
        let label_x = PAD + ROW_PAD + ICON + ROW_PAD;
        Row { rect: (PAD, y, INNER, ROW), icon: (PAD + ROW_PAD, y + (ROW - ICON) / 2.0, ICON, ICON),
            label: (label_x, y, PAD + INNER - ROW_PAD - label_x, ROW), action, text, icon_name, marked }
    }).collect();
    // the last row ends without the gap after it
    let status_y = ROWS_Y + ROW_STEP * rows.len() as f64 - GAP + GROUP;
    Scene { page, rows, status: (PAD, status_y, INNER, LINE), height: (status_y + LINE + PAD) as i32 }
}
