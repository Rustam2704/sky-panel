//! `MonthView` without GTK: three faces in one fixed-size box (the days, the 4x3 month picker behind the month name, the year
//! entry with its list behind the year), the key / pointer / wheel rules, and `scene`: what `on_draw` / `draw_year` paint, in
//! their order. Every method that can change what is drawn returns whether it did (the window redraws then).

use super::{
    era_of, inside, month_weeks, to_astronomical, year_items, year_label, Day, Era, Grid, BAND_ALPHA,
    CELL_ALPHA, COLS, ERAS, LIST_ROWS, MAX_YEAR, MIN_YEAR, PROLEPTIC_BEFORE, PROLEPTIC_NOTE, R,
};
use crate::data::strings::Strings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode { Days, Months, Year }

/// What the pointer is over. `Cell` is the original's `hover`; every other variant is its `hot` (the two are never set at once).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// A day cell (week 0..5, day 0..6).
    Cell(usize, usize),
    /// A heading arrow: -1 left, 1 right.
    Arrow(i64),
    MonthName,
    Year,
    /// A month of the picker, 0..11.
    Month(usize),
    Era(Era),
    /// A visible row of the year list, 0..6.
    Row(usize),
}

/// The keys the original looks at. `Enter` is Return or KP_Enter; `Char` is the key's text (GDK `event.string`) when it is
/// none of the named ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key { Left, Right, Up, Down, Escape, Enter, BackSpace, Char(char), Other }

/// `on_key`: `handled` = the original's return value (false only in the days face for anything but Left/Right: the host then
/// closes the menu on Escape); `changed` = the view must be redrawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyOutcome { pub handled: bool, pub changed: bool }

/// The GDK scroll directions: Up/Left go back, Down/Right forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll { Up, Down, Left, Right }

/// The theme colours the original paints with (`rgb("light")`, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour { Light, Foreground, Background, Muted, Dim }

/// `text(..., align)`: `Center` centres the text in the rect both ways; `Left` starts it at the rect's x, centred vertically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align { Center, Left }

/// One drawing step, in the original's order.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    /// `plate`: a rounded rectangle, radius `RADIUS`, the colour at `alpha`.
    Plate { rect: R, colour: Colour, alpha: f64 },
    /// `text`: the calendar font (`THEME['font']` at `FONT_PT`), bold or regular, the colour at alpha 1.
    Text { rect: R, text: String, colour: Colour, bold: bool, align: Align },
    /// A month-switch arrow button (`step` -1 back, 1 forward) in `rect`; `hot` = the pointer is on it.
    Arrow { rect: R, step: i64, hot: bool },
    /// The year entry's caret: a plain (not rounded) rectangle, `Light` at alpha 1.
    Caret { rect: R },
}

/// The width in whole pixels of a string in the calendar font, bold or regular (`layout.get_pixel_size()[0]`; "" is 0).
pub type Measure<'a> = &'a dyn Fn(&str, bool) -> f64;

/// The Pango widths the title needs: the month name, `year_label(year)` and " ", all bold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleWidths { pub month: f64, pub year: f64, pub gap: f64 }

/// `title_rects`: (month rect, year rect) of the clickable pieces of the title, centred as one line. In the month picker only
/// the year is in the heading, centred alone, and the month rect is none.
pub fn title_rects(g: &Grid, mode: Mode, w: TitleWidths) -> (Option<R>, R) {
    let (pad, ch, width) = (g.pad as f64, g.ch as f64, g.width as f64);
    let h = ch * 0.8;
    let y = pad + (ch - h) / 2.0;
    if mode == Mode::Months {
        return (None, ((width - w.year) / 2.0 - 4.0, y, w.year + 8.0, h));
    }
    let x = pad + (width - 2.0 * pad - (w.month + w.gap + w.year)) / 2.0;
    (Some((x - 4.0, y, w.month + 8.0, h)), (x + w.month + w.gap - 4.0, y, w.year + 8.0, h))
}

/// The number the year entry shows for an astronomical year: 2026, or 44 for 44 BC.
fn shown_number(year: i64) -> i64 {
    if year > 0 { year } else { 1 - year }
}

/// `int(self.edit_text)`: the entry holds only digits (it is built from numbers), at most 4 of them.
fn number(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}

fn plate(rect: R, colour: Colour, alpha: f64) -> Paint {
    Paint::Plate { rect, colour, alpha }
}

fn text(rect: R, text: String, colour: Colour, bold: bool) -> Paint {
    Paint::Text { rect, text, colour, bold, align: Align::Center }
}

/// The state of `MonthView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub today: Day,
    pub year: i64,
    pub month: u32,
    pub mode: Mode,
    /// `hover` (a `Cell`) or `hot` (any other target).
    pub pointer: Option<Target>,
    /// Year entry: the digits typed so far.
    pub edit_text: String,
    pub edit_era: Era,
    /// The next digit replaces the number instead of extending it.
    pub fresh: bool,
    /// Index of the first visible year-list row.
    pub list_top: usize,
}

impl View {
    pub fn new(today: Day) -> View {
        View {
            today, year: today.year, month: today.month, mode: Mode::Days, pointer: None,
            edit_text: String::new(), edit_era: Era::Ad, fresh: false, list_top: 0,
        }
    }

    fn changes(&mut self, f: impl FnOnce(&mut View)) -> bool {
        let before = self.clone();
        f(self);
        *self != before
    }

    /// The hovered day cell (the original's `hover`).
    pub fn hover(&self) -> Option<(usize, usize)> {
        match self.pointer { Some(Target::Cell(week, day)) => Some((week, day)), _ => None }
    }

    // --- state ---

    /// Redraw only when the pointer moves to another target: motion inside a cell costs nothing.
    pub fn set_hover(&mut self, target: Option<Target>) -> bool {
        if target == self.pointer { return false; }
        self.pointer = target;
        true
    }

    /// `update_tooltip`: the proleptic note while the shown year is before 1583.
    pub fn tooltip(&self) -> Option<&'static str> {
        (self.year < PROLEPTIC_BEFORE).then_some(PROLEPTIC_NOTE)
    }

    pub fn set_mode(&mut self, mode: Mode) -> bool {
        self.changes(|v| {
            v.mode = mode;
            v.pointer = None;
            if mode == Mode::Year {
                v.edit_text = shown_number(v.year).to_string();
                v.edit_era = era_of(v.year);
                v.fresh = true;
                v.center_list();
            }
        })
    }

    /// Show `year` (clamped) and, when given, `month`, in the days face.
    pub fn go(&mut self, year: i64, month: Option<u32>) -> bool {
        self.changes(|v| {
            v.year = year.clamp(MIN_YEAR, MAX_YEAR);
            if let Some(month) = month { v.month = month; }
            v.mode = Mode::Days;
            v.pointer = None;
        })
    }

    /// A month back or forward; refused past the ends of the range.
    pub fn step(&mut self, delta: i64) -> bool {
        self.changes(|v| {
            let (year, month) = super::shift_month(v.year, v.month, delta);
            if (MIN_YEAR..=MAX_YEAR).contains(&year) {
                (v.year, v.month) = (year, month);
            }
            v.pointer = None;
        })
    }

    pub fn step_year(&mut self, delta: i64) -> bool {
        self.changes(|v| {
            v.year = (v.year + delta).clamp(MIN_YEAR, MAX_YEAR);
            v.pointer = None;
        })
    }

    // --- year entry ---

    /// The astronomical year the entry holds right now (the shown one while it is empty).
    pub fn edit_year(&self) -> i64 {
        if self.edit_text.is_empty() { return self.year; }
        to_astronomical(number(&self.edit_text).max(1), self.edit_era)
    }

    pub fn items(&self) -> Vec<i64> {
        year_items(self.edit_year())
    }

    /// The list with the edited year in its middle row, kept inside the list.
    pub fn center_list(&mut self) -> bool {
        self.changes(|v| {
            let items = v.items();
            let at = items.iter().position(|y| *y == v.edit_year()).unwrap_or(0) as i64;
            v.list_top = (at - (LIST_ROWS / 2) as i64).min(items.len() as i64 - LIST_ROWS as i64).max(0) as usize;
        })
    }

    /// A full field (4 digits) or a fresh one starts over; clamped as it is typed: 9999 reads 6767 (AD) / 6666 (BC).
    pub fn type_digit(&mut self, ch: char) -> bool {
        self.changes(|v| {
            let text = if v.fresh || v.edit_text.chars().count() >= 4 { ch.to_string() } else { format!("{}{ch}", v.edit_text) };
            let top = if v.edit_era == Era::Ad { MAX_YEAR } else { 1 - MIN_YEAR };
            v.edit_text = number(&text).min(top).to_string();
            v.fresh = false;
            v.center_list();
        })
    }

    pub fn set_era(&mut self, era: Era) -> bool {
        self.changes(|v| {
            v.edit_era = era;
            if !v.edit_text.is_empty() {
                let clamped = to_astronomical(number(&v.edit_text).max(1), era);
                v.edit_text = (if clamped <= 0 { clamped.abs() + 1 } else { clamped }).to_string();
            }
            v.center_list();
        })
    }

    /// Validate and clamp what was typed, then show that year.
    pub fn commit_year(&mut self) -> bool {
        let year = self.edit_year();
        self.go(year, None)
    }

    /// `on_key`. Escape in a picker goes back to the days.
    pub fn key(&mut self, key: Key) -> KeyOutcome {
        let before = self.clone();
        let handled = self.on_key(key);
        KeyOutcome { handled, changed: *self != before }
    }

    fn on_key(&mut self, key: Key) -> bool {
        if self.mode == Mode::Days {
            match key {
                Key::Left => self.step(-1),
                Key::Right => self.step(1),
                _ => return false,
            };
            return true;
        }
        if key == Key::Escape {
            self.mode = Mode::Days;
            self.pointer = None;
            return true;
        }
        if self.mode == Mode::Months {
            match key {
                Key::Left => { self.step_year(-1); }
                Key::Right => { self.step_year(1); }
                _ => {}
            }
            return true;
        }
        match key {
            Key::Enter => { self.commit_year(); }
            Key::BackSpace => {
                self.edit_text.pop();
                self.fresh = false;
                self.center_list();
            }
            Key::Up | Key::Down => {
                let year = (self.edit_year() + if key == Key::Up { -1 } else { 1 }).clamp(MIN_YEAR, MAX_YEAR);
                self.edit_text = shown_number(year).to_string();
                self.edit_era = era_of(year);
                self.fresh = false;
                self.center_list();
            }
            Key::Char(c) if c.is_ascii_digit() => { self.type_digit(c); }
            Key::Char(c) if matches!(c.to_ascii_lowercase(), 'a' | 'b') => {
                self.set_era(if c.eq_ignore_ascii_case(&'a') { Era::Ad } else { Era::Bc });
            }
            _ => {}
        }
        true
    }

    // --- pointer ---

    /// What `title_rects` measures: the month name, `year_label(year)` and " ", bold.
    pub fn title_widths(&self, strings: &Strings, measure: Measure) -> TitleWidths {
        TitleWidths {
            month: measure(strings.t(&format!("date.month_nom.{}", self.month)), true),
            year: measure(&year_label(self.year, false), true),
            gap: measure(" ", true),
        }
    }

    /// The target under the point for the current face.
    pub fn target_at(&self, grid: &Grid, strings: &Strings, measure: Measure, x: f64, y: f64) -> Option<Target> {
        if self.mode == Mode::Year {
            if let Some(era) = ERAS.into_iter().find(|era| inside(grid.era_rect(*era), x, y)) {
                return Some(Target::Era(era));
            }
            let len = self.items().len();
            return grid.list_hit(x, y).filter(|row| self.list_top + row < len).map(Target::Row);
        }
        for step in [-1, 1] {
            if inside(grid.arrow_rect(step), x, y) { return Some(Target::Arrow(step)); }
        }
        let (month_rect, year_rect) = title_rects(grid, self.mode, self.title_widths(strings, measure));
        if self.mode == Mode::Months {
            if inside(year_rect, x, y) { return Some(Target::Year); }
            return grid.month_hit(x, y).map(Target::Month);
        }
        if month_rect.is_some_and(|r| inside(r, x, y)) { return Some(Target::MonthName); }
        if inside(year_rect, x, y) { return Some(Target::Year); }
        grid.hit(x, y).map(|(week, day)| Target::Cell(week, day))
    }

    /// `on_motion`: the target under the point becomes the hovered one.
    pub fn motion(&mut self, grid: &Grid, strings: &Strings, measure: Measure, x: f64, y: f64) -> bool {
        let target = self.target_at(grid, strings, measure, x, y);
        self.set_hover(target)
    }

    /// `on_press`: a press on a day cell (or on nothing) changes nothing.
    pub fn press(&mut self, grid: &Grid, strings: &Strings, measure: Measure, x: f64, y: f64) -> bool {
        let target = self.target_at(grid, strings, measure, x, y);
        self.changes(|v| match (v.mode, target) {
            (Mode::Year, Some(Target::Era(era))) => { v.set_era(era); }
            (Mode::Year, Some(Target::Row(row))) => {
                if let Some(year) = v.items().get(v.list_top + row).copied() { v.go(year, None); }
            }
            (Mode::Months, Some(Target::Arrow(step))) => { v.step_year(step); }
            (Mode::Months, Some(Target::Year)) => { v.set_mode(Mode::Year); }
            (Mode::Months, Some(Target::Month(i))) => { v.go(v.year, Some(i as u32 + 1)); }
            (Mode::Days, Some(Target::Arrow(step))) => { v.step(step); }
            (Mode::Days, Some(Target::MonthName)) => { v.set_mode(Mode::Months); }
            (Mode::Days, Some(Target::Year)) => { v.set_mode(Mode::Year); }
            _ => {}
        })
    }

    /// `on_scroll`: days -> a month, months -> a year, year -> the list, kept inside it.
    pub fn scroll(&mut self, direction: Scroll) -> bool {
        let delta = match direction { Scroll::Up | Scroll::Left => -1, Scroll::Down | Scroll::Right => 1 };
        self.changes(|v| match v.mode {
            Mode::Year => {
                let len = v.items().len() as i64;
                v.list_top = (v.list_top as i64 + delta).min(len - LIST_ROWS as i64).max(0) as usize;
            }
            Mode::Months => { v.step_year(delta); }
            Mode::Days => { v.step(delta); }
        })
    }

    /// The host's `refresh()` on every re-opening: today recomputed, its month shown in the days face, the pointer cleared. The
    /// year entry's text, era, `fresh` and list position stay as they were.
    pub fn reopen(&mut self, today: Day) -> bool {
        self.changes(|v| {
            v.today = today;
            (v.year, v.month) = (today.year, today.month);
            v.mode = Mode::Days;
            v.pointer = None;
        })
    }

    /// The day changed under an open calendar (either way: the clock can be set back). The month on screen follows only when
    /// it was the month of the old "today" in the days face; a month the user turned to stays. False on the same day.
    pub fn follow_today(&mut self, today: Day) -> bool {
        self.changes(|v| {
            let following = v.mode == Mode::Days && (v.year, v.month) == (v.today.year, v.today.month);
            v.today = today;
            if following { (v.year, v.month) = (today.year, today.month); }
        })
    }

    // --- drawing ---

    /// `on_draw` / `draw_year` as a list of paints, in their order. `measure` gives the Pango widths the original takes (the
    /// title pieces and the year entry's text, for the caret).
    pub fn scene(&self, grid: &Grid, strings: &Strings, measure: Measure) -> Vec<Paint> {
        let g = grid;
        let mut out = Vec::new();
        if self.mode == Mode::Year {
            self.draw_year(g, measure, &mut out);
            return out;
        }
        let hot = self.pointer;
        for (rect, alpha) in g.highlight(self.hover()) {
            out.push(plate(rect, Colour::Light, alpha));
        }
        for step in [-1, 1] {
            out.push(Paint::Arrow { rect: g.arrow_rect(step), step, hot: hot == Some(Target::Arrow(step)) });
        }
        let (month_rect, year_rect) = title_rects(g, self.mode, self.title_widths(strings, measure));
        let (pad, cw, ch, width) = (g.pad as f64, g.cw as f64, g.ch as f64, g.width as f64);
        if self.mode == Mode::Days {
            if let (Some(rect), Some(Target::MonthName)) = (month_rect, hot) { out.push(plate(rect, Colour::Light, CELL_ALPHA)); }
            if hot == Some(Target::Year) { out.push(plate(year_rect, Colour::Light, CELL_ALPHA)); }
            if let Some(rect) = month_rect {
                out.push(text(rect, strings.t(&format!("date.month_nom.{}", self.month)).to_string(), Colour::Foreground, true));
            }
            out.push(text(year_rect, year_label(self.year, false), Colour::Foreground, true));
        } else {
            if hot == Some(Target::Year) { out.push(plate(year_rect, Colour::Light, CELL_ALPHA)); }
            out.push(text((pad, pad, width - 2.0 * pad, ch), year_label(self.year, false), Colour::Foreground, true));
            for i in 0..12 {
                let rect = g.month_rect(i);
                let inner = (rect.0 + 3.0, rect.1 + 3.0, rect.2 - 6.0, rect.3 - 6.0);
                if hot == Some(Target::Month(i)) { out.push(plate(inner, Colour::Light, CELL_ALPHA)); }
                let now = i as u32 + 1 == self.month;
                let name = strings.t(&format!("date.month_abbr.{}", i + 1)).to_string();
                out.push(text(rect, name, if now { Colour::Light } else { Colour::Foreground }, now));
            }
            return out;
        }
        for d in 0..COLS {
            let name: String = strings.t(&format!("date.week_abbr.{}", d + 1)).chars().take(2).collect();
            out.push(text((pad + g.wcol as f64 + cw * d as f64, pad + ch, cw, ch), name, Colour::Muted, false));
        }
        for (w, week) in month_weeks(self.year, self.month).iter().enumerate() {
            if g.wcol > 0 {
                let rect = (pad, pad + ch * (w + 2) as f64, g.wcol as f64, ch);
                out.push(Paint::Text { rect, text: week[0].iso_week().to_string(), colour: Colour::Dim, bold: false, align: Align::Left });
            }
            for (d, day) in week.iter().enumerate() {
                let rect = g.cell_rect(w, d);
                if *day == self.today {
                    out.push(plate(rect, Colour::Light, 1.0));
                    out.push(text(rect, day.day.to_string(), Colour::Background, true));
                } else {
                    out.push(text(rect, day.day.to_string(), if day.month == self.month { Colour::Foreground } else { Colour::Dim }, false));
                }
            }
        }
        out
    }

    fn draw_year(&self, g: &Grid, measure: Measure, out: &mut Vec<Paint>) {
        let hot = self.pointer;
        let entry = g.entry_rect();
        out.push(plate(entry, Colour::Light, BAND_ALPHA));
        let w = measure(&self.edit_text, true);
        out.push(Paint::Text {
            rect: (entry.0 + 8.0, entry.1, entry.2 - 8.0, entry.3), text: self.edit_text.clone(), colour: Colour::Foreground,
            bold: true, align: Align::Left,
        });
        let ch = g.ch as f64;
        out.push(Paint::Caret { rect: (entry.0 + 8.0 + w + 1.0, entry.1 + ch * 0.2, 2.0, ch * 0.6) });
        for era in ERAS {
            let rect = g.era_rect(era);
            if era == self.edit_era {
                out.push(plate(rect, Colour::Light, 1.0));
                out.push(text(rect, era.label().into(), Colour::Background, true));
            } else {
                if hot == Some(Target::Era(era)) { out.push(plate(rect, Colour::Light, CELL_ALPHA)); }
                out.push(text(rect, era.label().into(), Colour::Muted, false));
            }
        }
        let items = self.items();
        let edited = self.edit_year();
        for row in 0..LIST_ROWS {
            let Some(&year) = items.get(self.list_top + row) else { break };
            let rect = g.list_rect(row);
            if hot == Some(Target::Row(row)) { out.push(plate(rect, Colour::Light, CELL_ALPHA)); }
            let now = year == edited;
            out.push(text(rect, year_label(year, true), if now { Colour::Light } else { Colour::Foreground }, now));
        }
    }
}
