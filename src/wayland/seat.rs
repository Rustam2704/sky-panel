//! Seat devices of the panel (step 1.5): `wl_pointer`, `wl_touch` and, in `seat_tablet.rs`, `zwp_tablet_tool_v2`. Each device turns its
//! protocol events into the [`Ev`]s of the input model (`input.rs`); nothing here decides what an event means.
//!
//! Devices come and go at runtime (the bench's fake input device appears per gesture, bench finding 2; a real 2-in-1 loses its
//! touchscreen in tablet mode changes): a capability that appears creates the device, one that goes releases it and ends that source's
//! hover and held button on every panel (explicit state reset, no click).

use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shm::slot::Buffer;
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};
use wayland_client::protocol::{wl_keyboard, wl_pointer, wl_seat, wl_surface::WlSurface, wl_touch::WlTouch};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use super::app::{App, Plain};
use super::input::{Button, Ev, Source};
use super::seat_tablet::TabletDevices;
use super::surfaces::buffer_of;

/// `angleDelta` units of one wheel step (Qt: 120).
const STEP: f64 = 120.0;
/// A continuous scroll (touchpad) in `angleDelta` units: Qt counts 15 px as one 120 step (`value * 8`). Not verified against
/// `qwaylandinputdevice.cpp` for the no-`value120` path (KWin 6.8 sends `axis_value120`).
const CONTINUOUS: f64 = 8.0;

struct PointerState {
    pointer: wl_pointer::WlPointer,
    shape: Option<WpCursorShapeDeviceV1>,
    seat: wl_seat::WlSeat,
    cursor: Option<CursorSurface>,
    entered: Option<(WlSurface, u32)>,
}

struct CursorSurface {
    surface: WlSurface,
    viewport: WpViewport,
    source: Pixmap,
    buffer: Option<Buffer>,
    scale120: u32,
}

impl CursorSurface {
    // The old deskd image is 1.5x: 54 x 45 device pixels represent 36 x 30 logical pixels.
    const LOGICAL: (i32, i32) = (36, 30);

    fn show(&mut self, pointer: &wl_pointer::WlPointer, serial: u32, scale120: u32, pool: &mut smithay_client_toolkit::shm::slot::SlotPool) {
        let scale120 = scale120.max(1);
        if self.buffer.is_none() || self.scale120 != scale120 {
            let w = (Self::LOGICAL.0 as u32 * scale120 + 60) / 120;
            let h = (Self::LOGICAL.1 as u32 * scale120 + 60) / 120;
            let pixmap = if self.source.width() == w && self.source.height() == h {
                self.source.clone()
            } else {
                let Some(mut scaled) = Pixmap::new(w, h) else { return };
                let transform = Transform::from_scale(w as f32 / self.source.width() as f32, h as f32 / self.source.height() as f32);
                let paint = PixmapPaint { quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
                scaled.draw_pixmap(0, 0, self.source.as_ref(), &paint, transform, None);
                scaled
            };
            let Some(buffer) = buffer_of(pool, &pixmap) else { return };
            self.viewport.set_destination(Self::LOGICAL.0, Self::LOGICAL.1);
            self.surface.attach(Some(buffer.wl_buffer()), 0, 0);
            self.surface.damage_buffer(0, 0, w as i32, h as i32);
            self.surface.commit();
            self.buffer = Some(buffer);
            self.scale120 = scale120;
        }
        // The old Xcursor's hotspot was the fingertip at (0, 0).
        pointer.set_cursor(serial, Some(&self.surface), 0, 0);
    }
}

/// How long a finger rests on one place before it is held, ms. The original has no long press (`pressAndHold` is not connected,
/// `input.rs`); the owner asked for it on 25.12.2026. Half a second is the long press of GTK (`gtk-long-press-time`) and of iOS.
const HOLD_MS: u64 = 500;
/// How far a finger may wander from where it came down and still be resting, logical px: `Qt.styleHints.startDragDistance`, the
/// distance at which the dock takes the same finger for a drag (`dock_drag.rs`).
const HOLD_SLOP: f64 = 10.0;

/// Whether a finger rests where it came down.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rest {
    /// where it came down
    origin: (f64, f64),
    /// it left [`HOLD_SLOP`] around `origin`: a finger that moves is not held, wherever it rests afterwards
    wandered: bool,
    /// it was held ([`App::finger_held`]): what it asked for is done, and the rest of its time on the glass says nothing
    held: bool,
}

impl Rest {
    fn at(origin: (f64, f64)) -> Rest {
        Rest { origin, wandered: false, held: false }
    }

    fn moved_to(&mut self, pos: (f64, f64)) {
        if (pos.0 - self.origin.0).hypot(pos.1 - self.origin.1) > HOLD_SLOP {
            self.wandered = true;
        }
    }

    /// [`HOLD_MS`] after it came down: is it held now? True once.
    fn hold(&mut self) -> bool {
        let held = !self.wandered && !self.held;
        self.held |= held;
        held
    }
}

/// The touch point the panel follows: one finger is its pointer. The newest finger is that one ([`SeatDevices::finger_down`]).
struct TouchPoint {
    id: i32,
    surface: WlSurface,
    pos: (f64, f64),
    /// which finger of all that ever came down this is: what the timer of its hold names it by (an `id` comes back with the next
    /// finger)
    nth: u64,
    rest: Rest,
}

/// All devices of the seat.
#[derive(Default)]
pub struct SeatDevices {
    pointer: Option<PointerState>,
    keyboard: Option<(wl_keyboard::WlKeyboard, wl_seat::WlSeat)>,
    keyboard_focused: bool,
    modifiers: Modifiers,
    touch: Option<(WlTouch, wl_seat::WlSeat)>,
    primary: Option<TouchPoint>,
    /// how many fingers came down so far ([`TouchPoint::nth`])
    fingers: u64,
    pub tablet: TabletDevices,
    /// The last pointer, touch, or tablet press (the menu's `xdg_popup.grab` needs it).
    pub press_serial: u32,
    /// The last pointer, touch, tablet, or key press, for launch activation tokens (KWin's `lastInteractionSerial`).
    pub interaction_serial: u32,
    /// Whether that last interaction was a key press (its seat is then the keyboard's).
    interaction_keyed: bool,
}

impl SeatDevices {
    /// A finger came down: it is the panel's touch point from now on. Returned: the finger that was the point until now, whose press
    /// ends without a click.
    ///
    /// Qt follows the first finger and ignores the others while it is down. That rule needs the first finger's `up`, and only the
    /// compositor can say it: a `down` it always sends, the `up` of the same finger it may keep (KWin gives a release to no client
    /// when an effect, the window chooser or a window being moved took the touch after the press went out, and sends no `cancel`
    /// for it). A panel that waits for that `up` hears no finger again until it is restarted, so it waits for nothing: the `down`
    /// that arrives is the newest word about the glass, and the press it finds is over.
    fn finger_down(&mut self, id: i32, surface: WlSurface, pos: (f64, f64)) -> (u64, Option<TouchPoint>) {
        self.fingers += 1;
        let nth = self.fingers;
        (nth, self.primary.replace(TouchPoint { id, surface, pos, nth, rest: Rest::at(pos) }))
    }

    /// Finger `nth` has been down for [`HOLD_MS`]: it is held if it is still the panel's touch point and has rested where it came
    /// down. Returned once per finger: the surface it holds and where.
    fn finger_rested(&mut self, nth: u64) -> Option<(WlSurface, (f64, f64))> {
        let t = self.primary.as_mut().filter(|t| t.nth == nth)?;
        t.rest.hold().then(|| (t.surface.clone(), t.pos))
    }

    /// The seat a press comes from, for the grab of a menu it opens: the pointer's, or the touch's on a seat without a pointer.
    pub fn press_seat(&self) -> Option<&wl_seat::WlSeat> {
        self.pointer_seat().or(self.touch.as_ref().map(|(_, seat)| seat))
    }

    pub(crate) fn pressed(&mut self, serial: u32) {
        self.press_serial = serial;
        self.interaction_serial = serial;
        self.interaction_keyed = false;
    }

    fn keyed(&mut self, serial: u32) {
        self.interaction_serial = serial;
        self.interaction_keyed = true;
    }

    pub(crate) fn interaction_seat(&self) -> Option<&wl_seat::WlSeat> {
        let keyboard = self.keyboard.as_ref().map(|(_, seat)| seat);
        let pointer = self.pointer_seat();
        let touch = self.touch.as_ref().map(|(_, seat)| seat);
        if self.interaction_keyed {
            keyboard.or(pointer).or(touch)
        } else {
            pointer.or(keyboard).or(touch)
        }
    }

    pub fn force_new(&self) -> bool {
        self.modifiers.ctrl || self.modifiers.shift
    }

    fn clear_modifiers(&mut self) {
        self.modifiers = Modifiers::default();
    }

    /// The pointer focus is gone. Ctrl/Shift are fed by the keyboard focus too, and KWin does not send them again to a surface that
    /// already has it (the pointer going from the panel's own menu to the bar): they stay while the panel has that focus.
    fn pointer_left(&mut self) {
        if !self.keyboard_focused {
            self.clear_modifiers();
        }
    }

    /// The keyboard focus is gone, and with it the news about Ctrl/Shift.
    fn keyboard_left(&mut self) {
        self.keyboard_focused = false;
        self.clear_modifiers();
    }

    pub(crate) fn set_modifiers(&mut self, modifiers: Modifiers) -> bool {
        let changed = (self.modifiers.ctrl, self.modifiers.shift) != (modifiers.ctrl, modifiers.shift);
        self.modifiers = modifiers;
        changed
    }

    pub fn has_pointer(&self) -> bool {
        self.pointer.is_some()
    }

    pub fn has_touch(&self) -> bool {
        self.touch.is_some()
    }

    /// The devices held at all, whatever seat they came from.
    fn held(&self) -> Caps {
        Caps { pointer: self.pointer.is_some(), keyboard: self.keyboard.is_some(), touch: self.touch.is_some() }
    }

    /// The devices held from this seat.
    fn held_on(&self, seat: &wl_seat::WlSeat) -> Caps {
        Caps {
            pointer: self.pointer.as_ref().is_some_and(|p| &p.seat == seat),
            keyboard: self.keyboard.as_ref().is_some_and(|(_, s)| s == seat),
            touch: self.touch.as_ref().is_some_and(|(_, s)| s == seat),
        }
    }

    /// The seat of the pointer, for `xdg_popup.grab`.
    pub fn pointer_seat(&self) -> Option<&wl_seat::WlSeat> {
        self.pointer.as_ref().map(|p| &p.seat)
    }
}

/// A kind of seat device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Device {
    Pointer,
    Keyboard,
    Touch,
}

impl Device {
    const ALL: [Device; 3] = [Device::Pointer, Device::Keyboard, Device::Touch];

    fn of(capability: Capability) -> Option<Device> {
        match capability {
            Capability::Pointer => Some(Device::Pointer),
            Capability::Keyboard => Some(Device::Keyboard),
            Capability::Touch => Some(Device::Touch),
            _ => None,
        }
    }
}

/// Which devices exist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Caps {
    pub pointer: bool,
    pub keyboard: bool,
    pub touch: bool,
}

impl Caps {
    fn has(self, device: Device) -> bool {
        match device {
            Device::Pointer => self.pointer,
            Device::Keyboard => self.keyboard,
            Device::Touch => self.touch,
        }
    }

    fn with(mut self, device: Device, on: bool) -> Caps {
        match device {
            Device::Pointer => self.pointer = on,
            Device::Keyboard => self.keyboard = on,
            Device::Touch => self.touch = on,
        }
        self
    }
}

/// One step of a change of the seat's capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Destroy the device's protocol object.
    Release(Device),
    /// End the state the device fed (hover, held button, keyboard focus).
    End(Device),
    /// Create the device's protocol object again.
    Bind(Device),
}

/// What to do when the devices held change into the devices wanted: a lost device is released and its state ended, a returned one
/// is bound. Nothing happens for a device that is already as wanted, so a repeated event does nothing twice.
pub(crate) fn plan(held: Caps, wanted: Caps) -> Vec<Action> {
    let mut actions = Vec::new();
    for device in Device::ALL {
        match (held.has(device), wanted.has(device)) {
            (true, false) => actions.extend([Action::Release(device), Action::End(device)]),
            (false, true) => actions.push(Action::Bind(device)),
            _ => {}
        }
    }
    actions
}

/// `angleDelta.y / 120` of one vertical axis event: wayland's vertical axis is positive downwards, Qt's `angleDelta.y` positive away
/// from the user (wheel up), so the sign flips.
pub fn wheel_steps(value120: i32, discrete: i32, absolute: f64) -> f64 {
    if value120 != 0 {
        -f64::from(value120) / STEP
    } else if discrete != 0 {
        -f64::from(discrete)
    } else {
        -absolute * CONTINUOUS / STEP
    }
}

impl App {
    fn pointer_cursor(&mut self, surface: &WlSurface, serial: u32) {
        let scale120 = self.panels.iter().find(|p| p.surface() == surface).map(|p| (p.dpr() * 120.0).round() as u32);
        let Some(state) = self.seat.pointer.as_mut() else { return };
        state.entered = scale120.map(|_| (surface.clone(), serial));
        if let (Some(cursor), Some(scale120)) = (state.cursor.as_mut(), scale120) {
            cursor.show(&state.pointer, serial, scale120, &mut self.pool);
        } else if let Some(shape) = &state.shape {
            shape.set_shape(serial, Shape::Default);
        }
    }

    pub(super) fn pointer_scale_changed(&mut self, surface: &WlSurface, scale120: u32) {
        let Some(state) = self.seat.pointer.as_mut() else { return };
        let Some((_, serial)) = state.entered.as_ref().filter(|(entered, _)| entered == surface) else { return };
        if let Some(cursor) = state.cursor.as_mut() {
            cursor.show(&state.pointer, *serial, scale120, &mut self.pool);
        }
    }

    /// Ask the tablet manager for this seat's tablet seat (idempotent per seat).
    fn watch_tablets(&mut self, seat: &wl_seat::WlSeat, qh: &QueueHandle<App>) {
        if let Some(manager) = &self.globals.tablet {
            self.seat.tablet.add_seat(manager, seat, qh);
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    /// A seat that appears while we run. (The seats of the first roundtrip never reach this: sctk binds them in `SeatState::new`;
    /// they are picked up by their first `capabilities` event in `new_capability`.)
    fn new_seat(&mut self, _: &wayland_client::Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.watch_tablets(&seat, qh);
    }

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        // tablets are not a seat capability (they have their own protocol), so any capability event is the moment to ask once
        self.watch_tablets(&seat, qh);
        // the drags of other programs over the dock come through this seat's data device (`dock_dnd.rs`; idempotent)
        self.dnd_attach(qh, &seat);
        // the panel serves one device of each kind (the first seat that offers it): what is already held anywhere stays
        if let Some(device) = Device::of(capability) {
            let held = self.seat.held();
            let actions = plan(held, held.with(device, true));
            self.apply_actions(qh, &seat, actions);
        }
    }

    fn remove_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, capability: Capability) {
        if let Some(device) = Device::of(capability) {
            let held = self.seat.held_on(&seat);
            let actions = plan(held, held.with(device, false));
            self.apply_actions(qh, &seat, actions);
        }
    }

    /// The seat global went away: its capabilities are gone with it (the compositor sends no `capabilities` event for this, and
    /// sctk calls only this handler), so every device of this seat is released like a removed capability.
    fn remove_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        let held = self.seat.held_on(&seat);
        let actions = plan(held, Caps::default());
        self.apply_actions(qh, &seat, actions);
        self.seat.clear_modifiers();
        self.seat.keyboard_focused = false;
        self.dnd_detach(&seat);
        // the pen's tools of this seat are gone with it: what they held or hovered ends like at a `removed` tool
        if self.seat.tablet.remove_seat(&seat) {
            self.reset_source(Source::Pen);
        }
    }
}

impl App {
    fn apply_actions(&mut self, qh: &QueueHandle<App>, seat: &wl_seat::WlSeat, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Bind(device) => self.bind_device(qh, seat, device),
                Action::Release(device) => self.release_device(device),
                Action::End(device) => self.end_device(device),
            }
        }
    }

    fn bind_device(&mut self, qh: &QueueHandle<App>, seat: &wl_seat::WlSeat, device: Device) {
        match device {
            Device::Pointer => {
                let Ok(pointer) = self.seat_state.get_pointer(qh, seat) else { return };
                let shape = self.globals.cursor_shape.as_ref().map(|m| m.get_pointer(&pointer, qh, Plain));
                let source = crate::data::clock::own_share_dir(&crate::data::clock::process_env)
                    .and_then(|dir| Pixmap::load_png(dir.join("cursor-diablo.png")).ok());
                let cursor = source.map(|source| {
                    let surface = self.compositor.create_surface(qh);
                    let viewport = self.globals.viewporter.get_viewport(&surface, qh, Plain);
                    CursorSurface { surface, viewport, source, buffer: None, scale120: 0 }
                });
                self.seat.pointer = Some(PointerState { pointer, shape, seat: seat.clone(), cursor, entered: None });
            }
            Device::Keyboard => {
                // KWin leaves the repeating of a held key to the program (`repeat_info`)
                let Some(handle) = self.loop_handle.clone() else { return };
                let repeat = Box::new(|app: &mut App, _: &wl_keyboard::WlKeyboard, event: KeyEvent| app.key_held(event));
                if let Ok(keyboard) = self.seat_state.get_keyboard_with_repeat(qh, seat, None, handle, repeat) {
                    self.seat.keyboard = Some((keyboard, seat.clone()));
                }
                // the text input follows the keyboard focus of this seat
                self.text_input.attach(self.globals.text_input.as_ref().map(|m| m.get_text_input(seat, qh, super::text_input::TextInputData)));
            }
            Device::Touch => {
                if let Ok(touch) = self.seat_state.get_touch(qh, seat) {
                    self.seat.touch = Some((touch, seat.clone()));
                }
            }
        }
    }

    /// Destroy the protocol object of a device that is gone (the device slot is emptied here, so the call is idempotent).
    fn release_device(&mut self, device: Device) {
        match device {
            Device::Pointer => {
                if let Some(p) = self.seat.pointer.take() {
                    if let Some(cursor) = p.cursor {
                        cursor.viewport.destroy();
                        cursor.surface.destroy();
                    }
                    if let Some(s) = p.shape {
                        s.destroy();
                    }
                    if p.pointer.version() >= 3 {
                        p.pointer.release();
                    }
                }
            }
            Device::Keyboard => {
                if let Some((keyboard, _)) = self.seat.keyboard.take() && keyboard.version() >= 3 {
                    keyboard.release();
                }
            }
            Device::Touch => {
                if let Some((t, _)) = self.seat.touch.take() && t.version() >= 3 {
                    t.release();
                }
            }
        }
    }

    /// End the state a gone device fed, through the paths its events would have taken: hover and held button on every panel
    /// (a cancel, no click) for pointer and touch, the keyboard focus loss for the keyboard.
    fn end_device(&mut self, device: Device) {
        match device {
            Device::Pointer => {
                self.seat.pointer_left();
                self.reset_source(Source::Pointer);
            }
            Device::Keyboard => {
                self.keyboard_focus_lost(None);
                self.text_input.detach();
            }
            Device::Touch => {
                self.seat.primary = None;
                self.reset_source(Source::Touch);
            }
        }
    }

    /// The keyboard focus is gone: `surface` was left, or (none) the keyboard itself went away.
    fn keyboard_focus_lost(&mut self, surface: Option<&WlSurface>) {
        self.seat.keyboard_left();
        // the keyboard went to another window: the user turned to it, and the panel's own menu closes (it holds no grab: a grab
        // would end at the first touch of the on-screen keyboard, see `wifi_popup.rs`)
        self.menu_keyboard_left(surface);
    }
}

impl PointerHandler for App {
    /// The glove cursor covers the whole panel; its enter serial sets the seat-owned cursor surface.
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let src = Source::Pointer;
            let pos = e.position;
            match e.kind {
                PointerEventKind::Enter { serial } => {
                    self.pointer_cursor(&e.surface, serial);
                    self.deliver(&e.surface, src, Ev::Enter(pos));
                }
                PointerEventKind::Leave { .. } => {
                    self.seat.pointer_left();
                    if let Some(state) = self.seat.pointer.as_mut() {
                        state.entered = None;
                    }
                    self.deliver(&e.surface, src, Ev::Leave);
                }
                PointerEventKind::Motion { .. } => self.deliver(&e.surface, src, Ev::Motion(pos)),
                PointerEventKind::Press { button, .. } | PointerEventKind::Release { button, .. } => {
                    let down = matches!(e.kind, PointerEventKind::Press { .. });
                    if let PointerEventKind::Press { serial, .. } = e.kind {
                        self.seat.pressed(serial);
                        self.tray_serial(serial);
                    }
                    if let Some(button) = Button::from_pointer(button) {
                        self.deliver(&e.surface, src, Ev::Button { button, down, pos });
                    }
                }
                PointerEventKind::Axis { horizontal, vertical, .. } => {
                    let steps = wheel_steps(vertical.value120, vertical.discrete, vertical.absolute);
                    if steps != 0.0 {
                        self.deliver(&e.surface, src, Ev::Wheel { steps, pos });
                    }
                    // the same sign rule as the vertical axis (Qt flips both wayland axes); the vertical event goes first, as in `StatusNotifierItem.qml:77-85`
                    let steps = wheel_steps(horizontal.value120, horizontal.discrete, horizontal.absolute);
                    if steps != 0.0 {
                        self.deliver(&e.surface, src, Ev::WheelX { steps, pos });
                    }
                }
            }
        }
    }
}

impl App {
    /// A held key again: it moves and types; what acts once per press (a button, a switch, closing) does not run on.
    fn key_held(&mut self, event: KeyEvent) {
        // a keyboard that went away with a key down sends no leave: its repeats go nowhere
        if !self.seat.keyboard_focused || matches!(event.keysym, Keysym::Return | Keysym::KP_Enter | Keysym::Escape | Keysym::space) {
            return;
        }
        if self.own_menus.is_open() { self.own_menu_key(event); } else { self.wifi_key(event); }
    }
}

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, surface: &WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        self.seat.keyboard_focused = true;
        self.menu_keyboard_came(surface);
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, surface: &WlSurface, _: u32) {
        self.keyboard_focus_lost(Some(surface));
    }

    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, serial: u32, event: KeyEvent) {
        self.seat.keyed(serial);
        self.tray_serial(serial);
        if self.own_menus.is_open() { self.own_menu_key(event); } else { self.wifi_key(event); }
    }

    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, event: KeyEvent) { self.key_held(event); }

    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}

    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, modifiers: Modifiers, _: RawModifiers, _: u32) {
        let changed = self.seat.set_modifiers(modifiers);
        if changed && !self.seat.keyboard_focused {
            crate::log::info("dock-modifiers", &[("ctrl", if self.seat.modifiers.ctrl { "true" } else { "false" }), ("shift", if self.seat.modifiers.shift { "true" } else { "false" })]);
        }
    }
}

impl App {
    /// Whether a finger held on `surface` means something there: on a bar and on the grid of the hidden tray icons, where the
    /// right button does (a held finger is that button, [`App::finger_held`]). Not on the windows that take no right button: there a
    /// finger that rests before it is lifted or dragged (a slow tap on a menu entry, a slider held before it is moved) stays the
    /// left press it began.
    fn takes_hold(&self, surface: &WlSurface) -> bool {
        self.panels.iter().any(|p| p.surface() == surface) || self.tray_owns_grid(surface)
    }

    /// Finger `nth` just came down on a surface that takes a hold: in [`HOLD_MS`] it is asked whether it rested. The timer names
    /// the finger and is not taken back when the finger goes: it then asks about a finger that is not the touch point any more.
    fn await_hold(&mut self, nth: u64) {
        let Some(handle) = self.loop_handle.clone() else { return };
        let timer = calloop::timer::Timer::from_duration(std::time::Duration::from_millis(HOLD_MS));
        if let Err(e) = handle.insert_source(timer, move |_, _, app: &mut App| {
            app.finger_held(nth);
            calloop::timer::TimeoutAction::Drop
        }) {
            crate::log::error("timer-failed", &[("timer", "touch-hold"), ("error", &e.to_string())]);
        }
    }

    /// A finger rested for [`HOLD_MS`]: it is the right button of touch. The left press it began ends without a click, the right
    /// button is pressed and released where the finger is, and what that opens (the menu of the panel, of an item, of a tray icon;
    /// the dock's list of an icon's windows, `dock_effects`) is there while the finger is still down. Lifting it then does nothing.
    fn finger_held(&mut self, nth: u64) {
        let Some((surface, pos)) = self.seat.finger_rested(nth) else { return };
        crate::log::info("touch", &[("state", "held"), ("x", &format!("{:.0}", pos.0)), ("y", &format!("{:.0}", pos.1))]);
        self.deliver(&surface, Source::Touch, Ev::Cancel);
        self.deliver(&surface, Source::Touch, Ev::Button { button: Button::Right, down: true, pos });
        self.deliver(&surface, Source::Touch, Ev::Button { button: Button::Right, down: false, pos });
    }
}

impl TouchHandler for App {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, serial: u32, _: u32, surface: WlSurface, id: i32, position: (f64, f64)) {
        self.seat.pressed(serial);
        self.tray_serial(serial);
        let (nth, before) = self.seat.finger_down(id, surface.clone(), position);
        if let Some(held) = before {
            // said in the journal: a finger that rests on the glass and a release that never came look the same from here
            crate::log::info("touch", &[("state", "replaced"), ("held", &held.id.to_string()), ("by", &id.to_string())]);
            self.deliver(&held.surface, Source::Touch, Ev::Cancel);
            self.deliver(&held.surface, Source::Touch, Ev::Leave);
        }
        self.deliver(&surface, Source::Touch, Ev::Motion(position));
        self.deliver(&surface, Source::Touch, Ev::Button { button: Button::Left, down: true, pos: position });
        if self.takes_hold(&surface) {
            self.await_hold(nth);
        }
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: u32, _: u32, id: i32) {
        if self.seat.primary.as_ref().is_none_or(|t| t.id != id) {
            return;
        }
        if let Some(t) = self.seat.primary.take() {
            // a finger that was held has had its say: lifting it is no click
            if !t.rest.held {
                self.deliver(&t.surface, Source::Touch, Ev::Button { button: Button::Left, down: false, pos: t.pos });
            }
            // A lifted finger is nowhere: unlike a pointer it does not stay over what it tapped. The surface hears that it
            // left, so no list, menu or row keeps a hover that no later event would take away.
            self.deliver(&t.surface, Source::Touch, Ev::Leave);
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: u32, id: i32, position: (f64, f64)) {
        let Some(t) = self.seat.primary.as_mut().filter(|t| t.id == id) else { return };
        t.pos = position;
        t.rest.moved_to(position);
        if t.rest.held {
            return;
        }
        let surface = t.surface.clone();
        self.deliver(&surface, Source::Touch, Ev::Motion(position));
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: i32, _: f64, _: f64) {}

    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: i32, _: f64) {}

    /// The compositor took the touch sequence (a gesture): the held press ends, no click.
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch) {
        if let Some(t) = self.seat.primary.take() {
            self.deliver(&t.surface, Source::Touch, Ev::Cancel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // parity: INP-001
    #[test]
    fn the_wheel_sign_is_qts_angle_delta_up_positive() {
        // wayland: scrolling up sends a negative value (value120 -120); Qt: angleDelta.y +120 -> steps +1 -> increase_volume
        assert_eq!(wheel_steps(-120, 0, -15.0), 1.0);
        assert_eq!(wheel_steps(120, 0, 15.0), -1.0);
        assert_eq!(wheel_steps(-60, 0, 0.0), 0.5, "a high-resolution wheel: half a step");
        assert_eq!(wheel_steps(0, -1, 0.0), 1.0, "pre-v8 discrete");
        assert_eq!(wheel_steps(0, 0, 0.0), 0.0, "stop event");
        assert_eq!(wheel_steps(0, 0, -15.0), 1.0, "continuous: 15 px = one step");
    }

    #[test]
    fn seat_devices_starts_without_pointer_or_touch_and_tracks_serial() {
        let mut seat = SeatDevices::default();
        assert!(!seat.has_pointer());
        assert!(!seat.has_touch());
        assert_eq!(seat.pointer_seat(), None);
        assert_eq!(seat.press_serial, 0, "initial press serial must be zero");
        seat.press_serial = 1234;
        assert_eq!(seat.press_serial, 1234);
    }

    #[test]
    fn key_press_updates_interaction_without_changing_popup_grab_serial() {
        let mut seat = SeatDevices::default();
        seat.pressed(1234);
        assert_eq!(seat.press_serial, 1234);
        assert_eq!(seat.interaction_serial, 1234);

        seat.keyed(1235);
        assert_eq!(seat.interaction_serial, 1235);
        assert_eq!(seat.press_serial, 1234);
    }

    #[test]
    fn click_modifiers_clear_when_pointer_or_keyboard_leaves() {
        let mut seat = SeatDevices::default();
        seat.modifiers.ctrl = true;
        assert!(seat.force_new(), "Control asks for a new window");
        seat.pointer_left();
        assert!(!seat.force_new(), "without the keyboard focus the pointer leave clears Control");
        seat.keyboard_focused = true;
        seat.modifiers.shift = true;
        assert!(seat.force_new(), "Shift asks for a new window");
        seat.keyboard_left();
        assert!(!seat.force_new(), "keyboard leave or capability loss clears Shift");
        seat.modifiers.ctrl = true;
        seat.pointer_left();
        assert!(!seat.force_new(), "the lost keyboard focus no longer holds the modifiers");
    }

    #[test]
    fn click_modifiers_stay_when_the_pointer_leaves_while_the_panel_has_the_keyboard() {
        let mut seat = SeatDevices { keyboard_focused: true, ..SeatDevices::default() };
        seat.set_modifiers(Modifiers { ctrl: true, ..Modifiers::default() });
        seat.pointer_left();
        seat.pointer_left();
        assert!(seat.force_new(), "Control held over the menu still counts on the bar");
    }

    #[test]
    fn modifiers_before_pointer_enter_remain_available_for_click() {
        let mut seat = SeatDevices::default();
        let mut modifiers = Modifiers { ctrl: true, ..Modifiers::default() };
        assert!(seat.pointer.is_none(), "modifier event arrives before pointer enter");
        assert!(seat.set_modifiers(modifiers));
        assert!(seat.force_new(), "the modifier is available without pointer focus");
        modifiers.shift = true;
        assert!(seat.set_modifiers(modifiers));
        assert!(!seat.set_modifiers(modifiers), "unchanged Ctrl/Shift produce no diagnostic line");
    }

    const ALL: Caps = Caps { pointer: true, keyboard: true, touch: true };

    #[test]
    fn a_lost_pointer_is_released_and_its_hover_ended() {
        let wanted = ALL.with(Device::Pointer, false);
        assert_eq!(plan(ALL, wanted), vec![Action::Release(Device::Pointer), Action::End(Device::Pointer)]);
    }

    #[test]
    fn a_finger_is_held_once_when_it_rested_and_never_after_it_wandered() {
        let mut rest = Rest::at((100.0, 20.0));
        rest.moved_to((104.0, 23.0));
        rest.moved_to((100.0 + HOLD_SLOP, 20.0));
        assert!(rest.hold(), "the trembling of a resting finger is within the slop");
        assert!(!rest.hold(), "one hold per finger");
        let mut dragged = Rest::at((100.0, 20.0));
        dragged.moved_to((100.0 + HOLD_SLOP + 0.5, 20.0));
        dragged.moved_to((100.0, 20.0));
        assert!(!dragged.hold(), "a finger that moved an icon and came back is not held");
        assert!(!dragged.held);
    }

    #[test]
    fn a_lost_touch_is_released_and_its_press_cancelled() {
        let wanted = ALL.with(Device::Touch, false);
        assert_eq!(plan(ALL, wanted), vec![Action::Release(Device::Touch), Action::End(Device::Touch)]);
    }

    #[test]
    fn a_lost_seat_releases_all_three_devices() {
        let actions = plan(ALL, Caps::default());
        assert_eq!(actions.len(), 6);
        for device in Device::ALL {
            assert!(actions.contains(&Action::Release(device)) && actions.contains(&Action::End(device)));
        }
    }

    #[test]
    fn a_returned_pointer_is_bound_again_and_nothing_is_ended() {
        let held = ALL.with(Device::Pointer, false);
        assert_eq!(plan(held, ALL), vec![Action::Bind(Device::Pointer)]);
    }

    #[test]
    fn a_repeated_event_does_nothing_twice() {
        assert!(plan(Caps::default(), Caps::default().with(Device::Touch, false)).is_empty());
        assert!(plan(ALL, ALL).is_empty());
    }
}
