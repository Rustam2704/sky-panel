//! The calendar menu behind the panel's date item: a translation of `MonthView` in `desktop/bin/panel-calendar` without GTK.
//! This file: the constants, the calendar arithmetic that does not stop at year 1 or 9999 (days from civil, proleptic
//! Gregorian, astronomical years: 1 BC = 0) and the geometry (`Grid`). `view`: the state machine of the three faces and what
//! is drawn where. The module reads no clock: "today" comes in as an argument.

mod view;
#[cfg(test)]
mod tests;

pub use view::{title_rects, Align, Colour, KeyOutcome, Key, Measure, Mode, Paint, Scroll, Target, TitleWidths, View};

/// (x, y, w, h), like `crate::wayland::kit::R`.
pub type R = (f64, f64, f64, f64);

// Pointer cross strength. Today is a solid plate (alpha 1); the hovered cell gets a third, the two bands are paler still.
pub const CELL_ALPHA: f64 = 1.0 / 3.0;
pub const BAND_ALPHA: f64 = 0.12;
pub const ROWS: usize = 6;
pub const COLS: usize = 7;
/// Owner 24.10: the whole calendar 1.5 times bigger.
pub const SCALE: f64 = 1.5;
pub const FONT_PT: f64 = 11.0 * SCALE;
pub const RADIUS: f64 = 6.0 * SCALE;
/// The year list shows this many years either side of the one being edited.
pub const LIST_AROUND: i64 = 30;
/// Visible rows of the year list: the body below the heading.
pub const LIST_ROWS: usize = ROWS + 1;
/// 6666 BC .. 6767 AD is the owner's range (astronomical years).
pub const MIN_YEAR: i64 = -6665;
pub const MAX_YEAR: i64 = 6767;
/// The Gregorian calendar was introduced in 1582.
pub const PROLEPTIC_BEFORE: i64 = 1583;
pub const PROLEPTIC_NOTE: &str = "Proleptic Gregorian calendar: dates this early are projected backwards";
/// The menus' PAD (`kit::scale::PAD`): the calendar's inner edge (the original's `pad=round(8 * SCALE)` was 12).
pub const PAD: i64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Era { Ad, Bc }

/// `ERAS = ("AD", "BC")`, in this order.
pub const ERAS: [Era; 2] = [Era::Ad, Era::Bc];

impl Era {
    pub fn label(self) -> &'static str {
        match self { Self::Ad => "AD", Self::Bc => "BC" }
    }
}

// --- calendar arithmetic (Python's `//` is floor division: `div_euclid` for a positive divisor) ---

/// Days since 1970-01-01 of a proleptic Gregorian date, any year (floor division keeps BC right).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let (m, d) = (i64::from(m), i64::from(d));
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2).div_euclid(5) + d - 1;
    era * 146097 + yoe * 365 + yoe.div_euclid(4) - yoe.div_euclid(100) + doy - 719468
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe.div_euclid(1460) + doe.div_euclid(36524) - doe.div_euclid(146096)).div_euclid(365);
    let doy = doe - (365 * yoe + yoe.div_euclid(4) - yoe.div_euclid(100));
    let mp = (5 * doy + 2).div_euclid(153);
    let d = doy - (153 * mp + 2).div_euclid(5) + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (yoe + era * 400 + i64::from(m <= 2), m as u32, d as u32)
}

/// Monday = 0; 1970-01-01 (day 0) was a Thursday.
pub fn weekday_of(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// A date in astronomical years, so 6666 BC exists. Orders and hashes as the tuple (year, month, day).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day { pub year: i64, pub month: u32, pub day: u32 }

impl Day {
    pub fn of(year: i64, month: u32, day: u32) -> Day {
        Day { year, month, day }
    }
    pub fn number(self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }
    pub fn weekday(self) -> i64 {
        weekday_of(self.number())
    }
    pub fn plus(self, n: i64) -> Day {
        let (year, month, day) = civil_from_days(self.number() + n);
        Day { year, month, day }
    }
    /// The week belongs to the year of its Thursday.
    pub fn iso_week(self) -> i64 {
        let thursday = self.number() - self.weekday() + 3;
        let year = civil_from_days(thursday).0;
        (thursday - days_from_civil(year, 1, 1)).div_euclid(7) + 1
    }
}

/// 2026, or "44 BC" for the astronomical year -43; `era` also writes "2026 AD".
pub fn year_label(year: i64, era: bool) -> String {
    if year > 0 {
        return if era { format!("{year} AD") } else { year.to_string() };
    }
    format!("{} BC", 1 - year)
}

pub fn era_of(year: i64) -> Era {
    if year > 0 { Era::Ad } else { Era::Bc }
}

/// Displayed year number plus era -> astronomical year, clamped to the allowed range.
pub fn to_astronomical(number: i64, era: Era) -> i64 {
    let year = if era == Era::Ad { number } else { 1 - number };
    year.clamp(MIN_YEAR, MAX_YEAR)
}

/// The dropdown: astronomical years ±30 around the edited one, cut at the ends of the range.
pub fn year_items(center: i64) -> Vec<i64> {
    ((center - LIST_AROUND).max(MIN_YEAR)..=(center + LIST_AROUND).min(MAX_YEAR)).collect()
}

/// Six Monday-first weeks of days covering the month (neighbouring months fill the gaps).
pub fn month_weeks(year: i64, month: u32) -> [[Day; COLS]; ROWS] {
    let first = Day::of(year, month, 1);
    let start = first.plus(-first.weekday());
    std::array::from_fn(|w| std::array::from_fn(|d| start.plus(7 * w as i64 + d as i64)))
}

pub fn shift_month(year: i64, month: u32, step: i64) -> (i64, u32) {
    let index = year * 12 + i64::from(month) - 1 + step;
    (index.div_euclid(12), index.rem_euclid(12) as u32 + 1)
}

pub fn inside(rect: R, x: f64, y: f64) -> bool {
    let (rx, ry, rw, rh) = rect;
    rx <= x && x < rx + rw && ry <= y && y < ry + rh
}

/// Geometry and hit-testing of the month, in pixels. The window is `pad` (16, the menus' PAD) from every edge: from the left
/// the week-number column (`wcol` wide, 0 when the date item turns the numbers off), then the seven day columns `cw` wide,
/// the last one ending `pad` before the right edge. Rows: the heading (`ch`), the weekday names, the six weeks; the window ends
/// `pad` below the last week. The two pickers use the same frame: the heading row, and below it the body (7 rows) for 12 months
/// or the year list. The month-switch arrows are 32 x 32 buttons beside the title, `title_half` (half the widest title) from the
/// middle, so they stay where they are while the month name changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid { pub cw: i64, pub ch: i64, pub pad: i64, pub width: i64, pub height: i64, pub wcol: i64, pub title_half: i64 }

/// The week-number column: two digits of the caption size, left-aligned at the window's left edge.
pub const WEEK_COLUMN: i64 = 32;
/// The month-switch arrow is a square button this big (`kit::scale::BUTTON`) and sits this far from the title.
pub const ARROW: i64 = 32;
const ARROW_GAP: i64 = 8;

impl Grid {
    pub fn new(cw: i64, ch: i64) -> Grid {
        Grid { cw, ch, pad: PAD, width: PAD * 2 + WEEK_COLUMN + cw * COLS as i64, height: PAD * 2 + ch * (ROWS as i64 + 2), wcol: WEEK_COLUMN, title_half: 96 }
    }

    /// `Grid(round(w * 1.7), round(h * 1.5))` from the pixel size of "00" in the calendar font; Python's `round` is half to even.
    pub fn from_text_size(w: i64, h: i64) -> Grid {
        Grid::new((w as f64 * 1.7).round_ties_even() as i64, (h as f64 * 1.5).round_ties_even() as i64)
    }

    /// The same grid without the week-number column: the days start at `pad` and the window is narrower by the column.
    pub fn without_weeks(self) -> Grid {
        Grid { wcol: 0, width: self.width - self.wcol, ..self }
    }

    /// Half the width of the widest title: where the arrows stand.
    pub fn with_title_half(self, half: i64) -> Grid {
        Grid { title_half: half, ..self }
    }

    /// Where the day columns start.
    fn days_x(&self) -> i64 {
        self.pad + self.wcol
    }

    /// The day cell; week 0..5, day 0..6 (Monday first).
    pub fn cell_rect(&self, week: usize, day: usize) -> R {
        let (w, d) = (week as i64, day as i64);
        ((self.days_x() + self.cw * d) as f64, (self.pad + self.ch * (w + 2)) as f64, self.cw as f64, self.ch as f64)
    }

    /// (week, day) under the point, or none outside the day cells.
    pub fn hit(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        let (pad, cw, ch, left) = (self.pad as f64, self.cw as f64, self.ch as f64, self.days_x() as f64);
        let col = ((x - left) / cw).floor() as i64;
        let row = ((y - pad) / ch).floor() as i64 - 2;
        if x < left || y < pad || !((0..ROWS as i64).contains(&row) && (0..COLS as i64).contains(&col)) {
            return None;
        }
        Some((row as usize, col as usize))
    }

    /// The pale cross for a hovered (week, day): the weekday band from the weekday name down to the last week, the week band
    /// from the week number (or the first day) across to the last day, and the cell. Empty when nothing is hovered.
    pub fn highlight(&self, hover: Option<(usize, usize)>) -> Vec<(R, f64)> {
        let Some((week, day)) = hover else { return Vec::new() };
        let top = self.pad + self.ch;
        let column = ((self.days_x() + self.cw * day as i64) as f64, top as f64, self.cw as f64, (self.ch * (ROWS as i64 + 1)) as f64);
        let row = (self.pad as f64, (self.pad + self.ch * (week as i64 + 2)) as f64, (self.wcol + self.cw * COLS as i64) as f64, self.ch as f64);
        vec![(column, BAND_ALPHA), (row, BAND_ALPHA), (self.cell_rect(week, day), CELL_ALPHA)]
    }

    /// Heading: the month-switch arrows beside the title (`step` -1 left, 1 right), 32 x 32 centred in the heading row.
    pub fn arrow_rect(&self, step: i64) -> R {
        let middle = self.width / 2;
        let x = if step < 0 { middle - self.title_half - ARROW_GAP - ARROW } else { middle + self.title_half + ARROW_GAP };
        (x as f64, (self.pad + (self.ch - ARROW) / 2) as f64, ARROW as f64, ARROW as f64)
    }

    /// Month 0..11 in the picker, 4 rows of 3 below the heading: Jan Feb Mar / Apr May Jun / ...
    pub fn month_rect(&self, index: usize) -> R {
        let w = (self.width - 2 * self.pad) as f64 / 3.0;
        let h = (self.ch * (ROWS as i64 + 1)) as f64 / 4.0;
        (self.pad as f64 + w * (index % 3) as f64, (self.pad + self.ch) as f64 + h * (index / 3) as f64, w, h)
    }

    pub fn month_hit(&self, x: f64, y: f64) -> Option<usize> {
        (0..12).find(|i| inside(self.month_rect(*i), x, y))
    }

    /// Year picker: the entry in the heading, from `pad` to the AD button.
    pub fn entry_rect(&self) -> R {
        let left = self.pad as f64;
        (left, self.pad as f64, self.era_rect(Era::Ad).0 - 8.0 - left, self.ch as f64)
    }

    /// Year picker: the two era buttons at the right end of the heading.
    pub fn era_rect(&self, era: Era) -> R {
        let w = self.cw * 7 / 5;
        let bc = self.width - self.pad - w;
        let x = if era == Era::Bc { bc } else { bc - 4 - w };
        (x as f64, self.pad as f64, w as f64, self.ch as f64)
    }

    /// Year picker: list row 0..6 below the heading.
    pub fn list_rect(&self, row: usize) -> R {
        (self.pad as f64, (self.pad + self.ch * (1 + row as i64)) as f64, (self.width - 2 * self.pad) as f64, self.ch as f64)
    }

    pub fn list_hit(&self, x: f64, y: f64) -> Option<usize> {
        let (pad, ch) = (self.pad as f64, self.ch as f64);
        let row = ((y - pad) / ch).floor() as i64 - 1;
        let inside = pad <= x && x < (self.width - self.pad) as f64 && y >= pad && (0..LIST_ROWS as i64).contains(&row);
        inside.then_some(row as usize)
    }
}
