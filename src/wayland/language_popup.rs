//! The panel's own menu of the keyboard layouts, behind the bar's layout item: a row per layout in its own colour, the one in force
//! marked. The list and the index are `dbus::keyboard::State`'s (the panel's one copy, handed over at the opening and at each of its
//! changes); a click asks for the layout and closes the menu (`After::Layout`).

use std::collections::BTreeMap;

use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::kit::{self, Hint, R};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::data::strings::Strings;
use crate::dbus::keyboard;
use crate::items::layout::badge_code;

mod paint;
mod scene;
use scene::{Hit, Scene};

pub struct LanguageMenu {
    strings: Strings,
    layouts: keyboard::State,
    /// The colour of each code ("EN", "RU", "UA"), read before each opening; a code without one is in the secondary tone.
    pub(crate) colours: BTreeMap<String, [u8; 3]>,
    scene: Option<Scene>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    focus: Option<usize>,
}

impl Default for LanguageMenu {
    fn default() -> Self {
        Self { strings: Strings::load(&|key| std::env::var(key).ok()), layouts: keyboard::State::default(), colours: BTreeMap::new(), scene: None, hover: None, pressed: None, focus: None }
    }
}

/// The code of a layout: the bar's badge, or KWin's short name in capitals for a layout without a badge.
fn code(short: &str) -> String { badge_code(short).map_or_else(|| short.to_uppercase(), str::to_string) }

impl LanguageMenu {
    /// KWin's list or index moved (or the menu is about to open). True when the menu looks different now.
    pub(crate) fn set_state(&mut self, state: &keyboard::State) -> bool {
        if self.layouts == *state { return false; }
        if self.layouts.list() != state.list() { self.forget(); self.scene = None; }
        self.layouts = state.clone();
        true
    }
    fn forget(&mut self) { self.hover = None; self.pressed = None; self.focus = None; }
    fn hit(&self, pos: (f64, f64)) -> Option<Hit> { self.scene.as_ref().and_then(|scene| scene.hit(pos)) }
    /// The rows from the top, then the gear.
    fn focused(&self) -> Option<Hit> {
        let rows = self.layouts.list().len();
        self.focus.map(|i| if i < rows { Hit::Layout(i) } else { Hit::Gear })
    }
    fn activate(&self, hit: Hit) -> After {
        match hit {
            Hit::Gear => After::Run(vec!["systemsettings".into(), "kcm_keyboard".into()]),
            Hit::Layout(i) => u32::try_from(i).map_or(After::Close, After::Layout),
        }
    }
}

impl MenuBody for LanguageMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        let name = kit::style(ui, scene::ROW_PT, ui.sky.foreground, 1.0);
        let letters = paint::code_style(ui, ui.sky.foreground, 1.0);
        let rows: Vec<(String, String)> = self.layouts.list().iter().map(|l| (code(&l.short), l.long.clone())).collect();
        let widest = |ui: &mut Ui, texts: &mut dyn Iterator<Item = &String>, style| texts.map(|t| ui.shape(t, style).width).fold(0.0, f64::max);
        let codes = widest(ui, &mut rows.iter().map(|r| &r.0), &letters);
        let names = widest(ui, &mut rows.iter().map(|r| &r.1), &name);
        let scene = scene::build(rows, codes, names);
        let size = (scene.width, scene.height);
        self.scene = Some(scene);
        size
    }
    fn opened(&mut self) { self.forget(); }
    fn closed(&mut self) { self.forget(); }
    fn refresh(&mut self) -> Refresh { Refresh::Same }
    /// A layout added or removed while the menu is open changes its height.
    fn follows_size(&self) -> bool { true }
    fn hint(&self) -> Option<Hint> {
        let gear = self.hover.filter(|hit| *hit == Hit::Gear).and_then(|hit| self.scene.as_ref()?.rect(hit))?;
        Some(Hint { rect: gear, title: self.strings.t("language.settings").to_string(), note: String::new() })
    }
    fn focus_rect(&self) -> Option<R> { self.scene.as_ref()?.rect(self.focused()?) }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => {
                let hit = self.hit(pos);
                let changed = self.hover != hit;
                self.hover = hit;
                (changed, After::Nothing)
            }
            Ev::Leave => (self.hover.take().is_some(), After::Nothing),
            Ev::Cancel => { self.pressed = None; (self.hover.take().is_some(), After::Nothing) }
            Ev::Button { button: Button::Left, down: true, pos } => { self.pressed = self.hit(pos); (false, After::Nothing) }
            Ev::Button { button: Button::Left, down: false, pos } => {
                match self.pressed.take().filter(|pressed| Some(*pressed) == self.hit(pos)) {
                    Some(hit) => (true, self.activate(hit)),
                    None => (false, After::Nothing),
                }
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        let len = self.layouts.list().len() + 1;
        match key {
            MenuKey::Escape => (false, After::Close),
            MenuKey::Tab | MenuKey::Down => { self.focus = Some(self.focus.map_or(0, |i| (i + 1) % len)); (true, After::Nothing) }
            MenuKey::BackTab | MenuKey::Up => { self.focus = Some(self.focus.map_or(len - 1, |i| (i + len - 1) % len)); (true, After::Nothing) }
            MenuKey::Enter | MenuKey::Space => self.focused().map_or((false, After::Nothing), |hit| (true, self.activate(hit))),
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        if self.scene.is_none() { self.size(ui); }
        let state = paint::State { current: self.layouts.layout() as usize, hover: self.hover, focus: self.focused(), colours: &self.colours };
        paint::render(ui, self.scene.as_ref()?, self.strings.t("language.caption"), &state, dpr)
    }
}

#[cfg(test)]
mod tests;
