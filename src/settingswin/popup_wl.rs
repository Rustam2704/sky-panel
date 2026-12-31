//! A menu at the pointer for a program that is not the panel: one overlay layer surface (written by task T-OP2).
//!
//! The kit's own client (`wl.rs`) makes toplevels, which KWin places; a separate process does not know where the pointer is. This
//! client makes ONE `zwlr_layer_surface_v1` on the `overlay` layer anchored to all four edges (the whole output the compositor
//! picks for a surface without an output: KWin's active output), exclusive zone -1, exclusive keyboard, transparent. The first
//! `wl_pointer.enter` (or motion) gives the pointer in the output's logical px; the content's box is placed with its top-left
//! there, moved inside the output when it would stick out ([`place`]), and drawn with the kit's [`Gui`] into its own picture,
//! which is copied into the transparent buffer of the whole surface.
//!
//! Input ([`Gate`]): a press outside the box, Escape, or the layer surface's `closed` end the client with the content's
//! [`PopupContent::dismissed`] code; the content's [`PopupContent::done`] ends it with its own code. Every other key, motion and
//! button reaches the content as an [`Ev`] in the box's coordinates. A button RELEASE before the first press is dropped: the
//! release of the button that started the process (kitty's middle click) may land on the new surface (plan SMALL-P 1.4).
//!
//! Scale: `wp_fractional_scale_v1` + `wp_viewporter` when the compositor has both (as `wayland/layer.rs` and `wayland/osd.rs`),
//! else the integer `wl_surface` scale with `set_buffer_scale`. Nothing is polled and no timer runs (no key repeat): the loop
//! sleeps until the compositor or the content's [`Waker`] wakes it. A finger is a left button at its place; where no pointer has
//! been on the surface yet, the first touch is the place the box opens at.
//!
//! The choice made in the popup usually brings another program's window up, and the compositor wants a token of the user's last press
//! for that. That press was the popup's: [`run_popup_activating`] asks for the token before the surface goes.

use std::error::Error;
use std::sync::Arc;

use calloop::EventLoop;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardData, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{PointerData, PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::{TouchData, TouchHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};
use wayland_client::globals::{GlobalList, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface, wl_touch};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{self, WpFractionalScaleV1};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_token_v1::{self, XdgActivationTokenV1};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

use super::geom::Rect;
use super::input::{Ev, Key, Mods};
use super::kit::{Gui, GuiState, Pal, Pass};
pub use super::wl::Waker;
use crate::wayland::protocols::layer_shell::client::zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1};
use crate::wayland::protocols::layer_shell::client::zwlr_layer_surface_v1::{self, Anchor, ZwlrLayerSurfaceV1};
use crate::wayland::surfaces::{Ui, buffer_of};

/// `BTN_LEFT`
const BTN_LEFT: u32 = 0x110;
/// `zwlr_layer_surface_v1.keyboard_interactivity.exclusive`
const KEYBOARD_EXCLUSIVE: u32 = 1;

/// What a popup process draws: its box, its events, its end.
pub trait PopupContent {
    /// The layer surface's namespace (KWin rules and effects see it).
    fn namespace(&self) -> String {
        "sky-popup".to_string()
    }
    /// The palette of the kit's widgets, read once at start (a content with its own colours may ignore it).
    fn palette(&self, theme: &str) -> Pal {
        Pal::sky_menu(theme)
    }
    /// The box's logical size; asked in a pass that does not paint (measure text with `g`), before every painted frame.
    fn size(&mut self, g: &mut Gui) -> (u32, u32);
    /// One pass: `g.ev` is this pass's event in the box's coordinates (`None` = a plain repaint), `rect` = the box `(0, 0, w, h)`.
    /// Events come in passes that do not paint; one painting pass follows each batch.
    fn frame(&mut self, g: &mut Gui, rect: Rect);
    /// `Some(code)`: the popup ends and [`run_popup`] returns `code`.
    fn done(&self) -> Option<i32>;
    /// The popup was dismissed (a press outside the box, Escape, the compositor closed the surface): the code [`run_popup`] returns.
    fn dismissed(&mut self) -> i32;
    /// The [`Waker`] was called.
    fn woken(&mut self) {}
}

/// A seat event as the client sees it, in the surface's logical px.
#[derive(Clone, Debug, PartialEq)]
pub enum Raw {
    Enter(f64, f64),
    Motion(f64, f64),
    Leave,
    Button { button: u32, pressed: bool, x: f64, y: f64 },
    Key(Key, Mods),
}

/// What the client does with a [`Raw`] event.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// the first pointer position: the box goes there, then the content gets a `Move` to it
    Place(f64, f64),
    /// to the content (surface coordinates; [`to_local`] moves them into the box)
    Pass(Ev),
    /// the popup ends with [`PopupContent::dismissed`]
    Dismiss,
    /// dropped
    Ignore,
}

/// The input rules of the popup: placing, dismissal, and the release that started the process.
#[derive(Debug, Default)]
pub struct Gate {
    /// a press was seen: releases count from now on
    armed: bool,
}

impl Gate {
    /// `menu` = the box in surface coordinates once it is placed.
    pub fn step(&mut self, raw: Raw, menu: Option<Rect>) -> Step {
        match raw {
            Raw::Enter(x, y) | Raw::Motion(x, y) => match menu {
                None => Step::Place(x, y),
                Some(_) => Step::Pass(Ev::Move(x, y)),
            },
            Raw::Leave => Step::Pass(Ev::Leave),
            Raw::Button { button, pressed: true, x, y } => {
                self.armed = true;
                match menu {
                    Some(r) if r.contains((x, y)) => Step::Pass(if button == BTN_LEFT { Ev::Down(x, y) } else { Ev::Press { button, x, y } }),
                    _ => Step::Dismiss,
                }
            }
            Raw::Button { pressed: false, .. } if !self.armed => Step::Ignore,
            Raw::Button { button, pressed: false, x, y } => Step::Pass(if button == BTN_LEFT { Ev::Up(x, y) } else { Ev::Release { button, x, y } }),
            Raw::Key(Key::Escape, _) => Step::Dismiss,
            // nothing is on the screen yet: there is nothing to choose with a key
            Raw::Key(..) if menu.is_none() => Step::Ignore,
            Raw::Key(k, m) => Step::Pass(Ev::Key(k, m)),
        }
    }
}

/// The box's top-left for the pointer at `anchor`: there, moved left / up as far as needed to stay inside the output `out`
/// (logical px), never past its left / top edge.
pub fn place(anchor: (f64, f64), size: (u32, u32), out: (u32, u32)) -> (f64, f64) {
    let fit = |a: f64, s: u32, o: u32| a.round().min(f64::from(o) - f64::from(s)).max(0.0);
    (fit(anchor.0, size.0, out.0), fit(anchor.1, size.1, out.1))
}

/// `ev` moved from surface coordinates into the box at `origin`.
pub fn to_local(ev: Ev, origin: (f64, f64)) -> Ev {
    let (ox, oy) = origin;
    match ev {
        Ev::Move(x, y) => Ev::Move(x - ox, y - oy),
        Ev::Down(x, y) => Ev::Down(x - ox, y - oy),
        Ev::Up(x, y) => Ev::Up(x - ox, y - oy),
        Ev::Press { button, x, y } => Ev::Press { button, x: x - ox, y: y - oy },
        Ev::Release { button, x, y } => Ev::Release { button, x: x - ox, y: y - oy },
        other => other,
    }
}

/// The keys a popup takes (GTK 3 menu keys); `None` = not for the popup.
pub fn key_of(sym: Keysym) -> Option<Key> {
    Some(match sym {
        Keysym::Escape => Key::Escape,
        Keysym::Up | Keysym::KP_Up => Key::Up,
        Keysym::Down | Keysym::KP_Down => Key::Down,
        Keysym::Home | Keysym::KP_Home => Key::Home,
        Keysym::End | Keysym::KP_End => Key::End,
        Keysym::Return | Keysym::KP_Enter | Keysym::ISO_Enter => Key::Enter,
        Keysym::space | Keysym::KP_Space => Key::Space,
        _ => return None,
    })
}

/// The text engine of the session's font and the theme text (theme.json of the installed theme), as [`run_popup`] loads them.
pub fn load_ui() -> Result<(Ui, String), Box<dyn Error>> {
    let env = |k: &str| std::env::var(k).ok();
    let theme = crate::theme::theme_path(env).and_then(|p| std::fs::read_to_string(p).ok()).ok_or("no theme.json")?;
    let session = crate::data::sessionconfig::SessionConfig::read(&env);
    let ui = Ui::load(&env, &theme, &session).ok_or("no usable font or theme.json for the popup")?;
    Ok((ui, theme))
}

/// `f` in a pass that does not paint at `dpr` (to measure text off-screen, as [`PopupContent::size`] is asked).
pub fn measure<R>(ui: &mut Ui, pal: &Pal, dpr: f64, f: impl FnOnce(&mut Gui) -> R) -> Option<R> {
    let mut scratch = Pixmap::new(1, 1)?;
    let mut st = GuiState::default();
    let mut g = Gui::new(ui, &mut scratch, &mut st, pal, Pass { dpr, ev: None, mods: Mods::default(), paint: false });
    let out = f(&mut g);
    g.finish();
    Some(out)
}

/// Off-screen: the content's box after `events` (box coordinates, each in a pass that does not paint), painted at `dpr` over
/// `background`, as PNG bytes. The tests' picture of a content; no Wayland.
pub fn offscreen_png(ui: &mut Ui, content: &mut dyn PopupContent, events: Vec<Ev>, dpr: f64, background: super::kit::Rgba) -> Option<Vec<u8>> {
    let pal = content.palette("");
    let size = measure(ui, &pal, dpr, |g| content.size(g))?;
    let mut pm = Pixmap::new(((f64::from(size.0) * dpr).ceil() as u32).max(1), ((f64::from(size.1) * dpr).ceil() as u32).max(1))?;
    let rect = Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1));
    let mut st = GuiState::default();
    for ev in events.into_iter().map(Some).chain([None]) {
        let paint = ev.is_none();
        if paint {
            pm.fill(Color::from_rgba8(background[0], background[1], background[2], background[3]));
        }
        let mut g = Gui::new(ui, &mut pm, &mut st, &pal, Pass { dpr, ev, mods: Mods::default(), paint });
        content.frame(&mut g, rect);
        g.finish();
    }
    pm.encode_png().ok()
}

/// User data of the bound globals and of objects without events this client reads.
struct Bare;

impl<I: Proxy> Dispatch2<I, Popup> for Bare {
    fn event(&self, _: &mut Popup, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<Popup>) {}
}

/// User data of the layer surface and its fractional-scale object.
struct LayerData;

impl Dispatch2<ZwlrLayerSurfaceV1, Popup> for LayerData {
    fn event(&self, p: &mut Popup, layer: &ZwlrLayerSurfaceV1, event: zwlr_layer_surface_v1::Event, _: &Connection, _: &QueueHandle<Popup>) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                if width > 0 && height > 0 {
                    p.out = (width, height);
                    p.configured = true;
                    p.dirty = true;
                }
            }
            zwlr_layer_surface_v1::Event::Closed => p.apply(Step::Dismiss),
        }
    }
}

impl Dispatch2<WpFractionalScaleV1, Popup> for LayerData {
    fn event(&self, p: &mut Popup, _: &WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &Connection, _: &QueueHandle<Popup>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale > 0
        {
            p.scale120 = scale;
            p.dirty = true;
        }
    }
}

/// User data of the activation token.
struct TokenData;

impl Dispatch2<XdgActivationTokenV1, Popup> for TokenData {
    fn event(&self, p: &mut Popup, token: &XdgActivationTokenV1, event: xdg_activation_token_v1::Event, _: &Connection, _: &QueueHandle<Popup>) {
        if let xdg_activation_token_v1::Event::Done { token: value } = event {
            token.destroy();
            p.token = Some(value);
        }
    }
}

/// What the surface shows: buffer size, the box's offset in buffer px, the box's picture.
type Shown = ((u32, u32), (i32, i32), Vec<u8>);

/// A finger that is down.
struct Finger {
    id: i32,
    /// its last place
    at: (f64, f64),
    seat: Option<wl_seat::WlSeat>,
}

/// The client's state.
struct Popup {
    registry: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    cursor_shape: Option<WpCursorShapeManagerV1>,
    cursors: Vec<(wl_pointer::WlPointer, WpCursorShapeDeviceV1)>,
    surface: wl_surface::WlSurface,
    layer: ZwlrLayerSurfaceV1,
    /// the viewport and the fractional-scale object: both or neither
    fractional: Option<(WpViewport, WpFractionalScaleV1)>,
    scale120: u32,
    int_scale: i32,
    /// the configured size of the surface (the output), logical px
    out: (u32, u32),
    configured: bool,
    ui: Ui,
    pal: Pal,
    gst: GuiState,
    mods: Mods,
    gate: Gate,
    content: Box<dyn PopupContent>,
    /// the first pointer position, once known
    anchor: Option<(f64, f64)>,
    /// the box's logical size, measured at placing and before every painted frame
    size: (u32, u32),
    /// the box's picture (its size also bounds the widgets' hits)
    menu_pm: Pixmap,
    full_pm: Option<Pixmap>,
    /// what was last committed
    shown: Option<Shown>,
    buffer: Option<Buffer>,
    dirty: bool,
    /// the last frame could not be sent (its journal line is written once, on the way in)
    unsent: bool,
    exit: Option<i32>,
    /// the first finger that is down; the others are nobody's
    finger: Option<Finger>,
    /// the seat of the pointer whose place the content knows; `None` once the content was told that it left, and under a finger
    pointer: Option<wl_seat::WlSeat>,
    /// the serial and the seat of the last button, key or touch
    acted: Option<(u32, wl_seat::WlSeat)>,
    /// the content ended in the pass of that input (not by itself and not dismissed)
    chosen: bool,
    token: Option<String>,
}

impl Popup {
    /// The client with its surface and nothing on it yet: the compositor answers the surface's first commit with its size.
    fn new(globals: &GlobalList, qh: &QueueHandle<Popup>, ui: Ui, theme: &str, content: Box<dyn PopupContent>) -> Result<Popup, Box<dyn Error>> {
        let compositor = CompositorState::bind(globals, qh)?;
        let shm = Shm::bind(globals, qh)?;
        let layer_shell = globals.bind::<ZwlrLayerShellV1, _, _>(qh, 1..=5, Bare)?;
        let viewporter = globals.bind::<WpViewporter, _, _>(qh, 1..=1, Bare).ok();
        let fractional_manager = globals.bind::<WpFractionalScaleManagerV1, _, _>(qh, 1..=1, Bare).ok();
        let cursor_shape = globals.bind::<WpCursorShapeManagerV1, _, _>(qh, 1..=1, Bare).ok();

        let surface = compositor.create_surface(qh);
        let fractional = match (viewporter, fractional_manager) {
            (Some(v), Some(m)) => Some((v.get_viewport(&surface, qh, Bare), m.get_fractional_scale(&surface, qh, LayerData))),
            _ => None,
        };
        let layer = layer_shell.get_layer_surface(&surface, None, Layer::Overlay, content.namespace(), qh, LayerData);
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KEYBOARD_EXCLUSIVE);
        surface.commit();

        let pal = content.palette(theme);
        let menu_pm = Pixmap::new(1, 1).ok_or("pixmap")?;
        Ok(Popup {
            registry: RegistryState::new(globals),
            seat_state: SeatState::new(globals, qh),
            output_state: OutputState::new(globals, qh),
            pool: SlotPool::new(1 << 20, &shm).map_err(|e| format!("shm pool: {e}"))?,
            shm,
            cursor_shape,
            cursors: Vec::new(),
            surface,
            layer,
            fractional,
            scale120: 120,
            int_scale: 1,
            out: (0, 0),
            configured: false,
            ui,
            pal,
            gst: GuiState::default(),
            mods: Mods::default(),
            gate: Gate::default(),
            content,
            anchor: None,
            size: (0, 0),
            menu_pm,
            full_pm: None,
            shown: None,
            buffer: None,
            dirty: false,
            unsent: false,
            exit: None,
            finger: None,
            pointer: None,
            acted: None,
            chosen: false,
            token: None,
        })
    }

    /// The loop: the client's events, then the picture they left owed, until the popup ends with its code.
    fn until_ended(&mut self, event_loop: &mut EventLoop<'static, Popup>) -> Result<i32, Box<dyn Error>> {
        loop {
            if let Some(code) = self.exit {
                return Ok(code);
            }
            event_loop.dispatch(None, self)?;
            if self.dirty {
                self.paint()?;
            }
        }
    }

    fn dpr(&self) -> f64 {
        if self.fractional.is_some() { f64::from(self.scale120) / 120.0 } else { f64::from(self.int_scale.max(1)) }
    }

    fn origin(&self) -> Option<(f64, f64)> {
        self.anchor.map(|a| place(a, self.size, self.out))
    }

    fn menu_rect(&self) -> Option<Rect> {
        self.origin().map(|(x, y)| Rect::new(x, y, f64::from(self.size.0), f64::from(self.size.1)))
    }

    /// Measures the box and sizes its picture at the current scale.
    fn measure(&mut self) {
        let dpr = self.dpr();
        let Some(mut scratch) = Pixmap::new(1, 1) else { return };
        let mut g = Gui::new(&mut self.ui, &mut scratch, &mut self.gst, &self.pal, Pass { dpr, ev: None, mods: self.mods, paint: false });
        self.size = self.content.size(&mut g);
        g.finish();
        let (w, h) = (((f64::from(self.size.0) * dpr).ceil() as u32).max(1), ((f64::from(self.size.1) * dpr).ceil() as u32).max(1));
        if (self.menu_pm.width(), self.menu_pm.height()) != (w, h)
            && let Some(pm) = Pixmap::new(w, h)
        {
            self.menu_pm = pm;
        }
    }

    /// One pass of the content; `paint` false = the event's logic only.
    fn pass(&mut self, ev: Option<Ev>, paint: bool) {
        let dpr = self.dpr();
        let rect = Rect::new(0.0, 0.0, f64::from(self.size.0), f64::from(self.size.1));
        let mut g = Gui::new(&mut self.ui, &mut self.menu_pm, &mut self.gst, &self.pal, Pass { dpr, ev, mods: self.mods, paint });
        self.content.frame(&mut g, rect);
        g.finish();
        if self.exit.is_none() {
            self.exit = self.content.done();
        }
    }

    fn apply(&mut self, step: Step) {
        if self.exit.is_some() {
            return;
        }
        match step {
            Step::Place(x, y) => {
                self.anchor = Some((x, y));
                self.measure();
                self.dirty = true;
                let origin = self.origin().unwrap_or_default();
                self.pass(Some(to_local(Ev::Move(x, y), origin)), false);
            }
            Step::Pass(ev) => {
                let origin = self.origin().unwrap_or_default();
                self.pass(Some(to_local(ev, origin)), false);
                self.dirty = true;
            }
            Step::Dismiss => self.exit = Some(self.content.dismissed()),
            Step::Ignore => {}
        }
    }

    fn raw(&mut self, raw: Raw) {
        if raw == Raw::Leave {
            self.pointer = None;
        }
        let step = self.gate.step(raw, self.menu_rect());
        self.stepped(step);
    }

    fn stepped(&mut self, step: Step) {
        let choice = matches!(step, Step::Pass(_));
        let ended = self.exit.is_some();
        self.apply(step);
        self.chosen |= choice && !ended && self.exit.is_some();
    }

    /// One frame of the wheel or of two fingers on the touchpad, given to the content as the settings window gives it to a surface:
    /// where the pointer is, the wheel steps, then the frame's scrolling. Outside the box, or before there is one, it is nobody's.
    fn scrolled(&mut self, (x, y): (f64, f64), steps: f64, scroll: Option<Ev>) {
        if !self.menu_rect().is_some_and(|r| r.contains((x, y))) {
            return;
        }
        let wheel = if steps == 0.0 { [None, None] } else { [Some(Ev::Move(x, y)), Some(Ev::Wheel(steps))] };
        for ev in wheel.into_iter().chain([scroll]).flatten() {
            self.stepped(Step::Pass(ev));
        }
    }

    /// The finger's press, or the place of the box when nothing has given one yet.
    fn finger_down(&mut self, x: f64, y: f64) {
        let placed = self.anchor.is_some();
        self.raw(Raw::Motion(x, y));
        if placed && self.exit.is_none() {
            self.raw(Raw::Button { button: BTN_LEFT, pressed: true, x, y });
        }
    }

    /// Sends the frame that is owed. One that could not be sent stays owed: the next event tries again. The error is for a surface that
    /// has never had a frame: it is not on the screen, no input reaches it, and nobody could end the popup.
    fn paint(&mut self) -> Result<(), String> {
        self.dirty = false;
        let Err(why) = self.send() else {
            self.unsent = false;
            return Ok(());
        };
        self.dirty = true;
        let first = self.shown.is_none();
        if !self.unsent {
            crate::log::warn("popup-frame-unsent", &[("popup", &self.content.namespace()), ("first", &first.to_string()), ("error", &why)]);
        }
        self.unsent = true;
        if first { Err(format!("the popup's first frame: {why}")) } else { Ok(()) }
    }

    /// The finger is gone without having been lifted: no click.
    fn finger_lost(&mut self) {
        if self.finger.take().is_some() {
            self.raw(Raw::Leave);
        }
    }

    /// The seat has no such device any more: what the device was doing on the surface ends. Nothing of another seat does, and nothing
    /// that has ended already.
    fn device_lost(&mut self, seat: &wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Touch if self.finger.as_ref().is_some_and(|f| f.seat.as_ref() == Some(seat)) => self.finger_lost(),
            Capability::Pointer if self.pointer.as_ref() == Some(seat) => self.raw(Raw::Leave),
            _ => {}
        }
    }

    /// The surface's buffer: transparent, with the box's picture at its place. Committed only when something on it changed; the
    /// error is why the frame could not be sent.
    fn send(&mut self) -> Result<(), String> {
        if !self.configured || self.exit.is_some() {
            return Ok(());
        }
        let dpr = self.dpr();
        let (bw, bh) = match &self.fractional {
            Some(_) => {
                let s = |v: u32| ((u64::from(v) * u64::from(self.scale120) + 60) / 120).max(1) as u32;
                (s(self.out.0), s(self.out.1))
            }
            None => (self.out.0 * self.int_scale.max(1) as u32, self.out.1 * self.int_scale.max(1) as u32),
        };
        let mut at = (0, 0);
        let mut picture = Vec::new();
        if self.anchor.is_some() {
            self.measure();
            self.menu_pm.fill(Color::TRANSPARENT);
            self.pass(None, true);
            if self.exit.is_some() {
                return Ok(());
            }
            let (ox, oy) = self.origin().unwrap_or_default();
            at = ((ox * dpr).round() as i32, (oy * dpr).round() as i32);
            picture = self.menu_pm.data().to_vec();
        }
        if let Some((size, place, bytes)) = &self.shown
            && *size == (bw, bh)
            && *place == at
            && *bytes == picture
        {
            return Ok(());
        }
        let full = match self.full_pm.take() {
            Some(pm) if (pm.width(), pm.height()) == (bw, bh) => Some(pm),
            _ => Pixmap::new(bw, bh),
        };
        let mut full = full.ok_or_else(|| format!("no picture of {bw}x{bh} px"))?;
        full.fill(Color::TRANSPARENT);
        if self.anchor.is_some() {
            full.draw_pixmap(at.0, at.1, self.menu_pm.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
        let buffer = buffer_of(&mut self.pool, &full).ok_or_else(|| format!("no shared buffer of {bw}x{bh} px"))?;
        match &self.fractional {
            Some((viewport, _)) => viewport.set_destination(self.out.0 as i32, self.out.1 as i32),
            None => self.surface.set_buffer_scale(self.int_scale.max(1)),
        }
        buffer.attach_to(&self.surface).map_err(|e| format!("the buffer of {bw}x{bh} px: {e}"))?;
        self.surface.damage_buffer(0, 0, bw as i32, bh as i32);
        self.surface.commit();
        self.buffer = Some(buffer);
        self.full_pm = Some(full);
        self.shown = Some(((bw, bh), at, picture));
        Ok(())
    }

    /// The surface and its objects go, and the compositor has seen it before this returns.
    fn destroy(self, conn: &Connection) {
        for (_, device) in &self.cursors {
            device.destroy();
        }
        if let Some((viewport, fractional)) = &self.fractional {
            fractional.destroy();
            viewport.destroy();
        }
        self.layer.destroy();
        self.surface.destroy();
        drop(self.buffer);
        let _ = conn.roundtrip();
    }
}

/// Runs a popup: the content made by `make` (given the loop's [`Waker`]) is shown at the pointer until it is done or dismissed.
/// Returns the content's code after the surface is gone; an error when there is no Wayland display, no layer shell, no font or
/// no theme, and when the first frame gets no picture or buffer (the surface would never come on the screen).
pub fn run_popup(make: impl FnOnce(Waker) -> Box<dyn PopupContent>) -> Result<i32, Box<dyn Error>> {
    run(make, false).map(|(code, _)| code)
}

/// [`run_popup`], and with the code the activation token (`xdg_activation_v1`) of the press or key that made the choice: with it a
/// program started or called now may bring its window up. `None` when the popup was dismissed or ended by itself, and with a
/// compositor that has no such protocol.
pub fn run_popup_activating(make: impl FnOnce(Waker) -> Box<dyn PopupContent>) -> Result<(i32, Option<String>), Box<dyn Error>> {
    run(make, true)
}

fn run(make: impl FnOnce(Waker) -> Box<dyn PopupContent>, activating: bool) -> Result<(i32, Option<String>), Box<dyn Error>> {
    let (ui, theme) = load_ui()?;

    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init::<Popup>(&conn)?;
    let qh = event_queue.handle();
    let mut event_loop: EventLoop<'static, Popup> = EventLoop::try_new()?;
    let (ping, ping_source) = calloop::ping::make_ping()?;
    event_loop
        .handle()
        .insert_source(ping_source, |_, _, p: &mut Popup| {
            p.content.woken();
            p.dirty = true;
            if p.exit.is_none() {
                p.exit = p.content.done();
            }
        })
        .map_err(|e| e.to_string())?;
    let waker: Waker = Arc::new(move || ping.ping());
    let content = make(waker);

    let activation = if activating { globals.bind::<XdgActivationV1, _, _>(&qh, 1..=1, Bare).ok() } else { None };
    let mut p = Popup::new(&globals, &qh, ui, &theme, content)?;
    WaylandSource::new(conn.clone(), event_queue).insert(event_loop.handle()).map_err(|e| e.to_string())?;
    let code = match p.until_ended(&mut event_loop) {
        Ok(code) => code,
        Err(e) => {
            p.destroy(&conn);
            return Err(e);
        }
    };
    if let (Some(activation), true, Some((serial, seat))) = (&activation, p.chosen, &p.acted) {
        let token = activation.get_activation_token(&qh, TokenData);
        token.set_serial(*serial, seat);
        token.set_surface(&p.surface);
        token.commit();
        // the compositor answers every commit, with a token that will be refused when it does not agree
        while p.token.is_none() {
            event_loop.dispatch(None, &mut p)?;
        }
    }
    let token = p.token.take();
    p.destroy(&conn);
    Ok((code, token))
}

impl CompositorHandler for Popup {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, new_factor: i32) {
        if self.fractional.is_none() && new_factor != self.int_scale {
            self.int_scale = new_factor.max(1);
            self.dirty = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Popup {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl SeatHandler for Popup {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Keyboard => {
                let _ = self.seat_state.get_keyboard(qh, &seat, None);
            }
            Capability::Pointer => {
                if let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
                    && let Some(manager) = &self.cursor_shape
                {
                    let device = manager.get_pointer(&pointer, qh, Bare);
                    self.cursors.push((pointer, device));
                }
            }
            Capability::Touch => {
                let _ = self.seat_state.get_touch(qh, &seat);
            }
            _ => {}
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        self.device_lost(&seat, capability);
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        // a seat that goes whole does not take its capabilities back first
        self.device_lost(&seat, Capability::Touch);
        self.device_lost(&seat, Capability::Pointer);
    }
}

impl KeyboardHandler for Popup {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, keyboard: &wl_keyboard::WlKeyboard, serial: u32, event: KeyEvent) {
        self.acted = keyboard.data::<KeyboardData<Self, ()>>().map(|d| (serial, d.seat().clone()));
        if let Some(k) = key_of(event.keysym) {
            self.raw(Raw::Key(k, self.mods));
        }
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.mods = Mods { shift: m.shift, ctrl: m.ctrl, alt: m.alt };
    }
}

impl PointerHandler for Popup {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, pointer: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            if e.surface != self.surface {
                continue;
            }
            let (x, y) = e.position;
            if !matches!(e.kind, PointerEventKind::Leave { .. }) {
                self.pointer = pointer.data::<PointerData<()>>().map(|d| d.seat().clone());
            }
            if let PointerEventKind::Press { serial, .. } | PointerEventKind::Release { serial, .. } = e.kind {
                self.acted = pointer.data::<PointerData<()>>().map(|d| (serial, d.seat().clone()));
            }
            let raw = match e.kind {
                PointerEventKind::Enter { serial } => {
                    if let Some((_, device)) = self.cursors.iter().find(|(p, _)| p == pointer) {
                        device.set_shape(serial, Shape::Default);
                    }
                    Raw::Enter(x, y)
                }
                PointerEventKind::Leave { .. } => Raw::Leave,
                PointerEventKind::Motion { .. } => Raw::Motion(x, y),
                PointerEventKind::Press { button, .. } => Raw::Button { button, pressed: true, x, y },
                PointerEventKind::Release { button, .. } => Raw::Button { button, pressed: false, x, y },
                PointerEventKind::Axis { ref horizontal, ref vertical, source, .. } => {
                    // a list longer than its box is scrolled by its content; dropped here, it could not be
                    let steps = super::wl::wheel_steps(vertical.value120, vertical.discrete, vertical.absolute);
                    self.scrolled((x, y), steps, super::wl::scroll_event(horizontal, vertical, source));
                    if self.exit.is_some() {
                        return;
                    }
                    continue;
                }
            };
            self.raw(raw);
            if self.exit.is_some() {
                return;
            }
        }
    }
}

impl TouchHandler for Popup {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, touch: &wl_touch::WlTouch, serial: u32, _: u32, surface: wl_surface::WlSurface, id: i32, (x, y): (f64, f64)) {
        // the first finger acts as the pointer, the others are ignored while it is down
        if surface != self.surface || self.finger.is_some() {
            return;
        }
        let seat = touch.data::<TouchData<()>>().map(|d| d.seat().clone());
        self.acted = seat.clone().map(|seat| (serial, seat));
        self.finger = Some(Finger { id, at: (x, y), seat });
        self.pointer = None;
        self.finger_down(x, y);
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, touch: &wl_touch::WlTouch, serial: u32, _: u32, id: i32) {
        if let Some(Finger { at: (x, y), .. }) = self.finger.take_if(|f| f.id == id) {
            self.acted = touch.data::<TouchData<()>>().map(|d| (serial, d.seat().clone()));
            self.raw(Raw::Button { button: BTN_LEFT, pressed: false, x, y });
            self.raw(Raw::Leave);
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, (x, y): (f64, f64)) {
        if let Some(finger) = self.finger.as_mut().filter(|f| f.id == id) {
            finger.at = (x, y);
            self.raw(Raw::Motion(x, y));
        }
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        // the compositor took the sequence for a gesture
        self.finger_lost();
    }
}

impl ShmHandler for Popup {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Popup {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Popup);
smithay_client_toolkit::delegate_dispatch2!(Popup);

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;
    use std::time::Duration;

    use super::*;

    const MENU: Rect = Rect { x: 100.0, y: 80.0, w: 213.0, h: 133.0 };
    const NO: Mods = Mods { shift: false, ctrl: false, alt: false };

    /// The compositor's end of the client's socket. What it says lies in the socket before the client looks: nothing is waited for.
    struct Far(UnixStream);

    impl Far {
        fn say(&self, object: u32, opcode: u16, args: &[u32]) {
            let head = [object, ((8 + 4 * args.len() as u32) << 16) | u32::from(opcode)];
            let bytes: Vec<u8> = head.iter().chain(args).flat_map(|w| w.to_ne_bytes()).collect();
            (&self.0).write_all(&bytes).expect("the client's socket");
        }

        /// `wl_registry.global`; the registry is the first object a client makes
        fn global(&self, name: u32, interface: &str, version: u32) {
            let mut text = interface.as_bytes().to_vec();
            text.push(0);
            let len = text.len() as u32;
            text.resize(text.len().next_multiple_of(4), 0);
            let words = text.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c));
            let args: Vec<u32> = [name, len].into_iter().chain(words).chain([version]).collect();
            self.say(2, 0, &args);
        }

        /// The object made by the client's last request `opcode` to `object` (its first argument), of those sent since the last look.
        fn made(&self, object: u32, opcode: u16) -> u32 {
            self.0.set_nonblocking(true).expect("the socket");
            let mut bytes = Vec::new();
            // everything that was sent, up to «nothing more now»
            let _ = (&self.0).read_to_end(&mut bytes);
            let words: Vec<u32> = bytes.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect();
            let (mut rest, mut made) = (words.as_slice(), None);
            while let [to, head, ..] = *rest {
                let (args, next) = rest.split_at((head >> 16) as usize / 4);
                if to == object && head & 0xffff == u32::from(opcode) {
                    made = Some(args[2]);
                }
                rest = next;
            }
            made.expect("the client asked for the object")
        }

        /// `zwlr_layer_surface_v1.configure`
        fn configure(&self, p: &Popup, width: u32, height: u32) {
            self.say(p.layer.id().protocol_id(), 0, &[1, width, height]);
        }
    }

    /// A content of a fixed size that writes down the events it is given and ends only when it is dismissed.
    struct Listener(Rc<RefCell<Vec<Ev>>>);

    impl PopupContent for Listener {
        fn size(&mut self, _: &mut Gui) -> (u32, u32) {
            (40, 20)
        }
        fn frame(&mut self, g: &mut Gui, _: Rect) {
            self.0.borrow_mut().extend(g.ev.clone());
        }
        fn done(&self) -> Option<i32> {
            None
        }
        fn dismissed(&mut self) -> i32 {
            1
        }
    }

    /// What the compositor has, by its number from 1: two seats, as yet without a device.
    const GLOBALS: [(&str, u32); 5] = [("wl_compositor", 4), ("wl_shm", 1), ("zwlr_layer_shell_v1", 4), ("wl_seat", 5), ("wl_seat", 5)];
    /// `wl_seat.capability`, each with the request that makes its device
    const POINTER: (u32, u16) = (1, 0);
    const TOUCH: (u32, u16) = (4, 2);

    /// The client on a socket whose other end is the test.
    struct Bench {
        far: Far,
        conn: Connection,
        events: EventLoop<'static, Popup>,
        p: Popup,
        told: Rc<RefCell<Vec<Ev>>>,
    }

    impl Bench {
        fn new() -> Bench {
            let (near, far) = UnixStream::pair().expect("a socket pair");
            let far = Far(far);
            for (name, (interface, version)) in (1..).zip(GLOBALS) {
                far.global(name, interface, version);
            }
            // `wl_callback.done` of the round trip that follows the registry
            far.say(3, 0, &[0]);
            let conn = Connection::from_socket(near).expect("a connection");
            let (globals, queue) = registry_queue_init::<Popup>(&conn).expect("the globals");
            let env = |k: &str| std::env::var(k).ok();
            let session = crate::data::sessionconfig::SessionConfig::read(&env);
            let ui = Ui::load(&env, crate::theme::BUILT_IN, &session).expect("a font");
            let told = Rc::new(RefCell::new(Vec::new()));
            let p = Popup::new(&globals, &queue.handle(), ui, crate::theme::BUILT_IN, Box::new(Listener(told.clone()))).expect("a popup");
            let events = EventLoop::try_new().expect("a loop");
            WaylandSource::new(conn.clone(), queue).insert(events.handle()).expect("the source");
            Bench { far, conn, events, p, told }
        }

        /// The client reads what was said to it.
        fn read(&mut self) {
            self.events.dispatch(Some(Duration::ZERO), &mut self.p).expect("the client reads");
        }

        /// The seat's object.
        fn seat(&self, nth: usize) -> u32 {
            self.p.seat_state.seats().nth(nth).expect("a seat").id().protocol_id()
        }

        /// The seat gets the one device; the object the client made of it.
        fn plug(&mut self, seat: u32, (capability, get): (u32, u16)) -> u32 {
            self.far.say(seat, 0, &[capability]);
            self.read();
            self.conn.flush().expect("the client's requests");
            self.far.made(seat, get)
        }

        /// The seat has no device any more.
        fn unplug(&mut self, seat: u32) {
            self.far.say(seat, 0, &[0]);
            self.read();
        }

        /// A finger comes down on the surface.
        fn down(&mut self, touch: u32, id: u32, (x, y): (u32, u32)) {
            self.far.say(touch, 0, &[7, 0, self.p.surface.id().protocol_id(), id, x * 256, y * 256]);
            self.far.say(touch, 3, &[]);
            self.read();
        }

        /// The pointer comes onto the surface.
        fn enter(&mut self, pointer: u32, (x, y): (u32, u32)) {
            self.far.say(pointer, 0, &[7, self.p.surface.id().protocol_id(), x * 256, y * 256]);
            self.far.say(pointer, 5, &[]);
            self.read();
        }

        /// What the content was told since the last look.
        fn heard(&self) -> Vec<Ev> {
            self.told.take()
        }

        /// A popup on the screen whose box is at (5, 5), with a finger of the seat held on it at (10, 8).
        fn touched() -> (Bench, u32, u32) {
            let mut b = Bench::new();
            b.far.configure(&b.p, 64, 32);
            let seat = b.seat(0);
            let touch = b.plug(seat, TOUCH);
            // the first touch gives the box its place
            b.down(touch, 0, (5, 5));
            b.far.say(touch, 1, &[8, 0, 0]);
            b.far.say(touch, 3, &[]);
            b.read();
            assert_eq!(b.heard(), [Ev::Move(0.0, 0.0), Ev::Leave]);
            b.down(touch, 1, (10, 8));
            assert_eq!(b.heard(), [Ev::Move(5.0, 3.0), Ev::Down(5.0, 3.0)]);
            (b, seat, touch)
        }
    }

    #[test]
    fn a_touch_device_that_goes_takes_its_finger_with_it() {
        let (mut b, seat, _) = Bench::touched();
        b.unplug(seat);
        assert_eq!(b.heard(), [Ev::Leave], "the held touch ends without a click");
        // the device is back: its finger is the first again
        let touch = b.plug(seat, TOUCH);
        b.down(touch, 4, (12, 9));
        assert_eq!(b.heard(), [Ev::Move(7.0, 4.0), Ev::Down(7.0, 4.0)]);
    }

    #[test]
    fn a_touch_that_was_cancelled_is_not_ended_again_when_its_device_goes() {
        let (mut b, seat, touch) = Bench::touched();
        b.far.say(touch, 4, &[]);
        b.read();
        assert_eq!(b.heard(), [Ev::Leave]);
        b.unplug(seat);
        assert_eq!(b.heard(), []);
    }

    #[test]
    fn a_seat_that_goes_takes_its_finger_with_it_and_another_seat_does_not() {
        let (mut b, _, _) = Bench::touched();
        let other = b.seat(1);
        b.plug(other, TOUCH);
        b.unplug(other);
        assert_eq!(b.heard(), [], "the finger is not of that device");
        // `wl_registry.global_remove` of the finger's seat
        b.far.say(2, 1, &[4]);
        b.read();
        assert_eq!(b.heard(), [Ev::Leave]);
    }

    #[test]
    fn a_pointer_that_goes_leaves_the_box_once() {
        let mut b = Bench::new();
        b.far.configure(&b.p, 64, 32);
        let (seat, other) = (b.seat(0), b.seat(1));
        let pointer = b.plug(seat, POINTER);
        b.enter(pointer, (5, 5));
        assert_eq!(b.heard(), [Ev::Move(0.0, 0.0)]);
        b.plug(other, POINTER);
        b.unplug(other);
        assert_eq!(b.heard(), [], "the pointer in the box is not of that device");
        b.unplug(seat);
        assert_eq!(b.heard(), [Ev::Leave]);
        // a pointer that has left has nothing more to end
        let pointer = b.plug(seat, POINTER);
        b.enter(pointer, (6, 6));
        b.far.say(pointer, 1, &[8, b.p.surface.id().protocol_id()]);
        b.far.say(pointer, 5, &[]);
        b.read();
        assert_eq!(b.heard(), [Ev::Move(1.0, 1.0), Ev::Leave]);
        b.unplug(seat);
        assert_eq!(b.heard(), []);
    }

    #[test]
    fn a_pointer_that_goes_under_a_held_finger_does_not_end_the_touch() {
        let mut b = Bench::new();
        b.far.configure(&b.p, 64, 32);
        let (seat, other) = (b.seat(0), b.seat(1));
        let pointer = b.plug(seat, POINTER);
        b.enter(pointer, (5, 5));
        let touch = b.plug(other, TOUCH);
        b.down(touch, 0, (10, 8));
        assert_eq!(b.heard(), [Ev::Move(0.0, 0.0), Ev::Move(5.0, 3.0), Ev::Down(5.0, 3.0)]);
        b.unplug(seat);
        assert_eq!(b.heard(), [], "the place the content knows is the finger's");
    }

    /// Wider than any picture can be: the frame gets none, and no memory is asked for.
    const TOO_WIDE: u32 = 1 << 30;

    #[test]
    fn a_first_frame_that_gets_no_picture_ends_the_popup_with_an_error() {
        let mut b = Bench::new();
        b.far.configure(&b.p, TOO_WIDE, 1);
        // a loop that goes back to sleep over the lost frame is ended by this, so that the test fails and does not hang
        let (ping, asleep) = calloop::ping::make_ping().expect("a ping");
        b.events.handle().insert_source(asleep, |_, _, p: &mut Popup| p.exit = Some(-1)).expect("the ping's source");
        b.events.handle().insert_idle(move |_| ping.ping());
        let ended = b.p.until_ended(&mut b.events);
        assert!(ended.is_err(), "a surface that is not on the screen was left to itself: {ended:?}");
    }

    #[test]
    fn a_later_frame_that_gets_no_picture_stays_owed_until_one_is_sent() {
        let mut b = Bench::new();
        b.far.configure(&b.p, 64, 32);
        b.read();
        assert_eq!(b.p.paint(), Ok(()));
        assert_eq!(b.p.shown.as_ref().map(|s| s.0), Some((64, 32)));
        assert!(!b.p.dirty && !b.p.unsent);
        for _ in 0..2 {
            b.far.configure(&b.p, TOO_WIDE, 1);
            b.read();
            assert_eq!(b.p.paint(), Ok(()), "the popup is on the screen and can be dismissed: it goes on");
            assert!(b.p.dirty && b.p.unsent, "the picture is owed");
            assert_eq!(b.p.shown.as_ref().map(|s| s.0), Some((64, 32)));
        }
        b.far.configure(&b.p, 64, 40);
        b.read();
        assert_eq!(b.p.paint(), Ok(()));
        assert_eq!(b.p.shown.as_ref().map(|s| s.0), Some((64, 40)));
        assert!(!b.p.dirty && !b.p.unsent, "nothing is owed any more");
    }

    #[test]
    fn the_first_position_places_the_box_then_motion_reaches_it() {
        let mut g = Gate::default();
        assert_eq!(g.step(Raw::Key(Key::Enter, NO), None), Step::Ignore, "no choice on a menu that is not on the screen");
        assert_eq!(g.step(Raw::Enter(100.4, 80.0), None), Step::Place(100.4, 80.0));
        assert_eq!(g.step(Raw::Motion(150.0, 90.0), Some(MENU)), Step::Pass(Ev::Move(150.0, 90.0)));
        assert_eq!(g.step(Raw::Leave, Some(MENU)), Step::Pass(Ev::Leave));
        // a motion without an enter before it places too
        assert_eq!(Gate::default().step(Raw::Motion(3.0, 4.0), None), Step::Place(3.0, 4.0));
    }

    #[test]
    fn a_release_before_the_first_press_is_dropped() {
        let mut g = Gate::default();
        let middle_up = Raw::Button { button: 0x112, pressed: false, x: 150.0, y: 120.0 };
        let left_up = Raw::Button { button: BTN_LEFT, pressed: false, x: 150.0, y: 120.0 };
        assert_eq!(g.step(middle_up.clone(), Some(MENU)), Step::Ignore);
        assert_eq!(g.step(left_up.clone(), Some(MENU)), Step::Ignore);
        assert_eq!(g.step(Raw::Button { button: BTN_LEFT, pressed: true, x: 150.0, y: 120.0 }, Some(MENU)), Step::Pass(Ev::Down(150.0, 120.0)));
        assert_eq!(g.step(left_up, Some(MENU)), Step::Pass(Ev::Up(150.0, 120.0)));
        assert_eq!(g.step(middle_up, Some(MENU)), Step::Pass(Ev::Release { button: 0x112, x: 150.0, y: 120.0 }));
    }

    #[test]
    fn a_press_outside_or_escape_dismisses() {
        let mut g = Gate::default();
        assert_eq!(g.step(Raw::Button { button: BTN_LEFT, pressed: true, x: 20.0, y: 20.0 }, Some(MENU)), Step::Dismiss);
        assert_eq!(g.step(Raw::Button { button: 0x111, pressed: true, x: 313.0, y: 100.0 }, Some(MENU)), Step::Dismiss);
        assert_eq!(g.step(Raw::Button { button: 0x111, pressed: true, x: 312.0, y: 100.0 }, Some(MENU)), Step::Pass(Ev::Press { button: 0x111, x: 312.0, y: 100.0 }));
        // a press before the box is placed is outside it
        assert_eq!(Gate::default().step(Raw::Button { button: BTN_LEFT, pressed: true, x: 0.0, y: 0.0 }, None), Step::Dismiss);
        assert_eq!(g.step(Raw::Key(Key::Escape, NO), Some(MENU)), Step::Dismiss);
        assert_eq!(g.step(Raw::Key(Key::Down, NO), Some(MENU)), Step::Pass(Ev::Key(Key::Down, NO)));
        assert_eq!(g.step(Raw::Key(Key::Enter, NO), Some(MENU)), Step::Pass(Ev::Key(Key::Enter, NO)));
    }

    #[test]
    fn the_box_is_moved_inside_the_output() {
        assert_eq!(place((100.0, 80.0), (213, 133), (1280, 800)), (100.0, 80.0));
        assert_eq!(place((100.6, 79.5), (213, 133), (1280, 800)), (101.0, 80.0));
        assert_eq!(place((1200.0, 750.0), (213, 133), (1280, 800)), (1067.0, 667.0));
        assert_eq!(place((10.0, 10.0), (500, 900), (400, 800)), (0.0, 0.0));
    }

    #[test]
    fn events_move_into_the_box() {
        assert_eq!(to_local(Ev::Move(150.0, 90.0), (100.0, 80.0)), Ev::Move(50.0, 10.0));
        assert_eq!(to_local(Ev::Release { button: 3, x: 101.0, y: 81.0 }, (100.0, 80.0)), Ev::Release { button: 3, x: 1.0, y: 1.0 });
        assert_eq!(to_local(Ev::Leave, (100.0, 80.0)), Ev::Leave);
    }

    #[test]
    fn menu_keys() {
        assert_eq!(key_of(Keysym::Escape), Some(Key::Escape));
        assert_eq!(key_of(Keysym::KP_Enter), Some(Key::Enter));
        assert_eq!(key_of(Keysym::Return), Some(Key::Enter));
        assert_eq!(key_of(Keysym::Down), Some(Key::Down));
        assert_eq!(key_of(Keysym::a), None);
    }
}
