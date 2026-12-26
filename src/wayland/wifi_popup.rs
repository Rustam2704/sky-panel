//! The network menu of the panel's Wi-Fi item: the owner's menu of `desktop/share/sky-desktop/netmenu.py` (the Sky look of
//! `popmenu.py`, the same rows in the same places) drawn by the panel itself, on NetworkManager's own calls (`data::wifi_menu`,
//! the translation of plasma-nm's model and handler).
//!
//! The window is an `xdg_popup` of the panel's layer surface WITHOUT a grab. While it is open the layer surface takes the
//! keyboard on demand (KWin activates a top-layer surface that starts accepting the keyboard, `layershellv1window.cpp`
//! `handleAcceptsFocusChanged`), so the key of a new network is typed in the network's own row; it gives the keyboard back when
//! the menu closes. The menu closes when the user turns elsewhere: a press on the panel's own surfaces (`App::deliver`), or the
//! keyboard leaving for another program's window (`KeyboardHandler::leave`) — the way Plasma's own applet popups close on
//! deactivation; the next click on the item opens a new one.
//!
//! Why no grab (it was one until 12.11.2026): KWin ends every grabbed popup at a press or touch on a window of ANOTHER client
//! and swallows that touch (`popup_input_filter.cpp` `touchDown`: `!belongToSameApplication` -> `cancelPopups(); return true`).
//! The on-screen keyboard is another client, so its first key closed the menu and typed nothing: with a grab the key of a
//! network cannot be typed in tablet mode at all. What a line being typed tells the compositor: `text_input.rs`.

use std::sync::Arc;
use std::time::Instant;

use calloop::channel::{self, Channel};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym};
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;

use super::app::{App, Plain};
use super::drag::DragScroll;
use super::input::{Button, Ev};
use super::menu_view::{self, MenuView};
use super::own_menu::{After, MenuBody, MenuKey, Refresh};
use super::protocols::layer_shell::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;
use super::protocols::slide::client::org_kde_kwin_slide::OrgKdeKwinSlide;
use super::scrollbar::{Bar, Grab, Press, Shown};
use super::surfaces::{Env, Ui, buffer_of};
use crate::notches::Notches;
use crate::data::bluetooth_menu::{BtBus, BtCommand, BtHandle, BtSnapshot, SystemBluez};
use crate::data::strings::Strings;
use crate::data::wifi_menu::{MenuState, NmBus, SavedKey, SecurityType, SystemNmBus, WifiCommand, WifiHandle, WifiRowKey, WifiSnapshot, WifiState};
use crate::geometry;
use crate::log;

/// The widgets of the Sky menus: shared with the panel's other own menus (`wayland::kit`).
pub(crate) mod kit;
mod paint;
mod scene;
pub use scene::{Hit, Scene, Tab, View, WIDTH};

/// `popmenu.GAP`: the menu hangs this far under the panel.
const GAP_UNDER_PANEL: i32 = 6;

/// Does this click on the Wi-Fi item open the menu: not when it is open, and not when the press that came before this click
/// closed it (a press on the panel closes the menu: the same click must not reopen the menu it has just closed).
pub fn toggled(open: bool, was_open_at_press: bool) -> bool {
    !(open || was_open_at_press)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Text,
}

/// The longest key there is: 64 hexadecimal digits of a WPA key (a passphrase has at most 63 characters).
const KEY_MAX: usize = 64;

/// The key being typed. `cursor` counts characters, never bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    pub value: String,
    pub cursor: usize,
    pub show: bool,
}

impl Edit {
    fn byte(&self, at: usize) -> usize {
        self.value.char_indices().nth(at).map_or(self.value.len(), |v| v.0)
    }

    pub fn key(&mut self, key: Key, text: &str) {
        let count = self.value.chars().count();
        match key {
            Key::Backspace if self.cursor > 0 => {
                let (a, b) = (self.byte(self.cursor - 1), self.byte(self.cursor));
                self.value.replace_range(a..b, "");
                self.cursor -= 1;
            }
            Key::Delete if self.cursor < count => {
                let (a, b) = (self.byte(self.cursor), self.byte(self.cursor + 1));
                self.value.replace_range(a..b, "");
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(count),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = count,
            Key::Text => {
                let at = self.byte(self.cursor);
                let safe: String = text.chars().filter(|c| !c.is_control()).take(KEY_MAX.saturating_sub(count)).collect();
                self.value.insert_str(at, &safe);
                self.cursor += safe.chars().count();
            }
            _ => {}
        }
    }

    /// `zwp_text_input_v3.delete_surrounding_text`: `before` / `after` bytes of UTF-8 around the cursor go. A length that ends
    /// inside a character takes the whole character (the protocol counts bytes, the line is made of characters).
    pub fn delete_around(&mut self, before: usize, after: usize) {
        let at = self.byte(self.cursor);
        let mut a = at.saturating_sub(before);
        while !self.value.is_char_boundary(a) {
            a -= 1;
        }
        let mut b = at.saturating_add(after).min(self.value.len());
        while !self.value.is_char_boundary(b) {
            b += 1;
        }
        self.cursor -= self.value[a..at].chars().count();
        self.value.replace_range(a..b, "");
    }

    /// `PasswordField.qml` `acceptableInput`: a WEP key is 5 / 13 characters or 10 / 26 hex digits, any other key 8 to 64.
    pub fn valid(&self, security: SecurityType) -> bool {
        let n = self.value.chars().count();
        match security {
            SecurityType::Wep => n == 5 || n == 13 || ((n == 10 || n == 26) && self.value.chars().all(|c| c.is_ascii_hexdigit())),
            _ => (8..=64).contains(&n),
        }
    }

    pub fn shown(&self) -> String {
        if self.show { self.value.clone() } else { "•".repeat(self.value.chars().count()) }
    }
}

/// The line open under a network's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expanded {
    /// A new secured network: its key is typed here.
    Password(WifiRowKey),
    /// The network in use, or one being connected: "Disconnect".
    Active(WifiRowKey),
    /// A network this menu cannot set up (a login is needed): the line says where to go.
    Note(WifiRowKey),
}

impl Expanded {
    fn key(&self) -> &WifiRowKey {
        match self {
            Expanded::Password(k) | Expanded::Active(k) | Expanded::Note(k) => k,
        }
    }
}

pub struct WifiPopup {
    /// The one channel through which the models wake the event loop: its source is inserted once, every model gets a clone.
    wake: Option<channel::Sender<()>>,
    handle: Option<WifiHandle>,
    snapshot: WifiSnapshot,
    bluetooth: Option<BtHandle>,
    bt_snapshot: BtSnapshot,
    /// The PIN / passkey typed for the pairing agent (shown as typed).
    pin: Edit,
    strings: Strings,
    open: Option<Open>,
    generation: u32,
    panel: Option<u32>,
    tab: Tab,
    /// The networks in the order they are shown.
    order: Vec<WifiRowKey>,
    expanded: Option<Expanded>,
    edit: Edit,
    /// The row whose key line is open, as it was last seen: kept when its network vanishes, so the line does not jump or close.
    held_row: Option<crate::data::wifi_menu::WifiRow>,
    /// Rows whose key line the menu itself has opened for a failure ("check the password"), once per failure, and those the last
    /// picture still asked for when the menu was closed.
    key_asked: Vec<WifiRowKey>,
    /// Where the list is scrolled to.
    scroll: f64,
    /// what is left of a row the wheel has begun
    wheel: Notches,
    /// The greatest height of the window on the screen it opens on, and what is seen of a page higher than that.
    limit: i32,
    view: MenuView,
    /// The least height of the page: the window's where the compositor cannot move its edge, else none.
    least: i32,
    /// The width of both page tabs, measured with the menu's font before each picture (a number for the tests until then).
    tab_width: f64,
    /// The page as it was last laid out: the pointer is tested against what is shown.
    shown: Scene,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    list_drag: Option<DragScroll>,
    /// The slider of the list's bar is held; the pointer is over it.
    bar_grab: Option<Grab>,
    bar_hot: bool,
    bar_pressed: bool,
    bar_shown: Shown,
    input_now: Instant,
    input_finger: bool,
    paint_now: Instant,
    /// The pointer is over the list: its rows keep their places until it leaves (a row must not move under a click).
    over_list: bool,
    /// The line that was opened or typed in must be in view in the next picture.
    show_line: bool,
    /// The Wi-Fi item's chosen pictures, read from the settings at every opening.
    pub(crate) icons: std::collections::BTreeMap<String, String>,
}

struct Open {
    generation: u32,
    surface: WlSurface,
    xdg: XdgSurface,
    popup: XdgPopup,
    viewport: WpViewport,
    slide: Option<OrgKdeKwinSlide>,
    buffer: Option<Buffer>,
    configured: bool,
    dpr: f64,
    /// The window's logical size: its height follows the page ([`MenuView::height`]).
    size: (i32, i32),
    /// Where it was opened (`open`'s arguments), for a later new height.
    anchor: i32,
    panel_size: (i32, i32),
    /// The last `xdg_popup.reposition` token.
    token: u32,
    /// A new size was asked for: the viewport and the window geometry go with the next attached picture.
    resized: bool,
}

impl Default for WifiPopup {
    fn default() -> Self {
        let now = Instant::now();
        Self { wake: None, handle: None, snapshot: WifiSnapshot::default(), bluetooth: None, bt_snapshot: BtSnapshot::default(), pin: Edit { show: true, ..Edit::default() }, strings: Strings::english(), open: None, generation: 0, panel: None, tab: Tab::Wifi, order: Vec::new(), expanded: None, edit: Edit::default(), held_row: None, key_asked: Vec::new(), scroll: 0.0, wheel: Notches::default(), limit: i32::MAX, view: MenuView::new(i32::MAX, WIDTH, 0, now), least: 0, tab_width: 80.0, shown: Scene::default(), hover: None, pressed: None, list_drag: None, bar_grab: None, bar_hot: false, bar_pressed: false, bar_shown: Shown::new(now), input_now: now, input_finger: false, paint_now: now, over_list: false, show_line: false, icons: std::collections::BTreeMap::new() }
    }
}

/// The shown order after a new snapshot: `held` keeps every row that still exists where it is and puts new ones at the end;
/// otherwise it is the model's order.
pub fn next_order(shown: &[WifiRowKey], model: &[WifiRowKey], held: bool) -> Vec<WifiRowKey> {
    if !held {
        return model.to_vec();
    }
    let mut out: Vec<WifiRowKey> = shown.iter().filter(|k| model.contains(k)).cloned().collect();
    out.extend(model.iter().filter(|k| !shown.contains(k)).cloned());
    out
}

impl WifiPopup {
    pub fn surface(&self) -> Option<&WlSurface> {
        self.open.as_ref().map(|o| &o.surface)
    }
    /// Is a line being typed right now: the key of a network, or the PIN the Bluetooth agent asks for. The one fact the text
    /// input (`text_input.rs`) is switched by.
    pub fn typing(&self) -> bool {
        self.open.is_some() && self.line_typed()
    }

    /// Does the page shown have a line that takes text (the same condition `key` types by).
    fn line_typed(&self) -> bool {
        match self.tab {
            Tab::Bluetooth => self.bt_snapshot.prompt.as_ref().is_some_and(|p| p.typed()),
            Tab::Wifi => matches!(self.expanded, Some(Expanded::Password(_))),
        }
    }

    /// What the input method typed (`zwp_text_input_v3.done`) into the line being typed. Returns whether the line changed.
    pub fn text(&mut self, changes: &[super::text_input::Change]) -> bool {
        if !self.line_typed() {
            return false;
        }
        self.show_line = true;
        let line = if self.tab == Tab::Bluetooth { &mut self.pin } else { &mut self.edit };
        for change in changes {
            match change {
                super::text_input::Change::Delete { before, after } => line.delete_around(*before as usize, *after as usize),
                super::text_input::Change::Insert(text) => line.key(Key::Text, text),
            }
        }
        true
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
    pub fn panel(&self) -> Option<u32> {
        self.panel
    }

    /// The sender of the popup's wake channel; the channel and its event-loop source are made at the first call and owned by the
    /// popup from then on, so a model started again after a failed connection does not add a source.
    fn wake_sender(&mut self, loop_handle: &calloop::LoopHandle<'static, App>) -> Option<channel::Sender<()>> {
        if let Some(tx) = &self.wake {
            return Some(tx.clone());
        }
        let (tx, rx): (_, Channel<()>) = channel::channel();
        if let Err(e) = loop_handle.insert_source(rx, |event, _, app: &mut App| {
            if let channel::Event::Msg(()) = event {
                app.wifi_woke();
            }
        }) {
            log::error("wifi-menu", &[("state", "wake-failed"), ("error", &e.to_string())]);
            return None;
        }
        self.wake = Some(tx.clone());
        Some(tx)
    }

    /// Start the models of this menu (Wi-Fi and Bluetooth), each on a thread that makes its own system-bus connection: the
    /// Wayland thread does no bus I/O here. Called again at every opening, it starts a model again only when the earlier one
    /// could not connect.
    pub fn ensure_worker(&mut self, loop_handle: &calloop::LoopHandle<'static, App>) {
        let wifi_alive = self.handle.as_ref().is_some_and(|h| !h.is_gone());
        let bluetooth_alive = self.bluetooth.as_ref().is_some_and(|h| !h.is_gone());
        if wifi_alive && bluetooth_alive {
            return;
        }
        self.strings = Strings::load(&|key| std::env::var(key).ok());
        let Some(tx) = self.wake_sender(loop_handle) else { return };
        if !bluetooth_alive {
            let wake = tx.clone();
            self.bluetooth = Some(BtHandle::connecting(
                || SystemBluez::connect().map(|bus| Arc::new(bus) as Arc<dyn BtBus>),
                Box::new(move || {
                    let _ = wake.send(());
                }),
            ));
        }
        if !wifi_alive {
            self.handle = Some(WifiHandle::connecting(
                || SystemNmBus::connect().map(|bus| Arc::new(bus) as Arc<dyn NmBus>),
                Box::new(move || {
                    let _ = tx.send(());
                }),
                std::time::Duration::from_secs(15),
            ));
        }
    }

    /// Take the model's newest picture. The open line follows its network: gone with it, and closed once it no longer applies.
    fn refresh(&mut self) {
        if let Some(Expanded::Password(key)) = &self.expanded {
            self.held_row = self.snapshot.rows.iter().find(|r| &r.key == key).cloned().or_else(|| self.held_row.clone());
        }
        if let Some(h) = &self.handle {
            self.snapshot = h.snapshot();
        }
        if let Some(Expanded::Password(key)) = &self.expanded
            && !self.snapshot.rows.iter().any(|r| &r.key == key)
            && let Some(mut row) = self.held_row.clone() {
                row.state = WifiState::Failed("status:gone".into());
                row.last_error = Some("status:gone".into());
                row.asks_key = false;
                self.snapshot.rows.push(row);
            }
        let asked = self.bt_snapshot.prompt.is_some();
        if let Some(h) = &self.bluetooth {
            self.bt_snapshot = h.snapshot();
        }
        self.show_line |= self.tab == Tab::Bluetooth && !asked && self.bt_snapshot.prompt.is_some();
        if !self.bt_snapshot.prompt.as_ref().is_some_and(|p| p.typed()) {
            self.pin = Edit { show: true, ..Edit::default() };
        }
        let model: Vec<WifiRowKey> = self.snapshot.rows.iter().map(|r| r.key.clone()).collect();
        let held = self.over_list || self.list_drag.is_some() || self.bar_grab.is_some() || matches!(self.expanded, Some(Expanded::Password(_)));
        self.order = next_order(&self.order, &model, held);
        let stale = self.expanded.as_ref().is_some_and(|e| match self.snapshot.rows.iter().find(|r| &r.key == e.key()) {
            None => true,
            Some(row) => match e {
                Expanded::Password(_) => !scene::takes_key(row),
                Expanded::Active(_) => !(row.is_active || matches!(row.state, WifiState::Connecting | WifiState::Deactivating)),
                Expanded::Note(_) => false,
            },
        });
        if stale {
            self.collapse();
        }
        self.ask_key();
    }

    /// A network that would not take the key it was given while the menu was open ([`WifiRow::asks_key`]) gets its key line at
    /// once, once per failure. On the Bluetooth page the line could not be seen: it waits for the Wi-Fi page. With the menu closed
    /// the last picture may not yet know of the closing: what it asks for counts as asked.
    ///
    /// [`WifiRow::asks_key`]: crate::data::wifi_menu::WifiRow::asks_key
    fn ask_key(&mut self) {
        let check: Vec<WifiRowKey> = self.snapshot.rows.iter().filter(|r| r.asks_key).map(|r| r.key.clone()).collect();
        self.key_asked.retain(|k| check.contains(k));
        if self.open.is_none() {
            self.key_asked = check;
        } else if self.tab == Tab::Wifi
            && self.expanded.is_none()
            && let Some(key) = check.into_iter().find(|k| !self.key_asked.contains(k))
        {
            self.key_asked.push(key.clone());
            self.expand(Expanded::Password(key));
        }
    }

    fn command(&self, c: WifiCommand) {
        if let Some(h) = &self.handle {
            h.command(c);
        }
    }

    fn bt_command(&self, c: BtCommand) {
        if let Some(h) = &self.bluetooth {
            h.command(c);
        }
    }

    /// Confirm of the agent's line, with what was typed (`_reply(True)`).
    fn confirm_pin(&mut self) {
        let text = std::mem::take(&mut self.pin.value);
        self.pin.cursor = 0;
        self.bt_command(BtCommand::Reply { accepted: true, text });
    }

    fn collapse(&mut self) {
        self.drop_line();
        self.tell_menu();
    }

    fn drop_line(&mut self) {
        if matches!(self.expanded, Some(Expanded::Active(_))) {
            // the saved key is forgotten by the model, and this copy of it now
            self.command(WifiCommand::ShowSavedKey(None));
        }
        for row in &mut self.snapshot.rows {
            if matches!(row.saved_key, SavedKey::Known(_)) {
                row.saved_key = SavedKey::Expected;
            }
        }
        self.expanded = None;
        self.held_row = None;
        self.edit = Edit::default();
    }

    /// What the model has to know of this menu, from the two facts that decide it. Told after each change of either.
    fn menu_state(&self) -> MenuState {
        match (&self.open, &self.expanded) {
            (None, _) => MenuState::Closed,
            (Some(_), Some(Expanded::Password(_))) => MenuState::Typing,
            (Some(_), _) => MenuState::Open,
        }
    }

    fn tell_menu(&self) {
        if let Some(h) = &self.handle {
            h.set_menu(self.menu_state());
        }
    }

    fn expand(&mut self, to: Expanded) {
        self.drop_line();
        if let Expanded::Active(key) = &to {
            // `ConnectionItem.qml`'s details: the key of the network in use is asked for while they are shown
            self.command(WifiCommand::ShowSavedKey(Some(key.clone())));
        }
        self.expanded = Some(to);
        self.tell_menu();
        self.show_line = true;
    }

    /// A click on a network's row (`ConnectionItem.qml` `changeState`, with this menu's lines in place of the stock applet's
    /// expanding item): a saved or an open network is connected at once; a new secured one or a failing saved secured one
    /// opens its key line; the one in use or deactivating opens "Disconnect". A second click closes its line.
    fn row_clicked(&mut self, key: WifiRowKey) {
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == key).cloned() else { return };
        if self.expanded.as_ref().is_some_and(|e| e.key() == &key) {
            self.collapse();
            return;
        }
        if row.is_active || row.state == WifiState::Deactivating || row.state == WifiState::Connecting && !scene::needs_key(&row) {
            self.expand(Expanded::Active(key));
        } else if scene::needs_key(&row) {
            self.expand(Expanded::Password(key));
        } else if row.saved_connection_path.is_some() {
            self.collapse();
            self.command(WifiCommand::Activate { key });
        } else if row.security == SecurityType::Enterprise {
            self.expand(Expanded::Note(key));
        } else {
            self.collapse();
            self.command(WifiCommand::AddAndActivate { key, psk: String::new() });
        }
    }

    fn connect_typed(&mut self) {
        let Some(Expanded::Password(key)) = self.expanded.clone() else { return };
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == key) else { return };
        if self.edit.valid(row.security) {
            let saved = row.saved_connection_path.is_some();
            let psk = std::mem::take(&mut self.edit.value);
            self.collapse();
            self.command(if saved { WifiCommand::Rekey { key, psk } } else { WifiCommand::AddAndActivate { key, psk } });
        }
    }

    fn activate(&mut self, hit: Hit) -> After {
        let on = self.snapshot.wireless_enabled && self.snapshot.hardware_enabled;
        // every click is in the journal (which control, never what was typed): a menu that "does not listen" can be read back
        log::info("wifi-menu", &[("click", &hit.name())]);
        match hit {
            Hit::Tab(tab) => {
                self.collapse();
                self.tab = tab;
                self.scroll = 0.0;
                self.ask_key();
            }
            Hit::Gear => return After::Run(vec!["systemsettings".into(), if self.tab == Tab::Bluetooth { "kcm_bluetooth" } else { "kcm_networkmanagement" }.into()]),
            Hit::WifiSwitch => self.command(WifiCommand::SetWireless(!on)),
            Hit::Rescan => self.command(WifiCommand::RequestScan),
            Hit::Row(key) => self.row_clicked(key),
            Hit::Password => {}
            Hit::Show => self.edit.show = !self.edit.show,
            Hit::Connect => self.connect_typed(),
            Hit::Disconnect(key) => {
                self.collapse();
                self.command(WifiCommand::Deactivate { key });
            }
            Hit::Airplane if self.snapshot.airplane.is_none() => {}
            Hit::Airplane => self.command(WifiCommand::SetAirplane(self.snapshot.airplane != Some(true))),
            Hit::Hotspot => {
                if let Some(hotspot) = self.snapshot.hotspot.as_ref().filter(|h| h.sensitive) {
                    self.command(WifiCommand::SetHotspot(!hotspot.active));
                }
            }
            Hit::BtSwitch => self.bt_command(BtCommand::SetPower(!self.bt_snapshot.pending_power.unwrap_or(self.bt_snapshot.powered))),
            Hit::BtRefresh => self.bt_command(BtCommand::Scan),
            Hit::BtReceive(mode) => {
                if self.bt_snapshot.receive.is_some() && self.bt_snapshot.receive != Some(mode) {
                    self.bt_command(BtCommand::SetReceive(mode));
                }
            }
            Hit::BtStart => self.bt_command(BtCommand::StartService),
            Hit::BtDevice(path) | Hit::BtPair(path) => self.bt_command(BtCommand::Device(path)),
            Hit::BtForget(path) => self.bt_command(BtCommand::Forget(path)),
            Hit::BtPin => {}
            Hit::BtConfirm => self.confirm_pin(),
            Hit::BtCancel => self.bt_command(BtCommand::Reply { accepted: false, text: String::new() }),
        }
        After::Nothing
    }

    /// A key while the menu is open: only the line being typed takes text — the key of a network, or the agent's PIN.
    fn key(&mut self, key: Key, text: &str) -> bool {
        if self.tab == Tab::Bluetooth {
            if !self.bt_snapshot.prompt.as_ref().is_some_and(|p| p.typed()) {
                return false;
            }
            self.show_line = true;
            if key == Key::Enter {
                self.confirm_pin();
            } else {
                self.pin.key(key, text);
            }
            return true;
        }
        if !matches!(self.expanded, Some(Expanded::Password(_))) {
            return false;
        }
        self.show_line = true;
        if key == Key::Enter {
            self.connect_typed();
        } else {
            self.edit.key(key, text);
        }
        true
    }

    /// The bar of the list as it was last laid out, at the scroll it has now.
    fn list_bar(&self) -> Option<Bar> {
        self.shown.bar(self.scroll)
    }
    fn point_bar(&mut self, p: Option<(f64, f64)>, now: Instant) -> bool {
        let bar = self.list_bar();
        let due = self.bar_shown.due(self.bar_grab.is_some(), now);
        let over = self.bar_shown.pointer(bar.as_ref(), p, self.bar_grab.is_some(), now);
        let hot = bar.zip(p).is_some_and(|(bar, p)| super::kit::inside(bar.thumb(self.bar_shown.over()), p));
        let lit = std::mem::replace(&mut self.bar_hot, hot) != hot;
        over || lit || due != self.bar_shown.due(self.bar_grab.is_some(), now)
    }
    /// The bars of the list and of the whole menu at `now`.
    fn frame(&mut self, now: Instant) { self.bar_shown.scrolled(self.scroll, now); self.bar_shown.frame(self.bar_grab.is_some(), now); self.view.frame(now); }
    /// The earliest time one of them wants to be drawn again.
    pub(crate) fn due(&self, now: Instant) -> Option<Instant> {
        [self.bar_shown.due(self.bar_grab.is_some(), now), self.view.due(now)].into_iter().flatten().min()
    }

    fn scene(&self) -> Scene {
        scene::build(&View { tab: self.tab, snapshot: &self.snapshot, order: &self.order, expanded: self.expanded.as_ref(), edit: &self.edit, scroll: self.scroll, bluetooth: &self.bt_snapshot, pin: &self.pin, icons: &self.icons, hover: self.hover.as_ref(), limit: self.limit, tab_width: self.tab_width }, &self.strings)
    }

    /// Both page tabs are as wide as the wider word and its hover pad.
    fn measure(&mut self, ui: &mut Ui) {
        let style = kit::style(ui, kit::scale::BODY_PT, ui.sky.foreground, 1.0);
        self.tab_width = scene::PAGES.iter().map(|(_, word)| ui.shape(word, &style).width).fold(0.0, f64::max).ceil() + 2.0 * kit::scale::INSET;
    }

    /// Lays the page out anew; a line that must be in view is scrolled to, in the list and then in the page.
    fn lay(&mut self) {
        let mut scene = self.scene();
        scene.height = scene.height.max(self.least);
        let show = std::mem::take(&mut self.show_line);
        if show && let Some((top, bottom)) = self.expanded.as_ref().and_then(|e| scene.row_span(e.key())) {
            scene.scroll = scene.scroll.min(top).max(bottom - scene.list.3).clamp(0.0, scene.max_scroll());
        }
        self.scroll = scene.scroll;
        self.view.set_size(WIDTH, scene.height);
        self.shown = scene;
        if show && let Some(line) = self.focus_rect() {
            self.view.reveal(line);
        }
    }

    /// An event of the window: the page that is higher than it scrolls, the rest is the menu's ([`MenuBody::input`]). Returns
    /// whether the picture changed, and what the application has to do.
    fn pointer(&mut self, ev: Ev, finger: bool, now: Instant) -> (bool, After) {
        self.input_now = now;
        self.input_finger = finger;
        let mut view = self.view;
        let done = view.input(self, ev, finger, now);
        self.view = view;
        done
    }

    /// Under the panel, centred on `anchor` and kept inside the panel's width; the compositor may slide it to stay on the screen.
    fn positioner(env: &Env<'_>, wm: &XdgWmBase, anchor: i32, panel_size: (i32, i32), size: (i32, i32)) -> XdgPositioner {
        let positioner = wm.create_positioner(env.qh, Plain);
        // `sky_screens.place_layer`: centred under the item, kept on the screen, `GAP` under the panel
        let x = (anchor - size.0 / 2).clamp(0, (panel_size.0 - size.0).max(0));
        positioner.set_anchor_rect(x, panel_size.1 + GAP_UNDER_PANEL - 1, 1, 1);
        positioner.set_anchor(Anchor::BottomLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_size(size.0, size.1);
        positioner.set_constraint_adjustment(ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY);
        positioner
    }

    fn open(&mut self, env: &mut Env<'_>, panel: u32, layer: &ZwlrLayerSurfaceV1, anchor: i32, panel_size: (i32, i32), dpr: f64) -> bool {
        let Some(wm) = env.globals.wm_base.as_ref() else { return false };
        self.generation = self.generation.wrapping_add(1);
        let now = Instant::now();
        self.bar_shown = Shown::new(now);
        self.opened();
        self.view = MenuView::new(self.limit, WIDTH, 0, now);
        self.least = 0;
        self.lay();
        // the window has the height of the page it opens on
        let size = (WIDTH, self.view.height());
        let surface = env.compositor.create_surface(env.qh);
        let viewport = env.globals.viewporter.get_viewport(&surface, env.qh, Plain);
        viewport.set_destination(size.0, size.1);
        // the one animation of every panel popup: KWin's slide from the top (`sky_slide.c`)
        let slide = env.globals.slide.as_ref().map(|m| {
            let s = m.create(&surface, env.qh, Plain);
            s.set_location(geometry::SLIDE_LOCATION);
            s.set_offset(geometry::SLIDE_OFFSET);
            s.commit();
            s
        });
        let xdg = wm.get_xdg_surface(&surface, env.qh, SurfaceData { generation: self.generation });
        let positioner = Self::positioner(env, wm, anchor, panel_size, size);
        let popup = xdg.get_popup(None, &positioner, env.qh, PopupData { generation: self.generation });
        positioner.destroy();
        // no `popup.grab`: see the module text
        layer.get_popup(&popup);
        xdg.set_window_geometry(0, 0, size.0, size.1);
        surface.commit();
        self.panel = Some(panel);
        self.open = Some(Open { generation: self.generation, surface, xdg, popup, viewport, slide, buffer: None, configured: false, dpr, size, anchor, panel_size, token: 0, resized: false });
        self.tell_menu();
        // an older compositor cannot move the window's edge: the page is then at least as high as the window, and scrolls in it
        if self.open.as_ref().is_some_and(|o| o.popup.version() < 3) {
            self.least = size.1;
            self.view = MenuView::new(size.1, WIDTH, size.1, now);
        }
        log::info("wifi-menu", &[("state", "open"), ("panel", &panel.to_string()), ("x", &anchor.to_string())]);
        true
    }

    fn close(&mut self) -> Option<u32> {
        let o = self.open.take()?;
        self.closed();
        if let Some(slide) = o.slide {
            slide.release();
        }
        o.popup.destroy();
        o.xdg.destroy();
        o.surface.attach(None, 0, 0);
        o.surface.commit();
        o.viewport.destroy();
        o.surface.destroy();
        log::info("wifi-menu", &[("state", "closed")]);
        self.panel.take()
    }

    fn paint(&mut self, ui: &mut Ui, env: &mut Env<'_>, now: Instant) {
        self.paint_now = now;
        self.measure(ui);
        self.lay();
        // every paint takes the bars to the present: a scroll made by a key or a new list shows them, a hide time that came starts the fade
        self.frame(now);
        let Some(o) = self.open.as_mut() else { return };
        // the window takes the page's height in place (`xdg_popup.reposition`, xdg_wm_base version 3): the compositor answers
        // with a configure, and the picture of the new size is attached then, with the new viewport and window geometry
        let size = (WIDTH, self.view.height());
        if size != o.size && let Some(wm) = env.globals.wm_base.as_ref() && o.popup.version() >= 3 {
            let positioner = Self::positioner(env, wm, o.anchor, o.panel_size, size);
            o.token = o.token.wrapping_add(1);
            o.popup.reposition(&positioner, o.token);
            positioner.destroy();
            o.size = size;
            o.configured = false;
            o.resized = true;
        }
        if !o.configured {
            return;
        }
        let dpr = o.dpr;
        let view = self.view;
        let Some(pm) = view.picture(self, ui, dpr, now) else { return };
        let Some(o) = self.open.as_mut() else { return };
        let Some(buffer) = buffer_of(env.pool, &pm) else { return };
        if buffer.attach_to(&o.surface).is_err() {
            return;
        }
        if std::mem::take(&mut o.resized) {
            o.viewport.set_destination(o.size.0, o.size.1);
            o.xdg.set_window_geometry(0, 0, o.size.0, o.size.1);
        }
        o.surface.damage_buffer(0, 0, pm.width() as i32, pm.height() as i32);
        o.surface.commit();
        o.buffer = Some(buffer);
    }
}

impl MenuBody for WifiPopup {
    fn size(&mut self, ui: &mut Ui) -> (i32, i32) {
        self.measure(ui);
        (WIDTH, self.scene().height)
    }
    fn follows_size(&self) -> bool { true }

    fn opened(&mut self) {
        self.tab = Tab::Wifi; // the Wi-Fi item always opens on Wi-Fi (`netmenu.menu`: `LAST_TAB = "wifi"`)
        self.scroll = 0.0;
        (self.list_drag, self.bar_grab, self.bar_hot, self.bar_pressed) = (None, None, false, false);
        self.key_asked.clear();
        (self.hover, self.pressed, self.over_list) = (None, None, false);
        self.order = self.snapshot.rows.iter().map(|r| r.key.clone()).collect();
        if let Some(h) = &self.bluetooth { h.set_visible(true); }
    }

    fn closed(&mut self) {
        self.collapse();
        (self.list_drag, self.bar_grab, self.bar_hot, self.bar_pressed) = (None, None, false, false);
        (self.hover, self.pressed, self.over_list) = (None, None, false);
        self.scroll = 0.0;
        if let Some(h) = &self.bluetooth { h.set_visible(false); }
    }

    fn refresh(&mut self) -> Refresh {
        WifiPopup::refresh(self);
        Refresh::Repaint
    }

    fn input(&mut self, ev: Ev) -> (bool, After) {
        let now = self.input_now;
        let result = (|| { match ev {
            Ev::Motion(pos) | Ev::Enter(pos) => {
                let lit = self.point_bar(Some(pos), now);
                if let Some((grab, bar)) = self.bar_grab.zip(self.list_bar()) {
                    let scroll = grab.moved_to(&bar, pos.1);
                    return (std::mem::replace(&mut self.scroll, scroll) != scroll || lit, After::Nothing);
                }
                if let Ev::Motion(_) = ev
                    && let Some((want, began)) = self.list_drag.as_mut().and_then(|drag| drag.moved_to(pos.1)) {
                    if began { self.pressed = None; }
                    let hover_changed = self.hover.take().is_some();
                    let scroll = want.clamp(0.0, self.shown.max_scroll());
                    let scrolled = std::mem::replace(&mut self.scroll, scroll) != scroll;
                    return (scrolled || hover_changed || lit, After::Nothing);
                }
                let (hover, over_list) = (self.shown.hit(pos), self.shown.in_list(pos));
                let left_list = std::mem::replace(&mut self.over_list, over_list) && !over_list;
                if left_list {
                    WifiPopup::refresh(self);
                }
                let changed = hover != self.hover;
                self.hover = hover;
                return (changed || left_list || lit, After::Nothing);
            }
            Ev::Leave | Ev::Cancel => {
                self.point_bar(None, now);
                (self.list_drag, self.bar_grab, self.bar_hot, self.bar_pressed) = (None, None, false, false);
                (self.hover, self.pressed, self.over_list) = (None, None, false);
                WifiPopup::refresh(self);
                return (true, After::Nothing);
            }
            // the bar's press and its release are the bar's alone: the row under the strip hears neither
            Ev::Button { button: Button::Left, down: true, pos } if !self.input_finger && self.list_bar().and_then(|bar| bar.press(pos, self.bar_shown.over())).is_some() => {
                if let Some(press) = self.list_bar().and_then(|bar| bar.press(pos, self.bar_shown.over())) {
                    (self.list_drag, self.pressed, self.bar_pressed) = (None, None, true);
                    match press {
                        Press::Thumb(grab) => self.bar_grab = Some(grab),
                        Press::Page(scroll) => self.scroll = scroll,
                    }
                }
                return (true, After::Nothing);
            }
            Ev::Button { button: Button::Left, down: false, pos } if self.bar_pressed => {
                self.bar_pressed = false;
                self.bar_grab = None;
                self.point_bar(Some(pos), now);
                return (true, After::Nothing);
            }
            Ev::Button { button: Button::Left, down: true, pos } => {
                self.pressed = self.shown.hit(pos);
                self.list_drag = (self.shown.in_list(pos) && self.shown.max_scroll() > 0.0).then(|| DragScroll::begin(pos.1, self.scroll));
            }
            Ev::Button { button: Button::Left, down: false, pos } => {
                if self.list_drag.take().is_some_and(|drag| drag.scrolling()) { return (true, After::Nothing); }
                if let Some(hit) = self.pressed.take().filter(|hit| self.shown.hit(pos).as_ref() == Some(hit)) {
                    let after = self.activate(hit);
                    return (true, after);
                }
            }
            // a list that is shown whole leaves the wheel to the page
            Ev::Wheel { steps, pos } if self.shown.in_list(pos) => {
                // a wheel step is three rows
                let scroll = self.shown.scrolled(self.wheel.take(steps * 3.0));
                return (std::mem::replace(&mut self.scroll, scroll) != scroll, After::Nothing);
            }
            _ => {}
        }
        (false, After::Nothing)
        })();
        self.bar_shown.scrolled(self.scroll, now);
        result
    }

    fn key(&mut self, key: MenuKey) -> (bool, After) {
        let mut buffer = [0; 4];
        let (key, text): (Key, &str) = match key {
            MenuKey::Escape => return (false, After::Close),
            MenuKey::Enter => (Key::Enter, ""),
            MenuKey::BackSpace => (Key::Backspace, ""),
            MenuKey::Left => (Key::Left, ""),
            MenuKey::Right => (Key::Right, ""),
            MenuKey::Space => (Key::Text, " "),
            MenuKey::Char(c) => (Key::Text, c.encode_utf8(&mut buffer)),
            _ => return (false, After::Nothing),
        };
        (WifiPopup::key(self, key, text), After::Nothing)
    }

    fn render(&mut self, ui: &mut Ui, dpr: f64) -> Option<tiny_skia::Pixmap> {
        paint::render(ui, &self.shown, self.hover.as_ref(), (&self.bar_shown, self.bar_hot, self.bar_grab.is_some()), self.paint_now, dpr)
    }

    fn hint(&self) -> Option<kit::Hint> {
        self.hover.as_ref().and_then(|hit| self.shown.hint(hit))
    }

    fn dragging(&self) -> bool { self.list_drag.is_some() || self.bar_grab.is_some() }

    /// The line that is open on the page: the network's row with its key or its details, or the pairing question.
    fn focus_rect(&self) -> Option<kit::R> {
        if self.tab == Tab::Bluetooth {
            return self.shown.prompt;
        }
        let (top, bottom) = self.shown.row_span(self.expanded.as_ref()?.key())?;
        Some((self.shown.list.0, self.shown.list.1 + top - self.shown.scroll, self.shown.list.2, bottom - top))
    }
}

pub struct SurfaceData {
    generation: u32,
}
impl Dispatch2<XdgSurface, App> for SurfaceData {
    fn event(
        &self,
        app: &mut App,
        proxy: &XdgSurface,
        event: xdg_surface::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            proxy.ack_configure(serial);
            if app.wifi_popup.open.as_ref().is_some_and(|o| o.generation == self.generation && o.xdg == *proxy) {
                app.wifi_configured();
            }
        }
    }
}
pub struct PopupData {
    generation: u32,
}
impl Dispatch2<XdgPopup, App> for PopupData {
    fn event(
        &self,
        app: &mut App,
        _: &XdgPopup,
        event: xdg_popup::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        match event {
            // where KWin put the menu (the layer surface's coordinates): the journal can answer "where was it"
            xdg_popup::Event::Configure { x, y, width, height } => log::info("wifi-menu", &[("state", "placed"), ("x", &x.to_string()), ("y", &y.to_string()), ("size", &format!("{width}x{height}"))]),
            xdg_popup::Event::PopupDone if app.wifi_popup.open.as_ref().is_some_and(|o| o.generation == self.generation) => app.close_wifi(),
            _ => {}
        }
    }
}

impl App {
    pub(crate) fn wifi_woke(&mut self) {
        self.wifi_popup.refresh();
        self.wifi_paint();
        self.sync_text_input();
    }
    /// The one fact sent to the seat's text input: which active menu line accepts typed text.
    fn typed_line(&self) -> super::text_input::Typed {
        use super::text_input::Typed;
        if self.wifi_popup.typing() { Typed::Secret }
        else if self.own_menus.kind() == Some(super::own_menu::MenuKind::Weather) && self.own_menus.weather.typing() { Typed::Plain }
        else { Typed::Nothing }
    }
    /// Tell the compositor which line is being typed after an input event, key, fresh data, menu transition, or focus arrival.
    pub(crate) fn sync_text_input(&mut self) {
        self.text_input.sync(self.typed_line());
    }
    /// Route committed input-method text to the line currently being typed.
    pub(crate) fn input_method_text(&mut self, changes: &[super::text_input::Change]) {
        match self.typed_line() {
            super::text_input::Typed::Secret => {
                if self.wifi_popup.text(changes) { self.wifi_paint(); }
            }
            super::text_input::Typed::Plain => {
                let changed = self.own_menus.weather.text(changes);
                if changed { self.own_menu_paint(); }
            }
            super::text_input::Typed::Nothing => {}
        }
    }
    pub(crate) fn wifi_paint(&mut self) {
        let now = Instant::now();
        let mut env = Env {
            globals: &self.globals,
            compositor: &self.compositor,
            pool: &mut self.pool,
            qh: &self.qh,
            tip_shadow: None,
            menu_shadow: None,
        };
        if let Some(ui) = self.surfaces.menu_mut().1 {
            self.wifi_popup.paint(ui, &mut env, now);
        }
        self.sync_menu_frame(now);
    }
    pub(crate) fn wifi_configured(&mut self) {
        if let Some(o) = self.wifi_popup.open.as_mut() {
            o.configured = true;
        }
        self.wifi_paint();
    }
    pub(crate) fn wifi_input(&mut self, ev: Ev, finger: bool, now: Instant) {
        if !self.wifi_popup.is_open() {
            return;
        }
        let (changed, after) = self.wifi_popup.pointer(ev, finger, now);
        if let After::Run(argv) = after {
            let at = self.wifi_popup.panel().and_then(|id| self.panels.iter().position(|p| p.id == id));
            self.close_wifi();
            if let (Some(at), Some(plan)) = (at, crate::data::runapp::command(argv)) {
                self.launch(at, plan);
            }
            return;
        }
        if changed {
            self.wifi_paint();
        }
        self.sync_text_input();
    }
    pub(crate) fn wifi_key(&mut self, event: KeyEvent) {
        if !self.wifi_popup.is_open() {
            return;
        }
        let key = match event.keysym {
            Keysym::Escape => Key::Escape,
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
            Keysym::BackSpace => Key::Backspace,
            Keysym::Delete => Key::Delete,
            Keysym::Left => Key::Left,
            Keysym::Right => Key::Right,
            Keysym::Home => Key::Home,
            Keysym::End => Key::End,
            _ => Key::Text,
        };
        if key == Key::Escape {
            self.close_wifi();
            return;
        }
        let text = event.utf8.as_deref().unwrap_or("");
        if (key != Key::Text || !text.is_empty()) && self.wifi_popup.key(key, text) {
            self.wifi_paint();
        }
        self.sync_text_input();
    }
    pub(crate) fn toggle_wifi(&mut self, at: usize, anchor: i32) {
        let Some(on) = self.panels.get(at).map(|p| p.id) else { return };
        // a menu open on another screen moves here; one of this panel closes
        let here = |panel: Option<u32>| panel == Some(on);
        let opens = toggled(here(self.wifi_popup.panel()), here(self.wifi_open_at_press));
        self.close_wifi();
        if !opens {
            return;
        }
        let Some(panel) = self.panels.get(at) else {
            return;
        };
        let Some(placement) = panel.placement() else {
            return;
        };
        let origin = self.origin_of(panel);
        let limit = menu_view::limit(self.output_state.info(&panel.output).and_then(|i| i.logical_size).map(|s| s.1));
        let (id, layer) = (panel.id, panel.layer().clone());
        let size = (placement.logical.0 as i32, placement.logical.1 as i32);
        if let Some(h) = self.loop_handle.clone() {
            self.wifi_popup.ensure_worker(&h);
        }
        self.wifi_popup.icons = self.inputs.items.iter().find(|i| i.kind == "wifi").map(|i| i.menu_icons.clone()).unwrap_or_default();
        self.wifi_popup.limit = limit;
        self.wifi_popup.refresh();
        self.take_keyboard(at);
        let mut env = Env {
            globals: &self.globals,
            compositor: &self.compositor,
            pool: &mut self.pool,
            qh: &self.qh,
            tip_shadow: None,
            menu_shadow: None,
        };
        if !self.wifi_popup.open(
            &mut env,
            id,
            &layer,
            anchor,
            size,
            f64::from(placement.scale120) / 120.0,
        ) {
            self.drop_keyboard(id);
            return;
        }
        // the item's underline: the menu is open under its centre, at the panel's bottom
        self.panel_menu(Some((f64::from(origin.0 + anchor), f64::from(origin.1 + size.1))));
    }
    pub(crate) fn close_wifi(&mut self) {
        let Some(id) = self.wifi_popup.close() else {
            return;
        };
        self.sync_text_input();
        self.panel_menu(None);
        self.drop_keyboard(id);
        self.sync_menu_frame(Instant::now());
    }
}

#[cfg(test)]
mod tests;
