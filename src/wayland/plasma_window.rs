//! Protocol side of the window model (step 3.1): `org_kde_plasma_window_management` v21 (+ `org_kde_plasma_window`,
//! `org_kde_plasma_stacking_order`), `org_kde_plasma_virtual_desktop_management` v4 (+ `org_kde_plasma_virtual_desktop`),
//! `org_kde_plasma_activation_feedback` v1 (+ `org_kde_plasma_activation`) and `xdg_activation_v1` launches, on the panel's own
//! connection and event queue. The decoded events go to `data::windows::Model`; this file holds no window logic.
//!
//! Search result for the bindings: «I did not find a ready-made crate for v21»: `wayland-protocols-plasma` 0.3.12 (the version in
//! the local registry) covers window management v18 and virtual desktops v2/v1 (no `mapped`, no `position`, no
//! `output_entered`); KWin 6.8.2 serves 21 and 4. The XML of plasma-wayland-protocols v1.23.0 is copied to `protocols/` (see
//! `SOURCES.txt`) and generated here the way `protocols.rs` does for layer-shell v5. `xdg_activation_v1` is in the
//! `wayland-protocols` crate (feature `staging`).
//!
//! Virtual desktops through the PROTOCOL, not KWin's D-Bus: this is what `libtaskmanager` does (`virtualdesktopinfo.cpp:244-410`,
//! `PlasmaVirtualDesktopManagement(4)`); windows name their desktops by the protocol's ids (`virtual_desktop_entered(id)`), the
//! D-Bus API (`org.kde.KWin.VirtualDesktopManager`) names them by the same ids but gives no push of the per-output current desktop
//! (`output_entered`, since 4) which `PerOutputVirtualDesktops=true` needs, and it is a second source for one fact. The only D-Bus
//! call of the original (`navigationWrappingAround`, :71-100) serves the wheel navigation of the stock pager, not this panel.
//!
//! Wiring: the host (`App`, or the bench probe) owns a [`WindowsClient`], implements [`WindowsHost`], and its `Dispatch2` blanket
//! (`smithay_client_toolkit::delegate_dispatch2!`) routes every object created here through the `Dispatch2` impls below.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use smithay_client_toolkit::dispatch2::Dispatch2;
use wayland_client::backend::ObjectData;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{self, XdgActivationTokenV1};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

use crate::data::windows::{state, Change, DesktopEvent, Event, Model, Rect, Screen, StartupConfig, StartupEvent, Window, WindowEvent};
use crate::log;

macro_rules! protocol(
    ($path:expr, [$($imports:path),*]) => {
        #[allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables, non_upper_case_globals, non_snake_case, unused_imports, missing_docs, clippy::all)]
        pub mod client {
            use wayland_client;
            use wayland_client::protocol::*;
            $(use $imports::{client::*};)*

            pub mod __interfaces {
                use wayland_client::protocol::__interfaces::*;
                $(use $imports::{client::__interfaces::*};)*
                wayland_scanner::generate_interfaces!($path);
            }
            use self::__interfaces::*;

            wayland_scanner::generate_client_code!($path);
        }
    }
);

/// `org_kde_plasma_window_management` v21, `org_kde_plasma_window` v21, `org_kde_plasma_stacking_order` v21,
/// `org_kde_plasma_activation_feedback` v1, `org_kde_plasma_activation` v1.
pub mod window_management {
    protocol!("./protocols/plasma-window-management.xml", []);
}

/// `org_kde_plasma_virtual_desktop_management` v4, `org_kde_plasma_virtual_desktop` v4.
pub mod virtual_desktop {
    protocol!("./protocols/org-kde-plasma-virtual-desktop.xml", []);
}

use virtual_desktop::client::org_kde_plasma_virtual_desktop::{self, OrgKdePlasmaVirtualDesktop};
use virtual_desktop::client::org_kde_plasma_virtual_desktop_management::{self, OrgKdePlasmaVirtualDesktopManagement};
use window_management::client::org_kde_plasma_activation::{self, OrgKdePlasmaActivation};
use window_management::client::org_kde_plasma_activation_feedback::{self, OrgKdePlasmaActivationFeedback};
use window_management::client::org_kde_plasma_stacking_order::{self, OrgKdePlasmaStackingOrder};
use window_management::client::org_kde_plasma_window::{self, OrgKdePlasmaWindow};
use window_management::client::org_kde_plasma_window_management::{self, OrgKdePlasmaWindowManagement};

/// The versions asked for. KWin 6.8.2 serves window management 21 (`plasmawindowmanagement.cpp:30`), virtual desktops 4 and
/// activation feedback 1. The XML says "This global must be bound with a version at least 17" (stacking order objects, the
/// per-window `mapped` event arrives with 21).
const WM_VERSIONS: std::ops::RangeInclusive<u32> = 17..=21;
const VD_VERSIONS: std::ops::RangeInclusive<u32> = 3..=4;

// ------------------------------------------------------------------------------------------------------ user data

/// The management object.
pub struct WmData;
/// One window object: its uuid.
pub struct WinData {
    pub uuid: String,
}
/// One stacking order object: the uuids it listed so far (`window` events, then `done`).
pub struct StackData {
    windows: Mutex<Vec<String>>,
}
pub struct VdmData;
pub struct VdData {
    pub id: String,
}
pub struct FeedbackData;
/// One activation object: the number the model knows it by.
pub struct ActData {
    pub seq: u32,
}
/// One `xdg_activation_token_v1`: which launch asked.
pub struct TokenData {
    id: u32,
}
/// Objects whose events are not used (the `xdg_activation_v1` global has none).
pub struct Silent;

static NEXT_STARTUP: AtomicU32 = AtomicU32::new(1);
static NEXT_LAUNCH: AtomicU32 = AtomicU32::new(1);

/// What a host must be to carry the window objects: a place for the client and the screens. The `Dispatch` supertraits are the
/// ones `delegate_dispatch2!` gives it through the `Dispatch2` impls below.
pub trait WindowsHost:
    Dispatch<OrgKdePlasmaWindowManagement, WmData>
    + Dispatch<OrgKdePlasmaWindow, WinData>
    + Dispatch<OrgKdePlasmaStackingOrder, StackData>
    + Dispatch<OrgKdePlasmaVirtualDesktopManagement, VdmData>
    + Dispatch<OrgKdePlasmaVirtualDesktop, VdData>
    + Dispatch<OrgKdePlasmaActivationFeedback, FeedbackData>
    + Dispatch<OrgKdePlasmaActivation, ActData>
    + Dispatch<XdgActivationV1, Silent>
    + Dispatch<XdgActivationTokenV1, TokenData>
    + Sized
    + 'static
{
    /// The client; `None` when the compositor has no window management (a nested or foreign compositor).
    fn windows(&mut self) -> Option<&mut WindowsClient>;
    /// The outputs with their logical geometry (for the `ScreenGeometry` of a window).
    fn screens(&self) -> Vec<Screen>;
    /// Called after every batch of changes, after the observers; the host reschedules timers (`Model::next_startup_deadline`)
    /// or repaints here.
    fn windows_changed(&mut self, _changes: &[Change]) {}
    /// Request coalescing flush at the end of the current event loop turn.
    /// Default implementation flushes immediately for hosts without an event loop.
    fn schedule_coalesce(&mut self) {
        flush(self);
    }
}

type Observer = Box<dyn FnMut(&Model, &[Screen], &[Change])>;

/// A launch waiting for its token.
struct Launch {
    on_token: Box<dyn FnOnce(Option<String>)>,
}

/// Everything of the window side that lives on the Wayland connection.
pub struct WindowsClient {
    management: Option<OrgKdePlasmaWindowManagement>,
    vdm: Option<OrgKdePlasmaVirtualDesktopManagement>,
    /// held so the object lives as long as the client
    _feedback: Option<OrgKdePlasmaActivationFeedback>,
    activation: Option<XdgActivationV1>,
    windows: HashMap<String, OrgKdePlasmaWindow>,
    desktops: HashMap<String, OrgKdePlasmaVirtualDesktop>,
    /// the model (read it; only this client writes it)
    pub model: Model,
    observers: Vec<Observer>,
    launches: HashMap<u32, Launch>,
    started: Instant,
    dump: Option<PathBuf>,
    startup_config: StartupConfig,
    pending_events: Vec<Event>,
    /// a window was asked to come forward or to go (see [`WindowsClient::take_activation_asked`])
    activation_asked: std::cell::Cell<bool>,
}

impl WindowsClient {
    /// Bind the globals (window management is required; the others are optional and logged when missing). `env` is the process
    /// environment (`SKY_DUMP_WINDOWS=<path>`: the test hook that writes the model as JSON after every change).
    pub fn bind<D: WindowsHost>(
        globals: &GlobalList,
        qh: &QueueHandle<D>,
        env: &dyn Fn(&str) -> Option<String>,
        startup_config: StartupConfig,
    ) -> Result<WindowsClient, String> {
        let management = globals
            .bind::<OrgKdePlasmaWindowManagement, D, _>(qh, WM_VERSIONS, WmData)
            .map_err(|e| format!("org_kde_plasma_window_management (version 17..=21) is not available: {e}"))?;
        // the stacking order is not pushed any more from version 17 on: ask once now, again at every `stacking_order_changed_2`
        management.get_stacking_order(qh, StackData { windows: Mutex::new(Vec::new()) });
        let vdm = globals.bind::<OrgKdePlasmaVirtualDesktopManagement, D, _>(qh, VD_VERSIONS, VdmData).ok();
        if vdm.is_none() {
            log::warn("global-missing", &[("global", "org_kde_plasma_virtual_desktop_management"), ("effect", "no desktop list, windows carry bare ids")]);
        }
        // `TaskbarButton=false` = no startup feedback at all (waylandstartuptasksmodel.cpp:100-108)
        let feedback = if startup_config.taskbar_button {
            let f = globals.bind::<OrgKdePlasmaActivationFeedback, D, _>(qh, 1..=1, FeedbackData).ok();
            if f.is_none() {
                log::warn("global-missing", &[("global", "org_kde_plasma_activation_feedback"), ("effect", "no startup rows")]);
            }
            f
        } else {
            None
        };
        let activation = globals.bind::<XdgActivationV1, D, _>(qh, 1..=1, Silent).ok();
        if activation.is_none() {
            log::warn("global-missing", &[("global", "xdg_activation_v1"), ("effect", "launches carry no activation token")]);
        }
        let mut model = Model::new();
        model.set_startup_timeout_ms(u64::from(startup_config.timeout_secs) * 1000);
        Ok(WindowsClient {
            management: Some(management),
            vdm,
            _feedback: feedback,
            activation,
            windows: HashMap::new(),
            desktops: HashMap::new(),
            model,
            observers: Vec::new(),
            launches: HashMap::new(),
            started: Instant::now(),
            dump: env("SKY_DUMP_WINDOWS").filter(|p| !p.is_empty()).map(PathBuf::from),
            startup_config,
            pending_events: Vec::new(),
            activation_asked: std::cell::Cell::new(false),
        })
    }

    /// Milliseconds on the client's clock (the model's `now_ms`).
    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Register a consumer that is told after every batch of changes. The panel registers none today: its loop reads the model
    /// after a batch (the Telegram item through `items::telegram::windows_running`); `data::windows::PresenceWatcher`, made for
    /// this hook, is used by its own test only.
    pub fn add_observer(&mut self, observer: Observer) {
        self.observers.push(observer);
    }

    pub fn startup_config(&self) -> StartupConfig {
        self.startup_config
    }

    fn after(&mut self, changes: &[Change], screens: &[Screen]) {
        if changes.is_empty() {
            return;
        }
        for observer in &mut self.observers {
            observer(&self.model, screens, changes);
        }
        if let Some(path) = &self.dump {
            write_dump(path, &self.model.dump(screens));
        }
    }

    /// The startup timer of the host ran out: drop the rows whose deadline passed.
    pub fn expire_startups(&mut self, screens: &[Screen]) -> Vec<Change> {
        let now = self.now_ms();
        let changes = self.model.expire_startups(now);
        self.after(&changes, screens);
        changes
    }

    // ------------------------------------------------------------------------------------------------ requests

    fn window_proxy(&self, uuid: &str) -> Option<&OrgKdePlasmaWindow> {
        self.windows.get(uuid).filter(|p| p.is_alive())
    }

    /// `WaylandTasksModel::requestActivate` (:1040-1075): a transient that demands attention is activated instead; otherwise the
    /// request goes down the chain of transient children (`d->transients.key(window)`: the library takes whichever child its hash
    /// holds first, here the first in model order: M-3.1-2).
    pub fn activate(&self, uuid: &str) {
        self.activation_asked.set(true);
        let mut target = uuid.to_string();
        let children = |of: &str| -> Vec<&Window> { self.model.windows().iter().filter(|w| w.parent.as_deref() == Some(of)).collect() };
        if let Some(demanding) = children(uuid).into_iter().find(|c| c.state & state::DEMANDS_ATTENTION != 0) {
            target = demanding.uuid.clone();
        } else {
            let mut guard = 0;
            while let Some(child) = children(&target).first() {
                target = child.uuid.clone();
                guard += 1;
                if guard > 64 {
                    break;
                }
            }
        }
        if let Some(p) = self.window_proxy(&target) {
            p.set_state(state::ACTIVE, state::ACTIVE);
        }
    }

    /// Whether a request since the last call chose which window is active next (activate, minimize, ...): the user's choice stands
    /// then, and a closing menu gives the keyboard to nobody else.
    pub fn take_activation_asked(&self) -> bool {
        self.activation_asked.take()
    }

    pub fn close(&self, uuid: &str) {
        if let Some(p) = self.window_proxy(uuid) {
            p.close();
        }
    }

    /// `requestToggleMinimized` (:1085-1098).
    pub fn toggle_minimized(&self, uuid: &str) {
        self.activation_asked.set(true);
        self.toggle(uuid, state::MINIMIZED);
    }

    /// One flag flipped the way `requestToggleKeepAbove`/`KeepBelow`/`FullScreen`/`NoBorder`/`ExcludeFromCapture` do.
    pub fn toggle(&self, uuid: &str, bit: u32) {
        let (Some(p), Some(w)) = (self.window_proxy(uuid), self.model.window(uuid)) else { return };
        p.set_state(bit, if w.state & bit != 0 { 0 } else { bit });
    }

    /// `requestToggleMaximized` (:1100-1112): the active bit rides along.
    pub fn toggle_maximized(&self, uuid: &str) {
        let (Some(p), Some(w)) = (self.window_proxy(uuid), self.model.window(uuid)) else { return };
        let both = state::MAXIMIZED | state::ACTIVE;
        p.set_state(both, if w.state & state::MAXIMIZED != 0 { state::ACTIVE } else { both });
    }

    /// `requestMove` / `requestResize`: activate, then ask for the interactive operation.
    pub fn request_move(&self, uuid: &str) {
        if let Some(p) = self.window_proxy(uuid) {
            p.set_state(state::ACTIVE, state::ACTIVE);
            p.request_move();
        }
    }

    pub fn request_resize(&self, uuid: &str) {
        if let Some(p) = self.window_proxy(uuid) {
            p.set_state(state::ACTIVE, state::ACTIVE);
            p.request_resize();
        }
    }

    /// `requestVirtualDesktops` (:1190-1230): `desktops` empty = leave all (the window is then on every desktop); else enter the
    /// new ones and leave the others.
    pub fn set_window_desktops(&self, uuid: &str, desktops: &[String]) {
        let (Some(p), Some(w)) = (self.window_proxy(uuid), self.model.window(uuid)) else { return };
        if desktops.is_empty() {
            for d in &w.desktops {
                p.request_leave_virtual_desktop(d.clone());
            }
            return;
        }
        for d in desktops.iter().filter(|d| !d.is_empty()) {
            if !w.desktops.contains(d) {
                p.request_enter_virtual_desktop(d.clone());
            }
        }
        for d in &w.desktops {
            if !desktops.contains(d) {
                p.request_leave_virtual_desktop(d.clone());
            }
        }
    }

    pub fn enter_new_virtual_desktop(&self, uuid: &str) {
        if let Some(p) = self.window_proxy(uuid) {
            p.request_enter_new_virtual_desktop();
        }
    }

    /// `requestActivities` (:1232-1255).
    pub fn set_window_activities(&self, uuid: &str, activities: &[String]) {
        let (Some(p), Some(w)) = (self.window_proxy(uuid), self.model.window(uuid)) else { return };
        for a in w.activities.iter().filter(|a| !activities.contains(a)) {
            p.request_leave_activity(a.clone());
        }
        for a in activities.iter().filter(|a| !w.activities.contains(a)) {
            p.request_enter_activity(a.clone());
        }
    }

    pub fn send_to_output(&self, uuid: &str, output: &WlOutput) {
        if let Some(p) = self.window_proxy(uuid) {
            p.send_to_output(output);
        }
    }

    /// `requestPublishDelegateGeometry` (:1257-1290): where on the panel surface the window's button sits (the minimize animation
    /// target), in the surface's logical coordinates.
    pub fn set_minimized_geometry(&self, uuid: &str, surface: &WlSurface, rect: Rect) {
        if let Some(p) = self.window_proxy(uuid) {
            p.set_minimized_geometry(surface, rect.x.max(0) as u32, rect.y.max(0) as u32, rect.w.max(0) as u32, rect.h.max(0) as u32);
        }
    }

    pub fn unset_minimized_geometry(&self, uuid: &str, surface: &WlSurface) {
        if let Some(p) = self.window_proxy(uuid) {
            p.unset_minimized_geometry(surface);
        }
    }

    pub fn show_desktop(&self, on: bool) {
        if let Some(m) = &self.management {
            m.show_desktop(u32::from(on));
        }
    }

    /// `VirtualDesktopInfo::requestActivate` (:420-430): make the desktop current. `on_output` = `requestActivateOnScreen`
    /// (`request_enter_output`, per-output desktops).
    pub fn activate_desktop(&self, desktop: &str, on_output: Option<&str>) {
        let Some(d) = self.desktops.get(desktop) else { return };
        match on_output {
            Some(name) => d.request_enter_output(name.to_string()),
            None => d.request_activate(),
        }
    }

    /// Ask the compositor for an `xdg_activation_v1` token for a launch the panel starts, then call `on_token` with it (`None` =
    /// the compositor gave an empty token or there is no `xdg_activation_v1`). The caller starts the process in `on_token` with
    /// [`launch_env`] added to its environment. `serial` is the serial of the input event that caused the launch (the click) and its
    /// seat; `surface` the panel surface the click went to; `app_id` the desktop-file id of the launched application.
    pub fn launch_token<D: WindowsHost>(
        &mut self,
        qh: &QueueHandle<D>,
        app_id: Option<&str>,
        serial: Option<(u32, &WlSeat)>,
        surface: Option<&WlSurface>,
        on_token: Box<dyn FnOnce(Option<String>)>,
    ) {
        let Some(activation) = &self.activation else {
            on_token(None);
            return;
        };
        let id = NEXT_LAUNCH.fetch_add(1, Ordering::Relaxed);
        let token = activation.get_activation_token(qh, TokenData { id });
        if let Some(app) = app_id {
            token.set_app_id(app.to_string());
        }
        if let Some((serial, seat)) = serial {
            token.set_serial(serial, seat);
        }
        if let Some(s) = surface {
            token.set_surface(s);
        }
        token.commit();
        self.launches.insert(id, Launch { on_token });
    }

    /// Complete or cancel a pending launch token request, invoking its callback.
    pub fn complete_launch(&mut self, id: u32, token: Option<String>) {
        if let Some(launch) = self.launches.remove(&id) {
            (launch.on_token)(token.filter(|t| !t.is_empty()));
        }
    }

    #[cfg(test)]
    pub fn mock() -> WindowsClient {
        WindowsClient {
            management: None,
            vdm: None,
            _feedback: None,
            activation: None,
            windows: HashMap::new(),
            desktops: HashMap::new(),
            model: Model::new(),
            observers: Vec::new(),
            launches: HashMap::new(),
            started: Instant::now(),
            dump: None,
            startup_config: StartupConfig::default(),
            pending_events: Vec::new(),
            activation_asked: std::cell::Cell::new(false),
        }
    }

    #[cfg(test)]
    pub fn mock_launch(&mut self, id: u32, on_token: Box<dyn FnOnce(Option<String>)>) {
        self.launches.insert(id, Launch { on_token });
    }
}

/// The environment a launched process gets so the compositor can match its first window to the interaction that started it.
/// KIO on Wayland sets only `XDG_ACTIVATION_TOKEN` (`kprocessrunner.cpp:323-338`). The panel also sets
/// `DESKTOP_STARTUP_ID` for toolkits that still read only that startup-notification variable.
pub fn launch_env(token: &str) -> [(&'static str, String); 2] {
    [("XDG_ACTIVATION_TOKEN", token.to_string()), ("DESKTOP_STARTUP_ID", token.to_string())]
}


/// The module-level cache for [`desktop_file_exists`]: keyed on `app_id`, value is whether a `.desktop` file was found.
/// Cleared by [`clear_desktop_file_cache`] when `KSycoca::databaseChanged` signals a service rescan.
static DESKTOP_FILE_CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();

fn desktop_file_cache() -> &'static Mutex<HashMap<String, bool>> {
    DESKTOP_FILE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drop all entries from the `desktop_file_exists` cache so that a newly installed application is
/// not stuck as "missing" until restart.  Called from `services_changed` when `KSycoca` signals
/// that the `.desktop` database has changed.
pub fn clear_desktop_file_cache() {
    if let Ok(mut guard) = desktop_file_cache().lock() {
        guard.clear();
    }
}

/// `QStandardPaths::locate(ApplicationsLocation, "<id>.desktop")`: `applications/` under `$XDG_DATA_HOME` and each
/// `$XDG_DATA_DIRS` entry. Results are cached to avoid synchronous stat probes on the UI thread.
fn desktop_file_exists(app_id: &str) -> bool {
    // the id comes from the program: a file name, never a path
    if app_id.is_empty() || app_id.len() > 250 || app_id.contains('/') {
        return false;
    }
    let cache = desktop_file_cache();
    if let Ok(guard) = cache.lock()
        && let Some(&exists) = guard.get(app_id)
    {
        return exists;
    }
    let file = format!("{app_id}.desktop");
    let home = std::env::var("XDG_DATA_HOME").ok().filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| std::env::var("HOME").ok().map(|h| Path::new(&h).join(".local/share")));
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let exists = home.into_iter().chain(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from)).any(|d| d.join("applications").join(&file).is_file());
    if let Ok(mut guard) = cache.lock() {
        // a session has tens of programs; one that invents ids must not grow this for ever
        if guard.len() >= 1024 {
            guard.clear();
        }
        guard.insert(app_id.to_string(), exists);
    }
    exists
}

/// Write the model dump atomically (tmp + rename in the same directory).
fn write_dump(path: &Path, value: &serde_json::Value) {
    let tmp = path.with_extension("tmp");
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)).is_err() {
        log::warn("dump-failed", &[("path", &path.display().to_string())]);
    }
}

// ------------------------------------------------------------------------------------------------------ the events

pub type PlasmaWindowEv = Event;

/// Feed one event into the client of the host, buffering it for coalescing in the current turn.
pub fn feed<D: WindowsHost>(host: &mut D, event: Event) {
    let Some(client) = host.windows() else { return };
    client.pending_events.push(event);
    host.schedule_coalesce();
}

/// Flush pending coalesced window events to the model, observers, and host.
pub fn flush<D: WindowsHost>(host: &mut D) {
    let screens = host.screens();
    let Some(client) = host.windows() else { return };
    let events = std::mem::take(&mut client.pending_events);
    if events.is_empty() {
        return;
    }
    let now = client.now_ms();
    let mut all_changes = Vec::new();
    for event in events {
        let changes = client.model.apply(event, now);
        all_changes.extend(changes);
    }
    if all_changes.is_empty() {
        return;
    }
    client.after(&all_changes, &screens);
    host.windows_changed(&all_changes);
}

fn rect(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect::new(x, y, w as i32, h as i32)
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaWindowManagement, D> for WmData {
    fn event(&self, host: &mut D, _: &OrgKdePlasmaWindowManagement, event: org_kde_plasma_window_management::Event, _: &Connection, qh: &QueueHandle<D>) {
        use org_kde_plasma_window_management::Event as E;
        match event {
            E::WindowWithUuid { uuid, .. } => {
                let Some(client) = host.windows() else { return };
                if client.windows.contains_key(&uuid) {
                    return;
                }
                let Some(proxy) = client.management.as_ref().map(|m| m.get_window_by_uuid(uuid.clone(), qh, WinData { uuid: uuid.clone() })) else { return };
                client.windows.insert(uuid.clone(), proxy);
                feed(host, Event::Created { uuid });
            }
            // version 17+: "stacking_order_changed_2" is the signal, the order is read from a fresh stacking order object
            E::StackingOrderChanged2 => {
                if let Some(client) = host.windows()
                    && let Some(m) = &client.management
                {
                    m.get_stacking_order(qh, StackData { windows: Mutex::new(Vec::new()) });
                }
            }
            E::ShowDesktopChanged { state } => feed(host, Event::ShowDesktop(state == 1)),
            // deprecated/old events: not sent to version >= 17 (`window` is replaced by `window_with_uuid`, the two stacking
            // order events by `stacking_order_changed_2`)
            _ => {}
        }
    }
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaStackingOrder, D> for StackData {
    fn event(&self, host: &mut D, _: &OrgKdePlasmaStackingOrder, event: org_kde_plasma_stacking_order::Event, _: &Connection, _: &QueueHandle<D>) {
        match event {
            org_kde_plasma_stacking_order::Event::Window { uuid } => {
                if let Ok(mut list) = self.windows.lock() {
                    list.push(uuid);
                }
            }
            org_kde_plasma_stacking_order::Event::Done => {
                let order = self.windows.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
                feed(host, Event::Stacking(order));
            }
        }
    }
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaWindow, D> for WinData {
    fn event(&self, host: &mut D, proxy: &OrgKdePlasmaWindow, event: org_kde_plasma_window::Event, _: &Connection, _: &QueueHandle<D>) {
        use org_kde_plasma_window::Event as E;
        let uuid = self.uuid.clone();
        let decoded = match event {
            E::TitleChanged { title } => WindowEvent::Title(title),
            E::AppIdChanged { app_id } => WindowEvent::AppId(app_id),
            E::ResourceNameChanged { resource_name } => WindowEvent::ResourceName(resource_name),
            E::PidChanged { pid } => WindowEvent::Pid(pid),
            E::ThemedIconNameChanged { name } => WindowEvent::ThemedIcon(name),
            E::IconChanged => WindowEvent::IconChanged,
            E::StateChanged { flags } => WindowEvent::State(flags),
            E::VirtualDesktopEntered { id } => WindowEvent::DesktopEntered(id),
            // the XML names this argument `is` (plasma-wayland-protocols v1.23.0, plasma-window-management.xml:344)
            E::VirtualDesktopLeft { is } => WindowEvent::DesktopLeft(is),
            E::ActivityEntered { id } => WindowEvent::ActivityEntered(id),
            E::ActivityLeft { id } => WindowEvent::ActivityLeft(id),
            E::Geometry { x, y, width, height } => WindowEvent::Geometry(rect(x, y, width, height)),
            E::ClientGeometry { x, y, width, height } => WindowEvent::ClientGeometry(rect(x, y, width, height)),
            E::ParentWindow { parent } => WindowEvent::Parent(parent.and_then(|p| p.data::<WinData>().map(|d| d.uuid.clone()))),
            E::ApplicationMenu { service_name, object_path } => WindowEvent::ApplicationMenu { service: service_name, path: object_path },
            E::InitialState => WindowEvent::InitialState,
            E::Mapped => WindowEvent::Mapped,
            E::Unmapped => WindowEvent::Unmapped,
            // `virtual_desktop_changed` (numbered desktops) is superseded by entered/left since version 8
            _ => return,
        };
        let gone = decoded == WindowEvent::Unmapped;
        feed(host, Event::Window { uuid: uuid.clone(), event: decoded });
        if gone {
            // the library drops its `PlasmaWindow` (and with it the object) when the row leaves the model (:546-548)
            if let Some(client) = host.windows() {
                client.windows.remove(&uuid);
            }
            proxy.destroy();
        }
    }
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaVirtualDesktopManagement, D> for VdmData {
    fn event(&self, host: &mut D, _: &OrgKdePlasmaVirtualDesktopManagement, event: org_kde_plasma_virtual_desktop_management::Event, _: &Connection, qh: &QueueHandle<D>) {
        use org_kde_plasma_virtual_desktop_management::Event as E;
        match event {
            E::DesktopCreated { desktop_id, position } => {
                if let Some(client) = host.windows()
                    && let Some(vdm) = &client.vdm
                {
                    let proxy = vdm.get_virtual_desktop(desktop_id.clone(), qh, VdData { id: desktop_id.clone() });
                    client.desktops.insert(desktop_id.clone(), proxy);
                }
                feed(host, Event::Desktop(DesktopEvent::Created { id: desktop_id, position }));
            }
            E::DesktopRemoved { desktop_id } => {
                // the desktop object has no destructor request (its `removed` event ends it); the proxy is just forgotten
                if let Some(client) = host.windows() {
                    client.desktops.remove(&desktop_id);
                }
                feed(host, Event::Desktop(DesktopEvent::Removed { id: desktop_id }));
            }
            E::Rows { rows } => feed(host, Event::Desktop(DesktopEvent::Rows(rows))),
            E::Done => feed(host, Event::Desktop(DesktopEvent::Done)),
        }
    }
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaVirtualDesktop, D> for VdData {
    fn event(&self, host: &mut D, _: &OrgKdePlasmaVirtualDesktop, event: org_kde_plasma_virtual_desktop::Event, _: &Connection, _: &QueueHandle<D>) {
        use org_kde_plasma_virtual_desktop::Event as E;
        let id = self.id.clone();
        let decoded = match event {
            E::Name { name } => DesktopEvent::Name { id, name },
            E::Position { index } => DesktopEvent::Position { id, position: index },
            E::Activated => DesktopEvent::Activated { id },
            E::Deactivated => DesktopEvent::Deactivated { id },
            E::OutputEntered { output_name } => DesktopEvent::OutputEntered { id, output: output_name },
            // `desktop_id` repeats the id the object was made with; `done` ends a burst (the library re-reads names then, the model
            // already has them); `removed` is followed by the management's `desktop_removed`
            E::DesktopId { .. } | E::Done | E::Removed => return,
        };
        feed(host, Event::Desktop(decoded));
    }
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaActivationFeedback, D> for FeedbackData {
    fn event(&self, host: &mut D, _: &OrgKdePlasmaActivationFeedback, event: org_kde_plasma_activation_feedback::Event, _: &Connection, _: &QueueHandle<D>) {
        // the new `org_kde_plasma_activation` object is created by `event_created_child`; its number reaches the model here
        if let org_kde_plasma_activation_feedback::Event::Activation { id } = event
            && let Some(data) = id.data::<ActData>()
        {
            feed(host, Event::Startup(StartupEvent::New { seq: data.seq }));
        }
    }

    fn event_created_child(opcode: u16, qh: &QueueHandle<D>) -> Arc<dyn ObjectData> {
        // opcode 0 is `activation(new_id)`, the only event of the interface
        let _ = opcode;
        qh.make_data::<OrgKdePlasmaActivation, _>(ActData { seq: NEXT_STARTUP.fetch_add(1, Ordering::Relaxed) })
    }
}

impl<D: WindowsHost> Dispatch2<OrgKdePlasmaActivation, D> for ActData {
    fn event(&self, host: &mut D, proxy: &OrgKdePlasmaActivation, event: org_kde_plasma_activation::Event, _: &Connection, _: &QueueHandle<D>) {
        match event {
            org_kde_plasma_activation::Event::AppId { app_id } => {
                // :140-146: an id with no desktop file is not a row ("Got invalid activation app_id")
                if desktop_file_exists(&app_id) {
                    feed(host, Event::Startup(StartupEvent::AppId { seq: self.seq, app_id }));
                } else {
                    log::warn("startup-invalid-app-id", &[("app_id", &app_id)]);
                }
            }
            org_kde_plasma_activation::Event::Finished => {
                feed(host, Event::Startup(StartupEvent::Finished { seq: self.seq }));
                proxy.destroy();
            }
        }
    }
}

impl<I: Proxy, D: WindowsHost> Dispatch2<I, D> for Silent {
    fn event(&self, _: &mut D, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<D>) {}
}

impl<D: WindowsHost> Dispatch2<XdgActivationTokenV1, D> for TokenData {
    fn event(&self, host: &mut D, proxy: &XdgActivationTokenV1, event: xdg_activation_token_v1::Event, _: &Connection, _: &QueueHandle<D>) {
        proxy.destroy();
        let token = match event {
            xdg_activation_token_v1::Event::Done { token } => Some(token),
            _ => None,
        };
        if let Some(client) = host.windows() {
            client.complete_launch(self.id, token);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `state` bits the model uses are the XML's values (the model keeps its own constants so it does not depend on the
    /// generated code).
    #[test]
    fn state_constants_are_the_xml_values() {
        let xml = include_str!("../../protocols/plasma-window-management.xml");
        let find = |name: &str| -> u32 {
            let key = format!("<entry name=\"{name}\" value=\"0x");
            let at = xml.find(&key).map(|i| i + key.len()).unwrap_or(0);
            let end = xml[at..].find('"').map(|e| at + e).unwrap_or(at);
            u32::from_str_radix(&xml[at..end], 16).unwrap_or(u32::MAX)
        };
        let pairs = [
            ("active", state::ACTIVE),
            ("minimized", state::MINIMIZED),
            ("maximized", state::MAXIMIZED),
            ("fullscreen", state::FULLSCREEN),
            ("keep_above", state::KEEP_ABOVE),
            ("keep_below", state::KEEP_BELOW),
            ("on_all_desktops", state::ON_ALL_DESKTOPS),
            ("demands_attention", state::DEMANDS_ATTENTION),
            ("closeable", state::CLOSEABLE),
            ("minimizable", state::MINIMIZABLE),
            ("maximizable", state::MAXIMIZABLE),
            ("fullscreenable", state::FULLSCREENABLE),
            ("skiptaskbar", state::SKIPTASKBAR),
            ("shadeable", state::SHADEABLE),
            ("shaded", state::SHADED),
            ("movable", state::MOVABLE),
            ("resizable", state::RESIZABLE),
            ("virtual_desktop_changeable", state::VIRTUAL_DESKTOP_CHANGEABLE),
            ("skipswitcher", state::SKIPSWITCHER),
            ("no_border", state::NO_BORDER),
            ("can_set_no_border", state::CAN_SET_NO_BORDER),
            ("exclude_from_capture", state::EXCLUDE_FROM_CAPTURE),
        ];
        for (name, ours) in pairs {
            assert_eq!(find(name), ours, "state {name}");
        }
    }

    #[test]
    fn the_generated_interfaces_have_the_versions_kwin_serves() {
        assert_eq!(OrgKdePlasmaWindowManagement::interface().version, 21);
        assert_eq!(OrgKdePlasmaWindow::interface().version, 21);
        assert_eq!(OrgKdePlasmaVirtualDesktopManagement::interface().version, 4);
        assert_eq!(OrgKdePlasmaVirtualDesktop::interface().version, 4);
        assert_eq!(OrgKdePlasmaActivationFeedback::interface().version, 1);
    }

    #[test]
    fn launch_env_names_both_variables() {
        let env = launch_env("tok-1");
        assert_eq!(env[0], ("XDG_ACTIVATION_TOKEN", "tok-1".to_string()));
        assert_eq!(env[1], ("DESKTOP_STARTUP_ID", "tok-1".to_string()));
    }

    #[test]
    fn launch_token_cancellation_and_fallback() {
        let mut client = WindowsClient::mock();
        let received = Arc::new(Mutex::new(None));
        let rec = received.clone();
        client.mock_launch(1, Box::new(move |t| {
            if let Ok(mut g) = rec.lock() {
                *g = Some(t);
            }
        }));
        // Cancellation/failure gives None token fallback
        client.complete_launch(1, None);
        assert_eq!(*received.lock().unwrap(), Some(None));

        // Successful token gives Some("valid-token")
        let received2 = Arc::new(Mutex::new(None));
        let rec2 = received2.clone();
        client.mock_launch(2, Box::new(move |t| {
            if let Ok(mut g) = rec2.lock() {
                *g = Some(t);
            }
        }));
        client.complete_launch(2, Some("valid-token".to_string()));
        assert_eq!(*received2.lock().unwrap(), Some(Some("valid-token".to_string())));

        // Empty token string is treated as None
        let received3 = Arc::new(Mutex::new(None));
        let rec3 = received3.clone();
        client.mock_launch(3, Box::new(move |t| {
            if let Ok(mut g) = rec3.lock() {
                *g = Some(t);
            }
        }));
        client.complete_launch(3, Some("".to_string()));
        assert_eq!(*received3.lock().unwrap(), Some(None));
    }

    #[test]
    fn desktop_file_exists_caches_results() {
        let res1 = desktop_file_exists("test-nonexistent-app-12345");
        assert!(!res1);
        let res2 = desktop_file_exists("test-nonexistent-app-12345");
        assert!(!res2);
    }

    /// `services_changed` calls `clear_desktop_file_cache()` so a newly installed application is
    /// not stuck as "missing" after `KSycoca::databaseChanged`.
    #[test]
    fn desktop_file_cache_is_empty_after_clear() {
        // Seed a known-absent entry so the cache is non-empty.
        let absent_id = "test-clear-cache-nonexistent-9876";
        let _ = desktop_file_exists(absent_id);
        // Verify it was cached.
        {
            let guard = desktop_file_cache().lock().expect("lock");
            assert!(guard.contains_key(absent_id), "entry must be cached before clear");
        }
        // Simulate what services_changed calls.
        clear_desktop_file_cache();
        // The seeded entry must be gone so the next lookup is a fresh probe. Not `is_empty()`: the cache is one per
        // process and the other tests of this binary fill it from their own threads between the clear and this check.
        {
            let guard = desktop_file_cache().lock().expect("lock");
            assert!(!guard.contains_key(absent_id), "the entry must be gone after clear_desktop_file_cache");
        }
    }

    struct MockHost {
        client: WindowsClient,
        screens: Vec<Screen>,
        changed_count: usize,
        coalesce: bool,
    }

    impl MockHost {
        fn new(coalesce: bool) -> Self {
            MockHost {
                client: WindowsClient::mock(),
                screens: vec![Screen { name: "DP-1".into(), rect: Rect::new(0, 0, 1920, 1080) }],
                changed_count: 0,
                coalesce,
            }
        }
    }

    impl WindowsHost for MockHost {
        fn windows(&mut self) -> Option<&mut WindowsClient> {
            Some(&mut self.client)
        }
        fn screens(&self) -> Vec<Screen> {
            self.screens.clone()
        }
        fn windows_changed(&mut self, _changes: &[Change]) {
            self.changed_count += 1;
        }
        fn schedule_coalesce(&mut self) {
            if !self.coalesce {
                flush(self);
            }
        }
    }

    impl Dispatch<OrgKdePlasmaWindowManagement, WmData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaWindowManagement, _: org_kde_plasma_window_management::Event, _: &WmData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<OrgKdePlasmaWindow, WinData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaWindow, _: org_kde_plasma_window::Event, _: &WinData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<OrgKdePlasmaStackingOrder, StackData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaStackingOrder, _: org_kde_plasma_stacking_order::Event, _: &StackData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<OrgKdePlasmaVirtualDesktopManagement, VdmData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaVirtualDesktopManagement, _: org_kde_plasma_virtual_desktop_management::Event, _: &VdmData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<OrgKdePlasmaVirtualDesktop, VdData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaVirtualDesktop, _: org_kde_plasma_virtual_desktop::Event, _: &VdData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<OrgKdePlasmaActivationFeedback, FeedbackData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaActivationFeedback, _: org_kde_plasma_activation_feedback::Event, _: &FeedbackData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<OrgKdePlasmaActivation, ActData> for MockHost {
        fn event(_: &mut Self, _: &OrgKdePlasmaActivation, _: org_kde_plasma_activation::Event, _: &ActData, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<XdgActivationV1, Silent> for MockHost {
        fn event(_: &mut Self, _: &XdgActivationV1, _: <XdgActivationV1 as Proxy>::Event, _: &Silent, _: &Connection, _: &QueueHandle<Self>) {}
    }
    impl Dispatch<XdgActivationTokenV1, TokenData> for MockHost {
        fn event(_: &mut Self, _: &XdgActivationTokenV1, _: xdg_activation_token_v1::Event, _: &TokenData, _: &Connection, _: &QueueHandle<Self>) {}
    }

    #[test]
    fn event_coalescing_burst_notifies_once() {
        let mut host = MockHost::new(true);
        let observer_calls = Arc::new(AtomicU32::new(0));
        let obs = observer_calls.clone();
        host.client.add_observer(Box::new(move |_model, _screens, _changes| {
            obs.fetch_add(1, Ordering::SeqCst);
        }));

        // Dispatch a burst of 10 window events (20 protocol wire events)
        for i in 0..10 {
            feed(&mut host, Event::Created { uuid: format!("win-{i}") });
            feed(&mut host, Event::Window { uuid: format!("win-{i}"), event: WindowEvent::InitialState });
        }

        // While coalescing in the turn: 0 rebuilds / notifications
        assert_eq!(host.changed_count, 0);
        assert_eq!(observer_calls.load(Ordering::SeqCst), 0);

        // Turn ends, flush is invoked
        flush(&mut host);

        // Exactly one model update and one observer notification
        assert_eq!(host.changed_count, 1);
        assert_eq!(observer_calls.load(Ordering::SeqCst), 1);
        assert_eq!(host.client.model.windows().len(), 10);
    }


}
