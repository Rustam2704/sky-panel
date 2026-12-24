//! The dock's `TaskManager.TasksModel` (step 3.2): the model chain of `libtaskmanager` (plasma-workspace v6.8.2) configured the way
//! `org.sky.panel.dock main.qml:58-76` configures it, translated to plain Rust.
//!
//! ```text
//! WaylandTasksModel + WaylandStartupTasksModel + LauncherTasksModel     (data::windows::Model, launchers.json: `Source::rows`)
//!   -> ConcatenateTasksProxyModel          the three lists end to end: windows, startup rows, launchers
//!   -> TaskFilterProxyModel                skip-taskbar windows, the screen filter of a copy panel, launchers hidden while an app runs
//!   -> TaskGroupingProxyModel              windows of one application become the children of one group row
//!   -> TasksModel (QSortFilterProxyModel)  startup rows that already have a window are dropped; the manual sort map orders the rows
//! ```
//!
//! The dock's settings (`main.qml:58-76`): `SortManual`, `GroupApplications`, `groupInline: false`, `groupingWindowTasksThreshold: -1`,
//! `separateLaunchers: true`, `launchInPlace: true`, `hideActivatedLaunchers: true`, `filterByActivity: true` (inert: the dock never sets
//! `activity:`, `taskfilterproxymodel.cpp:486`), `filterByVirtualDesktop/CurrentVirtualDesktop: false`, `filterByScreen: isCopy`.
//! Only the branches these settings reach are translated; the others (`!separateLaunchers`, inline grouping, the other sort modes,
//! region filter) are not, and the code says so where the original has them (`separateLaunchers = false` keeps `sortRowInsertQueue`).
//!
//! **Rows are keys.** The original keeps integer row numbers (`sortedPreFilterRows` holds rows of the concatenation) and patches them on
//! every insertion and removal; here a row is its key (`w:<uuid>`, `s:<seq>`, `l:<url>`) and the sort map is a list of keys. The same
//! operations are done on the keys: the new row is appended to the map (`rowsAboutToBeInserted`), a removed one leaves it, the map is
//! sorted by the launcher rule after an insertion (`updateManualSortMap`), a group's members are made contiguous after its first member
//! (`consolidateManualSortMapForGroup`), a drag moves one entry, or a whole pinned program (`move`).
//!
//! **Events are a diff.** The window model delivers its changes to the panel as one batch; [`TasksModel::apply`] gets the whole new
//! concatenation and replays what the proxies would have seen: rows that left, rows that entered (in concatenation order), rows whose
//! `IsDemandingAttention` went false. The grouping state (`TaskGroupingProxyModel::rowMap`) is kept between calls because group
//! formation depends on the history (the first member is the group's parent; a demanding window stays outside its group).
//!
//! Deviations (deviations.md M-3.2-*): the visible order is recomputed from the sort map on every [`TasksModel::view`] (the original
//! re-sorts only when its `QSortFilterProxyModel` is told to or a row arrives: a map change without a re-sort stays invisible until the next
//! one); `localeAwareCompare` (only the first sort of an empty map uses it) is a case-insensitive comparison here.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use crate::data::appdata::{app_data_from_url, proc_info, url_of_process, window_url_from_metadata, without_query, AppData, ProcInfo, ServiceDb};
use crate::data::launchers::Entry;
use crate::data::windows::{state, Model, Rect, Screen, Startup, Window};
use crate::render::icons::FALLBACK_ICON;

pub type Key = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Window,
    Startup,
    Launcher,
}

/// One row of the concatenated source model with the roles the dock reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: Key,
    pub kind: Kind,
    /// `AppId`: the desktop-entry name when the window's application is known, else the window's own app id
    pub app_id: String,
    /// `AppName`
    pub app_name: String,
    /// `LauncherUrlWithoutIcon`
    pub launcher_url: String,
    /// `Qt::DisplayRole`
    pub title: String,
    /// `Qt::DecorationRole`: a theme icon name or an absolute path; `None` = a null `QIcon`
    pub icon: Option<String>,
    pub active: bool,
    pub minimized: bool,
    pub demanding: bool,
    /// `SkipTaskbar`
    pub skip_taskbar: bool,
    /// `VirtualDesktops`
    pub desktops: Vec<String>,
    /// `ScreenGeometry` (the screen of the window centre); `None` = an invalid rectangle
    pub screen: Option<Rect>,
    /// `WinIdList`: the window's uuid
    pub uuid: String,
    /// launcher rows: the entry as `launcherList()` stores it (`[a,b]\n<url>` or the plain url)
    pub serialised: String,
}

impl Row {
    fn blank(key: String, kind: Kind) -> Row {
        Row {
            key,
            kind,
            app_id: String::new(),
            app_name: String::new(),
            launcher_url: String::new(),
            title: String::new(),
            icon: None,
            active: false,
            minimized: false,
            demanding: false,
            skip_taskbar: false,
            desktops: Vec::new(),
            screen: None,
            uuid: String::new(),
            serialised: String::new(),
        }
    }
}

/// `appsMatch` (`tasktools.cpp:439-455`): the same non-empty app id, or the same non-empty launcher URL.
pub fn apps_match(a: &Row, b: &Row) -> bool {
    if !a.app_id.is_empty() && a.app_id == b.app_id {
        return true;
    }
    !a.launcher_url.is_empty() && a.launcher_url == b.launcher_url
}

/// A child of a group row (a window the application has).
#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub key: Key,
    pub uuid: String,
    pub title: String,
    pub icon: Option<String>,
    pub active: bool,
    pub minimized: bool,
    pub demanding: bool,
    pub desktops: Vec<String>,
}

/// A top-level row of the `TasksModel` as the dock's delegate reads it (`main.qml:109-131`, `DockInteractions.qml`).
#[derive(Clone, Debug, PartialEq)]
pub struct TopRow {
    /// `index` of the delegate: the row number in the sorted model
    pub index: usize,
    /// the top-level row's own identity (not a source row's key): it survives a re-sort, the row's first window closing and a group
    /// shrinking to one window; it ends when the row itself goes
    pub key: Key,
    pub app_id: String,
    pub app_name: String,
    pub launcher_url: String,
    pub is_window: bool,
    pub is_launcher: bool,
    pub is_startup: bool,
    pub is_group_parent: bool,
    pub demanding: bool,
    pub active: bool,
    pub minimized: bool,
    /// `model.display`: the title; a group's is the application name
    pub title: String,
    pub icon: Option<String>,
    pub desktops: Vec<String>,
    pub child_count: usize,
    pub children: Vec<Child>,
    /// `WinIdList` of a window row (empty for the others)
    pub uuid: String,
    /// `tasks.launcherPosition(LauncherUrlWithoutIcon) >= 0`: the application is pinned
    pub pinned: bool,
}

impl TopRow {
    /// The role values of the delegate's `roleSignature` (`main.qml:119-120`): any change calls `interaction.changed()`.
    pub fn signature(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.index, self.app_id, self.launcher_url, self.is_window, self.is_group_parent, self.demanding, self.active, self.minimized, self.title, self.desktops.join(",")
        )
    }
}

fn child_of(r: &Row) -> Child {
    Child { key: r.key.clone(), uuid: r.uuid.clone(), title: r.title.clone(), icon: r.icon.clone(), active: r.active, minimized: r.minimized, demanding: r.demanding, desktops: r.desktops.clone() }
}

// ---------------------------------------------------------------------------------------------------------------
// The source: window model + launchers -> rows
// ---------------------------------------------------------------------------------------------------------------

/// Builds the concatenated rows (`ConcatenateTasksProxyModel`: windows, startup rows, launchers) from the window model, with the
/// application data (`AppId`, `AppName`, `LauncherUrlWithoutIcon`, `DecorationRole`) the three source models derive from `.desktop` files.
pub struct Source {
    db: ServiceDb,
    proc: Box<ProcInfo>,
    windows: HashMap<(String, u32, String), AppData>,
    launchers: HashMap<String, AppData>,
    startups: HashMap<String, Option<AppData>>,
}

impl Source {
    pub fn new(db: ServiceDb) -> Source {
        Source { db, proc: Box::new(proc_info), windows: HashMap::new(), launchers: HashMap::new(), startups: HashMap::new() }
    }

    /// Tests: a process table instead of `/proc`.
    pub fn with_proc(db: ServiceDb, proc: Box<ProcInfo>) -> Source {
        Source { db, proc, windows: HashMap::new(), launchers: HashMap::new(), startups: HashMap::new() }
    }

    pub fn db(&self) -> &ServiceDb {
        &self.db
    }

    /// The launcher URL of the program a process belongs to; empty when it is unknown.
    pub fn program_of(&self, pid: u32) -> String {
        url_of_process(&self.db, pid, &self.proc)
    }

    /// The `.desktop` database changed (`KSycoca::databaseChanged`): the cached application data is dropped.
    pub fn reload(&mut self, db: ServiceDb) {
        self.db = db;
        self.windows.clear();
        self.launchers.clear();
        self.startups.clear();
    }

    fn window_app(&mut self, w: &Window) -> AppData {
        let key = (w.app_id.clone(), w.pid, w.resource_name.clone());
        if let Some(d) = self.windows.get(&key) {
            return d.clone();
        }
        let url = window_url_from_metadata(&self.db, &w.app_id, w.pid, &w.resource_name, &*self.proc);
        let data = app_data_from_url(&self.db, &url, None);
        self.windows.insert(key, data.clone());
        data
    }

    fn launcher_app(&mut self, url: &str) -> AppData {
        if let Some(d) = self.launchers.get(url) {
            return d.clone();
        }
        let data = app_data_from_url(&self.db, url, Some("unknown"));
        self.launchers.insert(url.to_string(), data.clone());
        data
    }

    /// `WaylandTasksModel::data` for every window, `WaylandStartupTasksModel::data` for every activation, `LauncherTasksModel::data`
    /// for every launcher, in that order.
    pub fn rows(&mut self, model: &Model, screens: &[Screen], launchers: &[Entry]) -> Vec<Row> {
        let mut out = Vec::new();
        for w in model.windows() {
            let app = self.window_app(w);
            let mut r = Row::blank(format!("w:{}", w.uuid), Kind::Window);
            // `AppId`: the app data id, else the window's app id
            r.app_id = if app.id.is_empty() { w.app_id.clone() } else { app.id.clone() };
            r.app_name = app.name.clone();
            r.launcher_url = app.url.clone();
            r.title = w.title.clone();
            // `Private::icon`: the app data icon, else the window's own by its name. A window with neither (X11 without a .desktop file:
            // KWin has only its picture and says so with an empty name) gets the icon an unknown name gets; the picture itself
            // (`org_kde_plasma_window.get_icon`) is not read
            let own = (!w.themed_icon.is_empty()).then(|| w.themed_icon.clone());
            r.icon = app.icon.clone().or(own).or_else(|| Some(FALLBACK_ICON.to_string()));
            r.active = model.is_active(&w.uuid);
            r.minimized = w.state & state::MINIMIZED != 0;
            r.demanding = model.demands_attention(w);
            r.skip_taskbar = model.skip_taskbar(w);
            r.desktops = w.desktops.clone();
            r.screen = model.screen_of(w, screens).map(|s| s.rect).filter(Rect::is_valid);
            r.uuid = w.uuid.clone();
            out.push(r);
        }
        let current: HashSet<_> = model.windows().iter().map(|w| (w.app_id.clone(), w.pid, w.resource_name.clone())).collect();
        self.windows.retain(|key, _| current.contains(key));
        for s in model.startups() {
            if let Some(r) = self.startup_row(s) {
                out.push(r);
            }
        }
        for e in launchers {
            let app = self.launcher_app(&e.url);
            let mut r = Row::blank(format!("l:{}", e.url), Kind::Launcher);
            r.app_id = app.id.clone();
            r.app_name = app.name.clone();
            r.title = app.name.clone();
            // `LauncherUrlWithoutIcon`: the resolved URL without its `iconData` query item
            r.launcher_url = remove_icon_data(&app.url);
            r.icon = app.icon.clone();
            r.serialised = e.serialise();
            out.push(r);
        }
        out
    }

    fn startup_app(&mut self, app_id: &str) -> Option<AppData> {
        if let Some(cached) = self.startups.get(app_id) {
            return cached.clone();
        }
        let file = format!("{app_id}.desktop");
        let app = self.db.locate(&file).map(|path| {
            app_data_from_url(&self.db, &crate::data::appdata::file_url(&path), None)
        });
        self.startups.insert(app_id.to_string(), app.clone());
        app
    }

    /// `WaylandStartupTasksModel::addActivation` (`:130-163`): a row only when the application's `.desktop` file is found.
    fn startup_row(&mut self, s: &Startup) -> Option<Row> {
        let app = self.startup_app(&s.app_id)?;
        let mut r = Row::blank(format!("s:{}", s.seq), Kind::Startup);
        r.app_id = s.app_id.clone();
        r.app_name = app.name.clone();
        r.title = app.name;
        r.launcher_url = format!("applications:{}.desktop", s.app_id);
        r.icon = app.icon;
        Some(r)
    }
}

/// `query.removeQueryItem("iconData")` of `LauncherTasksModel::data(LauncherUrlWithoutIcon)`.
fn remove_icon_data(url: &str) -> String {
    let Some((base, rest)) = url.split_once('?') else { return url.to_string() };
    let (query, fragment) = match rest.split_once('#') {
        Some((q, f)) => (q, Some(f)),
        None => (rest, None),
    };
    let kept: Vec<&str> = query.split('&').filter(|item| item.split('=').next() != Some("iconData")).collect();
    let mut out = base.to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// The model
// ---------------------------------------------------------------------------------------------------------------

/// One top-level row of `TaskGroupingProxyModel::rowMap`: a group (more than one key) or a plain row (one key).
/// `id` is the row's OWN identity, given when the row is made and kept until the row goes: the original's top-level row (and its QML
/// delegate) stays the same object when its first window closes or when the group shrinks to one window, so what points at the row
/// (the open list, the hover, a menu) must not follow the key of whichever window is first at the moment.
#[derive(Clone, Debug)]
struct Group {
    id: Key,
    keys: Vec<Key>,
}

impl std::ops::Deref for Group {
    type Target = Vec<Key>;
    fn deref(&self) -> &Vec<Key> {
        &self.keys
    }
}

impl std::ops::DerefMut for Group {
    fn deref_mut(&mut self) -> &mut Vec<Key> {
        &mut self.keys
    }
}

/// The move a drag is making: begun by the first [`TasksModel::move_row`], ended by [`TasksModel::sync_launchers`] (kept) or
/// [`TasksModel::cancel_move`].
#[derive(Clone, Debug)]
struct Moving {
    /// the sort map before the first move: what a cancelled drag goes back to
    before: Vec<Key>,
    /// the launcher rows (keys) in the order the drag has made; `None` while only programs without a launcher moved, and once a list
    /// with other launchers or another order came (the newer list wins)
    launchers: Option<Vec<Key>>,
}

#[derive(Clone, Debug, Default)]
pub struct TasksModel {
    /// the concatenation as the last [`TasksModel::apply`] gave it
    rows: Vec<Row>,
    /// `sortedPreFilterRows`
    sort_map: Vec<Key>,
    /// the rows the filter proxy lets through, in concatenation order
    filtered: Vec<Key>,
    /// `TaskGroupingProxyModel::rowMap`: every inner list is a group (size > 1) or a plain row (size 1)
    groups: Vec<Group>,
    /// the number the next top-level row's id is made of
    next_group: u64,
    /// startup rows `TasksModel::filterAcceptsRow` dropped
    startup_hidden: HashSet<Key>,
    /// the move that is still being made (the original's `launcherSortingDirty` and what a drag changes before it)
    moving: Option<Moving>,
}

impl TasksModel {
    pub fn new() -> TasksModel {
        TasksModel::default()
    }

    fn row(&self, key: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.key == key)
    }

    fn concat_index(&self, key: &str) -> usize {
        self.rows.iter().position(|r| r.key == key).unwrap_or(usize::MAX)
    }

    fn map_pos(&self, key: &str) -> Option<usize> {
        self.sort_map.iter().position(|k| k == key)
    }

    /// `launcherTasksModel->launcherPosition(url)`: the first launcher whose resolved URL equals `url` (query ignored).
    pub fn launcher_position(&self, url: &str) -> Option<usize> {
        if url.is_empty() {
            return None;
        }
        let want = without_query(url);
        self.rows.iter().filter(|r| r.kind == Kind::Launcher).position(|r| without_query(&r.launcher_url) == want)
    }

    /// The launcher rows' keys in the order the rows sort by: the one a drag has made, else the list's.
    fn launcher_order(&self) -> Vec<Key> {
        match self.moving.as_ref().and_then(|m| m.launchers.as_ref()) {
            Some(order) => order.clone(),
            None => self.rows.iter().filter(|r| r.kind == Kind::Launcher).map(|r| r.key.clone()).collect(),
        }
    }

    /// The place of `url`'s launcher in [`TasksModel::launcher_order`]. It is what the sort goes by: a row that comes or goes during
    /// a drag must not put the programs back into the list's order before the drag has ended.
    fn launcher_rank(&self, url: &str) -> Option<usize> {
        let Some(order) = self.moving.as_ref().and_then(|m| m.launchers.as_ref()) else { return self.launcher_position(url) };
        if url.is_empty() {
            return None;
        }
        let want = without_query(url);
        order.iter().position(|k| self.row(k).is_some_and(|r| without_query(&r.launcher_url) == want))
    }

    pub fn launcher_count(&self) -> usize {
        self.rows.iter().filter(|r| r.kind == Kind::Launcher).count()
    }

    /// `TaskFilterProxyModel::acceptsRow` for the dock's settings, without the launcher rule.
    fn base_accepts(&self, r: &Row, by_screen: Option<Rect>) -> bool {
        // filterSkipTaskbar is on by default
        if r.skip_taskbar {
            return false;
        }
        if let Some(want) = by_screen
            && want.is_valid()
            && let Some(have) = r.screen
            && have.is_valid()
            && have != want
        {
            return false;
        }
        true
    }

    fn accepts(&self, r: &Row, by_screen: Option<Rect>) -> bool {
        if !self.base_accepts(r, by_screen) {
            return false;
        }
        // hideActivatedLaunchers: a launcher is hidden while a window or startup row of its application is accepted
        if r.kind == Kind::Launcher {
            for t in &self.rows {
                if t.kind == Kind::Launcher || !self.base_accepts(t, by_screen) {
                    continue;
                }
                if apps_match(r, t) {
                    return false;
                }
            }
        }
        true
    }

    // ----------------------------------------------------------------------------------------- the sort map

    /// `TasksModel::Private::lessThan(left, right, sortOnlyLaunchers)` for `separateLaunchers = true`.
    fn less(&self, l: &Row, r: &Row, only_launchers: bool) -> bool {
        let (l_launcher, r_launcher) = (l.kind == Kind::Launcher, r.kind == Kind::Launcher);
        if l_launcher && r_launcher {
            return match (self.launcher_rank(&l.launcher_url), self.launcher_rank(&r.launcher_url)) {
                (Some(a), Some(b)) if a != b => a < b,
                _ => self.concat_index(&l.key) < self.concat_index(&r.key),
            };
        }
        let pos = |row: &Row| self.launcher_rank(&row.launcher_url).map_or(-1_i64, |p| p as i64);
        let (lp, rp) = (pos(l), pos(r));
        // launchInPlace
        if l_launcher && !r_launcher {
            if rp != -1 {
                return lp < rp;
            }
            return true;
        }
        if !l_launcher && r_launcher {
            if lp != -1 {
                return lp < rp;
            }
            return false;
        }
        if lp != -1 && rp != -1 {
            return lp < rp;
        } else if lp != -1 && rp == -1 {
            return true;
        } else if lp == -1 && rp != -1 {
            return false;
        }
        if only_launchers && !self.sort_map.is_empty() {
            return self.map_pos(&l.key) < self.map_pos(&r.key);
        }
        // the `default:` of the switch (SortManual has no case of its own): alphabetical by AppName, else the title; ties by source order
        let name = |row: &Row| if row.app_name.is_empty() { row.title.to_lowercase() } else { row.app_name.to_lowercase() };
        let (ln, rn) = (name(l), name(r));
        if ln == rn {
            return self.concat_index(&l.key) < self.concat_index(&r.key);
        }
        ln < rn
    }

    fn stable_sort_map(&mut self, only_launchers: bool) {
        let keys = std::mem::take(&mut self.sort_map);
        // the comparator reads the map of the moment (`sortedPreFilterRows.indexOf`): keep it in place while sorting
        self.sort_map = keys.clone();
        let mut sorted = keys;
        let me = &*self;
        // `std::stable_sort(..., lessThan)` of the original. Not `slice::sort_by`: that one may panic when the comparison is not
        // a total order, and `less` is not one (launcher against launcher goes by the source order, launcher against window by
        // the launcher position, a key without a row is equal to everything) - with panic = abort that is the panel gone (P5-2).
        stable_sort_by_less(&mut sorted, |a, b| match (me.row(a), me.row(b)) {
            (Some(ra), Some(rb)) => me.less(ra, rb, only_launchers),
            _ => false,
        });
        self.sort_map = sorted;
    }

    /// `updateManualSortMap` (`tasksmodel.cpp:350-480`), the `separateLaunchers` branch.
    fn update_manual_sort_map(&mut self) {
        if self.sort_map.is_empty() {
            self.sort_map = self.rows.iter().map(|r| r.key.clone()).collect();
            self.stable_sort_map(false);
            self.consolidate_groups();
            return;
        }
        self.stable_sort_map(true);
    }

    /// The map entries of every group are made contiguous.
    fn consolidate_groups(&mut self) {
        let groups: Vec<Vec<Key>> = self.groups.iter().filter(|g| g.len() > 1).map(|g| g.keys.clone()).collect();
        for g in groups {
            self.consolidate(&g);
        }
    }

    /// `consolidateManualSortMapForGroup`: the trailing members move to sit right after the first one, in the grouping order.
    fn consolidate(&mut self, group: &[Key]) {
        let Some(leader) = group.first() else { return };
        for (i, child) in group.iter().enumerate().skip(1) {
            let (Some(leader_pos), Some(child_pos)) = (self.map_pos(leader), self.map_pos(child)) else { continue };
            let want = leader_pos + i;
            let insert = if want > child_pos { want - 1 } else { want };
            let k = self.sort_map.remove(child_pos);
            self.sort_map.insert(insert.min(self.sort_map.len()), k);
        }
    }

    // ----------------------------------------------------------------------------------------- grouping

    fn group_remove(&mut self, key: &str) {
        for j in 0..self.groups.len() {
            if let Some(p) = self.groups[j].iter().position(|k| k == key) {
                if self.groups[j].len() == 1 {
                    self.groups.remove(j);
                } else {
                    self.groups[j].remove(p);
                }
                return;
            }
        }
    }

    /// `tryToGroup`: add the row to the first group (or plain window row) of the same application. A demanding window stays out
    /// (`groupDemandingAttention` is false). Answers the index of the group it joined.
    fn try_to_group(&mut self, key: &str) -> Option<usize> {
        let row = self.row(key)?.clone();
        if row.kind != Kind::Window || row.demanding {
            return None;
        }
        for i in 0..self.groups.len() {
            let rep_key = self.groups[i][0].clone();
            if rep_key == key {
                continue;
            }
            let Some(rep) = self.row(&rep_key) else { continue };
            if rep.kind != Kind::Window {
                continue;
            }
            if apps_match(&row, rep) {
                self.groups[i].push(key.to_string());
                return Some(i);
            }
        }
        None
    }

    /// `checkGrouping`: every plain row is offered to the groups again, from the back.
    fn check_grouping(&mut self, joined: &mut Vec<Key>) {
        for i in (0..self.groups.len()).rev() {
            if self.groups[i].len() > 1 {
                continue;
            }
            let first = self.groups[i][0].clone();
            if let Some(g) = self.try_to_group(&first) {
                let rep = self.groups[g][0].clone();
                joined.push(rep);
                self.groups.remove(i);
            }
        }
    }

    // ----------------------------------------------------------------------------------------- apply

    /// The window model or the launcher list changed: `rows` is the whole concatenation now. `by_screen` = `screenGeometry` of a
    /// copy panel (`filterByScreen: isCopy`), `None` for the main one.
    pub fn apply(&mut self, rows: Vec<Row>, by_screen: Option<Rect>) {
        let old = std::mem::replace(&mut self.rows, rows);
        let old_keys: HashSet<&Key> = old.iter().map(|r| &r.key).collect();
        let new_keys: HashSet<Key> = self.rows.iter().map(|r| r.key.clone()).collect();
        let old_launchers: Vec<Key> = old.iter().filter(|r| r.kind == Kind::Launcher).map(|r| r.key.clone()).collect();
        let new_launchers: Vec<Key> = self.rows.iter().filter(|r| r.kind == Kind::Launcher).map(|r| r.key.clone()).collect();

        // `setLauncherList`: the same launchers in another order are moved; any other change removes every launcher row and inserts
        // the new list. In Plasma every applet has a launcher list of its own and a move leaves the sort map alone; here one list
        // serves every panel, so each model follows it together with the windows of the pinned programs: the same order on every
        // screen matters more than the letter of the original
        let mut forced: HashSet<Key> = HashSet::new();
        let mut reorder = false;
        if old_launchers != new_launchers {
            if let Some(moving) = &mut self.moving {
                moving.launchers = None;
            }
            let same_set = old_launchers.len() == new_launchers.len() && new_launchers.iter().all(|k| old_launchers.contains(k));
            if same_set {
                reorder = true;
            } else {
                forced.extend(old_launchers.iter().cloned());
                forced.extend(new_launchers.iter().cloned());
            }
        }
        let removed: Vec<Key> = old.iter().map(|r| r.key.clone()).filter(|k| !new_keys.contains(k) || forced.contains(k)).collect();
        let inserted: Vec<Key> = self.rows.iter().map(|r| r.key.clone()).filter(|k| !old_keys.contains(k) || forced.contains(k)).collect();

        // 1. the sort map (`rowsAboutToBeInserted` / `rowsRemoved` of the concatenation)
        self.sort_map.retain(|k| !removed.contains(k));
        for k in &inserted {
            self.sort_map.push(k.clone());
        }
        if !inserted.is_empty() || reorder {
            self.update_manual_sort_map();
        }

        // 2. the filter proxy
        let old_filtered = std::mem::take(&mut self.filtered);
        let new_filtered: Vec<Key> = self.rows.iter().filter(|r| self.accepts(r, by_screen)).map(|r| r.key.clone()).collect();
        let old_set: HashSet<&Key> = old_filtered.iter().collect();
        let new_set: HashSet<&Key> = new_filtered.iter().collect();

        // a launcher that is in the old list and in the new one is removed and inserted (as `setLauncherList` does), but for whoever
        // points at its row (a held button, the hover, a menu) it is the same row: it keeps its identity
        let kept: HashMap<Key, Key> = self.groups.iter().filter(|g| g.len() == 1 && forced.contains(&g[0]) && new_keys.contains(&g[0])).map(|g| (g[0].clone(), g.id.clone())).collect();

        // 3. the grouping proxy: rows that left, rows whose demanding flag went false, rows that entered
        for k in &old_filtered {
            if !new_set.contains(k) || forced.contains(k) {
                self.group_remove(k);
            }
        }
        let mut joined: Vec<Key> = Vec::new();
        for k in &new_filtered {
            if !old_set.contains(k) || forced.contains(k) {
                continue;
            }
            let was = old.iter().find(|r| &r.key == k).is_some_and(|r| r.demanding);
            let now = self.row(k).is_some_and(|r| r.demanding);
            // `sourceDataChanged`: a top-level row that no longer demands attention is grouped now
            let top_level = self.groups.iter().any(|g| g.len() == 1 && &g[0] == k);
            if was && !now && top_level
                && let Some(g) = self.try_to_group(k)
            {
                joined.push(self.groups[g][0].clone());
                if let Some(p) = self.groups.iter().position(|g| g.len() == 1 && &g[0] == k) {
                    self.groups.remove(p);
                }
            }
        }
        let mut top_level_insert = false;
        let entering: Vec<Key> = new_filtered.iter().filter(|k| !old_set.contains(k) || forced.contains(*k)).cloned().collect();
        for k in &entering {
            match self.try_to_group(k) {
                Some(g) => joined.push(self.groups[g][0].clone()),
                None => {
                    let id = kept.get(k).cloned().unwrap_or_else(|| {
                        self.next_group += 1;
                        format!("g:{}", self.next_group - 1)
                    });
                    self.groups.push(Group { id, keys: vec![k.clone()] });
                    top_level_insert = true;
                }
            }
        }
        if !entering.is_empty() || old_filtered.len() != new_filtered.len() {
            self.check_grouping(&mut joined);
        }
        self.filtered = new_filtered;

        // 4. the sort map follows the groups that gained members (`rowsInserted` with a valid parent)
        for rep in joined {
            if let Some(g) = self.groups.iter().find(|g| g.first() == Some(&rep)).cloned() {
                self.consolidate(&g);
            }
        }

        // 5. TasksModel::filterAcceptsRow: startup rows that already have a window; re-evaluated when a top-level row was inserted
        // (`invalidateFilter`), else only for the rows that arrived
        let live: HashSet<&Key> = self.rows.iter().filter(|r| r.kind == Kind::Startup).map(|r| &r.key).collect();
        self.startup_hidden.retain(|k| live.contains(k));
        let windows: Vec<&Row> = self.filtered.iter().filter_map(|k| self.row(k)).filter(|r| r.kind == Kind::Window).collect();
        let hides = |s: &Row| windows.iter().any(|w| (!s.app_id.is_empty() && s.app_id == w.app_id) || (!s.app_name.is_empty() && s.app_name == w.app_name));
        let mut hidden = self.startup_hidden.clone();
        for s in self.rows.iter().filter(|r| r.kind == Kind::Startup) {
            let fresh = entering.contains(&s.key);
            if top_level_insert || fresh {
                if hides(s) {
                    hidden.insert(s.key.clone());
                } else {
                    hidden.remove(&s.key);
                }
            }
        }
        self.startup_hidden = hidden;
    }

    // ----------------------------------------------------------------------------------------- the sorted view

    /// The top-level rows in display order: the groups, sorted by the map position of their first row; hidden startup rows dropped.
    pub fn view(&self) -> Vec<TopRow> {
        let mut tops: Vec<(usize, &Group)> = self.groups.iter().filter(|g| !self.startup_hidden.contains(&g[0])).map(|g| (self.map_pos(&g[0]).unwrap_or(usize::MAX), g)).collect();
        tops.sort_by_key(|(p, _)| *p);
        tops.into_iter().enumerate().filter_map(|(index, (_, g))| self.top_row(index, g)).collect()
    }

    fn top_row(&self, index: usize, group: &Group) -> Option<TopRow> {
        let first = self.row(group.first()?)?;
        let members: Vec<&Row> = group.iter().filter_map(|k| self.row(k)).collect();
        let is_group = group.len() > 1;
        let (mut desktops, mut title) = (first.desktops.clone(), first.title.clone());
        let (mut active, mut minimized, mut demanding) = (first.active, first.minimized, first.demanding);
        if is_group {
            // `TaskGroupingProxyModel::data` for a group parent
            title = if first.app_name.is_empty() { first.app_id.clone() } else { first.app_name.clone() };
            active = members.iter().any(|m| m.active);
            minimized = members.iter().all(|m| m.minimized);
            demanding = members.iter().any(|m| m.demanding);
            desktops = Vec::new();
            for m in &members {
                for d in &m.desktops {
                    if !desktops.contains(d) {
                        desktops.push(d.clone());
                    }
                }
            }
        }
        Some(TopRow {
            index,
            key: group.id.clone(),
            app_id: first.app_id.clone(),
            app_name: first.app_name.clone(),
            launcher_url: first.launcher_url.clone(),
            is_window: first.kind == Kind::Window,
            is_launcher: first.kind == Kind::Launcher,
            is_startup: first.kind == Kind::Startup,
            is_group_parent: is_group,
            demanding,
            active,
            minimized,
            title,
            icon: first.icon.clone(),
            desktops,
            child_count: if is_group { group.len() } else { 0 },
            children: if is_group { members.iter().map(|m| child_of(m)).collect() } else { Vec::new() },
            uuid: if is_group { String::new() } else { first.uuid.clone() },
            pinned: self.launcher_position(&first.launcher_url).is_some(),
        })
    }

    /// The group (list of source row keys) a top-level row stands for; `key` is the top-level row's ([`TopRow::key`]).
    pub fn group_of(&self, key: &str) -> Option<&[Key]> {
        self.groups.iter().find(|g| g.id == key).map(|g| g.keys.as_slice())
    }

    /// Where the first source row of a top-level row sits in the sort map.
    fn top_pos(&self, key: &str) -> Option<usize> {
        self.map_pos(self.group_of(key)?.first()?)
    }

    // ----------------------------------------------------------------------------------------- move and syncLaunchers

    /// `TasksModel::move(row, newPos)` for a top-level row (`tasksmodel.cpp:1617-1790`), `separateLaunchers`, no inline grouping.
    /// `tasks.move(root.dragSlot.index, target.index)` of the dock. False when the model refuses.
    ///
    /// A pinned program moves as a whole (its launcher and all its windows), so that the order holds while its windows open and
    /// close before the drag ends. A program may have several rows in a row (a group and a window that demands attention): it
    /// changes places with another only when the pointer reaches that one's far row in the direction of the move, or the row
    /// under a pointer that stands still would jump back and forth. `shown`: the numbers of the rows the dock shows, in any order;
    /// the far row is the far one of those, since the pointer cannot reach a row that is folded away.
    pub fn move_row(&mut self, row: usize, new_pos: usize, shown: &[usize]) -> bool {
        let view = self.view();
        if row == new_pos || new_pos >= view.len() || row >= view.len() {
            return false;
        }
        // a launcher, or (launchInPlace) a window that has a launcher, moves among the launchers
        let is_launcher_move = view[row].pinned;
        // visible pinned items: launchers and running pinned tasks
        let first_task = view.iter().filter(|r| r.pinned).count();
        if is_launcher_move && new_pos >= first_task {
            return false;
        }
        if !is_launcher_move && new_pos < first_task {
            return false;
        }
        if is_launcher_move {
            let (Some(from), Some(to)) = (self.launcher_rank(&view[row].launcher_url), self.launcher_rank(&view[new_pos].launcher_url)) else { return false };
            if from == to {
                return false;
            }
            let of_target = shown.iter().copied().filter(|&i| view.get(i).is_some_and(|r| self.launcher_rank(&r.launcher_url) == Some(to)));
            let far = if new_pos > row { of_target.max() } else { of_target.min() };
            if far != Some(new_pos) {
                return false;
            }
            let mut order = self.launcher_order();
            let moved = order.remove(from);
            order.insert(to, moved);
            self.begin_move().launchers = Some(order);
            self.stable_sort_map(true);
            return true;
        }
        let adjacent = view.get(new_pos).map(|r| r.key.clone());
        let (Some(from), Some(to)) = (self.top_pos(&view[row].key), self.top_pos(&view[new_pos].key)) else { return false };
        self.begin_move();
        let k = self.sort_map.remove(from);
        self.sort_map.insert(to, k);
        // a moved group parent: its children follow
        if let Some(g) = self.group_of(&view[row].key).filter(|g| g.len() > 1).map(<[Key]>::to_vec) {
            self.consolidate(&g);
        }
        // the adjacent group parent too
        if let Some(g) = adjacent.and_then(|a| self.group_of(&a).filter(|g| g.len() > 1).map(<[Key]>::to_vec)) {
            self.consolidate(&g);
        }
        true
    }

    /// The move under way; the first call of a drag remembers the map it started from.
    fn begin_move(&mut self) -> &mut Moving {
        let map = &self.sort_map;
        self.moving.get_or_insert_with(|| Moving { before: map.clone(), launchers: None })
    }

    /// `TasksModel::syncLaunchers`: the drag ends and is kept. The launcher order it made, as the new `launcherList`; None when no
    /// launcher was moved or a newer list has come since.
    pub fn sync_launchers(&mut self) -> Option<Vec<String>> {
        let order = self.moving.take()?.launchers?;
        Some(order.iter().filter_map(|k| self.row(k)).map(|r| r.serialised.clone()).collect())
    }

    /// The drag ends and is not kept: the rows go back to where they stood before it; rows that came during it take the places new
    /// rows take. False when nothing had been moved.
    pub fn cancel_move(&mut self) -> bool {
        let Some(moving) = self.moving.take() else { return false };
        let mut map: Vec<Key> = moving.before.into_iter().filter(|k| self.sort_map.contains(k)).collect();
        let came: Vec<Key> = self.sort_map.iter().filter(|k| !map.contains(k)).cloned().collect();
        map.extend(came);
        self.sort_map = map;
        self.update_manual_sort_map();
        self.consolidate_groups();
        true
    }

    /// The sort map as keys (tests, dump).
    pub fn sort_map(&self) -> &[Key] {
        &self.sort_map
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Dump (the bench compares it with the compositor's window list)
// ---------------------------------------------------------------------------------------------------------------

/// One panel's top-level rows as JSON (`SKY_DUMP_DOCK`).
pub fn dump_rows(output: &str, rows: &[TopRow]) -> Value {
    json!({
        "output": output,
        "rows": rows.iter().map(|r| json!({
            "index": r.index,
            "app_id": r.app_id,
            "launcher_url": r.launcher_url,
            "title": r.title,
            "window": r.is_window,
            "launcher": r.is_launcher,
            "startup": r.is_startup,
            "group": r.is_group_parent,
            "children": r.child_count,
            "active": r.active,
            "minimized": r.minimized,
            "demanding": r.demanding,
            "icon": r.icon,
            "windows": if r.is_group_parent { r.children.iter().map(|c| c.uuid.clone()).collect::<Vec<_>>() } else if r.is_window { vec![r.uuid.clone()] } else { Vec::new() },
            "titles": if r.is_group_parent { r.children.iter().map(|c| c.title.clone()).collect::<Vec<_>>() } else if r.is_window { vec![r.title.clone()] } else { Vec::new() },
            "children_minimized": r.children.iter().map(|c| c.minimized).collect::<Vec<_>>(),
            "children_demanding": r.children.iter().map(|c| c.demanding).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// A stable sort that asks nothing of `less` beyond being callable: binary-free insertion (an element moves left past every
/// neighbour it is less than). For a strict weak order the result is the stable sorted order; for anything else it is some
/// order of the same elements, reached without a panic. The list is the dock's tasks: tens of elements.
fn stable_sort_by_less<T>(items: &mut [T], mut less: impl FnMut(&T, &T) -> bool) {
    for end in 1..items.len() {
        let mut at = end;
        while at > 0 && less(&items[at], &items[at - 1]) {
            items.swap(at, at - 1);
            at -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items::dock::{slot_states, Settings};

    #[test]
    fn source_rows_prunes_closed_window_cache_entries() {
        let mut source = Source::with_proc(ServiceDb::scan(vec![], vec![]), Box::new(|_| None));
        let model = Model::default();
        source.windows.insert(("first".into(), 1, String::new()), AppData::default());
        source.windows.insert(("second".into(), 2, String::new()), AppData::default());
        source.rows(&model, &[], &[]);
        assert!(source.windows.is_empty());
    }

    fn win(n: u32, app: &str, url: &str) -> Row {
        let mut r = Row::blank(format!("w:{n}"), Kind::Window);
        r.app_id = app.into();
        r.app_name = app.into();
        r.launcher_url = url.into();
        r.title = format!("{app} {n}");
        r.uuid = format!("{n}");
        r.icon = Some(app.into());
        r
    }

    fn launcher(app: &str) -> Row {
        let url = format!("applications:{app}.desktop");
        let mut r = Row::blank(format!("l:{url}"), Kind::Launcher);
        r.app_id = app.into();
        r.app_name = app.into();
        r.title = app.into();
        r.serialised = url.clone();
        r.launcher_url = url;
        r
    }

    fn startup(seq: u32, app: &str) -> Row {
        let mut r = Row::blank(format!("s:{seq}"), Kind::Startup);
        r.app_id = app.into();
        r.app_name = app.into();
        r.launcher_url = format!("applications:{app}.desktop");
        r
    }

    fn url(app: &str) -> String {
        format!("applications:{app}.desktop")
    }

    /// Windows, then startups, then launchers: what the concatenation delivers.
    fn rows(windows: Vec<Row>, startups: Vec<Row>, launchers: &[&str]) -> Vec<Row> {
        windows.into_iter().chain(startups).chain(launchers.iter().map(|l| launcher(l))).collect()
    }

    fn names(m: &TasksModel) -> Vec<String> {
        m.view()
            .iter()
            .map(|r| {
                let tag = if r.is_launcher { "L" } else if r.is_startup { "S" } else if r.is_group_parent { "G" } else { "W" };
                format!("{tag}:{}", if r.is_group_parent || r.is_launcher || r.is_startup { r.app_id.clone() } else { r.title.clone() })
            })
            .collect()
    }

    const PINNED: [&str; 3] = ["kitty", "firefox", "dolphin"];

    /// `move_row` as the dock calls it: with the rows it shows.
    fn drag(m: &mut TasksModel, row: usize, new_pos: usize) -> bool {
        let shown: Vec<usize> = slot_states(&m.view(), &Settings::new(1.0)).iter().filter(|s| s.shown).map(|s| s.row).collect();
        m.move_row(row, new_pos, &shown)
    }

    // parity: DCK-001
    #[test]
    fn the_sort_of_the_task_order_is_stable_and_survives_a_comparison_that_is_no_order() {
        // a strict weak order: the same result as the standard stable sort, equal elements keep their order
        let mut pairs = vec![(2, 'a'), (1, 'b'), (2, 'c'), (0, 'd'), (1, 'e')];
        let mut expected = pairs.clone();
        expected.sort_by_key(|p| p.0);
        stable_sort_by_less(&mut pairs, |l, r| l.0 < r.0);
        assert_eq!(pairs, expected);
        // rock-paper-scissors (0 < 1 < 2 < 0): `slice::sort_by` is allowed to panic on this; here every element is still there
        let mut cycle: Vec<u32> = (0..60).map(|i| i % 3).collect();
        stable_sort_by_less(&mut cycle, |l, r| (l + 1) % 3 == *r);
        assert_eq!(cycle.len(), 60);
        assert_eq!(cycle.iter().filter(|v| **v == 0).count(), 20);
        let mut empty: Vec<u32> = Vec::new();
        stable_sort_by_less(&mut empty, |l, r| l < r);
    }

    #[test]
    fn the_pinned_launchers_are_the_rows_in_list_order() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin"]);
    }

    // parity: DCK-001 DCK-006: launchInPlace + hideActivatedLaunchers
    #[test]
    fn a_window_of_a_pinned_app_takes_the_place_of_its_launcher() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![], &PINNED), None);
        m.apply(rows(vec![win(1, "firefox", &url("firefox"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "L:dolphin"]);
        m.apply(rows(vec![], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin"], "closing the window brings the launcher back where it was");
    }

    // parity: DCK-006: the startup row replaces the launcher until the window replaces it
    #[test]
    fn a_startup_row_stands_in_for_its_pinned_launcher_until_the_window_comes() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![], &PINNED), None);
        m.apply(rows(vec![], vec![startup(1, "firefox")], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "S:firefox", "L:dolphin"]);
        m.apply(rows(vec![win(1, "firefox", &url("firefox"))], vec![startup(1, "firefox")], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "L:dolphin"], "a startup row that already has a window is dropped");
        m.apply(rows(vec![win(1, "firefox", &url("firefox"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "L:dolphin"]);
    }

    // parity: DCK-006: an unpinned app's startup row is a row of the model; the dock hides it (shown = ... pinnedStartup)
    #[test]
    fn an_unpinned_startup_row_is_after_the_launchers() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![startup(1, "gimp")], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin", "S:gimp"]);
    }

    #[test]
    fn unpinned_windows_come_after_the_launchers_in_the_order_they_arrived() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![], &PINNED), None);
        m.apply(rows(vec![win(1, "gimp", &url("gimp"))], vec![], &PINNED), None);
        m.apply(rows(vec![win(1, "gimp", &url("gimp")), win(2, "okular", &url("okular"))], vec![], &PINNED), None);
        m.apply(rows(vec![win(1, "gimp", &url("gimp")), win(2, "okular", &url("okular")), win(3, "blender", &url("blender"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin", "W:gimp 1", "W:okular 2", "W:blender 3"], "arrival order, not the alphabet");
    }

    // parity: DCK-001: GroupApplications
    #[test]
    fn windows_of_one_application_form_a_group_where_the_first_one_is() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![], &PINNED), None);
        let kitty = |n| win(n, "kitty", &url("kitty"));
        m.apply(rows(vec![kitty(1)], vec![], &PINNED), None);
        m.apply(rows(vec![kitty(1), win(2, "gimp", &url("gimp"))], vec![], &PINNED), None);
        m.apply(rows(vec![kitty(1), win(2, "gimp", &url("gimp")), kitty(3)], vec![], &PINNED), None);
        assert_eq!(names(&m), ["G:kitty", "L:firefox", "L:dolphin", "W:gimp 2"]);
        let v = m.view();
        assert_eq!((v[0].child_count, v[0].is_window, v[0].title.as_str()), (2, true, "kitty"), "a group parent: ChildCount, IsWindow from the first child, the app name as title");
        assert_eq!(v[0].children.iter().map(|c| c.uuid.as_str()).collect::<Vec<_>>(), ["1", "3"]);
        // the second window closes: the group dissolves into the plain row
        m.apply(rows(vec![kitty(1), win(2, "gimp", &url("gimp"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["W:kitty 1", "L:firefox", "L:dolphin", "W:gimp 2"]);
    }

    // Owner 16.11: closing a window of a program with several windows must not close the list of its windows. The list is held by the
    // top-level row's key, so the key must stay the row's own while the row lives (the original's group parent row and its delegate
    // stay through `sourceRowsAboutToBeRemoved` of any child).
    #[test]
    fn a_top_level_row_keeps_its_key_while_its_windows_close_one_by_one() {
        let mut m = TasksModel::new();
        let kitty = |n| win(n, "kitty", &url("kitty"));
        let gimp = || win(9, "gimp", &url("gimp"));
        m.apply(rows(vec![kitty(1), gimp(), kitty(2), kitty(3)], vec![], &PINNED), None);
        let key = m.view()[0].key.clone();
        let uuids = |m: &TasksModel| m.view()[0].children.iter().map(|c| c.uuid.clone()).collect::<Vec<_>>();
        assert_eq!(uuids(&m), ["1", "2", "3"]);
        // the FIRST window of the group closes: the same row, two children
        m.apply(rows(vec![gimp(), kitty(2), kitty(3)], vec![], &PINNED), None);
        assert_eq!(names(&m), ["G:kitty", "L:firefox", "L:dolphin", "W:gimp 9"]);
        assert_eq!((m.view()[0].key.clone(), uuids(&m)), (key.clone(), vec!["2".to_string(), "3".to_string()]));
        // the last one closes: the same row is a plain window row now
        m.apply(rows(vec![gimp(), kitty(2)], vec![], &PINNED), None);
        let v = m.view();
        assert_eq!((v[0].key.clone(), v[0].is_group_parent, v[0].uuid.as_str()), (key.clone(), false, "2"));
        // a window joins it again: still the same row
        m.apply(rows(vec![gimp(), kitty(2), kitty(4)], vec![], &PINNED), None);
        assert_eq!((m.view()[0].key.clone(), uuids(&m)), (key.clone(), vec!["2".to_string(), "4".to_string()]));
        // every key is one row's
        let keys: HashSet<Key> = m.view().into_iter().map(|r| r.key).collect();
        assert_eq!(keys.len(), m.view().len());
        // the row goes with its last window: the launcher that comes back is another row
        m.apply(rows(vec![gimp()], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin", "W:gimp 9"]);
        assert!(m.view().iter().all(|r| r.key != key));
    }

    // parity: DIX-004: Plasma 6.8 leaves an urgent window outside its group
    #[test]
    fn a_window_that_demands_attention_stays_outside_the_group_until_it_stops() {
        let mut m = TasksModel::new();
        let (a, b) = (win(1, "kitty", &url("kitty")), win(2, "kitty", &url("kitty")));
        m.apply(rows(vec![a.clone(), b.clone()], vec![], &PINNED), None);
        assert_eq!(names(&m)[0], "G:kitty");
        // the existing group does not lose a member that becomes urgent
        let mut b_urgent = b.clone();
        b_urgent.demanding = true;
        m.apply(rows(vec![a.clone(), b_urgent.clone()], vec![], &PINNED), None);
        assert_eq!(names(&m)[0], "G:kitty");
        assert!(m.view()[0].demanding, "the group's IsDemandingAttention is any()");
        // a NEW window that is urgent from the start stays a row of its own
        let mut c = win(3, "kitty", &url("kitty"));
        c.demanding = true;
        let mut m = TasksModel::new();
        m.apply(rows(vec![a.clone(), b.clone()], vec![], &PINNED), None);
        m.apply(rows(vec![a.clone(), b.clone(), c.clone()], vec![], &PINNED), None);
        assert_eq!(m.view().iter().filter(|r| r.app_id == "kitty").count(), 2, "group + the urgent window");
        // when it stops being urgent it is grouped (sourceDataChanged)
        let mut c_calm = c.clone();
        c_calm.demanding = false;
        m.apply(rows(vec![a, b, c_calm], vec![], &PINNED), None);
        let v = m.view();
        assert_eq!(v.iter().filter(|r| r.app_id == "kitty").count(), 1);
        assert_eq!(v[0].child_count, 3);
    }

    // parity: DCK-001: a skip-taskbar window has no row
    #[test]
    fn skip_taskbar_windows_are_filtered_out() {
        let mut m = TasksModel::new();
        let mut dialog = win(2, "kitty", &url("kitty"));
        dialog.skip_taskbar = true;
        m.apply(rows(vec![dialog], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin"], "no window row, so the launcher stays");
    }

    // parity: DCK-001: filterByScreen: isCopy -- the path of the dock's `by_screen` setting = on (default off since 08.11: the
    // caller in wayland/dock_host.rs passes None for every panel then)
    #[test]
    fn a_copy_panel_lists_only_the_windows_of_its_own_screen() {
        let (s0, s1) = (Rect::new(0, 0, 1440, 900), Rect::new(1440, 0, 1440, 900));
        let mut a = win(1, "gimp", &url("gimp"));
        a.screen = Some(s0);
        let mut b = win(2, "okular", &url("okular"));
        b.screen = Some(s1);
        let mut main = TasksModel::new();
        main.apply(rows(vec![a.clone(), b.clone()], vec![], &PINNED), None);
        assert_eq!(names(&main).len(), 5, "the main dock lists the windows of every output");
        let mut copy = TasksModel::new();
        copy.apply(rows(vec![a, b], vec![], &PINNED), Some(s1));
        assert_eq!(names(&copy), ["L:kitty", "L:firefox", "L:dolphin", "W:okular 2"]);
    }

    // parity: DCK-001: a launcher of an app whose only window is on the other screen stays visible on this one
    #[test]
    fn a_copy_panel_keeps_the_launcher_of_an_app_that_runs_on_the_other_screen() {
        let (s0, s1) = (Rect::new(0, 0, 1440, 900), Rect::new(1440, 0, 1440, 900));
        let mut ff = win(1, "firefox", &url("firefox"));
        ff.screen = Some(s0);
        let mut copy = TasksModel::new();
        copy.apply(rows(vec![ff], vec![], &PINNED), Some(s1));
        assert_eq!(names(&copy), ["L:kitty", "L:firefox", "L:dolphin"]);
    }

    // parity: DCK-002: the launcher list changed
    #[test]
    fn a_new_launcher_list_puts_the_running_apps_on_their_new_places() {
        let mut m = TasksModel::new();
        let ff = win(1, "firefox", &url("firefox"));
        m.apply(rows(vec![ff.clone(), win(2, "gimp", &url("gimp"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "L:dolphin", "W:gimp 2"]);
        // a launcher is added at the end
        m.apply(rows(vec![ff.clone(), win(2, "gimp", &url("gimp"))], vec![], &["kitty", "firefox", "dolphin", "gimp"]), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "L:dolphin", "W:gimp 2"], "gimp is pinned now: its window stands at the launcher's place");
        // one is removed
        m.apply(rows(vec![ff, win(2, "gimp", &url("gimp"))], vec![], &["kitty", "firefox", "gimp"]), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "W:gimp 2"]);
    }

    // parity: DCK-002: the same launchers in another order are moved
    #[test]
    fn the_same_launchers_in_another_order_are_reordered() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![], vec![], &PINNED), None);
        m.apply(rows(vec![], vec![], &["dolphin", "kitty", "firefox"]), None);
        assert_eq!(names(&m), ["L:dolphin", "L:kitty", "L:firefox"]);
    }

    // parity: DCK-013 / the drag: TasksModel.move
    #[test]
    fn a_launcher_keeps_its_identity_when_another_is_pinned_or_unpinned() {
        let mut m = TasksModel::default();
        let ids = |m: &TasksModel| m.view().iter().map(|r| (r.app_id.clone(), r.key.clone())).collect::<HashMap<_, _>>();
        m.apply(rows(vec![], vec![], &["a", "b", "c"]), None);
        let first = ids(&m);
        m.apply(rows(vec![], vec![], &["a", "d", "b", "c"]), None);
        let more = ids(&m);
        assert!(["a", "b", "c"].iter().all(|x| more[*x] == first[*x]), "{first:?} {more:?}");
        assert!(!first.values().any(|k| *k == more["d"]), "the new one has its own");
        m.apply(rows(vec![], vec![], &["a", "c"]), None);
        assert_eq!((&ids(&m)["a"], &ids(&m)["c"]), (&first["a"], &first["c"]));
        // gone and back again is a new row
        m.apply(rows(vec![], vec![], &["a", "b", "c"]), None);
        assert_ne!(ids(&m)["b"], first["b"]);
    }

    #[test]
    fn a_launcher_moves_among_the_launchers_and_not_past_them() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![win(1, "gimp", &url("gimp"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin", "W:gimp 1"]);
        assert!(!drag(&mut m, 0, 3), "a launcher cannot be moved past the last launcher");
        assert!(!drag(&mut m, 3, 1), "a task cannot be moved into the launchers");
        assert!(!drag(&mut m, 1, 1) && !drag(&mut m, 0, 9));
        assert!(drag(&mut m, 0, 2));
        assert_eq!(names(&m), ["L:firefox", "L:dolphin", "L:kitty", "W:gimp 1"]);
        assert_eq!(m.sync_launchers(), Some(vec![url("firefox"), url("dolphin"), url("kitty")]));
        assert_eq!(m.sync_launchers(), None, "synced once");
    }

    // parity: DCK-013: a running pinned app is dragged by its window
    #[test]
    fn a_running_pinned_app_moves_like_a_launcher() {
        let mut m = TasksModel::new();
        let ff = win(1, "firefox", &url("firefox"));
        m.apply(rows(vec![ff.clone()], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "W:firefox 1", "L:dolphin"]);
        assert!(drag(&mut m, 1, 2));
        assert_eq!(names(&m), ["L:kitty", "L:dolphin", "W:firefox 1"]);
        // the whole list in the order the drag made, the running program's launcher included
        let list = m.sync_launchers().expect("moved");
        assert_eq!(list, vec![url("kitty"), url("dolphin"), url("firefox")]);
        // the launcher list the file now holds is fed back: nothing changes on screen
        m.apply(rows(vec![ff], vec![], &["kitty", "dolphin", "firefox"]), None);
        assert_eq!(names(&m), ["L:kitty", "L:dolphin", "W:firefox 1"]);
    }

    // parity: DCK-013: a group moves as one
    #[test]
    fn dragging_a_group_keeps_its_windows_together() {
        let mut m = TasksModel::new();
        let kitty = |n| win(n, "kitty", &url("kitty"));
        m.apply(rows(vec![kitty(1), win(2, "gimp", &url("gimp")), win(3, "okular", &url("okular")), kitty(4)], vec![], &["firefox"]), None);
        assert_eq!(names(&m), ["L:firefox", "G:kitty", "W:gimp 2", "W:okular 3"]);
        assert!(drag(&mut m, 1, 3));
        assert_eq!(names(&m), ["L:firefox", "W:gimp 2", "W:okular 3", "G:kitty"]);
        assert_eq!(m.view()[3].child_count, 2);
    }

    #[test]
    fn the_icon_data_query_item_is_removed_from_the_launcher_url() {
        assert_eq!(remove_icon_data("applications:a.desktop?iconData=abc&x=1"), "applications:a.desktop?x=1");
        assert_eq!(remove_icon_data("applications:a.desktop?iconData=abc"), "applications:a.desktop");
        assert_eq!(remove_icon_data("applications:a.desktop"), "applications:a.desktop");
    }

    #[test]
    fn the_first_batch_with_many_rows_is_sorted_by_the_launcher_rule() {
        // the window of a pinned app arrives together with the launchers (a panel that starts while apps run)
        let mut m = TasksModel::new();
        m.apply(rows(vec![win(1, "gimp", &url("gimp")), win(2, "dolphin", &url("dolphin"))], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "W:dolphin 2", "W:gimp 1"]);
    }

    #[test]
    fn source_program_of_names_the_application_of_a_process() {
        let temp_dir = crate::scratch::ScratchDir::new("tasks-program-of");
        let apps = temp_dir.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("org.kde.kdeconnect.nonplasma.desktop"), "[Desktop Entry]\nType=Application\nName=KDE Connect Indicator\nExec=kdeconnect-indicator\n").unwrap();
        // process ids above the kernel's limit, so that no real environment is read
        const KNOWN: u32 = u32::MAX - 1;
        let proc = |pid| (pid == KNOWN).then(|| ("/usr/bin/kdeconnect-indicator".to_string(), "kdeconnect-indi".to_string()));
        let src = Source::with_proc(ServiceDb::scan(vec![apps], vec![]), Box::new(proc));
        assert_eq!(src.program_of(KNOWN), "applications:org.kde.kdeconnect.nonplasma.desktop");
        assert_eq!(src.program_of(u32::MAX), "");
        assert_eq!(src.program_of(0), "");
    }

    #[test]
    fn source_startup_metadata_is_cached_and_reloaded() {
        let temp_dir = crate::scratch::ScratchDir::new("tasks-1194");
        let apps = temp_dir.join("applications");
        std::fs::create_dir_all(&apps).unwrap();
        let desktop_file = apps.join("demo.desktop");
        std::fs::write(&desktop_file, "[Desktop Entry]\nType=Application\nName=DemoApp\nIcon=demoicon\n").unwrap();

        let db = ServiceDb::scan(vec![apps.clone()], vec![]);
        let mut src = Source::new(db);
        let s1 = Startup { seq: 1, app_id: "demo".into(), deadline_ms: 0 };
        let r1 = src.startup_row(&s1).expect("found row");
        assert_eq!(r1.app_name, "DemoApp");
        assert_eq!(r1.icon.as_deref(), Some("demoicon"));

        // Remove the file from disk; subsequent call must serve from cache
        std::fs::remove_file(&desktop_file).unwrap();
        let s2 = Startup { seq: 2, app_id: "demo".into(), deadline_ms: 0 };
        let r2 = src.startup_row(&s2).expect("cached row");
        assert_eq!(r2.app_name, "DemoApp");
        assert_eq!(r2.icon.as_deref(), Some("demoicon"));

        // reload drops the cache; now that file is gone, locate fails
        let db2 = ServiceDb::scan(vec![apps], vec![]);
        src.reload(db2);
        assert!(src.startup_row(&s2).is_none());
    }

    #[test]
    fn moving_launcher_with_an_urgent_pinned_window_succeeds() {
        let mut m = TasksModel::new();
        let a = win(1, "firefox", &url("firefox"));
        let b = win(2, "firefox", &url("firefox"));
        let mut c = win(3, "firefox", &url("firefox"));
        c.demanding = true;
        let gimp = win(4, "gimp", &url("gimp"));
        m.apply(rows(vec![a.clone(), b.clone()], vec![], &PINNED), None);
        m.apply(rows(vec![a, b, c, gimp], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "G:firefox", "W:firefox 3", "L:dolphin", "W:gimp 4"]);
        assert!(drag(&mut m, 0, 3), "moving launcher among pinned items must succeed even when urgent pinned window is present");
        assert_eq!(names(&m), ["G:firefox", "W:firefox 3", "L:dolphin", "L:kitty", "W:gimp 4"]);
        assert!(!drag(&mut m, 4, 3), "unpinned task cannot be moved into pinned items");
    }

    // one launcher list for every panel: the model of another screen only gets the new list
    #[test]
    fn a_reordered_list_moves_the_windows_of_pinned_programs_too() {
        let ff = || win(1, "firefox", &url("firefox"));
        let mut other = TasksModel::new();
        other.apply(rows(vec![ff()], vec![], &PINNED), None);
        other.apply(rows(vec![ff()], vec![], &["firefox", "kitty", "dolphin"]), None);
        assert_eq!(names(&other), ["W:firefox 1", "L:kitty", "L:dolphin"]);

        let windows = || vec![ff(), win(2, "gimp", &url("gimp")), win(3, "firefox", &url("firefox"))];
        let mut dragged = TasksModel::new();
        dragged.apply(rows(windows(), vec![], &PINNED), None);
        let mut other = dragged.clone();
        assert!(drag(&mut dragged, 2, 0));
        let list = dragged.sync_launchers().expect("moved");
        assert_eq!(list, vec![url("dolphin"), url("kitty"), url("firefox")]);
        let shown = ["L:dolphin", "L:kitty", "G:firefox", "W:gimp 2"];
        assert_eq!(names(&dragged), shown);
        for m in [&mut dragged, &mut other] {
            m.apply(rows(windows(), vec![], &["dolphin", "kitty", "firefox"]), None);
            assert_eq!(names(m), shown);
        }
    }

    #[test]
    fn a_dragged_program_keeps_its_place_when_its_window_closes_before_the_release() {
        let mut m = TasksModel::new();
        m.apply(rows(vec![win(1, "firefox", &url("firefox"))], vec![], &PINNED), None);
        assert!(drag(&mut m, 1, 2));
        m.apply(rows(vec![], vec![], &PINNED), None);
        assert_eq!(names(&m), ["L:kitty", "L:dolphin", "L:firefox"]);
        assert_eq!(m.sync_launchers(), Some(vec![url("kitty"), url("dolphin"), url("firefox")]));
    }

    #[test]
    fn a_dragged_order_survives_windows_that_open_before_the_release() {
        let moved = Some(vec![url("firefox"), url("dolphin"), url("kitty")]);
        // the dragged program's own window, then another program's
        for (app, shown) in [("kitty", vec!["L:firefox", "L:dolphin", "W:kitty 1"]), ("gimp", vec!["L:firefox", "L:dolphin", "L:kitty", "W:gimp 1"])] {
            let mut m = TasksModel::new();
            m.apply(rows(vec![], vec![], &PINNED), None);
            assert!(drag(&mut m, 0, 2));
            m.apply(rows(vec![win(1, app, &url(app))], vec![], &PINNED), None);
            assert_eq!(names(&m), shown);
            assert_eq!(m.sync_launchers(), moved);
        }
    }

    #[test]
    fn a_cancelled_drag_puts_every_row_back() {
        let gimp = || win(1, "gimp", &url("gimp"));
        let okular = || win(2, "okular", &url("okular"));
        let blender = || win(3, "blender", &url("blender"));
        let mut m = TasksModel::new();
        m.apply(rows(vec![gimp(), okular()], vec![], &PINNED), None);
        let start = m.sort_map().to_vec();
        assert!(!m.cancel_move(), "nothing was moved");
        assert!(drag(&mut m, 0, 2) && drag(&mut m, 3, 4));
        assert!(m.cancel_move());
        assert_eq!(m.sort_map(), start);
        assert!(!m.cancel_move());
        assert_eq!(m.sync_launchers(), None);
        // a window opens during the drag
        assert!(drag(&mut m, 0, 2) && drag(&mut m, 3, 4));
        m.apply(rows(vec![gimp(), okular(), blender()], vec![], &PINNED), None);
        assert!(m.cancel_move());
        assert_eq!(names(&m), ["L:kitty", "L:firefox", "L:dolphin", "W:gimp 1", "W:okular 2", "W:blender 3"]);
        // one closes, and a window of the dragged program opens
        assert!(drag(&mut m, 0, 2) && drag(&mut m, 3, 4));
        m.apply(rows(vec![okular(), blender(), win(4, "kitty", &url("kitty"))], vec![], &PINNED), None);
        assert!(m.cancel_move());
        assert_eq!(names(&m), ["W:kitty 4", "L:firefox", "L:dolphin", "W:okular 2", "W:blender 3"]);
        assert_eq!(m.sync_launchers(), None);
    }

    #[test]
    fn a_program_whose_second_window_demands_attention_is_passed_at_its_shown_row() {
        let a = win(1, "firefox", &url("firefox"));
        let b = win(2, "firefox", &url("firefox"));
        let mut urgent = win(3, "firefox", &url("firefox"));
        urgent.demanding = true;
        let mut m = TasksModel::new();
        m.apply(rows(vec![a.clone(), b.clone()], vec![], &PINNED), None);
        m.apply(rows(vec![a, b, urgent], vec![], &PINNED), None);
        let start = ["L:kitty", "G:firefox", "W:firefox 3", "L:dolphin"];
        assert_eq!(names(&m), start);
        assert!(drag(&mut m, 0, 1), "forward onto the one shown row");
        let passed = ["G:firefox", "W:firefox 3", "L:kitty", "L:dolphin"];
        assert_eq!(names(&m), passed);
        assert!(!drag(&mut m, 2, 2), "the pointer stands still: the dragged program is under it now");
        assert_eq!(names(&m), passed);
        assert!(drag(&mut m, 2, 0), "and back");
        assert_eq!(names(&m), start);
        assert!(!drag(&mut m, 0, 0));
        assert_eq!(names(&m), start);
    }

    #[test]
    fn a_program_with_two_shown_rows_is_passed_only_at_its_far_row() {
        let a = win(1, "firefox", &url("firefox"));
        let b = win(2, "firefox", &url("firefox"));
        let mut urgent = win(3, "firefox", &url("firefox"));
        urgent.demanding = true;
        let mut m = TasksModel::new();
        let all = [0, 1, 2, 3];
        m.apply(rows(vec![a.clone(), b.clone()], vec![], &PINNED), None);
        m.apply(rows(vec![a, b, urgent], vec![], &PINNED), None);
        let start = ["L:kitty", "G:firefox", "W:firefox 3", "L:dolphin"];
        assert_eq!(names(&m), start);
        assert!(!m.move_row(0, 1, &all), "the near row");
        assert!(!m.move_row(1, 2, &all), "a program's own row");
        assert_eq!(names(&m), start);
        assert!(m.move_row(0, 2, &all));
        let passed = ["G:firefox", "W:firefox 3", "L:kitty", "L:dolphin"];
        assert_eq!(names(&m), passed);
        assert!(!m.move_row(2, 2, &all));
        assert!(!m.move_row(2, 1, &all), "back: the near row");
        assert_eq!(names(&m), passed);
        assert!(m.move_row(2, 0, &all));
        assert_eq!(names(&m), start);
    }

    #[test]
    fn a_new_list_during_a_drag_wins() {
        for list in [vec!["kitty", "firefox", "dolphin", "gimp"], vec!["dolphin", "kitty", "firefox"]] {
            let mut m = TasksModel::new();
            m.apply(rows(vec![], vec![], &PINNED), None);
            assert!(drag(&mut m, 0, 1));
            m.apply(rows(vec![], vec![], &list), None);
            assert_eq!(names(&m), list.iter().map(|a| format!("L:{a}")).collect::<Vec<_>>());
            assert_eq!(m.sync_launchers(), None);
        }
    }

    #[test]
    fn moving_task_across_group_consolidates_destination_group() {
        let mut m = TasksModel::new();
        let kitty = |n| win(n, "kitty", &url("kitty"));
        let gimp = win(1, "gimp", &url("gimp"));
        let okular = win(2, "okular", &url("okular"));
        m.apply(rows(vec![gimp, okular, kitty(3), kitty(4)], vec![], &[]), None);
        assert_eq!(names(&m), ["W:gimp 1", "W:okular 2", "G:kitty"]);
        assert_eq!(m.sort_map(), &["w:1", "w:2", "w:3", "w:4"]);

        assert!(drag(&mut m, 0, 2));
        assert_eq!(names(&m), ["W:okular 2", "G:kitty", "W:gimp 1"]);
        assert_eq!(m.sort_map(), &["w:2", "w:3", "w:4", "w:1"], "group members must remain contiguous in sort_map after move");
    }

    /// An X11 window without a .desktop file: KWin has only its picture and sends an empty icon name.
    #[test]
    fn a_window_without_any_icon_name_gets_the_fallback_icon() {
        use crate::data::windows::{Event, WindowEvent};
        let mut model = Model::default();
        for (uuid, app, themed) in [("{a}", "game.exe", None), ("{b}", "game.exe", Some("")), ("{c}", "own", Some("wayland"))] {
            model.apply(Event::Created { uuid: uuid.into() }, 0);
            let events = [WindowEvent::AppId(app.into()), WindowEvent::Title(app.into())].into_iter().chain(themed.map(|n| WindowEvent::ThemedIcon(n.into()))).chain([WindowEvent::IconChanged, WindowEvent::InitialState]);
            for event in events {
                model.apply(Event::Window { uuid: uuid.into(), event }, 0);
            }
        }
        let mut source = Source::with_proc(ServiceDb::scan(vec![], vec![]), Box::new(|_| None));
        let got = source.rows(&model, &[], &[]);
        assert_eq!(got.iter().map(|r| r.icon.as_deref()).collect::<Vec<_>>(), [Some(FALLBACK_ICON), Some(FALLBACK_ICON), Some("wayland")]);
        // the slot and both lines of its list
        let mut tasks = TasksModel::new();
        tasks.apply(got, None);
        let top = tasks.view();
        let game = top.iter().find(|r| r.app_id == "game.exe").expect("game");
        assert_eq!(game.icon.as_deref(), Some(FALLBACK_ICON));
        let listed = crate::items::dock::windows_of(&top, game.index, Some(game.index), &[]);
        assert_eq!(listed.iter().map(|w| w.icon.as_deref()).collect::<Vec<_>>(), [Some(FALLBACK_ICON); 2]);
    }
}
