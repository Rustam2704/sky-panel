//! The tray controller (step 4.1): what a host fact, a click on the chevron and a touch on the popups mean, and the glue into `App`.
//!
//! * a [`HostEvent`] updates the model (`items::tray::TrayModel`: hidden ids out, first-seen order), every panel's chevron
//!   (`Panel::tray_event`) and, while the popup is open, the grid (`Grid::sync`: cells never move, a gone icon leaves an empty cell,
//!   the last icon leaving closes the popup);
//! * a click on the chevron opens the popup under it (`xdg_popup` of the panel's layer surface, anchor rectangle = the slot over the
//!   panel's height, popup top-left = (slot left, panel bottom)); the underline follows the interaction model's own press rule, so
//!   the decision "open or close" is the underline's state after the press (the original's optimistic `PC.press`);
//! * a left/middle/right click on a cell is `Activate` / `SecondaryActivate` / the item's menu (`SystemTray::activate`,
//!   `secondaryActivate`, `openContextMenu`); every call that may raise a window first asks `xdg_activation_v1` for a token and gives
//!   it to the item with `ProvideXdgActivationToken`; the wheel is `Scroll` without a token;
//! * the item's menu is a second popup (child of the grid popup) next to the cell, drawn with `menu.rs`.
//!
//! No timers anywhere: every change is an event (host, compositor, pointer).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::shm::slot::SlotPool;
use wayland_client::protocol::{wl_seat::WlSeat, wl_surface::WlSurface};
use wayland_client::QueueHandle;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::grid::{Grid, IconCache, Look, Shape};
use super::menu::{Fonts, MenuEvent, MenuView, Pick};
use super::popup::{default_adjust, Parent, PictureError, Place, PopupGlobals, PopupSurface, TokenData};
use super::{Action, Host, HostEvent, ItemData, LiveItem};
use crate::data::markup;
use crate::data::sessionconfig::SessionConfig;
use crate::geometry;
use crate::items::tray::{chosen_item, chosen_key, TrayEntry, TrayEvent, TrayModel};
use crate::layout::Rect;
use crate::log;
use crate::wayland::app::App;
use crate::wayland::drag::DragScroll;
use crate::wayland::input::{Button, Ev};
use crate::wayland::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

/// A click on the chevron as the panel reports it: `open` is the underline's state after the press.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrayClick {
    pub open: bool,
    /// the tray slot, panel logical px
    pub slot: Rect,
}

/// What a click is waiting for: the activation token.
#[derive(Clone, Debug)]
enum Then {
    /// `click`: the number of a click that asked to activate, `None` for the other actions
    Act { key: String, action: Action, x: i32, y: i32, click: Option<u64> },
    MenuClick { key: String, path: String, id: i32 },
}

/// The click that asked an item to activate: whose it was, its number and where its menu would open.
struct Asked {
    key: String,
    click: u64,
    origin: Origin,
}

/// A press that has not been released yet (the click is the release over the same target).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
    button: Option<(ButtonKey, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonKey {
    Left,
    Right,
}

impl ButtonKey {
    fn of(b: Button) -> ButtonKey {
        match b {
            Button::Left => ButtonKey::Left,
            Button::Right => ButtonKey::Right,
        }
    }
}

impl Held {
    /// A press over `target`.
    fn press(&mut self, button: Button, target: Option<usize>) {
        self.button = target.map(|t| (ButtonKey::of(button), t));
    }

    /// A release over `target`: the click, when it is the same button over the same target.
    fn release(&mut self, button: Button, target: Option<usize>) -> Option<usize> {
        let held = self.button.take()?;
        (held.0 == ButtonKey::of(button) && Some(held.1) == target).then_some(held.1)
    }

    fn cancel(&mut self) {
        self.button = None;
    }
}

/// The part of a wheel notch not yet sent to the icon under the pointer, per axis.
#[derive(Default)]
struct Wheel {
    v: f64,
    h: f64,
}

impl Wheel {
    fn reset(&mut self) {
        self.v = 0.0;
        self.h = 0.0;
    }
}

/// Changes the open menu list; a held button is let go when the rows are others afterwards: its release is not a click on what stands
/// there now.
fn change_rows<T>(view: &mut MenuView, held: &mut Held, change: impl FnOnce(&mut MenuView) -> T) -> T {
    let before = view.row_ids();
    let out = change(view);
    if view.row_ids() != before {
        held.cancel();
    }
    out
}

/// The same for the open grid (`Grid::sync`): a held button is let go when its cell holds another icon afterwards, or none. Its release
/// is not a click on the program that took the cell. The part of a wheel notch made over an icon is dropped the same way: it is not
/// sent to the one that took the hovered cell.
fn change_cells(grid: &mut Grid, held: &mut Held, wheel: &mut Wheel, keys: &[String]) -> (bool, Shape) {
    let pressed = held.button.map(|(_, cell)| cell);
    let key = |grid: &Grid| pressed.and_then(|cell| grid.key_at(cell)).map(str::to_string);
    let before = key(grid);
    let hovered = grid.hover().and_then(|cell| grid.key_at(cell).map(|key| (cell, key.to_string())));
    let out = grid.sync(keys);
    if key(grid) != before {
        held.cancel();
    }
    if hovered.is_some_and(|(cell, key)| grid.key_at(cell) != Some(key.as_str())) {
        wheel.reset();
    }
    out
}

/// The tooltip of a cell: its item, its rectangle (none while the popup has no place yet) and the item's lines.
struct CellTip {
    key: String,
    anchor: Option<(i32, i32, i32, i32)>,
    text: String,
}

/// What the tooltip was told last about the cell under the pointer: the item and its text.
#[derive(Default)]
struct ToldTip(Option<(String, String)>);

impl ToldTip {
    /// The pointer was on the item `before` and is on `now` (it moved, or the items changed under it). Another item: the old one's leave
    /// and the new one's enter. The same item: its text when it is not the one told last; that is no hover, so the delay of a tooltip
    /// that waits goes on.
    fn change(&mut self, panel: u32, before: Option<&str>, now: Option<CellTip>) -> Vec<TipChange> {
        if let Some(tip) = now.as_ref().filter(|tip| before == Some(tip.key.as_str())) {
            return self.text(panel, tip).into_iter().collect();
        }
        let mut out = Vec::new();
        if let Some(key) = before {
            self.0 = None;
            out.push(TipChange::Leave { panel, key: key.to_string() });
        }
        if let Some(CellTip { key, anchor: Some(anchor), text }) = now {
            self.0 = Some((key.clone(), text.clone()));
            out.push(TipChange::Enter { panel, key, anchor, text });
        }
        out
    }

    fn text(&mut self, panel: u32, tip: &CellTip) -> Option<TipChange> {
        let (_, told) = self.0.as_mut().filter(|(key, told)| *key == tip.key && *told != tip.text)?;
        told.clone_from(&tip.text);
        Some(TipChange::Text { panel, key: tip.key.clone(), text: tip.text.clone() })
    }
}

struct GridPopup {
    panel: u32,
    surface: PopupSurface,
    grid: Grid,
    held: Held,
    /// the layer surface and anchor the popup hangs from (for `reposition`)
    place: Place,
    reposition: u32,
    /// where the compositor put the popup (`xdg_popup.configure`), in the panel window's logical px: the tooltip anchors need it
    placed: Option<(i32, i32, i32, i32)>,
    wheel: Wheel,
    tip: ToldTip,
}

struct MenuPopup {
    key: String,
    path: String,
    surface: PopupSurface,
    view: MenuView,
    held: Held,
    drag: Option<DragScroll>,
    /// the panel the menu belongs to (`remove_panel` closes it with the panel)
    panel: u32,
    anchor: MenuAnchor,
    parent: MenuParent,
}

/// What the menu's anchor rectangle is: a cell of the open grid, or (the grid already closed) the fixed place under the chevron.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAnchor {
    Cell(usize),
    Place(Place),
}

/// What a menu asked for hangs from, decided when it is asked for.
#[derive(Clone, Debug)]
enum MenuParent {
    /// a child of the grid popup, next to a cell
    Cell(usize),
    /// a child of the panel's layer surface under the chevron: the grid is gone (an `Activate` that failed after the click closed it)
    Panel { layer: ZwlrLayerSurfaceV1, scale120: u32, place: Place },
}

fn same_menu_parent(open: &MenuParent, requested: &MenuParent) -> bool {
    match (open, requested) {
        (MenuParent::Cell(a), MenuParent::Cell(b)) => a == b,
        (MenuParent::Panel { layer: a, scale120: sa, place: pa }, MenuParent::Panel { layer: b, scale120: sb, place: pb }) => a == b && sa == sb && pa == pb,
        _ => false,
    }
}

/// A menu asked for and not yet answered: opened when its layout arrives.
struct PendingMenu {
    key: String,
    panel: u32,
    parent: MenuParent,
    /// the number of the fetch ([`Host::fetch_menu`]): only its own failure ends the wait
    request: u64,
    /// when it was asked for: an application that fills its menu only after it was asked is waited for [`FILLING`] long
    asked: Instant,
    /// It was answered with an empty menu; until the first answer the limit is the host's (`ABOUT_TO_SHOW_TIMEOUT`, `LAYOUT_TIMEOUT`).
    empty: bool,
}

/// How long after the click an empty menu may still be filled and open; later it would come up out of nowhere.
const FILLING: Duration = Duration::from_secs(2);

/// The place of a menu under a slot of the bar.
fn under_bar(slot: Rect) -> Place {
    Place { anchor_rect: (slot.x.round() as i32, 0, slot.w.round() as i32, geometry::HEIGHT as i32), anchor: Anchor::BottomLeft, gravity: Gravity::BottomRight, adjust: default_adjust() }
}

/// The panel and the grid's place of the latest click on a cell: where the context menu goes when that click's `Activate` fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub panel: u32,
    place: Place,
}

/// The wayland pieces a controller call needs (borrowed from `App` for the call).
pub struct Env<'a> {
    pub qh: &'a QueueHandle<App>,
    pub compositor: &'a CompositorState,
    pub pool: &'a mut SlotPool,
    pub wm_base: Option<&'a XdgWmBase>,
    pub viewporter: &'a WpViewporter,
    pub activation: Option<&'a XdgActivationV1>,
    pub seat: Option<WlSeat>,
    pub panels: &'a [crate::wayland::layer::Panel],
    pub outputs: &'a OutputState,
}

impl<'a> Env<'a> {
    fn globals(&self) -> Option<PopupGlobals<'_>> {
        Some(PopupGlobals { wm_base: self.wm_base?, viewporter: self.viewporter, compositor: self.compositor })
    }

    /// The logical height of the screen panel `id` is on.
    fn screen_height(&self, id: u32) -> Option<i32> {
        let panel = self.panels.iter().find(|p| p.id == id)?;
        self.outputs.info(&panel.output)?.logical_size.map(|s| s.1)
    }

    pub fn panel_surface(&self, id: u32) -> Option<&'a WlSurface> {
        self.panels.iter().find(|p| p.id == id).map(|p| p.surface())
    }
}

/// What a controller call changed outside the tray.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Outcome {
    /// the popup of this panel is gone: its chevron underline goes out
    pub closed_panel: Option<u32>,
    /// tooltip facts of the grid, in order (`wayland::surfaces` shows them with the panel's own tooltip dialog)
    pub tips: Vec<TipChange>,
}

/// A tooltip fact of the grid (mockup 0.13 §4: "tooltip per cell = item Title/ToolTip, same tooltip surface as the indicators";
/// `AbstractItem.qml`'s `PlasmaCore.ToolTipArea` on every item of the hidden-items view).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TipChange {
    /// the pointer is on a cell with an item: `anchor` = the cell's rectangle in the PANEL window's logical px (the popup's configured
    /// position + the cell), `text` = the lines of the tooltip (`tip_text`), empty for an item without any text
    Enter { panel: u32, key: String, anchor: (i32, i32, i32, i32), text: String },
    /// the item under a still pointer has other lines now (empty = none any more): no hover, its tooltip only follows
    Text { panel: u32, key: String, text: String },
    /// the pointer left that cell (or the grid closed under it)
    Leave { panel: u32, key: String },
    /// a press on the grid: `ToolTipArea` hides the dialog on a press
    Press,
}

/// The controller: everything the tray remembers.
pub struct TrayCtl {
    pub host: Option<Host>,
    model: TrayModel,
    pinned: Vec<String>,
    items: HashMap<String, ItemData>,
    /// never-shown items (`HIDDEN_IDS`) that are alive: key -> (`Id`, process). They have no cell, but the dock reaches them (a click on the
    /// launcher of an application that sits in the tray without a window, `activate_item`)
    hidden: HashMap<String, (String, u32)>,
    look: Look,
    font_family: String,
    icon_theme: String,
    /// the font of the menu lists: loaded when a menu opens (and once at start / on a family change), kept while it loads; a
    /// failed load leaves `None` and the next opening tries again
    fonts: Option<Fonts>,
    cache: IconCache,
    grid: Option<GridPopup>,
    menu: Option<MenuPopup>,
    pending_menu: Option<PendingMenu>,
    /// the menu the latest press on a panel closed: the click of that press on the icon the menu hung from only closes it
    pressed_shut: Option<(String, u32, MenuParent)>,
    /// the item whose `Activate` the latest click asked for, that click's number and where it was: its menu opens there if the item
    /// refuses that click. It ends with that refusal ([`TrayCtl::take_origin`]) or with what the person does next on the tray: a click
    /// on any item, a press on a panel, the grid opened. An answer that comes later opens no menu over what was done since
    last_origin: Option<Asked>,
    /// how many clicks have asked an item to activate: the number of the latest one
    clicks: u64,
    /// an item's picture changed (a new icon or overlay, another status) since the grid was last repainted
    dirty: bool,
    tokens: HashMap<u32, Then>,
    next_id: u32,
    /// the serial of the last press / touch down: what `xdg_popup.grab` and the activation token are given
    pub serial: u32,
}

impl TrayCtl {
    pub fn new(theme_text: &str, session: &SessionConfig) -> TrayCtl {
        let mut ctl = TrayCtl {
            host: None,
            model: TrayModel::new(),
            pinned: Vec::new(),
            items: HashMap::new(),
            hidden: HashMap::new(),
            look: Look::from_theme_text(theme_text),
            font_family: session.font_family.clone(),
            icon_theme: session.icon_theme.clone(),
            fonts: None,
            cache: IconCache::default(),
            grid: None,
            menu: None,
            pending_menu: None,
            pressed_shut: None,
            last_origin: None,
            clicks: 0,
            dirty: false,
            tokens: HashMap::new(),
            next_id: 1,
            serial: 0,
        };
        ctl.load_fonts();
        ctl
    }

    pub fn set_session(&mut self, session: &SessionConfig) {
        if self.font_family != session.font_family {
            self.font_family = session.font_family.clone();
            self.fonts = None;
            self.load_fonts();
            // the open menu's elided labels were measured with the old family
            if let Some(m) = self.menu.as_mut() {
                m.view.forget_labels();
            }
        }
        let mut refreshed = 0;
        if self.icon_theme != session.icon_theme {
            self.icon_theme = session.icon_theme.clone();
            if let Some(host) = &self.host {
                host.set_icon_theme(&self.icon_theme);
                let keys: Vec<String> = self.items.keys().cloned().collect();
                refreshed = keys.len();
                host.refresh_items(&keys);
            }
        }
        log::info(
            "tray-session",
            &[
                ("font", &self.font_family),
                ("icon_theme", &self.icon_theme),
                ("refreshed", &refreshed.to_string()),
            ],
        );
    }

    /// The items a new scene is told about (a scene rebuilt for a new size or scale starts with an empty chevron): all of them, those on
    /// the bar too, since its button leaves those out itself. Told only the grid's cells, it would take another item of a pinned id for
    /// the one on the bar.
    pub fn entries_ref(&self) -> &[TrayEntry] {
        self.model.known()
    }

    pub fn items_ref(&self) -> &HashMap<String, ItemData> { &self.items }

    pub fn set_pinned(&mut self, ids: &[String]) {
        if self.pinned == ids { return; }
        self.pinned = ids.to_vec();
        self.model.set_pinned(ids);
        self.dirty = true;
    }

    pub fn is_open(&self) -> bool {
        self.grid.is_some()
    }

    /// The panel and place of the click number `click`, which asked `key` to activate; `None` when the tray was clicked or pressed since.
    pub fn origin_of(&self, key: &str, click: u64) -> Option<Origin> {
        self.last_origin.as_ref().filter(|a| a.key == key && a.click == click).map(|a| a.origin)
    }

    /// The failed `Activate` of `key` takes the place of the click it was sent for, told by its number: one click, one menu.
    fn take_origin(&mut self, key: &str, click: u64) -> Option<Origin> {
        self.last_origin.take_if(|a| a.key == key && a.click == click).map(|a| a.origin)
    }

    /// A click asks `key` to activate: it takes the next number, and its place is kept for the failure that bears it.
    fn ask_activate(&mut self, key: &str, panel: u32, place: Place) -> u64 {
        self.clicks += 1;
        self.last_origin = Some(Asked { key: key.to_string(), click: self.clicks, origin: Origin { panel, place } });
        self.clicks
    }

    pub fn owns(&self, surface: &WlSurface) -> bool {
        self.grid.as_ref().is_some_and(|g| g.surface.surface() == surface) || self.menu.as_ref().is_some_and(|m| m.surface.surface() == surface)
    }

    /// Whether `surface` is the grid of the hidden icons: the one tray window whose cells take the right button.
    pub fn owns_grid(&self, surface: &WlSurface) -> bool {
        self.grid.as_ref().is_some_and(|g| g.surface.surface() == surface)
    }

    fn keys(&self) -> Vec<String> {
        self.model.entries().iter().map(|e| e.service.clone()).collect()
    }

    fn next_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn hidden_changed(&mut self, key: &str, id: &str, pid: u32, hidden: bool) -> bool {
        if hidden { self.hidden.insert(key.to_string(), (id.to_string(), pid)).is_none() } else { self.hidden.remove(key); false }
    }

    /// Every live item, the shown ones before the never shown.
    pub fn live_items(&self) -> impl Iterator<Item = LiveItem<'_>> {
        let shown = self.items.values().map(|d| LiveItem { key: &d.key, id: &d.id, pid: d.pid });
        shown.chain(self.hidden.iter().map(|(key, (id, pid))| LiveItem { key, id, pid: *pid }))
    }

    /// The key of the live item meant by this `Id`: of the shown ones, else of the never shown, by [`chosen_key`].
    pub fn key_of(&self, id: &str) -> Option<&str> {
        chosen_key(self.items.values().map(|d| (d.key.as_str(), d.id.as_str())), id)
            .or_else(|| chosen_key(self.hidden.iter().map(|(key, (id, _))| (key.as_str(), id.as_str())), id))
    }

    /// `Activate(x, y)` of the live item `key`, shown or never shown, with the activation token of the press on panel `panel`: what a
    /// left click on its cell sends. `false` when the item is gone.
    pub fn activate_item(&mut self, env: &mut Env<'_>, key: &str, panel: u32, slot: Rect) -> bool {
        let (x, y) = ((slot.x + slot.w / 2.0).round() as i32, (slot.y + slot.h / 2.0).round() as i32);
        let Some(id) = self.live_items().find(|i| i.key == key).map(|i| i.id.to_string()) else { return false };
        log::info("tray-click", &[("item", &id), ("key", key), ("button", "dock")]);
        let click = Some(self.ask_activate(key, panel, under_bar(slot)));
        let panel_surface = env.panel_surface(panel);
        self.request_token(env, Then::Act { key: key.to_string(), action: Action::Activate, x, y, click }, panel_surface);
        true
    }

    /// The fetch `request` of the item's menu came to nothing: the click that waits for it is over. One that waits for a later fetch goes on.
    fn menu_not_read(&mut self, key: &str, request: Option<u64>) {
        self.pending_menu.take_if(|p| p.key == key && Some(p.request) == request);
    }

    fn take_pending_menu_for(&mut self, key: &str) -> Option<PendingMenu> {
        if self.pending_menu.as_ref().is_some_and(|p| p.key == key) { self.pending_menu.take() } else { None }
    }

    fn forget_item_menu(&mut self, key: &str) {
        if self.menu.as_ref().is_some_and(|m| m.key == key) {
            self.close_menu("item-gone");
        }
        if self.pending_menu.as_ref().is_some_and(|p| p.key == key) {
            self.pending_menu = None;
        }
    }

    /// One attempt to load the list font, unless it is loaded. Called by the events that start a use of it (a menu opening, a
    /// new family); a failure is logged and remembered by nothing - the next opening tries again. The paint paths never call it.
    fn load_fonts(&mut self) {
        self.load_fonts_with(&|k| std::env::var(k).ok());
    }

    fn load_fonts_with(&mut self, env: &dyn Fn(&str) -> Option<String>) {
        if self.fonts.is_some() {
            return;
        }
        match Fonts::load(env, &self.font_family) {
            Ok(f) => self.fonts = Some(f),
            Err(e) => log::error("tray-fonts-failed", &[("error", &e)]),
        }
    }

    // ------------------------------------------------------------------------------------------------ host facts

    /// The model part of a host event: the `TrayEvent` every panel's chevron must get, if any (dbusmenu facts have none).
    pub fn host_event(&mut self, event: HostEvent) -> Option<TrayEvent> {
        match event {
            HostEvent::Watcher { present } => {
                log::info("tray-watcher", &[("present", &present.to_string())]);
                None
            }
            HostEvent::Item(data) => {
                let key = data.key.clone();
                let known = self.items.contains_key(&key) || self.model.entries().iter().any(|e| e.service == key);
                let entry = data.entry();
                // told again as it was (a program that announces the same icon with every message): nothing to draw
                if self.items.get(&key).is_some_and(|old| *old == *data) { return None; }
                let hidden = TrayModel::is_hidden_id(&entry.id);
                let newly_hidden = self.hidden_changed(&key, &entry.id, data.pid, hidden);
                let state = match (known, hidden) {
                    (_, true) => "hidden",
                    (true, false) => "changed",
                    (false, false) => "added",
                };
                // a `GetAll` that returned the same properties (an item re-announcing itself) is no change on screen: no line.
                // Nor is a known item that only changes its picture or tooltip: an item that animates its icon (Demon Watcher
                // blinks busy / busy-dim about twice a second) is working normally, and a journal line per frame of it was 200
                // lines a minute. The journal gets an item's coming, going, and a change of who or what it is (id, title, status).
                let same = self.items.get(&key).is_some_and(|old| old.id == data.id && old.title == data.title && old.status == data.status);
                if (hidden && newly_hidden) || (!hidden && !same) {
                    log::info("tray-item", &[("state", state), ("id", &entry.id), ("key", &key), ("title", &entry.title), ("icon", &data.icon.name)]);
                }
                let event = if known { TrayEvent::Changed(entry) } else { TrayEvent::Added(entry) };
                // R-20: the open grid draws `shown_icon()` with the overlay over it; a new icon, attention icon, overlay or status is a
                // change on screen even though no cell moves
                if self.model.entries().iter().any(|e| e.service == key)
                    && self.items.get(&key).is_some_and(|old| {
                        old.icon != data.icon || old.attention != data.attention || old.overlay != data.overlay || old.status != data.status
                    })
                {
                    self.dirty = true;
                }
                self.model.apply(event.clone());
                self.cache.invalidate(&key);
                if hidden {
                    self.items.remove(&key);
                } else {
                    self.items.insert(key.clone(), *data);
                }
                Some(event)
            }
            HostEvent::Gone(key) => {
                self.forget_item_menu(&key);
                self.hidden.remove(&key);
                let id = self.items.remove(&key).map(|d| d.id).unwrap_or_default();
                log::info("tray-item", &[("state", "removed"), ("id", &id), ("key", &key)]);
                self.cache.invalidate(&key);
                self.model.apply(TrayEvent::Removed(key.clone()));
                Some(TrayEvent::Removed(key))
            }
            // a dbusmenu fact and a failed `Activate` are not model facts: `App::tray_host_event` routes them
            HostEvent::Menu { .. } | HostEvent::ActivateFailed { .. } => None,
        }
    }

    // ------------------------------------------------------------------------------------------------ popups

    /// Open the grid under the chevron of a panel. False when it cannot be opened (no icons, no `xdg_wm_base`).
    pub fn open_grid(&mut self, env: &mut Env<'_>, panel: u32, layer: &ZwlrLayerSurfaceV1, scale120: u32, slot: Rect) -> bool {
        if self.grid.is_some() {
            return true;
        }
        let keys = self.keys();
        if keys.is_empty() {
            return false;
        }
        let Some(globals) = env.globals() else {
            log::warn("tray-popup-unavailable", &[("reason", "no xdg_wm_base")]);
            return false;
        };
        self.make_way_for_grid();
        let grid = Grid::open(&keys);
        let (w, h) = grid.size();
        let size = (w.ceil() as u32, h.ceil() as u32);
        let place = Place {
            anchor_rect: (slot.x.round() as i32, 0, slot.w.round() as i32, geometry::HEIGHT as i32),
            anchor: Anchor::BottomLeft,
            gravity: Gravity::BottomRight,
            adjust: default_adjust(),
        };
        let id = self.next_id();
        let grab = env.seat.as_ref().map(|s| (s, self.serial));
        let surface = PopupSurface::create(&globals, env.qh, id, Parent::Layer(layer), size, &place, scale120, grab);
        log::info("tray-popup", &[("state", "open"), ("panel", &panel.to_string()), ("cells", &keys.len().to_string()), ("size", &format!("{}x{}", size.0, size.1)), ("at", &format!("{},{}", place.anchor_rect.0, geometry::HEIGHT))]);
        self.grid = Some(GridPopup { panel, surface, grid, held: Held::default(), place, reposition: 0, placed: None, wheel: Wheel::default(), tip: ToldTip::default() });
        true
    }

    /// What the clicks before it left does not outlive the opening of the grid.
    fn make_way_for_grid(&mut self) {
        // a menu left from a failed activation hangs from the panel: it goes before the grid opens (one popup at a time)
        self.close_menu("grid-opened");
        self.pending_menu = None;
        self.last_origin = None;
    }

    /// Close the menu and the grid (the child first: the protocol destroys the topmost popup first).
    pub fn close_grid(&mut self, reason: &str) -> Outcome {
        self.close_menu("grid-closed");
        self.pending_menu = None;
        // the cell under the pointer loses its tooltip with the grid
        let tips = self.tip_changes(self.grid.as_ref().and_then(|g| g.grid.hover()), None);
        let Some(g) = self.grid.take() else { return Outcome::default() };
        log::info("tray-popup", &[("state", "closed"), ("panel", &g.panel.to_string()), ("reason", reason)]);
        let panel = g.panel;
        g.surface.destroy();
        Outcome { closed_panel: Some(panel), tips }
    }

    /// A press on a panel: the grid and the menu close (the menu also when it hangs from the panel without the grid), as Qt ends
    /// its open popup on a press outside it; they are popups of this program, which the compositor ends only for a press on
    /// another program. `on_open_chevron`: the press is on the chevron of the open grid, whose click closes it (`tray_click`):
    /// closed here, the same click would open it again.
    pub fn panel_press(&mut self, on_open_chevron: bool) -> Outcome {
        self.last_origin = None;
        self.pressed_shut = self.menu.as_ref().map(|m| (m.key.clone(), m.panel, m.parent.clone()));
        if on_open_chevron {
            return Outcome::default();
        }
        self.close_grid("panel-press")
    }

    /// The tooltip facts of a hover change from cell `before` to cell `now` (`ToolTipArea`: the old area's leave, the new one's enter).
    fn tip_changes(&mut self, before: Option<usize>, now: Option<usize>) -> Vec<TipChange> {
        if before == now {
            return Vec::new();
        }
        let before = before.and_then(|c| self.grid.as_ref()?.grid.key_at(c)).map(str::to_string);
        self.tip_moved(before.as_deref(), now)
    }

    /// The tooltip facts when the pointer was on the item `before` and is on the cell `now`, whatever item that holds.
    fn tip_moved(&mut self, before: Option<&str>, now: Option<usize>) -> Vec<TipChange> {
        let Some(g) = self.grid.as_mut() else { return Vec::new() };
        let tip = now.and_then(|c| {
            let key = g.grid.key_at(c)?;
            let (x, y, w, h) = g.grid.cell_rect(c);
            let anchor = g.placed.map(|p| (p.0 + x.round() as i32, p.1 + y.round() as i32, w.round() as i32, h.round() as i32));
            Some(CellTip { key: key.to_string(), anchor, text: self.items.get(key).map(tip_text).unwrap_or_default() })
        });
        g.tip.change(g.panel, before, tip)
    }

    /// R-16: the panel (its output) is going away: the grid and the menu hung from its layer surface go first, the child before the
    /// parent (the protocol destroys the topmost popup first). `surfaces_panel_gone` does the same for the tooltip and the menu.
    pub fn panel_gone(&mut self, panel: u32) -> Outcome {
        if self.last_origin.as_ref().is_some_and(|a| a.origin.panel == panel) {
            self.last_origin = None;
        }
        if self.pending_menu.as_ref().is_some_and(|p| p.panel == panel) {
            self.pending_menu = None;
        }
        if self.menu.as_ref().is_some_and(|m| m.panel == panel) {
            self.close_menu("panel-gone");
        }
        if self.grid.as_ref().is_some_and(|g| g.panel == panel) {
            return self.close_grid("panel-gone");
        }
        Outcome::default()
    }

    fn close_menu(&mut self, reason: &str) {
        if let Some(m) = self.menu.take() {
            log::info("tray-menu", &[("state", "closed"), ("key", &m.key), ("reason", reason)]);
            m.surface.destroy();
        }
    }

    /// Repaint the grid popup. One whose picture cannot be made closes, with what hangs from it.
    #[must_use]
    fn draw_grid(&mut self, env: &mut Env<'_>) -> Outcome {
        let Some(g) = self.grid.as_mut() else { return Outcome::default() };
        let (grid, look, items, cache) = (&g.grid, &self.look, &self.items, &mut self.cache);
        let sent = g.surface.present(env.qh, env.pool, |pm, dpr| grid.paint(pm, dpr, look, items, cache));
        if picture_lost("grid", sent) { self.close_grid("picture-failed") } else { Outcome::default() }
    }

    /// Repaint the grid popup after `tips`, the tooltip changes of what is repainted: those of its closing, if it closes, follow them.
    fn draw_grid_after(&mut self, env: &mut Env<'_>, mut tips: Vec<TipChange>) -> Outcome {
        let drawn = self.draw_grid(env);
        tips.extend(drawn.tips);
        Outcome { tips, ..drawn }
    }

    /// Repaint the menu popup. One whose picture cannot be made closes.
    fn draw_menu(&mut self, env: &mut Env<'_>) {
        let Some(m) = self.menu.as_mut() else { return };
        let size = m.surface.size();
        let (view, look, fonts) = (&mut m.view, &self.look, &mut self.fonts);
        let sent = m.surface.present(env.qh, env.pool, |pm, dpr| view.paint(pm, dpr, (f64::from(size.0), f64::from(size.1)), look, fonts.as_mut()));
        if picture_lost("menu", sent) {
            self.close_menu("picture-failed");
        }
    }

    /// `xdg_surface.configure` of a popup: the first one lets the picture out.
    #[must_use]
    pub fn configured(&mut self, env: &mut Env<'_>, id: u32) -> Outcome {
        if let Some(g) = self.grid.as_mut().filter(|g| g.surface.id == id) {
            let first = !g.surface.is_configured();
            g.surface.mark_configured();
            if first {
                log::info("tray-popup", &[("state", "mapped"), ("cells", &self.model.entries().len().to_string())]);
            }
            return self.draw_grid(env);
        }
        if let Some(m) = self.menu.as_mut().filter(|m| m.surface.id == id) {
            m.surface.mark_configured();
            self.draw_menu(env);
        }
        Outcome::default()
    }

    /// The frame callback of a popup: a picture that could not be sent is painted again, from the state as it is now. A callback of a
    /// popup that is gone finds nobody.
    #[must_use]
    pub fn frame_done(&mut self, env: &mut Env<'_>, id: u32, wait: u32) -> Outcome {
        let owes = |s: &mut PopupSurface| s.id == id && s.frame_done(wait);
        if self.grid.as_mut().is_some_and(|g| owes(&mut g.surface)) {
            return self.draw_grid(env);
        }
        if self.menu.as_mut().is_some_and(|m| owes(&mut m.surface)) {
            self.draw_menu(env);
        }
        Outcome::default()
    }

    /// `xdg_popup.configure`: where the compositor put it (logged: the bench checks the position).
    pub fn placed(&mut self, id: u32, rect: (i32, i32, i32, i32)) {
        let what = if let Some(g) = self.grid.as_mut().filter(|g| g.surface.id == id) {
            g.placed = Some(rect);
            "grid"
        } else {
            "menu"
        };
        log::info("tray-popup-placed", &[("popup", what), ("x", &rect.0.to_string()), ("y", &rect.1.to_string()), ("w", &rect.2.to_string()), ("h", &rect.3.to_string())]);
    }

    /// `xdg_popup.repositioned`: update placed size so subsequent tooltip anchors aren't stale.
    pub fn repositioned(&mut self, id: u32, token: u32) {
        if let Some(g) = self.grid.as_mut().filter(|g| g.surface.id == id) {
            let (w, h) = g.surface.size();
            let rect = match g.placed {
                Some((x, y, _, _)) => (x, y, w as i32, h as i32),
                None => (g.place.anchor_rect.0, geometry::HEIGHT as i32, w as i32, h as i32),
            };
            g.placed = Some(rect);
            log::info(
                "tray-popup-repositioned",
                &[
                    ("popup", "grid"),
                    ("token", &token.to_string()),
                    ("x", &rect.0.to_string()),
                    ("y", &rect.1.to_string()),
                    ("w", &rect.2.to_string()),
                    ("h", &rect.3.to_string()),
                ],
            );
        } else if let Some(m) = self.menu.as_mut().filter(|m| m.surface.id == id) {
            let (w, h) = m.surface.size();
            log::info(
                "tray-popup-repositioned",
                &[("popup", "menu"), ("token", &token.to_string()), ("w", &w.to_string()), ("h", &h.to_string())],
            );
        }
    }

    /// The compositor dismissed a popup (a click outside, the parent went).
    pub fn done(&mut self, id: u32) -> Outcome {
        if self.menu.as_ref().is_some_and(|m| m.surface.id == id) {
            self.close_menu("done");
            return Outcome::default();
        }
        if self.grid.as_ref().is_some_and(|g| g.surface.id == id) {
            return self.close_grid("done");
        }
        Outcome::default()
    }

    /// The model changed while the grid is open: follow it.
    pub fn follow_model(&mut self, env: &mut Env<'_>) -> Outcome {
        let keys = self.keys();
        let dirty = std::mem::take(&mut self.dirty);
        if self.grid.is_none() {
            return Outcome::default();
        }
        if keys.is_empty() {
            return self.close_grid("empty");
        }
        let mut grew = false;
        let mut changed = dirty;
        let mut tips = Vec::new();
        if let Some(g) = self.grid.as_mut() {
            let hovered = g.grid.hover().and_then(|cell| Some((cell, g.grid.key_at(cell)?.to_string())));
            let (c, shape) = change_cells(&mut g.grid, &mut g.held, &mut g.wheel, &keys);
            changed |= c;
            grew = shape == Shape::Grown;
            // the item under a still pointer went away: its tooltip goes with it, and one that took its cell shows its own; an item that
            // stayed may have another text
            if let Some((cell, key)) = hovered {
                tips = self.tip_moved(Some(&key), Some(cell));
            }
        }
        if grew {
            let ok = match (self.grid.as_mut(), env.globals()) {
                (Some(g), Some(globals)) => {
                    let (w, h) = g.grid.size();
                    g.reposition += 1;
                    g.surface.resize(&globals, env.qh, (w.ceil() as u32, h.ceil() as u32), &g.place, g.reposition)
                }
                _ => false,
            };
            if !ok {
                let closed = self.close_grid("resize-unsupported");
                tips.extend(closed.tips);
                return Outcome { tips, ..closed };
            }
        }
        if changed {
            return self.draw_grid_after(env, tips);
        }
        Outcome { closed_panel: None, tips }
    }

    // ------------------------------------------------------------------------------------------------ input

    /// One input event over a popup surface.
    pub fn input(&mut self, env: &mut Env<'_>, surface: &WlSurface, ev: Ev) -> Outcome {
        if self.menu.as_ref().is_some_and(|m| m.surface.surface() == surface) {
            return self.menu_input(env, ev);
        } else if self.grid.as_ref().is_some_and(|g| g.surface.surface() == surface) {
            return self.grid_input(env, ev);
        }
        Outcome::default()
    }

    fn grid_input(&mut self, env: &mut Env<'_>, ev: Ev) -> Outcome {
        let Some(g) = self.grid.as_mut() else { return Outcome::default() };
        let cell = |g: &GridPopup, pos: (f64, f64)| g.grid.cell_at(pos.0, pos.1);
        match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => {
                let c = cell(g, pos);
                let before = g.grid.hover();
                if g.grid.set_hover(c) {
                    if before != c {
                        g.wheel.reset();
                    }
                    let tips = self.tip_changes(before, c);
                    return self.draw_grid_after(env, tips);
                }
            }
            Ev::Leave => {
                let before = g.grid.hover();
                let pressed_changed = g.grid.set_pressed(None);
                if g.grid.set_hover(None) {
                    g.wheel.reset();
                    let tips = self.tip_changes(before, None);
                    return self.draw_grid_after(env, tips);
                }
                if pressed_changed { return self.draw_grid(env); }
            }
            Ev::Cancel => {
                g.held.cancel();
                let pressed_changed = g.grid.set_pressed(None);
                g.wheel.reset();
                if pressed_changed { return self.draw_grid(env); }
            }
            // `StatusNotifierItem.qml:77-85`: both axes, each only when its `angleDelta` is not 0
            Ev::Wheel { steps, pos } => scroll_cell(g, self.host.as_ref(), pos, steps, "vertical"),
            Ev::WheelX { steps, pos } => scroll_cell(g, self.host.as_ref(), pos, steps, "horizontal"),
            Ev::Button { button, down: true, pos } => {
                let c = cell(g, pos);
                g.held.press(button, c);
                let tips = vec![TipChange::Press];
                if g.grid.set_pressed(c) { return self.draw_grid_after(env, tips); }
                return Outcome { closed_panel: None, tips };
            }
            Ev::Button { button, down: false, pos } => {
                let c = cell(g, pos);
                let clicked = g.held.release(button, c);
                if g.grid.set_pressed(None) {
                    let drawn = self.draw_grid(env);
                    if drawn.closed_panel.is_some() {
                        return drawn; // the cell went with the grid
                    }
                }
                if let Some(clicked) = clicked {
                    return self.cell_click(env, clicked, button);
                }
            }
        }
        Outcome::default()
    }

    /// A click on a cell (`SystemTray::activate` and friends).
    fn cell_click(&mut self, env: &mut Env<'_>, cell: usize, button: Button) -> Outcome {
        // a click of its own, not the one whose press on the bar closed a menu
        self.pressed_shut = None;
        let Some(g) = self.grid.as_ref() else { return Outcome::default() };
        let Some(key) = g.grid.key_at(cell).map(str::to_string) else { return Outcome::default() };
        let (cx, cy) = {
            let (x, y, w, h) = g.grid.cell_rect(cell);
            // the item gets the icon's position (the stock tray passes the icon's global position): panel logical px, popup origin + cell centre
            (g.place.anchor_rect.0 + (x + w / 2.0) as i32, geometry::HEIGHT as i32 + (y + h / 2.0) as i32)
        };
        let panel = g.panel;
        let place = g.place;
        self.click_item(env, &key, button, cx, cy, panel, MenuParent::Cell(cell), place, true)
    }

    /// The same action path serves a popup cell and an inline SNI view.
    fn click_item(&mut self, env: &mut Env<'_>, key: &str, button: Button, cx: i32, cy: i32, panel: u32, parent: MenuParent, place: Place, close_grid: bool) -> Outcome {
        let Some((action, click)) = self.click_asks(key, button, panel, parent, place) else { return Outcome::default() };
        let panel_surface = env.panel_surface(panel);
        self.request_token(env, Then::Act { key: key.to_string(), action, x: cx, y: cy, click }, panel_surface);
        if close_grid { self.close_grid("activated") } else { Outcome::default() }
    }

    /// What a click on an item asks for: the action to send to its program, with the click's number when that is `Activate`, or `None`
    /// when the item is gone or its menu was asked for here.
    fn click_asks(&mut self, key: &str, button: Button, panel: u32, parent: MenuParent, place: Place) -> Option<(Action, Option<u64>)> {
        let item = self.items.get(key)?;
        let menu_path = item.menu.clone();
        let item_is_menu = item.item_is_menu;
        self.last_origin = None;
        log::info("tray-click", &[("item", &item.id), ("key", key), ("button", button.as_str())]);
        let wants_menu = button == Button::Right || (button == Button::Left && item_is_menu);
        if wants_menu && let Some(path) = menu_path {
            self.request_menu(key, &path, panel, parent);
            return None;
        }
        let action = match (button, wants_menu) {
            (_, true) => Action::ContextMenu,
            _ => Action::Activate,
        };
        let click = (action == Action::Activate).then(|| self.ask_activate(key, panel, place));
        Some((action, click))
    }

    pub fn inline_click(&mut self, env: &mut Env<'_>, id: &str, panel: u32, layer: &ZwlrLayerSurfaceV1, scale120: u32, slot: Rect, button: Button) {
        let Some(key) = chosen_item(&self.items, id).map(|d| d.key.clone()) else { return };
        let place = under_bar(slot);
        let parent = MenuParent::Panel { layer: layer.clone(), scale120, place };
        let x = (slot.x + slot.w / 2.0).round() as i32;
        let y = (slot.y + slot.h / 2.0).round() as i32;
        self.click_item(env, &key, button, x, y, panel, parent, place, false);
    }

    /// Ask the compositor for an activation token for `then`; without the protocol the action goes out without one.
    fn request_token(&mut self, env: &mut Env<'_>, then: Then, surface: Option<&WlSurface>) {
        let (Some(activation), Some(seat)) = (env.activation, env.seat.as_ref()) else {
            log::warn("tray-token", &[("state", "unavailable")]);
            self.run(then, None);
            return;
        };
        let request = self.next_id();
        let token = activation.get_activation_token(env.qh, TokenData { request });
        token.set_serial(self.serial, seat);
        if let Some(surface) = surface {
            token.set_surface(surface);
        }
        token.commit();
        log::info("tray-token", &[("state", "requested"), ("request", &request.to_string())]);
        self.tokens.insert(request, then);
    }

    /// `xdg_activation_token_v1.done`.
    pub fn token_done(&mut self, request: u32, token: String) {
        let Some(then) = self.tokens.remove(&request) else { return };
        log::info("tray-token", &[("state", "done"), ("request", &request.to_string()), ("length", &token.len().to_string())]);
        self.run(then, Some(token));
    }

    fn run(&mut self, then: Then, token: Option<String>) {
        let Some(host) = self.host.as_ref() else { return };
        match then {
            Then::Act { key, action, x, y, click } => {
                log::info("tray-act", &[("key", &key), ("action", action_name(action)), ("token", if token.is_some() { "yes" } else { "no" })]);
                host.act(&key, action, x, y, click, token);
            }
            Then::MenuClick { key, path, id } => {
                log::info("tray-menu-click", &[("key", &key), ("id", &id.to_string()), ("token", if token.is_some() { "yes" } else { "no" })]);
                host.click_menu(&key, &path, id, token);
            }
        }
    }

    // ------------------------------------------------------------------------------------------------ menu

    /// A dbusmenu fact.
    pub fn menu_event(&mut self, env: &mut Env<'_>, key: &str, event: MenuEvent) {
        match event {
            MenuEvent::Layout { parent: 0, layout } if self.menu.is_none() => {
                let Some(pending) = self.take_pending_menu_for(key) else { return };
                self.open_menu(env, pending, layout);
            }
            MenuEvent::Layout { parent, layout } => {
                if let Some(m) = self.menu.as_mut().filter(|m| m.key == key) {
                    change_rows(&mut m.view, &mut m.held, |view| view.apply(parent, layout));
                    self.refit_menu(env);
                }
            }
            MenuEvent::Failed { parent, request, error } => {
                log::warn("tray-menu", &[("state", "failed"), ("key", key), ("parent", &parent.to_string()), ("error", &error)]);
                self.menu_not_read(key, request);
                if self.menu.as_mut().filter(|m| m.key == key).is_some_and(|m| change_rows(&mut m.view, &mut m.held, |view| view.read_failed(parent, request))) {
                    self.refit_menu(env);
                }
            }
            MenuEvent::Changed => {
                // the menu awaited for a click was empty and is filled now
                if self.menu.is_none()
                    && let Some(p) = self.pending_menu.take_if(|p| p.key == key)
                    && (!p.empty || p.asked.elapsed() < FILLING)
                    && let (Some(host), Some(path)) = (self.host.as_ref(), self.items.get(key).and_then(|i| i.menu.clone()))
                {
                    host.refresh_awaited_menu(key, &path, p.request);
                    self.pending_menu = Some(p);
                    return;
                }
                // the item says its menu changed: ask again for the root, the open list keeps its place
                if self.menu.as_ref().is_some_and(|m| m.key == key)
                    && let (Some(host), Some(m)) = (self.host.as_ref(), self.menu.as_ref())
                {
                    host.refresh_menu(key, &m.path);
                }
            }
        }
    }

    fn menu_size(&mut self, view: &MenuView) -> (u32, u32) {
        let w = view.width(self.fonts.as_mut());
        (w.ceil() as u32, view.window_height())
    }

    fn open_menu(&mut self, env: &mut Env<'_>, pending: PendingMenu, layout: super::menu::MenuItem) {
        let mut view = MenuView::new(layout);
        view.set_limit(crate::wayland::menu_view::limit(env.screen_height(pending.panel)));
        if view.is_empty() {
            log::info("tray-menu", &[("state", "empty"), ("key", &pending.key)]);
            // nothing in it yet: the application's word that it changed (`Changed`) reads it again
            self.pending_menu = Some(PendingMenu { empty: true, ..pending }).filter(|p| p.asked.elapsed() < FILLING);
            return;
        }
        self.load_fonts();
        let size = self.menu_size(&view);
        let Some(globals) = env.globals() else { return };
        let Some(path) = self.items.get(&pending.key).and_then(|i| i.menu.clone()) else { return };
        let id = self.next_id();
        let grab = env.seat.as_ref().map(|s| (s, self.serial));
        let (surface, anchor) = match &pending.parent {
            MenuParent::Cell(cell) => {
                let Some(g) = self.grid.as_ref() else { return };
                let place = cell_place(&g.grid, *cell);
                let scale120 = (g.surface.dpr() * 120.0).round() as u32;
                (PopupSurface::create(&globals, env.qh, id, Parent::Popup(g.surface.xdg()), size, &place, scale120, grab), MenuAnchor::Cell(*cell))
            }
            MenuParent::Panel { layer, scale120, place } => {
                if self.grid.is_some() {
                    // the grid was opened again while the layout was on its way: that popup wins
                    return;
                }
                (PopupSurface::create(&globals, env.qh, id, Parent::Layer(layer), size, place, *scale120, grab), MenuAnchor::Place(*place))
            }
        };
        log::info("tray-menu", &[("state", "open"), ("key", &pending.key), ("rows", &view.rows().len().to_string()), ("size", &format!("{}x{}", size.0, size.1))]);
        self.menu = Some(MenuPopup { key: pending.key, path, surface, view, held: Held::default(), drag: None, panel: pending.panel, anchor, parent: pending.parent });
    }

    /// `SystemTray::openContextMenu`: the item's dbusmenu when it has one (`StatusNotifierItemSource::contextMenu` -> `updateMenu`), else
    /// `ContextMenu(x, y)` with a token (`systemtray.cpp:553-581`).
    fn open_context_menu(&mut self, env: &mut Env<'_>, key: &str, x: i32, y: i32, panel: u32, parent: MenuParent) {
        let Some(item) = self.items.get(key) else { return };
        match (item.menu.clone(), self.host.as_ref()) {
            (Some(path), Some(_)) => self.request_menu(key, &path, panel, parent),
            // the stock tray passes no window (`xdgActivationToken(nullptr, {})`): no surface goes with the request
            _ => self.request_token(env, Then::Act { key: key.to_string(), action: Action::ContextMenu, x, y, click: None }, None),
        }
    }

    fn request_menu(&mut self, key: &str, path: &str, panel: u32, parent: MenuParent) {
        if self.pressed_shut.take().is_some_and(|(k, p, from)| k == key && p == panel && same_menu_parent(&from, &parent)) {
            return;
        }
        if let Some(menu) = self.menu.as_ref() {
            let toggle = menu.key == key && menu.panel == panel && same_menu_parent(&menu.parent, &parent);
            self.close_menu(if toggle { "toggle" } else { "other-item" });
            if toggle {
                self.pending_menu = None;
                return;
            }
        }
        if let Some(host) = self.host.as_ref() {
            let request = host.fetch_menu(key, path, 0);
            self.pending_menu = Some(PendingMenu { key: key.to_string(), panel, parent, request, asked: Instant::now(), empty: false });
        }
    }

    /// `Activate` of the latest click was answered with an error: "on error try to invoke the context menu, a workaround primarily for
    /// apps using libappindicator" (`systemtray.cpp` `activate`, the single-shot `activateResult` connection). The grid closed with the
    /// click, so the menu hangs from the panel under the chevron, where the grid was (deviation M-RV-F2-1).
    pub fn activate_failed(&mut self, env: &mut Env<'_>, key: &str, click: u64, x: i32, y: i32, layer: &ZwlrLayerSurfaceV1, scale120: u32) {
        let Some(origin) = self.take_origin(key, click) else { return };
        log::info("tray-activate-failed", &[("key", key)]);
        self.open_context_menu(env, key, x, y, origin.panel, MenuParent::Panel { layer: layer.clone(), scale120, place: origin.place });
    }

    /// The list changed (a layout answer, a submenu entered or left): new size when the rows differ, then repaint. A menu whose window
    /// cannot take the new size closes, as the grid does.
    fn refit_menu(&mut self, env: &mut Env<'_>) {
        if let Some(m) = self.menu.as_mut() { m.drag = None; }
        let Some(view) = self.menu.as_ref().map(|m| m.view.clone()) else { return };
        let size = self.menu_size(&view);
        let Some(globals) = env.globals() else { return };
        let Some(m) = self.menu.as_mut() else { return };
        if m.surface.size() != size {
            let place = match m.anchor {
                MenuAnchor::Cell(cell) => {
                    let Some(g) = self.grid.as_ref() else { return };
                    cell_place(&g.grid, cell)
                }
                MenuAnchor::Place(place) => place,
            };
            if !m.surface.resize(&globals, env.qh, size, &place, 1) {
                self.close_menu("resize-unsupported");
                return;
            }
        }
        m.view.set_window_width(m.surface.size().0);
        self.draw_menu(env);
    }

    fn menu_input(&mut self, env: &mut Env<'_>, ev: Ev) -> Outcome {
        let Some(m) = self.menu.as_mut() else { return Outcome::default() };
        m.view.set_window_width(m.surface.size().0);
        match ev {
            Ev::Enter(pos) | Ev::Motion(pos) => {
                if let Ev::Motion(_) = ev
                    && let Some((want,began)) = m.drag.as_mut().and_then(|drag| drag.moved_to(pos.1)) {
                    if began { m.held.cancel(); }
                    let light_changed = m.view.point_at(None);
                    if m.view.scroll_to(want) || light_changed { self.draw_menu(env); }
                    return Outcome::default();
                }
                if m.view.point_at(Some(pos)) {
                    self.draw_menu(env);
                }
            }
            Ev::Leave => {
                m.drag = None;
                if m.view.point_at(None) {
                    self.draw_menu(env);
                }
            }
            Ev::Cancel => { m.drag = None; m.held.cancel(); }
            Ev::Wheel { steps, pos } => {
                let light_changed = m.view.point_at(Some(pos));
                let moved = m.view.scroll_by(steps);
                if moved { m.held.cancel(); }
                if moved || light_changed { self.draw_menu(env); }
            }
            Ev::WheelX { .. } => {}
            Ev::Button { button, down: true, pos } => {
                let row = m.view.row_at(pos);
                m.held.press(button, row);
                if button == Button::Left {
                    m.drag = m.view.scrolls().then(|| DragScroll::begin(pos.1, m.view.scroll()));
                }
            }
            Ev::Button { button, down: false, pos } => {
                if button == Button::Left && m.drag.take().is_some_and(|drag| drag.scrolling()) { return Outcome::default(); }
                let row = m.view.row_at(pos);
                let Some(clicked) = m.held.release(button, row) else { return Outcome::default() };
                if button != Button::Left {
                    return Outcome::default();
                }
                match m.view.pick(clicked) {
                    Pick::Nothing => {}
                    Pick::Click(id) => {
                        let (key, path) = (m.key.clone(), m.path.clone());
                        let panel_surface = env.panel_surface(m.panel);
                        self.request_token(env, Then::MenuClick { key, path, id }, panel_surface);
                        // the menu is done: both popups go, and the chevron's underline with the grid (the caller sees `closed_panel`)
                        return self.close_grid("menu-clicked");
                    }
                    Pick::Enter(id) => {
                        let (key, path) = (m.key.clone(), m.path.clone());
                        let has_children = !m.view.current().children.is_empty();
                        if let Some(host) = self.host.as_ref() {
                            m.view.awaits(id, host.fetch_menu(&key, &path, id));
                        }
                        if has_children {
                            self.refit_menu(env);
                        }
                    }
                    Pick::Back => self.refit_menu(env),
                }
            }
        }
        Outcome::default()
    }
}

/// Tell the journal of a picture that did not go out: true = it cannot be made at all, and the popup is to be closed.
fn picture_lost(popup: &str, sent: Result<(), PictureError>) -> bool {
    let (lost, error) = match sent {
        Ok(()) => return false,
        Err(PictureError::Busy) => (false, "every buffer is still held".to_owned()),
        Err(PictureError::Failed(e)) => (true, e),
    };
    log::error("tray-paint-failed", &[("popup", popup), ("error", &error)]);
    lost
}

/// The tooltip lines of an item (`StatusNotifierItem.qml:19-22`): `text` = `Title`, else `ToolTipTitle`; the dialog's main text is the
/// `ToolTipTitle` when it differs from `text`, its sub text the `ToolTipSubTitle`. The grid draws no label under the icon (mockup 0.13), so
/// the tooltip carries `text` as its first line. Markup (`Text.AutoText`) is reduced to its text.
pub fn tip_text(item: &ItemData) -> String {
    let text = if item.title.is_empty() { item.tooltip_title.as_str() } else { item.title.as_str() };
    let mut lines = vec![markup::lines(text)];
    if !item.tooltip_title.is_empty() && item.tooltip_title != text {
        lines.push(markup::lines(&item.tooltip_title));
    }
    if !item.tooltip_text.is_empty() {
        lines.push(markup::lines(&item.tooltip_text));
    }
    lines.retain(|l| !l.trim().is_empty());
    lines.join("\n")
}

/// The menu next to a cell: its top-right corner, growing down and to the right.
fn cell_place(grid: &Grid, cell: usize) -> Place {
    let (cx, cy, cw, ch) = grid.cell_rect(cell);
    Place { anchor_rect: (cx as i32, cy as i32, cw as i32, ch as i32), anchor: Anchor::TopRight, gravity: Gravity::BottomRight, adjust: default_adjust() }
}

/// `angleDelta` of a wheel event of `steps` notches (one notch = 120), accumulating fractional steps in `acc`
/// and firing discrete step notches (multiples of 120) to prevent uncoalesced D-Bus message storms.
fn scroll_delta(acc: &mut f64, steps: f64) -> Option<i32> {
    if steps.is_nan() || !steps.is_finite() || steps == 0.0 {
        return None;
    }
    if acc.is_nan() || !acc.is_finite() {
        *acc = 0.0;
    }
    *acc += steps * 120.0;
    const EPS: f64 = 1e-6;
    let notches = if *acc >= 120.0 - EPS {
        ((*acc + EPS) / 120.0).floor() as i32
    } else if *acc <= -120.0 + EPS {
        ((*acc - EPS) / 120.0).ceil() as i32
    } else {
        0
    };
    if notches != 0 {
        let delta = notches * 120;
        *acc -= delta as f64;
        if (*acc).abs() < EPS {
            *acc = 0.0;
        }
        Some(delta)
    } else {
        None
    }
}

fn scroll_cell(g: &mut GridPopup, host: Option<&Host>, pos: (f64, f64), steps: f64, orientation: &str) {
    let acc = if orientation == "horizontal" { &mut g.wheel.h } else { &mut g.wheel.v };
    let (Some(delta), Some(host)) = (scroll_delta(acc, steps), host) else { return };
    if let Some(c) = g.grid.cell_at(pos.0, pos.1)
        && let Some(key) = g.grid.key_at(c)
    {
        log::info("tray-scroll", &[("key", key), ("steps", &steps.to_string()), ("orientation", orientation)]);
        host.scroll(key, delta, orientation);
    }
}

fn action_name(a: Action) -> &'static str {
    match a {
        Action::Activate => "Activate",
        Action::Secondary => "SecondaryActivate",
        Action::ContextMenu => "ContextMenu",
    }
}

// ---------------------------------------------------------------------------------------------------------------
// glue into App
// ---------------------------------------------------------------------------------------------------------------

use std::sync::Arc;

use calloop::channel::{self, Channel};
use calloop::LoopHandle;

use crate::wayland::layer::DrawEnv;
use crate::wayland::input::Source;

impl App {
    /// Start the host on the session bus: its facts reach the loop through a channel (the loop wakes per fact, nothing polls).
    pub(crate) fn tray_start(&mut self, handle: &LoopHandle<'static, App>) {
        let (tx, rx): (_, Channel<HostEvent>) = channel::channel();
        let inserted = handle.insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(ev) = event {
                app.tray_host_event(ev);
            }
        });
        if let Err(e) = inserted {
            log::error("tray-host-failed", &[("error", &e.to_string())]);
            return;
        }
        let tx = std::sync::Mutex::new(tx);
        let emit: super::Emit = Arc::new(move |ev| {
            if let Ok(tx) = tx.lock() {
                // the loop is gone only when the process is stopping
                let _ = tx.send(ev);
            }
        });
        match super::spawn(emit, self.tray.icon_theme.clone()) {
            Ok(host) => {
                log::info("tray-host", &[("name", host.name())]);
                self.tray.host = Some(host);
            }
            Err(e) => log::error("tray-host-failed", &[("error", &e.to_string())]),
        }
    }

    /// Build the wayland environment of a controller call from the application's own fields.
    pub(crate) fn tray_with_env<R>(&mut self, f: impl FnOnce(&mut TrayCtl, &mut Env<'_>) -> R) -> R {
        let App { tray, compositor, pool, globals, qh, seat_state, panels, output_state, .. } = self;
        let seat = seat_state.seats().next();
        let mut env = Env {
            qh,
            compositor,
            pool,
            wm_base: globals.wm_base.as_ref(),
            viewporter: &globals.viewporter,
            activation: globals.activation.as_ref(),
            seat,
            panels,
            outputs: output_state,
        };
        f(tray, &mut env)
    }

    /// The popup of a panel is gone: the chevron's underline goes out (the interaction model's `popup_closed`).
    fn tray_outcome(&mut self, out: Outcome) {
        let Outcome { closed_panel, tips } = out;
        self.surfaces_tray_tips(tips);
        let Some(id) = closed_panel else { return };
        let App { panels, compositor, pool, inputs, qh, tray, .. } = self;
        let mut env = DrawEnv { compositor, pool, inputs, qh, tray_entries: tray.entries_ref(), tray_items: tray.items_ref() };
        if let Some(p) = panels.iter_mut().find(|p| p.id == id) {
            p.popup_closed(&mut env);
        }
    }

    /// One fact of the host.
    pub(crate) fn tray_host_event(&mut self, event: HostEvent) {
        if let HostEvent::Menu { key, event } = event {
            self.tray_with_env(|t, env| t.menu_event(env, &key, event));
            return;
        }
        if let HostEvent::ActivateFailed { key, x, y, click } = event {
            let Some(origin) = self.tray.origin_of(&key, click) else { return };
            let Some((layer, scale120)) = self.panels.iter().find(|p| p.id == origin.panel).and_then(|p| Some((p.layer().clone(), p.placement()?.scale120))) else { return };
            self.tray_with_env(|t, env| t.activate_failed(env, &key, click, x, y, &layer, scale120));
            return;
        }
        let pins = crate::items::scene::inline_ids(&self.inputs.items);
        self.tray.set_pinned(&pins);
        let Some(tev) = self.tray.host_event(event) else { return };
        let mut closed = None;
        {
            let App { panels, compositor, pool, inputs, qh, tray, .. } = self;
            let mut env = DrawEnv { compositor, pool, inputs, qh, tray_entries: tray.entries_ref(), tray_items: tray.items_ref() };
            for p in panels.iter_mut() {
                let change = p.tray_event(tev.clone(), &mut env);
                if change.close_popup {
                    closed = Some(p.id);
                }
            }
        }
        // a strip icon's title changed: its shown tooltip follows
        self.tooltip_follow();
        let out = self.tray_with_env(|t, env| t.follow_model(env));
        self.tray_outcome(out);
        if let Some(id) = closed {
            self.tray_outcome(Outcome { closed_panel: Some(id), tips: Vec::new() });
        }
    }

    /// A click on the chevron of panel `panel`.
    pub(crate) fn tray_click(&mut self, panel: u32, click: TrayClick) {
        if !click.open {
            let out = self.tray.close_grid("toggle");
            self.tray_outcome(out);
            return;
        }
        let Some((layer, scale120)) = self.panels.iter().find(|p| p.id == panel).and_then(|p| Some((p.layer().clone(), p.placement()?.scale120))) else { return };
        // one popup at a time: a popup of another panel closes first
        if self.tray.grid.as_ref().is_some_and(|g| g.panel != panel) {
            let out = self.tray.close_grid("other-panel");
            self.tray_outcome(out);
        }
        let opened = self.tray_with_env(|t, env| t.open_grid(env, panel, &layer, scale120, click.slot));
        if !opened {
            // nothing to show (the last icon left between the press and the release): the underline goes out again
            self.tray_outcome(Outcome { closed_panel: Some(panel), tips: Vec::new() });
        }
    }

    /// A press of `button` at `pos` on panel `at` (not on a popup): the tray's popups close, unless it is the chevron's own toggle.
    pub(crate) fn tray_panel_press(&mut self, at: usize, button: Button, pos: (f64, f64)) {
        let id = self.panels[at].id;
        let on_open_chevron = self.tray.grid.as_ref().is_some_and(|g| g.panel == id) && self.panels[at].press_on_underlined_item(button, pos);
        let out = self.tray.panel_press(on_open_chevron);
        self.tray_outcome(out);
    }

    /// The tray's popups close because another menu opens without a press on a panel (a menu key).
    pub(crate) fn tray_close(&mut self, reason: &str) {
        let out = self.tray.close_grid(reason);
        self.tray_outcome(out);
    }

    /// R-16: a panel is being removed (its output went): the tray's popups hung from it close first. Called by `remove_panel`.
    pub(crate) fn tray_panel_gone(&mut self, panel: u32) {
        let _ = self.tray.panel_gone(panel);
    }

    pub(crate) fn tray_owns(&self, surface: &WlSurface) -> bool {
        self.tray.owns(surface)
    }

    pub(crate) fn tray_owns_grid(&self, surface: &WlSurface) -> bool {
        self.tray.owns_grid(surface)
    }

    pub(crate) fn tray_input(&mut self, surface: &WlSurface, _src: Source, ev: Ev) {
        let out = self.tray_with_env(|t, env| t.input(env, surface, ev));
        self.tray_outcome(out);
    }

    pub(crate) fn tray_popup_configured(&mut self, id: u32) {
        let out = self.tray_with_env(|t, env| t.configured(env, id));
        self.tray_outcome(out);
    }

    pub(crate) fn tray_popup_frame(&mut self, id: u32, wait: u32) {
        let out = self.tray_with_env(|t, env| t.frame_done(env, id, wait));
        self.tray_outcome(out);
    }

    pub(crate) fn tray_popup_placed(&mut self, id: u32, rect: (i32, i32, i32, i32)) {
        self.tray.placed(id, rect);
    }

    pub(crate) fn tray_popup_repositioned(&mut self, id: u32, token: u32) {
        self.tray.repositioned(id, token);
    }

    pub(crate) fn tray_popup_done(&mut self, id: u32) {
        let out = self.tray.done(id);
        self.tray_outcome(out);
    }

    pub(crate) fn tray_token_done(&mut self, request: u32, token: String) {
        self.tray.token_done(request, token);
    }

    /// The serial of the last pointer, touch, tablet, or key press for tray activation tokens.
    pub(crate) fn tray_serial(&mut self, serial: u32) {
        self.tray.serial = serial;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::menu::MenuItem;

    #[test]
    fn tip_text_follows_the_stock_item_rule() {
        let mut d = ItemData { key: "k".into(), id: "steam".into(), title: "Steam".into(), ..ItemData::default() };
        assert_eq!(tip_text(&d), "Steam");
        d.tooltip_title = "Steam".into();
        d.tooltip_text = "3 friends &amp; <b>2</b> downloads<br/>paused".into();
        assert_eq!(tip_text(&d), "Steam\n3 friends & 2 downloads\npaused", "same title once, markup reduced");
        d.tooltip_title = "Steam - online".into();
        assert_eq!(tip_text(&d), "Steam\nSteam - online\n3 friends & 2 downloads\npaused");
        d.title.clear();
        assert_eq!(tip_text(&d), "Steam - online\n3 friends & 2 downloads\npaused", "no Title: the ToolTipTitle is the text");
        let empty = ItemData { key: "k".into(), id: "x".into(), ..ItemData::default() };
        assert_eq!(tip_text(&empty), "", "nothing to say: no tooltip");
    }

    #[test]
    fn menu_parent_identity_distinguishes_cells() {
        assert!(same_menu_parent(&MenuParent::Cell(2), &MenuParent::Cell(2)));
        assert!(!same_menu_parent(&MenuParent::Cell(2), &MenuParent::Cell(3)));
    }

    #[test]
    fn a_foreign_layout_does_not_consume_the_awaited_menu() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.pending_menu = Some(PendingMenu { key: "b".into(), panel: 1, parent: MenuParent::Cell(0), request: 1, asked: Instant::now(), empty: false });
        assert!(t.take_pending_menu_for("a").is_none());
        assert_eq!(t.pending_menu.as_ref().map(|p| p.key.as_str()), Some("b"));
        assert_eq!(t.take_pending_menu_for("b").map(|p| p.key), Some("b".into()));
        assert!(t.pending_menu.is_none());
    }

    // the deadline of the first click's menu comes at the moment of the second click
    #[test]
    fn the_failure_of_an_earlier_fetch_leaves_the_click_that_waits_for_a_later_one() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.pending_menu = Some(PendingMenu { key: "b".into(), panel: 1, parent: MenuParent::Cell(0), request: 2, asked: Instant::now(), empty: false });
        for (key, request) in [("b", Some(1)), ("b", None), ("a", Some(2))] {
            t.menu_not_read(key, request);
            assert!(t.pending_menu.is_some(), "{key} {request:?}");
        }
        t.menu_not_read("b", Some(2));
        assert!(t.pending_menu.is_none());
    }

    /// Two items with menus on the tray, «a» just clicked with the left button on panel 1.
    fn a_activated() -> TrayCtl {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        for key in ["a", "b"] {
            t.host_event(HostEvent::Item(Box::new(ItemData { key: key.into(), id: key.into(), menu: Some("/menu".into()), ..ItemData::default() })));
        }
        assert_eq!(click(&mut t, "a", Button::Left), Some((Action::Activate, Some(1))));
        assert_eq!(t.origin_of("a", 1), Some(Origin { panel: 1, place: under_bar(SLOT) }));
        t
    }

    const SLOT: Rect = Rect { x: 10.0, y: 0.0, w: 20.0, h: 24.0 };

    fn click(t: &mut TrayCtl, key: &str, button: Button) -> Option<(Action, Option<u64>)> {
        t.click_asks(key, button, 1, MenuParent::Cell(1), under_bar(SLOT))
    }

    // a program may answer `Activate` with an error seconds after the click, when another item's menu is awaited or open
    #[test]
    fn a_late_failure_of_one_item_leaves_the_menu_asked_for_on_another() {
        let mut t = a_activated();
        assert_eq!(click(&mut t, "b", Button::Right), None, "a menu, no action");
        t.pending_menu = Some(PendingMenu { key: "b".into(), panel: 1, parent: MenuParent::Cell(1), request: 1, asked: Instant::now(), empty: false });
        assert_eq!(t.origin_of("a", 1), None);
        assert_eq!(t.take_origin("a", 1), None, "the failure of a has no place to open a menu at");
        assert_eq!(t.pending_menu.as_ref().map(|p| p.key.as_str()), Some("b"));
    }

    #[test]
    fn the_menu_of_a_failed_activation_opens_once() {
        let mut t = a_activated();
        assert_eq!(t.take_origin("b", 1), None, "the failure of another item");
        assert_eq!(t.take_origin("a", 1), Some(Origin { panel: 1, place: under_bar(SLOT) }));
        assert_eq!(t.take_origin("a", 1), None, "the click had its menu");
    }

    // two left clicks on one item, the second before the first is answered
    #[test]
    fn the_failure_of_an_earlier_activation_opens_no_menu_for_a_later_click() {
        let mut t = a_activated();
        let elsewhere = under_bar(Rect { x: 100.0, ..SLOT });
        assert_eq!(t.click_asks("a", Button::Left, 1, MenuParent::Cell(2), elsewhere), Some((Action::Activate, Some(2))));
        assert_eq!(t.take_origin("a", 1), None, "the failure of the first click");
        assert_eq!(t.origin_of("a", 2), Some(Origin { panel: 1, place: elsewhere }), "the second click still waits for its answer");
        assert_eq!(t.take_origin("a", 2), Some(Origin { panel: 1, place: elsewhere }), "the failure of the second click");
        assert!(t.last_origin.is_none());
    }

    #[test]
    fn the_place_of_a_click_ends_with_the_next_click_press_or_opening_of_the_grid() {
        let after = |next: &dyn Fn(&mut TrayCtl)| {
            let mut t = a_activated();
            next(&mut t);
            t.last_origin.as_ref().map(|a| (a.key.clone(), a.click))
        };
        assert_eq!(after(&|t| { click(t, "a", Button::Right); }), None, "the menu of the same item");
        assert_eq!(after(&|t| { click(t, "b", Button::Left); }), Some(("b".into(), 2)), "another item activated");
        assert_eq!(after(&|t| { click(t, "a", Button::Left); }), Some(("a".into(), 2)), "the same item again: the place of the new click");
        assert_eq!(after(&|t| { t.panel_press(false); }), None, "a press on a panel");
        assert_eq!(after(&|t| { t.panel_press(true); }), None, "a press on the chevron of the open grid");
        assert_eq!(after(&|t| t.make_way_for_grid()), None, "the grid opened");
    }

    #[test]
    fn a_gone_item_forgets_only_its_awaited_menu() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.pending_menu = Some(PendingMenu { key: "b".into(), panel: 1, parent: MenuParent::Cell(0), request: 1, asked: Instant::now(), empty: false });
        t.host_event(HostEvent::Gone("a".into()));
        assert_eq!(t.pending_menu.as_ref().map(|p| p.key.as_str()), Some("b"));
        t.host_event(HostEvent::Gone("b".into()));
        assert!(t.pending_menu.is_none());
    }

    // a never-shown item (Zoom's) has no cell, but it is alive and the dock must find it by its id and reach it by its key
    #[test]
    fn a_never_shown_item_is_still_a_live_item_until_it_goes() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.host_event(HostEvent::Item(Box::new(ItemData { key: ":1.5/StatusNotifierItem".into(), id: "zoom".into(), ..ItemData::default() })));
        t.host_event(HostEvent::Item(Box::new(ItemData { key: ":1.6/StatusNotifierItem".into(), id: "vesktop".into(), ..ItemData::default() })));
        assert!(t.items_ref().values().all(|d| d.id != "zoom"));
        assert_eq!(t.key_of("zoom"), Some(":1.5/StatusNotifierItem"));
        let mut items: Vec<LiveItem<'_>> = t.live_items().collect();
        items.sort_unstable();
        assert_eq!(items, [LiveItem { key: ":1.5/StatusNotifierItem", id: "zoom", pid: 0 }, LiveItem { key: ":1.6/StatusNotifierItem", id: "vesktop", pid: 0 }]);
        t.host_event(HostEvent::Gone(":1.5/StatusNotifierItem".into()));
        assert_eq!(t.key_of("zoom"), None);
        assert_eq!(t.live_items().collect::<Vec<_>>(), [LiveItem { key: ":1.6/StatusNotifierItem", id: "vesktop", pid: 0 }]);
    }

    // the dock finds a program by the process of its item, so both kinds of item keep it, and a new process replaces the old one
    #[test]
    fn live_items_carry_the_process_of_shown_and_never_shown_items() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        let tell = |t: &mut TrayCtl, key: &str, id: &str, pid: u32| {
            t.host_event(HostEvent::Item(Box::new(ItemData { key: key.into(), id: id.into(), pid, ..ItemData::default() })));
        };
        let pids = |t: &TrayCtl| {
            let mut pids: Vec<(String, u32)> = t.live_items().map(|i| (i.id.to_string(), i.pid)).collect();
            pids.sort_unstable();
            pids
        };
        tell(&mut t, ":1.5/StatusNotifierItem", "zoom", 50);
        tell(&mut t, ":1.6/StatusNotifierItem", "slint-tray", 60);
        assert_eq!(pids(&t), [("slint-tray".to_string(), 60), ("zoom".to_string(), 50)]);
        tell(&mut t, ":1.5/StatusNotifierItem", "zoom", 51);
        tell(&mut t, ":1.6/StatusNotifierItem", "slint-tray", 61);
        assert_eq!(pids(&t), [("slint-tray".to_string(), 61), ("zoom".to_string(), 51)]);
    }

    #[test]
    fn of_two_items_with_one_id_only_a_live_key_is_given() {
        for (gone, left) in [(":1.5/StatusNotifierItem", ":1.6/StatusNotifierItem"), (":1.6/StatusNotifierItem", ":1.5/StatusNotifierItem")] {
            for id in ["zoom", "vesktop"] {
                let mut t = TrayCtl::new("{}", &SessionConfig::default());
                for key in [gone, left] {
                    t.host_event(HostEvent::Item(Box::new(ItemData { key: key.into(), id: id.into(), ..ItemData::default() })));
                }
                t.host_event(HostEvent::Gone(gone.into()));
                assert_eq!(t.key_of(id), Some(left));
            }
        }
    }

    #[test]
    fn a_hidden_icon_is_a_new_transition_only_after_visible_or_gone() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        assert!(t.hidden_changed("a", "zoom", 7, true));
        assert!(!t.hidden_changed("a", "zoom", 7, true));
        assert!(!t.hidden_changed("a", "zoom", 7, false));
        assert!(t.hidden_changed("a", "zoom", 7, true));
        t.host_event(HostEvent::Gone("a".into()));
        assert!(t.hidden_changed("a", "zoom", 7, true));
    }

    #[test]
    fn pressed_cell_is_cleared_on_release_or_cancel() {
        let mut grid = Grid::open(&["item".to_string()]);
        assert!(grid.set_pressed(Some(0)));
        assert_eq!(grid.pressed(), Some(0));
        assert!(grid.set_pressed(None));
        assert_eq!(grid.pressed(), None);
    }

    #[test]
    fn a_click_is_the_release_of_the_same_button_over_the_same_cell() {
        let mut h = Held::default();
        h.press(Button::Left, Some(2));
        assert_eq!(h.release(Button::Left, Some(2)), Some(2));
        assert_eq!(h.release(Button::Left, Some(2)), None, "one press, one click");
        h.press(Button::Left, Some(2));
        assert_eq!(h.release(Button::Left, Some(3)), None, "released over another cell: no click");
        h.press(Button::Right, Some(1));
        assert_eq!(h.release(Button::Left, Some(1)), None, "another button");
        h.press(Button::Left, None);
        assert_eq!(h.release(Button::Left, None), None, "a press on nothing is nothing");
        h.press(Button::Right, Some(0));
        h.cancel();
        assert_eq!(h.release(Button::Right, Some(0)), None, "a cancelled sequence");
    }

    #[test]
    fn a_button_held_on_an_icon_does_not_click_the_one_that_took_its_cell() {
        let keys = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let press = |names: &[&str]| {
            let mut held = Held::default();
            held.press(Button::Left, Some(0));
            (Grid::open(&keys(names)), held)
        };
        let (mut grid, mut held) = press(&["a"]);
        assert_eq!(change_cells(&mut grid, &mut held, &mut Wheel::default(), &keys(&["b"])), (true, Shape::Same));
        assert_eq!(grid.key_at(0), Some("b"));
        assert_eq!(held.release(Button::Left, Some(0)), None, "b was not pressed");

        let (mut grid, mut held) = press(&["a"]);
        change_cells(&mut grid, &mut held, &mut Wheel::default(), &[]);
        change_cells(&mut grid, &mut held, &mut Wheel::default(), &keys(&["b"]));
        assert_eq!(grid.key_at(0), Some("b"));
        assert_eq!(held.release(Button::Left, Some(0)), None, "b came later into the cell a had left");

        // the other cells change, the pressed icon stays: its release is a click
        let (mut grid, mut held) = press(&["a", "b"]);
        assert_eq!(change_cells(&mut grid, &mut held, &mut Wheel::default(), &keys(&["c", "a"])), (true, Shape::Same));
        assert_eq!(held.release(Button::Left, Some(0)), Some(0));
    }

    #[test]
    fn half_a_notch_over_an_icon_is_not_given_to_the_one_that_took_its_cell() {
        let keys = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let half = |names: &[&str]| {
            let mut grid = Grid::open(&keys(names));
            grid.set_hover(Some(0));
            let mut wheel = Wheel::default();
            assert_eq!(scroll_delta(&mut wheel.v, 0.5), None);
            assert_eq!(scroll_delta(&mut wheel.h, 0.5), None);
            (grid, wheel)
        };
        let (mut grid, mut wheel) = half(&["a"]);
        change_cells(&mut grid, &mut Held::default(), &mut wheel, &keys(&["b"]));
        assert_eq!(grid.key_at(0), Some("b"));
        assert_eq!(scroll_delta(&mut wheel.v, 0.5), None, "b got only its own half");
        assert_eq!(scroll_delta(&mut wheel.h, 0.5), None, "the same across");

        let (mut grid, mut wheel) = half(&["a"]);
        change_cells(&mut grid, &mut Held::default(), &mut wheel, &[]);
        change_cells(&mut grid, &mut Held::default(), &mut wheel, &keys(&["b"]));
        assert_eq!(grid.key_at(0), Some("b"));
        assert_eq!(scroll_delta(&mut wheel.v, 0.5), None, "b came later into the cell a had left");
        assert_eq!(scroll_delta(&mut wheel.h, 0.5), None, "the same across");

        // the other cell changes, the hovered icon stays: its remainder stays with it
        let (mut grid, mut wheel) = half(&["a", "b"]);
        change_cells(&mut grid, &mut Held::default(), &mut wheel, &keys(&["a", "c"]));
        assert_eq!(grid.key_at(0), Some("a"));
        assert_eq!(scroll_delta(&mut wheel.v, 0.5), Some(120));
        assert_eq!(scroll_delta(&mut wheel.h, 0.5), Some(120));
    }

    #[test]
    fn a_new_text_of_the_item_under_a_still_pointer_is_told_once_and_as_no_hover() {
        let anchor = (10, 47, 36, 36);
        let tip = |key: &str, text: &str| Some(CellTip { key: key.into(), anchor: Some(anchor), text: text.into() });
        let enter = |key: &str, text: &str| TipChange::Enter { panel: 1, key: key.into(), anchor, text: text.into() };
        let leave = |key: &str| TipChange::Leave { panel: 1, key: key.into() };
        let text = |key: &str, text: &str| TipChange::Text { panel: 1, key: key.into(), text: text.into() };
        let mut told = ToldTip::default();
        assert_eq!(told.change(1, None, tip("a", "3 unread")), [enter("a", "3 unread")]);
        assert_eq!(told.change(1, Some("a"), tip("a", "3 unread")), [], "the items changed, this text did not");
        assert_eq!(told.change(1, Some("a"), tip("a", "4 unread")), [text("a", "4 unread")]);
        assert_eq!(told.change(1, Some("a"), tip("a", "4 unread")), [], "told once");
        assert_eq!(told.change(1, Some("a"), tip("a", "")), [text("a", "")], "an emptied text is told too");
        // another item in the cell, or the pointer on another cell: the leave and the enter
        assert_eq!(told.change(1, Some("a"), tip("b", "Steam")), [leave("a"), enter("b", "Steam")]);
        assert_eq!(told.change(1, Some("b"), None), [leave("b")]);
        // an item under the pointer before the popup had a place was never told: its text is no news of a tooltip
        let unplaced = Some(CellTip { key: "a".into(), anchor: None, text: "3 unread".into() });
        assert_eq!(told.change(1, None, unplaced), []);
        assert_eq!(told.change(1, Some("a"), tip("a", "4 unread")), []);
    }

    fn data(id: &str, key: &str) -> Box<ItemData> {
        Box::new(ItemData { key: key.into(), id: id.into(), title: id.into(), ..ItemData::default() })
    }

    #[test]
    fn host_facts_feed_the_model_and_hidden_ids_never_show() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        assert!(matches!(t.host_event(HostEvent::Item(data("Steam", ":1.1/SNI"))), Some(TrayEvent::Added(_))));
        assert_eq!(t.host_event(HostEvent::Item(data("Steam", ":1.1/SNI"))), None, "the same again");
        let mut titled = data("Steam", ":1.1/SNI");
        titled.title = "Steam: 2 messages".into();
        assert!(matches!(t.host_event(HostEvent::Item(titled)), Some(TrayEvent::Changed(_))));
        assert_eq!(t.entries_ref().len(), 1);
        // a known hidden id: the model drops it (D4: hidden as today), no item data is kept
        t.host_event(HostEvent::Item(data("zoom", ":1.2/SNI")));
        t.host_event(HostEvent::Item(data("Crashed Processes Viewer", ":1.3/SNI")));
        assert_eq!(t.entries_ref().len(), 1);
        assert!(!t.items.contains_key(":1.2/SNI"));
        assert!(matches!(t.host_event(HostEvent::Gone(":1.1/SNI".into())), Some(TrayEvent::Removed(_))));
        assert!(t.entries_ref().is_empty());
        assert_eq!(t.host_event(HostEvent::Watcher { present: true }), None);
    }

    // R-19 / F-S5-6: the delta of a wheel event is angleDelta (120 per notch); fractional steps accumulate and fire discrete notches
    #[test]
    fn wheel_delta_accumulates_fractional_steps() {
        let mut acc = 0.0;
        assert_eq!(scroll_delta(&mut acc, 1.0), Some(120));
        assert_eq!(acc, 0.0);
        assert_eq!(scroll_delta(&mut acc, -2.0), Some(-240));
        assert_eq!(acc, 0.0);
        // Half notch accumulates without firing until full notch is reached
        assert_eq!(scroll_delta(&mut acc, 0.5), None);
        assert!((acc - 60.0).abs() < 1e-6);
        assert_eq!(scroll_delta(&mut acc, 0.5), Some(120));
        assert_eq!(acc, 0.0);
        assert_eq!(scroll_delta(&mut acc, 0.0), None);
        assert_eq!(acc, 0.0);
        assert_eq!(scroll_delta(&mut acc, f64::NAN), None);
        assert_eq!(scroll_delta(&mut acc, f64::INFINITY), None);

        // Small fractional steps (e.g. touchpad 0.003 steps = 0.36 delta) accumulate remainder without firing sub-notch calls
        assert_eq!(scroll_delta(&mut acc, 0.003), None);
        assert!((acc - 0.36).abs() < 1e-6);
        assert_eq!(scroll_delta(&mut acc, 0.003), None);
        assert!((acc - 0.72).abs() < 1e-6);

        // Consecutive small steps (10 steps of 0.1) coalesce into a single 120-unit notch call instead of 10 uncoalesced calls
        acc = 0.0;
        let mut deltas = Vec::new();
        for _ in 0..10 {
            if let Some(d) = scroll_delta(&mut acc, 0.1) {
                deltas.push(d);
            }
        }
        assert_eq!(deltas, vec![120], "10 steps of 0.1 coalesce into a single discrete notch call");
        assert_eq!(acc, 0.0);

        // Negative smooth scroll coalesces into a single -120 call
        let mut neg_deltas = Vec::new();
        for _ in 0..10 {
            if let Some(d) = scroll_delta(&mut acc, -0.1) {
                neg_deltas.push(d);
            }
        }
        assert_eq!(neg_deltas, vec![-120], "10 negative steps coalesce into -120");
        assert_eq!(acc, 0.0);

        // Fast flick with multiple notches preserves fractional remainder
        assert_eq!(scroll_delta(&mut acc, 2.5), Some(240));
        assert!((acc - 60.0).abs() < 1e-6);
        assert_eq!(scroll_delta(&mut acc, 0.5), Some(120));
        assert_eq!(acc, 0.0);

        // Direction reversal during accumulation cancels remainder before crossing threshold
        assert_eq!(scroll_delta(&mut acc, 0.5), None);
        assert!((acc - 60.0).abs() < 1e-6);
        assert_eq!(scroll_delta(&mut acc, -0.5), None);
        assert_eq!(acc, 0.0);
        assert_eq!(scroll_delta(&mut acc, -1.0), Some(-120));
        assert_eq!(acc, 0.0);
    }

    // R-20: a new icon, attention icon, overlay or status of a known item marks the open grid for a repaint; an identical record does not
    #[test]
    fn a_changed_picture_marks_the_grid_dirty_and_a_same_record_does_not() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.host_event(HostEvent::Item(data("Steam", ":1.1/SNI")));
        assert!(!t.dirty, "a new item is a model change (a cell), not a repaint of a known one");
        t.host_event(HostEvent::Item(data("Steam", ":1.1/SNI")));
        assert!(!t.dirty, "the same record again");
        let mut d = data("Steam", ":1.1/SNI");
        d.icon.name = "steam-new".into();
        t.host_event(HostEvent::Item(d));
        assert!(t.dirty, "NewIcon: another icon name");
        t.dirty = false;
        let mut d = data("Steam", ":1.1/SNI");
        d.icon.name = "steam-new".into();
        d.status = super::super::Status::NeedsAttention;
        t.host_event(HostEvent::Item(d));
        assert!(t.dirty, "NewStatus");
        t.dirty = false;
        let mut d = data("Steam", ":1.1/SNI");
        d.icon.name = "steam-new".into();
        d.status = super::super::Status::NeedsAttention;
        d.title = "another title".into();
        t.host_event(HostEvent::Item(d));
        assert!(!t.dirty, "a title is not on the grid");
        let mut d = data("Steam", ":1.1/SNI");
        d.icon.name = "steam-new".into();
        d.status = super::super::Status::NeedsAttention;
        d.title = "another title".into();
        d.overlay.name = "unread".into();
        t.host_event(HostEvent::Item(d));
        assert!(t.dirty, "NewOverlayIcon: only the badge over the icon");
    }

    #[test]
    fn a_button_let_go_beside_the_menu_at_the_height_of_its_row_is_no_click() {
        let item = |id: i32| MenuItem { id, label: format!("row {id}"), enabled: true, visible: true, ..MenuItem::default() };
        let mut view = MenuView::new(MenuItem { children: vec![item(1), item(2)], ..item(0) });
        view.set_window_width(200);
        let y = 60.0;
        for (x, click) in [(-5.0, None), (205.0, None), (20.0, Some(1)), (190.0, Some(1))] {
            let mut held = Held::default();
            held.press(Button::Left, view.row_at((20.0, y)));
            assert_eq!(held.release(Button::Left, view.row_at((x, y))), click, "let go at {x}");
        }
        let mut held = Held::default();
        held.press(Button::Left, view.row_at((-5.0, y)));
        assert_eq!(held.release(Button::Left, view.row_at((20.0, y))), None, "pressed beside it");
    }

    #[test]
    fn a_submenu_left_because_its_reading_failed_lets_the_held_button_go() {
        let item = |id: i32, submenu: bool| MenuItem { id, label: format!("row {id}"), enabled: true, visible: true, submenu, ..MenuItem::default() };
        let mut view = MenuView::new(MenuItem { children: vec![item(2, false), item(10, true)], ..item(0, false) });
        assert_eq!(view.pick(1), Pick::Enter(10));
        view.awaits(10, 7);
        let mut held = Held::default();
        // a failure of another reading changes no row: the press stays
        held.press(Button::Left, Some(0));
        assert!(!change_rows(&mut view, &mut held, |v| v.read_failed(10, Some(6))));
        assert_eq!(held.release(Button::Left, Some(0)), Some(0));
        held.press(Button::Left, Some(0));
        assert!(change_rows(&mut view, &mut held, |v| v.read_failed(10, Some(7))));
        assert_eq!(held.release(Button::Left, Some(0)), None);
    }

    #[test]
    fn of_two_items_with_a_pinned_id_the_bar_and_the_click_mean_one_and_the_other_keeps_its_cell() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        let pins = ["x".to_string()];
        t.set_pinned(&pins);
        for key in [":1.3/x", ":1.1/x", ":1.2/x"] {
            t.host_event(HostEvent::Item(data("x", key)));
        }
        assert_eq!(t.keys(), [":1.3/x", ":1.2/x"]);
        assert_eq!(t.key_of("x"), Some(":1.1/x"));
        assert_eq!(chosen_item(t.items_ref(), "x").map(|d| d.key.as_str()), t.key_of("x"));
        // the chevron of a rebuilt scene comes to the same cells
        let mut rebuilt = TrayModel::new();
        rebuilt.set_pinned(&pins);
        for entry in t.entries_ref() {
            rebuilt.apply(TrayEvent::Added(entry.clone()));
        }
        assert_eq!(rebuilt.entries(), t.model.entries());
        t.host_event(HostEvent::Gone(":1.1/x".into()));
        assert_eq!(t.key_of("x"), Some(":1.2/x"));
        assert_eq!(t.keys(), [":1.3/x"]);
    }

    #[test]
    fn first_seen_order_is_the_cell_order() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        for (id, k) in [("b", ":1.2/x"), ("a", ":1.1/x"), ("c", ":1.3/x")] {
            t.host_event(HostEvent::Item(data(id, k)));
        }
        assert_eq!(t.keys(), [":1.2/x", ":1.1/x", ":1.3/x"]);
    }

    #[test]
    fn tray_set_session_resets_fonts_on_family_change() {
        let session = SessionConfig {
            font_family: "Inter".to_string(),
            icon_theme: "breeze".to_string(),
            ..Default::default()
        };
        let mut t = TrayCtl::new("{}", &session);

        assert_eq!(t.font_family, "Inter");
        assert_eq!(t.icon_theme, "breeze");
        // Fonts preloaded at startup

        // Simulate failed font load
        t.fonts = None;

        // Same session does not touch the fonts
        t.set_session(&session);
        assert!(t.fonts.is_none());

        // Changing font family resets fonts and reloads
        let mut session2 = session.clone();
        session2.font_family = "Noto Sans".to_string();
        t.set_session(&session2);
        assert_eq!(t.font_family, "Noto Sans");

        // Changing icon theme updates icon_theme
        let mut session3 = session2.clone();
        session3.icon_theme = "Sky-Dark-Icons".to_string();
        t.set_session(&session3);
        assert_eq!(t.icon_theme, "Sky-Dark-Icons");
    }

    #[test]
    fn a_failed_font_load_is_tried_again_at_the_next_opening() {
        use std::cell::Cell;
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.fonts = None;
        let attempts = Cell::new(0);
        let broken = |k: &str| {
            attempts.set(attempts.get() + 1);
            (k == "SKY_TRAY_FONT").then(|| "/nonexistent/sky-tray-font.ttf".to_string())
        };
        t.load_fonts_with(&broken);
        assert!(t.fonts.is_none());
        assert_eq!(attempts.get(), 1);
        t.load_fonts_with(&broken);
        assert!(t.fonts.is_none());
        assert_eq!(attempts.get(), 2, "no sticky flag: the second opening tries again");
    }

    #[test]
    fn tray_repositioned_unknown_id_is_noop() {
        let mut t = TrayCtl::new("{}", &SessionConfig::default());
        t.repositioned(99, 1);
        assert!(t.grid.is_none());
    }

    /// Only a picture that cannot be made closes its popup: one that waits for a free buffer comes with a later frame.
    #[test]
    fn only_a_picture_that_cannot_be_made_closes_the_popup() {
        assert!(!picture_lost("grid", Ok(())));
        assert!(!picture_lost("grid", Err(PictureError::Busy)));
        assert!(picture_lost("grid", Err(PictureError::Failed("no memory".into()))));
    }
}
