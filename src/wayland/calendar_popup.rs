//! The panel's own calendar menu behind the date item: the window body of `MonthView` (`desktop/bin/panel-calendar`). The
//! logic, the geometry and what is drawn in which order are `data::calendar`; this file sizes the window, measures the font
//! with the panel's text engine, feeds the view the pointer, the wheel and the keys, and `paint` draws the view's scene.

use std::collections::HashMap;

use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::notches::Notches;
use crate::data::calendar::{self, Day, Grid, Key, Mode, Scroll, View};
use crate::data::strings::Strings;

mod paint;

/// The local date now (`crate::data::clock::local`): "today" of every opening.
fn today_now() -> Option<Day> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let local = crate::data::clock::local(i64::try_from(secs).ok()?)?;
    Some(Day::of(i64::from(local.date.year), local.date.month, local.date.day))
}

/// The grid, and the calendar font measured once per opening with the panel's engine: the widths the view asks for
/// (`View::title_widths`, the year entry's caret) - the twelve month names whole, everything else as the sum of its
/// characters' advances. The pointer is handled without the engine at hand, so the widths are kept here: one table for the
/// hit rects and the picture.
struct Metrics {
    grid: Grid,
    words: HashMap<(String, bool), f64>,
    advances: HashMap<(char, bool), f64>,
}

/// The cell size comes from the pixel size of "00" in that font, regular weight: GTK measured 24 x 23, which gives the cell
/// 41 x 34 (`Grid::from_text_size(24, 23)`). The panel's engine gives "00" 24.19 x 26 at this font (its line height is the
/// face's ascent + descent, 26, where Pango's is 23), which would make the cell 41 x 39: the GTK numbers are kept.
const GTK_ZEROS: (i64, i64) = (24, 23);

/// Where Pango put a line of the calendar font (Consolas at 22 px, regular and bold): its line box is 23 px high with the
/// baseline 17 px below its top - the face's FreeType size metrics at 22 px, ascender and descender each rounded up to a
/// whole pixel (17 + 6; the 23 of `GTK_ZEROS` is the same box). The engine's line box is Qt's (26 px, baseline at its
/// ascent), so the painter places the texts on this baseline itself. Constants, because the engine keeps the FreeType size
/// metrics inside `render/text/ft.rs` and exposes only Qt's ascent and descent.
const PANGO_ASCENT: f64 = 17.0;
const PANGO_LINE_HEIGHT: f64 = 23.0;

/// Every character a measured text other than a month name can hold: `year_label(year, false)` and the entry's digits.
const MEASURED_CHARS: &str = "0123456789 ABCD";

impl Metrics {
    fn new(ui: &mut Ui, strings: &Strings, week_numbers: bool) -> Metrics {
        let style = |ui: &Ui, bold: bool| {
            let mut style = super::kit::style(ui, calendar::FONT_PT, ui.sky.foreground, 1.0);
            style.bold = bold;
            style
        };
        let mut words = HashMap::new();
        let mut advances = HashMap::new();
        for bold in [false, true] {
            let style = style(ui, bold);
            for month in 1..=12 {
                let name = strings.t(&format!("date.month_nom.{month}")).to_string();
                let width = ui.shape(&name, &style).width;
                words.insert((name, bold), width);
            }
            for c in MEASURED_CHARS.chars() {
                advances.insert((c, bold), ui.shape(&c.to_string(), &style).width);
            }
        }
        // the arrows stand beside the widest title (a month name, a space, four digits, the 4 px the title's rect adds), so they
        // do not move while the month name changes
        let widest = (1..=12).map(|month| words[&(strings.t(&format!("date.month_nom.{month}")).to_string(), true)].round()).fold(0.0, f64::max);
        let year = 4.0 * advances[&('0', true)];
        let half = ((widest + advances[&(' ', true)] + year) / 2.0).ceil() as i64 + 4;
        let mut grid = Grid::from_text_size(GTK_ZEROS.0, GTK_ZEROS.1).with_title_half(half);
        if !week_numbers { grid = grid.without_weeks(); }
        Metrics { grid, words, advances }
    }

    /// `layout.get_pixel_size()[0]`: the width in whole pixels, bold or regular; "" is 0.
    fn measure(&self, text: &str, bold: bool) -> f64 {
        if let Some(width) = self.words.get(&(text.to_string(), bold)) {
            return width.round();
        }
        text.chars().map(|c| self.advances.get(&(c, bold)).copied().unwrap_or(0.0)).fold(0.0, |sum, w| sum + w).round()
    }

    fn size(&self) -> (i32, i32) {
        (self.grid.width as i32, self.grid.height as i32)
    }
}

pub struct CalendarMenu {
    strings: Strings,
    view: View,
    metrics: Option<Metrics>,
    clock: fn() -> Option<Day>,
    /// The date item's `week_numbers` (`own_menu` sets it at every opening, from the one place the setting lives).
    pub week_numbers: bool,
    /// what is left of a wheel step, down and across
    wheel_v: Notches,
    wheel_h: Notches,
}

impl Default for CalendarMenu {
    fn default() -> Self {
        let strings = Strings::load(&|key| std::env::var(key).ok());
        let view = View::new(today_now().unwrap_or(Day::of(1970, 1, 1)));
        Self { strings, view, metrics: None, clock: today_now, week_numbers: true, wheel_v: Notches::default(), wheel_h: Notches::default() }
    }
}

impl CalendarMenu {
    fn motion(&mut self, pos: (f64, f64)) -> bool {
        let Some(m) = self.metrics.as_ref() else { return false };
        let (x, y) = pos;
        self.view.motion(&m.grid, &self.strings, &|text: &str, bold: bool| m.measure(text, bold), x, y)
    }

    fn press(&mut self, pos: (f64, f64)) -> bool {
        let Some(m) = self.metrics.as_ref() else { return false };
        let (x, y) = pos;
        self.view.press(&m.grid, &self.strings, &|text: &str, bold: bool| m.measure(text, bold), x, y)
    }

    /// One `scroll` per whole wheel step (positive = away from the user = `back`).
    fn wheel(&mut self, count: i32, back: Scroll, forward: Scroll) -> bool {
        let direction = if count > 0 { back } else { forward };
        let mut changed = false;
        for _ in 0..count.unsigned_abs() { changed |= self.view.scroll(direction); }
        changed
    }
}

impl MenuBody for CalendarMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        let metrics = Metrics::new(ui, &self.strings, self.week_numbers);
        let size = metrics.size();
        self.metrics = Some(metrics);
        size
    }
    fn opened(&mut self) {
        let today = (self.clock)().unwrap_or(self.view.today);
        self.view.reopen(today);
    }
    fn closed(&mut self) { self.view.set_hover(None); }
    fn refresh(&mut self) -> Refresh { Refresh::Same }
    fn tick(&mut self) -> bool {
        (self.clock)().is_some_and(|today| self.view.follow_today(today))
    }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        let changed = match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => self.motion(pos),
            Ev::Leave | Ev::Cancel => self.view.set_hover(None),
            // the original acts in `on_press`
            Ev::Button { button: Button::Left, down: true, pos } => self.press(pos),
            Ev::Wheel { steps, .. } => { let count = self.wheel_v.take(steps); self.wheel(count, Scroll::Up, Scroll::Down) },
            Ev::WheelX { steps, .. } => { let count = self.wheel_h.take(steps); self.wheel(count, Scroll::Left, Scroll::Right) },
            _ => false,
        };
        (changed, After::Nothing)
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        let key = match key {
            MenuKey::Left => Key::Left,
            MenuKey::Right => Key::Right,
            MenuKey::Up => Key::Up,
            MenuKey::Down => Key::Down,
            MenuKey::Escape => Key::Escape,
            MenuKey::Enter => Key::Enter,
            MenuKey::BackSpace => Key::BackSpace,
            MenuKey::Char(c) => Key::Char(c),
            MenuKey::Space | MenuKey::Tab | MenuKey::BackTab | MenuKey::Other => Key::Other,
        };
        let outcome = self.view.key(key);
        // the days face does not take Escape: the host closes the menu then
        if !outcome.handled && key == Key::Escape { return (false, After::Close); }
        (outcome.changed, After::Nothing)
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        if self.metrics.is_none() { self.size(ui); }
        let m = self.metrics.as_ref()?;
        let scene = self.view.scene(&m.grid, &self.strings, &|text: &str, bold: bool| m.measure(text, bold));
        // the weekday of each column of the days face, as the grid of this month has them
        let columns = (self.view.mode == Mode::Days).then(|| calendar::month_weeks(self.view.year, self.view.month)[0].map(Day::weekday));
        paint::render(ui, m.size(), &m.grid, columns, &scene, dpr)
    }
}

#[cfg(test)]
mod tests;
