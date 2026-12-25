//! One layout of the language menu for painting and hit testing.

use crate::wayland::kit::scale::{BUTTON, GAP, OPTICAL, PAD, ROW};
use crate::wayland::kit::{R, inside, row_plate};

/// The names of the layouts.
pub use crate::wayland::kit::scale::TITLE_PT as ROW_PT;
/// The menu grows with its longest name between these two.
const MIN_WIDTH: f64 = 236.0;
const MAX_WIDTH: f64 = 380.0;
/// The frame of a code: as wide as the widest code needs, not narrower than this.
const BADGE_WIDTH: f64 = 38.0;
const BADGE_HEIGHT: f64 = 24.0;
/// Between the frame and its letters, on each side.
const BADGE_PAD: f64 = 7.0;
/// Between the frame and the name.
const NAME_GAP: f64 = 12.0;
/// Under the last row: its plate, not its text, ends the menu.
const BOTTOM: f64 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Layout(usize), Gear }

#[derive(Clone, Debug, PartialEq)]
pub struct Row { pub rect: R, pub badge: R, pub label: R, pub code: String, pub name: String }

#[derive(Clone, Debug, PartialEq)]
pub struct Scene { pub caption: R, pub gear: R, pub rows: Vec<Row>, pub width: i32, pub height: i32 }

impl Scene {
    pub fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        if inside(self.gear, pos) { return Some(Hit::Gear); }
        self.rows.iter().position(|row| inside(row.rect, pos)).map(Hit::Layout)
    }
    pub fn rect(&self, hit: Hit) -> Option<R> {
        match hit { Hit::Gear => Some(self.gear), Hit::Layout(i) => self.rows.get(i).map(|row| row.rect) }
    }
}

/// `rows`: code and long name of each layout; `codes` and `names`: the widest of each.
pub fn build(rows: Vec<(String, String)>, codes: f64, names: f64) -> Scene {
    let badge = (codes + 2.0 * BADGE_PAD).ceil().max(BADGE_WIDTH);
    let label_x = PAD + badge + NAME_GAP;
    let width = (label_x + names + PAD).ceil().clamp(MIN_WIDTH, MAX_WIDTH);
    let gear = (width - PAD + OPTICAL - BUTTON, PAD, BUTTON, BUTTON);
    let rows_y = PAD + BUTTON + GAP;
    let rows: Vec<Row> = rows.into_iter().enumerate().map(|(i, (code, name))| {
        let y = rows_y + (ROW + GAP) * i as f64;
        Row { rect: row_plate(width, y, ROW), badge: (PAD, y + (ROW - BADGE_HEIGHT) / 2.0, badge, BADGE_HEIGHT), label: (label_x, y, width - PAD - label_x, ROW), code, name }
    }).collect();
    // without a layout the head stands alone
    let height = rows.last().map_or(PAD + BUTTON + PAD, |row| row.rect.1 + row.rect.3 + BOTTOM);
    Scene { caption: (PAD, PAD, gear.0 - PAD, BUTTON), gear, rows, width: width as i32, height: height as i32 }
}
