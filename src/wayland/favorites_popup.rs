//! The apple's own Favorites menu and installed-application search page.
use std::path::PathBuf;

use calloop::channel::{self, Channel, Sender};
use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::surfaces::Ui;
use super::text_input::Change;
use super::wifi_popup::{Edit, Key};
use crate::data::appdata::{Service, ServiceDb};
use crate::data::favorites::{self, Favorite};
use crate::data::strings::Strings;
use crate::log;

mod scene;
mod paint;
use scene::{Hit, Page, Scene};

#[derive(Clone)]
struct Row { favorite: Favorite, service: Option<Service>, autostart: bool }

pub enum Event { Database(u64, ServiceDb), Count(u64, u32) }

pub struct FavoritesMenu {
    strings: Strings, path: PathBuf, autostart_dir: PathBuf,
    rows: Vec<Row>, db: Option<ServiceDb>, filtered: Vec<Service>,
    page: Page, search: Edit, desktops: u32, chooser: Option<usize>, scroll: usize,
    scene: Option<Scene>, hover: Option<Hit>, pressed: Option<Hit>, focus: Option<Hit>,
    sender: Option<Sender<Event>>, pending: Vec<Event>, generation: u64,
}

impl Default for FavoritesMenu {
    fn default() -> Self {
        let env = |key: &str| std::env::var(key).ok();
        Self { strings: Strings::load(&env), path: favorites::config_path(&env), autostart_dir: favorites::autostart_dir(&env),
            rows: Vec::new(), db: None, filtered: Vec::new(), page: Page::Main,
            search: Edit { value: String::new(), cursor: 0, show: true }, desktops: 1, chooser: None, scroll: 0,
            scene: None, hover: None, pressed: None, focus: None, sender: None, pending: Vec::new(), generation: 0 }
    }
}

impl FavoritesMenu {
    pub fn ensure_worker(&mut self, handle: &calloop::LoopHandle<'static, super::app::App>) {
        if self.sender.is_some() { return; }
        let (tx, rx): (_, Channel<Event>) = channel::channel();
        if let Err(e) = handle.insert_source(rx, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg(event) = event {
                app.own_menus.favorites.receive(event);
                app.own_menu_woke();
            }
        }) { log::error("favorites-menu", &[("state", "wake-failed"), ("error", &e.to_string())]); return; }
        self.sender = Some(tx);
    }

    pub fn receive(&mut self, event: Event) { self.pending.push(event); }
    pub fn typing(&self) -> bool { self.page == Page::Add }
    pub fn text(&mut self, changes: &[Change]) -> bool {
        if !self.typing() { return false; }
        let mut changed = false;
        for change in changes {
            let before = self.search.value.clone();
            match change {
                Change::Delete { before, after } => self.search.delete_around(*before as usize, *after as usize),
                Change::Insert(text) => self.search.key(Key::Text, text),
            }
            changed |= self.search.value != before;
        }
        if changed { self.filter(); }
        changed
    }
    fn label<'a>(&'a self, key: &'a str, fallback: &'a str) -> &'a str {
        let value = self.strings.t(key);
        if value == key { fallback } else { value }
    }
    fn worker_scan(&self) {
        let Some(sender) = self.sender.clone() else { return };
        let generation = self.generation;
        std::thread::spawn(move || {
            let db = ServiceDb::from_env(&|key| std::env::var(key).ok());
            let _ = sender.send(Event::Database(generation, db));
        });
    }
    fn worker_count(&self) {
        let Some(sender) = self.sender.clone() else { return };
        let generation = self.generation;
        std::thread::spawn(move || {
            let count = zbus::blocking::Connection::session().ok().and_then(|conn| {
                zbus::blocking::Proxy::new(&conn, "org.kde.KWin", "/VirtualDesktopManager", "org.kde.KWin.VirtualDesktopManager").ok()
                    .and_then(|proxy| proxy.get_property::<u32>("count").ok())
            }).unwrap_or(1).max(1);
            let _ = sender.send(Event::Count(generation, count));
        });
    }
    fn reload_rows(&mut self) {
        match favorites::read(&self.path) {
            Ok(entries) => self.rows = entries.into_iter().map(|favorite| {
                let service = self.db.as_ref().and_then(|db| favorites::service_for(&favorite, db)).cloned();
                let autostart = service.as_ref().is_some_and(|s| favorites::autostart_on(&self.autostart_dir, s));
                Row { favorite, service, autostart }
            }).collect(),
            Err(e) => log::warn("favorites-menu", &[("state", "read-failed"), ("error", &e.to_string())]),
        }
    }
    fn filter(&mut self) {
        let query = self.search.value.to_lowercase();
        self.filtered = self.db.as_ref().map_or_else(Vec::new, |db| db.services().iter()
            .filter(|s| !s.no_display && !s.name.is_empty() && s.name.to_lowercase().contains(&query)
                && !self.rows.iter().any(|r| r.service.as_ref().is_some_and(|found| found.menu_id == s.menu_id)))
            .cloned().collect());
        self.filtered.sort_by_key(|a| a.name.to_lowercase());
        self.scroll = 0;
    }
    fn hit(&self, pos: (f64, f64)) -> Option<Hit> { self.scene.as_ref().and_then(|scene| scene.hit(pos)) }
    fn count(&self) -> usize { if self.page == Page::Main { self.rows.len() } else { self.filtered.len() } }
    fn scroll_by(&mut self, delta: i32) -> bool {
        let max = self.count().saturating_sub(scene::VISIBLE);
        let new = (self.scroll as i32 + delta).clamp(0, max as i32) as usize;
        let changed = self.scroll != new; self.scroll = new; changed
    }
    fn edit_search(&mut self, key: Key, text: &str) -> bool {
        let before = (self.search.value.clone(), self.search.cursor);
        self.search.key(key, text);
        let changed = before != (self.search.value.clone(), self.search.cursor);
        if self.search.value != before.0 { self.filter(); }
        changed
    }
    fn activate(&mut self, hit: Hit) -> After {
        match hit {
            Hit::Launch(i) => self.rows.get(i).and_then(|r| r.service.as_ref()).map_or(After::Nothing, |s| After::App(s.menu_id.clone())),
            Hit::Autostart(i) => {
                if let Some(row) = self.rows.get(i) && let Some(service) = &row.service {
                    if let Err(e) = favorites::set_autostart(&self.autostart_dir, service, !row.autostart) { log::warn("favorites-menu", &[("state", "autostart-failed"), ("error", &e.to_string())]); }
                    self.reload_rows();
                }
                After::Nothing
            }
            Hit::Workspace(i) => { self.chooser = Some(i); self.focus = Some(Hit::Choose(0)); After::Nothing }
            Hit::Choose(n) => {
                if let Some(i) = self.chooser.take() {
                    if let Err(e) = favorites::set_workspace(&self.path, i, n) { log::warn("favorites-menu", &[("state", "workspace-failed"), ("error", &e.to_string())]); }
                    self.reload_rows();
                }
                self.focus = None; After::Nothing
            }
            Hit::Remove(i) => {
                if let Some(id) = self.rows.get(i).and_then(|row| row.service.as_ref().map(|s| s.menu_id.clone())
                    .or_else(|| row.favorite.desktop.as_ref().map(|id| format!("{id}.desktop"))))
                    && let Err(e) = favorites::remove_managed_autostart(&self.autostart_dir, &id) {
                    log::warn("favorites-menu", &[("state", "autostart-remove-failed"), ("error", &e.to_string())]);
                }
                if let Err(e) = favorites::remove(&self.path, i) { log::warn("favorites-menu", &[("state", "remove-failed"), ("error", &e.to_string())]); }
                self.reload_rows(); self.scroll = self.scroll.min(self.rows.len().saturating_sub(scene::VISIBLE));
                self.focus = None; After::Nothing
            }
            Hit::Add => {
                self.page = Page::Add; self.chooser = None; self.scroll = 0; self.focus = None;
                self.search = Edit { value: String::new(), cursor: 0, show: true };
                self.worker_scan(); self.filter(); After::Nothing
            }
            Hit::All => After::Launcher,
            Hit::Back => { self.page = Page::Main; self.scroll = 0; self.focus = None; After::Nothing }
            Hit::Search => { self.focus = None; After::Nothing }
            Hit::Candidate(i) => {
                if let Some(service) = self.filtered.get(i) {
                    if let Err(e) = favorites::add(&self.path, service) { log::warn("favorites-menu", &[("state", "add-failed"), ("error", &e.to_string())]); }
                    self.reload_rows(); self.page = Page::Main; self.scroll = 0; self.focus = None;
                }
                After::Nothing
            }
        }
    }
    fn focus_step(&mut self, forward: bool) -> bool {
        let targets = if self.chooser.is_some() {
            (0..=self.desktops).map(Hit::Choose).collect::<Vec<_>>()
        } else if self.page == Page::Main {
            (0..self.rows.len()).flat_map(|i| [Hit::Launch(i), Hit::Autostart(i), Hit::Workspace(i), Hit::Remove(i)])
                .chain([Hit::Add, Hit::All]).collect::<Vec<_>>()
        } else {
            (0..self.filtered.len()).map(Hit::Candidate).chain([Hit::Back]).collect::<Vec<_>>()
        };
        if targets.is_empty() { return false; }
        let at = self.focus.and_then(|hit| targets.iter().position(|h| *h == hit));
        let next = if forward { at.map_or(0, |i| (i + 1) % targets.len()) } else { at.map_or(targets.len() - 1, |i| (i + targets.len() - 1) % targets.len()) };
        let chosen = targets[next];
        self.focus = Some(chosen);
        let row = match chosen { Hit::Launch(i) | Hit::Autostart(i) | Hit::Workspace(i) | Hit::Remove(i) | Hit::Candidate(i) => Some(i), _ => None };
        if let Some(i) = row {
            if i < self.scroll { self.scroll = i; }
            if i >= self.scroll + scene::VISIBLE { self.scroll = i + 1 - scene::VISIBLE; }
        }
        true
    }
}

impl MenuBody for FavoritesMenu {
    fn size(&mut self, _ui: &mut Ui) -> (i32, i32) {
        let scene = scene::build(self.page, self.count(), self.scroll, self.chooser, self.desktops);
        let size = (scene::WIDTH, scene.height); self.scene = Some(scene); size
    }
    fn opened(&mut self) {
        let env = |key: &str| std::env::var(key).ok();
        self.path = favorites::config_path(&env); self.autostart_dir = favorites::autostart_dir(&env); self.strings = Strings::load(&env);
        self.page = Page::Main; self.generation = self.generation.wrapping_add(1); self.db = None; self.filtered.clear();
        self.hover = None; self.pressed = None; self.focus = None; self.chooser = None; self.scroll = 0; self.desktops = 1;
        self.reload_rows(); self.worker_scan(); self.worker_count();
    }
    fn closed(&mut self) { self.scene = None; self.hover = None; self.pressed = None; self.focus = None; self.chooser = None; self.generation = self.generation.wrapping_add(1); }
    fn refresh(&mut self) -> Refresh {
        let mut changed = false;
        for event in std::mem::take(&mut self.pending) {
            match event {
                Event::Database(generation, db) if generation == self.generation => { self.db = Some(db); self.reload_rows(); self.filter(); changed = true; }
                Event::Count(generation, count) if generation == self.generation => { self.desktops = count; changed = true; }
                _ => {}
            }
        }
        if changed { Refresh::Repaint } else { Refresh::Same }
    }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => { let hit = self.hit(pos); let changed = self.hover != hit; self.hover = hit; (changed, After::Nothing) }
            Ev::Leave => (self.hover.take().is_some(), After::Nothing),
            Ev::Cancel => { self.pressed = None; (true, After::Nothing) }
            Ev::Wheel { steps, .. } => (self.scroll_by(-(steps.round() as i32)), After::Nothing),
            Ev::Button { button: Button::Left, down: true, pos } => { self.pressed = self.hit(pos); (true, After::Nothing) }
            Ev::Button { button: Button::Left, down: false, pos } => {
                let hit = self.hit(pos);
                if let Some(pressed) = self.pressed.take().filter(|h| Some(*h) == hit) { return (true, self.activate(pressed)); }
                (true, After::Nothing)
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        if key == MenuKey::Escape {
            if self.chooser.take().is_some() { return (true, After::Nothing); }
            if self.page == Page::Add { return (true, self.activate(Hit::Back)); }
            return (false, After::Close);
        }
        match key {
            MenuKey::Tab | MenuKey::Down => (self.focus_step(true), After::Nothing),
            MenuKey::BackTab | MenuKey::Up => (self.focus_step(false), After::Nothing),
            MenuKey::Space if self.page == Page::Add && self.focus.is_none() => (self.edit_search(Key::Text, " "), After::Nothing),
            MenuKey::Enter | MenuKey::Space => self.focus.map_or((false, After::Nothing), |hit| (true, self.activate(hit))),
            MenuKey::Char(c) if self.page == Page::Add => (self.edit_search(Key::Text, &c.to_string()), After::Nothing),
            MenuKey::BackSpace if self.page == Page::Add => (self.edit_search(Key::Backspace, ""), After::Nothing),
            MenuKey::Left if self.page == Page::Add => (self.edit_search(Key::Left, ""), After::Nothing),
            MenuKey::Right if self.page == Page::Add => (self.edit_search(Key::Right, ""), After::Nothing),
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> { self.size(ui); paint::render(self, ui, self.scene.as_ref()?, dpr) }
    fn follows_size(&self) -> bool { true }
}

#[cfg(test)]
mod tests;
