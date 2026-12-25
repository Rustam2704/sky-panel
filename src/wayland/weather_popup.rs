//! The panel's own hourly weather menu.

use std::sync::{Arc, Mutex, PoisonError, mpsc};

use calloop::channel::{self, Channel};
use serde_json::Value;
use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use super::text_input::Change;
use crate::data::strings::Strings;
use crate::data::weather::{Fetched, wall_now};
use crate::data::weather_menu::{self, City, Event, Row, Service, UpdateError};
use crate::data::weather_sky::{self, Now};
use crate::settings::SkyStyle;
use super::kit::{Hint, R};
use crate::wayland::wifi_popup::{Edit, Key};
use crate::{items::weather, log};

mod paint;
mod scene;
use paint::{Area, Pictures, Top};
use scene::{Hit, STRIDE, Scene};

/// A press on the hours that moved this far sideways drags them.
const DRAG_START: f64 = 8.0;

/// A held press: on the hours (from where, and whether they follow it yet) or on the scroll mark (where it was taken).
#[derive(Clone, Copy)]
enum Drag { Hours { x: f64, scroll: f64, moved: bool }, Mark { offset: f64 } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page { Main, Location }

/// The line about the last Location action or the failed fetch: the footer on the main page.
enum Status {
    None,
    Note(String),
    /// The forecast request failed at this moment (wall seconds): only a forecast fetched after it takes the line away.
    Unavailable(f64),
}

pub struct WeatherMenu {
    strings: Strings, service: Option<Service>, cache: Option<Value>, rows: Option<Vec<Row>>, now: Option<Now>, place: String,
    /// the look of the sky: `panel.json` owns it, a click here shows it at once and writes it there
    style: SkyStyle, style_writer: Option<mpsc::Sender<SkyStyle>>,
    busy: bool, status: Status, fetch_started: bool, updated: String,
    page: Page, search: Edit, generation: u64, cities: Vec<City>, searching: bool, search_error: Option<String>,
    scene: Option<Scene>, hover: Option<Hit>, pressed: Option<Hit>, focus: Option<Hit>, drag: Option<Drag>, scroll: f64,
    /// the part of an hour the wheel has turned so far
    wheel: f64, pictures: Pictures,
    #[cfg(test)] test_events: Vec<Event>,
}

impl Default for WeatherMenu {
    fn default() -> Self {
        let strings = Strings::english();
        let updated = weather_menu::updated_text(&strings, None, 0.0);
        Self { strings, service: None, cache: None, rows: None, now: None, place: String::new(),
            style: SkyStyle::default(), style_writer: None,
            busy: false, status: Status::None, fetch_started: false, updated, scene: None, hover: None,
            page: Page::Main, search: Edit { value: String::new(), cursor: 0, show: true },
            generation: 0, cities: Vec::new(), searching: false, search_error: None,
            pressed: None, focus: None, drag: None, scroll: 0.0, wheel: 0.0, pictures: Pictures::default(),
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
        self.updated = weather_menu::updated_text(&self.strings, self.cache.as_ref(), wall_now());
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg(()) = event { app.own_menu_woke(); }
        }) { log::error("weather-menu", &[("state", "wake-failed"), ("error", &e.to_string())]); return; }
        let tx = Arc::new(Mutex::new(tx));
        self.service = Some(Service::new(&|key| std::env::var(key).ok(), Arc::new(move || {
            let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(());
        })));
        self.style_writer = style_writer();
        self.pictures.icons_dir = weather::icons_dir(&|key| std::env::var(key).ok());
    }

    fn status_text(&self) -> String {
        match &self.status {
            Status::None => String::new(),
            Status::Note(text) => text.clone(),
            Status::Unavailable(_) => self.strings.t("weather.unavailable").to_string(),
        }
    }

    fn reload(&mut self) -> bool {
        let before = (self.rows.clone(), self.now.clone(), self.place.clone(), self.updated.clone(), self.status_text(), self.busy);
        if let Some(service) = &self.service {
            self.cache = service.cache();
            let rows = weather_menu::hourly_rows(&self.strings, self.cache.as_ref(), wall_now());
            let had = self.rows.is_some();
            self.rows = (!rows.is_empty()).then_some(rows);
            if !had { self.scroll = self.current_hour(); }
            self.now = weather_sky::now(&self.strings, self.cache.as_ref());
            self.place = service.place(self.cache.as_ref());
            self.updated = weather_menu::updated_text(&self.strings, self.cache.as_ref(), wall_now());
        }
        if let Status::Unavailable(at) = self.status
            && self.rows.is_some() && weather_menu::fetched_at(self.cache.as_ref()).is_some_and(|fetched| fetched > at) {
            self.status = Status::None;
        }
        before != (self.rows.clone(), self.now.clone(), self.place.clone(), self.updated.clone(), self.status_text(), self.busy)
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

    /// The scroll with the current hour first in view.
    fn current_hour(&self) -> f64 {
        self.rows.as_ref().and_then(|rows| rows.iter().position(|r| r.current)).map_or(0.0, |i| i as f64 * STRIDE)
    }

    /// Scrolls by whole hours; whether anything moved.
    fn scroll_hours(&mut self, hours: f64) -> bool {
        self.set_scroll(((self.scroll / STRIDE).round() + hours) * STRIDE)
    }

    /// The wheel over the hours: a notch is an hour, the parts of a notch of a touchpad add up. `false`: there is nothing further
    /// that way, the wheel is the menu's.
    fn wheel_hours(&mut self, steps: f64, pos: (f64, f64)) -> bool {
        let Some(scene) = &self.scene else { return false };
        if !scene.strip.is_some_and(|r| super::kit::inside(r, pos)) { return false; }
        let end = if steps < 0.0 { self.scroll >= scene.max_scroll() } else { self.scroll <= 0.0 };
        if end || steps == 0.0 { self.wheel = 0.0; return false; }
        if self.wheel * steps > 0.0 { self.wheel = 0.0; }
        self.wheel -= steps;
        let whole = self.wheel.trunc();
        self.wheel -= whole;
        if whole != 0.0 { self.scroll_hours(whole); self.hover = self.hit(pos); }
        true
    }

    /// The hours stop at a whole one when what held them lets go.
    fn release(&mut self) -> bool {
        let held = matches!(self.drag.take(), Some(Drag::Mark { .. } | Drag::Hours { moved: true, .. }));
        if held { self.scroll_hours(0.0); }
        held
    }

    /// The scroll mark follows the pointer that holds it `offset` from its left end.
    fn mark_to(&mut self, x: f64, offset: f64) -> bool {
        let Some((track, mark, max)) = self.scene.as_ref().and_then(|s| Some((s.track()?, s.mark()?, s.max_scroll()))) else { return false };
        self.set_scroll((x - offset - track.0) * max / (track.2 - mark.2))
    }

    /// The look `panel.json` has now.
    pub fn set_style(&mut self, style: SkyStyle) -> bool {
        let changed = self.style != style;
        self.style = style;
        changed
    }

    fn area(&self) -> Area {
        let top = self.now.clone().map_or_else(
            || Top::Message(self.strings.t(if matches!(self.status, Status::Unavailable(_)) { "weather.unavailable" } else { "weather.fetching" }).to_string()), Top::Now);
        Area { style: self.style, place: self.place.clone(), top }
    }

    fn activate(&mut self, hit: Hit) -> After {
        match hit {
            Hit::Location if !self.busy => {
                self.page = Page::Location;
                self.hover = None; self.pressed = None; self.focus = None;
                After::Nothing
            }
            Hit::Style => {
                self.style = self.style.other();
                if let Some(writer) = &self.style_writer { let _ = writer.send(self.style); }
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
                self.status = Status::Note(self.strings.t("weather.updating_location").to_string());
                if let Some(service) = &self.service { service.locate(&self.strings); }
                After::Nothing
            }
            Hit::City(i) if !self.busy => {
                if let Some(city) = self.cities.get(i).cloned() {
                    self.busy = true;
                    self.status = Status::Note(self.strings.t("weather.updating_location").to_string());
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
        } else if self.busy { vec![Hit::More, Hit::Style] } else { vec![Hit::Location, Hit::More, Hit::Style] };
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

/// The thread that writes the look of the sky into `panel.json` as `sky-panel set` does (it asks fontconfig and waits for the file's
/// lock); of several clicks in a row the last one is written.
fn style_writer() -> Option<mpsc::Sender<SkyStyle>> {
    let (tx, rx) = mpsc::channel::<SkyStyle>();
    let written = std::thread::Builder::new().name("weather-menu-sky".into()).spawn(move || {
        while let Ok(first) = rx.recv() {
            let style = rx.try_iter().last().unwrap_or(first);
            let env = |key: &str| std::env::var(key).ok();
            let ctx = crate::cli::Ctx { env: &env, fc: &crate::settings::SystemFcMatch, cwd: std::env::current_dir().unwrap_or_default(), pid: std::process::id() };
            let outcome = crate::cli::run_set(&["set".to_string(), format!("item.weather.sky={}", style.id())], &ctx);
            if outcome.code != 0 { log::error("weather-menu-sky", &[("state", "not-saved"), ("error", outcome.stderr.trim())]); }
        }
    });
    match written {
        Ok(_) => Some(tx),
        Err(e) => { log::error("weather-menu-sky", &[("state", "no-thread"), ("error", &e.to_string())]); None }
    }
}

impl MenuBody for WeatherMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        // the footer is the status of the last action while there is one, else when the weather was updated; without a reading the
        // top says what there is to say
        let footer = match self.status {
            Status::None | Status::Unavailable(_) if self.now.is_none() => String::new(),
            Status::None => self.updated.clone(),
            _ => self.status_text(),
        };
        let mut scene = scene::build(self.rows.as_deref(), footer, self.scroll);
        if self.page == Page::Location {
            let message = if self.search.value.trim().chars().count() < 2 {
                self.strings.t("weather.location.hint").to_string()
            } else if self.searching { self.strings.t("weather.location.searching").to_string() }
            else if let Some(error) = &self.search_error { error.clone() }
            else { self.strings.t("weather.location.nothing").to_string() };
            scene = scene::build_location(scene, scene::LocationScene {
                title: (0.0, 0.0, 0.0, 0.0), entry: (0.0, 0.0, 0.0, 0.0), update: (0.0, 0.0, 0.0, 0.0), chosen: None,
                rows: self.cities.iter().take(10).cloned().map(|city| (city, (0.0, 0.0, 0.0, 0.0))).collect(),
                message: None, status: None, back: (0.0, 0.0, 0.0, 0.0),
                title_text: self.strings.t1("weather.location.title", &self.place),
                placeholder: self.strings.t("weather.location.search").to_string(),
                update_text: self.strings.t("weather.location.update").to_string(), message_text: message,
                status_text: self.status_text(),
                current_place: self.place.clone(),
            }, super::kit::text_button_width(ui, self.strings.t("weather.location.update")));
        }
        if self.page == Page::Main { self.scroll = scene.scroll; }
        let size = (scene::WIDTH, scene.height);
        self.scene = Some(scene);
        size
    }
    fn opened(&mut self) {
        self.hover = None; self.pressed = None; self.focus = None; self.drag = None; self.wheel = 0.0;
        self.scroll = self.current_hour();
        self.page = Page::Main;
        self.search = Edit { value: String::new(), cursor: 0, show: true };
        self.generation = self.generation.wrapping_add(1);
        self.cities.clear(); self.searching = false; self.search_error = None;
        // what an earlier opening said of a place is no news any more; a search for the place that still runs is
        if !self.busy { self.status = Status::None; }
        if !self.fetch_started && let Some(service) = &self.service && (self.rows.is_none() || service.overdue()) {
            self.fetch_started = true; service.fetch();
        }
    }
    fn closed(&mut self) {
        self.scene = None; self.hover = None; self.pressed = None; self.focus = None; self.drag = None;
        self.pictures.closed();
    }
    fn refresh(&mut self) -> Refresh {
        let events = self.service.as_ref().map_or_else(Vec::new, Service::take);
        #[cfg(test)] let events = events.into_iter().chain(std::mem::take(&mut self.test_events)).collect::<Vec<_>>();
        let mut event_changed = false;
        for event in events {
            match event {
                // busy: another fetch runs and its result comes through the cache; this request is over, a later opening may ask again
                Event::Fetch(Fetched::Done | Fetched::Busy) => self.fetch_started = false,
                Event::Fetch(Fetched::Failed) => {
                    self.fetch_started = false;
                    self.status = Status::Unavailable(wall_now());
                    event_changed = true;
                }
                Event::Located(Ok(place)) => {
                    self.busy = false;
                    self.page = Page::Main;
                    self.search = Edit { value: String::new(), cursor: 0, show: true };
                    self.generation = self.generation.wrapping_add(1);
                    self.cities.clear(); self.searching = false; self.search_error = None;
                    self.focus = None;
                    self.status = Status::Note(self.strings.t1("weather.location_updated", &place));
                    event_changed = true;
                }
                Event::Located(Err(error)) => {
                    self.busy = false; self.page = Page::Location;
                    self.status = Status::Note(match error {
                        UpdateError::Unlocated(u) => u.ip_place.map_or_else(
                            || self.strings.t("weather.location.not_found").to_string(),
                            |place| self.strings.t1("weather.location.not_found_ip", &place)),
                        UpdateError::Failure(text) => text,
                    });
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
                let scrolled = match &mut self.drag {
                    Some(Drag::Hours { x, scroll, moved }) => {
                        let left = *x - pos.0;
                        *moved |= left.abs() > DRAG_START;
                        let (to, moved) = (*scroll + left, *moved);
                        moved && self.set_scroll(to)
                    }
                    Some(Drag::Mark { offset }) => { let offset = *offset; self.mark_to(pos.0, offset) }
                    None => false,
                };
                let hover = self.hit(pos);
                let changed = self.hover != hover;
                self.hover = hover;
                (changed || scrolled, After::Nothing)
            }
            Ev::Leave => (self.hover.take().is_some(), After::Nothing),
            Ev::Cancel => {
                let pressed = self.pressed.take().is_some();
                (self.release() || pressed, After::Nothing)
            }
            Ev::Wheel { steps, pos } | Ev::WheelX { steps, pos } => (self.wheel_hours(steps, pos), After::Nothing),
            Ev::Button { button: Button::Left, down: true, pos } => {
                self.pressed = None;
                match self.hit(pos) {
                    Some(Hit::Hour(_)) => { self.drag = Some(Drag::Hours { x: pos.0, scroll: self.scroll, moved: false }); (false, After::Nothing) }
                    Some(Hit::Mark) => {
                        let Some(mark) = self.scene.as_ref().and_then(Scene::mark) else { return (false, After::Nothing) };
                        // a press beside the mark brings its middle there
                        let offset = if (mark.0..mark.0 + mark.2).contains(&pos.0) { pos.0 - mark.0 } else { mark.2 / 2.0 };
                        self.drag = Some(Drag::Mark { offset });
                        self.mark_to(pos.0, offset);
                        (true, After::Nothing)
                    }
                    Some(hit) => { self.pressed = Some(hit); (true, After::Nothing) }
                    None => (false, After::Nothing),
                }
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                let released = self.release();
                let hit = self.hit(pos);
                if released { self.hover = hit; }
                let pressed = self.pressed.take();
                match pressed.filter(|p| Some(*p) == hit) {
                    Some(hit) => (true, self.activate(hit)),
                    None => (pressed.is_some() || released, After::Nothing),
                }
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
            MenuKey::Tab | MenuKey::Down => (self.focus_step(true), After::Nothing),
            MenuKey::BackTab | MenuKey::Up => (self.focus_step(false), After::Nothing),
            MenuKey::Right => (self.scroll_hours(1.0), After::Nothing),
            MenuKey::Left => (self.scroll_hours(-1.0), After::Nothing),
            MenuKey::Enter | MenuKey::Space => self.focus.map_or((false, After::Nothing), |h| (true, self.activate(h))),
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        self.size(ui);
        let area = self.area();
        let state = paint::State { edit: &self.search, hover: self.hover, pressed: self.pressed, focus: self.focus, busy: self.busy,
            marking: matches!(self.drag, Some(Drag::Mark { .. })) };
        paint::render(ui, self.scene.as_ref()?, &area, &state, dpr, &mut self.pictures)
    }
    fn hint(&self) -> Option<Hint> {
        if self.dragging() { return None; }
        let hit = self.hover?;
        let scene = self.scene.as_ref()?;
        let (title, note) = match hit {
            Hit::Hour(i) => { let hour = scene.hours.get(i)?; (format!("{} · {}", hour.time, hour.condition), String::new()) }
            Hit::Location => (self.strings.t("weather.hint.place").to_string(), self.place.clone()),
            Hit::More => (self.strings.t("weather.hint.more").to_string(), String::new()),
            Hit::Style => (format!("{}: {}", self.strings.t("weather.sky"), self.strings.t(&format!("weather.sky.{}", self.style.id()))),
                self.strings.t(&format!("weather.sky.to_{}", self.style.other().id())).to_string()),
            Hit::Mark | Hit::Search | Hit::WifiUpdate | Hit::City(_) | Hit::Back => return None,
        };
        Some(Hint { rect: scene.rect(hit)?, title, note })
    }
    fn focus_rect(&self) -> Option<R> {
        // typing on the place page keeps its search line in sight
        let on = self.focus.or_else(|| self.typing().then_some(Hit::Search))?;
        self.scene.as_ref()?.rect(on)
    }
    fn dragging(&self) -> bool { matches!(self.drag, Some(Drag::Mark { .. } | Drag::Hours { moved: true, .. })) }
    /// The hours and the place page come and go while the menu is open: the window follows.
    fn follows_size(&self) -> bool { true }
}

#[cfg(test)]
mod tests;

