//! The dock's own windows (steps 3.3 / 3.4): the right-click menu of a slot, the menu of a window row, and the hover list of an app's windows. All are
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
use crate::items::dock_click::{MenuEntry, MenuId};
use crate::items::dock_list as list;
use crate::items::dock::WinRef;
use crate::log;
use crate::render::elide::elide_right;
use crate::render::text::{Raster, Run, TextStyle};

/// Which of the dock's windows an xdg object belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Which {
    /// `PlasmaExtras.Menu { id: menu }`: the menu of a slot
    Menu,
    /// `PlasmaExtras.Menu { id: windowMenu }`: the menu of a row of the list
    WindowMenu,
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
    /// `RightPosedTopAlignedPopup`: right of the row, tops aligned (the menu of a row of the list)
    RightTop,
}

pub fn menu_position(placement: Placement, slot: IRect4, size: (i32, i32), screen: IRect4) -> (i32, i32) {
    let (sx, sy, sw, sh) = slot;
    let (w, h) = size;
    let (mut x, mut y, dx, dy) = match placement {
        Placement::BottomLeft => (sx, sy + sh, -w + sw, -h - sh),
        Placement::RightTop => (sx + sw, sy, -w - sw, -h + sh),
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
    configured: bool,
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
        Some(Win { which: spec.which, generation: spec.generation, surface, xdg, popup, plasma, viewport, blur, shadow, size: spec.size, shown: None, tail: 0, content: None, buffer: None, configured: false })
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }

    /// The picture to show; attached at once when the window is configured, else at the configure.
    pub fn set_content(&mut self, env: &mut Env<'_>, pixmap: Pixmap) {
        self.content = Some(pixmap);
        if self.configured {
            self.attach(env);
        }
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
        self.shown = Some(0);
        if let Some(empty) = self.content.as_ref().and_then(|pm| Pixmap::new(pm.width(), pm.height())) {
            self.set_content(env, empty);
        }
    }

    /// `xdg_surface.configure` (acknowledged): the picture goes out.
    pub fn configured(&mut self, env: &mut Env<'_>) {
        self.configured = true;
        self.attach(env);
    }

    fn attach(&mut self, env: &mut Env<'_>) {
        let Some(pm) = self.content.as_ref() else { return };
        let (w, h) = self.size;
        let Some(buffer) = buffer_of(env.pool, pm) else { return };
        self.xdg.set_window_geometry(0, 0, w, h);
        self.viewport.set_destination(w, h);
        if buffer.attach_to(&self.surface).is_err() {
            return;
        }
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
            self.configured = false;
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

// The numbers are the ones `popup.rs` documents for the panel's own right-click menu (Breeze `QMenu`, oracle 192 x 37 for one entry); copied here
// so the dock's menu does not depend on that file's constants.
use crate::tray::menu::HOVER;

const MENU_MARGIN: f64 = 4.0;
const ITEM_MARGIN_W: f64 = 4.0;
const ITEM_MARGIN_H: f64 = 4.0;
const ITEM_SPACING: f64 = 2.0;
const TEXT_LEFT_MARGIN: f64 = 8.0;
const INDICATOR: f64 = 20.0;
const ICON_BOX: u32 = 16;
const ICON_COLUMN: f64 = 20.0;
/// A separator row: 1 px line plus the item margins. Not verified against Breeze's `menuItemSizeFromContents` for separators (the Breeze
/// sources are not among the cloned ones).
const SEPARATOR_H: f64 = 1.0 + 2.0 * ITEM_MARGIN_H;
/// The menu's shadow offsets (left, top, right, bottom) of the original's `org_kde_kwin_shadow` (probe 0.9 (e)).
pub const MENU_SHADOW: (u32, u32, u32, u32) = (26, 21, 26, 31);

pub struct MenuLayout {
    pub size: (i32, i32),
    bar: bool,
    bar_count: usize,
    pinned: bool,
    /// `(entry index, x, y, w, h)` of the rows that are items (separators have none)
    pub rows: Vec<(usize, f64, f64, f64, f64)>,
    separators: Vec<(f64, f64, f64)>,
    text_top: f64,
    ascent: f64,
    runs: Vec<Run>,
}

impl std::fmt::Debug for MenuLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuLayout")
            .field("size", &self.size)
            .field("rows", &self.rows)
            .field("separators", &self.separators)
            .field("text_top", &self.text_top)
            .field("ascent", &self.ascent)
            .finish()
    }
}

pub fn menu_layout(ui: &mut Ui, entries: &[MenuEntry], dpr: f64) -> MenuLayout {
    let style = ui.style(1.0, dpr);
    let (mut text_w, mut text_h, mut ascent) = (0.0f64, 0.0f64, 0.0f64);
    let mut runs = Vec::new();
    for e in entries.iter().filter(|e| e.id != MenuId::Separator) {
        let run = ui.shape(e.label, &style);
        text_w = text_w.max(run.width.ceil());
        text_h = run.height.ceil();
        ascent = run.baseline;
        runs.push(run);
    }
    let left = ICON_COLUMN + ITEM_SPACING;
    let right = INDICATOR + ITEM_SPACING;
    let inner_h = text_h.max(INDICATOR).max(ICON_COLUMN) + 1.0;
    let row_w = text_w + left + right + 2.0 * ITEM_MARGIN_W;
    let row_h = inner_h + 2.0 * ITEM_MARGIN_H;
    let mut y = MENU_MARGIN;
    let (mut rows, mut separators) = (Vec::new(), Vec::new());
    for (i, e) in entries.iter().enumerate() {
        if e.id == MenuId::Separator {
            separators.push((MENU_MARGIN, y, row_w));
            y += SEPARATOR_H;
        } else {
            rows.push((i, MENU_MARGIN, y, row_w, row_h));
            y += row_h;
        }
    }
    let size = ((row_w + 2.0 * MENU_MARGIN) as i32, (y + MENU_MARGIN) as i32);
    MenuLayout { size, bar: false, bar_count: 0, pinned: false, rows, separators, text_top: ITEM_MARGIN_H + ((inner_h - text_h) / 2.0).trunc(), ascent, runs }
}

pub fn bar_layout(pinned: bool, count: usize) -> MenuLayout {
    MenuLayout { size: ((list::ROW_W + 2.0 * list::PAD) as i32, (list::ROW_H + 2.0 * list::PAD) as i32), bar: true, bar_count: count, pinned, rows: Vec::new(), separators: Vec::new(), text_top: 0.0, ascent: 0.0, runs: Vec::new() }
}

/// The entry under a point (an index into the entries).
pub fn menu_row_at(lay: &MenuLayout, p: (f64, f64)) -> Option<usize> {
    if lay.bar { return list::bar_cell_at(lay.bar_count, (p.0 - list::PAD, p.1 - list::PAD)); }
    lay.rows.iter().find(|r| p.0 >= r.1 && p.0 < r.1 + r.3 && p.1 >= r.2 && p.1 < r.2 + r.4).map(|r| r.0)
}

/// Draw the same action cells in a slot popup and below a held list.
#[allow(clippy::too_many_arguments)]
fn paint_bar(ui: &mut Ui, pm: &mut Pixmap, entries: &[MenuEntry], pinned: bool, hover: Option<usize>, origin: (f64, f64), accent: [u8; 3], dpr: f64) {
    let mut style = ui.style(1.0, dpr);
    style.size_px = 14.0;
    style.bold = false;
    for (i, (x, y, w, h)) in list::bar_cells(entries.len()).enumerate() {
        let Some(entry) = entries.get(i) else { continue };
        let at = (origin.0 + x, origin.1 + y);
        let is_pin = matches!(entry.id, MenuId::Pin | MenuId::Unpin);
        let active_pin = is_pin && pinned;
        let hovered = hover == Some(i);
        let plate = if active_pin { if hovered { 0.6 } else { 0.45 } } else if hovered { f64::from(HOVER) } else { 0.0 };
        if plate > 0.0 { fill_round(pm, (at.0, at.1, w, h), 4.0, accent, plate, dpr); }
        let label = if is_pin { "" } else { entry.label };
        let run = (!label.is_empty()).then(|| ui.shape(label, &style));
        let content_w = 16.0 + run.as_ref().map_or(0.0, |r| 6.0 + r.width);
        let icon_at = (at.0 + (w - content_w) / 2.0, at.1 + (h - 16.0) / 2.0);
        let opacity = if hovered || active_pin { 1.0 } else if is_pin { 0.55 } else { 0.7 };
        if entry.id == MenuId::Close {
            // the red of the cross is what the button says: it is not dimmed with the other pictures
            if let Some(icon) = ui.icon(entry.icon, 16, dpr).and_then(|icon| in_colour(&icon, KILL)) {
                draw_picture(pm, &icon, icon_at, 1.0, dpr);
            }
        } else {
            draw_icon(ui, pm, entry.icon, 16, icon_at, opacity, dpr);
        }
        if let Some(run) = run {
            ui.engine.draw(pm, &run, &style, icon_at.0 + 22.0, at.1 + (h - run.height) / 2.0, Raster::Freetype);
        }
    }
}

/// The menu's picture; `hover` = the entry the pointer is on (the highlight is the accent at 0.22, as the list's: not verified against Breeze).
pub fn paint_menu(ui: &mut Ui, entries: &[MenuEntry], lay: &MenuLayout, hover: Option<usize>, accent: [u8; 3], dpr: f64) -> Option<Pixmap> {
    let (w, h) = lay.size;
    let mut pm = ui.frame(device(f64::from(w), dpr), device(f64::from(h), dpr), dpr)?;
    if lay.bar {
        paint_bar(ui, &mut pm, entries, lay.pinned, hover, (list::PAD, list::PAD), accent, dpr);
        return Some(pm);
    }
    let style = ui.style(1.0, dpr);
    let contents_left = MENU_MARGIN + ITEM_MARGIN_W + TEXT_LEFT_MARGIN;
    let icon_x = contents_left + ((ICON_COLUMN - f64::from(ICON_BOX)) / 2.0).trunc();
    let text_x = contents_left + ICON_COLUMN - 1.0 + ITEM_SPACING + 1.0;
    for (&(i, x, y, rw, rh), run) in lay.rows.iter().zip(&lay.runs) {
        let e = &entries[i];
        if hover == Some(i) {
            fill_round(&mut pm, (x, y, rw, rh), 3.0, accent, f64::from(HOVER), dpr);
        }
        let contents_h = rh - 2.0 * ITEM_MARGIN_H;
        let icon_y = y + ITEM_MARGIN_H + ((contents_h - ICON_COLUMN) / 2.0).trunc() + ((ICON_COLUMN - f64::from(ICON_BOX)) / 2.0).trunc();
        draw_icon(ui, &mut pm, e.icon, ICON_BOX, (icon_x, icon_y), 1.0, dpr);
        ui.engine.draw(&mut pm, run, &style, text_x, y + lay.text_top + lay.ascent - run.baseline, Raster::Freetype);
    }
    let sep = [ui.fg[0], ui.fg[1], ui.fg[2]];
    for &(x, y, rw) in &lay.separators {
        fill_round(&mut pm, (x + ITEM_MARGIN_W, y + ITEM_MARGIN_H, rw - 2.0 * ITEM_MARGIN_W, 1.0), 0.0, sep, 0.25, dpr);
    }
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
    /// the row a window menu is open for (`windowMenu.row === rowItem && windowMenuOpen`)
    pub menu_row: Option<usize>,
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
    menu_row: Option<usize>,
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
        let lit = look.hover.is_some_and(|(r, _)| r == row) || look.menu_row == Some(row);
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
        paint_bar(ui, &mut content, look.bar_entries, look.bar_pinned, look.bar_hover, (x, y), look.accent, dpr);
    }
    Some(content)
}

/// The list's picture: the `dialogs/background` frame and the rows inside `drop`, shifted by `dropOffset` inside the clipped window.
pub fn paint_list(ui: &mut Ui, cache: &mut Option<ListCache>, look: &ListLook<'_>, dpr: f64) -> Option<Pixmap> {
    let (w, h) = look.viewport.size();
    let (dw, dh) = (device(f64::from(w), dpr), device(f64::from(h), dpr));
    let dpr_bits = dpr.to_bits();
    let hit = cache.as_ref().is_some_and(|c| {
        c.wins == look.wins && c.viewport == look.viewport && c.bar_entries == look.bar_entries && c.bar_pinned == look.bar_pinned && c.bar_hover == look.bar_hover && c.hover == look.hover && c.menu_row == look.menu_row && c.accent == look.accent && c.fg == ui.fg && c.dpr_bits == dpr_bits
    });
    if !hit {
        let content = paint_list_content(ui, look, dw, dh, dpr)?;
        *cache = Some(ListCache { wins: look.wins.to_vec(), viewport: look.viewport, bar_entries: look.bar_entries.to_vec(), bar_pinned: look.bar_pinned, bar_hover: look.bar_hover, hover: look.hover, menu_row: look.menu_row, accent: look.accent, fg: ui.fg, dpr_bits, content });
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
    fn the_dock_menu_hangs_below_the_slot_and_moves_in_at_the_right_edge() {
        // slot 44 x 44 at (1000, 2): the menu starts at its bottom left
        assert_eq!(menu_position(Placement::BottomLeft, (1000, 2, 44, 44), (150, 100), SCREEN), (1000, 46));
        // the slot at the right edge of the screen: the menu would pass it -> x += -w + slot.w
        assert_eq!(menu_position(Placement::BottomLeft, (2850, 2, 44, 44), (150, 100), SCREEN), (2850 - 150 + 44, 46));
    }

    #[test]
    fn the_row_menu_hangs_right_of_the_row_and_flips_left_at_the_right_edge() {
        assert_eq!(menu_position(Placement::RightTop, (1000, 50, 300, 34), (120, 40), SCREEN), (1300, 50));
        assert_eq!(menu_position(Placement::RightTop, (2700, 50, 300, 34), (120, 40), SCREEN), (3000 - 120 - 300, 50));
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
            menu_row: None,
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
            menu_row: None,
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
            menu_row: None,
            accent,
            offset: 0.0,
        };
        let _pm3 = paint_list(&mut ui, &mut cache, &look_hover, dpr).expect("hover paint_list frame");
        assert_eq!(cache.as_ref().expect("cache updated").hover, Some((0, list::Part::Body)));
    }

    #[test]
    fn menu_layout_caches_shaped_runs_and_paint_menu_uses_them() {
        let mut ui = test_ui();
        let entries = [
            MenuEntry { id: MenuId::NewWindow, label: "New Window", icon: "window-new" },
            MenuEntry { id: MenuId::Separator, label: "", icon: "" },
            MenuEntry { id: MenuId::Close, label: "Close", icon: "window-close" },
        ];
        let lay = menu_layout(&mut ui, &entries, 1.0);
        // Non-separator entries (NewWindow, Close) have shaped runs cached in lay
        assert_eq!(lay.runs.len(), 2);
        assert_eq!(lay.rows.len(), 2);

        // paint_menu runs without needing to re-shape
        let pm_default = paint_menu(&mut ui, &entries, &lay, None, [30, 100, 200], 1.0);
        assert!(pm_default.is_some());
        let pm_hover = paint_menu(&mut ui, &entries, &lay, Some(0), [30, 100, 200], 1.0);
        assert!(pm_hover.is_some());
    }

    #[test]
    fn bar_picture_shows_pinned_state() {
        let mut ui = test_ui();
        let pin = [MenuEntry { id: MenuId::Pin, label: "Pin", icon: "window-pin" }];
        let unpin = [MenuEntry { id: MenuId::Unpin, label: "Unpin", icon: "window-pin" }];
        let plain = paint_menu(&mut ui, &pin, &bar_layout(false, 1), None, [13, 142, 203], 1.0).expect("unpinned bar");
        let pinned = paint_menu(&mut ui, &unpin, &bar_layout(true, 1), None, [13, 142, 203], 1.0).expect("pinned bar");
        assert_eq!((plain.width(), plain.height()), (312, 46));
        assert_ne!(plain.data(), pinned.data());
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
            let look = ListLook { wins: &wins, viewport: list::Viewport::new(wins.len(), usize::MAX), bar_entries: &[], bar_pinned: false, bar_hover: None, hover: None, menu_row: None, accent: [100, 150, 200], offset: 0.0 };
            paint_list(&mut ui, &mut None, &look, 1.0).expect("list").data().to_vec()
        };
        let unknown = painted(Some("no-such-window-icon-xyz"));
        assert!(unknown != painted(None), "an icon is drawn");
        assert!(unknown == painted(Some(crate::render::icons::FALLBACK_ICON)), "and it is the fallback icon");
    }
}
