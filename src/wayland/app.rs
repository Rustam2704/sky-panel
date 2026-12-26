//! Application state, protocol dispatch and the event loop (calloop; the loop sleeps until the compositor, the bus or a signal
//! wakes it; the only timers are the fire clock and the wall-second clock of step 1.4, registered while a visible panel needs
//! them: `App::sync_timers`).

use std::error::Error;

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::OutputState;
use calloop::channel::{self, Channel};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use wayland_client::globals::{registry_queue_init, GlobalList};
use wayland_client::protocol::{wl_callback, wl_output, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    self, ExtBackgroundEffectManagerV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{self, WpFractionalScaleV1};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_manager_v2::ZwpTabletManagerV2;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;

use super::input::{Effect, Ev, Source};
use super::layer::{make_shadow_buffer, DrawEnv, Identity, Panel};
use super::plasma_window::{WindowsClient, WindowsHost};
use super::seat::SeatDevices;
use super::surfaces::Surfaces;
use super::protocols::plasma_shell::client::org_kde_plasma_shell::OrgKdePlasmaShell;
use super::sources::{self, Sources};
use super::output::{after_update, log_roster, Follower, Role, Roster};
use super::output_devices::{OutputDevices, OutputDevicesHost};
use super::protocols::dpms::client::org_kde_kwin_dpms::{self, OrgKdeKwinDpms};
use super::protocols::dpms::client::org_kde_kwin_dpms_manager::OrgKdeKwinDpmsManager;
use super::protocols::layer_shell::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1};
use super::protocols::shadow::client::org_kde_kwin_shadow_manager::OrgKdeKwinShadowManager;
use super::protocols::slide::client::org_kde_kwin_slide_manager::OrgKdeKwinSlideManager;
use crate::actions::{Actions, Click, Do};
use crate::data::fire;
use crate::data::runapp;
use crate::data::screen::{Change, ScreenPower};
use crate::data::state::{FireGate, Input, PanelView, StateModel};
use crate::data::windows as winmodel;
use crate::data::strip_files::{self, PanelScreen, Publisher};
use crate::dbus::{genmon_state, kglobalaccel, popupstate, windowmemory};
use super::layer::PanelAction;
use crate::ending::Ending;
use crate::log;
use crate::items::strip::StripWindows;
use crate::items::telegram::{self, TelegramFacts, TelegramState};
use crate::items::{scene, Feed, FireAssets, Live, SceneInputs};
use crate::render::frameloop::{Ticks, Timers};
use crate::start::{Hooks, Start};
use crate::tray::ctl::TrayCtl;
use crate::tray::popup::WmBaseData;

/// Protocol globals the panel binds. The versions equal what the original negotiates in the bench (R5 section 1): layer
/// shell 5, viewporter 1, fractional scale 1, background effect 1, shadow 2, slide 1, cursor shape 1. Step 1.7 adds one the
/// original never bound: `org_kde_kwin_dpms_manager` 1, the screen-off event source (M2).
pub struct Globals {
    pub layer_shell: ZwlrLayerShellV1,
    pub viewporter: WpViewporter,
    pub fractional: Option<WpFractionalScaleManagerV1>,
    pub blur: Option<ExtBackgroundEffectManagerV1>,
    pub shadow: Option<OrgKdeKwinShadowManager>,
    pub slide: Option<OrgKdeKwinSlideManager>,
    pub cursor_shape: Option<WpCursorShapeManagerV1>,
    pub dpms: Option<OrgKdeKwinDpmsManager>,
    /// Step 1.5: tablet-v2 (the pen). Version 1 only: the events of later versions (pad dial) are not used.
    pub tablet: Option<ZwpTabletManagerV2>,
    /// Step 4.1: the popups of the hidden tray area are `xdg_popup`s (optional: without it the chevron cannot open anything)
    pub wm_base: Option<XdgWmBase>,
    /// Step 4.1: activation tokens for `ProvideXdgActivationToken` (optional: the item is then activated without a token)
    pub activation: Option<XdgActivationV1>,
    /// Step 2.5: `org_kde_plasma_shell` (the tooltip's role 5 and position); the tooltip and the right-click menu use `wm_base` above.
    pub plasma_shell: Option<OrgKdePlasmaShell>,
    /// `zwp_text_input_manager_v3` (optional: without it the on-screen keyboard cannot type into the network menu; a real
    /// keyboard still can). See `text_input.rs`.
    pub text_input: Option<ZwpTextInputManagerV3>,
}

impl Globals {
    fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Result<Globals, Box<dyn Error>> {
        let layer_shell = globals
            .bind::<ZwlrLayerShellV1, _, _>(qh, 1..=5, Plain)
            .map_err(|e| format!("zwlr_layer_shell_v1 is not available: {e}"))?;
        let viewporter = globals
            .bind::<WpViewporter, _, _>(qh, 1..=1, Plain)
            .map_err(|e| format!("wp_viewporter is not available: {e}"))?;
        // Optional: without them the panel still shows, only the extras are missing (reported once).
        let optional = |name: &str, found: bool| {
            if !found {
                log::warn("global-missing", &[("global", name), ("effect", "running without it")]);
            }
        };
        let fractional = globals.bind::<WpFractionalScaleManagerV1, _, _>(qh, 1..=1, Plain).ok();
        optional("wp_fractional_scale_manager_v1", fractional.is_some());
        let blur = globals.bind::<ExtBackgroundEffectManagerV1, _, _>(qh, 1..=1, BlurManagerData).ok();
        optional("ext_background_effect_manager_v1", blur.is_some());
        let shadow = globals.bind::<OrgKdeKwinShadowManager, _, _>(qh, 1..=2, Plain).ok();
        optional("org_kde_kwin_shadow_manager", shadow.is_some());
        let slide = globals.bind::<OrgKdeKwinSlideManager, _, _>(qh, 1..=1, Plain).ok();
        optional("org_kde_kwin_slide_manager", slide.is_some());
        let cursor_shape = globals.bind::<WpCursorShapeManagerV1, _, _>(qh, 1..=1, Plain).ok();
        optional("wp_cursor_shape_manager_v1", cursor_shape.is_some());
        let dpms = globals.bind::<OrgKdeKwinDpmsManager, _, _>(qh, 1..=1, Plain).ok();
        if dpms.is_none() {
            // the strip then falls back to the screen_off of genmond's state JSON (the original's only source)
            log::warn("global-missing", &[("global", "org_kde_kwin_dpms_manager"), ("effect", "screen-off from the state JSON only")]);
        }
        let tablet = globals.bind::<ZwpTabletManagerV2, _, _>(qh, 1..=1, Plain).ok();
        optional("zwp_tablet_manager_v2", tablet.is_some());
        let wm_base = globals.bind::<XdgWmBase, _, _>(qh, 1..=6, WmBaseData).ok();
        optional("xdg_wm_base", wm_base.is_some());
        let activation = globals.bind::<XdgActivationV1, _, _>(qh, 1..=1, Plain).ok();
        optional("xdg_activation_v1", activation.is_some());
        let plasma_shell = globals.bind::<OrgKdePlasmaShell, _, _>(qh, 1..=8, Plain).ok();
        optional("org_kde_plasma_shell", plasma_shell.is_some());
        let text_input = globals.bind::<ZwpTextInputManagerV3, _, _>(qh, 1..=1, Plain).ok();
        optional("zwp_text_input_manager_v3", text_input.is_some());
        Ok(Globals { layer_shell, viewporter, fractional, blur, shadow, slide, cursor_shape, dpms, tablet, wm_base, activation, plasma_shell, text_input })
    }
}

/// User data of objects whose events the panel ignores.
pub struct Plain;

/// User data of a panel's layer surface and fractional-scale object: which panel the event belongs to.
pub struct PanelData {
    pub id: u32,
}

/// User data of a `wl_surface.frame` callback: which panel asked and for which wait (a callback of a wait that was reset is ignored).
pub struct FrameData {
    pub id: u32,
    pub wait: u32,
}

/// User data of `ext_background_effect_manager_v1` (its only event announces the capabilities).
pub struct BlurManagerData;

pub struct App {
    pub(crate) registry_state: RegistryState,
    pub(crate) output_state: OutputState,
    pub(crate) seat_state: SeatState,
    pub(crate) compositor: CompositorState,
    pub(crate) shm: Shm,
    pub(crate) pool: SlotPool,
    pub(crate) globals: Globals,
    pub(crate) shadow_buffer: Option<Buffer>,
    /// Step 1.4: what the scenes of all panels are built from (items of `panel.json`, colours, fonts, the fire, test hooks).
    pub(crate) inputs: SceneInputs,
    pub(crate) qh: QueueHandle<App>,
    /// The loop's timers (set in `run`); registered only while a panel needs them.
    timers: Option<Timers<App>>,
    /// Test hooks of this run (step 1.8); read by the steps that own the hooked inputs.
    pub hooks: Hooks,
    pub(crate) panels: Vec<Panel>,
    /// Step 5.6: has `READY=1` been sent (once)
    readiness: crate::notify::Readiness,
    /// Step 1.7: what the session bus and the compositor say about the fire (built fresh at start).
    pub(crate) state: StateModel,
    pub(crate) power: ScreenPower,
    gate: FireGate,
    /// the DPMS object of each panel's output (panel id, object)
    dpms: Vec<(u32, OrgKdeKwinDpms)>,
    /// every screen KWin knows, the switched-off ones too (`kde_output_device_registry_v2`); nothing reads it yet
    pub(crate) output_devices: Option<OutputDevices>,
    next_panel_id: u32,
    /// Step 1.5: pointer, touch and tablet tools of the seat (devices appear and go at runtime).
    pub(crate) seat: SeatDevices,
    /// Stage 2: the state of the data sources that is not in the items (started in `run`)
    pub(crate) sources: Sources,
    /// Step 2.1b/2.4a/2.6: what clicks, the audio wheel and the panel's own shortcuts do.
    pub(crate) actions: Actions,
    /// The panel's own global shortcuts (Meta+Ctrl+Alt+F1/F2/F3); dropping it sets them inactive.
    shortcuts: Option<kglobalaccel::Shortcuts>,
    /// Step 3.1: the window model (`org_kde_plasma_window_management` + virtual desktops on the panel's own connection); `None` when the
    /// compositor has no window management.
    pub(crate) windows: Option<WindowsClient>,
    /// The loop, for the one-shot timer of the earliest startup row (set in `run`).
    pub(crate) loop_handle: Option<LoopHandle<'static, App>>,
    /// The door of the Telegram toggle's result (`dbus::telegram_toggle`): the run's thread sends (the clicked panel, what it came to).
    pub(crate) telegram_toggle: Option<channel::Sender<(usize, crate::dbus::telegram_toggle::Toggled)>>,
    /// the calloop timer of the earliest startup-row deadline and the deadline (ms) it was armed for (R-30: re-armed only on a change)
    startup_timer: Option<(RegistrationToken, u64)>,
    /// the last strip facts fed from the model (a feed only when they changed)
    strip_facts: Option<StripWindows>,
    /// Step 2.2g-presence: the telegram item's facts (unread count, the process, the window rows) and the last state fed
    pub(crate) telegram: TelegramFacts,
    /// step 3.2: the dock's models (one per panel) and the launcher list
    pub(crate) dock: super::dock_host::DockHost,
    /// a drag of another program over the dock: the seat's data device, the slot under the drag and its activation timer
    pub(crate) dnd: super::dock_dnd::DockDnd,
    /// Step 3.5: the click end of `org.sky.WindowMemory` (set in `run`) and the single writer of `digits.<output>.json` / `panel-screen.json`
    memory: Option<windowmemory::Client>,
    strip_files: Publisher,
    /// Step 4.1: the hidden tray area (SNI host, popups)
    pub(crate) tray: TrayCtl,
    /// Step 2.5: the tooltip and the right-click menu
    pub(crate) surfaces: Surfaces,
    pub(crate) wifi_popup: super::wifi_popup::WifiPopup,
    /// The panel the network menu was open on when a panel was pressed (see `OwnMenus::open_at_press`)
    pub(crate) wifi_open_at_press: Option<u32>,
    pub(crate) menu_keyboard: super::menu_keyboard::MenuKeyboard,
    pub(crate) own_menus: super::own_menu::OwnMenus,
    /// the keyboard-layout badge (`sky-osd`)
    pub(crate) osd: super::osd::Osd,
    /// The seat's text input: on while a line of the network menu is typed (`text_input.rs`).
    pub(crate) text_input: super::text_input::TextInput,
    /// 2.4b: the last verdict of the popup state (`org.sky.PopupState`), the input of every panel's underline
    popup_active: popupstate::Active,
    coalesce_armed: bool,
    /// F5a: the background readings of `panel.json` (`settings_live::start`)
    pub(crate) settings_reload: Option<super::settings_live::SettingsReload>,
    pub(crate) exit: bool,
    bus_lost: bool,
    pub(crate) session: crate::data::sessionconfig::SessionConfig,
}

impl App {
    fn new(globals: &GlobalList, qh: &QueueHandle<App>, start: Start) -> Result<App, Box<dyn Error>> {
        let compositor = CompositorState::bind(globals, qh).map_err(|e| format!("wl_compositor: {e}"))?;
        let shm = Shm::bind(globals, qh).map_err(|e| format!("wl_shm: {e}"))?;
        let mut pool = SlotPool::new(1441 * 66 * 4, &shm).map_err(|e| format!("shm pool: {e}"))?;
        let bound = Globals::bind(globals, qh)?;
        let output_devices = OutputDevices::bind::<App>(globals, qh);
        if output_devices.is_none() {
            log::warn("global-missing", &[("global", "kde_output_device_registry_v2"), ("effect", "switched-off screens are unknown")]);
        }
        let shadow_buffer = make_shadow_buffer(&mut pool);
        let env = |k: &str| std::env::var(k).ok();
        let text = match scene::load_text_engine(&env) {
            Ok(t) => Some(t),
            Err(e) => {
                // the digits of the strip cannot be drawn; everything else still works
                log::error("fonts-failed", &[("error", &e)]);
                None
            }
        };
        let start_dirs = start.dirs.clone();
        let theme_text = start.theme_text.clone();
        let inputs = SceneInputs {
            items: scene::load_items(&env, &start.theme_text),
            palette: start.palette,
            text,
            fire: FireAssets::default(),
            fixed_time: start.hooks.fixed_time,
            live: Live::load(crate::data::clock::process_env, &start.theme_text, &start.session.icon_theme),
            build_output: None,
        };
        let actions = Actions::new(&inputs.items);
        let mut surfaces = Surfaces::new(&env, &theme_text, &start.session);
        surfaces.build_shadows(&mut pool);
        Ok(App {
            registry_state: RegistryState::new(globals),
            output_state: OutputState::new(globals, qh),
            seat_state: SeatState::new(globals, qh),
            compositor,
            shm,
            pool,
            globals: bound,
            shadow_buffer,
            inputs,
            qh: qh.clone(),
            timers: None,
            hooks: start.hooks,
            panels: Vec::new(),
            readiness: crate::notify::Readiness::new(),
            state: StateModel::new(&std::env::var("HOME").unwrap_or_default()),
            power: ScreenPower::new(),
            gate: FireGate::new(),
            dpms: Vec::new(),
            output_devices,
            next_panel_id: 1,
            seat: SeatDevices::default(),
            sources: Sources::new(&env),
            actions,
            shortcuts: None,
            windows: None,
            loop_handle: None,
            telegram_toggle: None,
            startup_timer: None,
            strip_facts: None,
            telegram: TelegramFacts::default(),
            dock: super::dock_host::DockHost::new(&|k| std::env::var(k).ok()).with_theme(&|k| std::env::var(k).ok(), &theme_text, &start.session),
            dnd: super::dock_dnd::DockDnd::new(smithay_client_toolkit::data_device_manager::DataDeviceManagerState::bind(globals, qh).ok()),
            memory: None,
            strip_files: Publisher::new(&start_dirs),
            tray: TrayCtl::new(&start.theme_text, &start.session),
            surfaces,
            wifi_popup: super::wifi_popup::WifiPopup::default(),
            wifi_open_at_press: None,
            menu_keyboard: super::menu_keyboard::MenuKeyboard::default(),
            own_menus: super::own_menu::OwnMenus::default(),
            osd: super::osd::Osd::new(&env, &theme_text),
            text_input: super::text_input::TextInput::default(),
            popup_active: popupstate::Active::NONE,
            coalesce_armed: false,
            settings_reload: None,
            exit: false,
            bus_lost: false,
            session: start.session,
        })
    }

    /// Connector name of an output as the compositor announced it on that very `wl_output`.
    fn output_name(&self, output: &wl_output::WlOutput) -> Option<String> {
        self.output_state.info(output).and_then(|i| i.name).filter(|n| !n.is_empty())
    }

    pub(crate) fn roster(&self) -> Roster {
        Roster::of(self.panels.iter().map(|p| (p.label(), p.role)))
    }

    /// Create the panel of one output (idempotent per output). The role comes from the connector name; a panel whose
    /// name is not known yet is a copy until `refresh_name` learns it.
    pub(crate) fn add_panel(&mut self, qh: &QueueHandle<App>, output: wl_output::WlOutput) {
        if self.panels.iter().any(|p| p.output == output) {
            return;
        }
        let name = self.output_name(&output);
        let role = name.as_deref().map_or(Role::Copy, |n| Role::of(n, &self.hooks.internal_outputs));
        let id = self.next_panel_id;
        self.next_panel_id += 1;
        let panel =
            Panel::create(&self.globals, &self.compositor, self.shadow_buffer.as_ref(), qh, id, output, Identity { name, role });
        log::info(
            "panel-add",
            &[("panel", &id.to_string()), ("output", panel.label()), ("role", role.as_str()), ("wl_output", &panel.output.id().protocol_id().to_string())],
        );
        self.panels.push(panel);
        if let Some(n) = self.panels[self.panels.len() - 1].output_name.clone() {
            self.kickoff_output_added(&n);
            let out = self.panels[self.panels.len() - 1].output.clone();
            self.kickoff_output_rect(&n, &out);
            self.dock_changed();
        }
        if let Some(manager) = &self.globals.dpms {
            // the compositor answers with `supported`, `mode`, `done`: the start state of this screen, no probe
            let object = manager.get(&self.panels[self.panels.len() - 1].output, qh, PanelData { id });
            self.power.track(id);
            self.dpms.push((id, object));
        }
        log_roster(&self.roster());
        self.refresh_fire();
    }

    /// The logical geometry of an output (`xdg_output`: global x, y, width, height); `None` until the compositor has said both.
    pub(crate) fn output_rect(&self, output: &wl_output::WlOutput) -> Option<[i32; 4]> {
        let info = self.output_state.info(output)?;
        let (x, y) = info.logical_position?;
        let (w, h) = info.logical_size?;
        Some([x, y, w, h])
    }

    /// Tell the kickoff host where an output is now (it de-duplicates by name and rect, review R-14).
    pub(crate) fn kickoff_output_rect(&self, name: &str, output: &wl_output::WlOutput) {
        if let Some(rect) = self.output_rect(output) {
            self.kickoff_output_geometry(name, rect);
        }
    }

    /// `update_output`: the name may arrive after the announcement on a server without wl_output v4; any other change of the output (its
    /// position, its logical size) makes the strip's published files stale (step 3.5) and moves the available rect the kickoff host
    /// declared to plasmashell (R-14).
    pub(crate) fn refresh_name(&mut self, output: &wl_output::WlOutput) {
        let name = self.output_name(output);
        let Some(panel) = self.panels.iter_mut().find(|p| &p.output == output) else { return };
        panel.mark_strip_dirty();
        for follower in after_update(panel.output_name.as_deref(), name.as_deref()) {
            match follower {
                Follower::Name => self.name_panel(output, name.clone()),
                Follower::Kickoff => {
                    if let Some(known) = self.panels.iter().find(|p| &p.output == output).and_then(|p| p.output_name.as_deref()) {
                        self.kickoff_output_rect(known, output);
                    }
                }
                Follower::Dock => self.dock_changed(),
                Follower::Fullscreen => self.refresh_fire(),
                Follower::Timers => self.sync_timers(),
            }
        }
    }

    /// The panel of `output` is called `name` from now on; whoever knows it by its name is told of both.
    fn name_panel(&mut self, output: &wl_output::WlOutput, name: Option<String>) {
        let Some(panel) = self.panels.iter_mut().find(|p| &p.output == output) else { return };
        let old_name = panel.output_name.clone();
        let role = name.as_deref().map_or(Role::Copy, |n| Role::of(n, &self.hooks.internal_outputs));
        log::info("panel-named", &[("panel", &panel.id.to_string()), ("output", name.as_deref().unwrap_or("?")), ("role", role.as_str())]);
        // the old name's digits file is the helper's to delete; the memory of what was written under it is not ours to keep
        if let Some(old) = panel.output_name.as_deref() {
            self.strip_files.forget(old);
        }
        panel.output_name = name.clone();
        panel.role = role;
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        panel.output_named(&mut env);
        // R-28: a renamed output leaves the host under its old name before it is added under the new one
        if let Some(old) = &old_name {
            self.kickoff_output_removed(old);
        }
        if let Some(n) = &name {
            self.kickoff_output_added(n);
        }
        log_roster(&self.roster());
    }

    /// Destroy the panel of an output that went away.
    pub(crate) fn remove_panel_of(&mut self, output: &wl_output::WlOutput, reason: &str) {
        if let Some(id) = self.panels.iter().find(|p| &p.output == output).map(|p| p.id) {
            self.remove_panel(id, reason);
        }
    }

    fn remove_panel(&mut self, id: u32, reason: &str) {
        if self.wifi_popup.panel() == Some(id) { self.close_wifi(); }
        if self.own_menus.panel() == Some(id) { self.close_own_menu(); }
        if let Some(i) = self.panels.iter().position(|p| p.id == id) {
            let output = self.panels[i].output.clone();
            self.osd_output_gone(&output);
            self.surfaces_panel_gone(id);
            self.tray_panel_gone(id);
            self.dock_panel_gone(id);
            let panel = self.panels.remove(i);
            log::info("panel-remove", &[("panel", &id.to_string()), ("output", panel.label()), ("role", panel.role.as_str()), ("reason", reason)]);
            // the helper deletes the digits file of an output that went away; a returning output writes its file again
            if let Some(name) = panel.output_name.as_deref() {
                self.strip_files.forget(name);
            }
            if let Some(n) = &panel.output_name {
                self.kickoff_output_removed(n);
            }
            panel.destroy(&self.globals);
            if let Some(i) = self.dpms.iter().position(|(k, _)| *k == id) {
                self.dpms.remove(i).1.release();
            }
            self.power.forget(id);
            self.gate.forget(id);
            log_roster(&self.roster());
            self.dock_changed();
            self.sync_timers();
        }
    }

    // ------------------------------------------------------------------------------------------- step 1.7 inputs

    /// Verdicts of the fire on every panel; every change is one log line (`fire-visible`) and is handed to the panel (its fire and
    /// its clock run only while it is visible); the timers follow.
    fn refresh_fire(&mut self) {
        let views: Vec<(u32, String, Option<bool>)> = self
            .panels
            .iter()
            .map(|p| {
                let name = p.output_name.clone().unwrap_or_default();
                let off = self.power.is_off(p.id, p.output_name.as_deref(), &self.hooks);
                (p.id, name, off)
            })
            .collect();
        let panels: Vec<PanelView<'_>> = views.iter().map(|(key, output, screen_off)| PanelView { key: *key, output, screen_off: *screen_off }).collect();
        let changes = self.gate.refresh(&self.state, &panels);
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        for (key, paused) in changes {
            let Some(p) = self.panels.iter_mut().find(|p| p.id == key) else { continue };
            log::info(
                "fire-visible",
                &[("output", p.label()), ("visible", if paused.is_none() { "true" } else { "false" }), ("reason", paused.map_or("-", |r| r.as_str()))],
            );
            p.set_visible(paused.is_none(), &mut env);
        }
        self.sync_timers();
    }

    /// The timers follow what the panels need (idempotent; the only place that registers or removes them).
    pub(crate) fn sync_timers(&mut self) {
        // every fact that can move the strip (configure, scale, a new layout, an output named) ends here
        self.publish_strips();
        let (fire, clock) = self.panels.iter().map(Panel::wants).fold((false, false), |a, w| (a.0 || w.0, a.1 || w.1));
        // the open clock menu follows the wall second too
        let clock = clock || self.own_menus.kind() == Some(super::own_menu::MenuKind::Time);
        let items = self.panels.iter().filter_map(Panel::item_period).min();
        let loads = sources::loads_seen(&self.inputs.items, !self.panels.is_empty() && !self.power.all_off());
        if let Some(timers) = self.timers.as_mut()
            && let Err(e) = timers.sync(fire, clock, items, loads)
        {
            log::error("timer-failed", &[("error", &e)]);
        }
    }

    /// Step 3.2: the window model, the launcher list or the set of panels changed: every panel's dock model is recomputed and the rows
    /// that differ go to the dock items.
    pub(crate) fn dock_changed(&mut self) {
        let screens = self.screens();
        // the dock item's `by_screen` setting (default off, owner 08.11): only when it is on does a copy panel filter by its screen
        let by_screen = self.inputs.items.iter().find(|i| i.kind == "dock").is_some_and(|i| i.by_screen);
        let panels: Vec<super::dock_host::PanelRef> = self
            .panels
            .iter()
            .filter_map(|p| p.output_name.clone().map(|output| super::dock_host::PanelRef { output, by_screen: by_screen && p.role != Role::Main }))
            .collect();
        let empty = winmodel::Model::default();
        let model = self.windows.as_ref().map_or(&empty, |c| &c.model);
        if let Some(feed) = self.dock.update(model, &screens, &panels) {
            self.feed(Feed::Dock(Box::new(feed)));
        }
        // steps 3.3 / 3.4: the open list, menus and drag follow the rows (`changed()` / `slotGone` of DockInteractions)
        self.dock_refresh();
    }

    /// `launchers.json` was read or edited by somebody else (step 3.6): the dock's launcher rows follow.
    pub(crate) fn launchers_changed(&mut self, state: &crate::data::launchers::State) {
        if self.dock.set_launchers(state) {
            self.dock_changed();
        }
    }

    /// `KConfigWatcher::configChanged`: the files are read again through the one owner; what differs is applied here (tooltip delay,
    /// startup timeout) or by the consumers that step 2b-2 connects (font, icon theme) — the log names every field that changed.
    pub(crate) fn session_config_changed(&mut self, ev: crate::dbus::kconfig::Changed) {
        let kde_icons = ev.file == crate::dbus::kconfig::File::KdeGlobals && ev.groups.iter().any(|g| g == "Icons");
        let kde_general = ev.file == crate::dbus::kconfig::File::KdeGlobals && ev.groups.iter().any(|g| g == "General");
        if kde_general {
            crate::settings::SystemFcMatch::clear_cache();
        }
        let new = crate::data::sessionconfig::SessionConfig::read(&|k| std::env::var(k).ok());
        let mut changed = Vec::new();
        if new.font_family != self.session.font_family || new.font_pt != self.session.font_pt {
            changed.push("font");
        }
        if new.icon_theme != self.session.icon_theme {
            changed.push("icon_theme");
        }
        if new.theme_name != self.session.theme_name {
            changed.push("theme");
        }
        if new.tooltip_delay_ms != self.session.tooltip_delay_ms {
            changed.push("tooltip_delay");
            self.surfaces.set_tooltip_delay(new.tooltip_delay_ms);
        }
        if new.startup != self.session.startup {
            changed.push("startup");
            if let Some(c) = self.windows.as_mut() {
                c.model.set_startup_timeout_ms(u64::from(new.startup.timeout_secs) * 1000);
            }
        }
        log::info(
            "session-config",
            &[("file", ev.file.name()), ("groups", &ev.groups.join(",")), ("changed", &changed.join(","))],
        );
        self.session = new;
        if kde_icons || changed.iter().any(|c| matches!(*c, "font" | "icon_theme" | "theme")) {
            self.session_looks_changed();
        }
    }

    /// `KIconLoader::iconChanged` / the font change of the platform theme: every resource made from the session's font or icon theme
    /// is made again and every panel's scene is rebuilt (the same tail as a `panel.json` change, `apply_settings`).
    pub(crate) fn session_looks_changed(&mut self) {
        // The font family may have changed: drop the fc-match cache so the new family is freshly
        // resolved and stale paths for the previous family do not persist across theme changes.
        crate::settings::SystemFcMatch::clear_cache();
        let env = |k: &str| std::env::var(k).ok();
        let theme_text = self.inputs.live.theme_text().to_string();
        self.surfaces.reload_ui(&env, &theme_text, &self.session);
        self.dock.reload_ui(&env, &theme_text, &self.session);
        self.inputs.live.set_icon_theme(&self.session.icon_theme);
        self.tray.set_session(&self.session);
        self.each_panel(|p, env| p.settings_changed(env));
        self.sync_timers();
        self.dock_changed();
        log::info("session-looks-applied", &[("font", &format!("{} {}", self.session.font_family, self.session.font_pt)), ("icon_theme", &self.session.icon_theme)]);
    }

    /// `KSycoca::notifyDatabaseChanged` or a local `.desktop` filesystem event: the cached application data is
    /// dropped and every dock follows (launchertasksmodel.cpp:104, waylandtasksmodel.cpp:510).
    pub(crate) fn services_changed(&mut self) {
        // The .desktop database changed: drop the negative (and stale positive) cache so a newly
        // installed application is not stuck as "missing" until restart.
        super::plasma_window::clear_desktop_file_cache();
        let db = crate::data::appdata::ServiceDb::from_env(&|k| std::env::var(k).ok());
        log::info("services-reloaded", &[("count", &db.services().len().to_string())]);
        self.dock.reload(db);
        // the application's icon came or went with it: the theme is read again, and the bars drawn with it
        self.inputs.live.set_icon_theme(&self.session.icon_theme);
        self.each_panel(|p, env| p.settings_changed(env));
        self.sync_timers();
        self.dock_changed();
    }

    /// One fact from a data source: remembered, given to the items of every panel, the damage committed; the timers follow (the
    /// battery's bolt and blink start and stop with the reading).
    pub(crate) fn feed(&mut self, feed: Feed) {
        let audio = matches!(feed, Feed::Audio(_));
        let net = matches!(feed, Feed::Net(_));
        let weather = matches!(feed, Feed::Weather(_));
        self.inputs.live.remember(&feed);
        if audio { self.own_menu_audio_state(); }
        if net { self.own_menu_ping_state(); }
        if weather { self.own_menu_weather_state(); }
        let now_ms = (self.inputs.now() * 1000.0) as i64;
        self.each_panel(|p, env| p.feed(&feed, now_ms, env));
        // the shown tooltip of the item that took the fact follows its new text (battery, wifi, ping, audio, weather, ...)
        self.tooltip_follow();
        self.sync_timers();
    }

    /// 2.4b: popupd's verdict changed (`PopupClicks.setJson` on every `PropertiesChanged`): every panel looks at it on its own output.
    pub(crate) fn popup_changed(&mut self, active: popupstate::Active) {
        self.popup_active = active;
        self.popup_resync();
    }

    /// 2.4b: give every panel the current verdict with the position of its output (a panel that was configured after the verdict came,
    /// an output that moved: `Screen.virtualY` / `Screen.height` are bindings in the original). Idempotent: an unchanged verdict moves nothing.
    pub(crate) fn popup_resync(&mut self) {
        let active = self.popup_active;
        let geometries: Vec<_> = self
            .panels
            .iter()
            .map(|p| {
                let info = self.output_state.info(&p.output);
                let position = info.as_ref().and_then(|i| i.logical_position).unwrap_or((0, 0));
                let height = info.as_ref().and_then(|i| i.logical_size).map_or(f64::INFINITY, |s| f64::from(s.1));
                (p.id, popupstate::PanelGeometry { origin: (f64::from(position.0), f64::from(position.1)), output_y: f64::from(position.1), output_height: height })
            })
            .collect();
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        for (id, geometry) in geometries {
            if let Some(p) = self.panels.iter_mut().find(|p| p.id == id) {
                p.popup(active, geometry, &mut env);
            }
        }
    }

    /// Run `f` on every panel with a drawing environment.
    pub(crate) fn each_panel(&mut self, mut f: impl FnMut(&mut Panel, &mut DrawEnv<'_>)) {
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        for p in &mut self.panels {
            f(p, &mut env);
        }
    }

    /// Step 1.5: one input event of `src` over the surface `surface` (a panel's, else ignored).
    pub(crate) fn deliver(&mut self, surface: &wl_surface::WlSurface, src: Source, ev: Ev) {
        let now = std::time::Instant::now();
        if self.wifi_popup.surface() == Some(surface) { self.wifi_input(ev, src == Source::Touch, now); return; }
        if self.own_menus.surface() == Some(surface) { self.own_menu_input(ev, src == Source::Touch, now); return; }
        // step 4.1: the popups of the hidden tray area are surfaces of their own
        if self.tray_owns(surface) {
            self.tray_input(surface, src, ev);
            return;
        }
        // step 2.5: the right-click menu is a surface of its own, too
        if self.surfaces.menu_surface() == Some(surface) {
            self.menu_input(ev);
            return;
        }
        // steps 3.3 / 3.4: the dock's hover list and menus are surfaces of their own, too
        if self.dock_owns(surface) {
            self.dock_surface_input(surface, ev);
            return;
        }
        let Some(at) = self.panels.iter().position(|p| p.surface() == surface) else { return };
        // a press on the panel while the network menu is open closes the menu (a press on another program's window closes it
        // by taking the keyboard away, `KeyboardHandler::leave`); the click on the Wi-Fi item itself then must not open it again
        let mut close_after_press = false;
        if let Ev::Button { button, down: true, pos } = ev {
            // the panel's other menus are xdg_popups of this program too: the compositor ends a grab only for a press on another
            // program's surface, so a press on the panel ends them here, as Qt ends its open popup on a press outside it. A right
            // press then opens its own menu: one menu at a time.
            self.surfaces.menu.close();
            self.dock_close_menus();
            self.dock_press_beside_list();
            self.tray_panel_press(at, button, pos);
            self.wifi_open_at_press = self.wifi_popup.panel();
            self.own_menus.open_at_press = self.own_menus.open_on();
            close_after_press = (self.wifi_open_at_press.is_some() || self.own_menus.open_at_press.is_some())
                && self.panels[at].press_on_underlined_item(button, pos);
            if !close_after_press {
                self.close_wifi();
                self.close_own_menu();
            }
            self.press_ends_shell_popup(at, button, pos);
        }
        let id = self.panels[at].id;
        // a hover moved by a new table happened before this event: it is told first, so a leave is not followed by an old enter
        self.deliver_rehover();
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        let (effects, actions, click) = self.panels[at].input(src, ev, &mut env);
        if close_after_press {
            self.close_wifi();
            self.close_own_menu();
        }
        self.act(at, &effects);
        self.dock_effects(at, src, &effects, ev);
        self.surfaces_effects(id, &effects, ev);
        let output = self.panels[at].output_name.clone();
        for action in actions {
            match action {
                PanelAction::SwitchDesktop(n) => self.switch_desktop(output.as_deref(), n),
            }
        }
        if let Some(click) = click {
            self.tray_click(id, click);
        }
        if matches!(ev, Ev::Button { button: super::input::Button::Left, down: false, .. }) {
            self.wifi_open_at_press = None;
            self.own_menus.open_at_press = None;
        }
    }

    /// A press on panel `at` while a popup of plasmashell holds the keyboard (the launcher, the notification centre, the clipboard
    /// history, the device notifier: `Model::shell_popup_active`): the panel takes the activation for this press, as a press on
    /// another program's window does, and plasmashell hides its popup itself on losing it (`PopupPlasmaWindow`,
    /// hideOnWindowDeactivate). KWin activates a top-layer surface the moment its keyboard interactivity stops being none
    /// (`LayerShellV1Window::handleAcceptsFocusChanged`); the second commit gives the panel its resting interactivity back, and the
    /// keyboard goes on to the window used last when the click is over (`return_keyboard`). A left press on the apple is left alone: its click toggles the launcher, and a launcher hidden by the
    /// press would open again.
    fn press_ends_shell_popup(&mut self, at: usize, button: super::input::Button, pos: (f64, f64)) {
        if !self.windows.as_ref().is_some_and(|c| c.model.shell_popup_active()) {
            return;
        }
        let panel = &self.panels[at];
        if button == super::input::Button::Left && panel.kind_at(pos) == Some("apple") {
            return;
        }
        let id = panel.id;
        let keeps_keyboard = self.wifi_popup.panel() == Some(id) || self.own_menus.panel() == Some(id);
        self.take_keyboard(at);
        if !keeps_keyboard { self.drop_keyboard(id); }
        log::info("shell-popup", &[("state", "deactivated"), ("panel", &id.to_string()), ("button", button.as_str())]);
    }

    /// Global logical position of a panel's output (`xdg_output`); (0, 0) while the compositor has not said.
    pub(crate) fn origin_of(&self, panel: &Panel) -> (i32, i32) {
        self.output_state.info(&panel.output).and_then(|i| i.logical_position).unwrap_or((0, 0))
    }

    /// Step 2.1b/2.4a/M-int-5: the clicks and wheel notches of one input event do what the table says (`actions.rs`).
    fn act(&mut self, at: usize, effects: &[Effect]) {
        // Phase 1: collect click descriptors and handle wheel — immutable borrow of panels ends here.
        struct ClickDesc { key: String, kind: String, button: crate::wayland::input::Button, anchor_x: Option<f64> }
        let (clicks, wheels): (Vec<ClickDesc>, Vec<_>) = {
            let panel = &self.panels[at];
            let mut clicks = Vec::new();
            let mut wheels: Vec<(String, f64)> = Vec::new();
            for e in effects {
                match e {
                    Effect::Click { area, button, .. } => {
                        if let Some(a) = panel.areas().get(*area) {
                            clicks.push(ClickDesc { key: a.key.clone(), kind: a.kind.clone(), button: *button, anchor_x: a.anchor_x });
                        }
                    }
                    Effect::Wheel { area, steps } => {
                        if let Some(a) = panel.areas().get(*area) {
                            wheels.push((a.kind.clone(), *steps));
                        }
                    }
                    _ => {}
                }
            }
            (clicks, wheels)
        };
        // Phase 2: wheel — no launch needed, sink handles it.
        for (kind, steps) in wheels {
            if kind == "battery" { self.step_brightness(steps); } else { self.actions.wheel(&kind, steps); }
        }
        for c in clicks.iter().filter(|c| c.kind == "sni") {
            let Some(item) = self.inputs.items.iter().find(|i| i.key == c.key) else { continue };
            if item.app.is_some() && c.button == crate::wayland::input::Button::Left { continue; }
            let Some(id) = item.sni_id.clone() else { continue };
            if !self.tray.items_ref().values().any(|d| d.id == id) { continue; }
            let panel = &self.panels[at];
            let Some(placement) = panel.placement() else { continue };
            let (panel_id, layer) = (panel.id, panel.layer().clone());
            let slot = panel.areas().iter().find(|a| a.key == c.key).map(|a| a.slot);
            let Some(slot) = slot else { continue };
            self.tray_with_env(|tray, env| tray.inline_click(env, &id, panel_id, &layer, placement.scale120, slot, c.button));
        }
        // Phase 3: clicks — resolve Do, then launch if needed.
        let dos: Vec<Do> = clicks
            .iter()
            .filter(|c| c.kind != "sni")
            .map(|c| self.actions.click(&Click { key: &c.key, kind: &c.kind, button: c.button, anchor_x: c.anchor_x }))
            .collect();
        for (d, c) in dos.into_iter().zip(clicks.iter().filter(|c| c.kind != "sni")) {
            match d {
                Do::Wifi => { self.close_own_menu(); self.toggle_wifi(at, c.anchor_x.unwrap_or(0.0).round() as i32); }
                Do::Own(kind) => self.toggle_own_menu(kind, at, c.anchor_x.unwrap_or(0.0).round() as i32),
                Do::App(ref id) => {
                    let key = format!("applications:{id}");
                    if let Some(plan) = runapp::plan(self.dock.db(), &key) {
                        self.launch(at, plan);
                    }
                    // if None: plan() already logs run-app-skipped for known miss reasons
                }
                Do::Spawn(argv) => {
                    if let Some(plan) = runapp::command(argv) {
                        self.launch(at, plan);
                    } else {
                        log::warn("run-app-skipped", &[("key", c.key.as_str()), ("reason", "the command names no program")]);
                    }
                }
                Do::Shell(text) => {
                    if let Some(plan) = runapp::shell(&text) {
                        self.launch(at, plan);
                    } else {
                        log::warn("run-app-skipped", &[("key", c.key.as_str()), ("reason", "the command is empty")]);
                    }
                }
                _ => {}
            }
        }
    }

    /// Step 2.6: one of the panel's own keys was pressed.
    pub(crate) fn shortcut(&mut self, binding: &'static kglobalaccel::Binding) {
        // the mute keys are done on the shortcut worker; only menus come here
        let kglobalaccel::Does::Menu { menu, item } = binding.does else { return };
        // every menu of a key is the panel's own window: the key toggles it at the item, like a click
        let own_kind = match menu {
            "power" => Some(super::own_menu::MenuKind::Power),
            "audio" => Some(super::own_menu::MenuKind::Audio),
            "session" => Some(super::own_menu::MenuKind::Session),
            _ => None,
        };
        if menu != "wifi" && own_kind.is_none() {
            log::warn("shortcut-no-menu", &[("action", binding.action), ("menu", menu)]);
            return;
        }
        let at = self.panels.iter().position(|p| p.role == Role::Main).or(if self.panels.is_empty() { None } else { Some(0) });
        let anchor = at.and_then(|at| self.panels[at].areas().iter().find(|a| a.kind == item).and_then(|a| a.anchor_x));
        match (at, anchor) {
            (Some(at), Some(anchor)) => {
                log::info("action", &[("shortcut", binding.action), ("do", if menu == "wifi" { "wifi-menu" } else { "own-menu" })]);
                self.wifi_open_at_press = None;
                self.own_menus.open_at_press = None;
                // one menu at a time, as with a click on the bar
                self.surfaces.menu.close();
                self.dock_close_menus();
                self.tray_close("shortcut");
                // the key closes its menu on whatever screen it is
                if menu == "wifi" && self.wifi_popup.is_open() { self.close_wifi(); return; }
                if own_kind.is_some() && self.own_menus.kind() == own_kind { self.close_own_menu(); return; }
                if menu == "wifi" { self.close_own_menu(); self.toggle_wifi(at, anchor.round() as i32); }
                else if let Some(kind) = own_kind { self.toggle_own_menu(kind, at, anchor.round() as i32); }
            }
            _ => log::warn("shortcut-no-item", &[("action", binding.action), ("item", item)]),
        }
    }

    /// A click on digit `n`: `org.sky.WindowMemory.QueueSwitch(<this panel's real output name>, n)` (`main.qml:714`; P50: the original
    /// sent the applet's `Screen.name`, which was the same for every panel).
    fn switch_desktop(&mut self, output: Option<&str>, n: u32) {
        let (Some(output), Some(client)) = (output, self.memory.as_ref()) else {
            log::warn("queue-switch-skipped", &[("desktop", &n.to_string()), ("reason", if output.is_none() { "output-unnamed" } else { "no-bus-client" })]);
            return;
        };
        log::info("queue-switch", &[("output", output), ("desktop", &n.to_string())]);
        if let Err(e) = client.queue_switch(output, n) {
            // `console.warn("Sky workspace switch unavailable:", error)` (main.qml:714)
            log::warn("workspace-switch-failed", &[("error", &e.to_string())]);
        }
    }

    /// One fact from `org.sky.WindowMemory` (the worker of `dbus::windowmemory`).
    pub(crate) fn window_memory(&mut self, event: windowmemory::Event) {
        match event {
            windowmemory::Event::Owner(present) => log::info("window-memory-owner", &[("present", &present.to_string())]),
            windowmemory::Event::Desktops(text) => self.feed(Feed::Desktops(crate::data::desktops::Desktops::parse(&text))),
        }
    }

    /// Step 3.5: publish `digits.<output>.json` (every panel) and `panel-screen.json` (the main one) for the panels whose strip may have
    /// moved. A panel without a drawn scene publishes nothing (the original skips while the strip is invisible); an unnamed output waits for
    /// its name. The publisher writes a file only when its text changed.
    fn publish_strips(&mut self) {
        let mut jobs = Vec::new();
        for p in &mut self.panels {
            if let Some(cells) = p.take_strip() {
                jobs.push((p.id, p.output.clone(), p.output_name.clone(), p.role, p.dpr(), cells));
            }
        }
        for (id, output, name, role, dpr, cells) in jobs {
            let Some(name) = name else {
                // `Screen.name` empty: the QML writes `digits.screen.json`; here the name arrives with `update_output` and re-marks the strip
                if let Some(p) = self.panels.iter_mut().find(|p| p.id == id) {
                    p.mark_strip_dirty();
                }
                continue;
            };
            let Some(info) = self.output_state.info(&output) else { continue };
            let (Some(origin), Some(size)) = (info.logical_position.or(Some(info.location)), info.logical_size) else {
                log::warn("strip-publish-skipped", &[("output", &name), ("reason", "output geometry unknown")]);
                continue;
            };
            let rows = strip_files::rows(&cells, origin);
            match self.strip_files.publish_digits(&name, &rows) {
                Ok(strip_files::Wrote::Yes) => log::info("digits", &[("output", &name), ("cells", &rows.len().to_string()), ("x", &rows.first().map_or(0.0, |r| r.x).to_string())]),
                Ok(_) => {}
                Err(e) => log::error("digits-failed", &[("output", &name), ("error", &e.to_string())]),
            }
            if role == Role::Main {
                let screen = PanelScreen { name: name.clone(), x: origin.0, y: origin.1, width: size.0, height: size.1, scale: dpr };
                match self.strip_files.publish_panel_screen(&screen) {
                    Ok(strip_files::Wrote::Yes) => log::info("panel-screen", &[("output", &name), ("x", &origin.0.to_string()), ("y", &origin.1.to_string()), ("width", &size.0.to_string()), ("height", &size.1.to_string())]),
                    Ok(_) => {}
                    Err(e) => log::error("panel-screen-failed", &[("error", &e.to_string())]),
                }
            }
        }
    }

    /// Step 1.5: a source is gone (its device, capability or tool was removed): hover and held buttons end on every panel.
    pub(crate) fn reset_source(&mut self, src: Source) {
        self.deliver_rehover();
        let mut ended = Vec::new();
        self.each_panel(|p, env| ended.push((p.id, p.input_reset(src, env))));
        // the hover that ended with the device is a leave for the tooltip too (`hoverLeaveEvent` cancels its show timer)
        for (id, fx) in ended {
            // and for the dock: the window list hides
            if let Some(at) = self.panels.iter().position(|p| p.id == id) { self.dock_effects(at, src, &fx, Ev::Leave); }
            self.surfaces_effects(id, &fx, Ev::Cancel);
        }
    }

    /// One fact from the session bus.
    pub(crate) fn input(&mut self, input: Input) {
        match &input {
            Input::GenmonOwner(p) => log::info("genmon-owner", &[("present", &p.to_string())]),
            Input::ScreenSaverOwner(p) => log::info("screensaver-owner", &[("present", &p.to_string())]),
            Input::Locked(l) => log::info("locked", &[("value", &l.to_string())]),
            Input::StateJson(_) | Input::FireJson(_) => {}
        }
        let changed = self.state.apply(input);
        if changed.fire_dir {
            self.load_fire_index();
        }
        if changed.visibility {
            self.refresh_fire();
        }
    }

    /// `readFireIndex()` (IND:57-64): the index of the directory the state names, at start and whenever the directory changes.
    pub(crate) fn load_fire_index(&mut self) {
        let dir = self.state.fire_dir().clone();
        let mut index = fire::read_index(&dir);
        // the digits are drawn in the font the fire was cut for: it is loaded before anything is told about it
        if let Some(text) = self.inputs.text.as_mut()
            && !text.ensure_family(&index.family)
        {
            log::warn("fire-font-missing", &[("family", &index.family)]);
            index.family = fire::DEFAULT_FAMILY.into();
        }
        log::info("fire-dir", &[("dir", &dir.display().to_string()), ("sheets", &index.has_sheets().to_string())]);
        self.inputs.fire = FireAssets { dir, index };
        let assets = self.inputs.fire.clone();
        self.each_panel(|p, env| p.set_fire(&assets, env));
        self.sync_timers();
    }

    /// `org_kde_kwin_dpms.done` of one panel's output.
    fn dpms_done(&mut self, id: u32) {
        let change = self.power.done(id);
        let woke = change.as_ref().is_some_and(|c| c.woke());
        if let Some(c) = change {
            self.screen_changed(c);
        }
        self.refresh_fire();
        if woke {
            self.item_tick();
        }
    }

    fn screen_changed(&mut self, c: Change) {
        let label = self.panels.iter().find(|p| p.id == c.key).map(|p| p.label().to_string()).unwrap_or_default();
        log::info(if c.now_off { "screen-off" } else { "screen-on" }, &[("output", &label)]);
        if c.woke() {
            // `screen_on()`: every item runs again: the whole picture is drawn and committed once
            let Some(panel) = self.panels.iter_mut().find(|p| p.id == c.key) else { return };
            let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
            panel.redraw(&mut env);
            // the items read their sources again and tick once (the original re-ran every item at `screen_on`)
            self.sources_woke();
        }
    }

    fn panel_configure(&mut self, id: u32, serial: u32, w: u32, h: u32) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.id == id) else { return };
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        panel.configure(serial, w, h, &mut env);
        self.sync_timers();
        self.popup_resync();
        // the configure carries the panel's first commit
        self.check_ready(None);
    }

    /// Step 5.6: the unit is Type=notify; `READY=1` goes out once, when every output the app has holds a panel that is on screen
    /// (`Panel::placement`: a real size and a committed frame, so the zone is in force); no outputs is ready too (src/notify.rs). An
    /// output the compositor announced whose panel does not exist yet counts as not placed; `leaving` is an output that is being
    /// destroyed (sctk still lists it while `output_destroyed` runs). Asked at the events that can make it true: after the setup, after a
    /// panel's configure, after a panel is removed, and when a first frame that found no buffer is committed by its retry.
    pub(crate) fn check_ready(&mut self, leaving: Option<&wl_output::WlOutput>) {
        if self.readiness.announced() {
            return;
        }
        let placed = |output: &wl_output::WlOutput| self.panels.iter().any(|p| &p.output == output && p.placement().is_some());
        let outputs: Vec<bool> = self.output_state.outputs().filter(|o| leaving != Some(o)).map(|o| placed(&o)).collect();
        let panels = self.panels.iter().map(|p| p.placement().is_some());
        if self.readiness.check(outputs.into_iter().chain(panels)) && !crate::notify::send_ready() {
            self.readiness.failed();
        }
    }

    fn panel_scale(&mut self, id: u32, scale120: u32) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.id == id) else { return };
        let surface = panel.surface().clone();
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        panel.set_scale(scale120, &mut env);
        self.pointer_scale_changed(&surface, scale120);
        self.sync_timers();
    }

    /// A frame callback: the previous animation commit was shown, deferred damage may go.
    fn frame_done(&mut self, id: u32, wait: u32) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.id == id) else { return };
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh, tray_entries: self.tray.entries_ref(), tray_items: self.tray.items_ref() };
        panel.frame_done(wait, &mut env);
        // the retry of a first frame that found no buffer is a first commit too
        self.check_ready(None);
    }
}

// ---------------------------------------------------------------------------------------------- protocol events

impl Dispatch2<ZwlrLayerSurfaceV1, App> for PanelData {
    fn event(&self, app: &mut App, _: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, _: &Connection, qh: &QueueHandle<App>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                app.panel_configure(self.id, serial, width, height);
            }
            // the compositor closed the surface: the panel's state goes whole, and if the output is still announced the panel is created
            // again once by the same path as for a new output (review A4); a gone output returns as a new wl_output global
            zwlr_layer_surface_v1::Event::Closed => app.panel_closed(qh, self.id),
        }
    }
}

impl Dispatch2<OrgKdeKwinDpms, App> for PanelData {
    fn event(&self, app: &mut App, _: &OrgKdeKwinDpms, event: org_kde_kwin_dpms::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            org_kde_kwin_dpms::Event::Supported { supported } => {
                // virtual/nested outputs say 0; `mode` is pushed all the same (dpms.xml), so nothing depends on it
                log::info("dpms-supported", &[("panel", &self.id.to_string()), ("supported", &supported.to_string())]);
            }
            org_kde_kwin_dpms::Event::Mode { mode } => app.power.mode(self.id, mode),
            org_kde_kwin_dpms::Event::Done => app.dpms_done(self.id),
        }
    }
}

impl Dispatch2<wl_callback::WlCallback, App> for FrameData {
    fn event(&self, app: &mut App, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wl_callback::Event::Done { .. } = event {
            app.frame_done(self.id, self.wait);
        }
    }
}

impl App {
    pub(crate) fn sync_menu_frame(&mut self, now: std::time::Instant) {
        let due = self.menu_frame_due(now);
        if let Some(timers) = self.timers.as_mut() && let Err(e) = timers.frame_at(due) {
            log::error("timer-failed", &[("error", &e)]);
        }
    }
}

impl Ticks for App {
    fn menu_frame(&mut self) -> Option<std::time::Instant> {
        // a paint arms the frame source; while that source itself fires, what this returns arms it
        if let Some(timers) = self.timers.as_mut() { timers.frame_firing(true, true); }
        self.own_menu_paint();
        if self.wifi_popup.is_open() { self.wifi_paint(); }
        let due = self.menu_frame_due(std::time::Instant::now());
        if let Some(timers) = self.timers.as_mut() { timers.frame_firing(false, due.is_some()); }
        due
    }
    fn fire_tick(&mut self) {
        self.each_panel(|p, env| p.fire_tick(env));
    }

    fn clock_tick(&mut self) {
        let now = self.inputs.now();
        self.each_panel(|p, env| p.clock_tick(now, env));
        // the clock's and the date's tooltip texts are functions of the wall time (a new day)
        self.tooltip_follow();
        self.own_menu_time_tick();
    }

    fn clock_jumped(&mut self) {
        self.weather_clock_moved();
        // the items' tick itself comes from the frame loop (`ClockWake::items`)
        if let Some(timers) = self.timers.as_mut()
            && let Err(e) = timers.realign_items()
        {
            log::error("timer-failed", &[("error", &e)]);
        }
    }

    fn item_tick(&mut self) {
        let now_ms = (self.inputs.now() * 1000.0) as i64;
        self.each_panel(|p, env| p.item_tick(now_ms, env));
    }

    fn gpu_tick(&mut self) {
        self.gpu_pass();
    }

    fn proc_tick(&mut self, first: bool) {
        self.proc_pass(first);
    }
}

impl Dispatch2<WpFractionalScaleV1, App> for PanelData {
    fn event(&self, app: &mut App, _: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            app.panel_scale(self.id, scale);
        }
    }
}

impl Dispatch2<ExtBackgroundEffectManagerV1, App> for BlurManagerData {
    fn event(&self, _: &mut App, _: &ExtBackgroundEffectManagerV1, _: ext_background_effect_manager_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        // capabilities: KWin advertises blur; a compositor without it would reject set_blur_region, none is supported here
    }
}

impl<I: Proxy> Dispatch2<I, App> for Plain {
    fn event(&self, _: &mut App, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<App>) {}
}

// ---------------------------------------------------------------------------------------------- sctk handlers

impl CompositorHandler for App {
    // the integer scale is never used: the logical size goes through wp_viewport and the physical one through
    // wp_fractional_scale (R5 2.1)
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(App);
smithay_client_toolkit::delegate_dispatch2!(App);

impl App {
    /// Step 2.2g-presence: a new state of the telegram item (from the Unity worker or the window model), fed once per real change.
    pub(crate) fn telegram_fed(&mut self, state: Option<TelegramState>) {
        let Some(state) = state else { return };
        let tri = |v: Option<bool>| v.map_or("unknown", |b| if b { "yes" } else { "no" });
        log::info(
            "telegram",
            &[("count", &state.count.to_string()), ("running", &format!("{:?}", state.running).to_lowercase()), ("windows", tri(self.telegram.windows())), ("process", tri(self.telegram.client())), ("art", &format!("{:?}", state.art()))],
        );
        self.feed(Feed::Telegram(state));
    }
}

impl OutputDevicesHost for App {
    fn output_devices(&mut self) -> Option<&mut OutputDevices> {
        self.output_devices.as_mut()
    }
}

impl WindowsHost for App {
    fn windows(&mut self) -> Option<&mut WindowsClient> {
        self.windows.as_mut()
    }

    /// Every enabled output with its logical geometry (`xdg_output`); an output that has not announced it yet is left out.
    fn screens(&self) -> Vec<winmodel::Screen> {
        self.output_state
            .outputs()
            .filter_map(|o| {
                let info = self.output_state.info(&o)?;
                let (x, y) = info.logical_position?;
                let (w, h) = info.logical_size?;
                Some(winmodel::Screen { name: info.name.filter(|n| !n.is_empty())?, rect: winmodel::Rect::new(x, y, w, h) })
            })
            .collect()
    }

    /// After a batch of changes: one timer for the earliest startup row (events, not polls); nothing is armed while there are none.
    fn windows_changed(&mut self, _changes: &[winmodel::Change]) {
        self.dock_changed();
        // the workspace strip: cell count, occupied, urgent, current (the facts the dock plasmoid's TasksModel / VirtualDesktopInfo gave)
        if let Some(client) = self.windows.as_ref() {
            let (count, occupied, urgent, current) = client.model.strip_facts(&self.screens());
            let facts = StripWindows { count, occupied, urgent, current };
            if self.strip_facts.as_ref() != Some(&facts) {
                self.strip_facts = Some(facts.clone());
                let bits = |v: &[bool]| v.iter().map(|b| if *b { '1' } else { '0' }).collect::<String>();
                log::info(
                    "strip-facts",
                    &[("count", &facts.count.to_string()), ("occupied", &bits(&facts.occupied)), ("urgent", &bits(&facts.urgent)), ("current", &facts.current.map_or("-".to_string(), |c| c.to_string()))],
                );
                self.feed(Feed::StripWindows(facts));
            }
        }
        // telegram (2.2g-presence): is there a Telegram window row? (no timer, no poll: the model changed)
        if let Some(client) = self.windows.as_ref() {
            let running = telegram::windows_running(&client.model, &self.screens());
            let fed = self.telegram.set_windows(running);
            self.telegram_fed(fed);
        }
        let (Some(handle), Some(client)) = (self.loop_handle.clone(), self.windows.as_ref()) else { return };
        let next = client.model.next_startup_deadline();
        // one model event per frame during a window drag: the timer already waits for this very deadline (R-30), nothing to do
        if next == self.startup_timer.as_ref().map(|(_, armed)| *armed) {
            return;
        }
        if let Some((token, _)) = self.startup_timer.take() {
            handle.remove(token);
        }
        let Some(deadline) = next else { return };
        let wait = std::time::Duration::from_millis(deadline.saturating_sub(client.now_ms()));
        match handle.insert_source(Timer::from_duration(wait), |_, _, app: &mut App| {
            app.startup_timer = None;
            let screens = app.screens();
            if let Some(client) = app.windows.as_mut() {
                let changes = client.expire_startups(&screens);
                if !changes.is_empty() {
                    app.windows_changed(&changes);
                }
            }
            TimeoutAction::Drop
        }) {
            Ok(token) => self.startup_timer = Some((token, deadline)),
            Err(e) => log::error("timer-failed", &[("error", &e.to_string())]),
        }
    }

    fn schedule_coalesce(&mut self) {
        if self.coalesce_armed {
            return;
        }
        if let Some(handle) = self.loop_handle.clone() {
            self.coalesce_armed = true;
            let _ = handle.insert_idle(|app: &mut App| {
                app.coalesce_armed = false;
                super::plasma_window::flush(app);
            });
        } else {
            super::plasma_window::flush(self);
        }
    }
}

// ---------------------------------------------------------------------------------------------- run

/// A run of the panel that has something to prove: the build was just switched to, and the previous one waits (`update::Trial`).
pub trait Proving {
    /// how long the panel has to work
    fn time(&self) -> std::time::Duration;
    /// it did
    fn passed(&self);
    /// The run ended before that for a reason that says nothing about the build.
    fn stopped(&self);
}

/// Connect, bind, and run until a signal or a lost connection. Blocks in the poll with no timeout unless a visible panel has a
/// running fire (60 ms) or a clock (wall second): nothing else wakes the loop.
pub fn run(trial: Option<Box<dyn Proving>>) -> Result<(), Box<dyn Error>> {
    let trial: Option<std::rc::Rc<dyn Proving>> = trial.map(Into::into);
    // First: from here on a stop waits for the loop, which gives back what the panel holds (the shortcuts, the mute keys: P365).
    let ending = Ending::take(&[libc::SIGINT, libc::SIGTERM]).map_err(|e| format!("signals: {e}"))?;
    let _instance = match crate::instance::claim() {
        Ok(crate::instance::Claim::Ours(g)) => g,
        Ok(crate::instance::Claim::Taken { pid }) => {
            log::info("second-instance", &[("name", crate::instance::NAME), ("owner_pid", &pid.map_or("unknown".to_string(), |p| p.to_string()))]);
            if let Some(trial) = &trial {
                trial.stopped();
            }
            eprintln!("sky-panel: another panel already owns {} (pid {}); nothing started", crate::instance::NAME, pid.map_or("unknown".into(), |p| p.to_string()));
            return Ok(());
        }
        Err(e) => return Err(format!("cannot claim {}: {e}", crate::instance::NAME).into()),
    };
    // ready by the time the first icon is drawn
    crate::render::icons::foreign::warm_up();
    let (start, reset) = Start::prepare(&|k| std::env::var(k).ok())?;
    log::info("start", &[("pid", &std::process::id().to_string()), ("hooks", &start.hooks.active().join(","))]);
    for path in &reset.removed {
        log::info("reset-removed", &[("file", &path.display().to_string())]);
    }
    for (path, e) in &reset.failed {
        log::warn("reset-failed", &[("file", &path.display().to_string()), ("error", &e.to_string())]);
    }
    let conn = Connection::connect_to_env().map_err(|e| format!("cannot connect to the Wayland compositor: {e}"))?;
    let (globals, event_queue) = registry_queue_init::<App>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = event_queue.handle();
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let handle = event_loop.handle();
    let (bus_tx, bus_rx): (_, Channel<(&'static str, String)>) = channel::channel();
    handle
        .insert_source(bus_rx, |event, _, app: &mut App| {
            if let channel::Event::Msg((worker, reason)) = event {
                log::error("bus-lost", &[("worker", worker), ("reason", &reason)]);
                app.bus_lost = true;
                app.exit = true;
            }
        })
        .map_err(|e| format!("bus-loss channel: {e}"))?;
    let bus_reported = std::sync::atomic::AtomicBool::new(false);
    crate::dbus::set_bus_lost(move |worker, reason| {
        if !bus_reported.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let _ = bus_tx.send((worker, reason.to_string()));
        }
    });
    let mut app = App::new(&globals, &qh, start)?;
    app.load_fire_index();
    app.timers = Some(Timers::new(handle.clone()));
    app.surfaces.set_loop(handle.clone());
    app.dock.set_loop(handle.clone());
    app.loop_handle = Some(handle.clone());
    ending.insert(&handle, |_, app: &mut App| app.exit = true).map_err(|e| format!("signal source: {e}"))?;
    app.own_menus.power.ensure_worker(&handle);
    app.own_menus.audio.ensure_worker(&handle);
    app.own_menus.weather.ensure_worker(&handle);
    app.weather_sky_setting();
    app.own_menus.time.ensure_worker(&handle);
    app.own_menus.time.set_look(&app.inputs.live);
    // The Wi-Fi model lives from the start, not from the menu's first opening: a refused password or a failure has to be acted on
    // while the menu was never opened (live run 06.12: NetworkManager retried a changed key and asked Plasma's agent, nobody heard it).
    app.wifi_popup.ensure_worker(&handle);
    // step 3.1: the window model; the compositor without window management is a log line, not a failure
    match WindowsClient::bind::<App>(&globals, &qh, &|k| std::env::var(k).ok(), app.session.startup) {
        Ok(client) => app.windows = Some(client),
        Err(e) => log::warn("windows-unavailable", &[("error", &e)]),
    }
    WaylandSource::new(conn, event_queue)
        .insert(handle.clone())
        .map_err(|e| format!("wayland source: {e}"))?;
    // session-bus facts (genmond state, fire dir, ScreenSaver): one worker thread blocks on the bus, the loop wakes per message
    let (tx, rx): (_, Channel<Input>) = channel::channel();
    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(input) = event {
                app.input(input);
            }
        })
        .map_err(|e| format!("bus channel: {e}"))?;
    if let Err(e) = genmon_state::spawn(Box::new(move |input| {
        // the loop is gone only when the process is stopping
        let _ = tx.send(input);
    })) {
        log::error("dbus-worker-failed", &[("worker", "genmon-state"), ("error", &e.to_string())]);
    }
    // step 3.5: the helper's desktops and the click end of QueueSwitch; one more worker, one more channel
    let (tx, rx): (_, Channel<windowmemory::Event>) = channel::channel();
    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(event) = event {
                app.window_memory(event);
            }
        })
        .map_err(|e| format!("window-memory channel: {e}"))?;
    match windowmemory::spawn(Box::new(move |event| {
        let _ = tx.send(event);
    })) {
        Ok((client, _worker)) => app.memory = Some(client),
        Err(e) => log::error("dbus-worker-failed", &[("worker", "window-memory"), ("error", &e.to_string())]),
    }
    // step 2b-1: session config notifications from KConfigWatcher
    let (tx, rx): (_, Channel<crate::dbus::kconfig::Changed>) = channel::channel();
    let (services_tx, services_rx): (_, Channel<()>) = channel::channel();
    handle
        .insert_source(services_rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(()) = event {
                app.services_changed();
            }
        })
        .map_err(|e| format!("services channel: {e}"))?;
    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(ev) = event {
                app.session_config_changed(ev);
            }
        })
        .map_err(|e| format!("kconfig channel: {e}"))?;
    if let Err(e) = crate::dbus::kconfig::spawn_with_services(Box::new(move |ev| {
        let _ = tx.send(ev);
    }), Box::new(move || { let _ = services_tx.send(()); })) {
        log::error("dbus-worker-failed", &[("worker", "kconfig"), ("error", &e.to_string())]);
    }
    // the dock's Telegram click without a listed window: a toggle thread per click, its result comes back here (the loop starts Telegram)
    let (tx, rx): (_, Channel<(usize, crate::dbus::telegram_toggle::Toggled)>) = channel::channel();
    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg((at, toggled)) = event {
                app.telegram_toggled(at, toggled);
            }
        })
        .map_err(|e| format!("telegram-toggle channel: {e}"))?;
    app.telegram_toggle = Some(tx);
    sources::start(&handle, &mut app, &|k| std::env::var(k).ok());
    // the panel's own global shortcuts: the service's key presses come over the bus on a worker thread
    let (tx, rx): (_, Channel<&'static kglobalaccel::Binding>) = channel::channel();
    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(binding) = event {
                app.shortcut(binding);
            }
        })
        .map_err(|e| format!("shortcut channel: {e}"))?;
    let mute_control = app.sources.mute_control();
    match kglobalaccel::spawn(Box::new(move |binding| {
        let _ = tx.send(binding);
    }), mute_control) {
        Ok(s) => app.shortcuts = Some(s),
        Err(e) => log::error("dbus-worker-failed", &[("worker", "global-shortcuts"), ("error", &e.to_string())]),
    }
    app.tray_start(&handle);

    // the setup is over: with no output at all the panel is ready now; outputs are waited for through their panels
    app.check_ready(None);
    // The end of the trial is a moment of this very run, known from its beginning: one timer, once.
    if let Some(trial) = trial.clone()
        && let Err(e) = handle.insert_source(Timer::from_duration(trial.time()), move |_, _, _: &mut App| {
            trial.passed();
            TimeoutAction::Drop
        })
    {
        log::error("timer-failed", &[("error", &e.to_string())]);
    }
    while !app.exit {
        event_loop.dispatch(None, &mut app).map_err(|e| format!("event loop: {e}"))?;
        // a layout that changed under a still pointer in this dispatch: its hover leave / enter reach the tooltip now
        app.deliver_rehover();
        app.return_keyboard();
    }
    // A signal to a panel that is up is a stop in good order (a restart by hand, the end of the session). One that comes before the
    // panel was ready may be the unit's start timeout: that start stays counted, and one such start does not cost the build its place.
    if let Some(trial) = &trial
        && !app.bus_lost
        && app.readiness.announced()
    {
        trial.stopped();
    }
    app.osd.destroy();
    for panel in std::mem::take(&mut app.panels) {
        panel.destroy(&app.globals);
    }
    log::info("stop", &[("reason", if app.bus_lost { "bus-lost" } else { "signal" })]);
    if app.bus_lost { Err("session bus lost".into()) } else { Ok(()) }
}
