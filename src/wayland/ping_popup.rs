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
    lines: [String; 4],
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
        Self { strings, lines, gateway: None, tone: scene::tone(None), scene: None, hover: false, pressed: false, focus: false, runner: Box::new(speedtest::run) }
    }
}

impl PingMenu {
    pub fn set_state(&mut self, frame: Option<&Frame>) -> bool {
        self.gateway = frame.and_then(|f| f.gateway.clone());
        let lines = scene::lines(&self.strings, frame);
        let tone = scene::tone(frame);
        if lines == self.lines && tone == self.tone { return false; }
        self.lines = lines.clone();
        self.tone = tone;
        if let Some(scene) = self.scene.as_mut() { scene.lines = lines; scene.tone = tone; }
        true
    }
    fn hit(&self, pos: (f64, f64)) -> bool { self.scene.as_ref().is_some_and(|scene| scene.hit(pos)) }
    fn activate(&mut self) -> After { (self.runner)(); After::Close }
}

impl MenuBody for PingMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        let mut measured = super::kit::style(ui, scene::BODY_PT, ui.sky.foreground, 1.0);
        measured.tabular_figures = true;
        let verdict = super::kit::style(ui, scene::VERDICT_PT, ui.sky.foreground, 1.0);
        let caption = super::kit::style(ui, scene::CAPTION_PT, ui.sky.foreground, 1.0);
        let stable = scene::stable_lines(&self.strings, self.gateway.as_deref());
        let label = self.strings.t("net.speed_run").to_string();
        let button_text = ui.shape(&label, &measured).width;
        // the verdict and the last speed test change; the two measured lines are taken at their widest
        let mut content = ui.shape(&self.lines[0], &verdict).width + scene::DOT + scene::DOT_GAP;
        content = content.max(ui.shape(&self.lines[3], &caption).width);
        for text in self.lines[1..3].iter().chain(stable.iter()) { content = content.max(ui.shape(text, &measured).width); }
        content = content.max(button_text + 32.0);
        let scene = scene::build(self.lines.clone(), label, content, button_text, self.tone);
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
