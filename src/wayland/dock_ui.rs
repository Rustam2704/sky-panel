//! The dock's interactions on the Wayland side (steps 3.3 and 3.4): what the effects of the input model (`input.rs`) of a dock slot or of the
//! Telegram indicator do, translated from `DockInteractions.qml` and the dock plasmoid's mouse area (`org.sky.panel.dock main.qml:173-204`).
//! The decisions are pure and live in `items/dock_click.rs` (clicks, menu entries), `items/dock_list.rs` (the window list's state machine) and
//! `items/dock_drag.rs` (reorder); this file executes them against the window model, the launcher store, processes and the compositor, and owns the
//! windows (`dock_win.rs`) and the timers.
//!
//! Where the QML objects are: one `DockInteractions` instance per panel's dock and one for the Telegram indicator -> [`TargetId`], each with a
//! [`ListModel`] (the instance's `selectedSlot`, `hoverSlot`, list state); the rows an instance reads are `DockHost::rows_of(target)`. The popup
//! windows exist once (a pointer is in one place): the list is shown for one target at a time.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::{LoopHandle, RegistrationToken};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;

use super::app::App;
use super::dock_win::{self, Env, ListLook, MenuLayout, Placement, Spec, Which, Win};
use super::drag::DragScroll;
use super::input::{Button, Effect, Ev, Source};
use super::surfaces::{ShadowSet, Ui};
use crate::data::sessionconfig::SessionConfig;
use crate::data::launchers::{self, State};
use crate::data::runapp;
use crate::dbus::telegram_toggle::{self, Toggled};
use crate::data::tasks::{Key, TopRow};
use crate::items::dock::{slot_states, DockColours, Settings, WinRef};
use crate::items::dock_click::{
    application_click, application_occupant, click_slot, kill_targets, menu_entries, menu_request, tray_item_of_launcher,
    MenuEntry, MenuId, Occupant, Request, TargetId,
};
use crate::items::dock_drag::{self, Drag, Motion};
use crate::items::dock_list::{self as list, Act, ListModel, HIDE_DELAY_MS, SHOW_DELAY_MS};
use crate::log;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TimerKind {
    Show,
    Hide,
}

/// The open list window and what the pointer does on it.
struct ListWin {
    target: TargetId,
    /// the id of the panel whose layer is the window's parent: the window goes with it (`dock_panel_gone`)
    panel: u32,
    win: Win,
    /// the dialog's position in global logical px
    global: (i32, i32),
    dpr: f64,
    /// the number of rows the window is as tall as: the list's, or more while the pointer rests where rows were ([`held_by_pointer`])
    rows: usize,
    pointer: Option<(f64, f64)>,
    /// the row and the part of it that is hovered (what the picture shows)
    hover: Option<(usize, list::Part)>,
    bar_hover: Option<usize>,
    bar_pressed: Option<usize>,
    /// a left press on the rows of a list that scrolls: dragged, it scrolls the rows and is no tap ([`DragScroll`])
    drag: Option<DragScroll>,
    /// a press on a row: its window (the rows may move before the button goes up), the part of the row that was pressed, and the
    /// button (`TapHandler`)
    pressed: Option<(String, list::Part, Button)>,
    /// a `frame` callback is outstanding
    frame_pending: bool,
    /// The window holds a grab, as a menu does: the compositor ends it for a press on another program (`popup_done`). The window of
    /// a list a finger asked for ([`ListModel::held`]); the pointer's list holds none.
    grabbed: bool,
}

/// The menu of a slot or of a row: entries, layout, the pointer.
struct MenuWin {
    target: TargetId,
    /// the id of the panel whose layer is the window's parent: the window goes with it (`dock_panel_gone`)
    panel: u32,
    /// the slot (the menu of a row: the list's anchor) and, for a row's menu, the uuid of the row's window
    slot: Key,
    row: Option<String>,
    entries: Vec<MenuEntry>,
    lay: MenuLayout,
    win: Win,
    dpr: f64,
    hover: Option<usize>,
    pressed: Option<usize>,
}

/// What the interactions remember between events (the properties of the QML root objects) and the windows they own.
pub struct DockUi {
    ui: Option<Ui>,
    accent: [u8; 3],
    handle: Option<LoopHandle<'static, App>>,
    start: Instant,
    lists: HashMap<TargetId, ListModel>,
    /// Output of the panel that requested a shared Telegram or application list.
    list_outputs: HashMap<TargetId, String>,
    timers: HashMap<(TargetId, TimerKind), RegistrationToken>,
    list: Option<ListWin>,
    /// `menu` (`Which::Menu`) and `windowMenu` (`Which::WindowMenu`)
    menu: Option<MenuWin>,
    wmenu: Option<MenuWin>,
    /// `menuAnchor` (the slot whose menu is open)
    menu_anchor: Option<(TargetId, Key)>,
    drag: Drag,
    drag_target: Option<TargetId>,
    /// The device that holds the icon: only its own end cancels the drag, not another device's.
    drag_source: Source,
    menu_shadow: Option<ShadowSet>,
    shadows_built: bool,
    generation: u32,
    /// the list's static picture (rows, hover, menu row at one dpr), reused across the drop animation's offsets; it belongs to the
    /// `Ui` that drew it and goes with it (`load`) and with the list window
    list_cache: Option<dock_win::ListCache>,
}

impl Default for DockUi {
    fn default() -> Self {
        DockUi {
            ui: None,
            accent: DockColours::from_theme("{}").light,
            handle: None,
            start: Instant::now(),
            lists: HashMap::new(),
            list_outputs: HashMap::new(),
            timers: HashMap::new(),
            list: None,
            menu: None,
            wmenu: None,
            menu_anchor: None,
            drag: Drag::default(),
            drag_target: None,
            drag_source: Source::Pointer,
            menu_shadow: None,
            shadows_built: false,
            generation: 0,
            list_cache: None,
        }
    }
}

impl DockUi {
    /// Fonts, frame and icons of the dock's windows (the same loader as the tooltip and the panel menu) and the accent (`@COLOUR_LIGHT@`).
    pub fn load(&mut self, env: &dyn Fn(&str) -> Option<String>, theme_text: &str, session: &SessionConfig) {
        self.ui = Ui::load(env, theme_text, session);
        self.list_cache = None;
        self.accent = DockColours::from_theme(theme_text).light;
        if self.ui.is_none() {
            log::warn("dock-ui-no-ui", &[("effect", "no hover list and no dock menu (font or theme not loadable)")]);
        }
    }

    pub fn set_loop(&mut self, handle: LoopHandle<'static, App>) {
        self.handle = Some(handle);
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    /// Is the list of `target` on screen? The window is the owner of this fact; the model gets it as `up` wherever it needs it.
    fn dock_list_up(&self, target: &TargetId) -> bool {
        self.list.as_ref().is_some_and(|l| &l.target == target)
    }

    /// Is a row's menu of `target` open (`windowMenuOpen`)? Again the window is the owner.
    fn dock_row_menu_open(&self, target: &TargetId) -> bool {
        self.wmenu.as_ref().is_some_and(|m| &m.target == target)
    }

    fn model(&mut self, target: &TargetId) -> &mut ListModel {
        self.lists.entry(target.clone()).or_default()
    }

    pub fn selected(&self, target: &TargetId) -> Option<Key> {
        self.lists.get(target).and_then(|m| m.selected.clone())
    }

    /// The slots that look lit because of what the interactions hold open (`listAnchor === slot && listVisible`, `menuAnchor === slot &&
    /// menuVisible`, `dragSlot === slot && dragMoved`): output -> row key. Telegram has no dock slot.
    pub fn open_map(&self) -> BTreeMap<String, Key> {
        let mut out = BTreeMap::new();
        let mut put = |target: &TargetId, key: &Key| {
            if let TargetId::Dock(output) = target {
                out.insert(output.clone(), key.clone());
            }
        };
        for (target, m) in &self.lists {
            if self.dock_list_up(target)
                && let Some(k) = &m.anchor
            {
                put(target, k);
            }
        }
        if let Some((t, k)) = &self.menu_anchor {
            put(t, k);
        }
        if let (Some(t), Some(k)) = (&self.drag_target, self.drag.dragged()) {
            put(t, k);
        }
        out
    }

    fn arm(&mut self, target: &TargetId, kind: TimerKind) {
        self.cancel(target, kind);
        let Some(handle) = &self.handle else { return };
        let ms = match kind {
            TimerKind::Show => SHOW_DELAY_MS,
            TimerKind::Hide => HIDE_DELAY_MS,
        };
        let who = target.clone();
        match handle.insert_source(Timer::from_duration(Duration::from_millis(u64::from(ms))), move |_, _, app: &mut App| {
            app.dock_timer(&who, kind);
            TimeoutAction::Drop
        }) {
            Ok(token) => {
                self.timers.insert((target.clone(), kind), token);
            }
            Err(e) => log::error("timer-failed", &[("timer", "dock-list"), ("error", &e.to_string())]),
        }
    }

    fn cancel(&mut self, target: &TargetId, kind: TimerKind) {
        if let (Some(token), Some(handle)) = (self.timers.remove(&(target.clone(), kind)), &self.handle) {
            handle.remove(token);
        }
    }

    fn next_generation(&mut self) -> u32 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }
}

/// What the list's picture is made of: the windows, the hovered row (and close button), the row a menu is open for, the drop offset.
type LookParts = (Vec<WinRef>, list::Viewport, Option<(usize, list::Part)>, Option<usize>, f64);

/// Panel geometry in global logical px.
struct Geo {
    window: dock_win::IRect4,
    screen: dock_win::IRect4,
    dpr: f64,
}

impl App {
    /// The dock's `Settings` of this scene (`itemScale` of the dock item).
    fn dock_settings(&self) -> Settings {
        Settings::for_items(self.inputs.items.iter().find(|i| i.kind == "dock").map_or(1.0, |i| i.scale), &self.inputs.items)
    }

    /// The rows of the shown slots of the dock of `output`, left to right (the hit areas' order; model index 0 is the rightmost slot).
    fn dock_shown_left_to_right(&self, output: &str) -> Vec<usize> {
        let rows = self.dock.rows_of(&TargetId::Dock(output.to_string()));
        let mut shown: Vec<usize> = slot_states(rows, &self.dock_settings()).iter().filter(|s| s.shown).map(|s| s.row).collect();
        shown.reverse();
        shown
    }

    /// A popup of the panel that holds a grab is open: a menu of the dock, of the tray or of an item.
    pub(crate) fn popup_grabbed(&self) -> bool {
        self.surfaces.menu_surface().is_some() || self.tray.is_open() || self.dock.ui.menu.is_some() || self.dock.ui.wmenu.is_some()
    }

    pub(crate) fn dock_ids(&self) -> Vec<String> {
        self.windows.as_ref().map(|c| c.model.desktops.ids().iter().map(|s| s.to_string()).collect()).unwrap_or_default()
    }

    fn dock_geo(&self, at: usize) -> Option<Geo> {
        let panel = self.panels.get(at)?;
        let placement = panel.placement()?;
        let info = self.output_state.info(&panel.output)?;
        let (x, y) = info.logical_position?;
        let (sw, sh) = info.logical_size?;
        Some(Geo { window: (x, y, placement.logical.0 as i32, placement.logical.1 as i32), screen: (x, y, sw, sh), dpr: f64::from(placement.scale120) / 120.0 })
    }

    /// The panel (index) and the rectangle of a slot's visual item in the panel's logical px: a cell of the dock, or the Telegram item.
    fn dock_slot_rect(&self, target: &TargetId, key: &Key) -> Option<(usize, crate::layout::Rect)> {
        match target {
            TargetId::Dock(output) => {
                let at = self.panels.iter().position(|p| p.output_name.as_deref() == Some(output))?;
                let area = self.panels[at].areas().iter().find(|a| a.kind == "dock-slot" && a.owner.as_ref() == Some(key))?;
                Some((at, area.rect))
            }
            TargetId::Telegram => {
                let preferred = self.dock.ui.list_outputs.get(target).and_then(|output| self.panels.iter().position(|p| p.output_name.as_deref() == Some(output)));
                let at = preferred.or_else(|| self.panels.iter().position(|p| p.areas().iter().any(|a| a.kind == "telegram")))?;
                self.panels[at].areas().iter().find(|a| a.kind == "telegram").map(|a| (at, a.slot))
            }
            TargetId::Application(id) => {
                let preferred = self.dock.ui.list_outputs.get(target).and_then(|output| self.panels.iter().position(|p| p.output_name.as_deref() == Some(output)));
                let at = preferred.or_else(|| (0..self.panels.len()).find(|&at| self.application_rect(at, id).is_some()))?;
                self.application_rect(at, id).map(|rect| (at, rect))
            }
        }
    }

    /// The rectangle of the indicator of the application `id` on panel `at`.
    fn application_rect(&self, at: usize, id: &str) -> Option<crate::layout::Rect> {
        let areas = self.panels.get(at)?.areas();
        areas.iter().find(|a| a.kind == "sni" && self.inputs.items.iter().any(|i| i.key == a.key && i.app.as_deref() == Some(id))).map(|a| a.slot)
    }

    /// An area of panel `at` as a `DockInteractions` instance and what stands behind it; `None` when the area is not one of theirs.
    pub(crate) fn dock_area(&self, at: usize, area: usize) -> Option<(TargetId, Occupant)> {
        let panel = self.panels.get(at)?;
        let a = panel.areas().get(area)?;
        match a.kind.as_str() {
            "telegram" => Some((TargetId::Telegram, self.dock.telegram_key().map_or(Occupant::Absent, Occupant::Row))),
            "sni" => {
                let item = self.inputs.items.iter().find(|i| i.key == a.key)?;
                let id = item.app.clone()?;
                let tray_item = item.sni_id.as_deref().and_then(|sni| self.tray.key_of(sni));
                let target = TargetId::Application(id.clone());
                let occupant = application_occupant(self.dock.rows_of(&target), &id, tray_item);
                Some((target, occupant))
            }
            "dock-slot" => {
                let output = panel.output_name.clone()?;
                Some((TargetId::Dock(output), Occupant::Row(a.owner.clone()?)))
            }
            _ => None,
        }
    }

    // ----------------------------------------------------------------------------------------------------- the input model's effects

    /// The effects of one input event of panel `at`: the ones on a dock slot or on the Telegram indicator are the `MouseArea` handlers of the
    /// QML (`onEntered`, `onExited`, `onPressed`, `onReleased`, `onClicked`); the raw event carries the pointer's motion for the drag.
    /// `src`: the device. An icon belongs to the device that pressed it: a mouse that moves beside a resting finger does not drag it.
    pub(crate) fn dock_effects(&mut self, at: usize, src: Source, effects: &[Effect], ev: Ev) {
        // `onPositionChanged` / `onReleased`: raw events, they do not depend on the area under the pointer
        if self.dock.ui.drag_source == src {
            match ev {
                Ev::Motion((x, _)) => {
                    let left_held = self.panels.get(at).is_some_and(|p| p.held(src, Button::Left));
                    self.dock_motion(at, x, left_held);
                }
                Ev::Button { button: Button::Left, down: false, .. } => self.dock_released(),
                _ => {}
            }
        }
        for e in effects {
            match e {
                Effect::Hover { area, enter, source } => {
                    let Some((target, occupant)) = self.dock_area(at, *area) else { continue };
                    let slot = occupant.into_row();
                    // a finger holding an icon lights it (`rehover`) but does not point at it: the window list is the pointer's
                    if *enter && *source == Source::Touch { continue; }
                    if *enter { self.dock_entered(at, &target, slot) } else { self.dock_left(&target, slot.as_ref()) }
                }
                Effect::Press { area, button: Button::Left, source } => {
                    if self.dock.ui.drag.active() && self.dock.ui.drag_source != *source { continue; }
                    // `onPressed` (left): `pressAt`, `dragSlot = slot`, `dragMoved = false`; only the dock's slots drag
                    if let Some((target, occupant)) = self.dock_area(at, *area) {
                        if let (TargetId::Dock(_), Some(slot), Ev::Button { pos, .. }) = (&target, occupant.into_row(), ev) {
                            let url = self.dock.rows_of(&target).iter().find(|r| r.key == slot).map_or_else(String::new, |r| r.launcher_url.clone());
                            self.dock.ui.drag.press(slot, url, pos.0);
                            self.dock.ui.drag_target = Some(target);
                            self.dock.ui.drag_source = *source;
                        } else {
                            self.dock.ui.drag.press_other();
                        }
                    }
                }
                // `onCanceled`: the original saves the order here, this takes it back, as nobody let go of the icon
                Effect::PressLost { button: Button::Left, source } if self.dock.ui.drag_source == *source => self.dock_cancel_drag(),
                Effect::Click { area, button, source } => {
                    let Some((target, occupant)) = self.dock_area(at, *area) else { continue };
                    // `onClicked`: the click that ends a drag does nothing
                    let dragged = self.dock.ui.drag_source == *source && self.dock.ui.drag.clicked(*button == Button::Left);
                    if dragged { continue; }
                    // the right button of touch is a held finger (`seat.rs`): on an icon with windows it asks for their list, which a
                    // finger cannot hover into view; on an icon without one, for what the right button opens
                    if *button == Button::Right && *source == Source::Touch && self.dock_hold(&target, &occupant) { continue; }
                    self.dock_click(at, &target, occupant, *button, self.seat.force_new());
                }
                _ => {}
            }
        }
    }

    /// A finger held on a slot of the dock: the list of its windows comes at once and stays ([`ListModel::hold`]). `false`: the slot
    /// lists nothing (a launcher, a program that is starting) or is not the dock's, and nothing was done.
    fn dock_hold(&mut self, target: &TargetId, occupant: &Occupant) -> bool {
        let (TargetId::Dock(_), Some(slot)) = (target, occupant.row().cloned()) else { return false };
        let rows: Vec<TopRow> = self.dock.rows_of(target).to_vec();
        let ids = self.dock_ids();
        // a list the pointer opened stands without a grab: a held one is another window, so that one goes first
        if self.dock.ui.list.as_ref().is_some_and(|l| l.target == *target && !l.grabbed) && self.dock_list_close(target) {
            self.dock_changed();
        }
        let now = self.dock.ui.now();
        let up = self.dock.ui.dock_list_up(target);
        let Some(acts) = self.dock.ui.model(target).hold(&rows, &ids, &slot, now, up, matches!(target, TargetId::Dock(_))) else { return false };
        log::info("dock-hold", &[("slot", &slot), ("windows", &self.dock.ui.model(target).wins.len().to_string())]);
        self.dock_apply(target, acts);
        true
    }

    /// A press on a panel: a list that a finger asked for ends, as the dock's menus do (`deliver`).
    pub(crate) fn dock_press_beside_list(&mut self) {
        let Some(target) = self.dock.ui.list.as_ref().map(|l| l.target.clone()) else { return };
        let now = self.dock.ui.now();
        let acts = self.dock.ui.model(&target).press_beside(now, true);
        self.dock_apply(&target, acts);
    }

    /// `onEntered: if (root.interaction && !root.dragSlot) root.interaction.enter(slot)`
    fn dock_entered(&mut self, at: usize, target: &TargetId, slot: Option<Key>) {
        if self.dock.ui.drag.active() { return; }
        if matches!(target, TargetId::Telegram | TargetId::Application(_))
            && let Some(output) = self.panels.get(at).and_then(|p| p.output_name.clone())
        {
            self.dock.ui.list_outputs.insert(target.clone(), output);
        }
        let acts = self.dock.ui.model(target).enter(slot);
        self.dock_apply(target, acts);
    }

    fn dock_left(&mut self, target: &TargetId, slot: Option<&Key>) {
        let acts = self.dock.ui.model(target).exit(slot);
        self.dock_apply(target, acts);
    }

    /// The slots moved under a pointer that rests: the row that was under it is left, the one that is there now is entered.
    pub(crate) fn dock_rehover(&mut self, panel: u32, m: &super::input::HoverMove) {
        let Some(at) = self.panels.iter().position(|p| p.id == panel) else { return };
        if let (Some(row), Some(output)) = (&m.left_owner, self.panels[at].output_name.clone()) {
            self.dock_left(&TargetId::Dock(output), Some(row));
        }
        // looked up after the leave: applying it may have replaced the table
        let entered = m.entered.as_deref().and_then(|id| self.panels[at].area_of(id));
        if m.source != Source::Touch
            && let Some((target @ TargetId::Dock(_), occupant)) = entered.and_then(|a| self.dock_area(at, a))
        {
            self.dock_entered(at, &target, occupant.into_row());
        }
        // a drag hovers as the pointer does
        if m.source == Source::Pointer { self.dnd_follow(); }
    }

    /// `click(slot, button, modifiers)` (`DockInteractions.qml:171-175`). The seat supplies only modifiers actually delivered by Wayland.
    fn dock_click(&mut self, at: usize, target: &TargetId, occupant: Occupant, button: Button, force_new: bool) {
        let slot = occupant.row().cloned();
        // `showTimer.stop(); hideList(true)`
        let now = self.dock.ui.now();
        let up = self.dock.ui.dock_list_up(target);
        let acts = self.dock.ui.model(target).click_began(now, up);
        self.dock_apply(target, acts);
        match button {
            // `else if (button === Qt.LeftButton) clickSlot(slot, modifiers & (Control | Shift))`
            Button::Left => {
                let rows: Vec<TopRow> = self.dock.rows_of(target).to_vec();
                let ids = self.dock_ids();
                let mut selected = self.dock.ui.selected(target);
                // a dock launcher whose application sits in the tray without a window: the click is a click on its tray item
                let in_tray = match target {
                    TargetId::Dock(_) => {
                        let items: Vec<_> = self.tray.live_items().collect();
                        tray_item_of_launcher(&rows, &ids, target, slot.as_ref(), force_new, &items, |pid| self.dock.program_of(pid))
                    }
                    _ => None,
                };
                let request = match (in_tray, target) {
                    (Some(request), _) => {
                        selected = slot.clone();
                        Some(request)
                    }
                    (None, TargetId::Application(id)) => {
                        application_click(&rows, &ids, &mut selected, id, &occupant, |file| self.dock.db().by_menu_id(file).is_some())
                    }
                    (None, _) => click_slot(&rows, &ids, &mut selected, slot.as_ref(), force_new, *target == TargetId::Telegram),
                };
                self.dock.ui.model(target).selected = selected;
                if let Some(r) = request {
                    self.dock_request(at, r);
                }
            }
            // `if (button === Qt.RightButton) openMenu(slot)`
            Button::Right => {
                if !matches!(target, TargetId::Application(_)) && let Some(slot) = slot {
                    self.dock_open_menu(target, &slot);
                }
            }
        }
    }

    // ----------------------------------------------------------------------------------------------------- requests

    /// Execute what an interaction asked for. `at`: the panel whose click it was (the activation token's surface).
    pub(crate) fn dock_request(&mut self, at: usize, request: Request) {
        match request {
            Request::Activate { uuid } => {
                log::info("dock-request", &[("action", "activate"), ("window", &uuid)]);
                if let Some(c) = self.windows.as_ref() {
                    c.activate(&uuid);
                }
            }
            Request::Minimize { uuid } => {
                log::info("dock-request", &[("action", "minimize"), ("window", &uuid)]);
                if let Some(c) = self.windows.as_ref() {
                    c.toggle_minimized(&uuid);
                }
            }
            Request::Close { uuids } => {
                log::info("dock-request", &[("action", "close"), ("windows", &uuids.join("|"))]);
                if let Some(c) = self.windows.as_ref() {
                    for u in &uuids {
                        c.close(u);
                    }
                }
            }
            Request::ForceClose { uuids } => {
                let Some(c) = self.windows.as_ref() else { return };
                let pid_of = |uuid: &String| c.model.window(uuid).map_or(0, |w| w.pid);
                let pids = kill_targets(uuids.iter().map(pid_of), std::process::id());
                let listed = pids.iter().map(u32::to_string).collect::<Vec<_>>().join("|");
                log::info("dock-request", &[("action", "force-close"), ("windows", &uuids.join("|")), ("processes", &listed)]);
                for pid in &pids {
                    let ended = i32::try_from(*pid).ok().and_then(rustix::process::Pid::from_raw).map(|pid| rustix::process::kill_process(pid, rustix::process::Signal::KILL));
                    if let Some(Err(error)) = ended {
                        log::warn("dock-force-close-failed", &[("process", &pid.to_string()), ("error", &error.to_string())]);
                    }
                }
                // a window whose process the compositor does not name, or one of the panel's own, can only be asked
                for u in uuids.iter().filter(|u| !pids.contains(&pid_of(u))) {
                    c.close(u);
                }
            }
            Request::NewInstance { url } => {
                log::info("dock-request", &[("action", "new-instance"), ("url", &url)]);
                self.dock_new_instance(at, &url);
            }
            Request::StartWithoutWindow => {
                // `run(root.bin + "/sky-telegram-toggle")` (indicator main.qml:119): the toggle is the panel's own code now
                // (dbus::telegram_toggle). Test seam (plan SMALL-P Q3): `SKY_TELEGRAM_TOGGLE` set = run that program instead, so the
                // bench never reaches a real KWin script or the owner's Telegram; its own transient unit like every process (P110)
                if let Some(program) = std::env::var("SKY_TELEGRAM_TOGGLE").ok().filter(|p| !p.is_empty()) {
                    log::info("dock-request", &[("action", "telegram-toggle"), ("program", &program)]);
                    if let Some(plan) = runapp::command(vec![program]) {
                        self.launch(at, plan);
                    }
                    return;
                }
                log::info("dock-request", &[("action", "telegram-toggle")]);
                let Some(tx) = self.telegram_toggle.clone() else {
                    log::warn("telegram-toggle-skipped", &[("reason", "no loop channel")]);
                    return;
                };
                if let Err(e) = telegram_toggle::spawn(Box::new(move |toggled| {
                    // the loop is gone only when the process is stopping
                    let _ = tx.send((at, toggled));
                })) {
                    log::error("telegram-toggle-failed", &[("error", &e.to_string())]);
                }
            }
            Request::TrayItem { item, from, slot } => {
                log::info("dock-request", &[("action", "tray-item"), ("key", &item)]);
                // an indicator is the one of the panel that was clicked: another screen may have its own
                let rect = match &from {
                    TargetId::Application(id) => self.application_rect(at, id),
                    TargetId::Dock(_) | TargetId::Telegram => slot.as_ref().and_then(|slot| self.dock_slot_rect(&from, slot)).map(|(_, rect)| rect),
                };
                let Some((panel_id, rect)) = self.panels.get(at).map(|p| p.id).zip(rect) else {
                    log::warn("dock-tray-item-unplaced", &[("key", &item), ("reason", "the clicked area is gone")]);
                    return;
                };
                // what a left click on the item's cell sends (activation token of the press, then `Activate`); the item may be one
                // of the never-shown ones (Zoom's is), so it is reached by its key, not through a cell
                if !self.tray_with_env(|tray, env| tray.activate_item(env, &item, panel_id, rect)) {
                    log::warn("dock-tray-item-gone", &[("key", &item)]);
                }
            }
            Request::Pin { url } => self.dock_launcher_write("pin", &url, true),
            Request::Unpin { url } => self.dock_launcher_write("unpin", &url, false),
        }
    }

    /// Show the requested pin or unpin immediately; the launcher worker reconciles the dock with the file after the write.
    pub(crate) fn dock_launcher_write(&mut self, op: &str, url: &str, add: bool) {
        let Some(handle) = self.sources.launchers.as_ref() else {
            log::warn("dock-launcher-write-skipped", &[("op", op), ("reason", "no launcher store")]);
            return;
        };
        let mut list = self.dock.launcher_list().to_vec();
        // one application is one launcher, whichever way its URL is written (a dropped `.desktop` file is stored as `file:`, its row
        // is `applications:`): what is stored already is found by what it stands for, and new entries get the resolved form
        let stored = list.iter().map(|text| launchers::Entry::parse(text).url).find(|have| crate::data::appdata::launcher_urls_match(self.dock.db(), have, url));
        let resolved = stored.unwrap_or_else(|| crate::data::appdata::resolved_launcher_url(self.dock.db(), url));
        let url = resolved.as_str();
        let changed = if add {
            launchers::add(&mut list, url, &[launchers::NULL_UUID], &[])
        } else {
            launchers::remove(&mut list, url, &[launchers::NULL_UUID], &[])
        };
        if add { handle.queue_pin(url) } else { handle.queue_unpin(url) };
        if changed {
            self.launchers_changed(&State::List(list));
        }
    }

    /// `runApp(appData)`: start the application of a launcher URL with the activation token of the last interaction
    /// (its serial and seat, plus the panel's surface), as KIO's `ApplicationLauncherJob` does.
    fn dock_new_instance(&mut self, at: usize, url: &str) {
        let Some(plan) = runapp::plan(self.dock.db(), url) else { return };
        self.launch(at, plan);
    }

    /// Launch a `runapp::Plan` with the activation token of the last interaction at panel `at`.
    /// The Telegram toggle's result (lines 69-72 of the original): `none` or no answer starts Telegram through the launch path (its own
    /// transient unit, an activation token for the panel `at` that was clicked); `shown` / `hid` were done by KWin.
    pub(crate) fn telegram_toggled(&mut self, at: usize, toggled: Toggled) {
        log::info("telegram-toggle", &[("state", toggled.log_text())]);
        if !telegram_toggle::needs_start(toggled) {
            return;
        }
        if let Some(plan) = runapp::command(vec![telegram_toggle::TELEGRAM.to_string()]) {
            self.launch(at, plan);
        }
    }

    pub(crate) fn launch(&mut self, at: usize, plan: runapp::Plan) {
        let surface = self.panels.get(at).map(|p| p.surface().clone());
        // The keyboard and pointer normally share a seat; prefer the device that supplied the last interaction.
        let serial = self.seat.interaction_seat().cloned().map(|seat| (self.seat.interaction_serial, seat));
        self.launch_from(serial, surface, plan);
    }

    /// Launch a `runapp::Plan` with the activation token of the input event `serial` (on its seat) that went to `surface`. KWin grants a
    /// token to a client that is not plasmashell only for a serial not older than the seat's last press or key
    /// (`XdgActivationV1Integration::requestToken`: `lastInteractionSerial() <= serial`), else it answers `not-granted-666` and the
    /// launched window stays behind (`Workspace::mayActivate`).
    pub(crate) fn launch_from(&mut self, serial: Option<(u32, WlSeat)>, surface: Option<WlSurface>, plan: runapp::Plan) {
        let app_id = plan.app_id.clone();
        match self.windows.as_mut() {
            Some(client) => client.launch_token(&self.qh, Some(&app_id), serial.as_ref().map(|(n, s)| (*n, s)), surface.as_ref(), Box::new(move |token| runapp::spawn(&plan, token.as_deref()))),
            None => runapp::spawn(&plan, None),
        }
    }

    // ----------------------------------------------------------------------------------------------------- the list: acts, timers, window

    /// Execute the acts of a list model.
    fn dock_apply(&mut self, target: &TargetId, acts: Vec<Act>) {
        let mut open_changed = false;
        for act in acts {
            match act {
                Act::ArmShow => self.dock.ui.arm(target, TimerKind::Show),
                Act::CancelShow => self.dock.ui.cancel(target, TimerKind::Show),
                Act::ArmHide => self.dock.ui.arm(target, TimerKind::Hide),
                Act::CancelHide => self.dock.ui.cancel(target, TimerKind::Hide),
                Act::Map => {
                    self.dock_list_map(target);
                    open_changed = true;
                }
                Act::Unmap => {
                    self.dock_list_close(target);
                    open_changed = true;
                }
                Act::Redraw => self.dock_list_draw(target),
                Act::Vanish => self.dock_list_vanish(target),
                Act::Resize => self.dock_list_resize(target),
                Act::Animate => self.dock_list_animate(target),
            }
        }
        if open_changed {
            self.dock_changed();
        }
    }

    /// A show or hide timer of the loop fired.
    pub(crate) fn dock_timer(&mut self, target: &TargetId, kind: TimerKind) {
        self.dock.ui.timers.remove(&(target.clone(), kind));
        let now = self.dock.ui.now();
        let rows: Vec<TopRow> = self.dock.rows_of(target).to_vec();
        let ids = self.dock_ids();
        let up = self.dock.ui.dock_list_up(target);
        let row_menu_open = self.dock.ui.dock_row_menu_open(target);
        let menu_open = self.dock.ui.menu.is_some() || self.dock.ui.wmenu.is_some();
        let acts = match kind {
            TimerKind::Show => self.dock.ui.model(target).show_fired(&rows, &ids, now, up, menu_open),
            TimerKind::Hide => self.dock.ui.model(target).hide_fired(now, up, row_menu_open),
        };
        self.dock_apply(target, acts);
    }

    /// `force_close` of the dock item: the rows of a window list have the button that ends the program.
    fn dock_force_close(&self) -> bool {
        self.inputs.items.iter().any(|i| i.kind == "dock" && i.force_close)
    }

    /// What the list looks like now.
    fn dock_list_look(&mut self, target: &TargetId) -> Option<LookParts> {
        let now = self.dock.ui.now();
        let m = self.dock.ui.lists.get(target)?;
        let hover = self.dock.ui.list.as_ref().and_then(|l| l.hover);
        let menu_row = self.dock.ui.wmenu.as_ref().filter(|w| &w.target == target).and_then(|w| w.row.as_ref()).and_then(|uuid| m.wins.iter().position(|w| w.uuid == *uuid));
        Some((m.wins.clone(), m.viewport, hover, menu_row, m.offset_at(now)))
    }

    fn dock_list_bar(&self, target: &TargetId) -> (Vec<MenuEntry>, bool) {
        let Some(m) = self.dock.ui.lists.get(target).filter(|m| m.held && m.viewport.bar_count > 0) else { return (Vec::new(), false) };
        let Some(row) = m.anchor.as_ref().and_then(|key| self.dock.rows_of(target).iter().find(|r| &r.key == key)) else { return (Vec::new(), false) };
        (menu_entries(row, matches!(target, TargetId::Dock(_))), row.pinned)
    }

    /// The list of `target` is to be shown (the model said `Map`). If no window comes of it, the model is told: it does not stay with an
    /// animation and an anchor of a list that is not there.
    fn dock_list_map(&mut self, target: &TargetId) {
        // one list at a time: another instance's list goes
        if let Some(other) = self.dock.ui.list.as_ref().map(|l| l.target.clone()).filter(|t| t != target) {
            self.dock_list_close(&other);
        }
        if !self.dock_list_open(target) {
            self.dock.ui.model(target).window_gone();
        }
    }

    /// Open the list window of `target`; `false` when it cannot be (no anchor, slot, geometry, look or window).
    fn dock_list_open(&mut self, target: &TargetId) -> bool {
        let Some(anchor) = self.dock.ui.lists.get(target).and_then(|m| m.anchor.clone()) else { return false };
        let Some((at, rect)) = self.dock_slot_rect(target, &anchor) else { return false };
        let Some(geo) = self.dock_geo(at) else { return false };
        let slot_global = (geo.window.0 + rect.x.round() as i32, geo.window.1 + rect.y.round() as i32, rect.w.round() as i32, rect.h.round() as i32);
        let room = geo.screen.1 + geo.screen.3 - (slot_global.1 + slot_global.3 - 1) - 8;
        let bar_count = self.dock.ui.lists.get(target).map_or(0, |m| m.viewport.bar_count);
        let Some(fitting) = list::Viewport::fitting_bar(0, room, bar_count) else { return false };
        self.dock.ui.model(target).set_capacity(fitting.capacity);
        let kill = self.dock_force_close();
        self.dock.ui.model(target).set_kill(kill);
        let Some((wins, viewport, hover, menu_row, offset)) = self.dock_list_look(target) else { return false };
        let (bar_entries, bar_pinned) = self.dock_list_bar(target);
        let size = viewport.size();
        let global = dock_win::list_position(slot_global, size, geo.screen);
        let anchor_local = (global.0 - geo.window.0, global.1 - geo.window.1);
        self.dock.ui.generation = self.dock.ui.generation.wrapping_add(1);
        let generation = self.dock.ui.generation;
        let panel = self.panels[at].id;
        let layer = self.panels[at].layer().clone();
        let accent = self.dock.ui.accent;
        // a list a finger asked for takes a grab with the serial of that finger's press: nothing hovers over it afterwards, so only
        // the compositor can say that the next tap went elsewhere
        let held = self.dock.ui.lists.get(target).is_some_and(|m| m.held);
        let grab = self.seat.press_seat().cloned().filter(|_| held).map(|seat| (seat, self.seat.press_serial));
        let App { dock, globals, compositor, pool, qh, .. } = self;
        let mut env = Env { globals, compositor, pool, qh };
        let spec = Spec { which: Which::List, generation, layer: &layer, anchor: anchor_local, size, grab: grab.as_ref().map(|(seat, serial)| (seat, *serial)), plasma_at: Some(global), shadow: None };
        let Some(mut win) = Win::open(&mut env, &spec) else {
            log::warn("dock-win", &[("window", "List"), ("state", "open-failed")]);
            return false;
        };
        if let Some(ui) = dock.ui.ui.as_mut()
            && let Some(pm) = dock_win::paint_list(ui, &mut dock.ui.list_cache, &ListLook { wins: &wins, viewport, bar_entries: &bar_entries, bar_pinned, bar_hover: None, hover, menu_row, accent, offset }, geo.dpr)
        {
            win.set_shown(viewport.shown(offset));
            win.set_content(&mut env, pm);
        }
        log::info("dock-win", &[("window", "List"), ("state", "open"), ("anchor", &format!("{},{}", anchor_local.0, anchor_local.1)), ("size", &format!("{}x{}", size.0, size.1)), ("rows", &wins.len().to_string()), ("held", if grab.is_some() { "yes" } else { "no" })]);
        dock.ui.list = Some(ListWin { target: target.clone(), panel, win, global, dpr: geo.dpr, rows: viewport.visible(), pointer: None, hover: None, bar_hover: None, bar_pressed: None, drag: None, pressed: None, frame_pending: false, grabbed: grab.is_some() });
        true
    }

    /// Take the list window of `target` away (dropping it closes it) with the picture cached for it. `false` when `target` has none.
    fn dock_list_drop_window(&mut self, target: &TargetId) -> bool {
        if !self.dock.ui.dock_list_up(target) {
            return false;
        }
        drop(self.dock.ui.list.take());
        self.dock.ui.list_cache = None;
        log::info("dock-win", &[("window", "List"), ("state", "closed")]);
        true
    }

    /// The ONE end of a list window that is final: the window goes and the model forgets the list. Every end runs through here: the
    /// model's `Unmap`, the compositor dismissing it, another target's list replacing it, its panel going.
    fn dock_list_close(&mut self, target: &TargetId) -> bool {
        let dropped = self.dock_list_drop_window(target);
        if dropped {
            self.dock.ui.model(target).window_gone();
        }
        dropped
    }

    /// Paint the list again (rows, hover, drop offset) into its window.
    fn dock_list_draw(&mut self, target: &TargetId) {
        let Some((wins, viewport, hover, menu_row, offset)) = self.dock_list_look(target) else { return };
        let (bar_entries, bar_pinned) = self.dock_list_bar(target);
        let accent = self.dock.ui.accent;
        let App { dock, globals, compositor, pool, qh, .. } = self;
        let (Some(l), Some(ui)) = (dock.ui.list.as_mut(), dock.ui.ui.as_mut()) else { return };
        if &l.target != target {
            return;
        }
        let mut env = Env { globals, compositor, pool, qh };
        if let Some(pm) = dock_win::paint_list(ui, &mut dock.ui.list_cache, &ListLook { wins: &wins, viewport, bar_entries: &bar_entries, bar_pinned, bar_hover: l.bar_hover, hover, menu_row, accent, offset }, l.dpr) {
            // a window taller than its list: the rows at the top, nothing below them
            let (list_h, win_h) = (viewport.size().1, l.win.size.1);
            let Some(pm) = (if win_h > list_h { dock_win::with_tail(&pm, win_h, l.dpr) } else { Some(pm) }) else { return };
            l.win.set_tail(win_h - list_h);
            l.win.set_shown(viewport.shown(offset));
            l.win.set_content(&mut env, pm);
        }
    }

    /// The drop-out of the list of `target` ended: its window's last picture is the empty one (the model's `Unmap` follows).
    fn dock_list_vanish(&mut self, target: &TargetId) {
        let App { dock, globals, compositor, pool, qh, .. } = self;
        let Some(l) = dock.ui.list.as_mut().filter(|l| &l.target == target) else { return };
        let mut env = Env { globals, compositor, pool, qh };
        l.win.vanish(&mut env);
    }

    /// The open list has another number of rows or another slot. Rows that went from under the pointer (the window of the last row
    /// was closed with its close button) leave the window as tall as it was while the pointer rests where they were: a window that
    /// shrinks away from the pointer sends `leave`, and the list would hide as if the pointer had left it (owner 16.11: closing a
    /// window with its close button does not close the list). That part is empty; the window takes the list's size once the pointer
    /// is off it (`dock_list_input`). Any other change places the window again.
    fn dock_list_resize(&mut self, target: &TargetId) {
        let viewport = self.dock.ui.lists.get(target).map_or(list::Viewport::new(0, 1), |m| m.viewport);
        let n = viewport.visible();
        let Some(l) = self.dock.ui.list.as_mut().filter(|l| &l.target == target) else { return };
        // the rows moved under a pointer that did not: what it is on now
        l.hover = l.pointer.and_then(|p| viewport.part_at(p));
        l.bar_hover = l.pointer.and_then(|p| viewport.bar_at(p));
        l.bar_pressed = None;
        if held_by_pointer(l.rows, n, l.pointer) {
            self.dock_list_draw(target);
        } else {
            self.dock_list_place(target);
        }
        self.dnd_follow();
    }

    /// The list's window takes the size of its rows, centred on its slot: the same window is placed again.
    fn dock_list_place(&mut self, target: &TargetId) {
        let Some(anchor) = self.dock.ui.lists.get(target).and_then(|m| m.anchor.clone()) else { return };
        let Some((at, rect)) = self.dock_slot_rect(target, &anchor) else { return };
        let Some(geo) = self.dock_geo(at) else { return };
        let slot_global = (geo.window.0 + rect.x.round() as i32, geo.window.1 + rect.y.round() as i32, rect.w.round() as i32, rect.h.round() as i32);
        let room = geo.screen.1 + geo.screen.3 - (slot_global.1 + slot_global.3 - 1) - 8;
        let bar_count = self.dock.ui.lists.get(target).map_or(0, |m| m.viewport.bar_count);
        let Some(fitting) = list::Viewport::fitting_bar(0, room, bar_count) else { self.dock_list_close(target); return };
        self.dock.ui.model(target).set_capacity(fitting.capacity);
        let size = self.dock.ui.lists.get(target).map_or(list::size(0), |m| m.viewport.size());
        let n = self.dock.ui.lists.get(target).map_or(0, |m| m.viewport.visible());
        let global = dock_win::list_position(slot_global, size, geo.screen);
        let anchor_local = (global.0 - geo.window.0, global.1 - geo.window.1);
        let App { dock, globals, compositor, pool, qh, .. } = self;
        let mut env = Env { globals, compositor, pool, qh };
        let placed = match dock.ui.list.as_mut().filter(|l| &l.target == target) {
            Some(l) => {
                l.global = global;
                l.rows = n;
                l.win.resize(&mut env, anchor_local, size, Some(global))
            }
            None => return,
        };
        if !placed {
            // this window cannot be placed again: it goes and the list (the model still holds it) is mapped anew at the new place
            self.dock_list_drop_window(target);
            self.dock_list_map(target);
            return;
        }
        self.dock_list_draw(target);
    }

    /// A drop animation started: draw now and ask for the next frame (`NumberAnimation` runs on the vsync clock).
    fn dock_list_animate(&mut self, target: &TargetId) {
        self.dock_list_draw(target);
        self.dock_list_request_frame(target);
    }

    fn dock_list_request_frame(&mut self, target: &TargetId) {
        let App { dock, qh, .. } = self;
        if let Some(l) = dock.ui.list.as_mut().filter(|l| &l.target == target && !l.frame_pending) {
            l.frame_pending = true;
            l.win.request_frame(qh);
        }
    }

    /// `wl_surface.frame` of the list: advance the animation.
    pub(crate) fn dock_win_frame(&mut self, generation: u32) {
        let Some(target) = self.dock.ui.list.as_mut().filter(|l| l.win.generation == generation).map(|l| {
            l.frame_pending = false;
            l.target.clone()
        }) else {
            return;
        };
        let now = self.dock.ui.now();
        let acts = self.dock.ui.model(&target).tick(now);
        self.dock_apply(&target, acts);
        // the acts of the tick drew this frame; the next one is asked for while the animation runs
        if self.dock.ui.lists.get(&target).is_some_and(ListModel::animating) {
            self.dock_list_request_frame(&target);
        }
    }

    // ----------------------------------------------------------------------------------------------------- menus

    /// `openMenu(slot)` (`DockInteractions.qml:165-171`): the entries by what the slot is, hanging below the slot, left edges aligned.
    fn dock_open_menu(&mut self, target: &TargetId, slot: &Key) {
        let Some(row) = self.dock.rows_of(target).iter().find(|r| &r.key == slot).cloned() else { return };
        let entries = menu_entries(&row, matches!(target, TargetId::Dock(_)));
        let Some((slot_at, rect)) = self.dock_slot_rect(target, slot) else { return };
        let Some(geo) = self.dock_geo(slot_at) else { return };
        let slot_global = (geo.window.0 + rect.x.round() as i32, geo.window.1 + rect.y.round() as i32, rect.w.round() as i32, rect.h.round() as i32);
        self.dock_open_menu_window(slot_at, target, slot, None, entries, slot_global, Placement::BottomLeft);
    }

    /// Open a menu window of `entries` at `slot_global`. `row`: for the menu of a list row, its window and number. At most one menu holds a
    /// grab: the ones that are open go first (without the model being told at once), and what the model learns is told here, in one place:
    /// a row's menu opened -> `window_menu_opened`; otherwise a row's menu that was open has ended -> `window_menu_ended`.
    #[allow(clippy::too_many_arguments)]
    fn dock_open_menu_window(&mut self, panel_at: usize, target: &TargetId, slot: &Key, row: Option<String>, entries: Vec<MenuEntry>, slot_global: dock_win::IRect4, placement: Placement) {
        let had_row_menu = self.dock_drop_menus();
        let is_row_menu = row.is_some();
        let opened = self.dock_try_open_menu(panel_at, target, slot, row, entries, slot_global, placement);
        if opened && is_row_menu {
            let acts = self.dock.ui.model(target).window_menu_opened();
            self.dock_apply(target, acts);
        } else if let Some(old) = had_row_menu {
            let now = self.dock.ui.now();
            let up = self.dock.ui.dock_list_up(&old);
            let acts = self.dock.ui.model(&old).window_menu_ended(now, up);
            self.dock_apply(&old, acts);
        }
    }

    /// The window of [`App::dock_open_menu_window`]; `false` when none opened.
    #[allow(clippy::too_many_arguments)]
    fn dock_try_open_menu(&mut self, panel_at: usize, target: &TargetId, slot: &Key, row: Option<String>, entries: Vec<MenuEntry>, slot_global: dock_win::IRect4, placement: Placement) -> bool {
        if entries.is_empty() { return false; }
        let pinned = self.dock.rows_of(target).iter().find(|r| &r.key == slot).is_some_and(|r| r.pinned);
        let Some(geo) = self.dock_geo(panel_at) else { return false };
        let Some(seat) = self.seat.press_seat().cloned() else { return false };
        let serial = self.seat.press_serial;
        let panel = self.panels[panel_at].id;
        let layer = self.panels[panel_at].layer().clone();
        let accent = self.dock.ui.accent;
        let which = if row.is_some() { Which::WindowMenu } else { Which::Menu };
        let generation = self.dock.ui.next_generation();
        let App { dock, globals, compositor, pool, qh, .. } = self;
        let DockUi { ui, menu_shadow, shadows_built, .. } = &mut dock.ui;
        let Some(ui) = ui.as_mut() else { return false };
        if !*shadows_built {
            *shadows_built = true;
            *menu_shadow = ShadowSet::new(pool, dock_win::MENU_SHADOW, 0.4);
        }
        let lay = if which == Which::Menu { dock_win::bar_layout(pinned, entries.len()) } else { dock_win::menu_layout(ui, &entries, geo.dpr) };
        let pos = dock_win::menu_position(placement, slot_global, lay.size, geo.screen);
        let anchor = (pos.0 - geo.window.0, pos.1 - geo.window.1);
        let mut env = Env { globals, compositor, pool, qh };
        let spec = Spec { which, generation, layer: &layer, anchor, size: lay.size, grab: Some((&seat, serial)), plasma_at: None, shadow: menu_shadow.as_ref() };
        // no picture, no menu: an empty window would hold the pointer and the keyboard
        let Some(pm) = dock_win::paint_menu(ui, &entries, &lay, None, accent, geo.dpr) else { return false };
        let Some(mut win) = Win::open(&mut env, &spec) else { return false };
        win.set_content(&mut env, pm);
        log::info("dock-win", &[("window", &format!("{which:?}")), ("state", "open"), ("anchor", &format!("{},{}", anchor.0, anchor.1)), ("size", &format!("{}x{}", lay.size.0, lay.size.1)), ("entries", &entries.iter().map(|e| e.label).collect::<Vec<_>>().join("|"))]);
        let m = MenuWin { target: target.clone(), panel, slot: slot.clone(), row, entries, lay, win, dpr: geo.dpr, hover: None, pressed: None };
        if which == Which::Menu {
            dock.ui.menu = Some(m);
            dock.ui.menu_anchor = Some((target.clone(), slot.clone()));
            self.dock_changed();
        } else {
            dock.ui.wmenu = Some(m);
        }
        true
    }

    /// Close the row's menu and then the slot's menu (the one opened later goes first: xdg_popup), the model is not told. Returns the target
    /// of the row's menu that was open.
    fn dock_drop_menus(&mut self) -> Option<TargetId> {
        let row_menu = self.dock_drop_window_menu();
        let had_menu = self.dock.ui.menu.is_some();
        if let Some(m) = self.dock.ui.menu.take() {
            drop(m);
            log::info("dock-win", &[("window", "Menu"), ("state", "closed")]);
        }
        self.dock.ui.menu_anchor = None;
        if had_menu {
            self.dock_changed();
        }
        row_menu
    }

    /// Close the slot's menu and the row's menu. `notify`: tell the list that the row menu ended (`onStatusChanged: Closed -> windowMenuEnded`).
    pub(crate) fn dock_close_menus(&mut self, notify: bool) {
        let had = self.dock.ui.menu.is_some() || self.dock.ui.wmenu.is_some();
        let row_menu = self.dock_drop_menus();
        if notify && let Some(target) = row_menu {
            self.dock_window_menu_ended(&target);
        }
        if had {
            self.dock_menus_ended();
        }
    }

    pub(crate) fn dock_close_window_menu(&mut self, notify: bool) {
        let Some(target) = self.dock_drop_window_menu() else { return };
        if notify {
            self.dock_window_menu_ended(&target);
        }
        if self.dock.ui.menu.is_none() {
            self.dock_menus_ended();
        }
    }

    /// No menu of the dock is open any more: the pointer they held is the bar's again, and the slot it rests on is due its list (the
    /// show timer does nothing under a menu: [`ListModel::show_fired`]).
    fn dock_menus_ended(&mut self) {
        let targets: Vec<TargetId> = self.dock.ui.lists.keys().cloned().collect();
        for target in targets {
            let acts = self.dock.ui.model(&target).menu_ended();
            self.dock_apply(&target, acts);
        }
    }

    fn dock_drop_window_menu(&mut self) -> Option<TargetId> {
        let m = self.dock.ui.wmenu.take()?;
        let target = m.target.clone();
        drop(m);
        log::info("dock-win", &[("window", "WindowMenu"), ("state", "closed")]);
        Some(target)
    }

    /// `windowMenuEnded()` for the list of `target`.
    fn dock_window_menu_ended(&mut self, target: &TargetId) {
        let now = self.dock.ui.now();
        let up = self.dock.ui.dock_list_up(target);
        let acts = self.dock.ui.model(target).window_menu_ended(now, up);
        self.dock_apply(target, acts);
    }

    /// A panel is going: the dock's windows that hang on its layer go first (a window must not outlive its parent). The menus are told to the
    /// model as when the compositor ends them, the list is closed with its timers.
    pub(crate) fn dock_panel_gone(&mut self, id: u32) {
        // the button that holds an icon of this panel goes up over no surface of ours: the press ends here
        let output = self.panels.iter().find(|p| p.id == id).and_then(|p| p.output_name.clone());
        if matches!((&self.dock.ui.drag_target, output), (Some(TargetId::Dock(held)), Some(gone)) if *held == gone) {
            self.dock_cancel_drag();
        }
        if self.dock.ui.wmenu.as_ref().is_some_and(|m| m.panel == id) {
            self.dock_close_window_menu(true);
        }
        if self.dock.ui.menu.as_ref().is_some_and(|m| m.panel == id) {
            self.dock_close_menus(true);
        }
        if let Some(target) = self.dock.ui.list.as_ref().filter(|l| l.panel == id).map(|l| l.target.clone()) {
            self.dock.ui.cancel(&target, TimerKind::Show);
            self.dock.ui.cancel(&target, TimerKind::Hide);
            if self.dock_list_close(&target) {
                self.dock_changed();
            }
        }
    }

    /// `xdg_surface.configure` of one of the dock's windows: the picture goes out. A late event of an older window is ignored.
    pub(crate) fn dock_win_configured(&mut self, which: Which, generation: u32) {
        let App { dock, globals, compositor, pool, qh, .. } = self;
        let mut env = Env { globals, compositor, pool, qh };
        match which {
            Which::List => {
                if let Some(l) = dock.ui.list.as_mut().filter(|l| l.win.generation == generation) {
                    l.win.configured(&mut env);
                }
            }
            Which::Menu => {
                if let Some(m) = dock.ui.menu.as_mut().filter(|m| m.win.generation == generation) {
                    m.win.configured(&mut env);
                }
            }
            Which::WindowMenu => {
                if let Some(m) = dock.ui.wmenu.as_mut().filter(|m| m.win.generation == generation) {
                    m.win.configured(&mut env);
                }
            }
        }
    }

    /// `xdg_popup.popup_done`: the grab of a menu ended (a click elsewhere); a late event of an older window is ignored.
    pub(crate) fn dock_win_done(&mut self, which: Which, generation: u32) {
        match which {
            Which::Menu if self.dock.ui.menu.as_ref().is_some_and(|m| m.win.generation == generation) => {
                log::info("dock-win", &[("window", "Menu"), ("state", "done")]);
                self.dock_close_menus(true);
            }
            Which::WindowMenu if self.dock.ui.wmenu.as_ref().is_some_and(|m| m.win.generation == generation) => {
                log::info("dock-win", &[("window", "WindowMenu"), ("state", "done")]);
                self.dock_close_window_menu(true);
            }
            Which::List if self.dock.ui.list.as_ref().is_some_and(|l| l.win.generation == generation) => {
                // the compositor dismissed the list (no grab, so only when its parent goes): the window is gone, the model forgets the list
                if let Some(target) = self.dock.ui.list.as_ref().map(|l| l.target.clone())
                    && self.dock_list_close(&target)
                {
                    self.dock_changed();
                }
            }
            _ => {}
        }
    }

    // ----------------------------------------------------------------------------------------------------- pointer events on the windows

    /// The window of the list's row under a drag at `pos` on `surface` (`GroupDialog`'s `MouseHandler`, `isGroupDialog`: `itemAt`);
    /// `None` off the rows, on another surface, with no list open.
    pub(crate) fn dock_list_row_under(&self, surface: &WlSurface, pos: (f64, f64)) -> Option<String> {
        let l = self.dock.ui.list.as_ref().filter(|l| l.win.surface() == surface)?;
        let m = self.dock.ui.lists.get(&l.target)?;
        m.viewport.at(pos).and_then(|r| m.wins.get(r)).map(|w| w.uuid.clone())
    }

    /// `activationTimer.onTriggered` over a row of the list: `tasksModel.requestActivate(row)` — the activation a left click on the row
    /// asks for (`dock_row_tapped`); the list stays open while the drag is on it (`GroupDialog.onContainsDragChanged` closes it after).
    /// The row must still be in the open list.
    pub(crate) fn dock_list_drag_activate(&mut self, uuid: &str) -> bool {
        let Some(target) = self.dock.ui.list.as_ref().map(|l| l.target.clone()) else { return false };
        let Some(m) = self.dock.ui.lists.get(&target) else { return false };
        let Some(anchor) = m.anchor.clone().filter(|_| m.wins.iter().any(|w| w.uuid == uuid)) else { return false };
        let Some((at, _)) = self.dock_slot_rect(&target, &anchor) else { return false };
        self.dock_request(at, Request::Activate { uuid: uuid.to_string() });
        true
    }

    /// `onUrlsDropped` (`main.qml:403-418`) on the slot of panel `at` whose application URL is `app_url`: URLs that are all application
    /// desktop files each become a launcher (`addLauncher`); else `requestOpenUrls(hoveredItem, urls)` → `runApp(appData, urls)`: the
    /// slot's application started with the URLs (launcher, single task and group alike), through the launch path of a click. The token
    /// is asked for the drop's own input event (`drop`: the `wl_data_device.enter` serial of the offer on its seat and the panel surface
    /// it entered), not for the last click on the panel: the drag began with a press in another window, so the panel's last press
    /// serial is older than KWin's last interaction and its token is refused.
    pub(crate) fn dock_open_urls(&mut self, app_url: &str, urls: &[String], drop: ((u32, WlSeat), WlSurface)) {
        if urls.is_empty() {
            return;
        }
        if urls.iter().all(|u| runapp::is_application(self.dock.db(), u)) {
            for u in urls {
                log::info("dock-request", &[("action", "add-launcher"), ("url", u)]);
                self.dock_launcher_write("drop-add", u, true);
            }
            return;
        }
        log::info("dock-request", &[("action", "open-urls"), ("app", app_url), ("urls", &urls.join(" "))]);
        let (serial, surface) = drop;
        for plan in runapp::plans_with_urls(self.dock.db(), app_url, urls) {
            self.launch_from(Some(serial.clone()), Some(surface.clone()), plan);
        }
    }

    /// Is `surface` one of the dock's windows?
    pub(crate) fn dock_owns(&self, surface: &WlSurface) -> bool {
        self.dock.ui.list.as_ref().is_some_and(|l| l.win.surface() == surface) || self.dock.ui.menu.as_ref().is_some_and(|m| m.win.surface() == surface) || self.dock.ui.wmenu.as_ref().is_some_and(|m| m.win.surface() == surface)
    }

    pub(crate) fn dock_surface_input(&mut self, surface: &WlSurface, ev: Ev) {
        if self.dock.ui.list.as_ref().is_some_and(|l| l.win.surface() == surface) {
            self.dock_list_input(ev);
        } else if self.dock.ui.menu.as_ref().is_some_and(|m| m.win.surface() == surface) {
            self.dock_menu_input(Which::Menu, ev);
        } else if self.dock.ui.wmenu.as_ref().is_some_and(|m| m.win.surface() == surface) {
            self.dock_menu_input(Which::WindowMenu, ev);
        }
    }

    /// The pointer on the list: `listHover` (`HoverHandler`), the rows' hover and their `TapHandler`s (`ListRow`, `:244-253`).
    fn dock_list_input(&mut self, ev: Ev) {
        let Some(target) = self.dock.ui.list.as_ref().map(|l| l.target.clone()) else { return };
        let viewport = self.dock.ui.lists.get(&target).map_or(list::Viewport::new(0, 1), |m| m.viewport);
        let n = viewport.visible();
        let now = self.dock.ui.now();
        let mut acts: Vec<Act> = Vec::new();
        let mut tapped: Option<(usize, Button, list::Part)> = None;
        let mut bar_tapped = None;
        // a held press that was dragged: the rows follow it, a row for each row's height (`began`: on this event it stopped being a tap)
        let dragged = if let Ev::Motion(p) = ev {
            let want = self.dock.ui.list.as_mut().and_then(|l| l.drag.as_mut()).and_then(|drag| drag.moved_to(p.1));
            want.map(|(want, began)| (self.dock.ui.model(&target).scroll_to((want / list::ROW_STEP).round().max(0.0) as usize), began))
        } else { None };
        let scrolled = match ev {
            Ev::Wheel { steps, .. } => self.dock.ui.model(&target).wheel(steps),
            _ => dragged.is_some_and(|(moved, _)| moved),
        };
        let viewport = if scrolled { self.dock.ui.lists[&target].viewport } else { viewport };
        {
            let DockUi { list, lists, .. } = &mut self.dock.ui;
            let Some(l) = list.as_mut() else { return };
            let window_at = |p: (f64, f64)| viewport.part_at(p).and_then(|(row, part)| Some((part, lists.get(&target)?.wins.get(row)?.uuid.clone(), row)));
            match ev {
                Ev::Motion(p) if dragged.is_some() => {
                    l.pointer = Some(p);
                    (l.pressed, l.bar_pressed) = (None, None);
                    let lit = l.hover.take().is_some() | l.bar_hover.take().is_some();
                    if lit || scrolled {
                        acts.push(Act::Redraw);
                    }
                }
                Ev::Enter(p) | Ev::Motion(p) => {
                    l.pointer = Some(p);
                    let new = viewport.part_at(p);
                    if l.hover != new {
                        l.hover = new;
                        acts.push(Act::Redraw);
                    }
                    let bar = viewport.bar_at(p);
                    if l.bar_hover != bar {
                        l.bar_hover = bar;
                        acts.push(Act::Redraw);
                    }
                }
                Ev::Leave | Ev::Cancel => {
                    l.pointer = None;
                    l.pressed = None;
                    l.bar_pressed = None;
                    l.drag = None;
                    let had_hover = l.hover.take().is_some();
                    let had_bar_hover = l.bar_hover.take().is_some();
                    if had_hover || had_bar_hover {
                        acts.push(Act::Redraw);
                    }
                }
                Ev::Button { button, down: true, pos } => {
                    l.pointer = Some(pos);
                    l.pressed = window_at(pos).map(|(part, uuid, _)| (uuid, part, button));
                    l.bar_pressed = (button == Button::Left).then(|| viewport.bar_at(pos)).flatten();
                    if button == Button::Left {
                        l.drag = (viewport.has_scroll() && viewport.part_at(pos).is_some()).then(|| DragScroll::begin(pos.1, viewport.first() as f64 * list::ROW_STEP));
                    }
                }
                Ev::Button { button, down: false, pos } => {
                    if button == Button::Left {
                        bar_tapped = l.bar_pressed.take().filter(|i| viewport.bar_at(pos) == Some(*i));
                        // the press scrolled the rows: its release is nobody's tap (the press was dropped when the scroll began)
                        l.drag = None;
                    }
                    // a left press that drifts from one part of the row to another is no tap: neither the button it began on nor
                    // the one it ended on acts
                    if let Some((pressed, pressed_part, b)) = l.pressed.take()
                        && b == button
                        && let Some((part, uuid, row)) = window_at(pos)
                        && uuid == pressed
                        && (b != Button::Left || pressed_part == part)
                    {
                        tapped = Some((row, button, part));
                    }
                }
                Ev::Wheel { pos, .. } => {
                    l.pointer = Some(pos);
                    if scrolled {
                        l.pressed = None;
                        l.bar_pressed = None;
                        l.hover = viewport.part_at(pos);
                        l.bar_hover = viewport.bar_at(pos);
                        acts.push(Act::Redraw);
                    }
                }
                _ => {}
            }
        }
        let hovered = !matches!(ev, Ev::Leave | Ev::Cancel);
        let mut model_acts = self.dock.ui.model(&target).list_hover(hovered);
        model_acts.extend(acts);
        self.dock_apply(&target, model_acts);
        // a window kept taller than its list (`dock_list_resize`) takes the list's size once the pointer is back on the rows or off the
        // window; a press on the empty part is a press beside the list: the window gives the place up and the pointer leaves it
        let list_h = f64::from(viewport.size().1);
        let settle = match ev {
            Ev::Enter(p) | Ev::Motion(p) => p.1 < list_h,
            Ev::Leave | Ev::Cancel => true,
            Ev::Button { down: true, pos, .. } => pos.1 >= list_h,
            _ => false,
        };
        if settle && self.dock.ui.list.as_ref().is_some_and(|l| l.target == target && l.rows > n) {
            self.dock_list_place(&target);
        }
        if let Some((row, button, part)) = tapped {
            self.dock_row_tapped(&target, row, button, part, now);
        }
        if let Some(i) = bar_tapped {
            self.dock_list_bar_tapped(&target, i, now);
        }
    }

    fn dock_list_bar_tapped(&mut self, target: &TargetId, i: usize, now: f64) {
        let Some(slot) = self.dock.ui.lists.get(target).filter(|m| m.held).and_then(|m| m.anchor.clone()) else { return };
        let (entries, _) = self.dock_list_bar(target);
        let Some(entry) = entries.get(i) else { return };
        let request = self.dock.rows_of(target).iter().find(|r| r.key == slot).and_then(|r| menu_request(entry.id, r));
        let Some(request) = request else { return };
        let at = self.dock_slot_rect(target, &slot).map_or(0, |r| r.0);
        log::info("dock-bar", &[("action", entry.label), ("slot", &slot)]);
        self.dock_request(at, request);
        let up = self.dock.ui.dock_list_up(target);
        let acts = self.dock.ui.model(target).click_began(now, up);
        self.dock_apply(target, acts);
    }

    /// `TapHandler.onTapped` of a row (`:244-252`): right = the row's menu; left on the close button = `requestWindow("close")`; left elsewhere =
    /// `requestWindow("activate")` and `hideList(true)`. Not of the original: left on the button left of the close button ends the
    /// window's program, and the list stays, as it does for "close".
    fn dock_row_tapped(&mut self, target: &TargetId, row: usize, button: Button, part: list::Part, now: f64) {
        let Some(win) = self.dock.ui.lists.get(target).and_then(|m| m.wins.get(row).cloned()) else { return };
        let Some(anchor) = self.dock.ui.lists.get(target).and_then(|m| m.anchor.clone()) else { return };
        let Some((at, _)) = self.dock_slot_rect(target, &anchor) else { return };
        match button {
            Button::Right => {
                // `openWindowMenu(rowItem)`: the menu hangs right of the row, tops aligned (`RightPosedTopAlignedPopup`)
                let Some(global) = self.dock.ui.list.as_ref().map(|l| l.global) else { return };
                let Some(r) = self.dock.ui.lists.get(target).and_then(|m| m.viewport.rect(row)) else { return };
                let row_global = (global.0 + r.0.round() as i32, global.1 + r.1.round() as i32, r.2.round() as i32, r.3.round() as i32);
                let entries = vec![MenuEntry { id: MenuId::Close, label: "Close", icon: "window-close" }];
                self.dock_open_menu_window(at, target, &anchor, Some(win.uuid.clone()), entries, row_global, Placement::RightTop);
            }
            Button::Left => match part {
                list::Part::Close => self.dock_request(at, Request::Close { uuids: vec![win.uuid.clone()] }),
                list::Part::Kill => self.dock_request(at, Request::ForceClose { uuids: vec![win.uuid.clone()] }),
                list::Part::Body => {
                    self.dock_request(at, Request::Activate { uuid: win.uuid.clone() });
                    let up = self.dock.ui.dock_list_up(target);
                    let acts = self.dock.ui.model(target).click_began(now, up);
                    self.dock_apply(target, acts);
                }
            },
        }
    }

    /// The pointer on a menu: a press and a release on the same entry activate it (Qt `MenuItem`); the highlight follows the pointer.
    fn dock_menu_input(&mut self, which: Which, ev: Ev) {
        let accent = self.dock.ui.accent;
        let mut activate: Option<MenuId> = None;
        {
            let App { dock, globals, compositor, pool, qh, .. } = self;
            let DockUi { ui, menu, wmenu, .. } = &mut dock.ui;
            let slot = if which == Which::Menu { menu } else { wmenu };
            let (Some(m), Some(ui)) = (slot.as_mut(), ui.as_mut()) else { return };
            let at = |p: (f64, f64)| dock_win::menu_row_at(&m.lay, p);
            let mut redraw = false;
            match ev {
                Ev::Enter(p) | Ev::Motion(p) => {
                    let new = at(p);
                    if m.hover != new {
                        m.hover = new;
                        redraw = true;
                    }
                }
                Ev::Leave | Ev::Cancel => {
                    m.pressed = None;
                    if m.hover.take().is_some() {
                        redraw = true;
                    }
                }
                Ev::Button { button: Button::Left, down: true, pos } => m.pressed = at(pos),
                Ev::Button { button: Button::Left, down: false, pos } => {
                    let started = m.pressed.take();
                    if let (Some(a), Some(b)) = (started, at(pos))
                        && a == b
                    {
                        activate = m.entries.get(a).map(|e| e.id);
                    }
                }
                _ => {}
            }
            if redraw {
                let mut env = Env { globals, compositor, pool, qh };
                if let Some(pm) = dock_win::paint_menu(ui, &m.entries, &m.lay, m.hover, accent, m.dpr) {
                    m.win.set_content(&mut env, pm);
                }
            }
        }
        if let Some(id) = activate {
            self.dock_menu_activated(which, id);
        }
    }

    /// An entry of a menu was chosen: its request runs, the menu closes (`onClicked` of the `PlasmaExtras.MenuItem`s, `:318-336`, `:307`).
    fn dock_menu_activated(&mut self, which: Which, id: MenuId) {
        let (target, slot, row) = match (which, self.dock.ui.menu.as_ref(), self.dock.ui.wmenu.as_ref()) {
            (Which::Menu, Some(m), _) | (Which::WindowMenu, _, Some(m)) => (m.target.clone(), m.slot.clone(), m.row.clone()),
            _ => return,
        };
        let at = self.dock_slot_rect(&target, &slot).map_or(0, |r| r.0);
        match which {
            Which::WindowMenu => {
                // `requestWindow("close", windowMenu.slot, windowMenu.win); windowMenuEnded()`
                if let Some(uuid) = row {
                    self.dock_request(at, Request::Close { uuids: vec![uuid] });
                }
                self.dock_close_window_menu(true);
            }
            _ => {
                let request = self.dock.rows_of(&target).iter().find(|r| r.key == slot).and_then(|r| menu_request(id, r));
                self.dock_close_menus(true);
                if let Some(r) = request {
                    self.dock_request(at, r);
                }
            }
        }
    }

    // ----------------------------------------------------------------------------------------------------- drag

    /// `onPositionChanged` (`main.qml:188-197`) and `dragTo` (`:43-47`).
    fn dock_motion(&mut self, at: usize, x: f64, left_held: bool) {
        let motion = self.dock.ui.drag.motion(x, left_held);
        let slot = match &motion {
            Motion::Nothing => return,
            Motion::Started { slot } | Motion::Over { slot } => slot.clone(),
        };
        let Some(target) = self.dock.ui.drag_target.clone() else { return };
        if matches!(motion, Motion::Started { .. }) {
            // `root.interaction.dragStarted()`
            let now = self.dock.ui.now();
            let up = self.dock.ui.dock_list_up(&target);
            let acts = self.dock.ui.model(&target).drag_started(now, up);
            self.dock_apply(&target, acts);
            self.dock_changed();
        }
        let TargetId::Dock(output) = &target else { return };
        // `row.childAt(x, row.height / 2)`: the shown slot under the pointer; its row number
        let order = self.dock_shown_left_to_right(output);
        let cells: Vec<(f64, f64, usize)> = self.panels.get(at).map_or_else(Vec::new, |p| {
            p.areas().iter().filter(|a| a.kind == "dock-slot").zip(order.iter()).map(|(a, row)| (a.rect.x, a.rect.w, *row)).collect()
        });
        let target_row = dock_drag::target_at(&cells, x);
        let from = self.dock.rows_of(&target).iter().find(|r| r.key == slot).map(|r| r.index);
        let Some((from, to)) = dock_drag::move_to(from, target_row) else { return };
        // `tasks.move(root.dragSlot.index, target.index)`
        let moved = self.dock.model_mut(output).is_some_and(|m| m.move_row(from, to, &order));
        log::info("dock-drag", &[("output", output), ("from", &from.to_string()), ("to", &to.to_string()), ("moved", &moved.to_string())]);
        if moved {
            self.dock_changed();
        }
    }

    /// `onReleased` of the left button (`main.qml:198`).
    fn dock_released(&mut self) {
        if self.dock.ui.drag.released() {
            self.dock_sync_launchers();
        }
    }

    /// The gesture ended without a release of the button ([`take_back_drag`]).
    fn dock_cancel_drag(&mut self) {
        take_back_drag(self);
    }

    /// `tasks.syncLaunchers()`: the launcher order the dock shows becomes the launcher list, written through the launcher store (step 3.6); the
    /// write is refused when the file changed behind the dock's back (the newer list is taken instead).
    fn dock_sync_launchers(&mut self) {
        let Some(TargetId::Dock(output)) = self.dock.ui.drag_target.clone() else { return };
        let Some(list) = self.dock.model_mut(&output).and_then(|m| m.sync_launchers()) else {
            self.dock_changed();
            return;
        };
        match self.sources.launchers.as_ref() {
            Some(handle) => handle.queue_reorder(list.clone()),
            None => log::warn("dock-launcher-write-skipped", &[("op", "reorder"), ("reason", "no launcher store")]),
        }
        // every screen shows the new order at once; the launcher worker reconciles the dock with the file after the write
        self.launchers_changed(&State::List(list));
    }

    // ----------------------------------------------------------------------------------------------------- the model changed

    /// The window model, the launcher list or the panels changed (`changed()` of the QML, `slotGone` of the delegates that left): every
    /// instance drops what pointed at a row that is gone and the open list follows its rows.
    pub(crate) fn dock_refresh(&mut self) {
        let now = self.dock.ui.now();
        let ids = self.dock_ids();
        let kill = self.dock_force_close();
        let targets: Vec<TargetId> = self.dock.ui.lists.keys().cloned().collect();
        for target in targets {
            let rows: Vec<TopRow> = self.dock.rows_of(&target).to_vec();
            let alive = |k: &Key| rows.iter().any(|r| &r.key == k);
            let gone: Vec<Key> = self.dock.ui.lists.get(&target).map_or_else(Vec::new, |m| [m.hover.clone(), m.selected.clone(), m.anchor.clone()].into_iter().flatten().filter(|k| !alive(k)).collect());
            let up = self.dock.ui.dock_list_up(&target);
            let mut acts = Vec::new();
            for key in &gone {
                acts.extend(self.dock.ui.model(&target).slot_gone(key, now, up));
            }
            acts.extend(self.dock.ui.model(&target).refresh(&rows, &ids, now, up));
            // the setting changed under an open list
            if self.dock.ui.model(&target).set_kill(kill) && up && !acts.contains(&Act::Redraw) {
                acts.push(Act::Redraw);
            }
            self.dock_apply_quiet(&target, acts);
        }
        // `if (menuAnchor === slot) { menu.close(); menuAnchor = null }`
        let menu_gone = self.dock.ui.menu_anchor.clone().filter(|(t, k)| !self.dock.rows_of(t).iter().any(|r| &r.key == k));
        if menu_gone.is_some() {
            self.dock_close_menus(true);
        }
        // `if (windowMenu.slot === slot || windowMenu.win === slot) windowMenu.close()`
        let wmenu_gone = self.dock.ui.wmenu.as_ref().is_some_and(|m| {
            let listed = |uuid: &String| self.dock.ui.lists.get(&m.target).is_some_and(|l| l.wins.iter().any(|w| w.uuid == *uuid));
            !self.dock.rows_of(&m.target).iter().any(|r| r.key == m.slot) || m.row.as_ref().is_some_and(|uuid| !listed(uuid))
        });
        if wmenu_gone {
            self.dock_close_window_menu(true);
        }
        // the press stays with its program when the row is replaced; a program that left the dock ends the gesture. Last: taking the move
        // back changes the model again, and `dock_changed` comes back here with no press held
        if let Some(target) = self.dock.ui.drag_target.as_ref().filter(|_| self.dock.ui.drag.active()) {
            let rows = self.dock.rows_of(target).to_vec();
            if !self.dock.ui.drag.follow(&rows) {
                self.dock_cancel_drag();
            }
        }
    }

    /// [`App::dock_apply`] without the final `dock_changed` (the caller is inside it).
    fn dock_apply_quiet(&mut self, target: &TargetId, acts: Vec<Act>) {
        for act in acts {
            match act {
                Act::ArmShow => self.dock.ui.arm(target, TimerKind::Show),
                Act::CancelShow => self.dock.ui.cancel(target, TimerKind::Show),
                Act::ArmHide => self.dock.ui.arm(target, TimerKind::Hide),
                Act::CancelHide => self.dock.ui.cancel(target, TimerKind::Hide),
                Act::Map => self.dock_list_map(target),
                Act::Unmap => {
                    self.dock_list_close(target);
                }
                Act::Redraw => self.dock_list_draw(target),
                Act::Vanish => self.dock_list_vanish(target),
                Act::Resize => self.dock_list_resize(target),
                Act::Animate => self.dock_list_animate(target),
            }
        }
    }
}

/// What a drag that is taken back acts on.
trait DragHost {
    fn drag_ui(&mut self) -> &mut DockUi;
    /// The order of the dock on `output` goes back to what it was before the drag.
    fn restore_order(&mut self, output: &str);
    /// The dock looks different: it is drawn again.
    fn redraw_dock(&mut self);
}

impl DragHost for App {
    fn drag_ui(&mut self) -> &mut DockUi {
        &mut self.dock.ui
    }

    fn restore_order(&mut self, output: &str) {
        if let Some(model) = self.dock.model_mut(output) {
            model.cancel_move();
        }
    }

    fn redraw_dock(&mut self) {
        self.dock_changed();
    }
}

/// A drag ends without a release of the button: the order goes back to what it was before it and nothing is written. The dock is
/// drawn again whether or not a row had moved: [`DockUi::open_map`] stops listing the dragged slot, so its light goes out.
fn take_back_drag(host: &mut impl DragHost) {
    let ui = host.drag_ui();
    if !ui.drag.cancel() {
        return;
    }
    let Some(TargetId::Dock(output)) = ui.drag_target.clone() else { return };
    host.restore_order(&output);
    host.redraw_dock();
}

/// Does the pointer hold the list's window taller than its rows? `window_rows` is what the window is sized for, `rows` what the list
/// has now, `pointer` where the pointer is on the window. True when rows went and the pointer is below the ones that stayed.
fn held_by_pointer(window_rows: usize, rows: usize, pointer: Option<(f64, f64)>) -> bool {
    rows < window_rows && pointer.is_some_and(|p| p.1 >= f64::from(list::size(rows).1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dock with no window: what was asked of it is written down.
    #[derive(Default)]
    struct Told {
        ui: DockUi,
        restored: Vec<String>,
        /// for every redraw: was no slot lit any more when it was asked for
        redraws: Vec<bool>,
    }

    impl DragHost for Told {
        fn drag_ui(&mut self) -> &mut DockUi {
            &mut self.ui
        }

        fn restore_order(&mut self, output: &str) {
            self.restored.push(output.to_string());
        }

        fn redraw_dock(&mut self) {
            let out = self.ui.open_map().is_empty();
            self.redraws.push(out);
        }
    }

    #[test]
    fn a_cancelled_drag_that_moved_nothing_still_puts_the_slot_out() {
        let mut dock = Told::default();
        dock.ui.drag.press("w:1".into(), "applications:a.desktop".into(), 0.0);
        dock.ui.drag_target = Some(TargetId::Dock("DP-1".into()));
        assert!(matches!(dock.ui.drag.motion(40.0, true), Motion::Started { .. }));
        assert_eq!(dock.ui.open_map().get("DP-1").map(String::as_str), Some("w:1"));
        take_back_drag(&mut dock);
        assert_eq!(dock.restored, ["DP-1"]);
        assert_eq!(dock.redraws, [true]);
        // no drag is under way any more: nothing is asked for again
        take_back_drag(&mut dock);
        assert_eq!(dock.redraws, [true]);
    }

    #[test]
    fn rows_that_went_from_under_the_pointer_keep_the_window_until_the_pointer_is_off_them() {
        let on_row = |i: usize| {
            let r = list::row_rect(i);
            Some((r.0 + r.2 - 10.0, r.1 + r.3 / 2.0))
        };
        assert!(held_by_pointer(3, 2, on_row(2)), "the last of three rows was closed under the pointer");
        assert!(held_by_pointer(2, 1, on_row(1)));
        assert!(!held_by_pointer(3, 2, on_row(0)), "the pointer is on a row that stayed: the window shrinks under it");
        assert!(!held_by_pointer(3, 2, on_row(1)));
        assert!(!held_by_pointer(3, 2, None), "no pointer on the list");
        assert!(!held_by_pointer(2, 3, on_row(2)), "the list grew");
        assert!(!held_by_pointer(2, 2, on_row(1)));
    }

    /// What `dock_list_input` makes of a left press and a release on one row: a tap on the part both are on.
    fn left_tap(pressed: (f64, f64), released: (f64, f64)) -> Option<list::Part> {
        let (down, up) = (list::part_of(0, pressed, true), list::part_of(0, released, true));
        (down == up).then_some(up)
    }

    #[test]
    fn a_tap_on_a_row_is_for_the_part_it_began_and_ended_on() {
        let close = (6.0 + 275.0, 6.0 + 17.0);
        let kill = (6.0 + 243.0, 6.0 + 17.0);
        let body = (6.0 + 200.0, 6.0 + 17.0);
        assert_eq!(left_tap(close, close), Some(list::Part::Close));
        assert_eq!(left_tap(kill, kill), Some(list::Part::Kill));
        assert_eq!(left_tap(body, body), Some(list::Part::Body));
        // a press that drifts to another part acts on neither: nothing is closed, ended or activated by a slip
        for (pressed, released) in [(close, body), (body, close), (kill, close), (close, kill), (kill, body), (body, kill)] {
            assert_eq!(left_tap(pressed, released), None);
        }
    }

}
