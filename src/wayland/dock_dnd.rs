//! A drag of another program over the dock (`wl_data_device` of the panel's seat): the hovered slot's window comes to the front after
//! the stock delay, so the drop goes into it. Translated from the task manager's `DropArea` (`plasma-desktop` 6.8.2,
//! `applets/taskmanager/qml/MouseHandler.qml`): `onDragMove` restarts `activationTimer` (250 ms, one shot) when the item under the drag
//! changes and stops it over no item; `onExited` stops it; on fire a task that is not a launcher is activated (`requestActivate`).
//!
//! The drag is a pointer hover for the panel: its enter / motion / leave go through [`App::deliver`] as the pointer's events (the
//! compositor took the pointer focus away for the drag), so the slot is lit and hovered exactly as under the pointer and the hit test
//! is the pointer's. The dock never takes the drop: every offer is refused (no mime type, no action).
//!
//! The one owner of the hover is [`DockDnd`]: the slot under the drag ([`DragHover`]) and the one calloop timer armed for it, armed when
//! the drag reaches a slot, re-armed on another slot, removed on leave, drop and the seat's end. On fire the decision is the left click's
//! ([`click_slot`]) restricted to its activation: a slot whose window is already in front, a launcher, a startup row and the Telegram
//! indicator without a window do nothing.

use std::time::Duration;

use calloop::RegistrationToken;
use calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::{wl_seat, wl_surface::WlSurface};
use wayland_client::{Connection, Proxy, QueueHandle};

use super::app::App;
use super::input::{Ev, Source};
use crate::data::tasks::{Key, TopRow};
use crate::items::dock::windows_of;
use crate::items::dock_click::{click_slot, Request};
use crate::log;

/// `activationTimer.interval` (`MouseHandler.qml:151`).
pub const ACTIVATION_DELAY: Duration = Duration::from_millis(250);

/// A dock slot under the drag: the panel (by id) and the key of its mouse area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub panel: u32,
    pub area_key: String,
}

/// What the hover asks of its timer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arm {
    /// (Re)start it: the drag reached a slot.
    Start,
    /// Remove it: the drag is over no slot.
    Stop,
    /// The same slot: leave the timer as it is (a timer that fired stays fired).
    Keep,
}

/// `hoveredItem` of the `DropArea`.
#[derive(Debug, Default)]
pub struct DragHover {
    cell: Option<Cell>,
}

impl DragHover {
    /// `onDragMove`: the item under the drag is `cell` (`None`: no dock slot there).
    pub fn over(&mut self, cell: Option<Cell>) -> Arm {
        if cell == self.cell {
            return Arm::Keep;
        }
        self.cell = cell;
        if self.cell.is_some() { Arm::Start } else { Arm::Stop }
    }

    /// `onExited`, the drop, the device gone.
    pub fn end(&mut self) -> Arm {
        self.cell = None;
        Arm::Stop
    }

    /// The slot the timer was armed for, when it fires.
    pub fn cell(&self) -> Option<&Cell> {
        self.cell.as_ref()
    }
}

/// `activationTimer.onTriggered` for a slot: the left click's decision ([`click_slot`]) when it brings a window to the front that is
/// not in front yet; nothing for a launcher, a startup row, a gone slot, the Telegram indicator without a window (`slot` = `None`), or
/// a slot one of whose windows is already active (the click would minimise it or cycle to another one of the same program).
pub fn drag_activation(rows: &[TopRow], desktop_ids: &[String], slot: Option<&Key>) -> Option<Request> {
    let key = slot?;
    let row = rows.iter().find(|r| &r.key == key)?;
    if windows_of(rows, row.index, Some(row.index), desktop_ids).iter().any(|w| w.active) {
        return None;
    }
    let mut selected = None;
    match click_slot(rows, desktop_ids, &mut selected, Some(key), false, false)? {
        r @ Request::Activate { .. } => Some(r),
        _ => None,
    }
}

/// The panel's data device and the drag hover it feeds.
#[derive(Debug, Default)]
pub struct DockDnd {
    manager: Option<DataDeviceManagerState>,
    device: Option<(DataDevice, wl_seat::WlSeat)>,
    /// the surface the drag is over (a panel's, a dock list's, a tray popup's)
    surface: Option<WlSurface>,
    hover: DragHover,
    timer: Option<RegistrationToken>,
}

impl DockDnd {
    pub fn new(manager: Option<DataDeviceManagerState>) -> DockDnd {
        if manager.is_none() {
            log::warn("dock-dnd-unavailable", &[("reason", "no wl_data_device_manager")]);
        }
        DockDnd { manager, ..DockDnd::default() }
    }
}

impl App {
    /// The seat's data device (the first seat only, like the pointer; idempotent).
    pub(crate) fn dnd_attach(&mut self, qh: &QueueHandle<App>, seat: &wl_seat::WlSeat) {
        if self.dnd.device.is_some() {
            return;
        }
        if let Some(m) = &self.dnd.manager {
            self.dnd.device = Some((m.get_data_device(qh, seat), seat.clone()));
        }
    }

    /// The seat went away: its drag ends here and its data device is released.
    pub(crate) fn dnd_detach(&mut self, seat: &wl_seat::WlSeat) {
        if self.dnd.device.as_ref().is_none_or(|(_, s)| s != seat) {
            return;
        }
        self.dnd_end();
        if let Some((device, _)) = self.dnd.device.take()
            && device.inner().version() >= 2
        {
            device.inner().release();
        }
    }

    fn dnd_offer(&self) -> Option<DragOffer> {
        self.dnd.device.as_ref().and_then(|(d, _)| d.data().drag_offer())
    }

    /// The drag is at `pos` over `surface`: the hover goes to the surface as the pointer's, and the slot under it (if any) arms the timer.
    fn dnd_at(&mut self, surface: WlSurface, pos: (f64, f64), ev: Ev) {
        self.deliver(&surface, Source::Pointer, ev);
        let cell = self.dnd_cell(&surface, pos);
        self.dnd.surface = Some(surface);
        let arm = self.dnd.hover.over(cell);
        self.dnd_arm(arm);
    }

    /// The dock slot of a panel under `pos`: the pointer's hit test (`HitTable::at`: the last area containing the point) and the dock's
    /// own areas (`dock_area`: dock slots, the Telegram indicator, an application indicator).
    fn dnd_cell(&self, surface: &WlSurface, pos: (f64, f64)) -> Option<Cell> {
        let at = self.panels.iter().position(|p| p.surface() == surface)?;
        let panel = &self.panels[at];
        let area = panel.areas().iter().rposition(|a| a.contains(pos))?;
        self.dock_area(at, area)?;
        Some(Cell { panel: panel.id, area_key: panel.areas()[area].key.clone() })
    }

    /// The drag left, dropped, or its device is gone: the hover ends where it was and the timer goes.
    fn dnd_end(&mut self) {
        if let Some(surface) = self.dnd.surface.take() {
            self.deliver(&surface, Source::Pointer, Ev::Leave);
        }
        let arm = self.dnd.hover.end();
        self.dnd_arm(arm);
    }

    fn dnd_arm(&mut self, arm: Arm) {
        if arm == Arm::Keep {
            return;
        }
        if let (Some(token), Some(handle)) = (self.dnd.timer.take(), self.loop_handle.as_ref()) {
            handle.remove(token);
        }
        if arm == Arm::Stop {
            return;
        }
        let Some(handle) = self.loop_handle.as_ref() else { return };
        let fired = |_, _: &mut (), app: &mut App| {
            app.dnd.timer = None;
            app.dnd_fired();
            TimeoutAction::Drop
        };
        match handle.insert_source(Timer::from_duration(ACTIVATION_DELAY), fired) {
            Ok(token) => self.dnd.timer = Some(token),
            Err(e) => log::warn("dock-dnd-timer-failed", &[("error", &e.to_string())]),
        }
    }

    /// `activationTimer.onTriggered`: the slot under the drag is activated like the left click activates it.
    fn dnd_fired(&mut self) {
        let Some(cell) = self.dnd.hover.cell().cloned() else { return };
        let Some(at) = self.panels.iter().position(|p| p.id == cell.panel) else { return };
        let Some(area) = self.panels[at].areas().iter().position(|a| a.key == cell.area_key) else { return };
        let Some((target, slot)) = self.dock_area(at, area) else { return };
        let ids = self.dock_ids();
        let request = drag_activation(self.dock.rows_of(&target), &ids, slot.as_ref());
        log::info("dock-drag-hover", &[("area", &cell.area_key), ("slot", slot.as_deref().unwrap_or("")), ("activate", &request.is_some().to_string())]);
        if let Some(r) = request {
            self.dock_request(at, r);
        }
    }
}

impl DataDeviceHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64, surface: &WlSurface) {
        // the dock takes no drop: no mime type, no action (the source sees the drop refused here)
        if let Some(offer) = self.dnd_offer() {
            offer.accept_mime_type(offer.serial, None);
            offer.set_actions(DndAction::empty(), DndAction::empty());
        }
        self.dnd_at(surface.clone(), (x, y), Ev::Enter((x, y)));
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.dnd_end();
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        let Some(surface) = self.dnd.surface.clone() else { return };
        self.dnd_at(surface, (x, y), Ev::Motion((x, y)));
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.dnd_end();
    }
}

impl DataOfferHandler for App {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}

    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(n: usize) -> Option<Cell> {
        Some(Cell { panel: 1, area_key: format!("dock-{n}") })
    }

    #[test]
    fn entering_a_slot_arms_staying_keeps_and_another_slot_rearms() {
        let mut h = DragHover::default();
        assert_eq!(h.over(cell(1)), Arm::Start);
        // the motion over the same slot leaves the timer running (and a fired one fired)
        assert_eq!(h.over(cell(1)), Arm::Keep);
        assert_eq!(h.cell(), cell(1).as_ref());
        assert_eq!(h.over(cell(2)), Arm::Start, "another slot restarts the delay");
        assert_eq!(h.cell(), cell(2).as_ref());
    }

    #[test]
    fn no_slot_and_leave_stop_and_a_return_arms_again() {
        let mut h = DragHover::default();
        assert_eq!(h.over(None), Arm::Keep, "a drag over no slot from the start arms nothing");
        h.over(cell(1));
        assert_eq!(h.over(None), Arm::Stop, "the gap between slots stops the timer");
        assert_eq!(h.over(cell(1)), Arm::Start, "back on the slot: the full delay again");
        assert_eq!(h.end(), Arm::Stop);
        assert_eq!(h.cell(), None);
        assert_eq!(h.over(cell(1)), Arm::Start);
    }

    fn win(i: usize, app: &str, active: bool, minimized: bool) -> TopRow {
        TopRow {
            index: i,
            key: format!("w:{i}"),
            app_id: app.into(),
            app_name: app.into(),
            launcher_url: format!("applications:{app}.desktop"),
            is_window: true,
            is_launcher: false,
            is_startup: false,
            is_group_parent: false,
            demanding: false,
            active,
            minimized,
            title: format!("{app} {i}"),
            icon: None,
            desktops: Vec::new(),
            child_count: 0,
            children: Vec::new(),
            uuid: format!("{{{i}}}"),
            pinned: false,
        }
    }

    #[test]
    fn a_window_behind_or_minimised_is_activated_like_the_click_does() {
        let rows = vec![win(0, "telegram", false, false), win(1, "firefox", false, true)];
        assert_eq!(drag_activation(&rows, &[], Some(&"w:0".into())), Some(Request::Activate { uuid: "{0}".into() }));
        assert_eq!(drag_activation(&rows, &[], Some(&"w:1".into())), Some(Request::Activate { uuid: "{1}".into() }));
    }

    #[test]
    fn the_window_in_front_is_left_alone_not_minimised() {
        let rows = vec![win(0, "telegram", true, false)];
        assert_eq!(drag_activation(&rows, &[], Some(&"w:0".into())), None);
    }

    #[test]
    fn a_launcher_a_startup_a_gone_slot_and_no_slot_do_nothing() {
        let launcher = TopRow { key: "l:0".into(), is_window: false, is_launcher: true, uuid: String::new(), ..win(0, "kitty", false, false) };
        assert_eq!(drag_activation(std::slice::from_ref(&launcher), &[], Some(&"l:0".into())), None, "a pinned launcher does not start");
        let startup = TopRow { is_window: false, is_startup: true, ..win(0, "kitty", false, false) };
        assert_eq!(drag_activation(&[startup], &[], Some(&"w:0".into())), None);
        let rows = vec![win(0, "kitty", false, false)];
        assert_eq!(drag_activation(&rows, &[], Some(&"gone".into())), None);
        assert_eq!(drag_activation(&rows, &[], None), None, "the Telegram indicator without a window does not start Telegram");
    }
}
