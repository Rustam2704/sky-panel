//! A drag of another program over the dock (`wl_data_device` of the panel's seat): the hovered slot's window comes to the front after
//! the stock delay, so the drop goes into it. Translated from the task manager's `DropArea` (`plasma-desktop` 6.8.2,
//! `applets/taskmanager/qml/MouseHandler.qml`): `onDragMove` restarts `activationTimer` (250 ms, one shot) when the item under the drag
//! changes and stops it over no item; `onExited` stops it; on fire a task that is not a launcher is activated (`requestActivate`).
//!
//! The drag is a pointer hover for the panel: its enter / motion / leave go through [`App::deliver`] as the pointer's events (the
//! compositor took the pointer focus away for the drag), so the slot is lit and hovered exactly as under the pointer and the hit test
//! is the pointer's.
//!
//! The rows of the open window list are the group dialog's `MouseHandler` (`isGroupDialog`: `itemAt`): the row under the drag arms the
//! same timer, and on fire that row's window is activated (`requestActivate`). A group parent slot does not activate on fire: stock opens
//! the group dialog there (`createGroupDialog`); our list already opens under the drag as under the pointer.
//!
//! The drop (`onDropped` → `urlsDropped` → `main.qml:403-418`): only a `text/uri-list` offer over a slot with an application is taken
//! (action copy); every other offer, the list's rows and the gaps are refused (no mime type, no action). The URLs are read from the
//! offer's pipe on the loop and go to [`App::dock_open_urls`]: all of them application desktop files → launchers; else the slot's
//! application is started with them (`requestOpenUrls` for a launcher, a single task and a group alike).
//!
//! The one owner of the hover is [`DockDnd`]: the slot under the drag ([`DragHover`]) and the one calloop timer armed for it, armed when
//! the drag reaches a slot, re-armed on another slot, removed on leave, drop and the seat's end. On fire the decision is the left click's
//! ([`click_slot`]) restricted to its activation: a slot whose window is already in front, a launcher, a startup row and the Telegram
//! indicator without a window do nothing.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::time::Duration;

use calloop::generic::{Generic, NoIoDrop};
use calloop::{Interest, Mode, PostAction, Readiness, RegistrationToken};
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

/// What is under the drag: a dock slot (the panel by id, the key of its mouse area, which names a place, and the row that is there now)
/// or a row of the open window list (its window).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell {
    Slot { panel: u32, area_key: String, slot: Option<Key> },
    Row { uuid: String },
}

/// The mime type of a URL list (`event.hasUrls`).
pub const URI_LIST: &str = "text/uri-list";

/// `onEntered` / `onDropped`: an offer of the task manager's own buttons or of a plasmoid is refused; one with URLs is taken.
pub fn offers_urls(mimes: &[String]) -> bool {
    let has = |m: &str| mimes.iter().any(|x| x == m);
    has(URI_LIST) && !has("text/x-plasmoidservicename") && !has("application/x-orgkdeplasmataskmanager_taskbuttonitem")
}

/// The application URL a drop on `slot` opens the URLs with (`requestOpenUrls(hoveredItem)`): the slot's `appData` URL for a launcher,
/// a window and a group; nothing for a startup row (its model opens nothing), a gone slot or a slot without one.
pub fn drop_app(rows: &[TopRow], slot: Option<&Key>) -> Option<String> {
    let row = rows.iter().find(|r| Some(&r.key) == slot)?;
    (!row.is_startup && !row.launcher_url.is_empty()).then(|| row.launcher_url.clone())
}

/// A `text/uri-list` body (RFC 2483): one URL per line, CRLF or LF, `#` lines are comments.
pub fn parse_uri_list(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes).lines().map(|l| l.trim_end_matches('\r').trim()).filter(|l| !l.is_empty() && !l.starts_with('#')).map(str::to_string).collect()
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
    // `if (hoveredItem.model.IsGroupParent) createGroupDialog(..)`: a group is not activated, its list is shown
    if row.is_group_parent {
        return None;
    }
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
    /// the surface the drag is over (a panel's, a dock list's, a tray popup's) and where on it
    at: Option<(WlSurface, (f64, f64))>,
    hover: DragHover,
    timer: Option<RegistrationToken>,
    /// what the current offer was last answered: `Some(application URL)` = taken as `text/uri-list` / copy
    taken: Option<Option<String>>,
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
        self.dnd.at = Some((surface, pos));
        self.dnd_follow();
    }

    /// What the drag is over now: after its own motion, and after the slots or the rows moved under a drag that rests (a window opened or
    /// closed), when the drop and the timer are the new one's.
    pub(crate) fn dnd_follow(&mut self) {
        let Some((surface, pos)) = self.dnd.at.clone() else { return };
        let cell = self.dnd_cell(&surface, pos);
        self.dnd_answer(cell.as_ref());
        let arm = self.dnd.hover.over(cell);
        self.dnd_arm(arm);
    }

    /// Answer the offer for the cell under the drag: `text/uri-list` with action copy over a slot that has an application, else
    /// nothing. Sent again only when the answer changes.
    fn dnd_answer(&mut self, cell: Option<&Cell>) {
        let Some(offer) = self.dnd_offer() else { return };
        let urls = offer.with_mime_types(offers_urls);
        let want = match cell {
            Some(Cell::Slot { panel, area_key, .. }) if urls => self.dnd_slot(*panel, area_key).and_then(|(_, target, slot)| drop_app(self.dock.rows_of(&target), slot.as_ref())),
            _ => None,
        };
        if self.dnd.taken.as_ref() == Some(&want) {
            return;
        }
        if want.is_some() {
            offer.accept_mime_type(offer.serial, Some(URI_LIST.to_string()));
            offer.set_actions(DndAction::Copy, DndAction::Copy);
        } else {
            offer.accept_mime_type(offer.serial, None);
            offer.set_actions(DndAction::empty(), DndAction::empty());
        }
        self.dnd.taken = Some(want);
    }

    /// The panel index, dock target and slot of a slot cell, if it is still there.
    fn dnd_slot(&self, panel: u32, area_key: &str) -> Option<(usize, crate::items::dock_click::TargetId, Option<Key>)> {
        let at = self.panels.iter().position(|p| p.id == panel)?;
        let area = self.panels[at].areas().iter().position(|a| a.key == area_key)?;
        let (target, occupant) = self.dock_area(at, area)?;
        Some((at, target, occupant.into_row()))
    }

    /// The dock slot of a panel under `pos`: the pointer's hit test (`HitTable::at`: the last area containing the point) and the dock's
    /// own areas (`dock_area`: dock slots, the Telegram indicator, an application indicator).
    fn dnd_cell(&self, surface: &WlSurface, pos: (f64, f64)) -> Option<Cell> {
        if let Some(uuid) = self.dock_list_row_under(surface, pos) {
            return Some(Cell::Row { uuid });
        }
        let at = self.panels.iter().position(|p| p.surface() == surface)?;
        let panel = &self.panels[at];
        let area = panel.areas().iter().rposition(|a| a.contains(pos))?;
        let (_, occupant) = self.dock_area(at, area)?;
        Some(Cell::Slot { panel: panel.id, area_key: panel.areas()[area].key.clone(), slot: occupant.into_row() })
    }

    /// The drag left, dropped, or its device is gone: the hover ends where it was and the timer goes.
    fn dnd_end(&mut self) {
        if let Some((surface, _)) = self.dnd.at.take() {
            self.deliver(&surface, Source::Pointer, Ev::Leave);
        }
        let arm = self.dnd.hover.end();
        self.dnd_arm(arm);
        self.dnd.taken = None;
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
        let (panel, area_key) = match cell {
            Cell::Row { uuid } => {
                let done = self.dock_list_drag_activate(&uuid);
                log::info("dock-drag-hover", &[("row", &uuid), ("activate", &done.to_string())]);
                return;
            }
            Cell::Slot { panel, area_key, .. } => (panel, area_key),
        };
        let Some((at, target, slot)) = self.dnd_slot(panel, &area_key) else { return };
        let ids = self.dock_ids();
        let request = drag_activation(self.dock.rows_of(&target), &ids, slot.as_ref());
        log::info("dock-drag-hover", &[("area", &area_key), ("slot", slot.as_deref().unwrap_or("")), ("activate", &request.is_some().to_string())]);
        if let Some(r) = request {
            self.dock_request(at, r);
        }
    }

    /// The drop on a slot that took the offer: the URL list is read from the offer's pipe on the loop (one `read` per readiness, so the
    /// loop never waits on the source), then the offer is finished and the URLs go to [`App::dock_open_urls`] with the drop's input event:
    /// the offer's `enter` serial on `seat` and the panel surface it entered. That serial is newer than the press that began the drag in
    /// the other window (KWin's last interaction serial; the release of the drop sets none), so KWin grants the launch's token for it.
    fn dnd_drop(&mut self, offer: DragOffer, seat: wl_seat::WlSeat, app_url: String) {
        let drop = ((offer.serial, seat), offer.surface.clone());
        let pipe = match offer.receive(URI_LIST.to_string()) {
            Ok(p) => p,
            Err(e) => {
                log::warn("dock-drop-failed", &[("error", &e.to_string())]);
                offer.destroy();
                return;
            }
        };
        let Some(handle) = self.loop_handle.as_ref() else { return };
        let mut buf = Vec::new();
        let read = move |_: Readiness, f: &mut NoIoDrop<File>, app: &mut App| {
            let mut chunk = [0u8; 4096];
            let mut file: &File = f;
            match file.read(&mut chunk) {
                Ok(0) => {
                    offer.finish();
                    offer.destroy();
                    let urls = parse_uri_list(&buf);
                    log::info("dock-drop", &[("app", &app_url), ("urls", &urls.len().to_string())]);
                    app.dock_open_urls(&app_url, &urls, drop.clone());
                    Ok(PostAction::Remove)
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    Ok(PostAction::Continue)
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(PostAction::Continue),
                Err(e) => {
                    log::warn("dock-drop-failed", &[("error", &e.to_string())]);
                    offer.destroy();
                    Ok(PostAction::Remove)
                }
            }
        };
        if let Err(e) = handle.insert_source(Generic::new(File::from(OwnedFd::from(pipe)), Interest::READ, Mode::Level), read) {
            log::warn("dock-drop-failed", &[("error", &e.error.to_string())]);
        }
    }
}

impl DataDeviceHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64, surface: &WlSurface) {
        // a new offer: answered afresh for the cell under it (`dnd_answer`)
        self.dnd.taken = None;
        self.dnd_at(surface.clone(), (x, y), Ev::Enter((x, y)));
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.dnd_end();
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        let Some((surface, _)) = self.dnd.at.clone() else { return };
        self.dnd_at(surface, (x, y), Ev::Motion((x, y)));
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let taken = self.dnd.taken.clone().flatten();
        let offer = self.dnd_offer();
        let seat = self.dnd.device.as_ref().map(|(_, s)| s.clone());
        self.dnd_end();
        if let (Some(app_url), Some(offer), Some(seat)) = (taken, offer, seat) {
            self.dnd_drop(offer, seat, app_url);
        }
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
        Some(Cell::Slot { panel: 1, area_key: format!("dock-{n}"), slot: Some(format!("w:{n}")) })
    }

    #[test]
    fn another_row_in_the_same_place_is_another_cell() {
        let mut h = DragHover::default();
        h.over(cell(1));
        // a window opened to the left: the same place of the panel holds the row that stood before it
        let shifted = Some(Cell::Slot { panel: 1, area_key: "dock-1".into(), slot: Some("w:0".into()) });
        assert_eq!(h.over(shifted.clone()), Arm::Start);
        assert_eq!(h.cell(), shifted.as_ref());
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
    fn a_row_of_the_list_is_its_own_cell() {
        let mut h = DragHover::default();
        assert_eq!(h.over(cell(1)), Arm::Start);
        let row = |u: &str| Some(Cell::Row { uuid: u.into() });
        assert_eq!(h.over(row("{a}")), Arm::Start, "from the slot onto a row of its list: the full delay again");
        assert_eq!(h.over(row("{a}")), Arm::Keep);
        assert_eq!(h.over(row("{b}")), Arm::Start, "another row restarts the delay");
        assert_eq!(h.cell(), row("{b}").as_ref());
    }

    #[test]
    fn a_group_is_not_activated_its_list_is_shown() {
        let group = TopRow { key: "g:1".into(), is_group_parent: true, child_count: 2, ..win(0, "kitty", false, false) };
        assert_eq!(drag_activation(&[group], &[], Some(&"g:1".into())), None);
    }

    #[test]
    fn only_a_url_list_is_taken_and_never_the_task_managers_own_drags() {
        let m = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(offers_urls(&m(&["text/uri-list", "text/plain"])));
        assert!(!offers_urls(&m(&["text/plain", "text/html"])));
        assert!(!offers_urls(&m(&["text/uri-list", "text/x-plasmoidservicename"])));
        assert!(!offers_urls(&m(&["text/uri-list", "application/x-orgkdeplasmataskmanager_taskbuttonitem"])));
    }

    #[test]
    fn a_launcher_a_window_and_a_group_open_with_their_application_a_startup_does_not() {
        let launcher = TopRow { key: "l:0".into(), is_window: false, is_launcher: true, ..win(0, "kitty", false, false) };
        let window = win(1, "telegram", false, false);
        let group = TopRow { key: "g:2".into(), is_group_parent: true, ..win(2, "firefox", true, false) };
        let startup = TopRow { key: "s:3".into(), is_window: false, is_startup: true, ..win(3, "gimp", false, false) };
        let bare = TopRow { key: "w:4".into(), launcher_url: String::new(), ..win(4, "xterm", false, false) };
        let rows = vec![launcher, window, group, startup, bare];
        assert_eq!(drop_app(&rows, Some(&"l:0".into())).as_deref(), Some("applications:kitty.desktop"));
        assert_eq!(drop_app(&rows, Some(&"w:1".into())).as_deref(), Some("applications:telegram.desktop"));
        assert_eq!(drop_app(&rows, Some(&"g:2".into())).as_deref(), Some("applications:firefox.desktop"));
        assert_eq!(drop_app(&rows, Some(&"s:3".into())), None);
        assert_eq!(drop_app(&rows, Some(&"w:4".into())), None, "a window without an application URL");
        assert_eq!(drop_app(&rows, None), None);
    }

    #[test]
    fn a_uri_list_is_split_on_lines_and_comments_dropped() {
        assert_eq!(parse_uri_list(b"# from dolphin\r\nfile:///a/b%20c.txt\r\nfile:///d\n\n"), vec!["file:///a/b%20c.txt".to_string(), "file:///d".to_string()]);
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
