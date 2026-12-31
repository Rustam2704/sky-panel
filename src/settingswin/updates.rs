//! Release status and actions for the settings window.
//!
//! The page shows what the layout folder says now, not what it said at the opening: a new build can still be taken back while the
//! window is open, so the facts are read again at every change there (`woken`).

use super::geom::Rect;
use super::input::{Ev, Key};
use super::kit::{Align, Gui, T};
use super::wl::Waker;
use rustam_update::{feed, layout, net::Net};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};

#[derive(Clone)]
pub struct Facts {
    pub installed: String,
    pub managed: bool,
    pub previous: Option<String>,
    pub failed: Option<String>,
    /// The current build has not proved itself yet: no update goes past it.
    pub trial: bool,
    /// The current build is the one this window runs from.
    pub own: bool,
}

#[derive(Clone)]
pub enum Check {
    Running,
    UpToDate,
    Available(String),
    NoBuild(String),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice { Update, Back }

type Starter = Box<dyn FnMut(&[&str]) -> Result<(), String>>;

type Reader = Box<dyn Fn() -> Facts>;

pub struct UpdatesPage {
    facts: Facts,
    read: Reader,
    check: Check,
    receiver: Option<Receiver<Check>>,
    starter: Starter,
    choice: Option<Choice>,
    start_error: Option<String>,
    started: bool,
    note: Option<String>,
}

impl UpdatesPage {
    pub fn new(facts: Facts, check: Check) -> Self {
        let same = facts.clone();
        Self { facts, read: Box::new(move || same.clone()), check, receiver: None, starter: Box::new(start_unit), choice: None, start_error: None, started: false, note: None }
    }

    pub fn open(waker: Waker, note: Option<String>) -> Self {
        let read = layout_reader(installed_builds(), std::env::current_exe().ok());
        let mut page = Self::open_with(read(), waker, check_release);
        page.read = Box::new(read);
        page.note = note;
        page
    }

    fn open_with(facts: Facts, waker: Waker, checker: impl FnOnce() -> Check + Send + 'static) -> Self {
        let mut page = Self::new(facts, Check::Running);
        if page.facts.managed {
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = sender.send(checker());
                waker();
            });
            page.receiver = Some(receiver);
        }
        page
    }

    pub fn woken(&mut self) {
        if let Some(receiver) = &self.receiver && let Ok(check) = receiver.try_recv() {
            self.check = check;
            self.receiver = None;
        }
        self.facts = (self.read)();
        // a question about something that can no longer be done is taken away
        let stale = match self.choice {
            Some(Choice::Update) => self.facts.trial || !self.facts.own,
            Some(Choice::Back) => self.facts.previous.is_none(),
            None => false,
        };
        if stale { self.choice = None; }
    }

    /// The note of the update that opened this window, for as long as what it says is so.
    fn shown_note(&self) -> Option<&str> {
        self.note.as_deref().filter(|note| crate::update::note_holds(note, &self.facts.installed))
    }

    fn update_enabled(&self) -> bool { !self.started && !self.facts.trial }

    pub fn modal_open(&self) -> bool { self.choice.is_some() }

    pub fn launch_started(&self) -> bool { self.started }

    pub fn frame(&mut self, g: &mut Gui, area: Rect) {
        let x = area.x + 16.0;
        let value_x = x + 170.0;
        let value_w = (area.right() - 16.0 - value_x).max(0.0);
        let row = |y| Rect::new(x, y, 160.0, 30.0);
        let value = |y| Rect::new(value_x, y, value_w, 30.0);
        let line_h = g.text_h(T::NORMAL);
        let offset = if let Some(note) = self.shown_note() {
            let lines = g.wrap(note, T::NORMAL, area.w - 32.0);
            for (i, line) in lines.iter().enumerate() {
                g.text(x, area.y + 28.0 + i as f64 * line_h, line, T::NORMAL);
            }
            lines.len() as f64 * line_h + 18.0
        } else { 0.0 };

        g.text_in(row(area.y + 24.0 + offset), "Installed:", T::NORMAL, Align::Left);
        g.text_in(value(area.y + 24.0 + offset), &self.facts.installed, T::NORMAL, Align::Left);

        g.text_in(row(area.y + 76.0 + offset), "Updates:", T::NORMAL, Align::Left);
        let status = self.status_text();
        for (i, line) in g.wrap(&status, T::NORMAL, value_w).iter().enumerate() {
            g.text(value_x, area.y + 82.0 + offset + i as f64 * line_h, line, T::NORMAL);
        }

        if let Check::Available(version) = &self.check && self.facts.managed && self.facts.own {
            let label = format!("Update to {version}");
            if g.button("upd.update", Rect::new(value_x, area.y + 143.0 + offset, 230.0, 30.0), Some("system-software-update"), &label, self.update_enabled()) {
                self.choice = Some(Choice::Update);
                self.start_error = None;
            }
        }

        g.text_in(row(area.y + 218.0 + offset), "Previous build:", T::NORMAL, Align::Left);
        let previous = self.facts.previous.as_deref().unwrap_or("none");
        g.text_in(value(area.y + 218.0 + offset), previous, T::NORMAL, Align::Left);
        if self.facts.managed && self.facts.previous.is_some()
            && g.button("upd.back", Rect::new(value_x, area.y + 263.0 + offset, 230.0, 30.0), Some("edit-undo"), "Go back", !self.started)
        {
            self.choice = Some(Choice::Back);
            self.start_error = None;
        }

        if let Some(failed) = &self.facts.failed {
            g.text(x, area.y + 331.0 + offset, &format!("Build {failed} did not work and was taken back."), T::NORMAL);
        }
        if let Some(error) = &self.start_error {
            g.fill(Rect::new(x, area.y + 360.0 + offset, area.w - 32.0, 46.0), 4.0, [95, 28, 35, 255]);
            for (i, line) in g.wrap(&format!("Could not start: {error}"), T::NORMAL, area.w - 48.0).iter().enumerate() {
                g.text(x + 8.0, area.y + 366.0 + offset + i as f64 * line_h, line, T::NORMAL);
            }
        }
        if self.started {
            g.text(x, area.y + 420.0 + offset, "Updating… the panel restarts in a moment.", T::NORMAL);
        }
        g.text(x, area.bottom() - 28.0, "The panel restarts on the chosen build; this window opens again with the result.", T::SMALL.dim(0.65));
    }

    fn status_text(&self) -> String {
        if !self.facts.managed {
            "This build was not installed from a release: it is updated by building it again (make install)".to_owned()
        } else if !self.facts.own {
            "Another build is installed now: open this window again to check for updates".to_owned()
        } else if self.facts.trial {
            "This build is on trial until the panel has worked on it for a minute".to_owned()
        } else {
            match &self.check {
                Check::Running => "Checking…".to_owned(),
                Check::UpToDate => "Up to date".to_owned(),
                Check::Available(version) => format!("sky-panel {version} is available"),
                Check::NoBuild(version) => format!("Release {version} has no build for this system"),
                Check::Failed(why) => format!("Could not check: {why}"),
            }
        }
    }

    pub fn modal_frame(&mut self, g: &mut Gui, win: Rect) {
        let Some(choice) = self.choice else { return };
        let (title, build) = match choice {
            Choice::Update => ("Update", match &self.check { Check::Available(version) => version.as_str(), _ => return }),
            Choice::Back => ("Go back", self.facts.previous.as_deref().unwrap_or("previous build")),
        };
        let f = g.dialog_frame(win, (440.0, 170.0), title);
        let message = format!("The panel restarts on {build}. Continue?");
        let line_h = g.text_h(T::NORMAL);
        for (i, line) in g.wrap(&message, T::NORMAL, f.w - 32.0).iter().enumerate() {
            g.text(f.x + 16.0, f.y + 54.0 + i as f64 * line_h, line, T::NORMAL);
        }
        let y = f.bottom() - 42.0;
        let cancel_x = f.right() - 16.0 - 96.0;
        let continue_x = cancel_x - 8.0 - 110.0;
        let yes = g.button("upd.continue", Rect::new(continue_x, y, 110.0, 30.0), Some("dialog-ok"), "Continue", true);
        let no = g.button("upd.cancel", Rect::new(cancel_x, y, 96.0, 30.0), Some("dialog-cancel"), "Cancel", true);
        let mut enter = false;
        let mut escape = false;
        if !g.consumed_already() {
            match g.ev {
                Some(Ev::Key(Key::Enter, _)) => { enter = true; g.consume(); }
                Some(Ev::Key(Key::Escape, _)) => { escape = true; g.consume(); }
                _ => {}
            }
        }
        if yes || enter {
            let args: &[&str] = match choice { Choice::Update => &["update", "--reopen-settings"], Choice::Back => &["update", "--back", "--reopen-settings"] };
            match (self.starter)(args) {
                Ok(()) => { self.started = true; self.start_error = None; }
                Err(error) => { self.start_error = Some(last_chars(error.trim(), 200)); }
            }
            self.choice = None;
        } else if no || escape {
            self.choice = None;
        }
    }
}

fn last_chars(s: &str, n: usize) -> String {
    s.chars().rev().take(n).collect::<String>().chars().rev().collect()
}

/// Where this user's builds are installed, by the environment.
pub(super) fn installed_builds() -> Option<layout::Dirs> {
    let env = |name: &str| std::env::var_os(name);
    layout::Dirs::from_env(&crate::update::APP, &env).ok()
}

/// The folder of the installed builds `dirs` and the names in it that change what the page says. `None` when there is no such folder:
/// whoever follows it would make it, and nothing may be made here.
pub(super) fn layout_folder(dirs: Option<&layout::Dirs>) -> Option<(PathBuf, &'static [&'static str])> {
    let root = dirs?.root();
    root.is_dir().then_some((root, crate::update::LAYOUT_FILES))
}

/// Reads the facts of the layout `dirs` for the program started as `exe`, as often as asked. Which build that program is of is
/// settled here, once: its folder may be gone later.
fn layout_reader(dirs: Option<layout::Dirs>, exe: Option<PathBuf>) -> impl Fn() -> Facts {
    // only a release updates itself (`command::updates_itself`): a build of `make install` is a developer build
    let running = dirs.as_ref().zip(exe.as_ref()).and_then(|(dirs, exe)| match layout::origin(dirs, exe) {
        layout::Origin::Managed { id, release: true, .. } => Some(id),
        _ => None,
    });
    move || facts_of(dirs.as_ref(), running.as_deref())
}

/// `running`: the build of this window when it is a managed release.
fn facts_of(dirs: Option<&layout::Dirs>, running: Option<&str>) -> Facts {
    let label = |dirs: &layout::Dirs, id: String| layout::build_of(dirs, &id).map_or(id, |build| build.label());
    let current = dirs.and_then(layout::current);
    let own = running.is_none() || current.as_deref() == running;
    let installed = match (running, dirs, current) {
        (Some(_), Some(dirs), Some(id)) => label(dirs, id),
        _ => crate::update::own().label(),
    };
    let previous = dirs.and_then(|dirs| layout::previous(dirs).map(|id| label(dirs, id)));
    let failed = dirs.and_then(layout::failed).map(|failed| failed.version);
    let trial = dirs.and_then(crate::update::on_trial).is_some();
    Facts { installed, managed: running.is_some(), previous, failed, trial, own }
}

fn check_release() -> Check {
    let env = |name: &str| std::env::var_os(name);
    let app = &crate::update::APP;
    let net = Net::new(&app.user_agent(&crate::update::own()));
    match feed::check(&net, &feed::address(app, &env), &app.keys(), &crate::update::own(), feed::platform()) {
        feed::Check::UpToDate => Check::UpToDate,
        feed::Check::Available(release) => Check::Available(release.version),
        feed::Check::NoBuildForThisPlatform { version } => Check::NoBuild(version),
        feed::Check::Failed(why) => Check::Failed(why.text(app)),
    }
}

fn start_unit(args: &[&str]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let output = Command::new("systemd-run")
        .args(["--user", "--unit=sky-panel-update", "--collect", "--quiet"])
        .arg(exe).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .output().map_err(|error| error.to_string())?;
    if output.status.success() { return Ok(()); }
    let detail = String::from_utf8_lossy(&output.stderr);
    let detail = detail.trim();
    Err(if detail.is_empty() { output.status.to_string() } else { last_chars(detail, 200) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settingswin::input::Mods;
    use crate::settingswin::kit::{GuiState, Pal, Pass, id_of};
    use crate::settingswin::session::system_runner;
    use crate::settingswin::shell::Shell;
    use crate::settingswin::wl;
    use crate::wayland::surfaces::Ui;
    use std::sync::{Arc, Mutex};
    use tiny_skia::Pixmap;

    fn facts(managed: bool, previous: bool) -> Facts {
        Facts {
            installed: "0.1.0 (540531d, 2026-12-02)".into(),
            managed,
            previous: previous.then(|| "0.0.9 (1a2b3c4, 2026-11-30)".into()),
            failed: None,
            trial: false,
            own: true,
        }
    }

    /// Release 1.0 installed, then the switch to 2.0, which is on trial; the window runs from 2.0.
    struct Switched { _temp: crate::scratch::ScratchDir, dirs: layout::Dirs, old: String, new: String }

    impl Switched {
        fn new(name: &str) -> Self {
            use crate::update::tests::{add, sealed, tried};
            let temp = crate::scratch::ScratchDir::new(name);
            let dirs = layout::Dirs::under(&crate::update::APP, &temp.join("prefix"));
            let old = sealed(&temp, "old", "1.0");
            let new = sealed(&temp, "new", "2.0");
            for package in [&old, &new] {
                add(&dirs, package);
                let _switched = layout::switch(&dirs, &layout::Lock::take(&dirs).unwrap(), &package.id).unwrap();
            }
            tried(&dirs, &new.id, &old.id);
            Self { dirs, old: old.id, new: new.id, _temp: temp }
        }

        fn page(&self, check: Check) -> UpdatesPage {
            let read = layout_reader(Some(self.dirs.clone()), Some(self.dirs.version(&self.new).join("sky-panel")));
            let mut page = UpdatesPage::new(read(), check);
            page.read = Box::new(read);
            page
        }

        fn passed(&self) { std::fs::remove_file(self.dirs.root().join("trial")).unwrap(); }

        /// What the way back does to the layout.
        fn taken_back(&self) {
            let lock = layout::Lock::take(&self.dirs).unwrap();
            assert!(layout::undo_switch(&self.dirs, &lock, &self.new).unwrap());
            layout::mark_failed(&self.dirs, &lock, &self.new).unwrap();
            let _ = std::fs::remove_file(self.dirs.root().join("trial"));
        }
    }

    #[test]
    fn a_build_taken_back_while_the_window_is_open_is_not_shown_as_installed() {
        let layout = Switched::new("updates-taken-back");
        assert_eq!(layout::previous(&layout.dirs).as_deref(), Some(layout.old.as_str()));
        let mut page = layout.page(Check::UpToDate);
        page.note = Some("Updated to 2.0".into());
        assert!(page.facts.installed.starts_with("2.0") && page.facts.trial && page.facts.own);
        assert!(page.facts.previous.as_deref().is_some_and(|previous| previous.starts_with("1.0")));
        assert_eq!(page.shown_note(), Some("Updated to 2.0"));
        assert!(has(&draw(&mut page, None), "upd.back"));

        layout.taken_back();
        page.woken();
        assert!(page.facts.installed.starts_with("1.0") && !page.facts.trial && !page.facts.own);
        assert_eq!(page.facts.previous, None);
        assert_eq!(page.facts.failed.as_deref(), Some("2.0"));
        assert_eq!(page.shown_note(), None);
        assert_eq!(page.status_text(), "Another build is installed now: open this window again to check for updates");
        assert!(!has(&draw(&mut page, None), "upd.back"));
    }

    #[test]
    fn the_end_of_the_trial_brings_the_check_back() {
        let layout = Switched::new("updates-trial-passed");
        let mut page = layout.page(Check::Available("3.0".into()));
        assert_eq!(page.status_text(), "This build is on trial until the panel has worked on it for a minute");
        assert!(!page.update_enabled());
        layout.passed();
        page.woken();
        assert_eq!(page.status_text(), "sky-panel 3.0 is available");
        assert!(page.update_enabled());
        assert!(has(&draw(&mut page, None), "upd.update"));
    }

    #[test]
    fn a_question_to_go_back_is_closed_when_there_is_no_build_to_go_back_to() {
        let layout = Switched::new("updates-question");
        let mut page = layout.page(Check::UpToDate);
        page.choice = Some(Choice::Back);
        page.woken();
        assert!(page.modal_open());
        layout.taken_back();
        page.woken();
        assert!(!page.modal_open());
    }

    /// The loop's data of a window without a compositor.
    struct Loop { app: Box<dyn wl::App>, repaints: u32 }

    impl wl::Followed for Loop {
        fn followed(&mut self) -> &mut dyn wl::App { &mut *self.app }

        fn repaint_every_surface(&mut self) { self.repaints += 1; }
    }

    /// Through everything the window process puts between the loop and the page: the app of the window, the shell, the page.
    #[test]
    fn a_change_of_the_layout_reaches_the_page() {
        let layout = Switched::new("updates-watch");
        let mut page = layout.page(Check::UpToDate);
        let seen = Arc::new(Mutex::new(Vec::<Facts>::new()));
        let log = seen.clone();
        let read = std::mem::replace(&mut page.read, Box::new(|| facts(false, false)));
        page.read = Box::new(move || {
            let now = read();
            log.lock().unwrap().push(now.clone());
            now
        });
        let shell = Shell::showing_updates(page, layout.dirs.clone());
        let mut data = Loop { app: wl::content_app(Box::new(shell), None), repaints: 0 };
        let mut events: calloop::EventLoop<Loop> = calloop::EventLoop::try_new().unwrap();
        // the trial ends between the page's first reading and the watch: it is read again as soon as the watch is there
        layout.passed();
        wl::follow(&events.handle(), &mut *data.app);
        assert!(seen.lock().unwrap().last().is_some_and(|facts| !facts.trial));
        layout.taken_back();
        // the events are queued by the time the change returns: the wait is only a bound for a watch that says nothing
        events.dispatch(Some(std::time::Duration::from_secs(2)), &mut data).unwrap();
        assert!(seen.lock().unwrap().last().is_some_and(|facts| facts.previous.is_none()));
        assert!(data.repaints > 0);
    }

    fn draw_with_state(page: &mut UpdatesPage, event: Option<Ev>, state: &mut GuiState) {
        let theme = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |_: &str| None;
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, theme, &session).expect("ui");
        let pal = Pal::from_theme(theme);
        let mut pixmap = Pixmap::new(900, 700).expect("pixmap");
        let mut g = Gui::new(&mut ui, &mut pixmap, state, &pal, Pass {
            dpr: 1.0, ev: event, mods: Mods::default(), paint: false,
        });
        page.frame(&mut g, Rect::new(171.0, 0.0, 729.0, 648.0));
        if page.modal_open() { page.modal_frame(&mut g, Rect::new(0.0, 0.0, 900.0, 700.0)); }
        g.finish();
    }

    fn draw(page: &mut UpdatesPage, event: Option<Ev>) -> GuiState {
        let mut state = GuiState::default();
        draw_with_state(page, event, &mut state);
        state
    }

    fn painted(page: &mut UpdatesPage) -> Pixmap {
        let theme = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |_: &str| None;
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, theme, &session).expect("ui");
        let pal = Pal::from_theme(theme);
        let mut pixmap = Pixmap::new(900, 700).expect("pixmap");
        let mut state = GuiState::default();
        let mut g = Gui::new(&mut ui, &mut pixmap, &mut state, &pal, Pass {
            dpr: 1.0, ev: None, mods: Mods::default(), paint: true,
        });
        page.frame(&mut g, Rect::new(171.0, 0.0, 729.0, 648.0));
        g.finish();
        pixmap
    }

    fn has(state: &GuiState, id: &str) -> bool { state.order.contains(&id_of(id)) }

    #[test]
    fn states_draw_with_the_expected_actions() {
        let cases = [
            (Check::Running, "Checking…", false, true),
            (Check::UpToDate, "Up to date", false, true),
            (Check::Available("0.2.0".into()), "sky-panel 0.2.0 is available", true, true),
            (Check::NoBuild("0.2.0".into()), "Release 0.2.0 has no build for this system", false, true),
            (Check::Failed("offline".into()), "Could not check: offline", false, true),
        ];
        for (check, expected, update, back) in cases {
            let mut page = UpdatesPage::new(facts(true, true), check);
            assert_eq!(page.status_text(), expected);
            let state = draw(&mut page, None);
            assert_eq!(has(&state, "upd.update"), update);
            assert_eq!(has(&state, "upd.back"), back);
        }
        let mut page = UpdatesPage::new(facts(true, false), Check::UpToDate);
        assert!(!has(&draw(&mut page, None), "upd.back"));

        let mut noted = UpdatesPage::new(facts(true, false), Check::UpToDate);
        let plain = painted(&mut noted);
        noted.note = Some("Updated to 0.1.0".into());
        assert_ne!(painted(&mut noted).data(), plain.data(), "the note is drawn above the facts");
        noted.note = Some("Updated to 0.1.3".into());
        assert_eq!(painted(&mut noted).data(), plain.data(), "that version is not the installed one");
    }

    #[test]
    fn confirmation_starts_exact_command_and_handles_cancel_or_failure() {
        for (choice, expected) in [(Choice::Update, vec!["update", "--reopen-settings"]), (Choice::Back, vec!["update", "--back", "--reopen-settings"])] {
            let calls = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
            let logged = Arc::clone(&calls);
            let mut page = UpdatesPage::new(facts(true, true), Check::Available("0.2.0".into()));
            page.starter = Box::new(move |args| {
                logged.lock().unwrap().push(args.iter().map(|arg| (*arg).to_owned()).collect());
                Ok(())
            });
            page.choice = Some(choice);
            draw(&mut page, Some(Ev::Key(Key::Escape, Mods::default())));
            assert!(!page.modal_open());
            assert!(calls.lock().unwrap().is_empty());
            page.choice = Some(choice);
            let mut state = GuiState::default();
            draw_with_state(&mut page, Some(Ev::Down(600.0, 408.0)), &mut state);
            draw_with_state(&mut page, Some(Ev::Up(600.0, 408.0)), &mut state);
            assert!(!page.modal_open());
            assert!(calls.lock().unwrap().is_empty());
            page.choice = Some(choice);
            draw(&mut page, Some(Ev::Key(Key::Enter, Mods::default())));
            assert_eq!(*calls.lock().unwrap(), [expected]);
            assert!(page.started);
            let state = draw(&mut page, None);
            assert!(!has(&state, "upd.update") && !has(&state, "upd.back"));
        }

        let mut failed = UpdatesPage::new(facts(true, true), Check::Available("0.2.0".into()));
        failed.starter = Box::new(|_| Err("a failed unit".into()));
        failed.choice = Some(Choice::Update);
        draw(&mut failed, Some(Ev::Key(Key::Enter, Mods::default())));
        assert_eq!(failed.start_error.as_deref(), Some("a failed unit"));
        let state = draw(&mut failed, None);
        assert!(has(&state, "upd.update") && has(&state, "upd.back"));
    }

    #[test]
    fn launched_update_closes_the_original_settings_window() {
        let mut page = UpdatesPage::new(facts(true, false), Check::UpToDate);
        page.started = true;
        let mut shell = Shell::new(Box::new(system_runner));
        shell.show_updates_for_picture(page);
        let theme = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let env = |_: &str| None;
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, theme, &session).expect("ui");
        let pal = Pal::from_theme(theme);
        let mut pixmap = Pixmap::new(900, 700).expect("pixmap");
        let mut state = GuiState::default();
        let mut g = Gui::new(&mut ui, &mut pixmap, &mut state, &pal, Pass {
            dpr: 1.0, ev: None, mods: Mods::default(), paint: false,
        });
        shell.frame(&mut g, Rect::new(0.0, 0.0, 900.0, 700.0));
        g.finish();
        assert!(shell.quit);
    }

    #[test]
    fn unmanaged_page_does_not_start_a_check_or_offer_actions() {
        let mut page = UpdatesPage::open_with(facts(false, true), Arc::new(|| panic!("woken")), || panic!("checked"));
        assert!(page.receiver.is_none());
        assert_eq!(page.status_text(), "This build was not installed from a release: it is updated by building it again (make install)");
        let state = draw(&mut page, None);
        assert!(!has(&state, "upd.update") && !has(&state, "upd.back"));
    }

    #[test]
    fn completed_check_is_received_when_woken() {
        let (wake_tx, wake_rx) = mpsc::channel();
        let mut page = UpdatesPage::open_with(facts(true, false), Arc::new(move || { wake_tx.send(()).unwrap(); }), || Check::UpToDate);
        wake_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        page.woken();
        assert_eq!(page.status_text(), "Up to date");
    }

    #[test]
    #[ignore = "writes review pictures"]
    fn updates_page_pictures() {
        let theme = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");
        let pal = Pal::from_theme(theme);
        let env = |_: &str| None;
        let session = crate::data::sessionconfig::SessionConfig::read(&env);
        let mut ui = Ui::load(&env, theme, &session).expect("ui");
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/review/updates-page");
        std::fs::create_dir_all(&folder).unwrap();

        for n in 1..=6 {
            let mut build = facts(n != 5, matches!(n, 1 | 4 | 6));
            if n == 5 { build.installed = "0.1.0 (developer build)".into(); }
            if n == 6 { build.failed = Some("0.2.0".into()); }
            let check = match n {
                1 | 4 => Check::Available("0.2.0".into()),
                2 | 6 => Check::UpToDate,
                _ => Check::Running,
            };
            let mut page = UpdatesPage::new(build, check);
            if n == 4 { page.choice = Some(Choice::Update); }
            let mut shell = Shell::new(Box::new(system_runner));
            shell.show_updates_for_picture(page);
            let mut pixmap = Pixmap::new(900, 700).unwrap();
            let mut state = GuiState::default();
            let mut g = Gui::new(&mut ui, &mut pixmap, &mut state, &pal, Pass {
                dpr: 1.0, ev: None, mods: Mods::default(), paint: true,
            });
            shell.frame(&mut g, Rect::new(0.0, 0.0, 900.0, 700.0));
            g.finish();
            pixmap.save_png(folder.join(format!("updates-{n}.png"))).unwrap();
        }
    }
}
