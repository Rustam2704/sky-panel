//! An `xdg_popup` surface drawn by the panel (step 4.1): the hidden-tray grid, the item menu next to a cell.
//!
//! The panel has no popup of its own in the original (its menus are the stock Plasma ones); the tray's are new surfaces, so this is
//! the standard protocol sequence of a client popup, as sctk's `Popup` / Qt's `QWaylandXdgSurface` do it:
//! `wl_surface` -> `xdg_surface` -> `xdg_positioner` (size, anchor rectangle, anchor, gravity, constraint adjustment) ->
//! `xdg_surface.get_popup(parent, positioner)` -> for a layer-shell parent `zwlr_layer_surface_v1.get_popup(popup)` ->
//! `xdg_popup.grab(seat, serial)` (the compositor dismisses the popup on a click outside: `popup_done`) -> `set_window_geometry`
//! -> an empty commit; the compositor answers `xdg_popup.configure` and `xdg_surface.configure(serial)`; the client acknowledges and
//! commits the first buffer. The picture is a shm buffer of `ceil(logical * scale)` px shown through `wp_viewport` at the logical size
//! (the panel's own method, `layer.rs`), at the scale of the panel the popup belongs to.
//!
//! Every event goes to [`crate::wayland::app::App`] through [`PopupData`] / [`WmBaseData`] / [`TokenData`]; the tray controller
//! (`ctl.rs`) decides what it means.

use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shm::slot::SlotPool;
use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{self, XdgActivationTokenV1};
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface as ParentXdg;

use crate::geometry::SCALE_DENOMINATOR;
use crate::render::frame::{BufferError, Canvas, Damage, IRect};
use crate::wayland::app::{App, Plain};
use crate::wayland::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

/// Where a popup hangs.
pub enum Parent<'a> {
    /// the panel's layer surface
    Layer(&'a ZwlrLayerSurfaceV1),
    /// another popup (the menu next to a grid cell)
    Popup(&'a ParentXdg),
}

/// Anchor rectangle and edges, in the parent's logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub anchor_rect: (i32, i32, i32, i32),
    pub anchor: Anchor,
    pub gravity: Gravity,
    pub adjust: ConstraintAdjustment,
}

/// The wayland globals the popups need.
pub struct PopupGlobals<'a> {
    pub wm_base: &'a XdgWmBase,
    pub viewporter: &'a WpViewporter,
    pub compositor: &'a CompositorState,
}

/// User data of `xdg_wm_base`: answer the ping.
pub struct WmBaseData;

impl Dispatch2<XdgWmBase, App> for WmBaseData {
    fn event(&self, _: &mut App, base: &XdgWmBase, event: xdg_wm_base::Event, _: &Connection, _: &QueueHandle<App>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

/// User data of a popup's `xdg_surface` and `xdg_popup`: which popup the event belongs to.
pub struct PopupData {
    pub id: u32,
}

impl Dispatch2<XdgSurface, App> for PopupData {
    fn event(&self, app: &mut App, surface: &XdgSurface, event: xdg_surface::Event, _: &Connection, _: &QueueHandle<App>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            app.tray_popup_configured(self.id);
        }
    }
}

impl Dispatch2<XdgPopup, App> for PopupData {
    fn event(&self, app: &mut App, _: &XdgPopup, event: xdg_popup::Event, _: &Connection, _: &QueueHandle<App>) {
        match event {
            xdg_popup::Event::PopupDone => app.tray_popup_done(self.id),
            xdg_popup::Event::Configure { x, y, width, height } => app.tray_popup_placed(self.id, (x, y, width, height)),
            xdg_popup::Event::Repositioned { token } => app.tray_popup_repositioned(self.id, token),
            _ => {}
        }
    }
}

/// User data of an activation token request: which request the token answers.
pub struct TokenData {
    pub request: u32,
}

impl Dispatch2<XdgActivationTokenV1, App> for TokenData {
    fn event(&self, app: &mut App, token: &XdgActivationTokenV1, event: xdg_activation_token_v1::Event, _: &Connection, _: &QueueHandle<App>) {
        if let xdg_activation_token_v1::Event::Done { token: value } = event {
            token.destroy();
            app.tray_token_done(self.request, value);
        }
    }
}

/// One popup surface.
pub struct PopupSurface {
    pub id: u32,
    surface: WlSurface,
    viewport: WpViewport,
    xdg: XdgSurface,
    popup: XdgPopup,
    /// logical size
    size: (u32, u32),
    scale120: u32,
    canvas: Option<Canvas>,
    /// the compositor has sent the first `xdg_surface.configure`: buffers may be attached
    configured: bool,
}

fn positioner(g: &PopupGlobals<'_>, qh: &QueueHandle<App>, size: (u32, u32), place: &Place) -> XdgPositioner {
    let p = g.wm_base.create_positioner(qh, Plain);
    p.set_size(size.0 as i32, size.1 as i32);
    let (x, y, w, h) = place.anchor_rect;
    p.set_anchor_rect(x, y, w.max(1), h.max(1));
    p.set_anchor(place.anchor);
    p.set_gravity(place.gravity);
    p.set_constraint_adjustment(place.adjust);
    p
}

impl PopupSurface {
    /// Create the objects and make the first (empty) commit. `grab` is the seat and the serial of the click that opened the popup.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        g: &PopupGlobals<'_>,
        qh: &QueueHandle<App>,
        id: u32,
        parent: Parent<'_>,
        size: (u32, u32),
        place: &Place,
        scale120: u32,
        grab: Option<(&WlSeat, u32)>,
    ) -> PopupSurface {
        let surface = g.compositor.create_surface(qh);
        let viewport = g.viewporter.get_viewport(&surface, qh, Plain);
        let xdg = g.wm_base.get_xdg_surface(&surface, qh, PopupData { id });
        let pos = positioner(g, qh, size, place);
        let parent_xdg = match &parent {
            Parent::Layer(_) => None,
            Parent::Popup(x) => Some(*x),
        };
        let popup = xdg.get_popup(parent_xdg, &pos, qh, PopupData { id });
        if let Parent::Layer(layer) = parent {
            layer.get_popup(&popup);
        }
        pos.destroy();
        if let Some((seat, serial)) = grab {
            popup.grab(seat, serial);
        }
        xdg.set_window_geometry(0, 0, size.0 as i32, size.1 as i32);
        viewport.set_destination(size.0 as i32, size.1 as i32);
        surface.commit();
        PopupSurface { id, surface, viewport, xdg, popup, size, scale120, canvas: None, configured: false }
    }

    pub fn surface(&self) -> &WlSurface {
        &self.surface
    }

    pub fn xdg(&self) -> &XdgSurface {
        &self.xdg
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn is_configured(&self) -> bool {
        self.configured
    }

    pub fn mark_configured(&mut self) {
        self.configured = true;
    }

    /// Device pixels per logical pixel.
    pub fn dpr(&self) -> f64 {
        f64::from(self.scale120) / f64::from(SCALE_DENOMINATOR)
    }

    /// Buffer size in device px: `ceil(logical * scale)` (the panel's rule, `Placement::buffer_size`).
    pub fn buffer_size(&self) -> (u32, u32) {
        let px = |v: u32| (u64::from(v) * u64::from(self.scale120)).div_ceil(u64::from(SCALE_DENOMINATOR)) as u32;
        (px(self.size.0), px(self.size.1))
    }

    /// A new logical size (the grid got a row): `xdg_popup.reposition` with the same anchor, then the next picture has the new size.
    /// Returns false when the compositor is too old for `reposition` (the caller then closes and reopens).
    pub fn resize(&mut self, g: &PopupGlobals<'_>, qh: &QueueHandle<App>, size: (u32, u32), place: &Place, token: u32) -> bool {
        use wayland_client::Proxy;
        if self.popup.version() < 3 {
            return false;
        }
        let pos = positioner(g, qh, size, place);
        self.popup.reposition(&pos, token);
        pos.destroy();
        self.size = size;
        self.xdg.set_window_geometry(0, 0, size.0 as i32, size.1 as i32);
        self.viewport.set_destination(size.0 as i32, size.1 as i32);
        self.canvas = None;
        true
    }

    /// Draw the picture (`paint` gets the pixmap of the whole buffer and the dpr) and commit it. Nothing before the first configure.
    pub fn present(&mut self, pool: &mut SlotPool, paint: impl FnOnce(&mut tiny_skia::Pixmap, f64)) -> Result<(), String> {
        if !self.configured {
            return Ok(());
        }
        let size = self.buffer_size();
        if self.canvas.as_ref().map(Canvas::size) != Some(size) {
            self.canvas = Canvas::new(size);
        }
        let dpr = self.dpr();
        let Some(canvas) = self.canvas.as_mut() else { return Err(format!("cannot make a {}x{} picture", size.0, size.1)) };
        paint(&mut canvas.pixmap, dpr);
        let damage = Damage::of(IRect::full(size));
        let index = match canvas.take(pool, &damage) {
            Ok(i) => i,
            Err(BufferError::Busy) => return Err("every buffer is still held".into()),
            Err(BufferError::Create(e)) => return Err(e),
        };
        canvas.buffer(index).attach_to(&self.surface).map_err(|e| e.to_string())?;
        self.surface.damage_buffer(0, 0, size.0 as i32, size.1 as i32);
        self.surface.commit();
        Ok(())
    }

    /// Destroy the objects, children first.
    pub fn destroy(self) {
        self.popup.destroy();
        self.xdg.destroy();
        self.viewport.destroy();
        self.surface.destroy();
    }
}

/// The default constraint adjustment of the tray popups: slide along x, flip and slide along y (the popup stays on the screen).
pub fn default_adjust() -> ConstraintAdjustment {
    ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY | ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY
}
