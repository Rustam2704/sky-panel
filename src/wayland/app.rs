//! Application state, protocol dispatch and the event loop (calloop; the loop sleeps until the compositor, the bus or a signal
//! wakes it; the only timers are the fire clock and the wall-second clock of step 1.4, registered while a visible panel needs
//! them: `App::sync_timers`).

use std::error::Error;

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::OutputState;
use calloop::channel::{self, Channel};
use calloop::signals::{Signal, Signals};
use calloop::EventLoop;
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
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::input::{Ev, Source};
use super::layer::{make_shadow_buffer, DrawEnv, Identity, Panel};
use super::seat::SeatDevices;
use super::sources::{self, Sources};
use super::output::{log_roster, Role, Roster};
use super::protocols::dpms::client::org_kde_kwin_dpms::{self, OrgKdeKwinDpms};
use super::protocols::dpms::client::org_kde_kwin_dpms_manager::OrgKdeKwinDpmsManager;
use super::protocols::layer_shell::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1};
use super::protocols::shadow::client::org_kde_kwin_shadow_manager::OrgKdeKwinShadowManager;
use super::protocols::slide::client::org_kde_kwin_slide_manager::OrgKdeKwinSlideManager;
use crate::data::fire;
use crate::data::screen::{Change, ScreenPower};
use crate::data::state::{FireGate, Input, PanelView, StateModel};
use crate::dbus::genmon_state;
use crate::log;
use crate::items::{scene, Feed, FireAssets, Live, SceneInputs};
use crate::render::frameloop::{Ticks, Timers};
use crate::start::{Hooks, Start};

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
        Ok(Globals { layer_shell, viewporter, fractional, blur, shadow, slide, cursor_shape, dpms, tablet })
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
    qh: QueueHandle<App>,
    /// The loop's timers (set in `run`); registered only while a panel needs them.
    timers: Option<Timers<App>>,
    /// Test hooks of this run (step 1.8); read by the steps that own the hooked inputs.
    pub hooks: Hooks,
    pub(crate) panels: Vec<Panel>,
    /// Step 1.7: what the session bus and the compositor say about the fire (built fresh at start).
    pub(crate) state: StateModel,
    pub(crate) power: ScreenPower,
    gate: FireGate,
    /// the DPMS object of each panel's output (panel id, object)
    dpms: Vec<(u32, OrgKdeKwinDpms)>,
    next_panel_id: u32,
    /// Step 1.5: pointer, touch and tablet tools of the seat (devices appear and go at runtime).
    pub(crate) seat: SeatDevices,
    /// Stage 2: the state of the data sources that is not in the items (started in `run`)
    pub(crate) sources: Sources,
    pub(crate) exit: bool,
}

impl App {
    fn new(globals: &GlobalList, qh: &QueueHandle<App>, start: Start) -> Result<App, Box<dyn Error>> {
        let compositor = CompositorState::bind(globals, qh).map_err(|e| format!("wl_compositor: {e}"))?;
        let shm = Shm::bind(globals, qh).map_err(|e| format!("wl_shm: {e}"))?;
        let mut pool = SlotPool::new(1441 * 66 * 4, &shm).map_err(|e| format!("shm pool: {e}"))?;
        let bound = Globals::bind(globals, qh)?;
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
        let inputs = SceneInputs {
            items: scene::load_items(&env, &start.theme_text),
            palette: start.palette,
            text,
            fire: FireAssets::default(),
            fixed_time: start.hooks.fixed_time,
            live: Live::load(crate::data::clock::process_env, &start.theme_text),
        };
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
            state: StateModel::new(&std::env::var("HOME").unwrap_or_default()),
            power: ScreenPower::new(),
            gate: FireGate::new(),
            dpms: Vec::new(),
            next_panel_id: 1,
            seat: SeatDevices::default(),
            sources: Sources::new(&env),
            exit: false,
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
        if let Some(manager) = &self.globals.dpms {
            // the compositor answers with `supported`, `mode`, `done`: the start state of this screen, no probe
            let object = manager.get(&self.panels[self.panels.len() - 1].output, qh, PanelData { id });
            self.power.track(id);
            self.dpms.push((id, object));
        }
        log_roster(&self.roster());
        self.refresh_fire();
    }

    /// `update_output`: the name may arrive after the announcement on a server without wl_output v4.
    pub(crate) fn refresh_name(&mut self, output: &wl_output::WlOutput) {
        let name = self.output_name(output);
        let Some(panel) = self.panels.iter_mut().find(|p| &p.output == output) else { return };
        if panel.output_name == name || name.is_none() {
            return;
        }
        let role = name.as_deref().map_or(Role::Copy, |n| Role::of(n, &self.hooks.internal_outputs));
        log::info("panel-named", &[("panel", &panel.id.to_string()), ("output", name.as_deref().unwrap_or("?")), ("role", role.as_str())]);
        panel.output_name = name;
        panel.role = role;
        log_roster(&self.roster());
        // the fullscreen list names outputs: a late name can change the verdict
        self.refresh_fire();
    }

    /// Destroy the panel of an output that went away.
    pub(crate) fn remove_panel_of(&mut self, output: &wl_output::WlOutput, reason: &str) {
        if let Some(id) = self.panels.iter().find(|p| &p.output == output).map(|p| p.id) {
            self.remove_panel(id, reason);
        }
    }

    fn remove_panel(&mut self, id: u32, reason: &str) {
        if let Some(i) = self.panels.iter().position(|p| p.id == id) {
            let panel = self.panels.remove(i);
            log::info("panel-remove", &[("panel", &id.to_string()), ("output", panel.label()), ("role", panel.role.as_str()), ("reason", reason)]);
            panel.destroy(&self.globals);
            if let Some(i) = self.dpms.iter().position(|(k, _)| *k == id) {
                self.dpms.remove(i).1.release();
            }
            self.power.forget(id);
            self.gate.forget(id);
            log_roster(&self.roster());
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
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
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
    fn sync_timers(&mut self) {
        let (fire, clock) = self.panels.iter().map(Panel::wants).fold((false, false), |a, w| (a.0 || w.0, a.1 || w.1));
        let items = self.panels.iter().filter_map(Panel::item_period).min();
        if let Some(timers) = self.timers.as_mut()
            && let Err(e) = timers.sync(fire, clock, items)
        {
            log::error("timer-failed", &[("error", &e)]);
        }
    }

    /// One fact from a data source: remembered, given to the items of every panel, the damage committed; the timers follow (the
    /// battery's bolt and blink start and stop with the reading).
    pub(crate) fn feed(&mut self, feed: Feed) {
        self.inputs.live.remember(&feed);
        let now_ms = (self.inputs.now() * 1000.0) as i64;
        self.each_panel(|p, env| p.feed(&feed, now_ms, env));
        self.sync_timers();
    }

    /// Run `f` on every panel with a drawing environment.
    fn each_panel(&mut self, mut f: impl FnMut(&mut Panel, &mut DrawEnv<'_>)) {
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
        for p in &mut self.panels {
            f(p, &mut env);
        }
    }

    /// Step 1.5: one input event of `src` over the surface `surface` (a panel's, else ignored).
    pub(crate) fn deliver(&mut self, surface: &wl_surface::WlSurface, src: Source, ev: Ev) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.surface() == surface) else { return };
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
        panel.input(src, ev, &mut env);
    }

    /// Step 1.5: a source is gone (its device, capability or tool was removed): hover and held buttons end on every panel.
    pub(crate) fn reset_source(&mut self, src: Source) {
        self.each_panel(|p, env| p.input_reset(src, env));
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
        let index = fire::read_index(&dir);
        log::info("fire-dir", &[("dir", &dir.display().to_string()), ("sheets", &index.has_sheets().to_string())]);
        self.inputs.fire = FireAssets { dir, index };
        let assets = self.inputs.fire.clone();
        self.each_panel(|p, env| p.set_fire(&assets, env));
        self.sync_timers();
    }

    /// `org_kde_kwin_dpms.done` of one panel's output.
    fn dpms_done(&mut self, id: u32) {
        let change = self.power.done(id);
        if let Some(c) = change {
            self.screen_changed(c);
        }
        self.refresh_fire();
    }

    fn screen_changed(&mut self, c: Change) {
        let label = self.panels.iter().find(|p| p.id == c.key).map(|p| p.label().to_string()).unwrap_or_default();
        log::info(if c.now_off { "screen-off" } else { "screen-on" }, &[("output", &label)]);
        if c.woke() {
            // `screen_on()`: every item runs again: the whole picture is drawn and committed once
            let Some(panel) = self.panels.iter_mut().find(|p| p.id == c.key) else { return };
            let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
            panel.redraw(&mut env);
            // the items read their sources again and tick once (the original re-ran every item at `screen_on`)
            self.sources_woke();
            self.item_tick();
        }
    }

    fn panel_configure(&mut self, id: u32, serial: u32, w: u32, h: u32) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.id == id) else { return };
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
        panel.configure(serial, w, h, &mut env);
        self.sync_timers();
    }

    fn panel_scale(&mut self, id: u32, scale120: u32) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.id == id) else { return };
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
        panel.set_scale(scale120, &mut env);
        self.sync_timers();
    }

    /// A frame callback: the previous animation commit was shown, deferred damage may go.
    fn frame_done(&mut self, id: u32, wait: u32) {
        let Some(panel) = self.panels.iter_mut().find(|p| p.id == id) else { return };
        let mut env = DrawEnv { compositor: &self.compositor, pool: &mut self.pool, inputs: &mut self.inputs, qh: &self.qh };
        panel.frame_done(wait, &mut env);
    }
}

// ---------------------------------------------------------------------------------------------- protocol events

impl Dispatch2<ZwlrLayerSurfaceV1, App> for PanelData {
    fn event(&self, app: &mut App, _: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                app.panel_configure(self.id, serial, width, height);
            }
            // the compositor closed the surface (output removed): the panel goes with it, nothing is recreated here;
            // a returning output arrives as a new wl_output global
            zwlr_layer_surface_v1::Event::Closed => app.remove_panel(self.id, "closed"),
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

impl Ticks for App {
    fn fire_tick(&mut self) {
        self.each_panel(|p, env| p.fire_tick(env));
    }

    fn clock_tick(&mut self) {
        let now = self.inputs.now();
        self.each_panel(|p, env| p.clock_tick(now, env));
    }

    fn item_tick(&mut self) {
        let now_ms = (self.inputs.now() * 1000.0) as i64;
        self.each_panel(|p, env| p.item_tick(now_ms, env));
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

// ---------------------------------------------------------------------------------------------- run

/// Connect, bind, and run until a signal or a lost connection. Blocks in the poll with no timeout unless a visible panel has a
/// running fire (60 ms) or a clock (wall second): nothing else wakes the loop.
pub fn run() -> Result<(), Box<dyn Error>> {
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
    let mut app = App::new(&globals, &qh, start)?;
    app.load_fire_index();

    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new().map_err(|e| format!("event loop: {e}"))?;
    let handle = event_loop.handle();
    app.timers = Some(Timers::new(handle.clone()));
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
    sources::start(&handle, &mut app, &|k| std::env::var(k).ok());
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM]).map_err(|e| format!("signals: {e}"))?;
    handle
        .insert_source(signals, |_, _, app: &mut App| app.exit = true)
        .map_err(|e| format!("signal source: {e}"))?;

    while !app.exit {
        event_loop.dispatch(None, &mut app).map_err(|e| format!("event loop: {e}"))?;
    }
    for panel in std::mem::take(&mut app.panels) {
        panel.destroy(&app.globals);
    }
    log::info("stop", &[("reason", "signal")]);
    Ok(())
}
