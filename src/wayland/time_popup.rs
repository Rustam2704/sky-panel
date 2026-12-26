//! The panel's own clock menu (`timemenu.py` `View`): the seven-segment face with seconds, the date, the zone line, the main
//! and the zones page, the status line. The data and the commands are `data::time_menu`'s; the face is the clock item's
//! `ClockFace` at a fixed 288 dpi. The face follows the wall second through the panel's own second timer
//! (`App::clock_tick`), nothing here keeps a timer.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use calloop::channel::{self, Channel, Sender};
use tiny_skia::Pixmap;

use super::input::{Button, Ev};
use super::kit::{Hint, R};
use super::own_menu::{After, MenuBody, MenuKey, MenuKind, Refresh};
use super::surfaces::Ui;
use crate::data::clock::{self, Civil};
use crate::data::strings::{self, Strings};
use crate::data::time_menu::{self, Event, Job, Service, State};
use crate::data::{weather, zone_auto};
use crate::items::clock::{ClockFace, ClockStyle, Placed, Raster, SECONDS_DPI, SECONDS_HEIGHT, picture_box};
use crate::items::live::Live;
use crate::layout::Rect as LRect;
use crate::log;

mod paint;
mod scene;
use scene::{Action, Page, Scene};

/// What the status line is about: the main page shows a sync's, the zones page a zone change's; nothing at first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusOf { Idle, Sync, Zone }

impl StatusOf {
    fn of(job: &Job) -> Self { if *job == Job::SyncNow { Self::Sync } else { Self::Zone } }
}

/// Where the menu was open when its settings gear started the window: (panel id, anchor).
pub type At = (u32, i32);

/// The exit code of `sky-panel datetime` after its "Change…" button: the clock menu opens on its zones page.
pub const CHANGE_ZONE_EXIT: i32 = 10;

/// The moment the menu shows: `HHMMSS`, the local day, the UTC offset in minutes.
type Moment = (String, Civil, i32, bool);
/// The rasterised face: (`HHMMSS`, dpr bits, the picture and its device position).
type FaceCache = (String, bool, u64, Option<(Pixmap, (i32, i32))>);

fn colon_lit(secs: i64) -> bool { secs.rem_euclid(2) == 0 }

pub struct TimeMenu {
    strings: Strings,
    /// the language `strings` were loaded in
    language: &'static str,
    service: Option<Service>,
    state: State,
    status: String,
    status_of: StatusOf,
    page: Page,
    busy: bool,
    /// the next opening shows the zones page (the settings window ended with [`CHANGE_ZONE_EXIT`])
    zones_next: bool,
    scene: Option<Scene>,
    hover: Option<usize>,
    pressed: Option<usize>,
    focus: Option<usize>,
    face: Option<ClockFace>,
    /// the rasterised face: (`HHMMSS`, dpr bits, picture and its device position)
    face_cache: Option<FaceCache>,
    /// the panel font's family wanted for the date (`panel_font` without its size; `Diablo Cyr` for a non-English language)
    date_family: String,
    reopen: Option<Sender<At>>,
    /// the weather place's files: "Auto" (the zone follows the place) is a file beside them (`zone_auto`)
    place: Option<weather::Paths>,
    /// "Auto" is on (read at each opening and after each change)
    auto: bool,
    /// the width of the widest line of the main page (the face or the date): the menu is that wide, on both pages
    content_width: f64,
    /// the width of the widest row of the zones page: that page is as wide as its rows need
    zones_width: f64,
    #[cfg(test)] fixed: Option<Moment>,
    #[cfg(test)] test_events: Vec<Event>,
}

impl Default for TimeMenu {
    fn default() -> Self {
        let strings = Strings::english();
        Self { strings, language: "en", service: None, state: State::unknown(), status: String::new(), status_of: StatusOf::Idle, page: Page::Main, busy: false, zones_next: false,
            scene: None, hover: None, pressed: None, focus: None, face: None, face_cache: None, date_family: "Diablo".into(),
            reopen: None, place: None, auto: false, content_width: 0.0, zones_width: 0.0, #[cfg(test)] fixed: None, #[cfg(test)] test_events: Vec::new() }
    }
}

/// `panel_font` ("Diablo 18") without its size; "Diablo Cyr" for a language other than English when it is a Diablo face.
pub fn date_family(panel_font: &str, language: &str) -> String {
    let family = match panel_font.trim().rsplit_once(' ') {
        Some((name, size)) if size.parse::<f64>().is_ok() => name.trim(),
        _ => panel_font.trim(),
    };
    if language != "en" && family.starts_with("Diablo") { "Diablo Cyr".into() } else { family.to_string() }
}

/// The arguments of the panel's own binary for "Date & time settings": `datetime [<zone>]`.
pub fn datetime_args(state: &State) -> Vec<String> {
    std::iter::once("datetime".to_string()).chain(state.zone.clone()).collect()
}

/// The end of the settings window: exit code 10 sends the place the menu had back to the panel.
pub fn window_ended(code: Option<i32>, at: At, send: impl FnOnce(At)) {
    if code == Some(CHANGE_ZONE_EXIT) { send(at); }
}

impl TimeMenu {
    pub fn ensure_worker(&mut self, loop_handle: &calloop::LoopHandle<'static, super::app::App>) {
        if self.service.is_some() { return; }
        let env = |key: &str| std::env::var(key).ok();
        self.strings = Strings::load(&env);
        let home = env("HOME").map(PathBuf::from).unwrap_or_default();
        self.language = strings::language(&env("XDG_CONFIG_HOME").filter(|s| !s.is_empty()).map_or_else(|| home.join(".config"), PathBuf::from));
        self.status = String::new();
        self.status_of = StatusOf::Idle;
        self.place = Some(weather::Paths::from_env(&env));
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg(()) = event { app.own_menu_woke(); }
        }) { log::error("time-menu", &[("state", "wake-failed"), ("error", &e.to_string())]); return; }
        let (reopen, back): (_, Channel<At>) = channel::channel();
        match loop_handle.insert_source(back, |event, _, app: &mut super::app::App| {
            if let channel::Event::Msg((id, anchor)) = event { app.own_menu_time_zones(id, anchor); }
        }) {
            Ok(_) => self.reopen = Some(reopen),
            Err(e) => log::error("time-menu", &[("state", "reopen-failed"), ("error", &e.to_string())]),
        }
        let tx = Arc::new(Mutex::new(tx));
        self.service = Some(Service::new(Arc::new(move || {
            let _ = tx.lock().unwrap_or_else(PoisonError::into_inner).send(());
        })));
    }

    /// The face and the date's font of the accepted settings (`Live` owns them): at start and after every change of `panel.json`.
    pub fn set_look(&mut self, live: &Live) {
        let panel_font = live.theme().and_then(|theme| theme.get("panel_font")?.as_str()).unwrap_or("Diablo 18");
        self.date_family = date_family(panel_font, self.language);
        self.face = match live.clock_style() {
            Some(style) => ClockFace::load(&ClockStyle { dpi: SECONDS_DPI, ..style.clone() })
                .map_err(|e| log::error("time-menu", &[("state", "no-face"), ("error", &e)])).ok(),
            None => {
                log::error("time-menu", &[("state", "no-look"), ("error", "the clock style was not made")]);
                None
            }
        };
        self.face_cache = None;
    }

    /// The settings window (`current_exe() <args>`), not waited for: a reaper thread sleeps in `wait()` and sends `at` back when
    /// the window ends with [`CHANGE_ZONE_EXIT`]. stdin and stdout null, stderr the panel's.
    pub fn start_window(&self, args: Vec<String>, at: At) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(e) => { log::warn("datetime-spawn-failed", &[("error", &e.to_string())]); return; }
        };
        let reopen = self.reopen.clone();
        match Command::new(&exe).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).spawn() {
            Ok(mut child) => {
                let reaper = std::thread::Builder::new().name("reap-datetime".into()).spawn(move || {
                    let code = child.wait().ok().and_then(|status| status.code());
                    window_ended(code, at, |at| { if let Some(tx) = reopen { let _ = tx.send(at); } });
                });
                if let Err(e) = reaper { log::warn("datetime-reaper-failed", &[("error", &e.to_string())]); }
            }
            Err(e) => log::warn("datetime-spawn-failed", &[("program", &exe.to_string_lossy()), ("error", &e.to_string())]),
        }
    }

    /// `true`: the next opening shows the zones page; `false` takes that back.
    pub fn open_on_zones(&mut self, on: bool) { self.zones_next = on; }

    /// The open menu turns to its zones page (the settings window asked for it while the menu is open).
    pub fn show_zones(&mut self) -> bool {
        let changed = self.page != Page::Zones;
        self.page = Page::Zones; self.hover = None; self.pressed = None; self.focus = None;
        changed
    }

    fn moment(&self) -> Option<Moment> {
        #[cfg(test)] if let Some(fixed) = &self.fixed { return Some(fixed.clone()); }
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let local = clock::local(secs)?;
        let hhmmss = format!("{:02}{:02}{:02}", local.hour, local.minute, local.second);
        Some((hhmmss, local.date, time_menu::local_offset_minutes(secs), colon_lit(secs)))
    }

    fn zone_line(&self, offset: i32) -> String { time_menu::zone_status_line(&self.strings, &self.state, offset) }

    fn hit(&self, pos: (f64, f64)) -> Option<usize> {
        if self.busy { return None; }
        self.scene.as_ref().and_then(|s| s.hit(pos))
    }

    /// The widest line of the main page: the face at its natural width, the date in the panel font.
    fn widest_line(&self, ui: &mut Ui) -> f64 {
        let face = self.face.as_ref().and_then(|face| face.canvas_seconds().ok()).unwrap_or(0.0);
        let date = self.moment().map_or(0.0, |m| {
            let text = time_menu::full_date(&self.strings, &m.1);
            let mut style = super::kit::style(ui, scene::DATE_PT, ui.sky.foreground, 1.0);
            if let Some(family) = ui.engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(&self.date_family)) { style.family = family; }
            ui.shape(&text, &style).width
        });
        scene::content_width(face, date)
    }

    /// The widest row name of the zones page.
    fn widest_zone(&self, ui: &mut Ui) -> f64 {
        let style = super::kit::style(ui, scene::ROW_PT, ui.sky.foreground, 1.0);
        scene::zone_labels(&self.strings, self.state.zone.as_deref()).iter().map(|text| ui.shape(text, &style).width).fold(0.0, f64::max)
    }

    fn rows(&self) -> usize { self.scene.as_ref().map_or_else(|| scene::build(self.page, &self.strings, None, self.auto, 0.0, 0.0).rows.len(), |s| s.rows.len()) }

    /// A zone chosen by hand ends "Auto": the place no longer sets the zone.
    fn auto_off(&mut self) {
        if let Some(place) = &self.place && let Err(e) = zone_auto::set(place, false) {
            log::warn("zone-auto-off-failed", &[("error", &e.to_string())]);
        }
        self.auto = false;
    }

    fn action(&self, i: usize) -> Option<Action> { self.scene.as_ref().and_then(|s| s.rows.get(i)).map(|row| row.action) }

    /// The status the open page shows: a sync's on the main page, a zone change's on the zones page, else nothing (a sync nobody
    /// asked for is not announced).
    fn shown_status(&self) -> &str {
        match (self.page, self.status_of) {
            (Page::Main, StatusOf::Sync) | (Page::Zones, StatusOf::Zone) => &self.status,
            _ => "",
        }
    }

    fn start(&mut self, job: Job) {
        self.busy = true;
        self.hover = None; self.pressed = None; self.focus = None;
        self.status = self.strings.t("clock.sync.working").to_string();
        self.status_of = StatusOf::of(&job);
        if let Some(service) = &self.service { service.start(job); }
    }

    fn turn(&mut self, page: Page) {
        self.page = page;
        self.hover = None; self.pressed = None; self.focus = None;
        self.scene = Some(scene::build(page, &self.strings, self.state.zone.as_deref(), self.auto, self.content_width, self.zones_width));
    }

    fn activate(&mut self, action: Action) -> After {
        if self.busy { return After::Nothing; }
        match action {
            Action::SyncNow => { self.start(Job::SyncNow); After::Nothing }
            Action::TimeZone => { self.turn(Page::Zones); After::Nothing }
            Action::Auto => {
                let (Some(service), Some(place)) = (&self.service, self.place.clone()) else { return After::Nothing };
                self.busy = true;
                self.hover = None; self.pressed = None; self.focus = None;
                self.auto = true;
                self.status = self.strings.t("clock.sync.working").to_string();
                self.status_of = StatusOf::Zone;
                service.auto_on(place);
                After::Nothing
            }
            Action::Zone(zone) => { self.auto_off(); self.start(Job::SetZone(zone.to_string())); After::Nothing }
            Action::OtherZone => { self.auto_off(); After::Run(time_menu::other_zone_argv()) }
            Action::Back => { self.turn(Page::Main); After::Nothing }
            Action::Calendar => After::Own(MenuKind::Calendar),
            Action::Settings => After::Window(datetime_args(&self.state)),
        }
    }

    fn face_picture(&mut self, hhmmss: &str, colon: bool, dpr: f64) -> Option<(&Pixmap, (i32, i32))> {
        let fresh = self.face_cache.as_ref().is_some_and(|c| c.0 == hhmmss && c.1 == colon && c.2 == dpr.to_bits());
        if !fresh {
            let picture = self.face.as_ref().and_then(|face| {
                let svg = face.svg_seconds(hhmmss, colon).ok()?;
                let natural = face.canvas_seconds().ok()?;
                let centre = scene::FACE_AT.0 + face.reference_seconds_width() * scene::FACE_SCALE / 2.0;
                let gear = self.scene.as_ref()?.rows.iter().find(|r| r.action == Action::Settings)?.rect.0;
                let max_width = 2.0 * (centre - scene::FACE_AT.0).min(gear - centre).max(0.0);
                let w = (natural * scene::FACE_SCALE).min(max_width);
                let h = f64::from(SECONDS_HEIGHT) * w / natural;
                let placed = Placed::from(LRect { x: centre - w / 2.0, y: scene::FACE_AT.1, w, h });
                let (rect, _) = picture_box(placed, dpr);
                Raster::new(&placed, dpr).svg(&svg).map(|pm| (pm, (rect.x0, rect.y0)))
            });
            self.face_cache = Some((hhmmss.to_string(), colon, dpr.to_bits(), picture));
        }
        self.face_cache.as_ref().and_then(|c| c.3.as_ref()).map(|(pm, at)| (pm, *at))
    }
}

impl MenuBody for TimeMenu {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        self.content_width = self.widest_line(ui);
        self.zones_width = self.widest_zone(ui);
        let scene = scene::build(self.page, &self.strings, self.state.zone.as_deref(), self.auto, self.content_width, self.zones_width);
        let size = (scene.width, scene.height);
        self.scene = Some(scene);
        size
    }
    /// The face, the date and the zone line follow the second.
    fn tick(&mut self) -> bool { true }
    fn opened(&mut self) {
        self.page = if std::mem::take(&mut self.zones_next) { Page::Zones } else { Page::Main };
        self.hover = None; self.pressed = None; self.focus = None;
        self.auto = self.place.as_ref().is_some_and(zone_auto::is_on);
        if let Some(service) = &self.service { service.read(); }
    }
    fn closed(&mut self) {
        self.scene = None; self.hover = None; self.pressed = None; self.focus = None; self.face_cache = None;
    }
    fn refresh(&mut self) -> Refresh {
        let events = self.service.as_ref().map_or_else(Vec::new, Service::take);
        #[cfg(test)] let events = events.into_iter().chain(std::mem::take(&mut self.test_events)).collect::<Vec<_>>();
        let old = (self.state.clone(), self.status.clone(), self.status_of, self.busy, self.auto);
        for event in events {
            match event {
                Event::State(state) => self.state = state,
                Event::Finished(done) => {
                    self.status = time_menu::menu_status(&self.strings, &done);
                    self.status_of = StatusOf::of(&done.job);
                    self.state = done.state;
                    self.busy = false;
                }
                Event::Auto(followed, state) => {
                    self.status = time_menu::auto_status(&self.strings, &followed);
                    self.status_of = StatusOf::Zone;
                    self.state = state;
                    self.auto = self.place.as_ref().is_some_and(zone_auto::is_on);
                    self.busy = false;
                }
                Event::Ntp(_) => {}
            }
        }
        if old == (self.state.clone(), self.status.clone(), self.status_of, self.busy, self.auto) { Refresh::Same } else { Refresh::Repaint }
    }
    fn input(&mut self, ev: Ev) -> (bool, After) {
        match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => {
                let hover = self.hit(pos);
                let changed = self.hover != hover;
                self.hover = hover;
                (changed, After::Nothing)
            }
            Ev::Leave => (self.hover.take().is_some(), After::Nothing),
            Ev::Cancel => { self.pressed = None; (self.hover.take().is_some(), After::Nothing) }
            Ev::Button { button: Button::Left, down: true, pos } => { self.pressed = self.hit(pos); (false, After::Nothing) }
            Ev::Button { button: Button::Left, down: false, pos } => {
                let hit = self.hit(pos);
                match self.pressed.take().filter(|pressed| Some(*pressed) == hit).and_then(|i| self.action(i)) {
                    Some(action) => (true, self.activate(action)),
                    None => (false, After::Nothing),
                }
            }
            _ => (false, After::Nothing),
        }
    }
    fn key(&mut self, key: MenuKey) -> (bool, After) {
        let len = self.rows();
        match key {
            MenuKey::Escape => (false, After::Close),
            MenuKey::Tab | MenuKey::Down | MenuKey::BackTab | MenuKey::Up if !self.busy && len > 0 => {
                let forward = matches!(key, MenuKey::Tab | MenuKey::Down);
                self.focus = Some(match (self.focus, forward) {
                    (None, true) => 0,
                    (None, false) => len - 1,
                    (Some(i), true) => (i + 1) % len,
                    (Some(i), false) => (i + len - 1) % len,
                });
                (true, After::Nothing)
            }
            MenuKey::Enter | MenuKey::Space if !self.busy => match self.focus.and_then(|i| self.action(i)) {
                Some(action) => (true, self.activate(action)),
                None => (false, After::Nothing),
            },
            _ => (false, After::Nothing),
        }
    }
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<Pixmap> {
        self.size(ui);
        let moment = self.moment();
        let date = moment.as_ref().map(|m| time_menu::full_date(&self.strings, &m.1)).unwrap_or_default();
        let zone = self.zone_line(moment.as_ref().map_or(0, |m| m.2));
        let status = self.shown_status().to_string();
        let title = scene::zones_title(&self.strings);
        let family = ui.engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(&self.date_family));
        let (hover, focus, busy) = (self.hover, self.focus, self.busy);
        let scene = self.scene.clone()?;
        let face = match &moment { Some(m) => self.face_picture(&m.0, m.3, dpr), None => None };
        paint::render(ui, &scene, &paint::Texts { date: &date, zone: &zone, status: &status, title: &title }, face, hover, focus, busy,
            family.as_deref(), dpr)
    }
    /// The zones page is taller than the main page: the window follows.
    fn follows_size(&self) -> bool { true }
    fn hint(&self) -> Option<Hint> {
        let row = self.scene.as_ref()?.rows.get(self.hover?)?;
        row.action.is_button().then(|| Hint { rect: row.rect, title: row.text.clone(), note: String::new() })
    }
    fn focus_rect(&self) -> Option<R> { self.scene.as_ref()?.rows.get(self.focus?).map(|row| row.rect) }
}

#[cfg(test)]
mod tests;
