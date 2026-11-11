//! Wi-Fi applet popup. The model and all NetworkManager calls belong to `data::wifi_menu`.
//! A grabbed xdg_popup is parented to the panel layer surface, just like the panel's own menu.

use std::collections::HashSet;
use std::sync::Arc;

use calloop::channel::{self, Channel};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use smithay_client_toolkit::shm::slot::Buffer;
use tiny_skia::Pixmap;
use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_positioner::{
    Anchor, ConstraintAdjustment, Gravity,
};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};

use super::app::{App, Plain};
use super::input::{Button, Ev};
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;
use super::surfaces::{Env, Ui, buffer_of};
use crate::data::wifi_menu::{
    SecurityType, SystemNmBus, WifiCommand, WifiHandle, WifiRow, WifiRowKey, WifiSnapshot,
    WifiState,
};
use crate::log;
mod paint;
use paint::render;

const WIDTH: i32 = 380;
const HEIGHT: i32 = 560;
const HEADER: f64 = 52.0;
const SEARCH: f64 = 42.0;
const ROW: f64 = 62.0;
const EXPANDED: f64 = 114.0;
const LIST_TOP: f64 = HEADER + SEARCH;
const LIST_BOTTOM: f64 = HEIGHT as f64 - 14.0;
const PAD: f64 = 14.0;

pub fn interactivity(open: bool) -> u32 {
    if open { 2 } else { 0 }
}
pub fn toggled(open: bool, was_open_at_press: bool) -> bool {
    !(open || was_open_at_press)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Enter,
    Backspace,
    Left,
    Right,
    Text,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    pub value: String,
    pub cursor: usize, // Unicode scalar index, never a byte offset
    pub show: bool,
}

impl Edit {
    pub fn key(&mut self, key: Key, text: &str) {
        match key {
            Key::Backspace if self.cursor > 0 => {
                let a = self
                    .value
                    .char_indices()
                    .nth(self.cursor - 1)
                    .map_or(0, |v| v.0);
                let b = self
                    .value
                    .char_indices()
                    .nth(self.cursor)
                    .map_or(self.value.len(), |v| v.0);
                self.value.replace_range(a..b, "");
                self.cursor -= 1;
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.value.chars().count()),
            Key::Text => {
                let at = self
                    .value
                    .char_indices()
                    .nth(self.cursor)
                    .map_or(self.value.len(), |v| v.0);
                let safe: String = text.chars().filter(|c| !c.is_control()).collect();
                self.value.insert_str(at, &safe);
                self.cursor += safe.chars().count();
            }
            _ => {}
        }
    }

    fn valid(&self, security: SecurityType) -> bool {
        let n = self.value.chars().count();
        match security {
            SecurityType::Wep => {
                n == 5
                    || n == 13
                    || ((n == 10 || n == 26) && self.value.chars().all(|c| c.is_ascii_hexdigit()))
            }
            _ => (8..=64).contains(&n),
        }
    }
    fn shown(&self) -> String {
        if self.show {
            self.value.clone()
        } else {
            "•".repeat(self.value.chars().count())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Switch,
    Search,
    Row(WifiRowKey),
    Password(WifiRowKey),
    Show(WifiRowKey),
    Connect(WifiRowKey),
}

#[derive(Clone, Debug, PartialEq)]
struct Area {
    hit: Hit,
    rect: (f64, f64, f64, f64),
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    areas: Vec<Area>,
    rows: Vec<(WifiRowKey, f64, f64)>,
    total: f64,
}

impl Layout {
    fn build(snapshot: &WifiSnapshot, editing: Option<&WifiRowKey>, scroll: f64) -> Self {
        let mut out = Self::default();
        out.areas.push(Area {
            hit: Hit::Switch,
            rect: (WIDTH as f64 - 68.0, 10.0, 54.0, 32.0),
        });
        out.areas.push(Area {
            hit: Hit::Search,
            rect: (PAD, HEADER + 4.0, WIDTH as f64 - PAD * 2.0, 32.0),
        });
        let mut y = LIST_TOP - scroll;
        for row in &snapshot.rows {
            let expanded = editing == Some(&row.key);
            let height = if expanded { EXPANDED } else { ROW };
            out.rows.push((row.key.clone(), y, height));
            let visible_top = y.max(LIST_TOP);
            let visible_end = (y + height).min(LIST_BOTTOM);
            if visible_end > visible_top {
                out.areas.push(Area {
                    hit: Hit::Row(row.key.clone()),
                    rect: (
                        PAD,
                        visible_top,
                        WIDTH as f64 - PAD * 2.0,
                        visible_end - visible_top,
                    ),
                });
            }
            if expanded && y + ROW < LIST_BOTTOM && y + height > LIST_TOP {
                let field_y = y + ROW + 2.0;
                for (hit, x, w) in [
                    (Hit::Password(row.key.clone()), 48.0, 204.0),
                    (Hit::Show(row.key.clone()), 254.0, 42.0),
                    (Hit::Connect(row.key.clone()), 300.0, 66.0),
                ] {
                    let top = field_y.max(LIST_TOP);
                    let end = (field_y + 36.0).min(LIST_BOTTOM);
                    if end > top {
                        out.areas.push(Area {
                            hit,
                            rect: (x, top, w, end - top),
                        });
                    }
                }
            }
            y += height;
        }
        out.total = snapshot
            .rows
            .iter()
            .map(|r| {
                if editing == Some(&r.key) {
                    EXPANDED
                } else {
                    ROW
                }
            })
            .sum();
        out
    }
    fn hit(&self, p: (f64, f64)) -> Option<Hit> {
        // Child controls override the broad row hit area.
        self.areas
            .iter()
            .rev()
            .find(|a| {
                p.0 >= a.rect.0
                    && p.0 < a.rect.0 + a.rect.2
                    && p.1 >= a.rect.1
                    && p.1 < a.rect.1 + a.rect.3
            })
            .map(|a| a.hit.clone())
    }
}

pub struct WifiPopup {
    handle: Option<WifiHandle>,
    snapshot: WifiSnapshot,
    open: Option<Open>,
    generation: u32,
    panel: Option<u32>,
    order: Vec<WifiRowKey>,
    stale: HashSet<WifiRowKey>,
    editing: Option<WifiRowKey>,
    edit: Edit,
    filter: Edit,
    filter_focused: bool,
    scroll: f64,
}

struct Open {
    generation: u32,
    surface: WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    viewport: WpViewport,
    blur: Option<ExtBackgroundEffectSurfaceV1>,
    buffer: Option<Buffer>,
    configured: bool,
    dpr: f64,
    layout: Layout,
    hover: Option<Hit>,
    pressed: Option<Hit>,
}

impl Default for WifiPopup {
    fn default() -> Self {
        Self {
            handle: None,
            snapshot: WifiSnapshot::default(),
            open: None,
            generation: 0,
            panel: None,
            order: Vec::new(),
            stale: HashSet::new(),
            editing: None,
            edit: Edit::default(),
            filter: Edit::default(),
            filter_focused: false,
            scroll: 0.0,
        }
    }
}

impl WifiPopup {
    pub fn surface(&self) -> Option<&WlSurface> {
        self.open.as_ref().map(|o| &o.surface)
    }
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
    pub fn panel(&self) -> Option<u32> {
        self.panel
    }
    pub fn ensure_worker(&mut self, loop_handle: &calloop::LoopHandle<'static, App>) {
        if self.handle.is_some() {
            return;
        }
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(()) = event {
                app.wifi_woke();
            }
        }) {
            log::error(
                "wifi-menu",
                &[("state", "wake-failed"), ("error", &e.to_string())],
            );
            return;
        }
        match SystemNmBus::connect() {
            Ok(bus) => {
                self.handle = Some(WifiHandle::new(
                    Arc::new(bus),
                    Box::new(move || {
                        let _ = tx.send(());
                    }),
                ))
            }
            Err(e) => {
                self.snapshot.error = Some(e.clone());
                log::error("wifi-menu", &[("state", "bus-failed"), ("error", &e)]);
            }
        }
    }
    fn refresh(&mut self) {
        let old_rows = self.snapshot.rows.clone();
        if let Some(h) = &self.handle {
            self.snapshot = h.snapshot();
        }
        self.stale.clear();
        // Keep the hovered row and earlier rows at their old positions until the pointer leaves.
        // NM may remove an AP while a press is in progress; shifting its hit target would activate another AP.
        if let Some(
            Hit::Row(hovered) | Hit::Password(hovered) | Hit::Show(hovered) | Hit::Connect(hovered),
        ) = self.open.as_ref().and_then(|o| o.hover.as_ref())
            && let Some(limit) = self.order.iter().position(|k| k == hovered)
        {
            for key in self.order.iter().take(limit + 1) {
                if !self.snapshot.rows.iter().any(|r| &r.key == key)
                    && let Some(old) = old_rows.iter().find(|r| &r.key == key)
                {
                    let mut placeholder = old.clone();
                    placeholder.state = WifiState::Failed("No longer available".into());
                    self.snapshot.rows.push(placeholder);
                    self.stale.insert(key.clone());
                }
            }
        }
        // Stable row keys keep existing positions during live updates, including under the pointer.
        self.order
            .retain(|k| self.snapshot.rows.iter().any(|r| &r.key == k));
        for row in &self.snapshot.rows {
            if !self.order.contains(&row.key) {
                self.order.push(row.key.clone());
            }
        }
        self.snapshot.rows.sort_by_key(|r| {
            self.order
                .iter()
                .position(|k| k == &r.key)
                .unwrap_or(usize::MAX)
        });
        self.clamp_scroll();
    }
    fn clamp_scroll(&mut self) {
        let total: f64 = self
            .snapshot
            .rows
            .iter()
            .map(|r| {
                if self.editing.as_ref() == Some(&r.key) {
                    EXPANDED
                } else {
                    ROW
                }
            })
            .sum();
        self.scroll = self
            .scroll
            .clamp(0.0, (total - (LIST_BOTTOM - LIST_TOP)).max(0.0));
    }
    fn command(&self, c: WifiCommand) {
        if let Some(h) = &self.handle {
            h.command(c);
        }
    }
    fn begin_edit(&mut self, key: WifiRowKey) {
        if let Some(index) = self.snapshot.rows.iter().position(|r| r.key == key) {
            let bottom = index as f64 * ROW + EXPANDED;
            self.scroll = self.scroll.max(bottom - (LIST_BOTTOM - LIST_TOP));
        }
        self.editing = Some(key);
        self.edit = Edit::default();
        self.filter_focused = false;
        if let Some(h) = &self.handle {
            h.set_editing(true);
        }
        self.clamp_scroll();
    }
    fn finish_edit(&mut self) {
        self.editing = None;
        self.edit = Edit::default();
        if let Some(h) = &self.handle {
            h.set_editing(false);
        }
        self.clamp_scroll();
    }
    fn connect(&mut self, key: &WifiRowKey) {
        if self.stale.contains(key) {
            return;
        }
        let Some(row) = self.snapshot.rows.iter().find(|r| &r.key == key) else {
            return;
        };
        if self.editing.as_ref() == Some(key) {
            if self.edit.valid(row.security) {
                let psk = self.edit.value.clone();
                self.command(WifiCommand::AddAndActivate {
                    key: key.clone(),
                    psk,
                });
                self.finish_edit();
            }
        } else if row.is_active || row.state == WifiState::Connecting {
            self.command(WifiCommand::Deactivate { key: key.clone() });
        } else if row.saved_connection_path.is_some() {
            self.command(WifiCommand::Activate { key: key.clone() });
        } else if matches!(
            row.security,
            SecurityType::Wep | SecurityType::WpaPsk | SecurityType::Sae
        ) {
            self.begin_edit(key.clone());
        } else {
            self.command(WifiCommand::AddAndActivate {
                key: key.clone(),
                psk: String::new(),
            });
        }
    }
    fn activate(&mut self, hit: Hit) {
        match hit {
            Hit::Switch
                if self.snapshot.hardware_enabled && self.snapshot.airplane != Some(true) =>
            {
                self.command(WifiCommand::SetWireless(!self.snapshot.wireless_enabled))
            }
            Hit::Search => self.filter_focused = true,
            Hit::Row(key) | Hit::Connect(key) => self.connect(&key),
            Hit::Password(_) => self.filter_focused = false,
            Hit::Show(_) => self.edit.show = !self.edit.show,
            _ => {}
        }
    }
    fn input(&mut self, ev: Ev) -> bool {
        let Some(o) = self.open.as_mut() else {
            return false;
        };
        match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => {
                let h = o.layout.hit(pos);
                if h != o.hover {
                    o.hover = h;
                    return true;
                }
            }
            Ev::Leave | Ev::Cancel => {
                o.hover = None;
                o.pressed = None;
                self.refresh();
                return true;
            }
            Ev::Button {
                button: Button::Left,
                down: true,
                pos,
            } => o.pressed = o.layout.hit(pos),
            Ev::Button {
                button: Button::Left,
                down: false,
                pos,
            } => {
                let pressed = o.pressed.take();
                if let Some(hit) = pressed
                    && Some(hit.clone()) == o.layout.hit(pos)
                {
                    self.activate(hit);
                    return true;
                }
            }
            Ev::Wheel { steps, pos } if pos.1 >= LIST_TOP => {
                self.scroll -= steps * 3.0 * ROW;
                self.clamp_scroll();
                return true;
            }
            _ => {}
        }
        false
    }
    fn key(&mut self, key: Key, text: &str) -> bool {
        if !self.is_open() {
            return false;
        }
        if key == Key::Escape {
            return false;
        }
        if key == Key::Enter {
            if let Some(k) = self.editing.clone() {
                self.connect(&k);
                return true;
            }
            return false;
        }
        let field = if self.editing.is_some() && !self.filter_focused {
            &mut self.edit
        } else {
            &mut self.filter
        };
        field.key(key, text);
        if (self.filter_focused || self.editing.is_none())
            && let Some(h) = &self.handle
        {
            h.set_filter(self.filter.value.clone());
        }
        true
    }
    fn layout(&self) -> Layout {
        Layout::build(&self.snapshot, self.editing.as_ref(), self.scroll)
    }
    #[allow(clippy::too_many_arguments)]
    fn open(
        &mut self,
        env: &mut Env<'_>,
        panel: u32,
        layer: &ZwlrLayerSurfaceV1,
        anchor: i32,
        panel_width: i32,
        dpr: f64,
        seat: &WlSeat,
        serial: u32,
    ) -> bool {
        let Some(wm) = env.globals.wm_base.as_ref() else {
            return false;
        };
        self.generation = self.generation.wrapping_add(1);
        let surface = env.compositor.create_surface(env.qh);
        let viewport = env.globals.viewporter.get_viewport(&surface, env.qh, Plain);
        viewport.set_destination(WIDTH, HEIGHT);
        let blur = env
            .globals
            .blur
            .as_ref()
            .map(|m| m.get_background_effect(&surface, env.qh, Plain));
        let xdg = wm.get_xdg_surface(&surface, env.qh, SurfaceData { generation: self.generation });
        let positioner = wm.create_positioner(env.qh, Plain);
        let x = anchor.clamp(0, (panel_width - WIDTH).max(0));
        positioner.set_anchor_rect(x, 0, 1, 1);
        positioner.set_anchor(Anchor::TopRight);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_size(WIDTH, HEIGHT);
        positioner
            .set_constraint_adjustment(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY);
        let popup = xdg.get_popup(
            None,
            &positioner,
            env.qh,
            PopupData {
                generation: self.generation,
            },
        );
        positioner.destroy();
        popup.grab(seat, serial);
        layer.get_popup(&popup);
        surface.commit();
        self.panel = Some(panel);
        self.open = Some(Open {
            generation: self.generation,
            surface,
            xdg,
            popup,
            viewport,
            blur,
            buffer: None,
            configured: false,
            dpr,
            layout: self.layout(),
            hover: None,
            pressed: None,
        });
        if let Some(h) = &self.handle {
            h.set_visible(true);
        }
        log::info(
            "wifi-menu",
            &[("state", "open"), ("panel", &panel.to_string())],
        );
        true
    }
    fn close(&mut self) -> Option<u32> {
        let o = self.open.take()?;
        if let Some(h) = &self.handle {
            h.set_visible(false);
            h.set_filter(String::new());
            h.set_editing(false);
        }
        self.editing = None;
        self.edit = Edit::default();
        self.filter = Edit::default();
        self.filter_focused = false;
        self.scroll = 0.0;
        o.popup.destroy();
        o.xdg.destroy();
        o.surface.attach(None, 0, 0);
        o.surface.commit();
        o.viewport.destroy();
        if let Some(blur) = o.blur {
            blur.destroy();
        }
        o.surface.destroy();
        log::info("wifi-menu", &[("state", "closed")]);
        self.panel.take()
    }
    fn paint(&mut self, ui: &mut Ui, env: &mut Env<'_>) {
        let lay = self.layout();
        let Some(o) = self.open.as_mut() else {
            return;
        };
        o.layout = lay;
        if !o.configured {
            return;
        }
        let dpr = o.dpr;
        let Some(mut pm) = ui.frame(
            (WIDTH as f64 * dpr).ceil() as u32,
            (HEIGHT as f64 * dpr).ceil() as u32,
            dpr,
        ) else {
            return;
        };
        render(
            ui,
            &mut pm,
            &self.snapshot,
            &o.layout,
            self.editing.as_ref(),
            &self.edit,
            &self.filter,
            self.filter_focused,
            o.hover.as_ref(),
            dpr,
        );
        let Some(buffer) = buffer_of(env.pool, &pm) else {
            return;
        };
        o.xdg.set_window_geometry(0, 0, WIDTH, HEIGHT);
        if buffer.attach_to(&o.surface).is_err() {
            return;
        }
        o.surface
            .damage_buffer(0, 0, pm.width() as i32, pm.height() as i32);
        o.surface.commit();
        o.buffer = Some(buffer);
    }
}

pub struct SurfaceData {
    generation: u32,
}
impl Dispatch2<XdgSurface, App> for SurfaceData {
    fn event(
        &self,
        app: &mut App,
        proxy: &XdgSurface,
        event: xdg_surface::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            if app.wifi_popup.open.as_ref().is_some_and(|o| o.generation == self.generation && o.xdg == *proxy) {
                app.wifi_configured();
            }
        }
    }
}
pub struct PopupData {
    generation: u32,
}
impl Dispatch2<XdgPopup, App> for PopupData {
    fn event(
        &self,
        app: &mut App,
        _: &XdgPopup,
        event: xdg_popup::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let xdg_popup::Event::PopupDone = event
            && app
                .wifi_popup
                .open
                .as_ref()
                .is_some_and(|o| o.generation == self.generation)
        {
            app.close_wifi();
        }
    }
}

impl App {
    pub(crate) fn wifi_woke(&mut self) {
        self.wifi_popup.refresh();
        self.wifi_paint();
    }
    fn wifi_paint(&mut self) {
        let mut env = Env {
            globals: &self.globals,
            compositor: &self.compositor,
            pool: &mut self.pool,
            qh: &self.qh,
            tip_shadow: None,
            menu_shadow: None,
        };
        if let Some(ui) = self.surfaces.menu_mut().1 {
            self.wifi_popup.paint(ui, &mut env);
        }
    }
    pub(crate) fn wifi_configured(&mut self) {
        if let Some(o) = self.wifi_popup.open.as_mut() {
            o.configured = true;
        }
        self.wifi_paint();
    }
    pub(crate) fn wifi_input(&mut self, ev: Ev) {
        if self.wifi_popup.input(ev) {
            self.wifi_paint();
        }
    }
    pub(crate) fn wifi_key(&mut self, event: KeyEvent) {
        if !self.wifi_popup.is_open() {
            return;
        }
        let key = match event.keysym {
            Keysym::Escape => Key::Escape,
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
            Keysym::BackSpace => Key::Backspace,
            Keysym::Left => Key::Left,
            Keysym::Right => Key::Right,
            _ => Key::Text,
        };
        if key == Key::Escape {
            self.close_wifi();
            return;
        }
        let text = event.utf8.as_deref().unwrap_or("");
        if key != Key::Text || !text.is_empty() {
            self.wifi_popup.key(key, text);
            self.wifi_paint();
        }
    }
    pub(crate) fn toggle_wifi(&mut self, at: usize, anchor: i32) {
        if !toggled(self.wifi_popup.is_open(), self.wifi_open_at_press) {
            self.close_wifi();
            return;
        }
        let Some(panel) = self.panels.get(at) else {
            return;
        };
        let Some(placement) = panel.placement() else {
            return;
        };
        let Some(seat) = self.seat.grab_seat().cloned() else {
            return;
        };
        let serial = self.seat.press_serial;
        let (id, layer, surface) = (panel.id, panel.layer().clone(), panel.surface().clone());
        let width = placement.logical.0 as i32;
        if let Some(h) = self.loop_handle.clone() {
            self.wifi_popup.ensure_worker(&h);
        }
        self.wifi_popup.refresh();
        self.actions.close_menu();
        layer.set_keyboard_interactivity(interactivity(true));
        surface.commit();
        let mut env = Env {
            globals: &self.globals,
            compositor: &self.compositor,
            pool: &mut self.pool,
            qh: &self.qh,
            tip_shadow: None,
            menu_shadow: None,
        };
        if !self.wifi_popup.open(
            &mut env,
            id,
            &layer,
            anchor,
            width,
            f64::from(placement.scale120) / 120.0,
            &seat,
            serial,
        ) {
            layer.set_keyboard_interactivity(interactivity(false));
            surface.commit();
        }
    }
    pub(crate) fn close_wifi(&mut self) {
        let Some(id) = self.wifi_popup.close() else {
            return;
        };
        if let Some(panel) = self.panels.iter().find(|p| p.id == id) {
            panel
                .layer()
                .set_keyboard_interactivity(interactivity(false));
            panel.surface().commit();
        }
    }
}

#[cfg(test)]
mod tests;
