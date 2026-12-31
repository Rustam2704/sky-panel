//! The window model of the panel (step 3.1): the data of `libtaskmanager`'s `WaylandTasksModel`, `VirtualDesktopInfo`,
//! `WaylandStartupTasksModel` and the filter part of `TaskFilterProxyModel`, translated to plain Rust. No Wayland here: the
//! protocol side (`wayland::plasma_window`) turns wire events into [`Event`]s and calls [`Model::apply`]; a unit test replays a
//! scripted event sequence the same way.
//!
//! Originals (plasma-workspace v6.8.2, `libtaskmanager/`):
//! * `waylandtasksmodel.cpp:40-259` (`PlasmaWindow`: what every event stores), `:476-526` (`initWayland`), `:540-754` (`addWindow`: a
//!   window enters the model at `initial_state`, leaves at `unmapped`, the active window and the transient bookkeeping),
//!   `:918-1010` (`data()`: every role), `:1040-1057` (`requestActivate`);
//! * `virtualdesktopinfo.cpp:153-410` (`WaylandPrivate`: desktops sorted by position, `activated`, per-output current desktop);
//! * `waylandstartuptasksmodel.cpp:121-205` (activation feedback rows, 5 s timeout);
//! * `taskfilterproxymodel.cpp:395-512` (`acceptsRow`) and `tasktools.cpp:522-549` (`screenGeometry(pos)`).
//!
//! What the dock QML asks of it (`org.sky.panel.dock main.qml:58-73`): `filterByActivity: true` but NO `activity:` binding anywhere
//! in the plasmoid, so `TaskFilterProxyModel::d->activity` stays empty and `acceptsRow` skips the activity filter
//! (`taskfilterproxymodel.cpp:486`, `!d->activity.isEmpty()`): the activity part of [`Filter`] is therefore `None` for both Sky
//! models (dock and telegram); the code is ported all the same and tested. `filterByVirtualDesktop`/`filterByCurrentVirtualDesktop`
//! false, `filterByScreen: root.isCopy`, `filterSkipTaskbar` and `demandingAttentionSkipsFilters` at their library defaults (true).

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Value};

/// `org_kde_plasma_window_management.state` bits (plasma-window-management.xml:24-47).
pub mod state {
    pub const ACTIVE: u32 = 0x1;
    pub const MINIMIZED: u32 = 0x2;
    pub const MAXIMIZED: u32 = 0x4;
    pub const FULLSCREEN: u32 = 0x8;
    pub const KEEP_ABOVE: u32 = 0x10;
    pub const KEEP_BELOW: u32 = 0x20;
    pub const ON_ALL_DESKTOPS: u32 = 0x40;
    pub const DEMANDS_ATTENTION: u32 = 0x80;
    pub const CLOSEABLE: u32 = 0x100;
    pub const MINIMIZABLE: u32 = 0x200;
    pub const MAXIMIZABLE: u32 = 0x400;
    pub const FULLSCREENABLE: u32 = 0x800;
    pub const SKIPTASKBAR: u32 = 0x1000;
    pub const SHADEABLE: u32 = 0x2000;
    pub const SHADED: u32 = 0x4000;
    pub const MOVABLE: u32 = 0x8000;
    pub const RESIZABLE: u32 = 0x10000;
    pub const VIRTUAL_DESKTOP_CHANGEABLE: u32 = 0x20000;
    pub const SKIPSWITCHER: u32 = 0x40000;
    pub const NO_BORDER: u32 = 0x80000;
    pub const CAN_SET_NO_BORDER: u32 = 0x100000;
    pub const EXCLUDE_FROM_CAPTURE: u32 = 0x200000;
}

/// Qt's `QRect` as the library uses it: `x2 = x + w - 1`, edges inclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    /// `QRect::isValid`: `x1 <= x2 && y1 <= y2`.
    pub fn is_valid(&self) -> bool {
        self.w > 0 && self.h > 0
    }

    /// `QRect::center`: `(int((qint64(x1) + x2) / 2), int((qint64(y1) + y2) / 2))`, C++ division (truncates to zero).
    pub fn center(&self) -> (i32, i32) {
        let x2 = i64::from(self.x) + i64::from(self.w) - 1;
        let y2 = i64::from(self.y) + i64::from(self.h) - 1;
        (((i64::from(self.x) + x2) / 2) as i32, ((i64::from(self.y) + y2) / 2) as i32)
    }

    /// `QRect::contains(QPoint)` (edges included).
    pub fn contains(&self, p: (i32, i32)) -> bool {
        self.is_valid() && p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }

    fn corners(&self) -> [(i32, i32); 4] {
        let (r, b) = (self.x + self.w - 1, self.y + self.h - 1);
        [(self.x, self.y), (r, self.y), (r, b), (self.x, b)]
    }
}

/// An output as the host knows it: connector name and logical geometry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub name: String,
    pub rect: Rect,
}

/// `TaskManager::screenGeometry(pos)` (tasktools.cpp:522-549): the screen that contains the point, else the one with the shortest
/// Manhattan distance from the point to any of its four corners; a null point (0, 0) gives no screen (the library returns `{}`).
pub fn screen_of_point(pos: (i32, i32), screens: &[Screen]) -> Option<&Screen> {
    if pos == (0, 0) {
        return None;
    }
    let mut best: Option<(&Screen, i64)> = None;
    for s in screens {
        if s.rect.contains(pos) {
            return Some(s);
        }
        let distance = s.rect.corners().iter().map(|c| i64::from((c.0 - pos.0).abs()) + i64::from((c.1 - pos.1).abs())).min().unwrap_or(i64::MAX);
        // `if (distance < shortestDistance)`: the first of equals wins
        if best.is_none_or(|(_, d)| distance < d) {
            best = Some((s, distance));
        }
    }
    best.map(|(s, _)| s)
}

/// What one window holds (`PlasmaWindow` fields).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub uuid: String,
    pub title: String,
    pub app_id: String,
    pub resource_name: String,
    pub pid: u32,
    pub themed_icon: String,
    /// `icon_changed` counter: the pixmap itself is fetched with `get_icon` (a `QIcon` in Qt's `QDataStream` format) by the
    /// painting step (3.2); the model only records that it changed
    pub icon_serial: u32,
    pub state: u32,
    pub desktops: Vec<String>,
    pub activities: Vec<String>,
    pub geometry: Rect,
    pub client_geometry: Rect,
    pub parent: Option<String>,
    pub menu_service: String,
    pub menu_path: String,
    pub mapped: bool,
    /// `lastActivated[effective window]`, milliseconds of the host's clock; `None` = never active. The time of the row: a mark of a
    /// transient is written here on its leader
    pub last_activated: Option<u64>,
    /// when this window itself gained the `ACTIVE` bit last, whoever its leader was: what it brings to `last_activated` when it
    /// becomes a row of its own
    pub marked_at: Option<u64>,
}

impl Window {
    fn flag(&self, bit: u32) -> bool {
        self.state & bit != 0
    }
}

/// Roles whose `dataChanged` the original emits (a subset of `AbstractTasksModel::AdditionalRoles` plus the Qt ones).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Title,
    Icon,
    App,
    IsActive,
    IsMinimized,
    IsMaximized,
    IsFullScreen,
    IsKeepAbove,
    IsKeepBelow,
    IsClosable,
    IsMovable,
    IsResizable,
    IsMaximizable,
    IsMinimizable,
    IsFullScreenable,
    CanSetNoBorder,
    HasNoBorder,
    IsExcludedFromCapture,
    IsMapped,
    IsVirtualDesktopsChangeable,
    VirtualDesktops,
    IsOnAllVirtualDesktops,
    Geometry,
    ScreenGeometry,
    IsDemandingAttention,
    SkipTaskbar,
    SkipSwitcher,
    ApplicationMenu,
    Activities,
}

/// One wire event of a window, already decoded.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowEvent {
    Title(String),
    AppId(String),
    ResourceName(String),
    Pid(u32),
    ThemedIcon(String),
    IconChanged,
    State(u32),
    DesktopEntered(String),
    DesktopLeft(String),
    ActivityEntered(String),
    ActivityLeft(String),
    Geometry(Rect),
    ClientGeometry(Rect),
    /// `parent_window`: the uuid of the leader, `None` = a toplevel
    Parent(Option<String>),
    ApplicationMenu { service: String, path: String },
    InitialState,
    Mapped,
    Unmapped,
}

/// One wire event of the virtual desktops.
#[derive(Clone, Debug, PartialEq)]
pub enum DesktopEvent {
    Created { id: String, position: u32 },
    Removed { id: String },
    Rows(u32),
    /// `org_kde_plasma_virtual_desktop_management.done`
    Done,
    Name { id: String, name: String },
    Position { id: String, position: u32 },
    Activated { id: String },
    Deactivated { id: String },
    OutputEntered { id: String, output: String },
}

/// One event of the activation feedback; `seq` numbers the `org_kde_plasma_activation` objects.
#[derive(Clone, Debug, PartialEq)]
pub enum StartupEvent {
    New { seq: u32 },
    AppId { seq: u32, app_id: String },
    Finished { seq: u32 },
    /// the 5 s timer of the host ran out
    TimedOut { seq: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `window_with_uuid`: the object exists, its state follows up to `initial_state`
    Created { uuid: String },
    Window { uuid: String, event: WindowEvent },
    /// the complete stacking order (bottom to top), from an `org_kde_plasma_stacking_order` object that ended with `done`
    Stacking(Vec<String>),
    ShowDesktop(bool),
    Desktop(DesktopEvent),
    Startup(StartupEvent),
    /// a global went away or the connection restarted: everything is dropped (`activeChanged` of the extension, :510-514)
    Reset,
}

/// What a consumer is told after one applied event.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    WindowAdded(String),
    WindowRemoved(String),
    WindowChanged(String, Vec<Role>),
    StackingOrder,
    ShowDesktop(bool),
    /// ids, names, positions or the row count of the desktops changed
    Desktops,
    /// the current desktop (`output` = the output it changed on; `None` = the global one)
    CurrentDesktop { output: Option<String> },
    StartupAdded(u32),
    StartupRemoved(u32),
    Reset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desktop {
    pub id: String,
    pub name: String,
    pub position: u32,
}

/// `VirtualDesktopInfo::WaylandPrivate`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Desktops {
    /// sorted by `position` once the management object says `done`
    pub list: Vec<Desktop>,
    pub current: Option<String>,
    pub by_output: HashMap<String, String>,
    pub rows: u32,
}

impl Desktops {
    pub fn ids(&self) -> Vec<&str> {
        self.list.iter().map(|d| d.id.as_str()).collect()
    }

    /// `currentDesktopByScreenName`: the desktop active on that output, else the global one.
    pub fn current_for(&self, output: &str) -> Option<&str> {
        self.by_output.get(output).map(String::as_str).or(self.current.as_deref())
    }

    /// 1-based number of a desktop (position + 1), the way the strip counts.
    pub fn number_of(&self, id: &str) -> Option<usize> {
        self.list.iter().position(|d| d.id == id).map(|i| i + 1)
    }
}

/// A row of the activation feedback (`WaylandStartupTasksModel::Private::Startup`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Startup {
    pub seq: u32,
    /// the desktop-file id (without `.desktop`); a row exists only after `app_id` arrived (:130-163)
    pub app_id: String,
    /// when the row is dropped if `finished` did not come (`QTimer` of :168-176, `klaunchrc` Timeout); host clock, ms
    pub deadline_ms: u64,
}

/// `TaskFilterProxyModel` options as the Sky models use them (defaults = the library's).
#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub skip_taskbar: bool,
    pub demanding_skips_filters: bool,
    /// `filterByVirtualDesktop` with a non-null `virtualDesktop`
    pub by_virtual_desktop: Option<String>,
    pub by_current_virtual_desktop: bool,
    /// `filterByScreen` with a valid `screenGeometry`
    pub by_screen: Option<Rect>,
    /// `filterByActivity` with a non-empty `activity`
    pub by_activity: Option<String>,
    pub only_minimized: bool,
    pub not_minimized: bool,
    pub only_maximized: bool,
    pub not_hidden: bool,
}

impl Default for Filter {
    fn default() -> Filter {
        Filter {
            skip_taskbar: true,
            demanding_skips_filters: true,
            by_virtual_desktop: None,
            by_current_virtual_desktop: false,
            by_screen: None,
            by_activity: None,
            only_minimized: false,
            not_minimized: false,
            only_maximized: false,
            not_hidden: false,
        }
    }
}

/// `NULL_UUID` of `launchertasksmodel_p.h:17`: a window "on all activities".
pub const NULL_ACTIVITY: &str = "00000000-0000-0000-0000-000000000000";
/// plasmashell's app id (`desktopFileName`) on its toplevels.
pub const SHELL_APP_ID: &str = "org.kde.plasmashell";

#[derive(Clone, Debug, Default)]
pub struct Model {
    /// the rows of `WaylandTasksModel`, in the order their `initial_state` arrived
    windows: Vec<Window>,
    /// created, `initial_state` not seen yet
    pending: BTreeMap<String, Window>,
    stacking: Vec<String>,
    /// the effective (leader) window that is active: worked out from the windows' own `ACTIVE` bits and parent links, written by
    /// [`Model::refresh_active`] alone (a reset drops it with the whole model)
    active: Option<String>,
    /// the window of the model that gained the `ACTIVE` bit last; it may have lost the bit or be gone since
    gained: Option<String>,
    show_desktop: bool,
    pub desktops: Desktops,
    startups: Vec<Startup>,
    /// activation objects that got no `app_id` yet
    anonymous_startups: Vec<u32>,
    /// `klaunchrc` Timeout in ms (5000 unless `set_startup_timeout_ms`)
    startup_timeout_ms: Option<u64>,
}

/// The longest title kept, in characters: a list row shows some forty, a tooltip a few lines; a page can set megabytes.
const TITLE_MAX: usize = 1000;

fn bounded_title(title: String) -> String {
    match title.char_indices().nth(TITLE_MAX) {
        Some((at, _)) => format!("{}…", &title[..at]),
        None => title,
    }
}

impl Model {
    pub fn new() -> Model {
        Model::default()
    }

    /// The time a startup row lives without `finished` (default 5 s, `StartupConfig::timeout_secs`).
    pub fn set_startup_timeout_ms(&mut self, ms: u64) {
        self.startup_timeout_ms = Some(ms);
    }

    /// The earliest deadline of a startup row: the host arms one timer for it (events, not polls).
    pub fn next_startup_deadline(&self) -> Option<u64> {
        self.startups.iter().map(|s| s.deadline_ms).min()
    }

    /// Drop the startup rows whose deadline has passed (the timer of :168-176).
    pub fn expire_startups(&mut self, now_ms: u64) -> Vec<Change> {
        let gone: Vec<u32> = self.startups.iter().filter(|s| s.deadline_ms <= now_ms).map(|s| s.seq).collect();
        self.startups.retain(|s| s.deadline_ms > now_ms);
        gone.into_iter().map(Change::StartupRemoved).collect()
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn window(&self, uuid: &str) -> Option<&Window> {
        self.windows.iter().find(|w| w.uuid == uuid)
    }

    pub fn startups(&self) -> &[Startup] {
        &self.startups
    }

    pub fn showing_desktop(&self) -> bool {
        self.show_desktop
    }

    pub fn stacking_order(&self) -> &[String] {
        &self.stacking
    }

    /// `StackingOrder` role: the index in the order, -1 if the window is not in it.
    pub fn stacking_index(&self, uuid: &str) -> i64 {
        self.stacking.iter().position(|u| u == uuid).map_or(-1, |i| i as i64)
    }

    /// `IsActive`: this window is the effective active one.
    pub fn is_active(&self, uuid: &str) -> bool {
        self.active.as_deref() == Some(uuid)
    }

    pub fn active_window(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// The active window is a popup of plasmashell: the launcher (the apple, Meta), the notification centre, the clipboard history,
    /// the device notifier. plasmashell's desktop and panels are layer surfaces, outside this list; its popups are toplevels with
    /// its app id and no taskbar entry (measured 03.12 on the launcher: `desktopFileName` org.kde.plasmashell, window type 18
    /// AppletPopup, skipTaskbar, active). Its settings windows have a taskbar entry and are not popups.
    pub fn shell_popup_active(&self) -> bool {
        self.active_window().and_then(|u| self.window(u)).is_some_and(|w| w.app_id == SHELL_APP_ID && self.skip_taskbar(w))
    }

    /// The window to work in after a menu of the panel closed: the one active last of those that are in sight (not minimized, on the
    /// current desktop of its screen); none while the desktop is shown. A popup of plasmashell is no window to return to.
    pub fn last_used(&self, screens: &[Screen]) -> Option<&str> {
        if self.showing_desktop() {
            return None;
        }
        let in_sight = Filter { by_current_virtual_desktop: true, not_minimized: true, skip_taskbar: false, demanding_skips_filters: false, ..Filter::default() };
        self.windows
            .iter()
            .filter(|w| self.accepts(w, &in_sight, screens))
            .filter(|w| !(w.app_id == SHELL_APP_ID && self.skip_taskbar(w)))
            .filter_map(|w| Some((w.last_activated?, w)))
            .max_by_key(|(at, _)| *at)
            .map(|(_, w)| w.uuid.as_str())
    }

    /// `SkipTaskbar`: the flag, or the window is a transient (has a leader) (:996).
    pub fn skip_taskbar(&self, w: &Window) -> bool {
        w.flag(state::SKIPTASKBAR) || w.parent.is_some()
    }

    /// `IsDemandingAttention`: its own flag or a transient child that demands attention (:994).
    pub fn demands_attention(&self, w: &Window) -> bool {
        w.flag(state::DEMANDS_ATTENTION) || self.windows.iter().any(|c| c.parent.as_deref() == Some(w.uuid.as_str()) && c.flag(state::DEMANDS_ATTENTION))
    }

    /// `IsOnAllVirtualDesktops`: the window is on no particular desktop (:978).
    pub fn on_all_desktops(w: &Window) -> bool {
        w.desktops.is_empty()
    }

    /// `ScreenGeometry` role: the screen of the window centre.
    pub fn screen_of<'a>(&self, w: &Window, screens: &'a [Screen]) -> Option<&'a Screen> {
        screen_of_point(w.geometry.center(), screens)
    }

    /// `TaskFilterProxyModel::acceptsRow` for a window row (:395-512 without launchers and the region filter, which the Sky
    /// models do not use).
    pub fn accepts(&self, w: &Window, f: &Filter, screens: &[Screen]) -> bool {
        if f.skip_taskbar && self.skip_taskbar(w) {
            return false;
        }
        let demanding = self.demands_attention(w);
        let on_all = Model::on_all_desktops(w);
        if let Some(vd) = &f.by_virtual_desktop
            && !on_all
            && (!f.demanding_skips_filters || !demanding)
            && !w.desktops.is_empty()
            && !w.desktops.contains(vd)
        {
            return false;
        }
        if f.by_current_virtual_desktop && !on_all && (!f.demanding_skips_filters || !demanding) {
            let geo = self.screen_of(w, screens);
            if let (Some(s), false) = (geo, w.desktops.is_empty()) {
                let current = self.desktops.current_for(&s.name);
                if !current.is_some_and(|c| w.desktops.iter().any(|d| d == c)) {
                    return false;
                }
            }
        }
        if let Some(want) = &f.by_screen
            && want.is_valid()
        {
            let have = self.screen_of(w, screens).map(|s| s.rect);
            if let Some(have) = have
                && have.is_valid()
                && have != *want
            {
                return false;
            }
        }
        if let Some(activity) = &f.by_activity
            && !activity.is_empty()
            && (!f.demanding_skips_filters || !demanding)
            && !w.activities.is_empty()
            && !w.activities.iter().any(|a| a == NULL_ACTIVITY)
            && !w.activities.iter().any(|a| a == activity)
        {
            return false;
        }
        let minimized = w.flag(state::MINIMIZED);
        if f.only_minimized && !minimized {
            return false;
        }
        if f.not_minimized && minimized {
            return false;
        }
        if f.only_maximized && !w.flag(state::MAXIMIZED) {
            return false;
        }
        if f.not_hidden && minimized {
            return false;
        }
        true
    }

    /// The windows a model with this filter shows, in model order.
    pub fn rows<'a>(&'a self, f: &'a Filter, screens: &'a [Screen]) -> impl Iterator<Item = &'a Window> + 'a {
        self.windows.iter().filter(move |w| self.accepts(w, f, screens))
    }

    /// The facts of the workspace strip: `min(6, desktops)` cells; a desktop is occupied when a window the user can switch to
    /// lists it in `VirtualDesktops`, urgent when such a window `IsDemandingAttention`; `current` =
    /// `VirtualDesktopInfo.currentDesktop` as a 1-based number.
    ///
    /// "A window the user can switch to" is a top-level window (no transient parent) without the skip-switcher flag. The
    /// original (`main.qml:377-429`) took the rows of the default `TasksModel`, which hides skip-taskbar windows; the owner's
    /// KWin rule gives Telegram that flag (its place in the panel is the Telegram item, not the dock), and the desktop Telegram
    /// stood on looked empty (owner 14.11.2026). The task bar's flag says where the window's BUTTON is, not whether the desktop
    /// holds a window.
    pub fn strip_facts(&self, screens: &[Screen]) -> (usize, Vec<bool>, Vec<bool>, Option<usize>) {
        let ids = self.desktops.ids();
        let count = ids.len().min(6);
        let filter = Filter { skip_taskbar: false, ..Filter::default() };
        let (mut occupied, mut urgent) = (vec![false; count], vec![false; count]);
        for w in self.rows(&filter, screens).filter(|w| w.parent.is_none() && !w.flag(state::SKIPSWITCHER)) {
            let demanding = self.demands_attention(w);
            for (i, id) in ids.iter().take(count).enumerate() {
                if w.desktops.iter().any(|d| d == id) {
                    occupied[i] = true;
                    urgent[i] |= demanding;
                }
            }
        }
        let current = self.desktops.current.as_deref().and_then(|c| self.desktops.number_of(c));
        (count, occupied, urgent, current)
    }

    // ------------------------------------------------------------------------------------------------ events

    /// Apply one event. `now_ms` is the host's monotonic clock (for `lastActivated`). Returns what changed, in order.
    pub fn apply(&mut self, event: Event, now_ms: u64) -> Vec<Change> {
        let mut out = Vec::new();
        match event {
            Event::Created { uuid } => {
                if self.pending.contains_key(&uuid) || self.window(&uuid).is_some() {
                    return out;
                }
                self.pending.insert(uuid.clone(), Window { uuid, ..Window::default() });
            }
            Event::Window { uuid, event } => self.window_event(&uuid, event, now_ms, &mut out),
            Event::Stacking(order) => {
                self.stacking = order;
                out.push(Change::StackingOrder);
            }
            Event::ShowDesktop(on) => {
                if self.show_desktop != on {
                    self.show_desktop = on;
                    out.push(Change::ShowDesktop(on));
                }
            }
            Event::Desktop(e) => self.desktop_event(e, &mut out),
            Event::Startup(e) => self.startup_event(e, now_ms, &mut out),
            Event::Reset => {
                // the timeout is the session's setting, not a fact of the connection that went away
                *self = Model { startup_timeout_ms: self.startup_timeout_ms, ..Model::default() };
                out.push(Change::Reset);
            }
        }
        out
    }

    fn window_event(&mut self, uuid: &str, event: WindowEvent, now_ms: u64, out: &mut Vec<Change>) {
        let in_model = self.windows.iter().position(|w| w.uuid == uuid);
        if in_model.is_none() && !self.pending.contains_key(uuid) {
            return; // an event for a window that is gone
        }
        match event {
            WindowEvent::InitialState => {
                if in_model.is_none()
                    && let Some(w) = self.pending.remove(uuid)
                {
                    self.add_window(w, now_ms, out);
                }
            }
            WindowEvent::Unmapped => match in_model {
                Some(i) => self.remove_window(i, out),
                None => {
                    // `unmapped` before `initial_state` (the XML promises this order for a window that is already gone): the library
                    // would still add the row (addWindow does not test `wasUnmapped`), a row nobody can remove. Not reproduced: M-3.1-1.
                    // A child may have it as its leader already (`Parent` below accepts a pending window).
                    self.pending.remove(uuid);
                    self.free_children(uuid, out);
                }
            },
            WindowEvent::Parent(parent) => {
                let known = parent.filter(|p| p != uuid && (self.window(p).is_some() || self.pending.contains_key(p)));
                self.set_parent(uuid, known, in_model.is_some(), out);
            }
            WindowEvent::State(flags) => self.set_state(uuid, flags, now_ms, in_model.is_some(), out),
            other => {
                let Some(w) = self.slot(uuid) else { return };
                let mut roles = Vec::new();
                match other {
                    WindowEvent::Title(t) => {
                        w.title = bounded_title(t);
                        roles.push(Role::Title);
                    }
                    WindowEvent::AppId(a) => {
                        w.app_id = a;
                        roles.push(Role::App);
                        roles.push(Role::Icon);
                    }
                    WindowEvent::ResourceName(r) => w.resource_name = r,
                    WindowEvent::Pid(p) => w.pid = p,
                    WindowEvent::ThemedIcon(n) => {
                        w.themed_icon = n;
                        roles.push(Role::Icon);
                    }
                    WindowEvent::IconChanged => {
                        w.icon_serial += 1;
                        roles.push(Role::Icon);
                    }
                    WindowEvent::DesktopEntered(id) => {
                        w.desktops.push(id);
                        roles.push(Role::VirtualDesktops);
                        roles.push(Role::IsOnAllVirtualDesktops);
                    }
                    WindowEvent::DesktopLeft(id) => {
                        w.desktops.retain(|d| *d != id);
                        roles.push(Role::VirtualDesktops);
                        if w.desktops.is_empty() {
                            roles.push(Role::IsOnAllVirtualDesktops);
                        }
                    }
                    WindowEvent::ActivityEntered(id) => {
                        w.activities.push(id);
                        roles.push(Role::Activities);
                    }
                    WindowEvent::ActivityLeft(id) => {
                        w.activities.retain(|a| *a != id);
                        roles.push(Role::Activities);
                    }
                    WindowEvent::Geometry(r) => {
                        w.geometry = r;
                        roles.push(Role::Geometry);
                        roles.push(Role::ScreenGeometry);
                    }
                    WindowEvent::ClientGeometry(r) => w.client_geometry = r,
                    WindowEvent::ApplicationMenu { service, path } => {
                        w.menu_service = service;
                        w.menu_path = path;
                        roles.push(Role::ApplicationMenu);
                    }
                    WindowEvent::Mapped => {
                        w.mapped = true;
                        roles.push(Role::IsMapped);
                    }
                    WindowEvent::InitialState | WindowEvent::Unmapped | WindowEvent::Parent(_) | WindowEvent::State(_) => {}
                }
                if in_model.is_some() && !roles.is_empty() {
                    out.push(Change::WindowChanged(uuid.to_string(), roles));
                }
            }
        }
    }

    fn slot(&mut self, uuid: &str) -> Option<&mut Window> {
        if let Some(i) = self.windows.iter().position(|w| w.uuid == uuid) {
            return self.windows.get_mut(i);
        }
        self.pending.get_mut(uuid)
    }

    /// The window at the end of the `parent` chain (`effectiveActive`, :606-609).
    fn leader_of(&self, uuid: &str) -> String {
        let mut cur = uuid.to_string();
        let mut guard = 0;
        while let Some(p) = self.window(&cur).and_then(|w| w.parent.clone()).or_else(|| self.pending.get(&cur).and_then(|w| w.parent.clone())) {
            cur = p;
            guard += 1;
            if guard > 64 {
                break; // a parent loop cannot come from KWin; do not spin on one
            }
        }
        cur
    }

    /// Work out the active row: the leader of the window that has the `ACTIVE` bit. While two windows have it (the new one got its
    /// mark before the old one lost it) the one that gained it last counts. While the leader is still pending
    /// it has no row, and no row is active. Called at the end of every path that changes the bit of a window of the model, a parent link (a
    /// pending window's too: [`Model::leader_of`] walks through it) or the set of windows; when the answer changed, names the window
    /// whose `IsActive` is to be read again. [`Event::Reset`] has nothing to work out: the new model has no window and no active row.
    ///
    /// Here the panel leaves the original: `waylandtasksmodel.cpp` (:604-640) corrects its `activeWindow` only when a bit changes, by
    /// the leader the window has at that moment. A leader that closed under its active dialog left no row active there, a parent
    /// link that changed in between left the old row active, and a mark that passed between a dialog and its window was lost.
    fn refresh_active(&mut self, out: &mut Vec<Change>) {
        let marked = |w: &&Window| w.flag(state::ACTIVE);
        let last = self.gained.as_deref().and_then(|u| self.window(u)).filter(marked);
        let now = last.or_else(|| self.windows.iter().find(marked)).map(|w| self.leader_of(&w.uuid));
        if now == self.active {
            return;
        }
        let before = std::mem::replace(&mut self.active, now.clone());
        if let Some(row) = now.or_else(|| before.filter(|b| self.window(b).is_some())) {
            out.push(Change::WindowChanged(row, vec![Role::IsActive]));
        }
    }

    /// A window gained the `ACTIVE` bit: the time goes to the leader at the end of the chain (:604-640) and to the window itself.
    fn stamp(&mut self, uuid: &str, now_ms: u64) {
        let row = self.leader_of(uuid);
        if let Some(w) = self.slot(&row) {
            w.last_activated = Some(now_ms);
        }
        if let Some(w) = self.slot(uuid) {
            w.marked_at = Some(now_ms);
        }
        self.gained = Some(uuid.to_string());
    }

    /// A window that has just lost its leader is a row of its own, used when the person was last in it or in a window under it. The
    /// leader kept that time for the whole row; a time it got from another window, or from itself, is not this row's.
    fn stamp_new_row(&mut self, uuid: &str) {
        let used = self.windows.iter().filter(|w| self.leader_of(&w.uuid) == uuid).filter_map(|w| w.marked_at).max();
        if let Some(w) = self.slot(uuid) {
            w.last_activated = w.last_activated.max(used);
        }
    }

    /// The end of every path on which a window goes, with a row or still pending: its children lose their leader
    /// (`setParentWindow(nullptr)` on `unmapped`, :355) and become regular windows, those with a row are named, and the active row is
    /// worked out again.
    fn free_children(&mut self, gone: &str, out: &mut Vec<Change>) {
        let mut freed = Vec::new();
        for c in self.windows.iter_mut().chain(self.pending.values_mut()).filter(|c| c.parent.as_deref() == Some(gone)) {
            c.parent = None;
            freed.push(c.uuid.clone());
        }
        for c in &freed {
            self.stamp_new_row(c);
        }
        for c in freed {
            if self.window(&c).is_some() {
                out.push(Change::WindowChanged(c, vec![Role::SkipTaskbar]));
            }
        }
        self.refresh_active(out);
    }

    fn add_window(&mut self, w: Window, now_ms: u64, out: &mut Vec<Change>) {
        let uuid = w.uuid.clone();
        let active = w.flag(state::ACTIVE);
        let leader = w.parent.clone();
        let demanding = w.flag(state::DEMANDS_ATTENTION);
        self.windows.push(w);
        if active {
            self.stamp(&uuid, now_ms);
        }
        out.push(Change::WindowAdded(uuid));
        if let (Some(l), true) = (leader, demanding)
            && self.window(&l).is_some()
        {
            out.push(Change::WindowChanged(l, vec![Role::IsDemandingAttention]));
        }
        self.refresh_active(out);
    }

    fn remove_window(&mut self, index: usize, out: &mut Vec<Change>) {
        let gone = self.windows.remove(index);
        let uuid = gone.uuid.clone();
        out.push(Change::WindowRemoved(uuid.clone()));
        // a transient that demanded attention no longer does so for its leader (:540-560)
        if let Some(leader) = gone.parent.as_ref()
            && gone.flag(state::DEMANDS_ATTENTION)
            && self.window(leader).is_some()
        {
            out.push(Change::WindowChanged(leader.clone(), vec![Role::IsDemandingAttention]));
        }
        self.free_children(&uuid, out);
    }

    fn set_parent(&mut self, uuid: &str, new: Option<String>, in_model: bool, out: &mut Vec<Change>) {
        let Some(old) = self.slot(uuid).map(|w| w.parent.clone()) else { return };
        if old == new {
            return;
        }
        let demanding = self.slot(uuid).is_some_and(|w| w.flag(state::DEMANDS_ATTENTION));
        if let Some(w) = self.slot(uuid) {
            w.parent = new.clone();
        }
        if new.is_none() {
            self.stamp_new_row(uuid);
        }
        // a window that is still pending has no row to name
        if in_model {
            // :691-717: the demand of a transient moves from the old leader to the new one; the window itself changes SkipTaskbar
            if demanding {
                for l in [old.as_ref(), new.as_ref()].into_iter().flatten() {
                    if self.window(l).is_some() {
                        out.push(Change::WindowChanged(l.clone(), vec![Role::IsDemandingAttention]));
                    }
                }
            }
            out.push(Change::WindowChanged(uuid.to_string(), vec![Role::SkipTaskbar]));
        }
        // its link counts all the same: `leader_of` walks through the pending windows too
        self.refresh_active(out);
    }

    fn set_state(&mut self, uuid: &str, flags: u32, now_ms: u64, in_model: bool, out: &mut Vec<Change>) {
        let Some(w) = self.slot(uuid) else { return };
        let diff = w.state ^ flags;
        w.state = flags;
        let parent = w.parent.clone();
        if !in_model || diff == 0 {
            return;
        }
        let mut roles: Vec<Role> = Vec::new();
        let table = [
            (state::MINIMIZED, Role::IsMinimized),
            (state::MAXIMIZED, Role::IsMaximized),
            (state::FULLSCREEN, Role::IsFullScreen),
            (state::KEEP_ABOVE, Role::IsKeepAbove),
            (state::KEEP_BELOW, Role::IsKeepBelow),
            (state::CLOSEABLE, Role::IsClosable),
            (state::MINIMIZABLE, Role::IsMinimizable),
            (state::MAXIMIZABLE, Role::IsMaximizable),
            (state::FULLSCREENABLE, Role::IsFullScreenable),
            (state::SKIPTASKBAR, Role::SkipTaskbar),
            (state::MOVABLE, Role::IsMovable),
            (state::RESIZABLE, Role::IsResizable),
            (state::VIRTUAL_DESKTOP_CHANGEABLE, Role::IsVirtualDesktopsChangeable),
            (state::SKIPSWITCHER, Role::SkipSwitcher),
            (state::CAN_SET_NO_BORDER, Role::CanSetNoBorder),
            (state::NO_BORDER, Role::HasNoBorder),
            (state::EXCLUDE_FROM_CAPTURE, Role::IsExcludedFromCapture),
        ];
        for (bit, role) in table {
            if diff & bit != 0 {
                roles.push(role);
            }
        }
        // demands attention: a transient reports to its leader, a regular window to itself (:772-786)
        if diff & state::DEMANDS_ATTENTION != 0 {
            match parent.filter(|p| self.window(p).is_some()) {
                Some(leader) => out.push(Change::WindowChanged(leader, vec![Role::IsDemandingAttention])),
                None => roles.push(Role::IsDemandingAttention),
            }
        }
        if !roles.is_empty() {
            out.push(Change::WindowChanged(uuid.to_string(), roles));
        }
        // the active window (:604-640)
        if diff & state::ACTIVE != 0 {
            if flags & state::ACTIVE != 0 {
                self.stamp(uuid, now_ms);
            }
            self.refresh_active(out);
        }
    }

    fn desktop_event(&mut self, e: DesktopEvent, out: &mut Vec<Change>) {
        let d = &mut self.desktops;
        match e {
            DesktopEvent::Created { id, position } => {
                if d.list.iter().any(|x| x.id == id) {
                    return;
                }
                let at = (position as usize).min(d.list.len());
                d.list.insert(at, Desktop { id, name: String::new(), position });
                out.push(Change::Desktops);
            }
            DesktopEvent::Removed { id } => {
                d.list.retain(|x| x.id != id);
                d.by_output.retain(|_, v| *v != id);
                out.push(Change::Desktops);
                if d.current.as_deref() == Some(id.as_str()) {
                    d.current = None;
                    out.push(Change::CurrentDesktop { output: None });
                }
            }
            DesktopEvent::Rows(r) => {
                d.rows = r;
                out.push(Change::Desktops);
            }
            DesktopEvent::Done => {
                // :369-380: sort by the reported position when the list is not in position order
                if d.list.iter().enumerate().any(|(i, x)| x.position as usize != i) {
                    d.list.sort_by_key(|x| x.position);
                    out.push(Change::Desktops);
                }
            }
            DesktopEvent::Name { id, name } => {
                if let Some(x) = d.list.iter_mut().find(|x| x.id == id) {
                    x.name = name;
                    out.push(Change::Desktops);
                }
            }
            DesktopEvent::Position { id, position } => {
                if let Some(x) = d.list.iter_mut().find(|x| x.id == id) {
                    x.position = position;
                }
            }
            DesktopEvent::Activated { id } => {
                d.current = Some(id);
                out.push(Change::CurrentDesktop { output: None });
            }
            // the library connects only `activated` (virtualdesktopinfo.cpp:318)
            DesktopEvent::Deactivated { .. } => {}
            DesktopEvent::OutputEntered { id, output } => {
                d.by_output.insert(output.clone(), id);
                out.push(Change::CurrentDesktop { output: Some(output) });
            }
        }
    }

    fn startup_event(&mut self, e: StartupEvent, now_ms: u64, out: &mut Vec<Change>) {
        match e {
            StartupEvent::New { seq } => self.anonymous_startups.push(seq),
            StartupEvent::AppId { seq, app_id } => {
                if let Some(i) = self.anonymous_startups.iter().position(|s| *s == seq) {
                    self.anonymous_startups.remove(i);
                    let deadline_ms = now_ms + self.startup_timeout_ms.unwrap_or(5000);
                    self.startups.push(Startup { seq, app_id, deadline_ms });
                    out.push(Change::StartupAdded(seq));
                }
            }
            StartupEvent::Finished { seq } | StartupEvent::TimedOut { seq } => {
                self.anonymous_startups.retain(|s| *s != seq);
                if let Some(i) = self.startups.iter().position(|s| s.seq == seq) {
                    self.startups.remove(i);
                    out.push(Change::StartupRemoved(seq));
                }
            }
        }
    }

    // ------------------------------------------------------------------------------------------------ dump

    /// The model as JSON, windows sorted by uuid (the bench compares it with KWin's `workspace.windowList()`).
    pub fn dump(&self, screens: &[Screen]) -> Value {
        let mut windows: Vec<&Window> = self.windows.iter().collect();
        windows.sort_by(|a, b| a.uuid.cmp(&b.uuid));
        let rows: Vec<Value> = windows
            .iter()
            .map(|w| {
                json!({
                    "uuid": w.uuid,
                    "title": w.title,
                    "app_id": w.app_id,
                    "resource_name": w.resource_name,
                    "pid": w.pid,
                    "state": w.state,
                    "active": self.is_active(&w.uuid),
                    "minimized": w.flag(state::MINIMIZED),
                    "maximized": w.flag(state::MAXIMIZED),
                    "fullscreen": w.flag(state::FULLSCREEN),
                    "keep_above": w.flag(state::KEEP_ABOVE),
                    "keep_below": w.flag(state::KEEP_BELOW),
                    "demands_attention": self.demands_attention(w),
                    "skip_taskbar": self.skip_taskbar(w),
                    "closeable": w.flag(state::CLOSEABLE),
                    "movable": w.flag(state::MOVABLE),
                    "resizable": w.flag(state::RESIZABLE),
                    "mapped": w.mapped,
                    "desktops": w.desktops,
                    "on_all_desktops": Model::on_all_desktops(w),
                    "activities": w.activities,
                    "geometry": [w.geometry.x, w.geometry.y, w.geometry.w, w.geometry.h],
                    "screen": self.screen_of(w, screens).map(|s| s.name.clone()),
                    "parent": w.parent,
                    "stacking": self.stacking_index(&w.uuid),
                })
            })
            .collect();
        let desktops: Vec<Value> = self.desktops.list.iter().map(|d| json!({"id": d.id, "name": d.name, "position": d.position})).collect();
        let by_output: BTreeMap<&String, &String> = self.desktops.by_output.iter().collect();
        json!({
            "windows": rows,
            "desktops": desktops,
            "current_desktop": self.desktops.current,
            "desktop_by_output": by_output,
            "rows": self.desktops.rows,
            "active": self.active,
            "stacking": self.stacking,
            "showing_desktop": self.show_desktop,
            "startups": self.startups.iter().map(|s| json!({"seq": s.seq, "app_id": s.app_id})).collect::<Vec<_>>(),
        })
    }
}

// ------------------------------------------------------------------------------------------------------ startup config

/// `klaunchrc` as `WaylandStartupTasksModel::loadConfig` reads it (:96-120): `[FeedbackStyle] TaskbarButton` (default true) and
/// `[TaskbarButtonSettings] Timeout` seconds (default 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupConfig {
    pub taskbar_button: bool,
    pub timeout_secs: u32,
}

impl Default for StartupConfig {
    fn default() -> StartupConfig {
        StartupConfig { taskbar_button: true, timeout_secs: 5 }
    }
}

impl StartupConfig {
    /// Parse the text of a kconfig INI file.
    pub fn parse(text: &str) -> StartupConfig {
        let mut cfg = StartupConfig::default();
        let mut group = "";
        for line in text.lines() {
            let line = line.trim();
            if let Some(g) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                group = g;
            } else if let Some((k, v)) = line.split_once('=') {
                match (group, k.trim()) {
                    ("FeedbackStyle", "TaskbarButton") => cfg.taskbar_button = matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"),
                    ("TaskbarButtonSettings", "Timeout") => {
                        if let Ok(n) = v.trim().parse() {
                            cfg.timeout_secs = n;
                        }
                    }
                    _ => {}
                }
            }
        }
        cfg
    }
}

// ------------------------------------------------------------------------------------------------------ presence feed

/// What the telegram item (step 2.2g-presence) needs from the window model: the answer of `chooseSlot()`
/// (`org.sky.panel.indicator main.qml:141-150`) over the rows of its own `TasksModel` (no desktop/activity filter, library defaults
/// otherwise: skip-taskbar windows are not rows).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    /// the chosen window: the first matching row; a later matching row replaces it only when the chosen one demands attention and
    /// the later one does not
    pub chosen: Option<String>,
    /// how many rows match (`> 1` = the original groups them under a group parent)
    pub matching: usize,
    pub demanding: bool,
    pub active: bool,
    pub minimized: bool,
    pub title: String,
    pub desktops: Vec<String>,
}

impl Presence {
    /// "Telegram is running": at least one matching window row.
    pub fn running(&self) -> bool {
        self.chosen.is_some()
    }
}

/// The Presence of the windows `matcher` accepts.
pub fn presence(model: &Model, screens: &[Screen], matcher: &dyn Fn(&Window) -> bool) -> Presence {
    let filter = Filter::default();
    let mut chosen: Option<&Window> = None;
    let mut matching = 0;
    for w in model.rows(&filter, screens).filter(|w| matcher(w)) {
        matching += 1;
        let demanding_chosen = chosen.is_some_and(|c| model.demands_attention(c));
        if chosen.is_none() || (demanding_chosen && !model.demands_attention(w)) {
            chosen = Some(w);
        }
    }
    match chosen {
        None => Presence::default(),
        Some(c) => Presence {
            chosen: Some(c.uuid.clone()),
            matching,
            demanding: model.demands_attention(c),
            active: model.is_active(&c.uuid),
            minimized: c.flag(state::MINIMIZED),
            title: c.title.clone(),
            desktops: c.desktops.clone(),
        },
    }
}

/// `telegram = /telegram/i.test(appId + " " + launcherUrl)` (indicator main.qml:170, TGM-002) on the part the window model has: the
/// app id. The launcher URL (derived from the desktop file by the dock's app-data lookup, step 3.2) is not available here; the live
/// class `org.telegram.desktop` already matches by the app id (R1-raw/telegram-window-info).
pub fn telegram_window(w: &Window) -> bool {
    w.app_id.to_ascii_lowercase().contains("telegram")
}

/// Tells a consumer when the Presence it watches changed. The consumer owns one watcher and calls [`PresenceWatcher::update`]
/// after every batch of [`Change`]s (`WindowsClient::add_observer`); the watcher forwards through `sink` only real changes
/// (the original re-chooses on every role change, but its consumers act on the chosen row, which is what changes).
pub struct PresenceWatcher {
    matcher: Box<dyn Fn(&Window) -> bool>,
    sink: Box<dyn FnMut(Presence)>,
    last: Option<Presence>,
}

impl PresenceWatcher {
    pub fn new(matcher: Box<dyn Fn(&Window) -> bool>, sink: Box<dyn FnMut(Presence)>) -> PresenceWatcher {
        PresenceWatcher { matcher, sink, last: None }
    }

    /// Recompute; call `sink` with the new value when it differs from the last one (the first call always reports).
    pub fn update(&mut self, model: &Model, screens: &[Screen]) {
        let now = presence(model, screens, &*self.matcher);
        if self.last.as_ref() != Some(&now) {
            self.last = Some(now.clone());
            (self.sink)(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(m: &mut Model, ev: Event) -> Vec<Change> {
        m.apply(ev, 1000)
    }

    fn win(m: &mut Model, uuid: &str, app: &str, flags: u32) -> Vec<Change> {
        let u = uuid.to_string();
        at(m, Event::Created { uuid: u.clone() });
        for e in [WindowEvent::AppId(app.into()), WindowEvent::Title(format!("{app} title")), WindowEvent::State(flags), WindowEvent::Geometry(Rect::new(10, 10, 100, 100)), WindowEvent::InitialState] {
            let c = at(m, Event::Window { uuid: u.clone(), event: e });
            if c.iter().any(|c| matches!(c, Change::WindowAdded(_))) {
                return c;
            }
        }
        vec![]
    }

    fn ev(m: &mut Model, uuid: &str, e: WindowEvent) -> Vec<Change> {
        at(m, Event::Window { uuid: uuid.into(), event: e })
    }

    fn screens() -> Vec<Screen> {
        vec![Screen { name: "Virtual-0".into(), rect: Rect::new(0, 0, 1440, 900) }, Screen { name: "Virtual-1".into(), rect: Rect::new(1440, 0, 1440, 900) }]
    }

    #[test]
    fn a_title_is_bounded_and_a_reset_keeps_the_startup_timeout() {
        assert_eq!(bounded_title("Документ".into()), "Документ");
        let long = bounded_title("ж".repeat(5000));
        assert_eq!((long.chars().count(), long.ends_with('…')), (TITLE_MAX + 1, true));
        let mut m = Model::new();
        m.set_startup_timeout_ms(12_000);
        let row = |m: &mut Model, seq: u32| {
            at(m, Event::Startup(StartupEvent::New { seq }));
            at(m, Event::Startup(StartupEvent::AppId { seq, app_id: "foot".into() }));
        };
        row(&mut m, 1);
        assert_eq!(at(&mut m, Event::Reset), vec![Change::Reset]);
        assert!(m.startups().is_empty(), "the rows of the connection that went away are dropped");
        row(&mut m, 2);
        assert_eq!(m.next_startup_deadline(), Some(13_000), "now_ms 1000 + the timeout set before the reset, not the 5 s default");
    }

    #[test]
    fn rect_matches_qrect() {
        let r = Rect::new(10, 10, 100, 100);
        assert_eq!(r.center(), (59, 59));
        assert_eq!(Rect::new(0, 0, 1440, 900).center(), (719, 449));
        assert_eq!(Rect::new(-101, -51, 100, 50).center(), (-51, -26)); // C++ division truncates toward zero: (-101 + -2) / 2 = -51
        assert!(r.contains((109, 109)) && !r.contains((110, 109)));
    }

    #[test]
    fn screen_by_centre_then_by_nearest_corner() {
        let s = screens();
        assert_eq!(screen_of_point((100, 100), &s).map(|x| x.name.as_str()), Some("Virtual-0"));
        assert_eq!(screen_of_point((1440, 100), &s).map(|x| x.name.as_str()), Some("Virtual-1"));
        // outside every screen: the nearest corner decides
        assert_eq!(screen_of_point((3000, 100), &s).map(|x| x.name.as_str()), Some("Virtual-1"));
        assert_eq!(screen_of_point((-200, 450), &s).map(|x| x.name.as_str()), Some("Virtual-0"));
        // the null point has no screen (tasktools.cpp:524)
        assert_eq!(screen_of_point((0, 0), &s), None);
    }

    #[test]
    fn a_window_enters_at_initial_state_and_leaves_at_unmapped() {
        let mut m = Model::new();
        at(&mut m, Event::Created { uuid: "{a}".into() });
        assert!(ev(&mut m, "{a}", WindowEvent::Title("x".into())).is_empty());
        assert!(m.windows().is_empty(), "no row before initial_state");
        let c = ev(&mut m, "{a}", WindowEvent::InitialState);
        assert_eq!(c, vec![Change::WindowAdded("{a}".into())]);
        assert_eq!(m.window("{a}").map(|w| w.title.as_str()), Some("x"));
        let c = ev(&mut m, "{a}", WindowEvent::Title("y".into()));
        assert_eq!(c, vec![Change::WindowChanged("{a}".into(), vec![Role::Title])]);
        assert_eq!(ev(&mut m, "{a}", WindowEvent::Unmapped), vec![Change::WindowRemoved("{a}".into())]);
        assert!(m.windows().is_empty());
        // events of a window that is gone are dropped
        assert!(ev(&mut m, "{a}", WindowEvent::Title("z".into())).is_empty());
    }

    #[test]
    fn unmapped_before_initial_state_never_becomes_a_row() {
        let mut m = Model::new();
        at(&mut m, Event::Created { uuid: "{a}".into() });
        ev(&mut m, "{a}", WindowEvent::Unmapped);
        assert!(ev(&mut m, "{a}", WindowEvent::InitialState).is_empty());
        assert!(m.windows().is_empty());
    }

    #[test]
    fn a_popup_of_plasmashell_is_told_by_its_app_id_and_no_taskbar_entry() {
        let mut m = Model::new();
        assert!(!m.shell_popup_active(), "no active window");
        win(&mut m, "{launcher}", SHELL_APP_ID, state::SKIPTASKBAR);
        win(&mut m, "{config}", SHELL_APP_ID, 0);
        win(&mut m, "{tool}", "foot", state::SKIPTASKBAR);
        ev(&mut m, "{launcher}", WindowEvent::State(state::SKIPTASKBAR | state::ACTIVE));
        assert!(m.shell_popup_active());
        ev(&mut m, "{config}", WindowEvent::State(state::ACTIVE));
        assert!(!m.shell_popup_active(), "plasmashell's settings window has a taskbar entry");
        ev(&mut m, "{tool}", WindowEvent::State(state::SKIPTASKBAR | state::ACTIVE));
        assert!(!m.shell_popup_active(), "another program's window without a taskbar entry");
    }

    #[test]
    fn a_closed_menu_returns_to_the_window_used_last_that_is_in_sight() {
        let mut m = Model::new();
        let sc = [Screen { name: "A".into(), rect: Rect::new(0, 0, 100, 100) }];
        assert_eq!(m.last_used(&sc), None, "no window");
        for (at, id) in ["{old}", "{mid}", "{new}"].into_iter().enumerate() {
            win(&mut m, id, "foot", 0);
            m.apply(Event::Window { uuid: id.into(), event: WindowEvent::State(state::ACTIVE) }, 1000 + at as u64);
            m.apply(Event::Window { uuid: id.into(), event: WindowEvent::State(0) }, 1000 + at as u64);
        }
        win(&mut m, "{never}", "foot", 0);
        assert_eq!(m.last_used(&sc), Some("{new}"));
        // minimized while the menu was open; a popup of plasmashell used later is not a place to return to
        ev(&mut m, "{new}", WindowEvent::State(state::MINIMIZED));
        win(&mut m, "{launcher}", SHELL_APP_ID, state::SKIPTASKBAR);
        m.apply(Event::Window { uuid: "{launcher}".into(), event: WindowEvent::State(state::SKIPTASKBAR | state::ACTIVE) }, 2000);
        assert_eq!(m.last_used(&sc), Some("{mid}"));
    }

    /// The person was in `uuid` at `now_ms`: it gains the mark and loses it again (a menu of the panel took the keyboard).
    fn used_at(m: &mut Model, uuid: &str, now_ms: u64) {
        for flags in [state::ACTIVE, 0] {
            m.apply(Event::Window { uuid: uuid.into(), event: WindowEvent::State(flags) }, now_ms);
        }
    }

    fn last_activated(m: &Model, uuid: &str) -> Option<u64> {
        m.window(uuid).and_then(|w| w.last_activated)
    }

    #[test]
    fn a_dialog_that_outlives_its_window_is_the_window_used_last() {
        let sc = screens();
        let mut m = lead_and_dialog();
        win(&mut m, "{other}", "foot", 0);
        used_at(&mut m, "{other}", 500);
        used_at(&mut m, "{dlg}", 1000);
        assert_eq!((m.last_used(&sc), last_activated(&m, "{dlg}")), (Some("{lead}"), None), "while the leader lives the time is the leader's");
        ev(&mut m, "{lead}", WindowEvent::Unmapped);
        assert_eq!((m.last_used(&sc), last_activated(&m, "{dlg}")), (Some("{dlg}"), Some(1000)));
    }

    #[test]
    fn a_window_that_becomes_a_row_brings_the_time_of_its_own_part() {
        let sc = screens();
        // the link is cut while the leader lives: the leader was used after the dialog and stays the window used last
        let mut m = lead_and_dialog();
        used_at(&mut m, "{dlg}", 1000);
        used_at(&mut m, "{lead}", 2000);
        ev(&mut m, "{dlg}", WindowEvent::Parent(None));
        assert_eq!((m.last_used(&sc), last_activated(&m, "{dlg}")), (Some("{lead}"), Some(1000)));
        // two dialogs of one leader: the one the person was in, not the one opened later
        let mut m = lead_and_dialog();
        win(&mut m, "{later}", "kate", 0);
        ev(&mut m, "{later}", WindowEvent::Parent(Some("{lead}".into())));
        used_at(&mut m, "{dlg}", 1000);
        ev(&mut m, "{lead}", WindowEvent::Unmapped);
        assert_eq!((m.last_used(&sc), last_activated(&m, "{later}")), (Some("{dlg}"), None));
        // a dialog of the dialog: the time goes to the row, the window at the end of the chain that is left
        let mut m = lead_and_dialog();
        win(&mut m, "{sub}", "kate", 0);
        ev(&mut m, "{sub}", WindowEvent::Parent(Some("{dlg}".into())));
        used_at(&mut m, "{sub}", 1000);
        ev(&mut m, "{lead}", WindowEvent::Unmapped);
        assert_eq!((m.last_used(&sc), last_activated(&m, "{dlg}"), last_activated(&m, "{sub}")), (Some("{dlg}"), Some(1000), None));
    }

    #[test]
    fn active_window_follows_the_leader_chain_and_the_sticky_rule() {
        let mut m = Model::new();
        win(&mut m, "{lead}", "kate", 0);
        win(&mut m, "{dlg}", "kate", 0);
        ev(&mut m, "{dlg}", WindowEvent::Parent(Some("{lead}".into())));
        // the dialog gets active: the leader is the active row
        let c = ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        assert_eq!(c, vec![Change::WindowChanged("{lead}".into(), vec![Role::IsActive])]);
        assert!(m.is_active("{lead}") && !m.is_active("{dlg}"));
        assert_eq!(m.window("{lead}").and_then(|w| w.last_activated), Some(1000));
        // a second window gains the mark before the first one loses it: no None in between and none after
        win(&mut m, "{b}", "foot", 0);
        ev(&mut m, "{b}", WindowEvent::State(state::ACTIVE));
        assert!(m.is_active("{b}"));
        ev(&mut m, "{dlg}", WindowEvent::State(0));
        assert!(m.is_active("{b}"), "the old window's deactivation must not clear the new active one");
        ev(&mut m, "{b}", WindowEvent::State(0));
        assert_eq!(m.active_window(), None);
    }

    /// The change that names `uuid` as the row whose `IsActive` is to be read again.
    fn active_changed(uuid: &str) -> Change {
        Change::WindowChanged(uuid.into(), vec![Role::IsActive])
    }

    /// `{lead}` and its dialog `{dlg}`, neither of them active.
    fn lead_and_dialog() -> Model {
        let mut m = Model::new();
        win(&mut m, "{lead}", "kate", 0);
        win(&mut m, "{dlg}", "kate", 0);
        ev(&mut m, "{dlg}", WindowEvent::Parent(Some("{lead}".into())));
        m
    }

    #[test]
    fn an_active_dialog_that_outlives_its_window_is_the_active_row() {
        let mut m = lead_and_dialog();
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        let c = ev(&mut m, "{lead}", WindowEvent::Unmapped);
        assert_eq!(m.active_window(), Some("{dlg}"), "the dialog still has its mark and KWin says nothing more");
        assert_eq!(c, vec![Change::WindowRemoved("{lead}".into()), Change::WindowChanged("{dlg}".into(), vec![Role::SkipTaskbar]), active_changed("{dlg}")]);
        assert_eq!(ev(&mut m, "{dlg}", WindowEvent::State(0)), vec![active_changed("{dlg}")]);
        assert_eq!(m.active_window(), None);
    }

    #[test]
    fn a_leader_that_goes_before_its_initial_state_frees_its_dialog() {
        let mut m = Model::new();
        at(&mut m, Event::Created { uuid: "{mid}".into() });
        at(&mut m, Event::Created { uuid: "{late}".into() });
        ev(&mut m, "{late}", WindowEvent::Parent(Some("{mid}".into())));
        win(&mut m, "{dlg}", "kate", 0);
        ev(&mut m, "{dlg}", WindowEvent::Parent(Some("{mid}".into())));
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        assert_eq!(m.active_window(), Some("{mid}"), "the leader has no row yet");
        let c = ev(&mut m, "{mid}", WindowEvent::Unmapped);
        assert_eq!(c, vec![Change::WindowChanged("{dlg}".into(), vec![Role::SkipTaskbar]), active_changed("{dlg}")], "only what has a row is named");
        assert_eq!(m.window("{dlg}").and_then(|w| w.parent.clone()), None);
        assert_eq!((m.active_window(), m.last_used(&screens())), (Some("{dlg}"), Some("{dlg}")));
        // the child that was pending too comes as a regular window
        ev(&mut m, "{late}", WindowEvent::InitialState);
        assert_eq!(m.window("{late}").map(|w| w.parent.clone()), Some(None));
    }

    #[test]
    fn an_active_window_that_loses_its_leader_is_the_active_row_itself() {
        let mut m = lead_and_dialog();
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        let c = ev(&mut m, "{dlg}", WindowEvent::Parent(None));
        assert_eq!(m.active_window(), Some("{dlg}"));
        assert_eq!(c, vec![Change::WindowChanged("{dlg}".into(), vec![Role::SkipTaskbar]), active_changed("{dlg}")]);
        ev(&mut m, "{dlg}", WindowEvent::State(0));
        assert_eq!(m.active_window(), None, "the old leader does not stay active");
    }

    #[test]
    fn an_active_window_that_gets_a_leader_hands_the_active_row_to_it() {
        let mut m = Model::new();
        win(&mut m, "{lead}", "kate", 0);
        win(&mut m, "{w}", "kate", 0);
        ev(&mut m, "{w}", WindowEvent::State(state::ACTIVE));
        let c = ev(&mut m, "{w}", WindowEvent::Parent(Some("{lead}".into())));
        assert_eq!(m.active_window(), Some("{lead}"));
        assert_eq!(c, vec![Change::WindowChanged("{w}".into(), vec![Role::SkipTaskbar]), active_changed("{lead}")]);
        ev(&mut m, "{w}", WindowEvent::State(0));
        assert_eq!(m.active_window(), None);
    }

    #[test]
    fn a_link_of_a_window_that_is_still_pending_moves_the_active_row() {
        let mut m = Model::new();
        win(&mut m, "{lead}", "kate", 0);
        at(&mut m, Event::Created { uuid: "{mid}".into() });
        win(&mut m, "{dlg}", "kate", state::ACTIVE);
        ev(&mut m, "{dlg}", WindowEvent::Parent(Some("{mid}".into())));
        assert_eq!(m.active_window(), Some("{mid}"), "the leader has no row yet");
        // `{mid}` has no row, so nothing but the active row is named
        assert_eq!(ev(&mut m, "{mid}", WindowEvent::Parent(Some("{lead}".into()))), vec![active_changed("{lead}")]);
        assert_eq!(m.active_window(), Some("{lead}"));
        assert_eq!(ev(&mut m, "{mid}", WindowEvent::InitialState), vec![Change::WindowAdded("{mid}".into())], "the row is active already");
        assert!(m.is_active("{lead}"));
    }

    #[test]
    fn the_active_mark_goes_from_a_dialog_to_its_window_in_either_order() {
        // the gain first: two marks for a moment, one row all along
        let mut m = lead_and_dialog();
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        assert!(ev(&mut m, "{lead}", WindowEvent::State(state::ACTIVE)).is_empty());
        assert!(ev(&mut m, "{dlg}", WindowEvent::State(0)).is_empty());
        assert!(m.is_active("{lead}"));
        // the loss first
        let mut m = lead_and_dialog();
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        assert_eq!(ev(&mut m, "{dlg}", WindowEvent::State(0)), vec![active_changed("{lead}")]);
        assert_eq!(m.active_window(), None);
        assert_eq!(ev(&mut m, "{lead}", WindowEvent::State(state::ACTIVE)), vec![active_changed("{lead}")]);
        assert!(m.is_active("{lead}"));
    }

    #[test]
    fn the_active_mark_goes_from_a_window_to_its_dialog_in_either_order() {
        let mut m = lead_and_dialog();
        ev(&mut m, "{lead}", WindowEvent::State(state::ACTIVE));
        assert!(ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE)).is_empty());
        assert!(ev(&mut m, "{lead}", WindowEvent::State(0)).is_empty());
        assert!(m.is_active("{lead}"));
        let mut m = lead_and_dialog();
        ev(&mut m, "{lead}", WindowEvent::State(state::ACTIVE));
        ev(&mut m, "{lead}", WindowEvent::State(0));
        assert_eq!(m.active_window(), None);
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        assert!(m.is_active("{lead}"));
    }

    #[test]
    fn the_active_mark_goes_between_two_windows_in_either_order() {
        for gain_first in [true, false] {
            let mut m = Model::new();
            win(&mut m, "{a}", "foot", state::ACTIVE);
            win(&mut m, "{b}", "kate", 0);
            let (gain, loss) = (("{b}", state::ACTIVE), ("{a}", 0));
            for (uuid, flags) in if gain_first { [gain, loss] } else { [loss, gain] } {
                ev(&mut m, uuid, WindowEvent::State(flags));
            }
            assert_eq!(m.active_window(), Some("{b}"), "gain first: {gain_first}");
            // the window marked last closes while the other one still has its mark: that one is the active row
            ev(&mut m, "{a}", WindowEvent::State(state::ACTIVE));
            ev(&mut m, "{a}", WindowEvent::Unmapped);
            assert_eq!(m.active_window(), Some("{b}"), "gain first: {gain_first}");
        }
    }

    #[test]
    fn an_active_dialog_that_closes_leaves_its_window_inactive_until_kwin_marks_it() {
        let mut m = lead_and_dialog();
        ev(&mut m, "{dlg}", WindowEvent::State(state::ACTIVE));
        assert_eq!(ev(&mut m, "{dlg}", WindowEvent::Unmapped), vec![Change::WindowRemoved("{dlg}".into()), active_changed("{lead}")]);
        // never painted: KWin sends the window's mark 21-41 µs later in the same batch, applied whole before a draw (r3b-bench-xdialog)
        assert_eq!(m.active_window(), None);
        ev(&mut m, "{lead}", WindowEvent::State(state::ACTIVE));
        assert!(m.is_active("{lead}"));
    }

    #[test]
    fn transients_skip_the_taskbar_and_report_attention_to_the_leader() {
        let mut m = Model::new();
        win(&mut m, "{lead}", "kate", 0);
        win(&mut m, "{dlg}", "kate", 0);
        let c = ev(&mut m, "{dlg}", WindowEvent::Parent(Some("{lead}".into())));
        assert_eq!(c, vec![Change::WindowChanged("{dlg}".into(), vec![Role::SkipTaskbar])]);
        assert!(m.skip_taskbar(m.window("{dlg}").unwrap_or(&Window::default())));
        let c = ev(&mut m, "{dlg}", WindowEvent::State(state::DEMANDS_ATTENTION));
        assert_eq!(c, vec![Change::WindowChanged("{lead}".into(), vec![Role::IsDemandingAttention])]);
        assert!(m.demands_attention(m.window("{lead}").unwrap_or(&Window::default())));
        // the dialog closes: the leader stops demanding, the dialog row goes
        let c = ev(&mut m, "{dlg}", WindowEvent::Unmapped);
        assert_eq!(c, vec![Change::WindowRemoved("{dlg}".into()), Change::WindowChanged("{lead}".into(), vec![Role::IsDemandingAttention])]);
        assert!(!m.demands_attention(m.window("{lead}").unwrap_or(&Window::default())));
    }

    #[test]
    fn a_leader_that_closes_turns_its_children_into_regular_windows() {
        let mut m = Model::new();
        win(&mut m, "{lead}", "kate", 0);
        win(&mut m, "{dlg}", "kate", 0);
        ev(&mut m, "{dlg}", WindowEvent::Parent(Some("{lead}".into())));
        let c = ev(&mut m, "{lead}", WindowEvent::Unmapped);
        assert_eq!(c, vec![Change::WindowRemoved("{lead}".into()), Change::WindowChanged("{dlg}".into(), vec![Role::SkipTaskbar])]);
        assert_eq!(m.window("{dlg}").and_then(|w| w.parent.clone()), None);
    }

    #[test]
    fn state_diffs_name_the_roles() {
        let mut m = Model::new();
        win(&mut m, "{a}", "foot", state::CLOSEABLE | state::MOVABLE);
        let c = ev(&mut m, "{a}", WindowEvent::State(state::CLOSEABLE | state::MOVABLE | state::MINIMIZED | state::KEEP_ABOVE));
        assert_eq!(c, vec![Change::WindowChanged("{a}".into(), vec![Role::IsMinimized, Role::IsKeepAbove])]);
        assert!(ev(&mut m, "{a}", WindowEvent::State(state::CLOSEABLE | state::MOVABLE | state::MINIMIZED | state::KEEP_ABOVE)).is_empty());
        let c = ev(&mut m, "{a}", WindowEvent::State(state::DEMANDS_ATTENTION | state::CLOSEABLE | state::MOVABLE | state::MINIMIZED | state::KEEP_ABOVE));
        assert_eq!(c, vec![Change::WindowChanged("{a}".into(), vec![Role::IsDemandingAttention])]);
    }

    #[test]
    fn desktops_of_a_window() {
        let mut m = Model::new();
        win(&mut m, "{a}", "foot", 0);
        assert!(Model::on_all_desktops(m.window("{a}").unwrap_or(&Window::default())));
        let c = ev(&mut m, "{a}", WindowEvent::DesktopEntered("d2".into()));
        assert_eq!(c, vec![Change::WindowChanged("{a}".into(), vec![Role::VirtualDesktops, Role::IsOnAllVirtualDesktops])]);
        assert!(!Model::on_all_desktops(m.window("{a}").unwrap_or(&Window::default())));
        let c = ev(&mut m, "{a}", WindowEvent::DesktopLeft("d2".into()));
        assert_eq!(c, vec![Change::WindowChanged("{a}".into(), vec![Role::VirtualDesktops, Role::IsOnAllVirtualDesktops])]);
    }

    fn desktops3(m: &mut Model) {
        // announced out of order, as the library tolerates: the sort happens at `done`
        for (id, pos) in [("d3", 2), ("d1", 0), ("d2", 1)] {
            at(m, Event::Desktop(DesktopEvent::Created { id: id.into(), position: pos }));
        }
        at(m, Event::Desktop(DesktopEvent::Done));
    }

    #[test]
    fn desktops_are_sorted_at_done_and_count_per_output() {
        let mut m = Model::new();
        desktops3(&mut m);
        assert_eq!(m.desktops.ids(), vec!["d1", "d2", "d3"]);
        assert_eq!(m.desktops.number_of("d3"), Some(3));
        at(&mut m, Event::Desktop(DesktopEvent::Name { id: "d2".into(), name: "Desktop 2".into() }));
        at(&mut m, Event::Desktop(DesktopEvent::Activated { id: "d1".into() }));
        let c = at(&mut m, Event::Desktop(DesktopEvent::OutputEntered { id: "d3".into(), output: "Virtual-1".into() }));
        assert_eq!(c, vec![Change::CurrentDesktop { output: Some("Virtual-1".into()) }]);
        assert_eq!(m.desktops.current_for("Virtual-1"), Some("d3"));
        assert_eq!(m.desktops.current_for("Virtual-0"), Some("d1"), "an output without its own entry falls back to the global current");
        let c = at(&mut m, Event::Desktop(DesktopEvent::Removed { id: "d1".into() }));
        assert_eq!(c, vec![Change::Desktops, Change::CurrentDesktop { output: None }]);
        assert_eq!(m.desktops.current, None);
    }

    #[test]
    fn strip_facts_follow_the_tasks_model_rows_and_the_current_desktop() {
        let mut m = Model::new();
        let sc = screens();
        assert_eq!(m.strip_facts(&sc), (0, vec![], vec![], None), "no desktops yet: no cells");
        desktops3(&mut m);
        at(&mut m, Event::Desktop(DesktopEvent::Activated { id: "d2".into() }));
        win(&mut m, "{a}", "foot", 0);
        ev(&mut m, "{a}", WindowEvent::DesktopEntered("d1".into()));
        win(&mut m, "{b}", "kate", state::DEMANDS_ATTENTION);
        ev(&mut m, "{b}", WindowEvent::DesktopEntered("d3".into()));
        win(&mut m, "{c}", "hidden", state::SKIPSWITCHER);
        ev(&mut m, "{c}", WindowEvent::DesktopEntered("d2".into()));
        win(&mut m, "{d}", "everywhere", 0); // on all desktops: `VirtualDesktops` is empty, occupies none (the QML loops over the list)
        let (count, occupied, urgent, current) = m.strip_facts(&sc);
        assert_eq!((count, current), (3, Some(2)));
        assert_eq!(occupied, vec![true, false, true], "a window outside the window switcher does not occupy d2");
        assert_eq!(urgent, vec![false, false, true]);
        // Telegram under the owner's rule: no task-bar button, still a window of its desktop
        win(&mut m, "{t}", "org.telegram.desktop", state::SKIPTASKBAR | state::DEMANDS_ATTENTION);
        ev(&mut m, "{t}", WindowEvent::DesktopEntered("d2".into()));
        let (_, occupied, urgent, _) = m.strip_facts(&sc);
        assert_eq!((occupied, urgent), (vec![true, true, true], vec![false, true, true]));
    }

    #[test]
    fn filters_port_accepts_row() {
        let mut m = Model::new();
        let sc = screens();
        win(&mut m, "{a}", "foot", 0); // centre (59, 59): Virtual-0
        win(&mut m, "{b}", "foot", state::SKIPTASKBAR);
        win(&mut m, "{c}", "foot", 0);
        ev(&mut m, "{c}", WindowEvent::Geometry(Rect::new(1500, 50, 200, 200))); // Virtual-1
        ev(&mut m, "{c}", WindowEvent::DesktopEntered("d2".into()));
        let uuids = |f: &Filter| m.rows(f, &sc).map(|w| w.uuid.clone()).collect::<Vec<_>>();
        assert_eq!(uuids(&Filter::default()), vec!["{a}", "{c}"], "skip-taskbar windows are not rows");
        assert_eq!(uuids(&Filter { skip_taskbar: false, ..Filter::default() }), vec!["{a}", "{b}", "{c}"]);
        // the dock's copy panel: filterByScreen with the geometry of its own output
        assert_eq!(uuids(&Filter { by_screen: Some(sc[1].rect), ..Filter::default() }), vec!["{c}"]);
        assert_eq!(uuids(&Filter { by_screen: Some(sc[0].rect), ..Filter::default() }), vec!["{a}"]);
        // virtual desktop: a window on d2 only
        assert_eq!(uuids(&Filter { by_virtual_desktop: Some("d1".into()), ..Filter::default() }), vec!["{a}"]);
        // demanding attention skips the filter
        ev(&mut m, "{c}", WindowEvent::State(state::DEMANDS_ATTENTION));
        let uuids = |f: &Filter| m.rows(f, &sc).map(|w| w.uuid.clone()).collect::<Vec<_>>();
        assert_eq!(uuids(&Filter { by_virtual_desktop: Some("d1".into()), ..Filter::default() }), vec!["{a}", "{c}"]);
        // activity: only when one is set, and a window on every activity or on none passes
        ev(&mut m, "{a}", WindowEvent::ActivityEntered("act-x".into()));
        let f = Filter { by_activity: Some("act-y".into()), ..Filter::default() };
        assert_eq!(m.rows(&f, &sc).map(|w| w.uuid.clone()).collect::<Vec<_>>(), vec!["{c}"]);
        assert_eq!(m.rows(&Filter::default(), &sc).count(), 2, "no activity set: no activity filter (the dock QML never sets one)");
    }

    #[test]
    fn stacking_show_desktop_and_reset() {
        let mut m = Model::new();
        win(&mut m, "{a}", "foot", 0);
        win(&mut m, "{b}", "foot", 0);
        assert_eq!(at(&mut m, Event::Stacking(vec!["{b}".into(), "{a}".into()])), vec![Change::StackingOrder]);
        assert_eq!((m.stacking_index("{b}"), m.stacking_index("{a}"), m.stacking_index("{zzz}")), (0, 1, -1));
        assert_eq!(at(&mut m, Event::ShowDesktop(true)), vec![Change::ShowDesktop(true)]);
        assert!(at(&mut m, Event::ShowDesktop(true)).is_empty());
        assert_eq!(at(&mut m, Event::Reset), vec![Change::Reset]);
        assert!(m.windows().is_empty() && !m.showing_desktop());
    }

    #[test]
    fn startup_rows_need_an_app_id_and_go_on_finish_or_timeout() {
        let mut m = Model::new();
        assert!(at(&mut m, Event::Startup(StartupEvent::New { seq: 1 })).is_empty());
        assert_eq!(at(&mut m, Event::Startup(StartupEvent::AppId { seq: 1, app_id: "org.kde.kate".into() })), vec![Change::StartupAdded(1)]);
        at(&mut m, Event::Startup(StartupEvent::New { seq: 2 }));
        at(&mut m, Event::Startup(StartupEvent::AppId { seq: 2, app_id: "foot".into() }));
        assert_eq!(m.startups().len(), 2);
        assert_eq!(m.next_startup_deadline(), Some(6000), "now_ms 1000 + the 5 s default");
        assert_eq!(at(&mut m, Event::Startup(StartupEvent::Finished { seq: 1 })), vec![Change::StartupRemoved(1)]);
        assert_eq!(at(&mut m, Event::Startup(StartupEvent::TimedOut { seq: 2 })), vec![Change::StartupRemoved(2)]);
        // the 5 s timer of the host: a row without `finished` goes at its deadline
        at(&mut m, Event::Startup(StartupEvent::New { seq: 9 }));
        at(&mut m, Event::Startup(StartupEvent::AppId { seq: 9, app_id: "slow".into() }));
        assert!(m.expire_startups(5999).is_empty());
        assert_eq!(m.expire_startups(6000), vec![Change::StartupRemoved(9)]);
        // a finish for a row that never got an app id leaves nothing behind
        at(&mut m, Event::Startup(StartupEvent::New { seq: 3 }));
        assert!(at(&mut m, Event::Startup(StartupEvent::Finished { seq: 3 })).is_empty());
        assert!(at(&mut m, Event::Startup(StartupEvent::AppId { seq: 3, app_id: "late".into() })).is_empty());
    }

    #[test]
    fn klaunchrc_defaults_and_values() {
        assert_eq!(StartupConfig::parse(""), StartupConfig { taskbar_button: true, timeout_secs: 5 });
        let c = StartupConfig::parse("[FeedbackStyle]\nTaskbarButton=false\n\n[TaskbarButtonSettings]\nTimeout=12\n");
        assert_eq!(c, StartupConfig { taskbar_button: false, timeout_secs: 12 });
    }

    #[test]
    fn presence_follows_the_chooseslot_rule() {
        let mut m = Model::new();
        let sc = screens();
        assert_eq!(presence(&m, &sc, &telegram_window), Presence::default());
        win(&mut m, "{t1}", "org.telegram.desktop", state::CLOSEABLE);
        win(&mut m, "{x}", "foot", 0);
        let p = presence(&m, &sc, &telegram_window);
        assert_eq!((p.chosen.as_deref(), p.matching, p.running(), p.demanding), (Some("{t1}"), 1, true, false));
        // a second Telegram window: the first stays chosen while neither demands attention
        win(&mut m, "{t2}", "org.telegram.desktop", 0);
        assert_eq!(presence(&m, &sc, &telegram_window).chosen.as_deref(), Some("{t1}"));
        // the first one demands attention and the second does not: the second is chosen (main.qml:146)
        ev(&mut m, "{t1}", WindowEvent::State(state::DEMANDS_ATTENTION));
        let p = presence(&m, &sc, &telegram_window);
        assert_eq!((p.chosen.as_deref(), p.matching), (Some("{t2}"), 2));
        // skip-taskbar windows (Telegram in the tray) are not rows, hence no presence
        let mut m2 = Model::new();
        win(&mut m2, "{t}", "org.telegram.desktop", state::SKIPTASKBAR);
        assert!(!presence(&m2, &sc, &telegram_window).running());
    }

    #[test]
    fn the_watcher_reports_only_changes() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let got: Rc<RefCell<Vec<Presence>>> = Rc::default();
        let sink = got.clone();
        let mut w = PresenceWatcher::new(Box::new(telegram_window), Box::new(move |p| sink.borrow_mut().push(p)));
        let mut m = Model::new();
        let sc = screens();
        w.update(&m, &sc);
        w.update(&m, &sc);
        assert_eq!(got.borrow().len(), 1, "the first call reports the start state, the second nothing");
        win(&mut m, "{t}", "org.telegram.desktop", 0);
        w.update(&m, &sc);
        ev(&mut m, "{t}", WindowEvent::Title("other".into()));
        w.update(&m, &sc);
        ev(&mut m, "{t}", WindowEvent::Unmapped);
        w.update(&m, &sc);
        let g = got.borrow();
        assert_eq!(g.iter().map(Presence::running).collect::<Vec<_>>(), vec![false, true, true, false]);
    }

    #[test]
    fn dump_is_stable_and_names_the_screen() {
        let mut m = Model::new();
        win(&mut m, "{b}", "foot", state::ACTIVE);
        win(&mut m, "{a}", "kate", 0);
        let d = m.dump(&screens());
        let ids: Vec<&str> = d["windows"].as_array().map(|a| a.iter().filter_map(|w| w["uuid"].as_str()).collect()).unwrap_or_default();
        assert_eq!(ids, vec!["{a}", "{b}"]);
        assert_eq!(d["windows"][1]["screen"], "Virtual-0");
        assert_eq!(d["windows"][1]["active"], true);
        assert_eq!(d["active"], "{b}");
    }
}
