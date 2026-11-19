//! The keyboard-layout badge (`sky-osd`, desktop-hosts/spectre/bin/sky-osd) as a surface of the panel (plan OSD-P, 1.1 and 4).
//!
//! The model is `data::layout_osd`; this file is the window and the glue: the file watch of `sky-layout`, `sky-layout-input` and
//! `sky-genmon/active-screen` (one inotify fd, no debounce), KWin's layout signal from the panel's keyboard worker
//! (`sources::ensure_keyboard`), one layer surface per show (overlay, namespace `sky-osd`, centred: no anchor, exclusive zone -1, no
//! keyboard, an empty input region), and the one-shot hide timer. A hidden badge keeps no Wayland object.

pub mod paint;
#[cfg(test)]
mod tests;

use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};
use smithay_client_toolkit::compositor::Region;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_output::WlOutput, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{self, WpFractionalScaleV1};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use super::app::{App, Plain};
use super::output::Role;
use super::protocols::layer_shell::client::zwlr_layer_shell_v1::Layer;
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1};
use super::surfaces;
use crate::data::layout_osd::{self, Input, Look, Model, OsdTheme, Out, Paths};
use crate::log;
use crate::render::vector::fade;

/// `zwlr_layer_surface_v1.keyboard_interactivity.none`.
const KEYBOARD_NONE: u32 = 0;
/// `scale120` of a badge on no known output (the compositor's `preferred_scale` follows).
const SCALE_ONE: u32 = 120;

/// The user data of the badge's layer surface and fractional scale: `generation` = the show it belongs to (a late event of a destroyed
/// badge is ignored).
pub struct OsdData {
    pub generation: u32,
}

impl Dispatch2<ZwlrLayerSurfaceV1, App> for OsdData {
    fn event(&self, app: &mut App, _: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => app.osd_configure(self.generation, serial, width, height),
            zwlr_layer_surface_v1::Event::Closed => app.osd_closed(self.generation),
        }
    }
}

impl Dispatch2<WpFractionalScaleV1, App> for OsdData {
    fn event(&self, app: &mut App, _: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            app.osd_scale(self.generation, scale);
        }
    }
}

/// The Wayland objects of the badge on screen.
struct Win {
    generation: u32,
    output: Option<WlOutput>,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    fractional: Option<WpFractionalScaleV1>,
    scale120: u32,
    configured: bool,
    buffer: Option<Buffer>,
}

impl Win {
    /// Children first, as `Panel::destroy`.
    fn destroy(self) {
        if let Some(f) = self.fractional {
            f.destroy();
        }
        self.viewport.destroy();
        self.layer.destroy();
        self.surface.destroy();
        drop(self.buffer);
    }
}

pub struct Osd {
    /// None when the theme could not be read (one log line; no badge ever)
    model: Option<Model>,
    paths: Paths,
    hide_ms: u64,
    handle: Option<LoopHandle<'static, App>>,
    timer: Option<RegistrationToken>,
    /// the font family the badge is drawn in and its geometry, found and measured once at the first show
    face: Option<(String, paint::Geom)>,
    win: Option<Win>,
    /// what the visible badge shows (a move re-creates it on another output)
    shown: Option<(String, Look)>,
    generation: u32,
}

impl Osd {
    /// Reads the active screen `Model::new` needs (sky-osd:110-114), before any watch is set up. `sky-layout` is not read: the start
    /// layout is KWin's answer to the panel's keyboard worker (`Input::Current`), the file can be a previous session's.
    pub fn new(env: &dyn Fn(&str) -> Option<String>, theme_text: &str) -> Osd {
        let paths = Paths::from_env(env);
        let model = match OsdTheme::from_json(theme_text) {
            Ok(theme) => {
                let active = std::fs::read_to_string(&paths.active).ok();
                Some(Model::new(theme, active.as_deref()))
            }
            Err(e) => {
                log::error("osd-theme-invalid", &[("error", &e), ("effect", "no layout badge")]);
                None
            }
        };
        Osd { model, paths, hide_ms: layout_osd::hide_ms(env), handle: None, timer: None, face: None, win: None, shown: None, generation: 0 }
    }

    /// The process ends: the window objects go, the timer is removed.
    pub fn destroy(&mut self) {
        self.cancel();
        if let Some(w) = self.win.take() {
            w.destroy();
        }
        self.shown = None;
    }

    /// (Re)start the one-shot hide timer (sky-osd:96-98).
    fn arm(&mut self) {
        self.cancel();
        let Some(handle) = &self.handle else { return };
        let token = handle.insert_source(Timer::from_duration(Duration::from_millis(self.hide_ms)), |_, _, app: &mut App| {
            app.osd_timer();
            TimeoutAction::Drop
        });
        match token {
            Ok(t) => self.timer = Some(t),
            Err(e) => log::error("timer-failed", &[("timer", "osd"), ("error", &e.to_string())]),
        }
    }

    fn cancel(&mut self) {
        if let (Some(token), Some(handle)) = (self.timer.take(), &self.handle) {
            handle.remove(token);
        }
    }
}

/// Called from `sources::start`: keeps the loop handle and starts the watch of the three files (plan 3.1).
pub fn start(handle: &LoopHandle<'static, App>, app: &mut App) {
    app.osd.handle = Some(handle.clone());
    if app.osd.model.is_none() {
        return;
    }
    let dirs = [app.osd.paths.run.clone(), app.osd.paths.genmon.clone()];
    if let Err(e) = crate::settings::watch::watch_names::<App>(handle, &dirs, layout_osd::NAMES, App::osd_file) {
        log::error("source-failed", &[("source", "osd-files"), ("error", &e.to_string())]);
    }
}

/// `sky_screens.named_monitor || panel_monitor` by connector name: the candidate whose name equals `screen` (non-empty), else the
/// first `Role::Main`, else None (the compositor chooses).
pub fn pick(candidates: &[(Option<&str>, Role)], screen: &str) -> Option<usize> {
    let named = (!screen.is_empty()).then(|| candidates.iter().position(|(name, _)| *name == Some(screen))).flatten();
    named.or_else(|| candidates.iter().position(|(_, role)| *role == Role::Main))
}

impl App {
    /// An input of the model from outside the badge (the keyboard worker): its outs are run.
    pub(crate) fn osd_input(&mut self, input: Input) {
        self.osd_apply(input, "input");
    }

    /// `hide_reason` names, in the log, why a `Hide` that comes out of this input happens.
    fn osd_apply(&mut self, input: Input, hide_reason: &str) {
        let Some(model) = self.osd.model.as_mut() else { return };
        let mut fresh = || {
            layout_osd::new_token().map_err(|e| log::warn("osd-token-failed", &[("error", &e.to_string())])).ok()
        };
        let outs = model.apply(input, &mut fresh);
        for out in outs {
            match out {
                Out::Show { name, look, output } => self.osd_show(name, look, &output),
                Out::Move { output } => self.osd_move(&output),
                Out::Hide => self.osd_hide(hide_reason),
                Out::WriteToken(token) => {
                    if let Err(e) = layout_osd::write_token(&self.osd.paths, &token) {
                        log::debug("osd-token-write-failed", &[("error", &e.to_string())]);
                    }
                }
            }
        }
    }

    /// The watch's callback (sky-osd:166-173): read the file named and feed the model.
    fn osd_file(&mut self, name: &str) {
        let read = |p: &std::path::Path| std::fs::read_to_string(p).ok();
        let paths = &self.osd.paths;
        let input = match name {
            "sky-layout-input" => Input::Token(read(&paths.input)),
            "sky-layout" => Input::File(read(&paths.layout).and_then(|t| layout_osd::parse_layout_file(&t))),
            "active-screen" => Input::ActiveScreen(layout_osd::parse_active_screen(read(&paths.active).as_deref())),
            _ => return,
        };
        self.osd_input(input);
    }

    /// The output picked for the active-screen text: its `WlOutput`, connector (for the log) and `scale120`.
    fn osd_pick(&self, screen: &str) -> (Option<WlOutput>, String, u32) {
        let candidates: Vec<(Option<&str>, Role)> = self.panels.iter().map(|p| (p.output_name.as_deref(), p.role)).collect();
        match pick(&candidates, screen).map(|i| &self.panels[i]) {
            Some(p) => (Some(p.output.clone()), p.label().to_string(), (p.dpr() * 120.0).round() as u32),
            None => (None, "?".to_string(), SCALE_ONE),
        }
    }

    /// The family and the geometry, found and measured once (dpr 1) with the own windows' text engine.
    fn osd_face(&mut self) -> Result<(), &'static str> {
        if self.osd.face.is_some() {
            return Ok(());
        }
        let model = self.osd.model.as_ref().ok_or("no-theme")?;
        let ui = self.surfaces.ui_mut().ok_or("no-ui")?;
        let theme = model.theme();
        let family = match ui.engine.families().into_iter().find(|f| f.eq_ignore_ascii_case(&theme.family)) {
            Some(f) => f,
            None => {
                log::warn("osd-font-missing", &[("family", &theme.family), ("used", &ui.sky.font)]);
                ui.sky.font.clone()
            }
        };
        let geom = paint::measure(&mut ui.engine, &family, &theme.names());
        self.osd.face = Some((family, geom));
        Ok(())
    }

    /// `Out::Show`: place + show_layout + the timer (sky-osd:85-98).
    fn osd_show(&mut self, name: String, look: Look, screen: &str) {
        if let Err(reason) = self.osd_face() {
            self.osd_show_failed(reason);
            return;
        }
        let (output, label, scale120) = self.osd_pick(screen);
        self.osd.shown = Some((name.clone(), look));
        let same = self.osd.win.as_ref().is_some_and(|w| w.output == output);
        if same {
            // a show on the visible badge: the new picture in place
            if let Err(reason) = self.osd_draw() {
                self.osd_show_failed(reason);
                return;
            }
        } else {
            self.osd_create(output, scale120);
        }
        self.osd.arm();
        let size = self.osd.face.as_ref().map_or_else(String::new, |(_, g)| format!("{}x{}", g.size.0, g.size.1));
        let scale = self.osd.win.as_ref().map_or(f64::from(scale120), |w| f64::from(w.scale120)) / 120.0;
        log::info("osd", &[("state", "show"), ("name", &name), ("output", &label), ("size", &size), ("scale", &format!("{scale:.2}"))]);
    }

    /// `Out::Move`: a visible badge goes to the newly picked output; the timer is untouched.
    fn osd_move(&mut self, screen: &str) {
        let Some(current) = self.osd.win.as_ref().map(|w| w.output.clone()) else { return };
        let (output, label, scale120) = self.osd_pick(screen);
        if output == current {
            return;
        }
        self.osd_create(output, scale120);
        log::info("osd", &[("state", "move"), ("output", &label)]);
    }

    /// `Out::Hide`: the timer is removed, the window destroyed.
    fn osd_hide(&mut self, reason: &str) {
        self.osd.cancel();
        if let Some(w) = self.osd.win.take() {
            w.destroy();
        }
        self.osd.shown = None;
        log::info("osd", &[("state", "hide"), ("reason", reason)]);
    }

    /// A show could not make (or draw) a window: nothing stays, the model learns the badge is hidden.
    fn osd_show_failed(&mut self, reason: &str) {
        self.osd.cancel();
        if let Some(w) = self.osd.win.take() {
            w.destroy();
        }
        self.osd.shown = None;
        log::warn("osd", &[("state", "show-failed"), ("reason", reason)]);
        if let Some(model) = self.osd.model.as_mut() {
            model.apply(Input::ShowFailed, &mut || None);
        }
    }

    /// A new layer surface on `output` (the old one, if any, goes first); the picture follows the first configure (plan 4.2).
    fn osd_create(&mut self, output: Option<WlOutput>, scale120: u32) {
        if let Some(w) = self.osd.win.take() {
            w.destroy();
        }
        let Some((_, geom)) = self.osd.face.as_ref() else { return };
        let (w, h) = geom.size;
        self.osd.generation = self.osd.generation.wrapping_add(1);
        let generation = self.osd.generation;
        let qh = &self.qh;
        let surface = self.compositor.create_surface(qh);
        let viewport = self.globals.viewporter.get_viewport(&surface, qh, Plain);
        let fractional = self.globals.fractional.as_ref().map(|m| m.get_fractional_scale(&surface, qh, OsdData { generation }));
        let layer = self.globals.layer_shell.get_layer_surface(&surface, output.as_ref(), Layer::Overlay, layout_osd::NAMESPACE.to_string(), qh, OsdData { generation });
        // no anchor: centred on the output (sky-osd:55)
        layer.set_size(w, h);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KEYBOARD_NONE);
        // the badge never takes the pointer: input_shape_combine_region(cairo.Region())
        if let Ok(region) = Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        surface.commit();
        self.osd.win = Some(Win { generation, output, surface, layer, viewport, fractional, scale120, configured: false, buffer: None });
    }

    /// Paint the shown name at the window's scale, fade it to the window opacity, attach and commit (plan 4.4).
    fn osd_draw(&mut self) -> Result<(), &'static str> {
        let Some(win) = self.osd.win.as_mut() else { return Ok(()) };
        if !win.configured {
            return Ok(());
        }
        let (Some((family, geom)), Some((name, look)), Some(model)) = (self.osd.face.as_ref(), self.osd.shown.as_ref(), self.osd.model.as_ref()) else {
            return Ok(());
        };
        let ui = self.surfaces.ui_mut().ok_or("no-ui")?;
        let dpr = f64::from(win.scale120) / 120.0;
        let picture = paint::paint(&mut ui.engine, family, geom, name, *look, model.theme().background, dpr).ok_or("no-pixmap")?;
        let picture = fade(&picture, layout_osd::OPACITY);
        let buffer = surfaces::buffer_of(&mut self.pool, &picture).ok_or("no-buffer")?;
        win.viewport.set_destination(geom.size.0 as i32, geom.size.1 as i32);
        buffer.attach_to(&win.surface).map_err(|_| "attach")?;
        win.surface.damage_buffer(0, 0, picture.width() as i32, picture.height() as i32);
        win.surface.commit();
        win.buffer = Some(buffer);
        Ok(())
    }

    fn current(&self, generation: u32) -> bool {
        self.osd.win.as_ref().is_some_and(|w| w.generation == generation)
    }

    fn osd_configure(&mut self, generation: u32, serial: u32, w: u32, h: u32) {
        let Some(win) = self.osd.win.as_mut().filter(|w| w.generation == generation) else { return };
        win.layer.ack_configure(serial);
        if w == 0 || h == 0 {
            return;
        }
        win.configured = true;
        if let Err(reason) = self.osd_draw() {
            self.osd_show_failed(reason);
        }
    }

    fn osd_scale(&mut self, generation: u32, scale120: u32) {
        let Some(win) = self.osd.win.as_mut().filter(|w| w.generation == generation) else { return };
        if scale120 == 0 || scale120 == win.scale120 {
            return;
        }
        win.scale120 = scale120;
        if let Err(reason) = self.osd_draw() {
            self.osd_show_failed(reason);
        }
    }

    /// The compositor closed the badge's layer surface.
    fn osd_closed(&mut self, generation: u32) {
        if self.current(generation) {
            self.osd_apply(Input::Gone, "closed");
        }
    }

    /// The panel of `output` went (`remove_panel`): a badge on that output goes with it, it is not moved.
    pub(crate) fn osd_output_gone(&mut self, output: &WlOutput) {
        if self.osd.win.as_ref().is_some_and(|w| w.output.as_ref() == Some(output)) {
            self.osd_apply(Input::Gone, "output-gone");
        }
    }

    /// The hide timer fired: its token is spent.
    fn osd_timer(&mut self) {
        self.osd.timer = None;
        self.osd_apply(Input::TimerFired, "timer");
    }
}
