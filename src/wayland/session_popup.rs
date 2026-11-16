//! The panel's own four row session menu.

use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::data::session_menu::{self, Action};
use crate::data::strings::Strings;

mod paint;
mod scene;
use scene::Scene;

pub struct SessionMenu {
    strings: Strings,
    scene: Option<Scene>,
    hover: Option<Action>,
    pressed: Option<Action>,
    focus: Option<usize>,
    runner: Box<dyn FnMut(Action)>,
}

impl Default for SessionMenu {
    fn default() -> Self {
        Self { strings: Strings::load(&|key| std::env::var(key).ok()), scene: None, hover: None, pressed: None, focus: None, runner: Box::new(session_menu::run) }
    }
}

impl SessionMenu {
    fn hit(&self, pos: (f64, f64)) -> Option<Action> { self.scene.as_ref().and_then(|scene| scene.hit(pos)) }
    fn activate(&mut self, action: Action) -> After { (self.runner)(action); After::Close }
}

impl MenuBody for SessionMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        let style = super::kit::style(ui, scene::BASE_PT, ui.sky.foreground, 1.0);
        let widest = Action::ALL.into_iter().map(|action| {
            ui.shape(self.strings.t(&format!("menu.session.{}", action.name())), &style).width
        }).fold(0.0_f64, f64::max);
        let scene = scene::build(&self.strings, widest);
        let size = (scene.width, scene::HEIGHT);
        self.scene = Some(scene);
        size
    }
    fn opened(&mut self) { self.hover = None; self.pressed = None; self.focus = None; }
    fn closed(&mut self) { self.hover = None; self.pressed = None; self.focus = None; }
    fn refresh(&mut self) -> Refresh { Refresh::Same }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => {
                let hit = self.hit(pos);
                let changed = self.hover != hit;
                self.hover = hit;
                (changed, After::Nothing)
            }
            Ev::Leave => (self.hover.take().is_some(), After::Nothing),
            Ev::Cancel => { self.pressed = None; self.hover = None; (true, After::Nothing) }
            Ev::Button { button: Button::Left, down: true, pos } => { self.pressed = self.hit(pos); (false, After::Nothing) }
            Ev::Button { button: Button::Left, down: false, pos } => {
                if let Some(action) = self.pressed.take().filter(|action| Some(*action) == self.hit(pos)) { return (true, self.activate(action)); }
                (false, After::Nothing)
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        if key == MenuKey::Escape { return (false, After::Close); }
        let len = Action::ALL.len();
        match key {
            MenuKey::Tab | MenuKey::Down => self.focus = Some(self.focus.map_or(0, |i| (i + 1) % len)),
            MenuKey::BackTab | MenuKey::Up => self.focus = Some(self.focus.map_or(len - 1, |i| (i + len - 1) % len)),
            MenuKey::Enter | MenuKey::Space => {
                if let Some(action) = self.focus.map(|i| Action::ALL[i]) { return (true, self.activate(action)); }
            }
            _ => {}
        }
        (matches!(key, MenuKey::Tab | MenuKey::Down | MenuKey::BackTab | MenuKey::Up), After::Nothing)
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        if self.scene.is_none() { self.size(ui); }
        paint::render(ui, self.scene.as_ref()?, self.hover, self.focus.map(|i| Action::ALL[i]), dpr)
    }
}

#[cfg(test)]
mod tests;
