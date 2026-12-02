//! The panel's own hourly weather menu.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use calloop::channel::{self, Channel};
use serde_json::Value;
use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use crate::data::strings::Strings;
use crate::data::weather::Fetched;
use crate::data::weather_menu::{self, Event, Row, Service};
use crate::{items::weather, log};

mod paint;
mod scene;
use scene::{Hit, Scene, Texts};

#[derive(Clone, Copy)]
enum Drag { Viewport { y: f64, scroll: f64 }, Bar { offset: f64 } }

pub struct WeatherMenu {
    strings: Strings, service: Option<Service>, cache: Option<Value>, rows: Option<Vec<Row>>, place: String,
    icon_px: i32, busy: bool, status: String, fetch_started: bool, updated: String,
    scene: Option<Scene>, hover: Option<Hit>, pressed: Option<Hit>, focus: Option<Hit>, drag: Option<Drag>, scroll: f64,
    icons_dir: Option<PathBuf>, icons: HashMap<(String, u32), Option<Pixmap>>,
    #[cfg(test)] test_events: Vec<Event>,
}

impl Default for WeatherMenu {
    fn default() -> Self {
        let strings = Strings::english();
        let updated = weather_menu::updated_text(&strings, None);
        Self { strings, service: None, cache: None, rows: None, place: String::new(), icon_px: 51,
            busy: false, status: String::new(), fetch_started: false, updated, scene: None, hover: None,
            pressed: None, focus: None, drag: None, scroll: 0.0, icons_dir: None, icons: HashMap::new(),
            #[cfg(test)] test_events: Vec::new() }
    }
}

impl WeatherMenu {
    pub fn ensure_worker(&mut self, loop_handle: &calloop::LoopHandle<'static, super::app::App>) {
        if self.service.is_some() { return; }
        self.strings = Strings::load(&|key| std::env::var(key).ok());
        self.updated = weather_menu::updated_text(&self.strings, self.cache.as_ref());
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg(()) = event { app.own_menu_woke(); }
        }) { log::error("weather-menu", &[("state", "wake-failed"), ("error", &e.to_string())]); return; }
        let tx = Arc::new(Mutex::new(tx));
        self.service = Some(Service::new(&|key| std::env::var(key).ok(), Arc::new(move || {
            let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(());
        })));
        self.icons_dir = weather::icons_dir(&|key| std::env::var(key).ok());
    }

    fn reload(&mut self) -> bool {
        let before = (self.rows.clone(), self.place.clone(), self.updated.clone(), self.status.clone(), self.icon_px, self.busy);
        if let Some(service) = &self.service {
            self.cache = service.cache();
            let rows = weather_menu::hourly_rows(&self.strings, self.cache.as_ref());
            self.rows = (!rows.is_empty()).then_some(rows);
            self.place = service.place(self.cache.as_ref());
            self.icon_px = service.icon_px();
            self.updated = weather_menu::updated_text(&self.strings, self.cache.as_ref());
        }
        if self.rows.is_some() && self.status == self.strings.t("weather.unavailable") { self.status.clear(); }
        before != (self.rows.clone(), self.place.clone(), self.updated.clone(), self.status.clone(), self.icon_px, self.busy)
    }

    pub fn weather_changed(&mut self) -> bool {
        let changed = self.reload();
        if self.rows.is_some() { self.fetch_started = false; }
        changed
    }

    fn set_scroll(&mut self, value: f64) -> bool {
        let max = self.scene.as_ref().map_or(0.0, Scene::max_scroll);
        let value = value.clamp(0.0, max);
        if self.scroll == value { return false; }
        self.scroll = value;
        if let Some(scene) = &mut self.scene { scene.scroll = value; }
        true
    }

    fn activate(&mut self, hit: Hit) -> After {
        match hit {
            Hit::Update if !self.busy => {
                self.busy = true;
                if self.focus == Some(Hit::Update) { self.focus = None; }
                self.status = self.strings.t("weather.updating_location").to_string();
                if let Some(service) = &self.service { service.locate(&self.strings); }
                After::Nothing
            }
            Hit::More => After::Run(weather_menu::more_argv(&self.place)),
            _ => After::Nothing,
        }
    }

    fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        self.scene.as_ref().and_then(|s| s.hit(pos)).filter(|h| *h != Hit::Update || !self.busy)
    }

    fn focus_step(&mut self, forward: bool) -> bool {
        let next = if self.busy { Hit::More } else if forward {
            if self.focus == Some(Hit::Update) { Hit::More } else { Hit::Update }
        } else if self.focus == Some(Hit::More) { Hit::Update } else { Hit::More };
        let changed = self.focus != Some(next);
        self.focus = Some(next);
        changed
    }
}

impl MenuBody for WeatherMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        let style = super::kit::style(ui, scene::BASE_PT, ui.sky.foreground, 1.0);
        let update = self.strings.t("geo.update").to_string();
        let more = format!("{} ↗", self.strings.t("weather.more"));
        let labels = (ui.shape(&update, &style).width, ui.shape(&more, &style).width);
        let texts = Texts { title: self.strings.t1("weather.forecast.title", &self.place),
            fetching: self.strings.t("weather.fetching").to_string(), footer: self.updated.clone(),
            status: self.status.clone(), update, more };
        let scene = scene::build(self.rows.as_deref(), texts, self.icon_px, self.scroll, labels);
        self.scroll = scene.scroll;
        let size = (scene::WIDTH, scene.height);
        self.scene = Some(scene);
        size
    }
    fn opened(&mut self) {
        self.hover = None; self.pressed = None; self.focus = None; self.drag = None; self.scroll = 0.0;
        if self.rows.is_none() && !self.fetch_started && let Some(service) = &self.service {
            self.fetch_started = true; service.fetch();
        }
    }
    fn closed(&mut self) {
        self.scene = None; self.hover = None; self.pressed = None; self.focus = None; self.drag = None;
    }
    fn refresh(&mut self) -> Refresh {
        let events = self.service.as_ref().map_or_else(Vec::new, Service::take);
        #[cfg(test)] let events = events.into_iter().chain(std::mem::take(&mut self.test_events)).collect::<Vec<_>>();
        let old = (self.status.clone(), self.busy);
        for event in events {
            match event {
                Event::Fetch(Fetched::Done) => self.fetch_started = false,
                Event::Fetch(Fetched::Failed) => {
                    self.fetch_started = false;
                    self.status = self.strings.t("weather.unavailable").to_string();
                }
                Event::Fetch(Fetched::Busy) => {}
                Event::Located(Ok(place)) => {
                    self.busy = false;
                    self.status = self.strings.t1("weather.location_updated", &place);
                }
                Event::Located(Err(error)) => { self.busy = false; self.status = error.to_string(); }
                Event::Cities(..) => {}
            }
        }
        let changed = self.reload();
        if changed || old != (self.status.clone(), self.busy) { Refresh::Repaint } else { Refresh::Same }
    }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => {
                let hover = self.hit(pos);
                let changed = self.hover != hover;
                self.hover = hover;
                let move_scroll = match self.drag {
                    Some(Drag::Viewport { y, scroll }) => self.set_scroll(scroll - (pos.1 - y)),
                    Some(Drag::Bar { offset }) => {
                        let target = self.scene.as_ref().and_then(|s| Some((s.list?, s.slider()?, s.max_scroll())));
                        target.is_some_and(|(list, slider, max)| self.set_scroll((pos.1 - offset - list.1) * max / (list.3 - slider.3)))
                    }
                    None => false,
                };
                (changed || move_scroll, After::Nothing)
            }
            Ev::Leave => (self.hover.take().is_some(), After::Nothing),
            Ev::Cancel => { self.drag = None; self.pressed = None; (false, After::Nothing) }
            Ev::Wheel { steps, pos } => {
                if self.scene.as_ref().and_then(|s| s.list).is_some_and(|r| super::kit::inside(r, pos)) {
                    (self.set_scroll(self.scroll - steps * 73.0), After::Nothing)
                } else { (false, After::Nothing) }
            }
            Ev::Button { button: Button::Left, down: true, pos } => {
                match self.hit(pos) {
                    Some(Hit::Viewport) => { self.drag = Some(Drag::Viewport { y: pos.1, scroll: self.scroll }); self.pressed = None; }
                    Some(Hit::Bar) => {
                        if let Some(scene) = &self.scene
                            && let (Some(list), Some(slider)) = (scene.list, scene.slider()) {
                                let offset = if super::kit::inside(slider, pos) { pos.1 - slider.1 } else { slider.3 / 2.0 };
                                self.drag = Some(Drag::Bar { offset });
                                let max = scene.max_scroll();
                                let changed = self.set_scroll((pos.1 - offset - list.1) * max / (list.3 - slider.3));
                                return (changed, After::Nothing);
                        }
                    }
                    Some(hit) => self.pressed = Some(hit),
                    None => self.pressed = None,
                }
                (false, After::Nothing)
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                self.drag = None;
                let hit = self.hit(pos);
                if self.pressed.take().is_some_and(|pressed| Some(pressed) == hit) {
                    return (true, self.activate(hit.unwrap_or(Hit::Viewport)));
                }
                (false, After::Nothing)
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        match key {
            MenuKey::Escape => (false, After::Close),
            MenuKey::Tab | MenuKey::Right => (self.focus_step(true), After::Nothing),
            MenuKey::BackTab | MenuKey::Left => (self.focus_step(false), After::Nothing),
            MenuKey::Down => (self.set_scroll(self.scroll + f64::from((self.icon_px + 8).max(60) + 2)), After::Nothing),
            MenuKey::Up => (self.set_scroll(self.scroll - f64::from((self.icon_px + 8).max(60) + 2)), After::Nothing),
            MenuKey::Enter | MenuKey::Space => self.focus.map_or((false, After::Nothing), |h| (true, self.activate(h))),
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        self.size(ui);
        paint::render(ui, self.scene.as_ref()?, self.hover, self.focus, self.busy,
            matches!(self.drag, Some(Drag::Bar { .. })), dpr, self.icons_dir.as_deref(), &mut self.icons)
    }
    /// The status line and the list come and go while the menu is open: the window follows.
    fn follows_size(&self) -> bool { true }
}

#[cfg(test)]
mod tests;
