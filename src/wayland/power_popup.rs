//! The panel's power menu, backed by the single session power worker.

use std::collections::BTreeMap;
use std::sync::Arc;

use calloop::channel::{self, Channel};
use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::kit::{Hint, R};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::notches::Notches;
use crate::data::power_menu::{Display, Mode, PowerCommand, PowerHandle, PowerSnapshot, SystemPowerBus};
use crate::data::screens::OutputFacts;
use crate::data::strings::Strings;
use crate::log;

mod paint;
mod scene;
pub(crate) use scene::MODES;
use scene::{Hit, Scene, View};

pub struct PowerMenu {
    handle: Option<PowerHandle>,
    snapshot: PowerSnapshot,
    strings: Strings,
    warning: Option<Hit>,
    /// The screen whose slider is held, by name (the snapshot's list changes under a drag), and the step shown on it
    dragging: Option<(String, u32)>,
    /// `PowerSnapshot::refused` when the last brightness was asked for: another number means a refusal has come since.
    refused_before: u64,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    /// The control the keyboard is on, by what it is and not by its place: rows come and go with the snapshot.
    focus: Option<Hit>,
    /// what is left of a step the wheel has begun
    wheel: Notches,
    /// What the application reads before each opening: every screen KWin knows, whether the ScreenPad has a backlight, and the
    /// battery item's chosen pictures by slot key. The icons and the touchscreens' names stand on them.
    pub(crate) facts: Vec<OutputFacts>,
    pub(crate) screenpad: bool,
    pub(crate) icons: BTreeMap<String, String>,
    /// The widths of the confirmation's two buttons (turn off, cancel): the width of their texts in the menu's font, measured
    /// when the menu is sized and drawn (the scene has no font); the numbers before the first measurement stand for tests only.
    buttons: [f64; 2],
    /// the wheel over the bar's battery, its whole notches
    pub(crate) notches: Notches,
    #[cfg(test)]
    sent: Vec<PowerCommand>,
}

impl Default for PowerMenu {
    fn default() -> Self {
        Self { handle: None, snapshot: PowerSnapshot::default(), strings: Strings::english(), warning: None, dragging: None, refused_before: 0, hover: None, pressed: None, focus: None, wheel: Notches::default(), facts: Vec::new(), screenpad: false, icons: BTreeMap::new(), buttons: [96.0, 84.0], notches: Notches::default(), #[cfg(test)] sent: Vec::new() }
    }
}

impl PowerMenu {
    fn size_now(&self) -> (i32, i32) { (scene::WIDTH, self.scene().height) }
    pub fn ensure_worker(&mut self, loop_handle: &calloop::LoopHandle<'static, super::app::App>) {
        if self.handle.is_some() { return; }
        self.strings = Strings::load(&|key| std::env::var(key).ok());
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg(()) = event { app.own_menu_woke(); }
        }) {
            log::error("power-menu", &[("state", "wake-failed"), ("error", &e.to_string())]);
            return;
        }
        self.handle = Some(PowerHandle::new(Arc::new(SystemPowerBus::new()), Box::new(move || { let _ = tx.send(()); })));
    }

    fn scene(&self) -> Scene {
        scene::build(&View { snapshot: &self.snapshot, warning: self.warning.clone(), dragging: self.dragging.as_ref().map(|(name, level)| (name.as_str(), *level)), facts: &self.facts, screenpad: self.screenpad, icons: &self.icons, buttons: self.buttons }, &self.strings)
    }
    /// Measures the confirmation's buttons: they are as wide as their words.
    fn measure(&mut self, ui: &mut Ui) {
        self.buttons = ["power.input.turn_off", "power.input.cancel"].map(|key| super::kit::text_button_width(ui, self.strings.t(key)));
    }
    /// The profile TLP runs now, for the bar's battery (under Auto the one it picked).
    pub(crate) fn profile_in_force(&self) -> Option<Mode> { self.snapshot.active }
    /// Every screen brighter or darker by `percent`; the worker starts from what the screens say.
    pub(crate) fn step_all(&mut self, percent: i32) {
        let lift = scene::doubled(&self.snapshot.displays, &self.facts, self.screenpad).map(|d| d.name.clone());
        self.send(PowerCommand::StepBrightness { percent, lift });
    }
    fn send(&mut self, command: PowerCommand) {
        #[cfg(test)] self.sent.push(command.clone());
        if let Some(handle) = &self.handle { handle.command(command); }
    }
    fn display(&self, name: &str) -> Option<&Display> {
        self.snapshot.displays.iter().find(|d| d.name == name)
    }
    /// The worker's new snapshot. A drag whose screen is not in it is over, and so is the keyboard's focus on a control that is gone.
    fn adopt(&mut self, next: PowerSnapshot) -> Refresh {
        if next == self.snapshot { return Refresh::Same; }
        self.snapshot = next;
        if self.dragging.as_ref().is_some_and(|(name, _)| self.display(name).is_none()) { self.dragging = None; }
        if self.focus.as_ref().is_some_and(|hit| !self.scene().focus.contains(hit)) { self.focus = None; }
        Refresh::Repaint
    }
    fn set_slider(&mut self, name: &str, level: u32) -> bool {
        let Some(display) = self.display(name) else { return false };
        let level = level.clamp(1, display.steps());
        let old = self.dragging.as_ref().filter(|(n, _)| n.as_str() == name).map_or_else(|| display.level(), |(_, p)| *p);
        let raw = display.raw(level);
        let command = PowerCommand::SetBrightness { display: display.name.clone(), raw };
        // the screen's backlight is its one brightness: KWin's dimming of the same picture, which has no slider, is lifted, also by a
        // push against the end of a slider that is full already
        let lift = scene::doubled(&self.snapshot.displays, &self.facts, self.screenpad).filter(|d| display.is_own() && d.brightness != d.max)
            .map(|d| PowerCommand::SetBrightness { display: d.name.clone(), raw: d.max });
        if level == old && lift.is_none() { return false; }
        if let Some(PowerCommand::SetBrightness { display, raw }) = &lift && let Some(d) = self.snapshot.displays.iter_mut().find(|d| d.name == *display) { d.brightness = *raw; }
        self.refused_before = self.snapshot.refused;
        if let Some((n, shown)) = &mut self.dragging && n.as_str() == name { *shown = level; }
        else if let Some(d) = self.snapshot.displays.iter_mut().find(|d| d.name == name) { d.brightness = raw; }
        self.send(command);
        if let Some(lift) = lift { self.send(lift); }
        true
    }
    fn slider_at(&mut self, name: &str, x: f64) -> bool {
        let Some(r) = self.scene().rect(&Hit::Slider(name.to_string())) else { return false };
        let Some(display) = self.display(name) else { return false };
        let along = ((x - (r.0 + super::kit::SLIDER_LEFT)) / (r.2 - super::kit::SLIDER_TRAVEL_LESS)).clamp(0.0, 1.0);
        let level = display.snapped((1.0 + along * f64::from(display.steps() - 1)).round() as u32);
        self.set_slider(name, level)
    }
    fn activate(&mut self, hit: Hit) -> After {
        match hit {
            // a marked row is sent too: a profile set from outside is marked but not held by TLP until it is picked
            Hit::Mode(mode) => self.send(PowerCommand::SetMode(mode)),
            Hit::InputLock => {
                if let Some(on) = self.snapshot.input_lock { self.send(PowerCommand::SetInputLock(!on)); }
            }
            Hit::Touchpad | Hit::Touchscreen(_) => {
                // turning off the last input that is still on leaves only the keyboard: asked first
                let inputs = scene::inputs(&self.snapshot);
                if let Some(on) = inputs.iter().find(|(h, _)| *h == hit).map(|(_, on)| *on) {
                    let others: Vec<bool> = inputs.iter().filter(|(h, _)| *h != hit).map(|(_, on)| *on).collect();
                    if on && !others.is_empty() && others.iter().all(|other| !other) { self.warning = Some(hit); self.focus = None; }
                    else { self.switch(hit, !on); }
                }
            }
            Hit::TurnOff => {
                if let Some(warning) = self.warning.take() { self.switch(warning, false); }
                self.focus = None;
            }
            Hit::Cancel => { self.warning = None; self.focus = None; }
            Hit::Gear => return After::Run(vec!["systemsettings".into(), "kcm_powerdevilprofilesconfig".into()]),
            _ => {}
        }
        After::Nothing
    }
    fn switch(&mut self, hit: Hit, on: bool) {
        match hit {
            Hit::Touchpad => { self.snapshot.touchpad = Some(on); self.send(PowerCommand::SetTouchpad(on)); }
            Hit::Touchscreen(device) => {
                // the row is named by its device: one that has left the snapshot since the press is not switched
                let Some(touch) = self.snapshot.touchscreens.iter_mut().find(|t| t.device == device) else { return };
                touch.on = on;
                self.send(PowerCommand::SetTouchscreen { device, on });
            }
            _ => {}
        }
    }
}

impl MenuBody for PowerMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) { self.measure(ui); self.size_now() }
    /// The window takes the scene's height in place (`xdg_popup.reposition`): the first opening after the panel starts shows the menu
    /// before the worker's first answer, and the answer makes it taller (owner 06.12: the battery menu opened and closed at once, and
    /// opened only at the second click — it closed on every change of height, a rule from before the windows could be resized).
    fn follows_size(&self) -> bool { true }
    fn hint(&self) -> Option<Hint> {
        if self.dragging.is_some() { return None; }
        self.hover.as_ref().and_then(|hit| self.scene().hint(hit))
    }
    fn focus_rect(&self) -> Option<R> {
        self.scene().rect(self.focus.as_ref()?)
    }
    fn dragging(&self) -> bool { self.dragging.is_some() }
    fn opened(&mut self) {
        self.warning = None;
        self.dragging = None;
        self.hover = None;
        self.pressed = None;
        self.focus = None;
        if let Some(handle) = &self.handle { handle.set_visible(true); }
    }
    fn closed(&mut self) {
        self.warning = None;
        self.dragging = None;
        self.hover = None;
        self.pressed = None;
        self.focus = None;
        if let Some(handle) = &self.handle { handle.set_visible(false); }
    }
    fn refresh(&mut self) -> Refresh {
        let Some(handle) = &self.handle else { return Refresh::Same };
        let next = handle.snapshot();
        self.adopt(next)
    }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => {
                if let Some((name, _)) = self.dragging.clone() { return (self.slider_at(&name, pos.0), After::Nothing); }
                let hit = self.scene().hit(pos);
                let changed = self.hover != hit;
                self.hover = hit;
                (changed, After::Nothing)
            }
            Ev::Leave => { let changed = self.hover.take().is_some(); (changed, After::Nothing) }
            Ev::Cancel => { self.dragging = None; self.pressed = None; self.hover = None; (true, After::Nothing) }
            Ev::Button { button: Button::Left, down: true, pos } => {
                let hit = self.scene().hit(pos);
                if let Some(Hit::Slider(name)) = &hit && let Some(level) = self.display(name).map(Display::level) {
                    self.dragging = Some((name.clone(), level));
                    self.slider_at(name, pos.0);
                    return (true, After::Nothing);
                }
                self.pressed = hit;
                (true, After::Nothing)
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                if let Some((name, level)) = self.dragging.take() {
                    // the finger's last step stays shown until the worker's answer to it; a refusal that is already here has the last word
                    if self.snapshot.refused == self.refused_before && let Some(display) = self.snapshot.displays.iter_mut().find(|d| d.name == name) { display.brightness = display.raw(level); }
                    return (true, After::Nothing);
                }
                let hit = self.pressed.take();
                let was_pressed = hit.is_some();
                if let Some(hit) = hit.filter(|hit| self.scene().hit(pos).as_ref() == Some(hit)) { return (true, self.activate(hit)); }
                (was_pressed, After::Nothing)
            }
            Ev::Wheel { steps, pos } => {
                if let Some(Hit::Slider(name)) = self.scene().hit(pos)
                    && let Some(display) = self.display(&name).cloned()
                {
                    // a fiftieth of the travel, single steps where the screen is nearly dark
                    let old = display.level();
                    let by = self.wheel.take(steps * f64::from(display.notch(old)));
                    if by == 0 { return (false, After::Nothing); }
                    let next = display.moved(old, i64::from(by));
                    return (self.set_slider(&name, next), After::Nothing);
                }
                (false, After::Nothing)
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        if key == MenuKey::Escape { return (false, After::Close); }
        let scene = self.scene();
        let len = scene.focus.len();
        if len == 0 { return (false, After::Nothing); }
        let at = self.focus.as_ref().and_then(|hit| scene.focus.iter().position(|other| other == hit));
        match key {
            MenuKey::Tab | MenuKey::Down => self.focus = scene.focus.get(at.map_or(0, |i| (i + 1) % len)).cloned(),
            MenuKey::BackTab | MenuKey::Up => self.focus = scene.focus.get(at.map_or(len - 1, |i| (i + len - 1) % len)).cloned(),
            MenuKey::Left | MenuKey::Right => {
                if let Some(Hit::Slider(name)) = self.focus.clone()
                    && let Some(display) = self.display(&name)
                {
                    let old = display.level();
                    let step = i64::from(display.key_step(old));
                    let next = display.moved(old, if key == MenuKey::Left { -step } else { step });
                    return (self.set_slider(&name, next), After::Nothing);
                }
            }
            MenuKey::Enter | MenuKey::Space => {
                if let Some(hit) = self.focus.clone() { return (true, self.activate(hit)); }
            }
            _ => {}
        }
        (matches!(key, MenuKey::Tab | MenuKey::Down | MenuKey::BackTab | MenuKey::Up), After::Nothing)
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        self.measure(ui);
        let scene = self.scene();
        let focused = self.focus.as_ref().filter(|hit| scene.focus.contains(hit));
        paint::render(ui, &scene, self.hover.as_ref(), self.pressed.as_ref(), focused, self.dragging.as_ref().map(|(name, _)| name.as_str()), dpr)
    }
}

#[cfg(test)]
mod tests;
