//! The panel's own hourly weather menu.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use calloop::channel::{self, Channel};
use serde_json::Value;
use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::kit::scale;
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use super::text_input::Change;
use crate::data::strings::Strings;
use crate::data::weather::Fetched;
use crate::data::weather_menu::{self, City, Event, Row, Service, UpdateError};
use crate::wayland::wifi_popup::{Edit, Key};
use crate::{items::weather, log};

mod paint;
mod scene;
use scene::{Hit, Scene, Texts};

#[derive(Clone, Copy)]
enum Drag { Viewport { y: f64, scroll: f64 }, Bar { offset: f64 } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page { Main, Location }

pub struct WeatherMenu {
    strings: Strings, service: Option<Service>, cache: Option<Value>, rows: Option<Vec<Row>>, place: String,
    busy: bool, status: String, fetch_started: bool, updated: String,
    page: Page, search: Edit, generation: u64, cities: Vec<City>, searching: bool, search_error: Option<String>,
    scene: Option<Scene>, hover: Option<Hit>, pressed: Option<Hit>, focus: Option<Hit>, drag: Option<Drag>, scroll: f64,
    icons_dir: Option<PathBuf>, icons: HashMap<(String, u32), Option<Pixmap>>,
    #[cfg(test)] test_events: Vec<Event>,
}

impl Default for WeatherMenu {
    fn default() -> Self {
        let strings = Strings::english();
        let updated = weather_menu::updated_text(&strings, None);
        Self { strings, service: None, cache: None, rows: None, place: String::new(),
            busy: false, status: String::new(), fetch_started: false, updated, scene: None, hover: None,
            page: Page::Main, search: Edit { value: String::new(), cursor: 0, show: true },
            generation: 0, cities: Vec::new(), searching: false, search_error: None,
            pressed: None, focus: None, drag: None, scroll: 0.0, icons_dir: None, icons: HashMap::new(),
            #[cfg(test)] test_events: Vec::new() }
    }
}

impl WeatherMenu {
    /// The Location page keeps the search line focused while it is shown.
    pub fn typing(&self) -> bool { self.page == Page::Location }

    /// Apply a committed input-method batch in protocol order through the same query path as keys.
    pub fn text(&mut self, changes: &[Change]) -> bool {
        if !self.typing() { return false; }
        let mut changed = false;
        for change in changes {
            changed |= match change {
                Change::Delete { before, after } => self.edit_search(|line| line.delete_around(*before as usize, *after as usize)),
                Change::Insert(text) => self.edit_key(Key::Text, text),
            };
        }
        changed
    }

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
        let before = (self.rows.clone(), self.place.clone(), self.updated.clone(), self.status.clone(), self.busy);
        if let Some(service) = &self.service {
            self.cache = service.cache();
            let rows = weather_menu::hourly_rows(&self.strings, self.cache.as_ref());
            self.rows = (!rows.is_empty()).then_some(rows);
            self.place = service.place(self.cache.as_ref());
            self.updated = weather_menu::updated_text(&self.strings, self.cache.as_ref());
        }
        if self.rows.is_some() && self.status == self.strings.t("weather.unavailable") { self.status.clear(); }
        before != (self.rows.clone(), self.place.clone(), self.updated.clone(), self.status.clone(), self.busy)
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
            Hit::Location if !self.busy => {
                self.page = Page::Location;
                self.hover = None; self.pressed = None; self.focus = None;
                After::Nothing
            }
            Hit::Search => { self.focus = None; After::Nothing }
            Hit::Back => {
                self.page = Page::Main;
                self.hover = None; self.pressed = None; self.focus = None;
                After::Nothing
            }
            Hit::WifiUpdate if !self.busy => {
                self.busy = true;
                self.status = self.strings.t("weather.updating_location").to_string();
                if let Some(service) = &self.service { service.locate(&self.strings); }
                After::Nothing
            }
            Hit::City(i) if !self.busy => {
                if let Some(city) = self.cities.get(i).cloned() {
                    self.busy = true;
                    self.status = self.strings.t("weather.updating_location").to_string();
                    if let Some(service) = &self.service { service.choose(city); }
                }
                After::Nothing
            }
            Hit::More => After::Run(weather_menu::more_argv(&self.place)),
            _ => After::Nothing,
        }
    }

    fn hit(&self, pos: (f64, f64)) -> Option<Hit> {
        self.scene.as_ref().and_then(|s| s.hit(pos))
            .filter(|h| !self.busy || !matches!(h, Hit::Location | Hit::WifiUpdate | Hit::City(_)))
    }

    fn focus_step(&mut self, forward: bool) -> bool {
        let targets = if self.page == Page::Location {
            let mut targets = Vec::with_capacity(self.cities.len() + 2);
            if !self.busy {
                targets.push(Hit::WifiUpdate);
                targets.extend((0..self.cities.len().min(10)).map(Hit::City));
            }
            targets.push(Hit::Back);
            targets
        } else if self.busy { vec![Hit::More] } else { vec![Hit::Location, Hit::More] };
        let index = self.focus.and_then(|focus| targets.iter().position(|hit| *hit == focus));
        let next = if forward { targets[index.map_or(0, |i| (i + 1) % targets.len())] }
            else { targets[index.map_or(targets.len() - 1, |i| (i + targets.len() - 1) % targets.len())] };
        let changed = self.focus != Some(next);
        self.focus = Some(next);
        changed
    }

    fn search_request(&self) -> Option<(String, u64)> {
        self.searching.then(|| (self.search.value.clone(), self.generation))
    }

    fn edit_search(&mut self, edit: impl FnOnce(&mut Edit)) -> bool {
        let before = self.search.value.clone();
        let cursor = self.search.cursor;
        edit(&mut self.search);
        if self.search.value != before {
            self.generation = self.generation.wrapping_add(1);
            self.cities.clear(); self.search_error = None;
            self.focus = None;
            self.searching = self.search.value.trim().chars().count() >= 2;
            if let Some((query, generation)) = self.search_request()
                && let Some(service) = &self.service {
                service.search(query, generation);
            }
            true
        } else { self.search.cursor != cursor }
    }

    fn edit_key(&mut self, key: Key, text: &str) -> bool {
        self.edit_search(|line| line.key(key, text))
    }
}

impl MenuBody for WeatherMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        let style = super::kit::style(ui, scale::BODY_PT, ui.sky.foreground, 1.0);
        let update = self.strings.t("weather.location").to_string();
        let more = format!("{} ↗", self.strings.t("weather.more"));
        let labels = (ui.shape(&update, &style).width, ui.shape(&more, &style).width);
        // the forecast title is "<place> · <what the list shows>": the place is the heading, the rest its caption
        let heading = self.strings.t1("weather.forecast.title", &self.place);
        let (title, caption) = match heading.strip_prefix(self.place.as_str()) {
            Some(rest) => (self.place.clone(), rest.trim_start_matches([' ', '·']).to_string()),
            None => (heading, String::new()),
        };
        let texts = Texts { title, caption,
            fetching: self.strings.t("weather.fetching").to_string(), footer: self.updated.clone(),
            status: self.status.clone(), update, more };
        let mut scene = scene::build(self.rows.as_deref(), texts, self.scroll, labels);
        if self.page == Page::Location {
            let message = if self.search.value.trim().chars().count() < 2 {
                self.strings.t("weather.location.hint").to_string()
            } else if self.searching { self.strings.t("weather.location.searching").to_string() }
            else if let Some(error) = &self.search_error { error.clone() }
            else { self.strings.t("weather.location.nothing").to_string() };
            scene = scene::build_location(scene, scene::LocationScene {
                title: (0.0, 0.0, 0.0, 0.0), entry: (0.0, 0.0, 0.0, 0.0), update: (0.0, 0.0, 0.0, 0.0),
                rows: self.cities.iter().take(10).cloned().map(|city| (city, (0.0, 0.0, 0.0, 0.0))).collect(),
                message: None, status: None, back: (0.0, 0.0, 0.0, 0.0),
                title_text: self.strings.t1("weather.location.title", &self.place),
                placeholder: self.strings.t("weather.location.search").to_string(),
                update_text: self.strings.t("weather.location.update").to_string(), message_text: message,
                status_text: self.status.clone(), back_text: self.strings.t("common.back").to_string(),
                current_place: self.place.clone(),
            }, (ui.shape(self.strings.t("weather.location.update"), &style).width, ui.shape(self.strings.t("common.back"), &style).width));
        }
        self.scroll = scene.scroll;
        let size = (scene::WIDTH, scene.height);
        self.scene = Some(scene);
        size
    }
    fn opened(&mut self) {
        self.hover = None; self.pressed = None; self.focus = None; self.drag = None; self.scroll = 0.0;
        self.page = Page::Main;
        self.search = Edit { value: String::new(), cursor: 0, show: true };
        self.generation = self.generation.wrapping_add(1);
        self.cities.clear(); self.searching = false; self.search_error = None;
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
        let mut event_changed = false;
        for event in events {
            match event {
                Event::Fetch(Fetched::Done) => self.fetch_started = false,
                Event::Fetch(Fetched::Failed) => {
                    self.fetch_started = false;
                    self.status = self.strings.t("weather.unavailable").to_string();
                    event_changed = true;
                }
                Event::Fetch(Fetched::Busy) => {}
                Event::Located(Ok(place)) => {
                    self.busy = false;
                    self.page = Page::Main;
                    self.search = Edit { value: String::new(), cursor: 0, show: true };
                    self.generation = self.generation.wrapping_add(1);
                    self.cities.clear(); self.searching = false; self.search_error = None;
                    self.focus = None;
                    self.status = self.strings.t1("weather.location_updated", &place);
                    event_changed = true;
                }
                Event::Located(Err(error)) => {
                    self.busy = false; self.page = Page::Location;
                    self.status = match error {
                        UpdateError::Unlocated(u) => u.ip_place.map_or_else(
                            || self.strings.t("weather.location.not_found").to_string(),
                            |place| self.strings.t1("weather.location.not_found_ip", &place)),
                        UpdateError::Failure(text) => text,
                    };
                    event_changed = true;
                }
                Event::Cities(generation, result) if generation == self.generation => {
                    self.searching = false;
                    match result {
                        Ok(cities) => { self.cities = cities.into_iter().take(10).collect(); self.search_error = None; }
                        Err(text) => { self.cities.clear(); self.search_error = Some(text); }
                    }
                    if matches!(self.focus, Some(Hit::City(i)) if i >= self.cities.len()) { self.focus = None; }
                    event_changed = true;
                }
                Event::Cities(..) => {}
            }
        }
        let changed = self.reload();
        if changed || event_changed { Refresh::Repaint } else { Refresh::Same }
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
            Ev::Cancel => {
                let repaint = self.pressed.take().is_some() || matches!(self.drag, Some(Drag::Bar { .. }));
                self.drag = None;
                (repaint, After::Nothing)
            }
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
                                self.set_scroll((pos.1 - offset - list.1) * max / (list.3 - slider.3));
                                return (true, After::Nothing);
                        }
                    }
                    Some(hit) => { self.pressed = Some(hit); return (true, After::Nothing); }
                    None => self.pressed = None,
                }
                (false, After::Nothing)
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                let bar_drag = matches!(self.drag.take(), Some(Drag::Bar { .. }));
                let hit = self.hit(pos);
                let was_pressed = self.pressed.take();
                if was_pressed.is_some_and(|pressed| Some(pressed) == hit) {
                    return (true, self.activate(hit.unwrap_or(Hit::Viewport)));
                }
                (was_pressed.is_some() || bar_drag, After::Nothing)
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        if self.page == Page::Location {
            return match key {
                MenuKey::Escape => { self.activate(Hit::Back); (true, After::Nothing) }
                MenuKey::Tab | MenuKey::Down => (self.focus_step(true), After::Nothing),
                MenuKey::BackTab | MenuKey::Up => (self.focus_step(false), After::Nothing),
                MenuKey::Enter => {
                    let hit = self.focus.or_else(|| (!self.cities.is_empty()).then_some(Hit::City(0)));
                    hit.map_or((false, After::Nothing), |h| (true, self.activate(h)))
                }
                MenuKey::Space => (self.edit_key(Key::Text, " "), After::Nothing),
                MenuKey::Char(c) => (self.edit_key(Key::Text, &c.to_string()), After::Nothing),
                MenuKey::BackSpace => (self.edit_key(Key::Backspace, ""), After::Nothing),
                MenuKey::Left => (self.edit_key(Key::Left, ""), After::Nothing),
                MenuKey::Right => (self.edit_key(Key::Right, ""), After::Nothing),
                _ => (false, After::Nothing),
            };
        }
        match key {
            MenuKey::Escape => (false, After::Close),
            MenuKey::Tab | MenuKey::Right => (self.focus_step(true), After::Nothing),
            MenuKey::BackTab | MenuKey::Left => (self.focus_step(false), After::Nothing),
            MenuKey::Down => (self.set_scroll(self.scroll + scene::STRIDE), After::Nothing),
            MenuKey::Up => (self.set_scroll(self.scroll - scene::STRIDE), After::Nothing),
            MenuKey::Enter | MenuKey::Space => self.focus.map_or((false, After::Nothing), |h| (true, self.activate(h))),
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        self.size(ui);
        paint::render(ui, self.scene.as_ref()?, &self.search, self.hover, self.pressed, self.focus, self.busy,
            matches!(self.drag, Some(Drag::Bar { .. })), dpr, self.icons_dir.as_deref(), &mut self.icons)
    }
    /// The status line and the list come and go while the menu is open: the window follows.
    fn follows_size(&self) -> bool { true }
}

#[cfg(test)]
mod tests;

