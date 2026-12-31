//! The "Date & time settings" window of the clock menu (`timemenu.py` `DateTimeSettings`, :272-391): `sky-panel datetime [<zone>]`,
//! a window process of its own in the settings window's Wayland client (`wl::run`), drawn with the `.sky-menu` look of the own menus.
//! The NTP switch, the zone row with "Change…", the date and time entries, "Apply", the status line. The commands and their texts are
//! `data::time_menu`; this file is the window's state machine (`Model`), its layout and its process.
//!
//! Exit codes: 10 = "Change…" (the clock menu opens its zones page), 0 = Escape, the close button, or a second start that finds the
//! lock taken. Leaving while a job runs leaves its `sudo timedatectl` child to finish unseen, as the original did.

use std::time::{SystemTime, UNIX_EPOCH};

use tiny_skia::Color;

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Gui, Pal, T, with_alpha};
use super::wl::{self, Content, WindowSpec};
use crate::data::clock;
use crate::data::strings::Strings;
use crate::data::time_menu::{Event, Job, Service, set_time_job, settings_status};
use crate::log;
use crate::wayland::surfaces::Ui;

/// The window's `app_id`.
pub const APP_ID: &str = "sky-panel-datetime";
/// The exit code of "Change…".
pub const EXIT_CHANGE: i32 = 10;
/// The window's width at start (the old window's natural width).
const WIDTH: u32 = 410;
/// The height of one status line.
const LINE: f64 = 14.0;
/// Consolas 10 pt (13.33 px) of the `.sky-menu` CSS; the window's default font is larger.
const FACE_PX: f64 = 40.0 / 3.0;

/// `_loading` / `_busy` of the original: the NTP read at start, a job running. `Unknown` is not of the original: the read failed, so
/// whether the time is set automatically is not known, and nothing that depends on it can be pressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Loading,
    Unknown,
    Idle,
    Busy(Job),
}

/// The window's state (`timemenu.py:309-391`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// the switch as drawn; it stands for the system's setting only once that was read (not in `Loading` and `Unknown`)
    pub ntp: bool,
    pub phase: Phase,
    /// the date entry's text
    pub day: String,
    /// the time entry's text
    pub time: String,
    pub status: String,
    pub exit: Option<i32>,
}

impl Model {
    /// The window as built (`:306`, `:296-301`): the switch off and disabled until the read, "Sync: checking…", the entries with the
    /// time of the start.
    pub fn new(strings: &Strings, day: String, time: String) -> Model {
        Model { ntp: false, phase: Phase::Loading, day, time, status: strings.t("clock.sync.checking").to_string(), exit: None }
    }

    /// `ntp_switch.set_sensitive(not busy)`.
    pub fn switch_enabled(&self) -> bool {
        self.phase == Phase::Idle
    }

    /// `_set_manual_sensitive`: the entries and Apply only when NTP is off and nothing runs.
    pub fn fields_enabled(&self) -> bool {
        self.phase == Phase::Idle && !self.ntp
    }

    /// The NTP read (`_ntp_loaded`, :330-339) and the end of a job (`_finished`, :358-368); anything else is ignored. A failed read
    /// is not the answer "off", for which the original took it.
    pub fn on_event(&mut self, event: Event, strings: &Strings) {
        let loading = self.phase == Phase::Loading;
        let busy = matches!(self.phase, Phase::Busy(_));
        match event {
            Event::Ntp(result) if loading => match result {
                Ok(on) => {
                    self.phase = Phase::Idle;
                    self.ntp = on;
                    self.status.clear();
                }
                Err(text) => {
                    self.phase = Phase::Unknown;
                    self.status = if text.is_empty() { strings.t("clock.command_failed").to_string() } else { text };
                }
            },
            Event::Finished(done) if busy => {
                // a refused switch goes back (`_loading` keeps the roll-back from starting a command)
                if !done.ok && matches!(done.job, Job::SetNtp(_)) {
                    self.ntp = !self.ntp;
                }
                self.status = settings_status(strings, &done);
                self.phase = Phase::Idle;
            }
            _ => {}
        }
    }

    fn start(&mut self, job: Job, strings: &Strings) -> Job {
        self.status = strings.t("clock.sync.working").to_string();
        self.phase = Phase::Busy(job.clone());
        job
    }

    /// The switch toggled by the person (`_ntp_toggled`, :370-377).
    pub fn on_toggle(&mut self, on: bool, strings: &Strings) -> Option<Job> {
        if !self.switch_enabled() {
            return None;
        }
        self.ntp = on;
        Some(self.start(Job::SetNtp(on), strings))
    }

    /// "Apply" (`_apply`, :379-385): an invalid date or time starts nothing.
    pub fn on_apply(&mut self, strings: &Strings) -> Option<Job> {
        if !self.fields_enabled() {
            return None;
        }
        match set_time_job(&self.day, &self.time) {
            Some(job) => Some(self.start(job, strings)),
            None => {
                self.status = strings.t("clock.invalid_datetime").to_string();
                None
            }
        }
    }
}

/// The controls' places in a window `w` wide (logical px); `change_w` is the width of "Change…" (its text + 26).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub ntp_label: Rect,
    pub switch: Rect,
    pub zone_label: Rect,
    pub change: Rect,
    pub heading: Rect,
    pub date: Rect,
    pub time: Rect,
    pub apply: Rect,
    /// the first status line
    pub status: Rect,
}

/// The old window's boxes: 18 px border, rows of 38 px 12 px apart, the two entries sharing extra width equally.
pub fn layout(w: f64, change_w: f64) -> Layout {
    let c = w - 36.0;
    let right = 18.0 + c;
    let extra = (c - 374.0) / 2.0;
    let date = Rect::new(18.0, 144.0, 191.0 + extra, 36.0);
    Layout {
        ntp_label: Rect::new(18.0, 18.0, c - 62.0, 38.0),
        switch: Rect::new(right - 50.0, 18.0, 50.0, 38.0),
        zone_label: Rect::new(18.0, 68.0, c - 12.0 - change_w, 38.0),
        change: Rect::new(right - change_w, 68.0, change_w, 38.0),
        heading: Rect::new(18.0, 118.0, c, 14.0),
        date,
        time: Rect::new(date.right() + 8.0, 144.0, 175.0 + extra, 36.0),
        apply: Rect::new(18.0, 192.0, c, 38.0),
        status: Rect::new(18.0, 242.0, c, LINE),
    }
}

/// The window's height for `lines` status lines (at least one: an empty label keeps its line).
pub fn window_height(lines: usize) -> u32 {
    242 + 14 * lines.max(1) as u32 + 18
}

/// The status as lines `width` wide: split at the line breaks of stderr, each part wrapped.
pub fn status_lines(ui: &mut Ui, status: &str, width: f64) -> Vec<String> {
    let mut st = ui.style(1.0, 1.0);
    // the `.sky-menu` CSS family: the Sky font when its file was found, else the window's own family (`Sky::font`)
    st.family = ui.sky.font.clone();
    st.size_px = FACE_PX as f32;
    let mut out = Vec::new();
    for part in status.split('\n') {
        let lines = if part.is_empty() { Vec::new() } else { ui.wrap(part, &st, width) };
        if lines.is_empty() {
            out.push(String::new());
        } else {
            out.extend(lines);
        }
    }
    out
}

/// The window: the model, the worker service, the strings, the zone row's text.
pub struct DateTime {
    pub model: Model,
    service: Service,
    strings: Strings,
    zone_text: String,
    /// the status lines of the last measure (the window's height)
    lines: usize,
}

impl DateTime {
    /// The window for `zone` (the clock menu's zone, `argv[2]`); starts the NTP read.
    pub fn new(service: Service, strings: Strings, zone: Option<&str>, day: String, time: String) -> DateTime {
        let zone_text = strings.t1("clock.tz.changed", zone.unwrap_or_else(|| strings.t("clock.unknown_zone")));
        let model = Model::new(&strings, day, time);
        service.read_ntp();
        DateTime { model, service, strings, zone_text, lines: 1 }
    }

    fn toggle(&mut self, on: bool) {
        if let Some(job) = self.model.on_toggle(on, &self.strings) {
            self.service.start(job);
        }
    }

    fn apply(&mut self) {
        if let Some(job) = self.model.on_apply(&self.strings) {
            self.service.start(job);
        }
    }
}

impl Content for DateTime {
    fn spec(&self) -> WindowSpec {
        WindowSpec { title: self.strings.t("clock.settings").to_string(), app_id: APP_ID, log_name: "datetime" }
    }

    fn palette(&self, theme: &str) -> Pal {
        Pal::sky_menu(theme)
    }

    fn size(&self, _: Option<(u32, u32)>) -> (u32, u32) {
        (WIDTH, window_height(self.lines))
    }

    fn min_size(&mut self, ui: &mut Ui, width: u32) -> Option<(u32, u32)> {
        let c = f64::from(width.max(WIDTH)) - 36.0;
        self.lines = status_lines(ui, &self.model.status, c).len();
        Some((WIDTH, window_height(self.lines)))
    }

    /// The window in GTK's focus order: switch, Change…, date, time, Apply.
    fn frame(&mut self, g: &mut Gui, win: Rect) {
        if g.paint {
            g.pm.fill(Color::TRANSPARENT);
        }
        // a family the engine has not loaded shapes to nothing: `Sky::font` is the Sky font only when its file was found
        g.face = Some((g.ui.sky.font.clone(), FACE_PX));
        let s = &self.strings;
        let (ntp_t, change_t, heading_t, apply_t) =
            (s.t("clock.ntp").to_string(), s.t("clock.change").to_string(), s.t("clock.set_datetime").to_string(), s.t("clock.apply").to_string());
        let change_w = (g.text_w(&change_t, T::NORMAL) + 26.0).round();
        let l = layout(win.w, change_w);
        g.fill(win, 8.0, with_alpha(g.pal.window, 0.9));
        g.stroke(win, 8.0, g.pal.border, 1.0);

        g.label(l.ntp_label, &ntp_t, T::NORMAL);
        if let Some(on) = g.sky_switch("datetime.ntp", l.switch, self.model.ntp, self.model.switch_enabled()) {
            self.toggle(on);
        }
        g.label(l.zone_label, &self.zone_text, T::NORMAL);
        if g.sky_button("datetime.change", l.change, &change_t, true) {
            self.model.exit = Some(EXIT_CHANGE);
        }
        g.label(l.heading, &heading_t, T::NORMAL);
        let enabled = self.model.fields_enabled();
        g.sky_entry("datetime.date", l.date, &mut self.model.day, enabled);
        g.sky_entry("datetime.time", l.time, &mut self.model.time, enabled);
        if g.sky_button("datetime.apply", l.apply, &apply_t, enabled) {
            self.apply();
        }
        let lines = status_lines(g.ui, &self.model.status, l.status.w);
        for (i, line) in lines.iter().enumerate() {
            g.text(l.status.x, l.status.y + LINE * i as f64, line, T::NORMAL);
        }
        // Escape closes the window even from an entry (the entry does not take the key)
        if matches!(g.ev, Some(Ev::Key(Key::Escape, _))) && !g.consumed_already() {
            self.model.exit = Some(0);
        }
    }

    fn request_close(&mut self) {
        self.model.exit = Some(0);
    }

    fn woken(&mut self) {
        for event in self.service.take() {
            self.model.on_event(event, &self.strings);
        }
    }

    fn exit_code(&self) -> Option<i32> {
        self.model.exit
    }
}

/// The entries' texts at start: the local date `%Y-%m-%d` and time `%H:%M:%S`.
pub fn now_texts() -> (String, String) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    (clock::strftime_local(secs, "%Y-%m-%d").unwrap_or_default(), clock::strftime_local(secs, "%H:%M:%S").unwrap_or_default())
}

/// `sky-panel datetime [<zone>]`: returns the process exit code.
pub fn datetime_main(zone: Option<&str>) -> i32 {
    let env = |k: &str| std::env::var(k).ok();
    let Some(path) = super::lock_path_named(env, "sky-panel-datetime.lock") else {
        log::error("datetime-start", &[("error", "XDG_RUNTIME_DIR is not set")]);
        return 1;
    };
    let _lock = match super::acquire(&path) {
        Ok(Some(f)) => f,
        Ok(None) => {
            log::info("datetime-already-open", &[]);
            return 0;
        }
        Err(e) => {
            log::error("datetime-start", &[("error", &e.to_string())]);
            return 1;
        }
    };
    let strings = Strings::load(&env);
    let (day, time) = now_texts();
    match wl::run(|wake| Box::new(DateTime::new(Service::new(wake), strings, zone, day, time))) {
        Ok(code) => code,
        Err(e) => {
            log::error("datetime-start", &[("error", &e.to_string())]);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::time_menu::{Finished, Output, Runner, State, ntp_argv, state_argv};
    use crate::settingswin::input::Mods;
    use crate::settingswin::kit::{GuiState, Pass, id_of};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;
    use tiny_skia::Pixmap;

    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

    fn en() -> Strings {
        Strings::english()
    }

    fn model() -> Model {
        Model::new(&en(), "2026-11-18".into(), "22:44:44".into())
    }

    fn idle(ntp: bool) -> Model {
        let mut m = model();
        m.on_event(Event::Ntp(Ok(ntp)), &en());
        m
    }

    fn finished(job: Job, ok: bool, stderr: &str) -> Event {
        Event::Finished(Finished { job, ok, stderr: stderr.into(), failure: None, state: State::unknown() })
    }

    #[test]
    fn the_window_starts_loading_with_everything_off() {
        let m = model();
        assert_eq!(m.phase, Phase::Loading);
        assert!(!m.ntp);
        assert_eq!(m.status, en().t("clock.sync.checking"));
        assert!(!m.switch_enabled());
        assert!(!m.fields_enabled());
        assert_eq!(m.exit, None);
    }

    #[test]
    fn the_ntp_read_ends_the_loading() {
        let s = en();
        let m = idle(true);
        assert_eq!((m.phase.clone(), m.ntp, m.status.as_str()), (Phase::Idle, true, ""));
        assert!(m.switch_enabled());
        assert!(!m.fields_enabled());
        let m = idle(false);
        assert!(m.switch_enabled() && m.fields_enabled());
        let mut m = model();
        m.on_event(Event::Ntp(Err("Failed to connect to bus".into())), &s);
        assert_eq!((m.phase.clone(), m.status.as_str()), (Phase::Unknown, "Failed to connect to bus"));
        assert!(!m.switch_enabled() && !m.fields_enabled());
        let mut m = model();
        m.on_event(Event::Ntp(Err(String::new())), &s);
        assert_eq!((m.phase.clone(), m.status.as_str()), (Phase::Unknown, s.t("clock.command_failed")));
        assert!(!m.switch_enabled() && !m.fields_enabled());
    }

    #[test]
    fn the_switch_starts_set_ntp_and_a_refusal_rolls_it_back() {
        let s = en();
        let mut m = idle(true);
        assert_eq!(m.on_toggle(false, &s), Some(Job::SetNtp(false)));
        assert_eq!(m.phase, Phase::Busy(Job::SetNtp(false)));
        assert!(!m.ntp);
        assert_eq!(m.status, s.t("clock.sync.working"));
        assert!(!m.switch_enabled() && !m.fields_enabled());
        assert_eq!(m.on_toggle(true, &s), None, "the switch is disabled while a job runs");
        m.on_event(finished(Job::SetNtp(false), false, "Access denied"), &s);
        assert_eq!((m.phase.clone(), m.ntp, m.status.as_str()), (Phase::Idle, true, "Access denied"));

        assert_eq!(m.on_toggle(false, &s), Some(Job::SetNtp(false)));
        m.on_event(finished(Job::SetNtp(false), true, ""), &s);
        assert_eq!((m.ntp, m.status.as_str()), (false, s.t("clock.ntp_disabled")));
        assert!(m.fields_enabled());

        assert_eq!(m.on_toggle(true, &s), Some(Job::SetNtp(true)));
        m.on_event(finished(Job::SetNtp(true), false, ""), &s);
        assert_eq!((m.ntp, m.status.as_str()), (false, s.t("clock.command_failed")));
        assert_eq!(m.on_toggle(true, &s), Some(Job::SetNtp(true)));
        m.on_event(finished(Job::SetNtp(true), true, ""), &s);
        assert_eq!((m.ntp, m.status.as_str()), (true, s.t("clock.ntp_enabled")));
    }

    #[test]
    fn apply_sets_the_time_or_says_the_input_is_invalid() {
        let s = en();
        let mut m = idle(false);
        m.time = "25:00:00".into();
        assert_eq!(m.on_apply(&s), None);
        assert_eq!((m.phase.clone(), m.status.as_str()), (Phase::Idle, s.t("clock.invalid_datetime")));
        m.time = "22:44:44".into();
        let job = Job::SetTime { date: "2026-11-18".into(), time: "22:44:44".into() };
        assert_eq!(m.on_apply(&s), Some(job.clone()));
        assert_eq!((m.phase.clone(), m.status.as_str()), (Phase::Busy(job.clone()), s.t("clock.sync.working")));
        assert!(!m.fields_enabled());
        m.on_event(finished(job.clone(), true, ""), &s);
        assert_eq!((m.phase.clone(), m.status.as_str()), (Phase::Idle, s.t("clock.time_set")));
        assert_eq!(m.on_apply(&s), Some(job.clone()));
        m.on_event(finished(job, false, "Failed to set time: NTP unit is active\nsecond line"), &s);
        assert_eq!((m.ntp, m.status.as_str()), (false, "Failed to set time: NTP unit is active\nsecond line"), "no roll-back for a time");
        let mut m = idle(true);
        assert_eq!(m.on_apply(&s), None, "Apply is off while NTP is on");
        assert_eq!(m.status, "");
    }

    #[test]
    fn events_out_of_turn_are_ignored() {
        let s = en();
        let mut m = idle(true);
        m.on_event(Event::State(State::unknown()), &s);
        m.on_event(Event::Ntp(Ok(false)), &s);
        m.on_event(finished(Job::SetNtp(false), false, "x"), &s);
        assert_eq!(m, idle(true));
    }

    #[test]
    fn layout_410_is_the_old_window() {
        let l = layout(410.0, 75.0);
        assert_eq!(l.ntp_label, Rect::new(18.0, 18.0, 312.0, 38.0));
        assert_eq!(l.switch, Rect::new(342.0, 18.0, 50.0, 38.0));
        assert_eq!(l.zone_label, Rect::new(18.0, 68.0, 287.0, 38.0));
        assert_eq!(l.change, Rect::new(317.0, 68.0, 75.0, 38.0));
        assert_eq!(l.heading, Rect::new(18.0, 118.0, 374.0, 14.0));
        assert_eq!(l.date, Rect::new(18.0, 144.0, 191.0, 36.0));
        assert_eq!(l.time, Rect::new(217.0, 144.0, 175.0, 36.0));
        assert_eq!(l.apply, Rect::new(18.0, 192.0, 374.0, 38.0));
        assert_eq!(l.status, Rect::new(18.0, 242.0, 374.0, 14.0));
    }

    #[test]
    fn layout_500_gives_the_extra_width_to_the_entries_equally() {
        let l = layout(500.0, 75.0);
        assert_eq!(l.date, Rect::new(18.0, 144.0, 236.0, 36.0));
        assert_eq!(l.time, Rect::new(262.0, 144.0, 220.0, 36.0));
        assert_eq!(l.time.right(), 482.0);
        assert_eq!(l.switch, Rect::new(432.0, 18.0, 50.0, 38.0));
        assert_eq!(l.change, Rect::new(407.0, 68.0, 75.0, 38.0));
        assert_eq!(l.apply.w, 464.0);
    }

    #[test]
    fn the_window_height_follows_the_status_lines() {
        assert_eq!(window_height(1), 274);
        assert_eq!(window_height(0), 274);
        assert_eq!(window_height(3), 302);
    }

    #[test]
    fn the_lock_is_named_per_window() {
        let env = |k: &str| (k == "XDG_RUNTIME_DIR").then(|| "/run/user/1000".to_string());
        assert_eq!(crate::settingswin::lock_path_named(env, "sky-panel-datetime.lock"), Some(PathBuf::from("/run/user/1000/sky-panel-datetime.lock")));
        assert_eq!(crate::settingswin::lock_path_named(|_| None, "sky-panel-datetime.lock"), None);
    }

    /// `timedatectl` as a script: NTP on, the state read fine, `set-ntp false` refused.
    struct Fake;

    impl Runner for Fake {
        fn run(&self, argv: &[String], _: Duration) -> Result<Output, String> {
            let out = |code: i32, stdout: &str, stderr: &str| Ok(Output { code, stdout: stdout.into(), stderr: stderr.into() });
            if argv == ntp_argv().as_slice() {
                out(0, "yes\n", "")
            } else if argv == state_argv().as_slice() {
                out(0, "Timezone=Europe/Kyiv\nNTPSynchronized=yes\n", "")
            } else if argv == Job::SetNtp(false).argv().as_slice() {
                out(1, "", "sudo: a password is required\n")
            } else {
                Err(format!("unexpected {argv:?}"))
            }
        }
    }

    /// `timedatectl` that ends with a failure and says nothing.
    struct Silent;

    impl Runner for Silent {
        fn run(&self, _: &[String], _: Duration) -> Result<Output, String> {
            Ok(Output { code: 1, stdout: String::new(), stderr: String::new() })
        }
    }

    fn fake_window(zone: Option<&str>) -> (DateTime, mpsc::Receiver<()>) {
        window_with(Arc::new(Fake), zone)
    }

    fn window_with(runner: Arc<dyn Runner>, zone: Option<&str>) -> (DateTime, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let wake: wl::Waker = Arc::new(move || {
            if let Ok(t) = tx.lock() {
                let _ = t.send(());
            }
        });
        (DateTime::new(Service::with(runner, wake), en(), zone, "2026-11-18".into(), "22:44:44".into()), rx)
    }

    #[test]
    fn the_service_reads_ntp_and_a_refused_switch_rolls_back() {
        let (mut w, rx) = fake_window(Some("Europe/Kyiv"));
        assert_eq!(w.zone_text, "Time zone: Europe/Kyiv");
        rx.recv_timeout(Duration::from_secs(5)).expect("the NTP read wakes the window");
        assert_eq!(w.model.phase, Phase::Loading, "nothing changes before the wake is handled");
        w.woken();
        assert_eq!((w.model.phase.clone(), w.model.ntp), (Phase::Idle, true));
        w.toggle(false);
        assert!(!w.model.ntp);
        rx.recv_timeout(Duration::from_secs(5)).expect("the job wakes the window");
        w.woken();
        assert_eq!((w.model.phase.clone(), w.model.ntp, w.model.status.as_str()), (Phase::Idle, true, "sudo: a password is required"));
        assert!(rx.try_recv().is_err(), "one wake per event");
        let (w, _rx) = fake_window(None);
        assert_eq!(w.zone_text, "Time zone: Unknown time zone");
    }

    fn ui() -> Ui {
        let env = |k: &str| std::env::var(k).ok();
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        Ui::load(&env, THEME, &session).expect("ui")
    }

    fn pass(ui: &mut Ui, gst: &mut GuiState, pm: &mut Pixmap, w: &mut DateTime, ev: Option<Ev>, paint: bool) {
        let pal = Pal::sky_menu(THEME);
        let mut g = Gui::new(ui, pm, gst, &pal, Pass { dpr: 1.0, ev, mods: Mods::default(), paint });
        w.frame(&mut g, Rect::new(0.0, 0.0, 410.0, 274.0));
        g.finish();
    }

    #[test]
    fn change_exits_10_and_escape_exits_0_even_from_an_entry() {
        let mut ui = ui();
        let mut pm = Pixmap::new(410, 274).expect("pm");
        let (mut w, _rx) = fake_window(None);
        let mut gst = GuiState::default();
        // "Change…" is on while the read is still running
        for ev in [Ev::Move(354.0, 87.0), Ev::Down(354.0, 87.0), Ev::Up(354.0, 87.0)] {
            pass(&mut ui, &mut gst, &mut pm, &mut w, Some(ev), false);
        }
        assert_eq!(w.exit_code(), Some(EXIT_CHANGE));

        let (mut w, _rx) = fake_window(None);
        w.model.on_event(Event::Ntp(Ok(false)), &en());
        let mut gst = GuiState::default();
        for ev in [Ev::Move(100.0, 160.0), Ev::Down(100.0, 160.0), Ev::Up(100.0, 160.0)] {
            pass(&mut ui, &mut gst, &mut pm, &mut w, Some(ev), false);
        }
        assert_eq!(gst.focus, Some(id_of("datetime.date")));
        pass(&mut ui, &mut gst, &mut pm, &mut w, Some(Ev::Key(Key::Enter, Mods::default())), false);
        assert_eq!((w.exit_code(), w.model.phase.clone()), (None, Phase::Idle), "Enter in an entry does nothing");
        pass(&mut ui, &mut gst, &mut pm, &mut w, Some(Ev::Key(Key::Escape, Mods::default())), false);
        assert_eq!(w.exit_code(), Some(0));

        let (mut w, _rx) = fake_window(None);
        w.request_close();
        assert_eq!(w.exit_code(), Some(0));
    }

    /// Through the service and the drawn window: nothing but "Change…" takes a press while it is not known whether NTP is on.
    #[test]
    fn an_unanswered_ntp_question_is_not_shown_as_off() {
        let mut ui = ui();
        let mut pm = Pixmap::new(410, 274).expect("pm");
        let (mut w, rx) = window_with(Arc::new(Silent), None);
        rx.recv_timeout(Duration::from_secs(5)).expect("the NTP read wakes the window");
        w.woken();
        let mut gst = GuiState::default();
        pass(&mut ui, &mut gst, &mut pm, &mut w, None, false);
        assert_eq!(gst.order, [id_of("datetime.change")]);
        assert_eq!(w.model.status, en().t("clock.command_failed"));
        for (x, y) in [(367.0, 37.0), (205.0, 211.0)] {
            for ev in [Ev::Move(x, y), Ev::Down(x, y), Ev::Up(x, y)] {
                pass(&mut ui, &mut gst, &mut pm, &mut w, Some(ev), false);
            }
        }
        assert_eq!(w.model.status, en().t("clock.command_failed"), "a press of the switch or of Apply starts nothing");
    }

    /// The two pictures of the old window, off-screen at scale 1 over black (the old screenshots' background).
    #[test]
    #[ignore = "writes work/2026-11-18-time-menu/new/time-settings*.png"]
    fn datetime_picture() {
        let mut ui = ui();
        let dir = PathBuf::from(env!("SKY_SAMPLES")).join("2026-11-18-time-menu/new");
        std::fs::create_dir_all(&dir).expect("dir");
        for (ntp, name) in [(true, "time-settings.png"), (false, "time-settings-manual.png")] {
            let (mut w, _rx) = fake_window(Some("Europe/Kyiv"));
            w.model.on_event(Event::Ntp(Ok(ntp)), &en());
            let mut gst = GuiState::default();
            let mut pm = Pixmap::new(410, 274).expect("pm");
            let pal = Pal::sky_menu(THEME);
            {
                let mut g = Gui::new(&mut ui, &mut pm, &mut gst, &pal, Pass { dpr: 1.0, ev: None, mods: Mods::default(), paint: true });
                w.frame(&mut g, Rect::new(0.0, 0.0, 410.0, 274.0));
                let face = g.face.clone();
                eprintln!("E1 {:?} text_w(\"0123456789\") = {:.2}", face, g.text_w("0123456789", T::NORMAL));
                g.finish();
            }
            let mut out = Pixmap::new(410, 274).expect("pm");
            out.fill(Color::BLACK);
            out.draw_pixmap(0, 0, pm.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
            out.save_png(dir.join(name)).expect("png");
        }
    }
}
