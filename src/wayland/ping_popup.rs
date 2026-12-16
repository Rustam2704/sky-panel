//! The panel's own ping details and speed test menu.

use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::data::netq::{Frame, Tone};
use crate::data::{speedtest, strings::Strings};

mod paint;
mod scene;
use scene::Scene;

pub struct PingMenu {
    strings: Strings,
    lines: [String; 2],
    table: scene::Table,
    gateway: Option<String>,
    tone: Tone,
    scene: Option<Scene>,
    hover: bool,
    pressed: bool,
    focus: bool,
    runner: Box<dyn FnMut()>,
}

impl Default for PingMenu {
    fn default() -> Self {
        let strings = Strings::load(&|key| std::env::var(key).ok());
        let lines = scene::lines(&strings, None);
        let table = scene::table(&strings, None);
        Self { strings, lines, table, gateway: None, tone: scene::tone(None), scene: None, hover: false, pressed: false, focus: false, runner: Box::new(speedtest::run) }
    }
}

impl PingMenu {
    pub fn set_state(&mut self, frame: Option<&Frame>) -> bool {
        self.gateway = frame.and_then(|f| f.gateway.clone());
        let lines = scene::lines(&self.strings, frame);
        let table = scene::table(&self.strings, frame);
        let tone = scene::tone(frame);
        if lines == self.lines && table == self.table && tone == self.tone { return false; }
        self.lines = lines.clone();
        self.table = table.clone();
        self.tone = tone;
        if let Some(scene) = self.scene.as_mut() { scene.verdict = lines[0].clone(); scene.speed = lines[1].clone(); scene.table = table; scene.tone = tone; }
        true
    }
    fn hit(&self, pos: (f64, f64)) -> bool { self.scene.as_ref().is_some_and(|scene| scene.hit(pos)) }
    fn activate(&mut self) -> After { (self.runner)(); After::Close }
}

impl MenuBody for PingMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        use super::kit::{style, text_button_width};
        let mut number = style(ui, scene::BODY_PT, ui.sky.foreground, 1.0);
        number.tabular_figures = true;
        let label_style = style(ui, scene::BODY_PT, ui.sky.foreground, 1.0);
        let verdict = style(ui, scene::VERDICT_PT, ui.sky.foreground, 1.0);
        let caption = style(ui, scene::CAPTION_PT, ui.sky.foreground, 1.0);
        let label = self.strings.t("net.speed_run").to_string();
        let button = text_button_width(ui, &label);
        // the verdict and the last speed test change; the table is taken at its widest (888 ms, 100 % loss) so that it does not
        // move with the readings
        let stable = scene::stable_table(&self.strings, self.gateway.as_deref());
        let mut columns = [0.0_f64; 4];
        for row in &stable.rows {
            columns[0] = columns[0].max(ui.shape(&row.label, &label_style).width);
            if let scene::Values::Cells(cells) = &row.values {
                for (i, cell) in cells.iter().enumerate() { columns[1 + i] = columns[1 + i].max(ui.shape(cell, &number).width); }
            }
        }
        if let Some(headers) = &stable.headers {
            for (i, header) in headers.iter().enumerate() { columns[1 + i] = columns[1 + i].max(ui.shape(header, &caption).width); }
        }
        let table = columns.iter().sum::<f64>() + 3.0 * scene::COLUMN_GAP;
        let mut content = ui.shape(&self.lines[0], &verdict).width + scene::DOT + scene::DOT_GAP;
        content = content.max(ui.shape(&self.lines[1], &caption).width).max(table).max(button);
        let scene = scene::build(&self.lines, self.table.clone(), label, columns, content, button, self.tone);
        let size = (scene.width, scene.height);
        self.scene = Some(scene);
        size
    }
    fn opened(&mut self) { self.hover = false; self.pressed = false; self.focus = false; }
    fn closed(&mut self) { self.hover = false; self.pressed = false; self.focus = false; self.scene = None; }
    fn refresh(&mut self) -> Refresh { Refresh::Same }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => {
                let hit = self.hit(pos);
                let changed = self.hover != hit;
                self.hover = hit;
                (changed, After::Nothing)
            }
            Ev::Leave => (std::mem::take(&mut self.hover), After::Nothing),
            Ev::Cancel => { self.pressed = false; self.hover = false; (true, After::Nothing) }
            Ev::Button { button: Button::Left, down: true, pos } => { self.pressed = self.hit(pos); (false, After::Nothing) }
            Ev::Button { button: Button::Left, down: false, pos } => {
                if std::mem::take(&mut self.pressed) && self.hit(pos) { return (true, self.activate()); }
                (false, After::Nothing)
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        match key {
            MenuKey::Escape => (false, After::Close),
            MenuKey::Tab | MenuKey::Down | MenuKey::BackTab | MenuKey::Up => {
                let changed = !self.focus;
                self.focus = true;
                (changed, After::Nothing)
            }
            MenuKey::Enter | MenuKey::Space if self.focus => (true, self.activate()),
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        if self.scene.is_none() { self.size(ui); }
        paint::render(ui, self.scene.as_ref()?, self.hover, self.focus, dpr)
    }
    /// The speed test line comes and goes with the last result: the window follows.
    fn follows_size(&self) -> bool { true }
}

#[cfg(test)]
mod tests;
