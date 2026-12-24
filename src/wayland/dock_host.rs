//! The dock's models on the panel side (step 3.2): one `TasksModel` per panel (the dock plasmoid owns one per applet instance),
//! fed from the window model of step 3.1 and the launcher list of step 3.6, publishing what each panel's dock item draws.
//!
//! ```text
//! windows::Model + launchers.json entries --Source::rows--> [Row] --TasksModel::apply (per panel: filterByScreen when the dock's by_screen setting is on)--> view()
//!   --> items::Feed::Dock(DockFeed { output name -> [TopRow] })   (remembered by Live, replayed to every scene built later)
//! ```
//!
//! Bench seam: `SKY_DUMP_DOCK=<file>` writes the rows of every panel's model as JSON after each change (the scenario compares it with the
//! compositor's own window list), like `SKY_DUMP_WINDOWS` does for the window model.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde_json::json;

use crate::data::appdata::ServiceDb;
use crate::data::launchers::{self, Entry, State};
use crate::data::sessionconfig::SessionConfig;
use crate::data::tasks::{dump_rows, Source, TasksModel, TopRow};
use crate::items::dock_click::{telegram_slot, TargetId};
use crate::data::windows::{Model, Rect, Screen};
use crate::items::dock::DockFeed;
use crate::log;

/// A panel as the dock needs to know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelRef {
    /// connector name of its output
    pub output: String,
    /// `filterByScreen`: this panel lists only the windows of its own screen. Plasma sets it for every copy panel; here it is
    /// the dock item's `by_screen` setting and the caller (app.rs `dock_changed`) decides, default off.
    pub by_screen: bool,
}

pub struct DockHost {
    source: Source,
    models: HashMap<String, TasksModel>,
    /// the launcher list as `launchers.json` holds it (None until the watcher reported)
    list: Option<Vec<String>>,
    last: DockFeed,
    /// the `dock-model` summary last printed per output (S1-7: a line only when it says something new)
    logged: HashMap<String, Summary>,
    dump: Option<PathBuf>,
    /// the Telegram indicator's own `TasksModel` (`indicator main.qml:150-158`: no launchers, no screen filter) and its rows
    telegram: TasksModel,
    telegram_rows: Vec<TopRow>,
    /// what the interactions (clicks, list, menu, drag) remember: steps 3.3 / 3.4 (`wayland/dock_ui.rs`)
    pub ui: super::dock_ui::DockUi,
}

impl DockHost {
    pub fn new(env: &dyn Fn(&str) -> Option<String>) -> DockHost {
        DockHost {
            source: Source::new(ServiceDb::from_env(env)),
            models: HashMap::new(),
            list: None,
            last: DockFeed::default(),
            logged: HashMap::new(),
            dump: env("SKY_DUMP_DOCK").filter(|p| !p.is_empty()).map(PathBuf::from),
            telegram: TasksModel::new(),
            telegram_rows: Vec::new(),
            ui: Default::default(),
        }
    }

    /// A host over a given application database and process table (tests).
    pub fn with_source(source: Source) -> DockHost {
        DockHost { source, models: HashMap::new(), list: None, last: DockFeed::default(), logged: HashMap::new(), dump: None, telegram: TasksModel::new(), telegram_rows: Vec::new(), ui: Default::default() }
    }

    /// `launchers.json` was read (start) or edited by somebody else. An absent file is the built-in list of a brand-new dock
    /// (`sky-panel.js:54`, DCK-003); a file that is not a list of strings keeps the list the dock has (the original left it alone).
    /// True when the dock's list changed.
    pub fn set_launchers(&mut self, state: &State) -> bool {
        let new = match state {
            State::List(l) => l.clone(),
            State::Absent => launchers::DEFAULT_LAUNCHERS.iter().map(|s| s.to_string()).collect(),
            State::Invalid(_) => return false,
        };
        if self.list.as_ref() == Some(&new) {
            return false;
        }
        self.list = Some(new);
        true
    }

    /// The launcher list the dock model shows now.
    pub fn launcher_list(&self) -> &[String] {
        self.list.as_deref().unwrap_or(&[])
    }

    /// The rows of one `DockInteractions` instance's model (empty before the first feed).
    pub fn rows_of(&self, target: &TargetId) -> &[TopRow] {
        match target {
            TargetId::Dock(output) => self.last.views.get(output).map_or(&[], Vec::as_slice),
            TargetId::Telegram => &self.telegram_rows,
            TargetId::Application(_) => &self.telegram_rows,
        }
    }

    /// The Telegram indicator's slot (`chooseSlot`): the key of its row, if there is one.
    pub fn telegram_key(&self) -> Option<crate::data::tasks::Key> {
        telegram_slot(&self.telegram_rows).map(|r| r.key.clone())
    }

    /// The application database (to resolve a launcher URL when an app is started).
    pub fn db(&self) -> &ServiceDb {
        self.source.db()
    }

    /// The launcher URL of the program a process belongs to (`Source::program_of`).
    pub fn program_of(&self, pid: u32) -> String {
        self.source.program_of(pid)
    }

    /// `KSycoca::databaseChanged` → `clearCacheAndRefresh`
    pub fn reload(&mut self, db: ServiceDb) {
        self.source.reload(db);
        self.last = DockFeed::default();
    }

    pub fn models(&self) -> &HashMap<String, TasksModel> {
        &self.models
    }

    /// Fonts, frame and icons of the dock's windows and the accent (read once, at start).
    pub fn with_theme(mut self, env: &dyn Fn(&str) -> Option<String>, theme_text: &str, session: &SessionConfig) -> DockHost {
        self.ui.load(env, theme_text, session);
        self
    }

    pub fn reload_ui(&mut self, env: &dyn Fn(&str) -> Option<String>, theme_text: &str, session: &SessionConfig) {
        self.ui.load(env, theme_text, session);
    }

    /// The loop the list's timers are registered on.
    pub fn set_loop(&mut self, handle: calloop::LoopHandle<'static, super::app::App>) {
        self.ui.set_loop(handle);
    }

    pub fn model_mut(&mut self, output: &str) -> Option<&mut TasksModel> {
        self.models.get_mut(output)
    }

    /// Recompute every panel's model. `Some(feed)` when any panel's rows differ from the last feed.
    pub fn update(&mut self, windows: &Model, screens: &[Screen], panels: &[PanelRef]) -> Option<DockFeed> {
        let entries: Vec<Entry> = launchers::load_list(self.launcher_list(), None);
        let rows = self.source.rows(windows, screens, &entries);
        self.models.retain(|name, _| panels.iter().any(|p| &p.output == name));
        let mut views = BTreeMap::new();
        for p in panels {
            // `Plasmoid.containment.screenGeometry`: the logical rectangle of the panel's own output
            let by_screen: Option<Rect> = if p.by_screen { screens.iter().find(|s| s.name == p.output).map(|s| s.rect) } else { None };
            let model = self.models.entry(p.output.clone()).or_default();
            model.apply(rows.clone(), by_screen);
            views.insert(p.output.clone(), model.view());
        }
        // the Telegram indicator's model sees the same windows and no launchers (`telegramTasks`, no `launcherList`)
        self.telegram.apply(self.source.rows(windows, screens, &[]), None);
        self.telegram_rows = self.telegram.view();
        let feed = DockFeed { views, open: self.ui.open_map() };
        if feed == self.last {
            return None;
        }
        let views_changed = feed.views != self.last.views;
        if views_changed {
            for line in model_lines(&mut self.logged, &feed.views) {
                let fields: Vec<(&str, &str)> = line.iter().map(|(k, v)| (*k, v.as_str())).collect();
                log::info("dock-model", &fields);
            }
        }
        self.last = feed.clone();
        if views_changed { self.write_dump(); }
        Some(feed)
    }

    fn write_dump(&self) {
        let Some(path) = &self.dump else { return };
        let panels: Vec<_> = self.last.views.iter().map(|(name, rows)| dump_rows(name, rows)).collect();
        let text = json!({ "panels": panels }).to_string();
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)).is_err() {
            log::warn("dock-dump-failed", &[("file", &path.display().to_string())]);
        }
    }
}

/// The summary a `dock-model` journal line gives of one output's rows: the counts and the order of the app ids.
type Summary = Vec<(&'static str, String)>;

/// The `dock-model` lines for these views: one per output whose summary differs from the one printed last for it (S1-7). A row
/// changes in fields the summary does not show (the active window, a title, attention, geometry); such a change is still a new
/// feed, but no new line. `logged` keeps the last printed summary per output; an output that is gone is forgotten, so its
/// panel's return prints again.
fn model_lines(logged: &mut HashMap<String, Summary>, views: &BTreeMap<String, Vec<TopRow>>) -> Vec<Summary> {
    logged.retain(|name, _| views.contains_key(name));
    let mut lines = Vec::new();
    for (name, rows) in views {
        let count = |f: fn(&TopRow) -> bool| rows.iter().filter(|r| f(r)).count().to_string();
        let summary: Summary = vec![
            ("rows", rows.len().to_string()),
            ("launchers", count(|r| r.is_launcher)),
            ("windows", count(|r| r.is_window)),
            ("startups", count(|r| r.is_startup)),
            ("order", rows.iter().map(|r| r.app_id.clone()).collect::<Vec<_>>().join("|")),
        ];
        if logged.get(name) == Some(&summary) {
            continue;
        }
        let mut line: Summary = vec![("output", name.clone())];
        line.extend(summary.iter().cloned());
        logged.insert(name.clone(), summary);
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::windows::{state, Event, WindowEvent};
    use std::fs;

    fn desktop_dir() -> (ServiceDb, crate::scratch::ScratchDir) {
        let root = crate::scratch::ScratchDir::new("src-wayland-dock-host-227");
        let apps = root.join("applications");
        fs::create_dir_all(&apps).expect("mkdir");
        for (id, name) in [("kitty", "kitty"), ("firefox", "Firefox"), ("org.kde.dolphin", "Dolphin"), ("gimp", "GIMP")] {
            fs::write(apps.join(format!("{id}.desktop")), format!("[Desktop Entry]\nType=Application\nName={name}\nIcon={id}\nExec={id}\nStartupWMClass={id}\n")).expect("write");
        }
        (ServiceDb::scan(vec![apps], vec![]), root)
    }

    fn open(m: &mut Model, uuid: &str, app: &str, x: i32) {
        m.apply(Event::Created { uuid: uuid.into() }, 0);
        for e in [WindowEvent::AppId(app.into()), WindowEvent::Title(format!("{app} {uuid}")), WindowEvent::State(0), WindowEvent::Geometry(Rect::new(x, 100, 300, 300)), WindowEvent::InitialState] {
            m.apply(Event::Window { uuid: uuid.into(), event: e }, 0);
        }
    }

    fn screens() -> Vec<Screen> {
        vec![Screen { name: "Virtual-0".into(), rect: Rect::new(0, 0, 1440, 900) }, Screen { name: "Virtual-1".into(), rect: Rect::new(1440, 0, 1440, 900) }]
    }

    /// the main panel and a copy with `by_screen` on (Plasma's behaviour; the default setting is off, see `every_panel_lists_...`)
    fn panels() -> Vec<PanelRef> {
        vec![PanelRef { output: "Virtual-0".into(), by_screen: false }, PanelRef { output: "Virtual-1".into(), by_screen: true }]
    }

    fn order(feed: &DockFeed, output: &str) -> Vec<String> {
        feed.views[output].iter().map(|r| format!("{}{}", if r.is_launcher { "L:" } else if r.is_startup { "S:" } else { "W:" }, r.app_id)).collect()
    }

    // parity: DCK-001 DCK-002
    #[test]
    fn launchers_then_windows_then_a_startup_through_the_real_window_model() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        assert!(host.set_launchers(&State::List(vec!["applications:kitty.desktop".into(), "applications:firefox.desktop".into(), "applications:org.kde.dolphin.desktop".into()])));
        let mut m = Model::new();
        let feed = host.update(&m, &screens(), &panels()).expect("first feed");
        assert_eq!(order(&feed, "Virtual-0"), ["L:kitty", "L:firefox", "L:org.kde.dolphin"]);
        assert_eq!(host.update(&m, &screens(), &panels()), None, "nothing changed: no feed");
        // a window of a pinned app on the second screen, one unpinned on the first
        open(&mut m, "{a}", "firefox", 1500);
        open(&mut m, "{b}", "gimp", 100);
        let feed = host.update(&m, &screens(), &panels()).expect("feed");
        assert_eq!(order(&feed, "Virtual-0"), ["L:kitty", "W:firefox", "L:org.kde.dolphin", "W:gimp"], "the main dock lists every output's windows");
        assert_eq!(order(&feed, "Virtual-1"), ["L:kitty", "W:firefox", "L:org.kde.dolphin"], "the copy dock lists the windows of its own screen only");
        // the window of the first screen is not on the copy dock
        assert!(!order(&feed, "Virtual-1").contains(&"W:gimp".to_string()));
        // a startup row of a pinned app (activation feedback)
        m.apply(Event::Startup(crate::data::windows::StartupEvent::New { seq: 1 }), 0);
        m.apply(Event::Startup(crate::data::windows::StartupEvent::AppId { seq: 1, app_id: "kitty".into() }), 0);
        let feed = host.update(&m, &screens(), &panels()).expect("feed");
        assert_eq!(order(&feed, "Virtual-0")[0], "S:kitty", "the startup row stands where the launcher was");
    }

    // the screens change places under windows that stay: the dock of each follows the screens it is given, no window has to change
    #[test]
    fn a_dock_by_screen_follows_the_place_of_its_screen() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        assert!(host.set_launchers(&State::List(Vec::new())));
        let panels = vec![PanelRef { output: "Virtual-0".into(), by_screen: true }, PanelRef { output: "Virtual-1".into(), by_screen: true }];
        let mut m = Model::new();
        open(&mut m, "{a}", "firefox", 1500);
        open(&mut m, "{b}", "gimp", 100);
        let feed = host.update(&m, &screens(), &panels).expect("feed");
        assert_eq!((order(&feed, "Virtual-0"), order(&feed, "Virtual-1")), (vec!["W:gimp".to_string()], vec!["W:firefox".to_string()]));
        let mut moved = screens();
        moved[0].rect.x = 1440;
        moved[1].rect.x = 0;
        let feed = host.update(&m, &moved, &panels).expect("the screens moved");
        assert_eq!((order(&feed, "Virtual-0"), order(&feed, "Virtual-1")), (vec!["W:firefox".to_string()], vec!["W:gimp".to_string()]));
    }

    // owner 08.11: by default (`by_screen` off) the copy panel lists every screen's windows, so a click on a running app
    // activates it instead of starting a second instance
    #[test]
    fn every_panel_lists_every_screens_windows_when_by_screen_is_off() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        assert!(host.set_launchers(&State::List(vec!["applications:kitty.desktop".into(), "applications:firefox.desktop".into()])));
        let panels = vec![PanelRef { output: "Virtual-0".into(), by_screen: false }, PanelRef { output: "Virtual-1".into(), by_screen: false }];
        let mut m = Model::new();
        open(&mut m, "{a}", "firefox", 1500);
        open(&mut m, "{b}", "gimp", 100);
        let feed = host.update(&m, &screens(), &panels).expect("feed");
        assert_eq!(order(&feed, "Virtual-0"), ["L:kitty", "W:firefox", "W:gimp"]);
        assert_eq!(order(&feed, "Virtual-1"), order(&feed, "Virtual-0"), "the copy panel shows the same list as the main one");
    }

    // step 3.3: the Telegram indicator's model has the same windows and no launchers; the slot it chooses is its Telegram row
    #[test]
    fn the_telegram_model_has_its_own_rows_and_chooses_the_telegram_window() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        host.set_launchers(&State::List(vec!["applications:kitty.desktop".into()]));
        let mut m = Model::new();
        host.update(&m, &screens(), &panels());
        assert!(host.rows_of(&TargetId::Telegram).is_empty(), "no launchers in the indicator's model");
        assert_eq!(host.telegram_key(), None);
        open(&mut m, "{a}", "telegram", 100);
        open(&mut m, "{b}", "gimp", 100);
        host.update(&m, &screens(), &panels());
        let rows = host.rows_of(&TargetId::Telegram);
        assert_eq!(rows.len(), 2);
        let key = host.telegram_key().expect("a telegram row");
        assert!(rows.iter().any(|r| r.key == key && r.app_id == "telegram"));
        assert_eq!(host.rows_of(&TargetId::Dock("Virtual-0".into())).len(), 3, "the dock has the launcher and the two windows");
    }

    // parity: DCK-003
    #[test]
    fn an_absent_file_is_the_built_in_list_and_an_invalid_one_changes_nothing() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        assert!(host.set_launchers(&State::Absent));
        assert_eq!(host.launcher_list().len(), 4);
        assert!(!host.set_launchers(&State::Invalid("not a list".into())));
        assert_eq!(host.launcher_list().len(), 4);
    }

    #[test]
    fn a_window_that_closes_or_a_panel_that_goes_is_forgotten() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        host.set_launchers(&State::List(vec!["applications:kitty.desktop".into()]));
        let mut m = Model::new();
        open(&mut m, "{a}", "gimp", 100);
        host.update(&m, &screens(), &panels()).expect("feed");
        m.apply(Event::Window { uuid: "{a}".into(), event: WindowEvent::Unmapped }, 0);
        let feed = host.update(&m, &screens(), &panels()).expect("feed");
        assert_eq!(order(&feed, "Virtual-0"), ["L:kitty"]);
        let one = vec![PanelRef { output: "Virtual-0".into(), by_screen: false }];
        let feed = host.update(&m, &screens(), &one).expect("feed");
        assert_eq!(feed.views.len(), 1);
        assert!(host.models().get("Virtual-1").is_none(), "the model of a panel that went away is dropped (one model per surface)");
        let _ = state::ACTIVE;
    }

    // S1-7: a feed that differs only in a field the summary does not show (here a window's title) prints no `dock-model` line;
    // a new window prints one line for each output whose summary it changes
    #[test]
    fn the_dock_model_line_is_printed_only_when_its_summary_changes() {
        let (db, _root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        host.set_launchers(&State::List(vec!["applications:kitty.desktop".into()]));
        let mut m = Model::new();
        open(&mut m, "{a}", "gimp", 100);
        let first = host.update(&m, &screens(), &panels()).expect("first feed");
        m.apply(Event::Window { uuid: "{a}".into(), event: WindowEvent::Title("gimp renamed".into()) }, 0);
        let renamed = host.update(&m, &screens(), &panels()).expect("the title is a new feed");
        assert_ne!(first.views, renamed.views);
        open(&mut m, "{b}", "firefox", 100);
        let more = host.update(&m, &screens(), &panels()).expect("a new window is a new feed");
        let mut logged = HashMap::new();
        assert_eq!(model_lines(&mut logged, &first.views).len(), 2, "the first feed: one line per output");
        assert!(model_lines(&mut logged, &renamed.views).is_empty(), "only the title changed: nothing new to print");
        let lines = model_lines(&mut logged, &more.views);
        assert_eq!(lines.len(), 1, "the window is on the first screen: the copy dock's (by_screen) summary is unchanged");
        assert_eq!(lines[0][0], ("output", "Virtual-0".to_string()));
        assert_eq!(lines[0][1], ("rows", "3".to_string()));
        assert_eq!(host.logged, logged, "the host printed the same lines");
        let one = vec![PanelRef { output: "Virtual-0".into(), by_screen: false }];
        assert!(model_lines(&mut logged, &host.update(&m, &screens(), &one).expect("a panel went").views).is_empty());
        assert_eq!(model_lines(&mut logged, &more.views).len(), 1, "a panel that went and came back prints again");
    }

    #[test]
    fn an_open_list_change_updates_the_feed_without_rewriting_the_rows_dump() {
        let (db, root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        let dump = root.join("dock.json");
        host.dump = Some(dump.clone());
        let windows = Model::new();
        host.update(&windows, &screens(), &panels()).expect("initial rows");
        fs::write(&dump, "sentinel").expect("replace dump");
        host.last.open.insert("Virtual-0".into(), "stale-slot".into());
        let feed = host.update(&windows, &screens(), &panels()).expect("open changed");
        assert!(feed.open.is_empty());
        assert_eq!(feed.views, host.last.views);
        assert_eq!(fs::read_to_string(&dump).expect("read dump"), "sentinel");
    }
}
