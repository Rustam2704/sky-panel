//! Seat devices of the panel (step 1.5): `wl_pointer`, `wl_touch` and, in `seat_tablet.rs`, `zwp_tablet_tool_v2`. Each device turns its
//! protocol events into the [`Ev`]s of the input model (`input.rs`); nothing here decides what an event means.
//!
//! Devices come and go at runtime (the bench's fake input device appears per gesture, bench finding 2; a real 2-in-1 loses its
//! touchscreen in tablet mode changes): a capability that appears creates the device, one that goes releases it and ends that source's
//! hover and held button on every panel (explicit state reset, no click).

use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use wayland_client::protocol::{wl_pointer, wl_seat, wl_surface::WlSurface, wl_touch::WlTouch};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};

use super::app::{App, Plain};
use super::input::{Button, Ev, Source};
use super::seat_tablet::TabletDevices;

/// `angleDelta` units of one wheel step (Qt: 120).
const STEP: f64 = 120.0;
/// A continuous scroll (touchpad) in `angleDelta` units: Qt counts 15 px as one 120 step (`value * 8`). Not verified against
/// `qwaylandinputdevice.cpp` for the no-`value120` path (KWin 6.8 sends `axis_value120`).
const CONTINUOUS: f64 = 8.0;

struct PointerState {
    pointer: wl_pointer::WlPointer,
    shape: Option<WpCursorShapeDeviceV1>,
    seat: wl_seat::WlSeat,
}

/// The first touch point (Qt synthesises mouse events from it; other fingers are ignored while it is down).
struct TouchPoint {
    id: i32,
    surface: WlSurface,
    pos: (f64, f64),
}

/// All devices of the seat.
#[derive(Default)]
pub struct SeatDevices {
    pointer: Option<PointerState>,
    touch: Option<WlTouch>,
    primary: Option<TouchPoint>,
    pub tablet: TabletDevices,
    /// Step 2.5b: the serial of the last button press (the menu's `xdg_popup.grab` needs it)
    pub press_serial: u32,
}

impl SeatDevices {
    pub fn has_pointer(&self) -> bool {
        self.pointer.is_some()
    }

    pub fn has_touch(&self) -> bool {
        self.touch.is_some()
    }

    /// The seat of the pointer, for `xdg_popup.grab`.
    pub fn pointer_seat(&self) -> Option<&wl_seat::WlSeat> {
        self.pointer.as_ref().map(|p| &p.seat)
    }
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
        match capability {
            Capability::Pointer if self.seat.pointer.is_none() => {
                let Ok(pointer) = self.seat_state.get_pointer(qh, &seat) else { return };
                let shape = self.globals.cursor_shape.as_ref().map(|m| m.get_pointer(&pointer, qh, Plain));
                self.seat.pointer = Some(PointerState { pointer, shape, seat: seat.clone() });
            }
            Capability::Touch if self.seat.touch.is_none() => {
                if let Ok(touch) = self.seat_state.get_touch(qh, &seat) {
                    self.seat.touch = Some(touch);
                }
            }
            _ => {}
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, capability: Capability) {
        match capability {
            Capability::Pointer => {
                if let Some(p) = self.seat.pointer.take() {
                    if let Some(s) = p.shape {
                        s.destroy();
                    }
                    if p.pointer.version() >= 3 {
                        p.pointer.release();
                    }
                    self.reset_source(Source::Pointer);
                }
            }
            Capability::Touch => {
                if let Some(t) = self.seat.touch.take() {
                    if t.version() >= 3 {
                        t.release();
                    }
                    self.seat.primary = None;
                    self.reset_source(Source::Touch);
                }
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.seat.tablet.remove_seat(&seat);
    }
}

impl PointerHandler for App {
    /// Cursor shape: every point of the panel shows the default cursor (`set_shape(serial, 1)` over every item in the original's wire
    /// trace, oracle/probes/surface). Everything else is the input model's.
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let src = Source::Pointer;
            let pos = e.position;
            match e.kind {
                PointerEventKind::Enter { serial } => {
                    if let Some(PointerState { shape: Some(device), .. }) = &self.seat.pointer {
                        device.set_shape(serial, Shape::Default);
                    }
                    self.deliver(&e.surface, src, Ev::Enter(pos));
                }
                PointerEventKind::Leave { .. } => self.deliver(&e.surface, src, Ev::Leave),
                PointerEventKind::Motion { .. } => self.deliver(&e.surface, src, Ev::Motion(pos)),
                PointerEventKind::Press { button, .. } | PointerEventKind::Release { button, .. } => {
                    let down = matches!(e.kind, PointerEventKind::Press { .. });
                    if let PointerEventKind::Press { serial, .. } = e.kind {
                        self.seat.press_serial = serial;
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

impl TouchHandler for App {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, serial: u32, _: u32, surface: WlSurface, id: i32, position: (f64, f64)) {
        if self.seat.primary.is_some() {
            return;
        }
        self.seat.press_serial = serial;
        self.tray_serial(serial);
        self.seat.primary = Some(TouchPoint { id, surface: surface.clone(), pos: position });
        self.deliver(&surface, Source::Touch, Ev::Motion(position));
        self.deliver(&surface, Source::Touch, Ev::Button { button: Button::Left, down: true, pos: position });
    }

    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: u32, _: u32, id: i32) {
        if self.seat.primary.as_ref().is_none_or(|t| t.id != id) {
            return;
        }
        if let Some(t) = self.seat.primary.take() {
            self.deliver(&t.surface, Source::Touch, Ev::Button { button: Button::Left, down: false, pos: t.pos });
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlTouch, _: u32, id: i32, position: (f64, f64)) {
        let Some(t) = self.seat.primary.as_mut().filter(|t| t.id == id) else { return };
        t.pos = position;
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
}
