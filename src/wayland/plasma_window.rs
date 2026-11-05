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
use std::sync::{Arc, Mutex};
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
    /// Called after every batch of changes, before the observers; the host reschedules timers (`Model::next_startup_deadline`)
    /// or repaints here.
    fn windows_changed(&mut self, _changes: &[Change]) {}
}

type Observer = Box<dyn FnMut(&Model, &[Screen], &[Change])>;

/// A launch waiting for its token.
struct Launch {
    on_token: Box<dyn FnOnce(Option<String>)>,
}

/// Everything of the window side that lives on the Wayland connection.
pub struct WindowsClient {
    management: OrgKdePlasmaWindowManagement,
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
}

impl WindowsClient {
    /// Bind the globals (window management is required; the others are optional and logged when missing). `env` is the process
    /// environment (`SKY_DUMP_WINDOWS=<path>`: the test hook that writes the model as JSON after every change).
    pub fn bind<D: WindowsHost>(globals: &GlobalList, qh: &QueueHandle<D>, env: &dyn Fn(&str) -> Option<String>) -> Result<WindowsClient, String> {
        let management = globals
            .bind::<OrgKdePlasmaWindowManagement, D, _>(qh, WM_VERSIONS, WmData)
            .map_err(|e| format!("org_kde_plasma_window_management (version 17..=21) is not available: {e}"))?;
        // the stacking order is not pushed any more from version 17 on: ask once now, again at every `stacking_order_changed_2`
        management.get_stacking_order(qh, StackData { windows: Mutex::new(Vec::new()) });
        let vdm = globals.bind::<OrgKdePlasmaVirtualDesktopManagement, D, _>(qh, VD_VERSIONS, VdmData).ok();
        if vdm.is_none() {
            log::warn("global-missing", &[("global", "org_kde_plasma_virtual_desktop_management"), ("effect", "no desktop list, windows carry bare ids")]);
        }
        let startup_config = klaunchrc(env);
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
            management,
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
        })
    }

    /// Milliseconds on the client's clock (the model's `now_ms`).
    pub fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Register a consumer that is told after every batch of changes (the presence feed of the telegram item,
    /// `data::windows::PresenceWatcher::update`, the dock's model in step 3.2).
    pub fn add_observer(&mut self, observer: Observer) {
        self.observers.push(observer);
    }

    pub fn startup_config(&self) -> StartupConfig {
        self.startup_config
    }

    /// Apply a decoded event: model, then the host, the observers and the dump hook. Returns the changes.
    fn apply_event(&mut self, event: Event, screens: &[Screen]) -> Vec<Change> {
        let now = self.now_ms();
        let changes = self.model.apply(event, now);
        self.after(&changes, screens);
        changes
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

    pub fn close(&self, uuid: &str) {
        if let Some(p) = self.window_proxy(uuid) {
            p.close();
        }
    }

    /// `requestToggleMinimized` (:1085-1098).
    pub fn toggle_minimized(&self, uuid: &str) {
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
        self.management.show_desktop(u32::from(on));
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
}

/// The environment a launched process gets so the compositor can match its first window to the click that started it:
/// `XDG_ACTIVATION_TOKEN` (xdg-activation-v1, "the client should set it in the environment of the launched process") and
/// `DESKTOP_STARTUP_ID` (the startup-notification name Qt and GTK still read). Whether KIO's `ApplicationLauncherJob` sets both
/// is «не проверено» (KIO is not among the cloned sources).
pub fn launch_env(token: &str) -> [(&'static str, String); 2] {
    [("XDG_ACTIVATION_TOKEN", token.to_string()), ("DESKTOP_STARTUP_ID", token.to_string())]
}

/// `klaunchrc` from `$XDG_CONFIG_HOME` (else `~/.config`); a missing or unreadable file gives the defaults.
fn klaunchrc(env: &dyn Fn(&str) -> Option<String>) -> StartupConfig {
    let base = env("XDG_CONFIG_HOME").filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| env("HOME").filter(|p| !p.is_empty()).map(|h| Path::new(&h).join(".config")));
    base.and_then(|b| std::fs::read_to_string(b.join("klaunchrc")).ok()).map(|t| StartupConfig::parse(&t)).unwrap_or_default()
}

/// `QStandardPaths::locate(ApplicationsLocation, "<id>.desktop")`: `applications/` under `$XDG_DATA_HOME` and each
/// `$XDG_DATA_DIRS` entry.
fn desktop_file_exists(app_id: &str) -> bool {
    let file = format!("{app_id}.desktop");
    let home = std::env::var("XDG_DATA_HOME").ok().filter(|p| !p.is_empty()).map(PathBuf::from).or_else(|| std::env::var("HOME").ok().map(|h| Path::new(&h).join(".local/share")));
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter().chain(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from)).any(|d| d.join("applications").join(&file).is_file())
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

/// Feed one event into the client of the host, with the host's screens.
fn feed<D: WindowsHost>(host: &mut D, event: Event) {
    let screens = host.screens();
    let Some(client) = host.windows() else { return };
    let changes = client.apply_event(event, &screens);
    if !changes.is_empty() {
        host.windows_changed(&changes);
    }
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
                let proxy = client.management.get_window_by_uuid(uuid.clone(), qh, WinData { uuid: uuid.clone() });
                client.windows.insert(uuid.clone(), proxy);
                feed(host, Event::Created { uuid });
            }
            // version 17+: "stacking_order_changed_2" is the signal, the order is read from a fresh stacking order object
            E::StackingOrderChanged2 => {
                if let Some(client) = host.windows() {
                    client.management.get_stacking_order(qh, StackData { windows: Mutex::new(Vec::new()) });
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
        let xdg_activation_token_v1::Event::Done { token } = event else { return };
        let launch = host.windows().and_then(|c| c.launches.remove(&self.id));
        proxy.destroy();
        if let Some(launch) = launch {
            (launch.on_token)(Some(token).filter(|t| !t.is_empty()));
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
    fn klaunchrc_is_read_from_the_config_home() {
        let dir = std::env::temp_dir().join(format!("sky-panel-klaunchrc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("klaunchrc"), "[TaskbarButtonSettings]\nTimeout=9\n");
        let d = dir.display().to_string();
        let env = move |k: &str| (k == "XDG_CONFIG_HOME").then(|| d.clone());
        assert_eq!(klaunchrc(&env), StartupConfig { taskbar_button: true, timeout_secs: 9 });
        let none = |_: &str| None;
        assert_eq!(klaunchrc(&none), StartupConfig::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
