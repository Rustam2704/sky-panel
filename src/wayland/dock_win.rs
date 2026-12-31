//! The dock's own windows (steps 3.3 / 3.4): the right-click menu of a slot, the hover list of an app's windows. All are
//! `xdg_popup`s parented to the panel's layer surface (`zwlr_layer_surface_v1.get_popup`): the menus with a grab like the panel's own menu
//! (`popup.rs`, probe 0.9 (e)), the list without one (probe 0.9 (a): the panel's warm-up surface, `org_kde_plasma_surface.set_role(5)`, used as an xdg_popup
//! with positioner anchor_rect (x, y, 1, 1), anchor 7, gravity 8, size 312 x 46, constraint adjustment 3, no grab).
//!
//! This file has the window objects, the placement rules (`QMenuProxy::openRelative`, `Dialog::popupPosition`) and the pictures; what the windows
//! mean is `dock_ui.rs`.

use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};
use wayland_client::protocol::{wl_callback, wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};

use super::app::{App, Globals, Plain};
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;
use super::protocols::plasma_shell::client::org_kde_plasma_surface::OrgKdePlasmaSurface;
use super::protocols::shadow::client::org_kde_kwin_shadow::OrgKdeKwinShadow;
use super::surfaces::{buffer_of, ShadowSet, Ui};
use super::tooltip::Unsent;
use crate::items::dock_click::{MenuEntry, MenuId};
use crate::items::dock_list as list;
use crate::wayland::kit;
use crate::items::dock::WinRef;
use crate::log;
use crate::render::elide::elide_right;
use crate::render::text::{Raster, TextStyle};

/// Which of the dock's windows an xdg object belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Which {
    /// `PlasmaExtras.Menu { id: menu }`: the menu of a slot
    Menu,
    /// `PlasmaCore.Dialog { id: listPopup }`
    List,
}

/// User data of the `xdg_surface` of a dock window.
pub struct SurfData {
    pub which: Which,
    pub generation: u32,
}

impl Dispatch2<XdgSurface, App> for SurfData {
    fn event(&self, app: &mut App, proxy: &XdgSurface, event: xdg_surface::Event, _: &Connection, _: &QueueHandle<App>) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            app.dock_win_configured(self.which, self.generation);
        }
    }
}

/// User data of the `xdg_popup` of a dock window: which opening it belongs to (a late event of a closed window is ignored).
pub struct PopupData {
    pub which: Which,
    pub generation: u32,
}

impl Dispatch2<XdgPopup, App> for PopupData {
    fn event(&self, app: &mut App, _: &XdgPopup, event: xdg_popup::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => log::info("dock-win", &[("window", &format!("{:?}", self.which)), ("state", "placed"), ("x", &x.to_string()), ("y", &y.to_string()), ("size", &format!("{width}x{height}"))]),
            xdg_popup::Event::PopupDone => app.dock_win_done(self.which, self.generation),
            xdg_popup::Event::Repositioned { token } => log::info("dock-win", &[("window", &format!("{:?}", self.which)), ("state", "repositioned"), ("token", &token.to_string())]),
            _ => {}
        }
    }
}

/// User data of the `wl_surface.frame` callback of the list's drop animation.
pub struct FrameData {
    pub generation: u32,
}

impl Dispatch2<wl_callback::WlCallback, App> for FrameData {
    fn event(&self, app: &mut App, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wl_callback::Event::Done { .. } = event {
            app.dock_win_frame(self.generation);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// placement

/// An integer rectangle (x, y, w, h) in global logical px.
pub type IRect4 = (i32, i32, i32, i32);

/// `QMenuProxy::openRelative` (`qmenu.cpp:361-457`) for the two placements the dock uses; the result is the menu's top-left in global px.
/// `slot`: the visual parent's rectangle; `size`: the menu's; `screen`: the screen the parent's window is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// `BottomPosedLeftAlignedPopup`: below the slot, left edges aligned (the dock's menu, the panel is on the top edge)
    BottomLeft,
}

pub fn menu_position(placement: Placement, slot: IRect4, size: (i32, i32), screen: IRect4) -> (i32, i32) {
    let (sx, sy, sw, sh) = slot;
    let (w, h) = size;
    let (mut x, mut y, dx, dy) = match placement {
        Placement::BottomLeft => (sx, sy + sh, -w + sw, -h - sh),
    };
    // boundaryCorrection: the two corrections of each axis are independent ifs, in the original's order
    if x < screen.0 {
        x += dx;
    }
    if y < screen.1 {
        y += dy;
    }
    if screen.0 + screen.2 < x + w {
        x += dx;
    }
    if screen.1 + screen.3 < y + h {
        y += dy;
    }
    (x, y)
}

/// `Dialog::popupPosition` (`dialog.cpp:983-1141`) for `location: TopEdge` and `type: Tooltip`: below the visual parent (`parentGeometryBounds.bottom()` =
/// the last row of the parent's integer rectangle), centred on it with C++ integer truncation, pushed inside the screen horizontally.
pub fn list_position(slot: IRect4, size: (i32, i32), screen: IRect4) -> (i32, i32) {
    let (sx, sy, sw, sh) = slot;
    let centre_x = f64::from(sx) + (f64::from(sw) - f64::from(size.0)) / 2.0;
    let mut x = centre_x.trunc() as i32;
    let y = sy + sh - 1;
    let (left, right) = (screen.0, screen.0 + screen.2 - 1);
    if x < left {
        x = left;
    }
    if x + size.0 > right {
        x = left.max(right - size.0 + 1);
    }
    (x, y)
}

// ---------------------------------------------------------------------------------------------------------------------------------
// the window object

/// What opening a window needs from the application.
pub struct Env<'a> {
    pub globals: &'a Globals,
    pub compositor: &'a CompositorState,
    pub pool: &'a mut SlotPool,
    pub qh: &'a QueueHandle<App>,
}

pub struct Spec<'a> {
    pub which: Which,
    pub generation: u32,
    pub layer: &'a ZwlrLayerSurfaceV1,
    /// the 1 x 1 anchor rectangle's origin in the layer surface, logical px
    pub anchor: (i32, i32),
    pub size: (i32, i32),
    pub grab: Option<(&'a WlSeat, u32)>,
    /// the list: `org_kde_plasma_surface` role 5 at this global position
    pub plasma_at: Option<(i32, i32)>,
    pub shadow: Option<&'a ShadowSet>,
}

/// Where a window stands with the compositor's configures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placed {
    /// none came yet: a picture now is a protocol error (`xdg_surface.unconfigured_buffer`)
    New,
    /// it has its place and picture, and waits for the configure of another size
    Resizing,
    Ready,
}

impl Placed {
    /// Another size was asked for.
    fn resized(self) -> Placed {
        match self {
            Placed::New => Placed::New,
            Placed::Resizing | Placed::Ready => Placed::Resizing,
        }
    }

    /// A picture of the window's size may go out now; else it goes with the configure.
    fn takes_picture(self) -> bool {
        self == Placed::Ready
    }

    /// The empty picture of a window that goes may go out now: it needs no new size, so it does not wait for one.
    fn takes_last_picture(self) -> bool {
        self != Placed::New
    }
}

pub struct Win {
    pub which: Which,
    pub generation: u32,
    surface: WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    plasma: Option<OrgKdePlasmaSurface>,
    viewport: WpViewport,
    blur: Option<ExtBackgroundEffectSurfaceV1>,
    shadow: Option<OrgKdeKwinShadow>,
    pub size: (i32, i32),
    /// how much of the window the picture covers, logical px from the top (`None`: all of it); the blur behind follows it
    shown: Option<i32>,
    /// the bottom part of the window that holds nothing, logical px ([`Win::set_tail`])
    tail: i32,
    content: Option<Pixmap>,
    buffer: Option<Buffer>,
    placed: Placed,
}

fn positioner(env: &Env<'_>, anchor: (i32, i32), size: (i32, i32)) -> Option<wayland_protocols::xdg::shell::client::xdg_positioner::XdgPositioner> {
    let wm = env.globals.wm_base.as_ref()?;
    let p = wm.create_positioner(env.qh, Plain);
    p.set_anchor_rect(anchor.0, anchor.1, 1, 1);
    p.set_anchor(Anchor::TopRight);
    p.set_gravity(Gravity::BottomRight);
    p.set_size(size.0, size.1);
    p.set_constraint_adjustment(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY);
    p.set_offset(0, 0);
    Some(p)
}

impl Win {
    /// Create the popup; the picture goes out at the first configure (`set_content` before or after).
    pub fn open(env: &mut Env<'_>, spec: &Spec<'_>) -> Option<Win> {
        let wm = env.globals.wm_base.as_ref()?;
        let surface = env.compositor.create_surface(env.qh);
        let plasma = spec.plasma_at.and_then(|at| {
            env.globals.plasma_shell.as_ref().map(|s| {
                let p = s.get_surface(&surface, env.qh, Plain);
                p.set_role(super::tooltip::ROLE_TOOLTIP);
                if p.version() >= 5 {
                    p.set_skip_switcher(1);
                }
                p.set_skip_taskbar(1);
                if p.version() >= 4 {
                    p.set_panel_takes_focus(0);
                }
                p.set_position(at.0, at.1);
                p
            })
        });
        let viewport = env.globals.viewporter.get_viewport(&surface, env.qh, Plain);
        let blur = env.globals.blur.as_ref().map(|m| m.get_background_effect(&surface, env.qh, Plain));
        let shadow = match (env.globals.shadow.as_ref(), spec.shadow) {
            (Some(m), Some(set)) => Some(set.attach_to(m, &surface, env.qh)),
            _ => None,
        };
        viewport.set_destination(spec.size.0, spec.size.1);
        let xdg = wm.get_xdg_surface(&surface, env.qh, SurfData { which: spec.which, generation: spec.generation });
        let p = positioner(env, spec.anchor, spec.size)?;
        let popup = xdg.get_popup(None, &p, env.qh, PopupData { which: spec.which, generation: spec.generation });
        p.destroy();
        if let Some((seat, serial)) = spec.grab {
            popup.grab(seat, serial);
        }
        spec.layer.get_popup(&popup);
        surface.commit();
        Some(Win { which: spec.which, generation: spec.generation, surface, xdg, popup, plasma, viewport, blur, shadow, size: spec.size, shown: None, tail: 0, content: None, buffer: None, placed: Placed::New })
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }

    /// The picture to show; attached at once when the window is configured, else at the configure: the answer is `Ok` then, and a
    /// failure is told by [`Win::configured`]. `Err`: the picture could not be sent. That is a failed show: the window's owner
    /// writes the reason into the journal and ends the window.
    #[must_use = "a picture that was not sent is a failed show: the window's owner ends the window"]
    pub fn set_content(&mut self, env: &mut Env<'_>, pixmap: Pixmap) -> Result<(), Unsent> {
        self.content = Some(pixmap);
        if !self.placed.takes_picture() {
            return Ok(());
        }
        self.attach(env)
    }

    /// The picture covers only the top `rows` logical px of the window (the list on its way in or out). Goes out with the next picture.
    pub fn set_shown(&mut self, rows: i32) {
        self.shown = Some(rows);
    }

    /// The bottom `tail` logical px of the window hold nothing: the picture is empty there and nothing is blurred behind it (a list
    /// that lost rows under the pointer keeps its window until the pointer is off that part). Goes out with the next picture.
    pub fn set_tail(&mut self, tail: i32) {
        self.tail = tail.max(0);
    }

    /// The window's last picture before it goes: nothing. An empty picture, no blur behind it, no shadow around it, so what the
    /// compositor animates away after the window is gone is nothing either. The window is not used after this; dropping it closes it.
    pub fn vanish(&mut self, env: &mut Env<'_>) {
        if let Some(s) = self.shadow.take() {
            if let Some(m) = env.globals.shadow.as_ref() {
                m.unset(&self.surface);
            }
            s.destroy();
        }
        // a configure that still comes finds no picture to send
        let Some(empty) = self.content.take().and_then(|pm| Pixmap::new(pm.width(), pm.height())) else { return };
        if !self.placed.takes_last_picture() {
            return;
        }
        // the window's geometry and the size on the screen stay those of the picture that is up: the empty one covers exactly that
        let Some(buffer) = buffer_of(env.pool, &empty) else { return self.last_picture_unsent(Unsent::NoBuffer) };
        if buffer.attach_to(&self.surface).is_err() {
            return self.last_picture_unsent(Unsent::NotAttached);
        }
        self.surface.damage_buffer(0, 0, empty.width() as i32, empty.height() as i32);
        if let Some(blur) = &self.blur {
            blur.set_blur_region(None);
        }
        self.surface.commit();
        self.buffer = Some(buffer);
    }

    /// A last picture that could not be sent: the window is dropped right after whatever happens, so there is nobody to tell and
    /// nothing to end; the journal gets the reason.
    fn last_picture_unsent(&self, why: Unsent) {
        log::warn("dock-win", &[("window", &format!("{:?}", self.which)), ("state", "last-picture-failed"), ("reason", why.word())]);
    }

    /// `xdg_surface.configure` (acknowledged): the picture goes out. `Err`: it could not be sent, a failed show as at
    /// [`Win::set_content`].
    #[must_use = "a picture that was not sent is a failed show: the window's owner ends the window"]
    pub fn configured(&mut self, env: &mut Env<'_>) -> Result<(), Unsent> {
        self.placed = Placed::Ready;
        self.attach(env)
    }

    /// Sends the picture, if the window has one, in a new buffer with the window's geometry and the blur under it. `Err`: it
    /// could not be sent and nothing was committed, so the screen keeps what it had, which before a first picture is nothing.
    fn attach(&mut self, env: &mut Env<'_>) -> Result<(), Unsent> {
        let Some(pm) = self.content.as_ref() else { return Ok(()) };
        let (w, h) = self.size;
        let buffer = buffer_of(env.pool, pm).ok_or(Unsent::NoBuffer)?;
        self.xdg.set_window_geometry(0, 0, w, h);
        self.viewport.set_destination(w, h);
        buffer.attach_to(&self.surface).map_err(|_| Unsent::NotAttached)?;
        self.surface.damage_buffer(0, 0, pm.width() as i32, pm.height() as i32);
        if let Some(blur) = &self.blur {
            let body = (h - self.tail).max(0);
            let shown = self.shown.map_or(body, |s| s.clamp(0, body));
            match Region::new(env.compositor) {
                // Blur only under the whole list (the window without its empty tail). A strip a few px high (the first frames of the drop-in, the last of the
                // drop-out) makes KWin's blur halve it down to a zero-height texture: "Failed to create an offscreen
                // framebuffer", 154 times a boot (P195). The drop takes 25 ms; the blur joins on its last frame.
                Ok(region) if body > 0 && shown >= body => {
                    region.add(0, 0, w, body);
                    blur.set_blur_region(Some(region.wl_region()));
                }
                Ok(_) => blur.set_blur_region(None),
                Err(_) => {}
            }
        }
        self.surface.commit();
        self.buffer = Some(buffer);
        Ok(())
    }

    /// The window is placed again: another size (the list gained or lost a row) or another anchor (the list went to another slot).
    /// `xdg_popup.reposition` with a new positioner, the picture follows the configure. False when this window cannot be placed
    /// again (an xdg_popup older than version 3 has no `reposition`): the caller then replaces the window.
    #[must_use]
    pub fn resize(&mut self, env: &mut Env<'_>, anchor: (i32, i32), size: (i32, i32), plasma_at: Option<(i32, i32)>) -> bool {
        if self.popup.version() < 3 {
            return false;
        }
        let Some(p) = positioner(env, anchor, size) else { return false };
        let size_changed = self.size != size;
        self.size = size;
        if let (Some(plasma), Some(at)) = (&self.plasma, plasma_at) {
            plasma.set_position(at.0, at.1);
        }
        self.popup.reposition(&p, 0);
        p.destroy();
        if size_changed {
            self.placed = self.placed.resized();
        }
        true
    }

    /// Ask for a `frame` callback (the drop animation draws one picture per frame).
    pub fn request_frame(&self, qh: &QueueHandle<App>) {
        self.surface.frame(qh, FrameData { generation: self.generation });
        self.surface.commit();
    }
}

/// The window goes with its owner: whoever drops or replaces a `Win` closes it (the popup, its xdg_surface, the contents, then the
/// surface: the wire's order). There is no other way to close one, so a window cannot outlive the state that owns it.
impl Drop for Win {
    fn drop(&mut self) {
        self.popup.destroy();
        self.xdg.destroy();
        self.surface.attach(None, 0, 0);
        self.surface.commit();
        self.viewport.destroy();
        if let Some(b) = &self.blur {
            b.destroy();
        }
        if let Some(s) = &self.shadow {
            s.destroy();
        }
        if let Some(p) = &self.plasma {
            p.destroy();
        }
        self.surface.destroy();
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// pictures

/// A filled rounded rectangle (`Rectangle { radius }`) at logical position, device scale `dpr`.
fn fill_round(pm: &mut Pixmap, r: (f64, f64, f64, f64), radius: f64, rgb: [u8; 3], alpha: f64, dpr: f64) {
    let (x0, y0, x1, y1) = ((r.0 * dpr) as f32, (r.1 * dpr) as f32, ((r.0 + r.2) * dpr) as f32, ((r.1 + r.3) * dpr) as f32);
    let rad = (radius * dpr).min(f64::from(x1 - x0) / 2.0).min(f64::from(y1 - y0) / 2.0) as f32;
    let k = 0.552_284_8 * rad;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + rad, y0);
    pb.line_to(x1 - rad, y0);
    pb.cubic_to(x1 - rad + k, y0, x1, y0 + rad - k, x1, y0 + rad);
    pb.line_to(x1, y1 - rad);
    pb.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
    pb.line_to(x0 + rad, y1);
    pb.cubic_to(x0 + rad - k, y1, x0, y1 - rad + k, x0, y1 - rad);
    pb.line_to(x0, y0 + rad);
    pb.cubic_to(x0, y0 + rad - k, x0 + rad - k, y0, x0 + rad, y0);
    pb.close();
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], (alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn device(v: f64, dpr: f64) -> u32 {
    (v * dpr).ceil() as u32
}

/// An icon (`Kirigami.Icon`) drawn at logical (x, y), `box_logical` square, at `opacity`.
fn draw_icon(ui: &mut Ui, pm: &mut Pixmap, name: &str, box_logical: u32, at: (f64, f64), opacity: f32, dpr: f64) {
    let Some(icon) = ui.icon(name, box_logical, dpr) else { return };
    draw_picture(pm, &icon, at, opacity, dpr);
}

fn draw_picture(pm: &mut Pixmap, icon: &Pixmap, at: (f64, f64), opacity: f32, dpr: f64) {
    let paint = PixmapPaint { opacity, ..PixmapPaint::default() };
    pm.draw_pixmap((at.0 * dpr).round() as i32, (at.1 * dpr).round() as i32, icon.as_ref(), &paint, Transform::identity(), None);
}

/// The shape of `icon` in one colour: every pixel keeps its coverage and takes `rgb`.
fn in_colour(icon: &Pixmap, rgb: [u8; 3]) -> Option<Pixmap> {
    let mut out = Pixmap::new(icon.width(), icon.height())?;
    for (to, from) in out.pixels_mut().iter_mut().zip(icon.pixels()) {
        let a = from.alpha();
        let part = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
        // premultiplied: each channel is the colour times the coverage, so it never passes the alpha
        if let Some(pixel) = tiny_skia::PremultipliedColorU8::from_rgba(part(rgb[0]), part(rgb[1]), part(rgb[2]), a) {
            *to = pixel;
        }
    }
    Some(out)
}

/// Qt's `Text.ElideRight`: the longest prefix whose text with an ellipsis fits `max` (the rule is `render::elide`, shared with the tray menu).
fn elide(ui: &mut Ui, text: &str, style: &TextStyle, max: f64) -> String {
    elide_right(text, max, |s| ui.shape(s, style).width)
}

// ----------------------------------------------------------------------------------------------- the menus (QMenu, Breeze rules)

// The sizes are the constants of `items::dock_list` (`PAD`, `ROW_H`, `bar_width`), so the menu of a slot and the same cells below a held list
// are one size; `wayland::kit` lights those cells. `HOVER`, how strongly the list of windows lights the row under the pointer, is the tray
// menu's own constant: the two lists are lit alike.
use crate::tray::menu::HOVER;

/// The menu's shadow offsets (left, top, right, bottom) of the original's `org_kde_kwin_shadow` (probe 0.9 (e)).
pub const MENU_SHADOW: (u32, u32, u32, u32) = (26, 21, 26, 31);

#[derive(Debug)]
pub struct MenuLayout {
    pub size: (i32, i32),
    bar: list::Bar,
    pinned: bool,
}

pub fn bar_layout(pinned: bool, entries: &[MenuEntry]) -> MenuLayout {
    let bar = list::Bar::of(entries);
    MenuLayout { size: ((list::bar_width(bar) + 2.0 * list::PAD) as i32, (list::ROW_H + 2.0 * list::PAD) as i32), bar, pinned }
}

/// The button under a point (an index into the entries).
pub fn menu_entry_at(lay: &MenuLayout, p: (f64, f64)) -> Option<usize> {
    list::bar_cell_at(lay.bar, None, (p.0 - list::PAD, p.1 - list::PAD))
}

/// Draw the same action cells in a slot popup and below a held list.
#[allow(clippy::too_many_arguments)]
fn paint_bar(ui: &mut Ui, pm: &mut Pixmap, entries: &[MenuEntry], pinned: bool, hover: Option<usize>, origin: (f64, f64), avail: Option<f64>, dpr: f64) {
    let sky = ui.sky.clone();
    for (i, (id, (x, y, w, h))) in list::bar_cells(list::Bar::of(entries), avail).enumerate() {
        let Some(entry) = entries.iter().find(|e| e.id == id || (id == MenuId::Pin && e.id == MenuId::Unpin)) else { continue };
        let at = (origin.0 + x, origin.1 + y);
        let is_pin = id == MenuId::Pin;
        let hovered = hover == Some(i);
        kit::plate(pm, (at.0, at.1, w, h), if is_pin && pinned { kit::Plate::On } else { kit::Plate::Off }, kit::Look { hover: hovered, pressed: false, focus: false, enabled: true }, &sky, dpr);
        let label = if is_pin { "" } else { entry.label };
        let mut style = ui.style(1.0, dpr);
        style.size_px = list::BAR_TEXT_PX as f32;
        style.bold = false;
        let mut run = (!label.is_empty()).then(|| ui.shape(label, &style));
        for px in [12.0, 11.0] {
            if list::BAR_ICON + run.as_ref().map_or(0.0, |r| list::BAR_ICON_GAP + r.width) <= w - 16.0 { break; }
            style.size_px = px;
            run = (!label.is_empty()).then(|| ui.shape(label, &style));
        }
        let content_w = list::BAR_ICON + run.as_ref().map_or(0.0, |r| list::BAR_ICON_GAP + r.width);
        let icon_at = (at.0 + (w - content_w) / 2.0, at.1 + (h - list::BAR_ICON) / 2.0);
        if id == MenuId::Close {
            if let Some(icon) = ui.icon(entry.icon, list::BAR_ICON as u32, dpr).and_then(|icon| in_colour(&icon, KILL)) {
                draw_picture(pm, &icon, icon_at, 1.0, dpr);
            }
        } else {
            let opacity = if is_pin { if pinned || hovered { 1.0 } else { 0.7 } } else if hovered { 1.0 } else { 0.85 };
            draw_icon(ui, pm, entry.icon, list::BAR_ICON as u32, icon_at, opacity, dpr);
        }
        if let Some(run) = run {
            ui.engine.draw(pm, &run, &style, icon_at.0 + list::BAR_ICON + list::BAR_ICON_GAP, at.1 + (h - run.height) / 2.0, Raster::Freetype);
        }
    }
}

/// The slot popup's action bar.
pub fn paint_menu(ui: &mut Ui, entries: &[MenuEntry], lay: &MenuLayout, hover: Option<usize>, dpr: f64) -> Option<Pixmap> {
    let (w, h) = lay.size;
    let mut pm = ui.frame(device(f64::from(w), dpr), device(f64::from(h), dpr), dpr)?;
    paint_bar(ui, &mut pm, entries, lay.pinned, hover, (list::PAD, list::PAD), None, dpr);
    Some(pm)
}

// ----------------------------------------------------------------------------------------------- the list (`listWindow`, `ListRow`)

/// The picture of the button that ends a window's program, and its colour: Breeze's `NegativeText` (`#da4453`), the red of what
/// destroys.
pub const KILL_ICON: &str = "process-stop";
const KILL: [u8; 3] = [0xda, 0x44, 0x53];

/// What the list's picture shows besides the rows.
pub struct ListLook<'a> {
    pub wins: &'a [WinRef],
    pub viewport: list::Viewport,
    pub bar_entries: &'a [MenuEntry],
    pub bar_pinned: bool,
    pub bar_hover: Option<usize>,
    /// the row under the pointer (`hover.hovered`) and the part of it (`closeHover.hovered`: the close button)
    pub hover: Option<(usize, list::Part)>,
    pub accent: [u8; 3],
    /// `drop.dropOffset`
    pub offset: f64,
}

/// The list's static picture and what it was drawn from (`DockUi::list_cache` owns one).
pub struct ListCache {
    wins: Vec<WinRef>,
    viewport: list::Viewport,
    bar_entries: Vec<MenuEntry>,
    bar_pinned: bool,
    bar_hover: Option<usize>,
    hover: Option<(usize, list::Part)>,
    accent: [u8; 3],
    /// foreground colour used for text and separators; a theme change must miss the cache
    fg: [u8; 4],
    dpr_bits: u64,
    content: Pixmap,
}

fn paint_list_content(ui: &mut Ui, look: &ListLook<'_>, dw: u32, dh: u32, dpr: f64) -> Option<Pixmap> {
    let mut content = ui.frame(dw, dh, dpr)?;
    let mut title = ui.style(1.0, dpr);
    // `font.pixelSize: 14`
    title.size_px = 14.0;
    for (row, local) in look.viewport.rows() {
        let Some(win) = look.wins.get(row) else { continue };
        let (rx, ry, rw, rh) = list::row_rect(local);
        let lit = look.hover.is_some_and(|(r, _)| r == row);
        // `Rectangle { radius: 4; color: accent; opacity: hovered || menu row ? 0.22 : 0 }`
        if lit {
            fill_round(&mut content, (rx, ry, rw, rh), 4.0, look.accent, f64::from(HOVER), dpr);
        }
        // `Rectangle { visible: win.active; width: 3; height: parent.height - 12; radius: 1; anchors.verticalCenter }`
        if win.active {
            fill_round(&mut content, (rx, ry + 6.0, 3.0, rh - 12.0), 1.0, look.accent, 1.0, dpr);
        }
        // `Kirigami.Icon { source: win.icon; 22 x 22 }`
        if let Some(icon) = win.icon.as_deref().filter(|n| !n.is_empty())
            && let Some(picture) = ui.program_icon(icon, list::ICON as u32, dpr)
        {
            draw_picture(&mut content, &picture, (rx + list::ICON_X, ry + (rh - list::ICON) / 2.0), 1.0, dpr);
        }
        // `Text { elide: ElideRight; opacity: minimized ? 0.6 : 1; font.pixelSize: 14; font.bold: active }`
        let mut style = title.clone();
        style.bold = win.active;
        style.opacity = if win.minimized { 0.6 } else { 1.0 };
        let text = elide(ui, &win.title, &style, list::text_w(look.viewport.kill));
        let run = ui.shape(&text, &style);
        ui.engine.draw(&mut content, &run, &style, rx + list::TEXT_X, ry + (rh - run.height) / 2.0, Raster::Freetype);
        // the close button: `Rectangle { radius: 4; opacity: closeHover ? 0.35 : 0 }` and the 16 px `window-close` at 0.55 / 1
        let close_hover = look.hover == Some((row, list::Part::Close));
        let (cx, cy) = (rx + list::CLOSE_X, ry + (rh - list::CLOSE) / 2.0);
        if close_hover {
            fill_round(&mut content, (cx, cy, list::CLOSE, list::CLOSE), 4.0, look.accent, 0.35, dpr);
        }
        draw_icon(ui, &mut content, "window-close", 16, (cx + (list::CLOSE - 16.0) / 2.0, cy + (list::CLOSE - 16.0) / 2.0), if close_hover { 1.0 } else { 0.55 }, dpr);
        if !look.viewport.kill {
            continue;
        }
        // the button that ends the program (not of the original): the close button's shape left of it, its picture and its plate in
        // the colour of what cannot be taken back
        let kill_hover = look.hover == Some((row, list::Part::Kill));
        let kx = rx + list::KILL_X;
        if kill_hover {
            fill_round(&mut content, (kx, cy, list::CLOSE, list::CLOSE), 4.0, KILL, 0.35, dpr);
        }
        if let Some(icon) = ui.icon(KILL_ICON, 16, dpr).and_then(|icon| in_colour(&icon, KILL)) {
            draw_picture(&mut content, &icon, (kx + (list::CLOSE - 16.0) / 2.0, cy + (list::CLOSE - 16.0) / 2.0), if kill_hover { 1.0 } else { 0.7 }, dpr);
        }
    }
    if let Some((x, y, _, _)) = look.viewport.bar_rect() {
        let fg = [ui.fg[0], ui.fg[1], ui.fg[2]];
        fill_round(&mut content, (x + 4.0, y - 5.0, list::ROW_W - 8.0, 1.0), 0.0, fg, 0.25, dpr);
        paint_bar(ui, &mut content, look.bar_entries, look.bar_pinned, look.bar_hover, (x, y), Some(list::ROW_W), dpr);
    }
    Some(content)
}

/// The list's picture: the `dialogs/background` frame and the rows inside `drop`, shifted by `dropOffset` inside the clipped window.
pub fn paint_list(ui: &mut Ui, cache: &mut Option<ListCache>, look: &ListLook<'_>, dpr: f64) -> Option<Pixmap> {
    let (w, h) = look.viewport.size();
    let (dw, dh) = (device(f64::from(w), dpr), device(f64::from(h), dpr));
    let dpr_bits = dpr.to_bits();
    let hit = cache.as_ref().is_some_and(|c| {
        c.wins == look.wins && c.viewport == look.viewport && c.bar_entries == look.bar_entries && c.bar_pinned == look.bar_pinned && c.bar_hover == look.bar_hover && c.hover == look.hover && c.accent == look.accent && c.fg == ui.fg && c.dpr_bits == dpr_bits
    });
    if !hit {
        let content = paint_list_content(ui, look, dw, dh, dpr)?;
        *cache = Some(ListCache { wins: look.wins.to_vec(), viewport: look.viewport, bar_entries: look.bar_entries.to_vec(), bar_pinned: look.bar_pinned, bar_hover: look.bar_hover, hover: look.hover, accent: look.accent, fg: ui.fg, dpr_bits, content });
    }
    let c = cache.as_ref()?;
    let mut out = Pixmap::new(dw, dh)?;
    out.draw_pixmap(0, (look.offset * dpr).round() as i32, c.content.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    if let Some((at, mark)) = look.viewport.mark(f64::from(h)) {
        fill_round(&mut out, (f64::from(w) - 5.0, at + look.offset, 3.0, mark), 1.5, ui.fg[..3].try_into().unwrap_or([255, 255, 255]), 0.4, dpr);
    }
    Some(out)
}

/// `pm` at the top of an empty picture `h` logical px high: the picture of a window that is taller than its list ([`Win::set_tail`]).
pub fn with_tail(pm: &Pixmap, h: i32, dpr: f64) -> Option<Pixmap> {
    let mut out = Pixmap::new(pm.width(), device(f64::from(h), dpr))?;
    out.draw_pixmap(0, 0, pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: IRect4 = (0, 0, 2880, 1800);

    #[test]
    fn a_window_that_goes_sends_its_last_picture_also_while_it_waits_for_another_size() {
        assert!(Placed::Ready.takes_picture() && Placed::Ready.takes_last_picture());
        let resizing = Placed::Ready.resized();
        assert!(!resizing.takes_picture(), "a picture of the new size waits for its configure");
        assert!(resizing.takes_last_picture(), "the empty one does not");
        // before the first configure a buffer is a protocol error, a resize in that time changes nothing about it
        assert!(!Placed::New.resized().takes_picture() && !Placed::New.resized().takes_last_picture());
    }

    #[test]
    fn the_dock_menu_hangs_below_the_slot_and_moves_in_at_the_right_edge() {
        // slot 44 x 44 at (1000, 2): the menu starts at its bottom left
        assert_eq!(menu_position(Placement::BottomLeft, (1000, 2, 44, 44), (150, 100), SCREEN), (1000, 46));
        // the slot at the right edge of the screen: the menu would pass it -> x += -w + slot.w
        assert_eq!(menu_position(Placement::BottomLeft, (2850, 2, 44, 44), (150, 100), SCREEN), (2850 - 150 + 44, 46));
    }

    // dock list oracle (probe 0.9 (a)): size 312 x 46; the position is centred on the slot and starts at the slot's last row
    #[test]
    fn the_list_is_centred_under_the_slot_and_kept_on_the_screen() {
        assert_eq!(list_position((1700, 2, 44, 44), (312, 46), SCREEN), (1700 + (44 - 312) / 2, 45));
        assert_eq!(list_position((10, 2, 44, 44), (312, 46), SCREEN).0, 0, "pushed in at the left edge");
        assert_eq!(list_position((2860, 2, 44, 44), (312, 46), SCREEN).0, 2880 - 312, "and at the right edge");
    }

    const THEME: &str = include_str!("../../vendor/setup/desktop/share/sky-desktop/theme.json");

    fn test_ui() -> Ui {
        let session = crate::data::sessionconfig::SessionConfig {
            font_family: "Noto Sans".to_string(),
            font_pt: 10.0,
            icon_theme: "breeze".to_string(),
            theme_name: "default".to_string(),
            tooltip_delay_ms: 700,
            startup: Default::default(),
        };
        Ui::load(&|_| None, THEME, &session).expect("a font and a theme")
    }

    fn linear_elide(ui: &mut Ui, text: &str, style: &TextStyle, max: f64) -> String {
        if ui.shape(text, style).width <= max {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        for n in (0..chars.len()).rev() {
            let candidate: String = chars[..n].iter().collect::<String>() + "\u{2026}";
            if ui.shape(&candidate, style).width <= max {
                return candidate;
            }
        }
        "\u{2026}".to_string()
    }

    #[test]
    fn elide_binary_search_matches_linear_scan() {
        let mut ui = test_ui();
        let style = ui.style(1.0, 1.0);
        let samples = [
            "",
            "Short",
            "This is a longer window title for an application window",
            "A very long document name that definitely exceeds normal limits — Mozilla Firefox (Private Browsing)",
            "こんにちは世界！日本語テキストのテストです。",
        ];
        let widths = [5.0, 20.0, 50.0, 100.0, 150.0, 200.0, 300.0, 1000.0];
        for text in samples {
            for &w in &widths {
                let binary = elide(&mut ui, text, &style, w);
                let linear = linear_elide(&mut ui, text, &style, w);
                assert_eq!(binary, linear, "mismatch on text {:?} at max_w {}", text, w);
                if text.len() > binary.len() {
                    assert!(binary.ends_with('\u{2026}'));
                }
            }
        }
    }

    // one rule for the dock and the tray menu: the same font at the same size, the same text and width give the same line
    #[test]
    fn dock_and_tray_elide_the_same_text_the_same_way() {
        let Ok(mut fonts) = crate::tray::menu::Fonts::load(&|k| std::env::var(k).ok(), "Noto Sans") else { return };
        let mut ui = test_ui();
        let style = TextStyle { size_px: crate::tray::menu::TEXT_PX, ..ui.style(1.0, 1.0) };
        let text = "A very long document name that definitely exceeds normal limits - Mozilla Firefox (Private Browsing)";
        for w in [0.0, 30.0, 120.0, 250.0, 5000.0] {
            assert_eq!(elide(&mut ui, text, &style, w), fonts.elide(text, w), "at {w}");
        }
    }

    #[test]
    fn paint_list_caches_static_content_across_animation_offsets() {
        let mut ui = test_ui();
        let win = WinRef {
            slot: 0,
            child: None,
            index: 0,
            uuid: "test-uuid".to_string(),
            title: "Test Window Title That Gets Elided When Needed".to_string(),
            icon: None,
            active: true,
            minimized: false,
            desktops: Vec::new(),
            key: "test".to_string(),
        };
        let wins = vec![win];
        let accent = [100, 150, 200];
        let dpr = 1.0;

        let look_frame1 = ListLook {
            wins: &wins,
            viewport: list::Viewport::new(wins.len(), usize::MAX),
            bar_entries: &[], bar_pinned: false, bar_hover: None,
            hover: None,
            accent,
            offset: -46.0,
        };
        let mut cache = None;
        let pm1 = paint_list(&mut ui, &mut cache, &look_frame1, dpr).expect("first paint_list frame");

        // Verify cache is populated
        let cached_ptr1 = {
            let c = cache.as_ref().expect("cache populated");
            assert_eq!(c.wins, wins);
            c.content.data().as_ptr()
        };

        // Frame 2: only offset changes
        let look_frame2 = ListLook {
            wins: &wins,
            viewport: list::Viewport::new(wins.len(), usize::MAX),
            bar_entries: &[], bar_pinned: false, bar_hover: None,
            hover: None,
            accent,
            offset: 0.0,
        };
        let pm2 = paint_list(&mut ui, &mut cache, &look_frame2, dpr).expect("second paint_list frame");

        // Verify cache hit and same underlying static pixmap was retained
        let cached_ptr2 = cache.as_ref().expect("cache still populated").content.data().as_ptr();
        assert_eq!(cached_ptr1, cached_ptr2, "static content pixmap reused across offset frames");
        assert_eq!(pm1.width(), pm2.width());
        assert_eq!(pm1.height(), pm2.height());

        // Frame 3: hover changes -> cache invalidates and updates
        let look_hover = ListLook {
            wins: &wins,
            viewport: list::Viewport::new(wins.len(), usize::MAX),
            bar_entries: &[], bar_pinned: false, bar_hover: None,
            hover: Some((0, list::Part::Body)),
            accent,
            offset: 0.0,
        };
        let _pm3 = paint_list(&mut ui, &mut cache, &look_hover, dpr).expect("hover paint_list frame");
        assert_eq!(cache.as_ref().expect("cache updated").hover, Some((0, list::Part::Body)));
    }

    #[test]
    fn popup_width_follows_its_buttons() {
        let entries = [
            MenuEntry { id: MenuId::NewWindow, label: "New", icon: "list-add" },
            MenuEntry { id: MenuId::Pin, label: "Pin", icon: "window-pin" },
            MenuEntry { id: MenuId::Close, label: "Close ALL", icon: "window-close" },
        ];
        for (ids, width) in [
            (&[MenuId::NewWindow, MenuId::Pin, MenuId::Close][..], 274),
            (&[MenuId::NewWindow, MenuId::Pin][..], 138),
            (&[MenuId::NewWindow, MenuId::Close][..], 228),
            (&[MenuId::Close][..], 132),
        ] {
            let chosen: Vec<_> = entries.iter().copied().filter(|e| ids.contains(&e.id)).collect();
            let lay = bar_layout(false, &chosen);
            assert_eq!(lay.size, (width, 46));
            let pm = paint_menu(&mut test_ui(), &chosen, &lay, None, 1.0).expect("bar picture");
            assert_eq!(pm.width(), width as u32);
        }
    }

    #[test]
    fn bar_picture_shows_pinned_state() {
        let mut ui = test_ui();
        let pin = [MenuEntry { id: MenuId::Pin, label: "Pin", icon: "window-pin" }];
        let unpin = [MenuEntry { id: MenuId::Unpin, label: "Unpin", icon: "window-pin" }];
        let plain = paint_menu(&mut ui, &pin, &bar_layout(false, &pin), None, 1.0).expect("unpinned bar");
        let pinned = paint_menu(&mut ui, &unpin, &bar_layout(true, &unpin), None, 1.0).expect("pinned bar");
        assert_eq!((plain.width(), plain.height()), (list::bar_width(list::Bar::of(&pin)) as u32 + 12, 46));
        assert_ne!(plain.data(), pinned.data());
    }

    #[test]
    fn held_bar_paints_pinned_and_unpinned_rows_differently() {
        let mut ui = test_ui();
        let view = list::Viewport::new(0, 1).with_bar(list::Bar { new: true, pin: true, close: true });
        let pin = [
            MenuEntry { id: MenuId::NewWindow, label: "New", icon: "list-add" },
            MenuEntry { id: MenuId::Pin, label: "Pin", icon: "window-pin" },
            MenuEntry { id: MenuId::Close, label: "Close ALL", icon: "window-close" },
        ];
        let unpin = [pin[0], MenuEntry { id: MenuId::Unpin, label: "Unpin", icon: "window-pin" }, pin[2]];
        let draw = |ui: &mut Ui, entries: &[MenuEntry], pinned| {
            paint_list(ui, &mut None, &ListLook { wins: &[], viewport: view, bar_entries: entries, bar_pinned: pinned, bar_hover: None, hover: None, accent: [13, 142, 203], offset: 0.0 }, 1.0).expect("held bar")
        };
        let plain = draw(&mut ui, &pin, false);
        let lit = draw(&mut ui, &unpin, true);
        assert_ne!(plain.data(), lit.data());
    }

    #[test]
    fn a_window_whose_icon_name_no_theme_knows_gets_the_fallback_icon_in_the_list() {
        let dir = crate::scratch::ScratchDir::new("dock-list-fallback");
        let apps = dir.join("icons/t/22x22/apps");
        std::fs::create_dir_all(&apps).expect("theme directory");
        std::fs::write(dir.join("icons/t/index.theme"), "[Icon Theme]\nName=t\nDirectories=22x22/apps\n[22x22/apps]\nSize=22\nType=Fixed\n").expect("index.theme");
        let mut red = Pixmap::new(22, 22).expect("pixmap");
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        red.save_png(apps.join(format!("{}.png", crate::render::icons::FALLBACK_ICON))).expect("fallback icon");
        let session = crate::data::sessionconfig::SessionConfig {
            font_family: "Noto Sans".to_string(),
            font_pt: 10.0,
            icon_theme: "t".to_string(),
            theme_name: "default".to_string(),
            tooltip_delay_ms: 700,
            startup: Default::default(),
        };
        let data = dir.to_string_lossy().into_owned();
        let mut ui = Ui::load(&|k| (k == "XDG_DATA_DIRS").then(|| data.clone()), THEME, &session).expect("a font and a theme");
        let mut painted = |icon: Option<&str>| {
            let wins = vec![WinRef {
                slot: 0,
                child: None,
                index: 0,
                uuid: "u".to_string(),
                title: "Window".to_string(),
                icon: icon.map(str::to_string),
                active: false,
                minimized: false,
                desktops: Vec::new(),
                key: "k".to_string(),
            }];
            let look = ListLook { wins: &wins, viewport: list::Viewport::new(wins.len(), usize::MAX), bar_entries: &[], bar_pinned: false, bar_hover: None, hover: None, accent: [100, 150, 200], offset: 0.0 };
            paint_list(&mut ui, &mut None, &look, 1.0).expect("list").data().to_vec()
        };
        let unknown = painted(Some("no-such-window-icon-xyz"));
        assert!(unknown != painted(None), "an icon is drawn");
        assert!(unknown == painted(Some(crate::render::icons::FALLBACK_ICON)), "and it is the fallback icon");
    }
}
