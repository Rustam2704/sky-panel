//! The dock's models on the panel side (step 3.2): one `TasksModel` per panel (the dock plasmoid owns one per applet instance),
//! fed from the window model of step 3.1 and the launcher list of step 3.6, publishing what each panel's dock item draws.
//!
//! ```text
//! windows::Model + launchers.json entries --Source::rows--> [Row] --TasksModel::apply (per panel: filterByScreen for a copy)--> view()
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
use crate::data::tasks::{dump_rows, Source, TasksModel};
use crate::data::windows::{Model, Rect, Screen};
use crate::items::dock::DockFeed;
use crate::log;

/// A panel as the dock needs to know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelRef {
    /// connector name of its output
    pub output: String,
    /// every panel but the main one: `panelCopy` -> `filterByScreen`
    pub copy: bool,
}

pub struct DockHost {
    source: Source,
    models: HashMap<String, TasksModel>,
    /// the launcher list as `launchers.json` holds it (None until the watcher reported)
    list: Option<Vec<String>>,
    last: DockFeed,
    dump: Option<PathBuf>,
}

impl DockHost {
    pub fn new(env: &dyn Fn(&str) -> Option<String>) -> DockHost {
        DockHost {
            source: Source::new(ServiceDb::from_env(env)),
            models: HashMap::new(),
            list: None,
            last: DockFeed::default(),
            dump: env("SKY_DUMP_DOCK").filter(|p| !p.is_empty()).map(PathBuf::from),
        }
    }

    /// A host over a given application database and process table (tests).
    pub fn with_source(source: Source) -> DockHost {
        DockHost { source, models: HashMap::new(), list: None, last: DockFeed::default(), dump: None }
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

    pub fn models(&self) -> &HashMap<String, TasksModel> {
        &self.models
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
            let by_screen: Option<Rect> = if p.copy { screens.iter().find(|s| s.name == p.output).map(|s| s.rect) } else { None };
            let model = self.models.entry(p.output.clone()).or_default();
            model.apply(rows.clone(), by_screen);
            views.insert(p.output.clone(), model.view());
        }
        let feed = DockFeed { views };
        if feed == self.last {
            return None;
        }
        for (name, rows) in &feed.views {
            let line = |f: &dyn Fn(&crate::data::tasks::TopRow) -> bool| rows.iter().filter(|r| f(r)).count().to_string();
            log::info(
                "dock-model",
                &[
                    ("output", name),
                    ("rows", &rows.len().to_string()),
                    ("launchers", &line(&|r| r.is_launcher)),
                    ("windows", &line(&|r| r.is_window)),
                    ("startups", &line(&|r| r.is_startup)),
                    ("order", &rows.iter().map(|r| r.app_id.clone()).collect::<Vec<_>>().join("|")),
                ],
            );
        }
        self.last = feed.clone();
        self.write_dump();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::windows::{state, Event, WindowEvent};
    use std::fs;

    fn desktop_dir() -> (ServiceDb, PathBuf) {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("sp32-host-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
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

    fn panels() -> Vec<PanelRef> {
        vec![PanelRef { output: "Virtual-0".into(), copy: false }, PanelRef { output: "Virtual-1".into(), copy: true }]
    }

    fn order(feed: &DockFeed, output: &str) -> Vec<String> {
        feed.views[output].iter().map(|r| format!("{}{}", if r.is_launcher { "L:" } else if r.is_startup { "S:" } else { "W:" }, r.app_id)).collect()
    }

    // parity: DCK-001 DCK-002
    #[test]
    fn launchers_then_windows_then_a_startup_through_the_real_window_model() {
        let (db, root) = desktop_dir();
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
        let _ = fs::remove_dir_all(root);
    }

    // parity: DCK-003
    #[test]
    fn an_absent_file_is_the_built_in_list_and_an_invalid_one_changes_nothing() {
        let (db, root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        assert!(host.set_launchers(&State::Absent));
        assert_eq!(host.launcher_list().len(), 4);
        assert!(!host.set_launchers(&State::Invalid("not a list".into())));
        assert_eq!(host.launcher_list().len(), 4);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_window_that_closes_or_a_panel_that_goes_is_forgotten() {
        let (db, root) = desktop_dir();
        let mut host = DockHost::with_source(Source::with_proc(db, Box::new(|_| None)));
        host.set_launchers(&State::List(vec!["applications:kitty.desktop".into()]));
        let mut m = Model::new();
        open(&mut m, "{a}", "gimp", 100);
        host.update(&m, &screens(), &panels()).expect("feed");
        m.apply(Event::Window { uuid: "{a}".into(), event: WindowEvent::Unmapped }, 0);
        let feed = host.update(&m, &screens(), &panels()).expect("feed");
        assert_eq!(order(&feed, "Virtual-0"), ["L:kitty"]);
        let one = vec![PanelRef { output: "Virtual-0".into(), copy: false }];
        let feed = host.update(&m, &screens(), &one).expect("feed");
        assert_eq!(feed.views.len(), 1);
        assert!(host.models().get("Virtual-1").is_none(), "the model of a panel that went away is dropped (one model per surface)");
        let _ = state::ACTIVE;
        let _ = fs::remove_dir_all(root);
    }
}
