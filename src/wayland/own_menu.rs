//! Shared Wayland window and application glue for the panel's own menus.

use std::sync::atomic::{AtomicBool, Ordering};

use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner};
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};

use super::app::{App, Plain};
use super::input::Ev;
use super::kit::{Hint, R};
use super::menu_view::{self, MenuView};
use super::power_popup::PowerMenu;
use super::audio_popup::AudioMenu;
use super::session_popup::SessionMenu;
use super::ping_popup::PingMenu;
use super::weather_popup::WeatherMenu;
use super::calendar_popup::CalendarMenu;
use super::time_popup::TimeMenu;
use super::language_popup::LanguageMenu;
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;
use super::protocols::slide::client::org_kde_kwin_slide::OrgKdeKwinSlide;
use super::surfaces::{Env, Ui, buffer_of};
use crate::data::screens::OutputFacts;
use crate::{geometry, log};

pub struct MenuWindow {
    surface: WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    viewport: WpViewport,
    slide: Option<OrgKdeKwinSlide>,
    buffer: Option<Buffer>,
    configured: bool,
    dpr: f64,
    size: (i32, i32),
    generation: u32,
    /// Where it was opened (`open`'s arguments), for a later [`MenuWindow::resize`].
    anchor: i32,
    panel_size: (i32, i32),
    /// The last `xdg_popup.reposition` token (the compositor echoes it in `repositioned`; nothing here waits for the echo).
    token: u32,
    /// A new size was asked for: the viewport and the window geometry go with the next attached picture.
    resized: bool,
}

impl MenuWindow {
    pub fn open(env: &mut Env<'_>, layer: &ZwlrLayerSurfaceV1, anchor: i32, panel_size: (i32, i32), size: (i32, i32), dpr: f64, generation: u32) -> Option<MenuWindow> {
        let wm = env.globals.wm_base.as_ref()?;
        let surface = env.compositor.create_surface(env.qh);
        let viewport = env.globals.viewporter.get_viewport(&surface, env.qh, Plain);
        viewport.set_destination(size.0, size.1);
        let slide = env.globals.slide.as_ref().map(|m| {
            let s = m.create(&surface, env.qh, Plain);
            s.set_location(geometry::SLIDE_LOCATION);
            s.set_offset(geometry::SLIDE_OFFSET);
            s.commit();
            s
        });
        let xdg = wm.get_xdg_surface(&surface, env.qh, SurfaceData { generation });
        let positioner = Self::positioner(env, wm, anchor, panel_size, size);
        let popup = xdg.get_popup(None, &positioner, env.qh, PopupData { generation, placed: AtomicBool::new(false) });
        positioner.destroy();
        layer.get_popup(&popup);
        xdg.set_window_geometry(0, 0, size.0, size.1);
        surface.commit();
        Some(Self { surface, xdg, popup, viewport, slide, buffer: None, configured: false, dpr, size, generation, anchor, panel_size, token: 0, resized: false })
    }

    /// Under the panel, centred on `anchor` and kept inside the panel's width; the compositor may slide it to stay on the screen.
    fn positioner(env: &Env<'_>, wm: &XdgWmBase, anchor: i32, panel_size: (i32, i32), size: (i32, i32)) -> XdgPositioner {
        let positioner = wm.create_positioner(env.qh, Plain);
        let x = (anchor - size.0 / 2).clamp(0, (panel_size.0 - size.0).max(0));
        positioner.set_anchor_rect(x, panel_size.1 + 5, 1, 1);
        positioner.set_anchor(Anchor::BottomLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_size(size.0, size.1);
        positioner.set_constraint_adjustment(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY);
        positioner
    }

    pub fn size(&self) -> (i32, i32) { self.size }
    /// The panel x the window is centred on (`open`'s `anchor`).
    pub fn anchor(&self) -> i32 { self.anchor }

    /// The open window takes a new size in place (`xdg_popup.reposition`, xdg_wm_base version 3): the compositor answers with a
    /// configure, and the picture of the new size is attached then, with the new viewport and window geometry in the same commit.
    /// False when the compositor's popup is older than that: the caller closes the menu (what a size change meant until now).
    pub fn resize(&mut self, env: &mut Env<'_>, size: (i32, i32)) -> bool {
        let Some(wm) = env.globals.wm_base.as_ref() else { return false };
        if self.popup.version() < 3 { return false; }
        let positioner = Self::positioner(env, wm, self.anchor, self.panel_size, size);
        self.token = self.token.wrapping_add(1);
        self.popup.reposition(&positioner, self.token);
        positioner.destroy();
        self.size = size;
        self.configured = false;
        self.resized = true;
        true
    }

    pub fn surface(&self) -> &WlSurface { &self.surface }
    pub fn present(&mut self, env: &mut Env<'_>, pm: &tiny_skia::Pixmap) {
        if !self.configured { return; }
        debug_assert_eq!(pm.width(), (f64::from(self.size.0) * self.dpr).ceil() as u32);
        debug_assert_eq!(pm.height(), (f64::from(self.size.1) * self.dpr).ceil() as u32);
        let Some(buffer) = buffer_of(env.pool, pm) else { return };
        if buffer.attach_to(&self.surface).is_err() { return; }
        if std::mem::take(&mut self.resized) {
            self.viewport.set_destination(self.size.0, self.size.1);
            self.xdg.set_window_geometry(0, 0, self.size.0, self.size.1);
        }
        self.surface.damage_buffer(0, 0, pm.width() as i32, pm.height() as i32);
        self.surface.commit();
        self.buffer = Some(buffer);
    }
    pub fn close(self) {
        if let Some(slide) = self.slide { slide.release(); }
        self.popup.destroy();
        self.xdg.destroy();
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        self.viewport.destroy();
        self.surface.destroy();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind { Power, Audio, Session, Ping, Weather, Calendar, Time, Language }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey { Escape, Enter, Space, Tab, BackTab, Up, Down, Left, Right, BackSpace, Char(char), Other }
pub enum After {
    Nothing,
    Close,
    Run(Vec<String>),
    App(String),
    /// The menu closes and this own menu opens under the same anchor on the same panel.
    Own(MenuKind),
    /// The menu closes and the panel's own binary starts with these arguments as a window process (the clock menu's
    /// "Date & time settings"); its exit code 10 brings the clock menu back on its zones page where it was.
    Window(Vec<String>),
    /// The menu closes and KWin takes this layout of its list.
    Layout(u32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh { Same, Repaint, Close }

pub trait MenuBody {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32);
    fn opened(&mut self);
    fn closed(&mut self);
    fn refresh(&mut self) -> Refresh;
    fn input(&mut self, ev: Ev) -> (bool, After);
    fn key(&mut self, key: MenuKey) -> (bool, After);
    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<tiny_skia::Pixmap>;
    /// True for a menu whose window follows its content while open (`size` is then asked before every paint, and the window is
    /// resized in place when the answer changed). The others keep the size they were opened with.
    fn follows_size(&self) -> bool { false }
    /// A wall second while the menu is open. True when what it shows changed with it.
    fn tick(&mut self) -> bool { false }
    /// The greatest height of the window on the screen the menu opens on: what a body lays over itself (an open list) fits in it.
    fn set_limit(&mut self, _limit: i32) {}
    /// The name of the control under the pointer when it has no words of its own; its rectangle is in the body's coordinates.
    fn hint(&self) -> Option<Hint> { None }
    /// The control the keyboard is on: a menu higher than its window scrolls to it.
    fn focus_rect(&self) -> Option<R> { None }
    /// A held press moves something of the body's own (a slider or an inner list): it is not a scroll of the menu.
    fn dragging(&self) -> bool { false }
}

#[derive(Default)]
pub struct OwnMenus {
    open: Option<(MenuKind, MenuWindow, u32)>,
    view: Option<MenuView>,
    generation: u32,
    /// The menu that was open when a panel was pressed, and the panel it was open on: that press closed it, and the click it ends
    /// must not open the same menu again there. A click on another item, or on another panel, opens that menu.
    pub open_at_press: Option<(MenuKind, u32)>,
    pub power: PowerMenu,
    pub audio: AudioMenu,
    pub session: SessionMenu,
    pub ping: PingMenu,
    pub weather: WeatherMenu,
    pub calendar: CalendarMenu,
    pub time: TimeMenu,
    pub language: LanguageMenu,
}

impl OwnMenus {
    pub fn is_open(&self) -> bool { self.open.is_some() }
    pub fn kind(&self) -> Option<MenuKind> { self.open.as_ref().map(|o| o.0) }
    pub fn panel(&self) -> Option<u32> { self.open.as_ref().map(|o| o.2) }
    /// The open menu and its panel.
    pub fn open_on(&self) -> Option<(MenuKind, u32)> { self.open.as_ref().map(|o| (o.0, o.2)) }
    pub fn anchor(&self) -> Option<i32> { self.open.as_ref().map(|o| o.1.anchor()) }
    pub fn surface(&self) -> Option<&WlSurface> { self.open.as_ref().map(|o| o.1.surface()) }
    fn body(&mut self, kind: MenuKind) -> &mut dyn MenuBody {
        match kind { MenuKind::Power => &mut self.power, MenuKind::Audio => &mut self.audio, MenuKind::Session => &mut self.session, MenuKind::Ping => &mut self.ping, MenuKind::Weather => &mut self.weather, MenuKind::Calendar => &mut self.calendar, MenuKind::Time => &mut self.time, MenuKind::Language => &mut self.language }
    }
}

/// A click (or the key) on a menu's item closes that menu when it is the one open - or the one this very press has just
/// closed - and opens it otherwise: with the OTHER menu open, one click goes from the sound menu to the power menu.
pub fn opens(was: Option<MenuKind>, asked: MenuKind) -> bool { was != Some(asked) }

/// `MenuKey::Char`: the key's text when it is one printable character (GDK `event.string`).
fn text_char(utf8: Option<&str>) -> Option<char> {
    let mut chars = utf8?.chars();
    let c = chars.next()?;
    (chars.next().is_none() && !c.is_control()).then_some(c)
}

pub struct SurfaceData { generation: u32 }
impl Dispatch2<XdgSurface, App> for SurfaceData {
    fn event(&self, app: &mut App, proxy: &XdgSurface, event: xdg_surface::Event, _: &Connection, _: &QueueHandle<App>) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            if app.own_menus.open.as_ref().is_some_and(|o| o.1.generation == self.generation && o.1.xdg == *proxy) {
                app.own_menu_configured();
            }
        }
    }
}
pub struct PopupData { generation: u32, placed: AtomicBool }
impl Dispatch2<XdgPopup, App> for PopupData {
    fn event(&self, app: &mut App, _: &XdgPopup, event: xdg_popup::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => {
                let state = if self.placed.swap(true, Ordering::Relaxed) { "resized" } else { "placed" };
                log::info("own-menu", &[("state", state), ("x", &x.to_string()), ("y", &y.to_string()), ("size", &format!("{width}x{height}"))]);
            }
            xdg_popup::Event::PopupDone if app.own_menus.open.as_ref().is_some_and(|o| o.1.generation == self.generation) => app.close_own_menu(),
            _ => {}
        }
    }
}

impl App {
    /// The bar's battery shows the power profile the battery menu's worker has read.
    fn tell_power_mode(&mut self) {
        let mode = self.own_menus.power.profile_in_force();
        if mode != self.inputs.live.power_mode() { self.feed(crate::items::Feed::PowerMode(mode)); }
    }
    /// What the battery menu knows of the screens and of its chosen pictures: every screen KWin lists, the ScreenPad's backlight.
    fn tell_power_menu(&mut self) {
        let facts = match &self.output_devices {
            Some(registry) => registry.devices().into_iter().map(|d| OutputFacts {
                description: format!("{} {}", d.make, d.model).trim().to_string(),
                name: d.name, physical_mm: d.physical_mm, position: d.position, size: d.logical_size,
            }).collect(),
            None => self.output_state.outputs().filter_map(|output| self.output_state.info(&output))
                .filter_map(|info| Some(OutputFacts {
                    name: info.name?,
                    description: info.description.unwrap_or_default(),
                    physical_mm: info.physical_size,
                    position: info.logical_position.unwrap_or_default(),
                    size: info.logical_size.unwrap_or_default(),
                })).collect(),
        };
        let power = &mut self.own_menus.power;
        power.facts = facts;
        power.screenpad = std::path::Path::new("/sys/class/backlight/asus_screenpad").exists();
        power.icons = self.inputs.items.iter().find(|i| i.kind == "battery").map(|i| i.menu_icons.clone()).unwrap_or_default();
    }
    /// The wheel over the bar's battery: every screen by 5 % a notch.
    pub(crate) fn step_brightness(&mut self, steps: f64) {
        let notches = self.own_menus.power.notches.take(steps);
        if notches == 0 { return; }
        self.tell_power_menu();
        self.own_menus.power.step_all(5 * notches);
        if self.own_menus.kind() == Some(MenuKind::Power) { self.own_menu_paint(); }
    }
    pub(crate) fn own_menu_woke(&mut self) {
        self.woken_menus();
        self.tell_power_mode();
    }
    fn woken_menus(&mut self) {
        let Some(kind) = self.own_menus.open.as_ref().map(|o| o.0) else {
            let _ = self.own_menus.power.refresh();
            let _ = self.own_menus.audio.refresh();
            // a job's result that arrives while the clock menu is closed is still its state and status
            let _ = self.own_menus.time.refresh();
            return;
        };
        match self.own_menus.body(kind).refresh() {
            Refresh::Close => self.close_own_menu(),
            Refresh::Repaint => self.own_menu_paint(),
            Refresh::Same => {}
        }
    }
    pub(crate) fn own_menu_paint(&mut self) {
        let now = std::time::Instant::now();
        // A body's action or a worker result may switch the weather page.
        self.sync_text_input();
        let Some((kind, dpr)) = self.own_menus.open.as_ref().map(|o| (o.0, o.1.dpr)) else { return };
        let Some(ui) = self.surfaces.menu_mut().1 else { return };
        let mut view = self.own_menus.view;
        let body = self.own_menus.body(kind);
        let Some(view) = view.as_mut() else { return };
        let wanted = if body.follows_size() {
            let (width, content) = body.size(ui);
            view.set_size(width, content);
            Some((width, view.height()))
        } else { None };
        // every paint takes the bar to the present: a scroll made by a key or by a new size shows it, a hide time that came starts the fade
        view.frame(now);
        let view = *view;
        self.own_menus.view = Some(view);
        if let Some(size) = wanted && self.own_menus.open.as_ref().is_some_and(|o| o.1.size() != size) {
            let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
            // the picture of the new size is painted when the compositor has configured it (`own_menu_configured`)
            if !self.own_menus.open.as_mut().is_some_and(|o| o.1.resize(&mut env, size)) { self.close_own_menu(); }
            return;
        }
        let Some(pm) = view.picture(self.own_menus.body(kind), ui, dpr, now) else { return };
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        if let Some((_, window, _)) = self.own_menus.open.as_mut() { window.present(&mut env, &pm); }
        self.sync_menu_frame(now);
    }
    /// The earliest time an open menu's scroll bar wants to be drawn again (a fade or a swell runs, or its time to hide comes).
    pub(crate) fn menu_frame_due(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        let own = self.own_menus.open.as_ref().and(self.own_menus.view.as_ref()).and_then(|v| v.due(now));
        let wifi = self.wifi_popup.is_open().then(|| self.wifi_popup.due(now)).flatten();
        [own, wifi].into_iter().flatten().min()
    }
    pub(crate) fn own_menu_audio_state(&mut self) {
        if self.own_menus.audio.set_state(self.inputs.live.audio_style(), self.inputs.live.audio_state())
            && self.own_menus.open.as_ref().is_some_and(|o| o.0 == MenuKind::Audio) {
            self.own_menu_paint();
        }
    }
    pub(crate) fn own_menu_ping_state(&mut self) {
        if self.own_menus.kind() != Some(MenuKind::Ping) { return; }
        if self.own_menus.ping.set_state(self.inputs.live.net_frame()) {
            self.own_menu_paint();
        }
    }
    pub(crate) fn own_menu_weather_state(&mut self) {
        if self.own_menus.kind() != Some(MenuKind::Weather) { return; }
        if self.own_menus.weather.weather_changed() { self.own_menu_paint(); }
    }
    /// The look of the sky as `panel.json` has it (the weather item's `sky`): at the start and after every change of the file.
    pub(crate) fn weather_sky_setting(&mut self) {
        let style = self.inputs.live.config().and_then(|c| c.items.iter().find(|i| i.kind.name() == "weather")).map(|i| i.sky).unwrap_or_default();
        if self.own_menus.weather.set_style(style) && self.own_menus.kind() == Some(MenuKind::Weather) { self.own_menu_paint(); }
    }
    /// KWin's layouts or the one in force moved.
    pub(crate) fn own_menu_layouts(&mut self) {
        if self.own_menus.language.set_state(&self.sources.keyboard) && self.own_menus.kind() == Some(MenuKind::Language) { self.own_menu_paint(); }
    }
    pub(crate) fn own_menu_configured(&mut self) {
        if let Some((_, window, _)) = self.own_menus.open.as_mut() { window.configured = true; }
        self.own_menu_paint();
    }
    fn own_menu_after(&mut self, changed: bool, after: After) {
        match after {
            After::Nothing => { if changed { self.own_menu_paint(); } }
            After::Close => self.close_own_menu(),
            After::Run(argv) => {
                let at = self.own_menus.panel().and_then(|id| self.panels.iter().position(|p| p.id == id));
                self.close_own_menu();
                if let (Some(at), Some(plan)) = (at, crate::data::runapp::command(argv)) { self.launch(at, plan); }
            }
            After::App(id) => {
                let at = self.own_menus.panel().and_then(|id| self.panels.iter().position(|p| p.id == id));
                self.close_own_menu();
                if let Some(at) = at && let Some(plan) = crate::data::runapp::plan(self.dock.db(), &format!("applications:{id}")) { self.launch(at, plan); }
            }
            After::Own(kind) => {
                let at = self.own_menus.panel().and_then(|id| self.panels.iter().position(|p| p.id == id));
                let anchor = self.own_menus.anchor();
                self.close_own_menu();
                if let (Some(at), Some(anchor)) = (at, anchor) { self.toggle_own_menu(kind, at, anchor); }
            }
            After::Layout(index) => { self.close_own_menu(); self.actions.set_layout(index); }
            After::Window(args) => {
                let place = self.own_menus.panel().zip(self.own_menus.anchor());
                self.close_own_menu();
                if let Some(place) = place { self.own_menus.time.start_window(args, place); }
            }
        }
    }
    pub(crate) fn own_menu_input(&mut self, ev: Ev, finger: bool, now: std::time::Instant) {
        let Some(kind) = self.own_menus.open.as_ref().map(|o| o.0) else { return };
        let Some(mut view) = self.own_menus.view else { return };
        let (changed, after) = view.input(self.own_menus.body(kind), ev, finger, now);
        self.own_menus.view = Some(view);
        self.own_menu_after(changed, after);
    }
    pub(crate) fn own_menu_key(&mut self, event: KeyEvent) {
        let Some(kind) = self.own_menus.open.as_ref().map(|o| o.0) else { return };
        let key = match event.keysym {
            Keysym::Escape => MenuKey::Escape,
            Keysym::Return | Keysym::KP_Enter => MenuKey::Enter,
            Keysym::space => MenuKey::Space,
            Keysym::Tab => MenuKey::Tab,
            Keysym::ISO_Left_Tab => MenuKey::BackTab,
            Keysym::Up => MenuKey::Up,
            Keysym::Down => MenuKey::Down,
            Keysym::Left => MenuKey::Left,
            Keysym::Right => MenuKey::Right,
            Keysym::BackSpace => MenuKey::BackSpace,
            _ => text_char(event.utf8.as_deref()).map_or(MenuKey::Other, MenuKey::Char),
        };
        let Some(mut view) = self.own_menus.view else { return };
        let (changed, after) = view.key(self.own_menus.body(kind), key);
        self.own_menus.view = Some(view);
        self.own_menu_after(changed, after);
    }
    pub(crate) fn toggle_own_menu(&mut self, kind: MenuKind, at: usize, anchor: i32) {
        let Some(panel) = self.panels.get(at).map(|p| p.id) else { return };
        // only the menu of this panel: the click on the item of another screen opens the menu there
        let was = self.own_menus.open.as_ref().map(|o| (o.0, o.2)).or(self.own_menus.open_at_press).filter(|w| w.1 == panel).map(|w| w.0);
        self.close_own_menu();
        if !opens(was, kind) { return; }
        let Some(panel) = self.panels.get(at) else { return };
        let Some(placement) = panel.placement() else { return };
        let origin = self.origin_of(panel);
        let limit = menu_view::limit(self.output_state.info(&panel.output).and_then(|i| i.logical_size).map(|s| s.1));
        let (id, layer) = (panel.id, panel.layer().clone());
        let panel_size = (placement.logical.0 as i32, placement.logical.1 as i32);
        self.close_wifi();
        self.own_menus.body(kind).set_limit(limit);
        if kind == MenuKind::Audio { self.own_menu_audio_state(); }
        if kind == MenuKind::Language {
            self.own_menu_layouts();
            self.own_menus.language.colours = self.inputs.live.layout_colours();
        }
        if kind == MenuKind::Ping { self.own_menus.ping.set_state(self.inputs.live.net_frame()); }
        // what the power menu's icons stand on, read at every opening: the screens (every one KWin knows, switched-off ones too; the
        // enabled ones of `wl_output` when KWin's registry is missing), the ScreenPad's backlight and the battery item's chosen pictures
        if kind == MenuKind::Power { self.tell_power_menu(); }
        if kind == MenuKind::Audio {
            self.own_menus.audio.icons = self.inputs.items.iter().find(|i| i.kind == "audio").map(|i| i.menu_icons.clone()).unwrap_or_default();
        }
        // one source for the calendar, whether the date or the clock menu led to it: the date item's `week_numbers`, read at every opening
        if kind == MenuKind::Calendar {
            self.own_menus.calendar.week_numbers = self.inputs.items.iter().find(|i| i.kind == "date").is_none_or(|i| i.week_numbers);
        }
        let body = self.own_menus.body(kind);
        let _ = body.refresh();
        body.opened();
        // the size is measured with the menus' `Ui`; without it there is no picture either, and the body is told it did not open
        let Some(ui) = self.surfaces.menu_mut().1 else { body.closed(); return };
        let (width, content) = body.size(ui);
        let view = MenuView::new(limit, width, content, std::time::Instant::now());
        let size = (width, view.height());
        self.take_keyboard(at);
        let mut env = Env { globals: &self.globals, compositor: &self.compositor, pool: &mut self.pool, qh: &self.qh, tip_shadow: None, menu_shadow: None };
        self.own_menus.generation = self.own_menus.generation.wrapping_add(1);
        let Some(window) = MenuWindow::open(&mut env, &layer, anchor, panel_size, size, f64::from(placement.scale120) / 120.0, self.own_menus.generation) else {
            self.own_menus.body(kind).closed();
            self.drop_keyboard(id);
            return;
        };
        self.own_menus.open = Some((kind, window, id));
        self.own_menus.view = Some(view);
        self.sync_text_input();
        self.panel_menu(Some((f64::from(origin.0 + anchor), f64::from(origin.1 + panel_size.1))));
        // the open clock menu wants the wall second (`sync_timers` counts it)
        if kind == MenuKind::Time { self.sync_timers(); }
    }
    /// The wall second (`Ticks::clock_tick`): the open menu, whichever it is, says whether it has something new to show.
    pub(crate) fn own_menu_time_tick(&mut self) {
        let Some(kind) = self.own_menus.kind() else { return };
        if self.own_menus.body(kind).tick() { self.own_menu_paint(); }
    }
    /// The settings window ended with exit code 10: the clock menu opens on its zones page on the panel and under the anchor it
    /// had when its settings row was pressed (a panel that is gone: nothing).
    pub(crate) fn own_menu_time_zones(&mut self, id: u32, anchor: i32) {
        if self.own_menus.kind() == Some(MenuKind::Time) {
            if self.own_menus.time.show_zones() { self.own_menu_paint(); }
            return;
        }
        let Some(at) = self.panels.iter().position(|p| p.id == id) else { return };
        self.own_menus.time.open_on_zones(true);
        // no press of the panel closed a menu here: the toggle must open
        let pressed = self.own_menus.open_at_press.take();
        self.toggle_own_menu(MenuKind::Time, at, anchor);
        self.own_menus.open_at_press = pressed;
        // a toggle that could not open leaves no zones page for a later opening
        self.own_menus.time.open_on_zones(false);
    }
    pub(crate) fn close_own_menu(&mut self) {
        let Some((kind, window, id)) = self.own_menus.open.take() else { return };
        self.own_menus.view = None;
        self.own_menus.body(kind).closed();
        self.sync_text_input();
        window.close();
        self.panel_menu(None);
        self.drop_keyboard(id);
        if kind == MenuKind::Time { self.sync_timers(); }
        self.sync_menu_frame(std::time::Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuKind, opens, text_char};

    #[test]
    fn one_click_goes_from_one_own_menu_to_the_other() {
        assert!(opens(None, MenuKind::Audio));
        assert!(!opens(Some(MenuKind::Audio), MenuKind::Audio), "its own item closes it");
        assert!(opens(Some(MenuKind::Audio), MenuKind::Power));
        assert!(opens(Some(MenuKind::Power), MenuKind::Audio));
    }

    #[test]
    fn a_key_text_is_one_printable_char() {
        assert_eq!(text_char(Some("b")), Some('b'));
        assert_eq!(text_char(Some("7")), Some('7'));
        assert_eq!(text_char(Some("ab")), None);
        assert_eq!(text_char(Some("\u{8}")), None);
        assert_eq!(text_char(Some("")), None);
        assert_eq!(text_char(None), None);
    }
}
