//! One layout of the clock menu for painting and hit testing (`timemenu.py` `View`, measured off-screen at scale 1).

use crate::data::strings::Strings;
use crate::data::time_menu::zone_rows;
use crate::wayland::kit::{R, inside};

pub const WIDTH: i32 = 432;
pub const BASE_PT: f64 = 10.0;
pub const SMALL_PT: f64 = 9.0;
/// The panel font's size of the date (`Diablo 18`).
pub const DATE_PT: f64 = 18.0;
pub const FACE: R = (16.0, 16.0, 372.0, 88.0);
pub const DATE: R = (16.0, 116.0, 397.0, 25.0);
pub const ZONE: R = (16.0, 153.0, 397.0, 13.0);
const ROWS_Y: f64 = 178.0;
const ROW_STEP: f64 = 50.0;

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
        Row { rect: (16.0, y, 397.0, 38.0), icon: (29.0, y + 7.0, 24.0, 24.0), label: (65.0, y, 335.0, 38.0), action, text, icon_name, marked }
    }).collect();
    let status_y = ROWS_Y + ROW_STEP * rows.len() as f64;
    Scene { page, rows, status: (16.0, status_y, 397.0, 13.0), height: (status_y + 13.0 + 16.0) as i32 }
}
