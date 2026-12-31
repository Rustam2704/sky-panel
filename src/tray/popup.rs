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
//! Every event goes to [`crate::wayland::app::App`] through [`PopupData`] / [`PopupFrame`] / [`WmBaseData`] / [`TokenData`]; the tray
//! controller (`ctl.rs`) decides what it means.

use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shm::slot::SlotPool;
use wayland_client::protocol::{wl_callback, wl_seat::WlSeat, wl_surface::WlSurface};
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

/// User data of a popup's `wl_surface.frame` callback: which popup asked and for which wait (a callback of a wait that was forgotten
/// is ignored).
pub struct PopupFrame {
    id: u32,
    wait: u32,
}

impl Dispatch2<wl_callback::WlCallback, App> for PopupFrame {
    fn event(&self, app: &mut App, _: &wl_callback::WlCallback, event: wl_callback::Event, _: &Connection, _: &QueueHandle<App>) {
        if let wl_callback::Event::Done { .. } = event {
            app.tray_popup_frame(self.id, self.wait);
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

/// Why a picture did not go out.
#[derive(Debug, PartialEq, Eq)]
pub enum PictureError {
    /// Every buffer is still held by the compositor. One comes back and a frame follows, so the picture is owed (`Debt`).
    Busy,
    /// The picture or its buffer cannot be made. No frame cures that: nothing is owed, and the popup is to be closed.
    Failed(String),
}

/// The picture a popup owes the screen: the last one could not be sent, every buffer was still held. The compositor's
/// frame callback pays it: the popup is painted again from the state as it is then. Every picture that goes out asks for a callback
/// unless one is outstanding, so after a burst of changes one is on its way (`Pacer` of `wayland/layer.rs` is the bar's; there a commit
/// also waits for the callback, here every change is painted at once).
#[derive(Default)]
struct Debt {
    /// generation of the outstanding `wl_surface.frame` request; `None` = no callback is expected
    wait: Option<u32>,
    generation: u32,
    owed: bool,
    /// A picture was sent: the surface is on the screen. Before that the compositor has no frame of it to tell about, so no callback is
    /// asked for and the next change or configure pays.
    shown: bool,
}

/// What a picture that found no free buffer leaves behind.
#[derive(Debug, PartialEq, Eq)]
struct Missed {
    /// nothing was owed before: the failure is told once, not on every retry
    first: bool,
    /// the generation of the frame request to make now (`None` = one is outstanding, or the surface shows nothing yet)
    ask: Option<u32>,
}

impl Debt {
    fn ask(&mut self) -> Option<u32> {
        if self.wait.is_some() {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.wait = Some(self.generation);
        self.wait
    }

    /// A picture is going out: the generation of the frame request to make with it (`None` = one is outstanding already).
    fn sent(&mut self) -> Option<u32> {
        self.owed = false;
        self.shown = true;
        self.ask()
    }

    fn missed(&mut self) -> Missed {
        let first = !std::mem::replace(&mut self.owed, true);
        Missed { first, ask: if self.shown { self.ask() } else { None } }
    }

    /// A frame callback: true = it is the outstanding one and a picture is owed, so the popup is painted again.
    fn done(&mut self, wait: u32) -> bool {
        if self.wait != Some(wait) {
            return false; // a callback of a wait that was forgotten
        }
        self.wait = None;
        self.owed
    }

    /// The picture that was owed is of no use any more. After a new size the next one is due anyway, with its own callback; after a
    /// failure that no callback cures none is.
    fn forget(&mut self) {
        self.wait = None;
        self.owed = false;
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
    debt: Debt,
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
        PopupSurface { id, surface, viewport, xdg, popup, size, scale120, canvas: None, configured: false, debt: Debt::default() }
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

    /// A new logical size (the grid got a row): `xdg_popup.reposition` with the same anchor, then the next picture has the new size (the
    /// compositor answers with a configure, which paints it); a picture of the old size is not owed any more.
    /// Returns false when the compositor is too old for `reposition` (the caller then closes the popup).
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
        self.debt.forget();
        true
    }

    /// Draw the picture (`paint` gets the pixmap of the whole buffer and the dpr) and commit it. Nothing before the first configure. A
    /// picture that found every buffer held is owed from then on ([`Self::frame_done`]); [`PictureError::Busy`] is returned on the way into
    /// that state only, not for every picture missed until one goes out. [`PictureError::Failed`] is returned every time and owes nothing:
    /// the caller closes the popup.
    pub fn present(&mut self, qh: &QueueHandle<App>, pool: &mut SlotPool, paint: impl FnOnce(&mut tiny_skia::Pixmap, f64)) -> Result<(), PictureError> {
        if !self.configured {
            return Ok(());
        }
        let size = self.buffer_size();
        match self.attach_picture(size, pool, paint) {
            Ok(()) => {
                self.surface.damage_buffer(0, 0, size.0 as i32, size.1 as i32);
                if let Some(wait) = self.debt.sent() {
                    self.surface.frame(qh, PopupFrame { id: self.id, wait });
                }
                self.surface.commit();
                Ok(())
            }
            Err(PictureError::Busy) => {
                let missed = self.debt.missed();
                if let Some(wait) = missed.ask {
                    // an empty commit carries the request
                    self.surface.frame(qh, PopupFrame { id: self.id, wait });
                    self.surface.commit();
                }
                if missed.first { Err(PictureError::Busy) } else { Ok(()) }
            }
            Err(e @ PictureError::Failed(_)) => {
                self.debt.forget();
                Err(e)
            }
        }
    }

    /// Paint, write the picture into a free buffer and attach it.
    fn attach_picture(&mut self, size: (u32, u32), pool: &mut SlotPool, paint: impl FnOnce(&mut tiny_skia::Pixmap, f64)) -> Result<(), PictureError> {
        if self.canvas.as_ref().map(Canvas::size) != Some(size) {
            self.canvas = Canvas::new(size);
        }
        let dpr = self.dpr();
        let Some(canvas) = self.canvas.as_mut() else {
            return Err(PictureError::Failed(format!("cannot make a {}x{} picture", size.0, size.1)));
        };
        paint(&mut canvas.pixmap, dpr);
        let index = match canvas.take(pool, &Damage::of(IRect::full(size))) {
            Ok(i) => i,
            Err(BufferError::Busy) => return Err(PictureError::Busy),
            Err(BufferError::Create(e)) => return Err(PictureError::Failed(e)),
        };
        canvas.buffer(index).attach_to(&self.surface).map_err(|e| PictureError::Failed(e.to_string()))
    }

    /// The compositor has shown a frame (the callback asked for as `wait`): true = a picture is owed, the caller paints the popup again.
    pub fn frame_done(&mut self, wait: u32) -> bool {
        self.debt.done(wait)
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

#[cfg(test)]
mod tests {
    use super::*;
    use smithay_client_toolkit::shm::Shm;
    use std::io::Read;
    use std::os::unix::net::UnixStream;
    use wayland_client::protocol::{wl_compositor::WlCompositor, wl_shm::WlShm};
    use wayland_client::{EventQueue, Proxy};

    /// User data of the test's objects: nothing answers them.
    struct Unheard;

    impl<I: Proxy> Dispatch2<I, App> for Unheard {
        fn event(&self, _: &mut App, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<App>) {}
    }

    /// A configured popup on a connection whose other end takes every request and never answers: no buffer is ever released, as within
    /// one batch of input events, where the releases are read only when the batch is done.
    struct Silent {
        peer: UnixStream,
        conn: Connection,
        queue: EventQueue<App>,
        pool: SlotPool,
        popup: PopupSurface,
    }

    impl Silent {
        fn new() -> Silent {
            let (ours, peer) = UnixStream::pair().expect("a socket pair");
            peer.set_nonblocking(true).expect("a non-blocking peer");
            let conn = Connection::from_socket(ours).expect("a connection");
            let queue = conn.new_event_queue::<App>();
            let qh = queue.handle();
            let registry = conn.display().get_registry(&qh, Unheard);
            let compositor: WlCompositor = registry.bind(1, 4, &qh, Unheard);
            let shm: WlShm = registry.bind(2, 1, &qh, Unheard);
            let viewporter: WpViewporter = registry.bind(3, 1, &qh, Unheard);
            let wm_base: XdgWmBase = registry.bind(4, 3, &qh, Unheard);
            let pool = SlotPool::new(1024, &Shm::from(shm)).expect("a pool");
            let surface = compositor.create_surface(&qh, Unheard);
            let viewport = viewporter.get_viewport(&surface, &qh, Unheard);
            let xdg = wm_base.get_xdg_surface(&surface, &qh, Unheard);
            let popup = xdg.get_popup(None, &wm_base.create_positioner(&qh, Unheard), &qh, Unheard);
            let popup = PopupSurface { id: 1, surface, viewport, xdg, popup, size: (8, 8), scale120: 120, canvas: None, configured: true, debt: Debt::default() };
            Silent { peer, conn, queue, pool, popup }
        }

        fn present(&mut self) -> Result<(), PictureError> {
            self.popup.present(&self.queue.handle(), &mut self.pool, |_, _| {})
        }

        /// The `wl_surface.frame` requests of the popup's surface sent since the last look, read from the wire.
        fn frame_requests(&mut self) -> usize {
            const FRAME: u32 = 3; // the request's number in the protocol
            self.conn.flush().expect("the requests go out");
            let (mut bytes, mut chunk) = (Vec::new(), [0; 4096]);
            while let Ok(n @ 1..) = self.peer.read(&mut chunk) {
                bytes.extend_from_slice(&chunk[..n]);
            }
            // a message: the object, then its size in bytes << 16 | the request's number, then the arguments
            let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]));
            let (mut at, mut found) = (0, 0);
            while let (Some(object), Some(head)) = (word(at), word(at + 4)) {
                found += usize::from(object == self.popup.surface.id().protocol_id() && head & 0xffff == FRAME);
                at += (head >> 16) as usize;
            }
            found
        }
    }

    /// More pictures than there are buffers, none released: the last picture is not sent, and the compositor is asked for the callback
    /// that pays it.
    #[test]
    fn a_burst_that_outruns_the_buffers_leaves_a_frame_callback_on_its_way() {
        let mut s = Silent::new();
        let sent = (0..64).take_while(|_| s.present().is_ok()).count();
        assert!((1..64).contains(&sent), "{sent} pictures sent: the compositor holds every buffer after some");
        assert_eq!(s.frame_requests(), 1, "a picture is owed after {sent} sent ones, and the compositor was asked for no callback");
    }

    /// The callback of an owed picture asks for a repaint; one that fails again is silent and asks for the next callback; one that goes
    /// out pays, and its own callback asks for nothing.
    #[test]
    fn a_missed_picture_is_asked_for_again_on_every_callback_until_it_goes_out() {
        let mut s = Silent::new();
        while s.present().is_ok() {}
        s.frame_requests();
        for _ in 0..3 {
            let wait = s.popup.debt.wait.expect("a callback is outstanding while a picture is owed");
            assert!(s.popup.frame_done(wait), "the popup is painted again");
            assert!(!s.popup.frame_done(wait), "a callback is served once");
            assert_eq!(s.present(), Ok(()), "every buffer is still held: told once");
            assert_eq!(s.frame_requests(), 1, "the retry asks for the next callback");
        }
        s.popup.canvas = None; // free buffers again
        let wait = s.popup.debt.wait.expect("the callback of the last retry");
        assert!(s.popup.frame_done(wait));
        assert_eq!(s.present(), Ok(()));
        assert_eq!(s.frame_requests(), 1);
        let wait = s.popup.debt.wait.expect("the callback of the picture that went out");
        assert!(!s.popup.frame_done(wait), "nothing is owed: no repaint");
        assert_eq!(s.popup.debt.wait, None, "and no further callback");
    }

    /// A new size drops the debt and the wait: a late callback of the old size asks for nothing, the next picture asks for its own.
    #[test]
    fn a_new_size_forgets_the_owed_picture() {
        let mut d = Debt::default();
        let old = d.sent().expect("the first picture asks for a callback");
        assert_eq!(d.missed(), Missed { first: true, ask: None }, "one request per surface");
        d.forget();
        assert!(!d.done(old));
        let new = d.sent().expect("the picture of the new size asks for its own callback");
        assert_ne!(new, old);
        assert!(!d.done(old));
        assert!(!d.done(new), "nothing is owed");
    }

    /// Before the first picture the popup is not on the screen and no callback would come: none is waited for.
    #[test]
    fn a_first_picture_that_fails_waits_for_no_callback() {
        let mut d = Debt::default();
        assert_eq!(d.missed(), Missed { first: true, ask: None });
        assert_eq!(d.wait, None);
        assert_eq!(d.missed(), Missed { first: false, ask: None });
        let wait = d.sent().expect("the first picture that goes out asks for a callback");
        assert!(!d.done(wait), "it paid what was owed");
    }

    /// A picture that cannot be made at all is no debt: no callback cures it. Before a first picture it is told every time, for the
    /// popup to be closed.
    #[test]
    fn a_first_picture_that_cannot_be_made_owes_nothing() {
        let mut s = Silent::new();
        s.popup.size = (0, 0); // no picture has this size
        for _ in 0..2 {
            assert!(matches!(s.present(), Err(PictureError::Failed(_))), "told every time");
            assert!(!s.popup.debt.owed, "nothing is owed");
            assert_eq!(s.popup.debt.wait, None, "no callback is waited for");
        }
        assert_eq!(s.frame_requests(), 0);
    }

    /// The same after a picture that went out: no callback is asked for, so the popup is not painted again at every frame.
    #[test]
    fn a_later_picture_that_cannot_be_made_owes_nothing_and_asks_for_no_frame() {
        let mut s = Silent::new();
        assert!(s.present().is_ok());
        assert_eq!(s.frame_requests(), 1, "the callback of the picture that went out");
        let wait = s.popup.debt.wait.expect("it is outstanding");
        assert!(!s.popup.frame_done(wait));
        s.popup.size = (0, 0);
        for _ in 0..2 {
            assert!(matches!(s.present(), Err(PictureError::Failed(_))), "told every time");
            assert_eq!(s.frame_requests(), 0, "no frame is asked for");
            assert!(!s.popup.debt.owed, "nothing is owed");
        }
    }

    /// A picture owed for want of a free buffer, which then cannot be made: the debt ends there.
    #[test]
    fn an_owed_picture_that_cannot_be_made_is_owed_no_more() {
        let mut s = Silent::new();
        while s.present().is_ok() {}
        s.frame_requests();
        let wait = s.popup.debt.wait.expect("a callback is outstanding while a picture is owed");
        assert!(s.popup.frame_done(wait), "the popup is painted again");
        s.popup.size = (0, 0);
        assert!(matches!(s.present(), Err(PictureError::Failed(_))), "another failure than the one told before");
        assert!(!s.popup.debt.owed, "nothing is owed");
        assert_eq!(s.frame_requests(), 0, "no frame is asked for");
    }
}
