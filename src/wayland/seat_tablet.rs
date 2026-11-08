//! `zwp_tablet_v2` (the pen), step 1.5. «Готовой поддержки для панели не нашёл, перенёс из winit»: the object tree (manager -> tablet seat
//! -> tablet / tool / pad -> pad group -> ring / strip / dial) and the tool event dispatch are ported from winit's
//! `winit-wayland/src/seat/tablet.rs` (`10-research/R3-src/snippets/winit_wp_tablet_input_v2.rs`, Apache-2.0 / MIT). What winit does
//! with the events (window events, tool kinds, pressure, tilt) is not needed by a panel and is dropped; what the panel does with
//! them is the frame logic of Qt's `QWaylandTabletToolV2` (`input.rs::ToolState`: one tablet event per `frame`, `down` = Left,
//! `BTN_STYLUS` = Middle, `BTN_STYLUS2` = Right), because the original panel is a Qt window.
//!
//! The manager is bound at version 1 (dial of version 2 is not used), so every child object of the tree is one the compositor creates.

use std::sync::atomic::{AtomicU32, Ordering};

use smithay_client_toolkit::dispatch2::Dispatch2;
use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle, WEnum, event_created_child};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_manager_v2::ZwpTabletManagerV2;
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_dial_v2::ZwpTabletPadDialV2;
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_group_v2::{self, ZwpTabletPadGroupV2};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2;
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2;
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_pad_v2::{self, ZwpTabletPadV2};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_seat_v2::{self, ZwpTabletSeatV2};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_tool_v2::{ButtonState, Event as ToolEvent, ZwpTabletToolV2};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_v2::ZwpTabletV2;

use super::app::{App, Plain};
use super::input::{Button, Source, ToolState};

/// One tool the compositor announced (a pen, an eraser, ...). Created lazily on its first event: the object itself is made by the
/// compositor inside `event_created_child`, which has no access to the application.
struct Tool {
    id: u32,
    proxy: ZwpTabletToolV2,
    state: ToolState<WlSurface>,
    /// the cursor shape device of this tool (`wp_cursor_shape_manager_v1.get_tablet_tool_v2`)
    shape: Option<WpCursorShapeDeviceV1>,
}

/// All tablet objects of the panel.
#[derive(Default)]
pub struct TabletDevices {
    seats: Vec<(WlSeat, ZwpTabletSeatV2)>,
    tools: Vec<Tool>,
}

impl TabletDevices {
    pub fn add_seat(&mut self, manager: &ZwpTabletManagerV2, seat: &WlSeat, qh: &QueueHandle<App>) {
        if self.seats.iter().any(|(s, _)| s == seat) {
            return;
        }
        self.seats.push((seat.clone(), manager.get_tablet_seat(seat, qh, TabletSeatData)));
    }

    pub fn remove_seat(&mut self, seat: &WlSeat) {
        self.seats.retain(|(s, _)| s != seat);
    }

    pub fn tools(&self) -> usize {
        self.tools.len()
    }

    fn tool(&mut self, id: u32, proxy: &ZwpTabletToolV2) -> &mut Tool {
        if let Some(i) = self.tools.iter().position(|t| t.id == id) {
            return &mut self.tools[i];
        }
        self.tools.push(Tool { id, proxy: proxy.clone(), state: ToolState::new(), shape: None });
        let last = self.tools.len() - 1;
        &mut self.tools[last]
    }
}

/// User data of the tablet seat.
pub struct TabletSeatData;

/// User data of a tool: a process-unique id (the state lives in the application).
pub struct ToolData {
    id: u32,
}

impl ToolData {
    fn fresh() -> ToolData {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        ToolData { id: NEXT.fetch_add(1, Ordering::Relaxed) }
    }
}

/// User data of a pad (it only has children to keep alive and ignore).
pub struct PadData;
/// User data of a pad group.
pub struct PadGroupData;

impl Dispatch2<ZwpTabletSeatV2, App> for TabletSeatData {
    event_created_child!(App, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, Plain),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ToolData::fresh()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, PadData)
    ]);

    fn event(&self, _: &mut App, _: &ZwpTabletSeatV2, _: zwp_tablet_seat_v2::Event, _: &Connection, _: &QueueHandle<App>) {}
}

impl Dispatch2<ZwpTabletPadV2, App> for PadData {
    event_created_child!(App, ZwpTabletPadV2, [
        zwp_tablet_pad_v2::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, PadGroupData),
    ]);

    fn event(&self, _: &mut App, _: &ZwpTabletPadV2, _: zwp_tablet_pad_v2::Event, _: &Connection, _: &QueueHandle<App>) {}
}

impl Dispatch2<ZwpTabletPadGroupV2, App> for PadGroupData {
    event_created_child!(App, ZwpTabletPadGroupV2, [
        zwp_tablet_pad_group_v2::EVT_RING_OPCODE => (ZwpTabletPadRingV2, Plain),
        zwp_tablet_pad_group_v2::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, Plain),
        zwp_tablet_pad_group_v2::EVT_DIAL_OPCODE => (ZwpTabletPadDialV2, Plain),
    ]);

    fn event(&self, _: &mut App, _: &ZwpTabletPadGroupV2, _: zwp_tablet_pad_group_v2::Event, _: &Connection, _: &QueueHandle<App>) {}
}

impl Dispatch2<ZwpTabletToolV2, App> for ToolData {
    fn event(&self, app: &mut App, tool: &ZwpTabletToolV2, event: ToolEvent, _: &Connection, qh: &QueueHandle<App>) {
        let cursor_manager = app.globals.cursor_shape.clone();
        let t = app.seat.tablet.tool(self.id, tool);
        match event {
            ToolEvent::ProximityIn { serial, surface, .. } => {
                t.state.pending.surface = Some(surface);
                // Qt sets the window's cursor on proximity-in (`updateCursor`): the same default arrow
                if t.shape.is_none() {
                    t.shape = cursor_manager.as_ref().map(|m| m.get_tablet_tool_v2(&t.proxy, qh, Plain));
                }
                if let Some(shape) = &t.shape {
                    shape.set_shape(serial, Shape::Default);
                }
            }
            ToolEvent::ProximityOut => t.state.pending.surface = None,
            ToolEvent::Down { serial } => {
                app.seat.press_serial = serial;
                app.tray.serial = serial;
                t.state.pending.down = true;
            }
            ToolEvent::Up => t.state.pending.down = false,
            ToolEvent::Motion { x, y } => t.state.pending.pos = (x, y),
            ToolEvent::Button { serial, button, state: WEnum::Value(state), .. } => {
                if state == ButtonState::Pressed {
                    app.seat.press_serial = serial;
                    app.tray.serial = serial;
                }
                if let Some(b) = Button::from_tablet(button) {
                    t.state.set_button(b, state == ButtonState::Pressed);
                }
            }
            ToolEvent::Frame { .. } => {
                for out in t.state.frame() {
                    app.deliver(&out.surface, Source::Pen, out.ev);
                }
            }
            ToolEvent::Removed => {
                if let Some(i) = app.seat.tablet.tools.iter().position(|x| x.id == self.id) {
                    let gone = app.seat.tablet.tools.remove(i);
                    if let Some(s) = gone.shape {
                        s.destroy();
                    }
                    gone.proxy.destroy();
                }
                // the tool is gone: whatever the pen held or hovered ends (no click)
                app.reset_source(Source::Pen);
            }
            _ => {}
        }
    }
}
