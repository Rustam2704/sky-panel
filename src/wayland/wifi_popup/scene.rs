//! What the network menu shows and where: the owner's menu of `netmenu.py` `build_popup` (two tabs and the settings gear;
//! the Wi-Fi page: the state with its rescan and switch, the list of networks, airplane mode and the hotspot as two picture buttons),
//! with the three things the Python menu could not do: a row says what its network is doing, the key of a new network is typed
//! in the row's own line, and the network in use can be left.
//!
//! One function builds the scene; the painter draws its items and the pointer is tested against the same items, so a picture
//! and its click target cannot disagree.


use super::kit::scale::{BUTTON, BUTTON_TEXT_INSET, GAP, GROUP, INSET, OPTICAL, PAD, ROW, ROW2, STATE_BUTTON};
use super::kit::{ButtonKind, Hint, R, RowIcon, inside, row_plate};
use super::{Edit, Expanded};
use crate::wayland::scrollbar::Bar;
use crate::data::bluetooth_menu::{BtPrompt, BtSnapshot, BtStatus, DeviceMethod, ReceiveMode};
use crate::data::strings::Strings;
use crate::data::wifi_menu::{SavedKey, SecurityType, WifiRow, WifiRowKey, WifiSnapshot, WifiState, status_line};
use crate::render::menu_icons::{Glyph, Slot, signal_bars};

/// The menu's width (16.12 redesign: rows are bare, so it is narrower than the 442 px of `popmenu.py`). Its height follows the
/// page: [`Scene::height`].
pub const WIDTH: i32 = 400;
const W: f64 = WIDTH as f64;
/// The width of the text column (the first column starts at `PAD`, the last ends at `W - PAD`).
const INNER: f64 = W - 2.0 * PAD;
/// The list shows this much at most, then scrolls (the network in use, two lines high, and three more, or two that say why
/// they failed; three devices).
const LIST_MAX: f64 = 176.0;
/// The width of a picture button of the footer, and the gap between the buttons and the line beside them.
const STATE_W: f64 = 48.0;
const STATE_TEXT_GAP: f64 = 12.0;
/// The switch (kit: 40 x 22 at the right edge of its box); the box is as high as a button, so it is as easy to hit.
const SWITCH: (f64, f64) = (40.0, BUTTON);
/// A network's plate with its key field: the name's line (`ROW`), the field under it, a margin.
const KEY_TOP: f64 = ROW - 2.0;
const KEY_PLATE: f64 = KEY_TOP + BUTTON + 6.0;
/// A plate with a third line (the saved key under the address line).
const ROW3: f64 = ROW2 + 16.0;
/// The x of an icon button whose glyph stands on the right column (`W - PAD`).
const RIGHT_ICON_X: f64 = W - PAD + OPTICAL - BUTTON;
/// The icons of the lines under a row (owner, 11.11): the eye shows the key, the crossed eye hides it; the plug connects,
/// the open plug disconnects.
pub const ICON_SHOW: &str = "view-reveal-symbolic";
pub const ICON_HIDE: &str = "view-conceal-symbolic";
pub const ICON_CONNECT: &str = "go-next-symbolic";
pub const ICON_DISCONNECT: &str = "network-disconnect-symbolic";
pub const ICON_REFRESH: &str = "view-refresh-symbolic";
pub const ICON_GEAR: &str = "preferences-system-symbolic";
/// The Wi-Fi page's text column starts this far right of `PAD`: the icon column (a network's signal)
/// stands before it, as the Bluetooth page's device icons do (owner 17.12: one column).
pub const TEXT: f64 = 28.0;
/// The box of a ghost button at the right end of a row (Forget, Pair): its text ends on the column, the box reaches
/// `BUTTON_TEXT_INSET` past it; the width holds the longest translation.
const GHOST_RIGHT_W: f64 = 96.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Wifi,
    Bluetooth,
}

/// The pages and their words (the same in every language).
pub const PAGES: [(Tab, &str); 2] = [(Tab::Wifi, "Wi-Fi"), (Tab::Bluetooth, "Bluetooth")];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(Tab),
    Gear,
    WifiSwitch,
    Row(WifiRowKey),
    Password,
    Show,
    Connect,
    Disconnect(WifiRowKey),
    Rescan,
    Airplane,
    Hotspot,
    BtSwitch,
    BtRefresh,
    BtReceive(ReceiveMode),
    BtStart,
    BtDevice(String),
    BtForget(String),
    BtPair(String),
    BtPin,
    BtConfirm,
    BtCancel,
}

impl Hit {
    /// The control's name for the journal; a network or a device is named by its object path.
    pub fn name(&self) -> String {
        match self {
            Hit::Row(key) | Hit::Disconnect(key) => format!("{}:{}{}", if matches!(self, Hit::Row(_)) { "row" } else { "disconnect" }, key.connection_path, if key.connection_path == "/" { key.ap_path.as_str() } else { "" }),
            Hit::BtDevice(path) => format!("bt-device:{path}"),
            Hit::BtForget(path) => format!("bt-forget:{path}"),
            Hit::BtPair(path) => format!("bt-pair:{path}"),
            Hit::Tab(tab) => format!("tab:{tab:?}").to_lowercase(),
            other => format!("{other:?}").to_lowercase(),
        }
    }
}

/// Where a button's text stands: centred in its box, or on the column's right edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Centre,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    /// Explanations and states (`kit::secondary`).
    Secondary,
    /// What is disabled or unavailable.
    Muted,
    Light,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// A page of the menu: its word in the middle of the box (both boxes have one size), no fill; the open one has foreground text and
    /// a 2 px light line under it, the other secondary text.
    Page { label: String, checked: bool },
    /// A choice of a row of choices, drawn as the pages are, the pad hugging the word; `Right` ends the text on the box's right edge
    /// (the last choice, so its text ends on the column).
    Tab { label: String, checked: bool, align: Side },
    /// `kit::icon_button`: a borderless 32 x 32 hit area with an icon (settings, refresh, the eye, connect, disconnect).
    IconButton { icon: &'static str, enabled: bool },
    /// One line of text: BODY, or CAPTION when `small`.
    Label { text: String, tone: Tone, small: bool },
    /// One CAPTION line in the secondary colour whose `word` is written in the colour of danger.
    Warning { text: String, word: String },
    Switch { on: bool, enabled: bool },
    /// `kit::text_button`; a ghost button may write its text ending on the right column (`Right`), not centred in `rect`.
    Button { label: String, kind: ButtonKind, enabled: bool, align: Side },
    /// The code of a pairing question: its words in CAPTION over the number in VALUE.
    Code { caption: String, value: String },
    /// A network on a row plate: its name (a chosen row, the one in use or the one whose key is typed, has the accent tint), with
    /// `caption` and `third` under the name, and on the right what it is doing or its signal, and the lock; `reserve` is the width
    /// kept clear of the name for a button at the end; the lines are laid in the first `top` of the plate (the rest is the key's
    /// field).
    /// `bars` is how many arcs of its signal glyph are lit, in the icon column before the name.
    Net { name: String, caption: String, caption_tone: Tone, third: String, chosen: bool, right: String, tone: Tone, lock: bool, reserve: f64, top: f64, bars: u8 },
    /// A picture button (airplane mode, the hotspot): the chosen picture or the panel's glyph, lit while it is on and in the secondary colour while it is off.
    State { icon: RowIcon, on: bool, enabled: bool },
    /// A Bluetooth device on a row plate: its icon, name, and its state under the name (the connected one is the chosen row);
    /// `reserve` is the width of what lies at the right end of the row (the forget button), kept clear of the name.
    Device { icon: String, name: String, state: String, tone: Tone, connected: bool, reserve: f64 },
    Entry { shown: String, placeholder: String, caret: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub rect: R,
    pub draw: Draw,
    pub hit: Option<Hit>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    /// The window's height: the page's content, the list cut at a whole row.
    pub height: i32,
    /// Items at window coordinates.
    pub fixed: Vec<Item>,
    /// The scrolling list's window rectangle (the whole width: its rows' plates reach `INSET` out of the text column); `rows`
    /// are in the list's own coordinates (before `scroll`), x as in the window.
    pub list: R,
    pub rows: Vec<Item>,
    /// Height of all rows.
    pub content: f64,
    pub scroll: f64,
    /// The pairing question at the page's foot.
    pub prompt: Option<R>,
    /// The name and the state of the picture buttons, which have no words of their own.
    pub names: Vec<(Hit, String, String)>,
}

impl Scene {
    pub fn max_scroll(&self) -> f64 {
        (self.content - self.list.3).max(0.0)
    }

    /// The bar of the list when it is scrolled by `scroll`; `None` for a list that is shown whole.
    pub fn bar(&self, scroll: f64) -> Option<Bar> {
        Bar::new(self.list, self.content, scroll)
    }

    /// The control under the pointer: a fixed one, else a row of the list.
    pub fn hit(&self, p: (f64, f64)) -> Option<Hit> {
        if let Some(found) = self.fixed.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, p)) {
            return found.hit.clone();
        }
        if !inside(self.list, p) {
            return None;
        }
        let q = (p.0 - self.list.0, p.1 - self.list.1 + self.scroll);
        self.rows.iter().rev().find(|i| i.hit.is_some() && inside(i.rect, q)).and_then(|i| i.hit.clone())
    }

    /// The hint of a picture button.
    pub fn hint(&self, hit: &Hit) -> Option<Hint> {
        let (_, title, note) = self.names.iter().find(|(named, ..)| named == hit)?;
        let rect = self.fixed.iter().find(|i| i.hit.as_ref() == Some(hit))?.rect;
        Some(Hint { rect, title: title.clone(), note: note.clone() })
    }

    /// The tops of the list's units: a network with what belongs to it, a device, the line about the whole list (it starts on the
    /// column; a network's own line stands under its name).
    fn unit_tops(&self) -> Vec<f64> {
        self.rows.iter().filter(|i| matches!(i.draw, Draw::Net { .. } | Draw::Device { .. }) || matches!(i.draw, Draw::Label { .. }) && i.rect.0 == PAD).map(|i| i.rect.1).collect()
    }

    /// The list's height where the page has `room` for it: all of it up to [`LIST_MAX`], else up to the last whole row that fits,
    /// so the list ends on a row and not in the middle of one. Where not even two rows fit (the ScreenPad) the list is whole and
    /// the page scrolls instead (`menu_view`): one thing scrolls, never a list inside a page.
    fn list_fit(&self, room: f64) -> f64 {
        let tops = self.unit_tops();
        let end = |n: usize| tops.get(n + 1).map_or(self.content, |next| next - GAP);
        let most = LIST_MAX.min(room);
        if self.content <= most || room < end(1) {
            return self.content;
        }
        (0..tops.len()).map(end).filter(|end| *end <= most + 0.01).reduce(f64::max).unwrap_or(most)
    }

    /// Where the list scrolls to `rows` further (down is negative); it rests with a row at its top.
    pub fn scrolled(&self, rows: i32) -> f64 {
        if rows == 0 {
            return self.scroll;
        }
        let max = self.max_scroll();
        let mut stops = self.unit_tops();
        stops.retain(|top| *top < max - 0.5);
        stops.insert(0, 0.0);
        stops.push(max);
        let (down, rows) = (rows < 0, rows.unsigned_abs() as usize);
        if down {
            stops.into_iter().filter(|stop| *stop > self.scroll + 0.5).nth(rows - 1).unwrap_or(max)
        } else {
            stops.into_iter().rev().filter(|stop| *stop < self.scroll - 0.5).nth(rows - 1).unwrap_or(0.0)
        }
    }

    /// Is a row cut by the list's top edge, by its bottom edge: only then does the list fade there.
    pub fn cuts(&self) -> (bool, bool) {
        let straddles = |edge: f64| self.rows.iter().any(|i| i.rect.1 < edge - 0.5 && i.rect.1 + i.rect.3 > edge + 0.5);
        (self.scroll > 0.0 && straddles(self.scroll), self.scroll < self.max_scroll() && straddles(self.scroll + self.list.3))
    }

    pub fn in_list(&self, p: (f64, f64)) -> bool {
        inside(self.list, p)
    }

    /// Where a row is in the list (to scroll it into view).
    pub fn row_span(&self, key: &WifiRowKey) -> Option<(f64, f64)> {
        let top = self.rows.iter().find(|i| i.hit == Some(Hit::Row(key.clone()))).map(|i| i.rect.1)?;
        let bottom = self.rows.iter().filter(|i| i.rect.1 >= top).take_while(|i| !matches!(&i.hit, Some(Hit::Row(k)) if k != key)).map(|i| i.rect.1 + i.rect.3).fold(top, f64::max);
        Some((top, bottom))
    }
}

/// What the view holds besides the model's snapshot.
pub struct View<'a> {
    pub tab: Tab,
    pub snapshot: &'a WifiSnapshot,
    /// The rows in the order they are shown (the model's order, held still while the pointer is over the list).
    pub order: &'a [WifiRowKey],
    pub expanded: Option<&'a Expanded>,
    pub edit: &'a Edit,
    pub scroll: f64,
    pub bluetooth: &'a BtSnapshot,
    /// The PIN / passkey being typed for the pairing agent.
    pub pin: &'a Edit,
    /// The Wi-Fi item's chosen pictures (`item.wifi.menu_icons`): slot key -> value.
    pub icons: &'a std::collections::BTreeMap<String, String>,
    /// The control under the pointer (the hotspot's button says what it costs before it is pressed).
    pub hover: Option<&'a Hit>,
    /// The greatest height of the window (`menu_view::limit`).
    pub limit: i32,
    /// The width of both page tabs: the wider word's, measured by the menu with its font.
    pub tab_width: f64,
}

/// Is this network one the list shows: in range, or doing something.
pub fn listed(row: &WifiRow) -> bool {
    !row.ap_path.is_empty() && row.ap_path != "/" || row.is_active || !matches!(row.state, WifiState::Disconnected)
}

/// A network a key is typed for (WEP, WPA-PSK, SAE) and not in use: its open key line stays open through the retries of a
/// failing saved profile (Connecting, Failed, Disconnected), and goes when the network is in use.
pub fn takes_key(row: &WifiRow) -> bool {
    matches!(row.security, SecurityType::Wep | SecurityType::WpaPsk | SecurityType::Sae) && !row.is_active && row.state != WifiState::Connected
}

pub fn needs_key(row: &WifiRow) -> bool {
    matches!(row.security, SecurityType::Wep | SecurityType::WpaPsk | SecurityType::Sae)
        && (row.saved_connection_path.is_none() || matches!(row.state, WifiState::Connecting | WifiState::Failed(_)))
}

/// The line under the network in use: its address, band and speed, as the model's details have them.
fn connection_line(row: &WifiRow) -> String {
    let find = |name: &str| row.details.iter().flat_map(|section| &section.entries).find(|(label, _)| label == name).map(|(_, value)| value.as_str());
    // the band without its channel: the line is short
    ["IPv4 Address", "Frequency", "Connection Speed"].into_iter().filter_map(find).map(|value| value.split(" (").next().unwrap_or(value)).collect::<Vec<_>>().join("  ·  ")
}

/// Height of the saved key's line under the details.
const KEY_LINE_H: f64 = 20.0;

/// The saved key's line: "Password  ·  <key>", the label alone while the key is on its way, none without a key.
fn key_line(key: &SavedKey, s: &Strings) -> Option<String> {
    match key {
        SavedKey::None => None,
        SavedKey::Expected => Some(s.t("net.saved_key").to_string()),
        SavedKey::Known(value) => Some(format!("{}  ·  {value}", s.t("net.saved_key"))),
    }
}

/// The words of a failure: NetworkManager's reason (`reason:<n>` of the model) in the owner's strings, anything else (a bus
/// error) as it came.
pub fn failure_text(reason: &str, name: &str, s: &Strings) -> String {
    if let Some(key) = reason.strip_prefix("status:") { return s.t1(&format!("net.status.{key}"), name); }
    let Some(code) = reason.strip_prefix("reason:") else { return reason.to_string() };
    let key = format!("net.reason.{code}");
    let known = s.t(&key);
    if known == key { s.t1("net.reason.other", code) } else { known.to_string() }
}

fn label(text: &str, rect: R) -> Item {
    Item { rect, draw: Draw::Label { text: text.to_string(), tone: Tone::Normal, small: false }, hit: None }
}

/// A line of explanation (CAPTION, secondary).
fn caption(text: String, rect: R) -> Item {
    Item { rect, draw: Draw::Label { text, tone: Tone::Secondary, small: true }, hit: None }
}

/// A switch whose box ends at `right`, vertically centred in a row of height `h` that starts at `y`.
fn switch_at(right: f64, y: f64, h: f64, on: bool, enabled: bool, hit: Hit) -> Item {
    Item { rect: (right - SWITCH.0, y + (h - SWITCH.1) / 2.0, SWITCH.0, SWITCH.1), draw: Draw::Switch { on, enabled }, hit: enabled.then_some(hit) }
}

fn button(label: &str, kind: ButtonKind, rect: R, hit: Option<Hit>) -> Item {
    Item { rect, draw: Draw::Button { label: label.to_string(), kind, enabled: true, align: Side::Centre }, hit }
}

/// A ghost button whose text ends on the right column, centred on a row of height `h` that starts at `y`.
fn ghost_right(label: &str, y: f64, h: f64, hit: Hit) -> Item {
    Item { rect: (W - PAD + BUTTON_TEXT_INSET - GHOST_RIGHT_W, y + (h - BUTTON) / 2.0, GHOST_RIGHT_W, BUTTON), draw: Draw::Button { label: label.to_string(), kind: ButtonKind::Ghost, enabled: true, align: Side::Right }, hit: Some(hit) }
}

/// A square icon button, `BUTTON` wide.
fn icon_button(icon: &'static str, enabled: bool, x: f64, y: f64, hit: Option<Hit>) -> Item {
    Item { rect: (x, y, BUTTON, BUTTON), draw: Draw::IconButton { icon, enabled }, hit }
}

/// The plate of a list row at `y` of the list (list x is the window's x).
fn plate(y: f64, height: f64) -> R {
    row_plate(W, y, height)
}

/// What a network's plate shows besides its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetMode {
    Plain,
    /// The details of the network in use are open: its address line, the saved key under it.
    Details,
    /// The key is typed in a field inside the plate.
    Typing,
}

/// A network's row. `Details` = its line is open: the details take the place of "Connected" under the name, `third` (the saved
/// key) is a third line, and the way out (`Disconnect`) takes the place of the signal. `Typing` = the plate grows by the key's
/// field (placed by the caller).
fn net_row(row: &WifiRow, y: f64, mode: NetMode, third: &str, s: &Strings) -> Item {
    let (right, tone) = match &row.state {
        WifiState::Connecting => (s.t("net.row.connecting").to_string(), Tone::Light),
        WifiState::Deactivating => (s.t("net.row.disconnecting").to_string(), Tone::Muted),
        WifiState::Failed(_) => (s.t("net.row.failed").to_string(), Tone::Danger),
        // the signal is the glyph in the icon column (owner 17.12: the level on the left instead of the percent on the right)
        WifiState::Connected | WifiState::Disconnected => (String::new(), Tone::Secondary),
    };
    let name = if row.ssid.is_empty() { row.name.clone() } else { row.ssid.clone() };
    let active = row.is_active && row.state == WifiState::Connected;
    let opened = active && mode == NetMode::Details;
    let typing = mode == NetMode::Typing;
    let line = connection_line(row);
    let (caption, caption_tone) = match (active, opened && !line.is_empty()) {
        (false, _) => (String::new(), Tone::Light),
        (true, true) => (line, Tone::Secondary),
        (true, false) => (s.t("net.bt.connected").to_string(), Tone::Light),
    };
    let third = if opened { third.to_string() } else { String::new() };
    let height = if typing { KEY_PLATE } else if !third.is_empty() { ROW3 } else if active { ROW2 } else { ROW };
    let secured = !matches!(row.security, SecurityType::Open | SecurityType::Owe);
    Item {
        rect: plate(y, height),
        draw: Draw::Net { name, caption, caption_tone, third, chosen: active || typing, right: if opened { String::new() } else { right }, tone, lock: secured && !opened, reserve: if opened { BUTTON + GAP } else { 0.0 }, top: if typing { ROW } else { height }, bars: signal_bars(row.signal) },
        hit: Some(Hit::Row(row.key.clone())),
    }
}

fn hotspot_details(active: bool, name: &str, password: &str) -> Option<String> {
    (active && !name.is_empty()).then(|| {
        if password.is_empty() { name.to_string() } else { format!("{name}  ·  {password}") }
    })
}

/// The scene of the open menu.
pub fn build(view: &View<'_>, s: &Strings) -> Scene {
    let mut scene = Scene { scroll: view.scroll, ..Scene::default() };
    let mut x = PAD - INSET;
    for (tab, name) in PAGES {
        scene.fixed.push(Item { rect: (x, PAD, view.tab_width, BUTTON), draw: Draw::Page { label: name.to_string(), checked: view.tab == tab }, hit: Some(Hit::Tab(tab)) });
        x += view.tab_width + GAP;
    }
    scene.fixed.push(icon_button(ICON_GEAR, true, RIGHT_ICON_X, PAD, Some(Hit::Gear)));
    let bottom = match view.tab {
        Tab::Wifi => wifi_page(view, s, &mut scene),
        Tab::Bluetooth => bluetooth_page(view, s, &mut scene),
    };
    scene.height = (bottom + PAD).ceil() as i32;
    scene.scroll = scene.scroll.clamp(0.0, scene.max_scroll());
    scene
}

/// The refresh button and the page's switch in the tabs' row, left of the gear: `[tabs] ... [refresh][switch][gear]`.
fn header_controls(scene: &mut Scene, refresh: (bool, Hit), switch: (bool, bool, Hit)) {
    let switch_right = RIGHT_ICON_X - GAP;
    scene.fixed.push(switch_at(switch_right, PAD, BUTTON, switch.0, switch.1, switch.2));
    let refresh_x = switch_right - SWITCH.0 - GAP - BUTTON;
    scene.fixed.push(icon_button(ICON_REFRESH, refresh.0, refresh_x, PAD, refresh.0.then_some(refresh.1)));
}

/// Puts the list of `rows` (already in `scene.rows`, `content` high) at `y`, in the height that `limit` and the `under` px below the
/// list leave it; returns the y of what follows it.
fn place_list(scene: &mut Scene, y: f64, under: f64, limit: i32) -> f64 {
    let height = scene.list_fit(f64::from(limit) - y - under);
    if height <= 0.0 {
        return y;
    }
    scene.list = (0.0, y, W, height);
    y + height + GROUP
}

/// Does the status line carry news the page does not already show (a row says it is connecting, a failed row says why, the
/// network in use is the chosen row)?
fn status_news(key: &str, failed_row: bool) -> bool {
    match key {
        "net.status.nm_down" | "net.status.error" | "net.status.gone" | "net.status.hotspot_starting" | "net.status.unavailable" | "net.status.wifi_on" | "net.status.wifi_off" | "net.status.airplane_on" | "net.status.airplane_off" | "net.status.hotspot_on" | "net.status.hotspot_off" => true,
        "net.status.check_key" | "net.status.wrong_key" | "net.status.out_of_range" | "net.status.no_address" | "net.status.failed" => !failed_row,
        _ => false,
    }
}

/// Returns the y under the page's last row.
fn wifi_page(view: &View<'_>, s: &Strings, scene: &mut Scene) -> f64 {
    let snap = view.snapshot;
    let on = snap.wireless_enabled && snap.hardware_enabled;
    let (status_key, status_name) = status_line(snap);
    let status = status_name.map_or_else(|| s.t(status_key).to_string(), |name| s.t1(status_key, &name));
    header_controls(scene, (on, Hit::Rescan), (on, snap.hardware_enabled, Hit::WifiSwitch));
    let mut top = PAD + BUTTON + GROUP;
    // the list is right under the header; news that no row says (the service is down, a switch is on its way) is a line above it
    if on && status_news(status_key, snap.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_)))) {
        scene.fixed.push(caption(status.clone(), (PAD, top, INNER, KEY_LINE_H)));
        top += KEY_LINE_H + GAP;
    }

    let mut y = 0.0;
    let mut shown = 0;
    for key in view.order {
        let Some(row) = snap.rows.iter().find(|r| &r.key == key).filter(|r| on && listed(r)) else { continue };
        let typing = matches!(view.expanded, Some(Expanded::Password(k)) if k == key);
        let details = matches!(view.expanded, Some(Expanded::Active(k)) if k == key);
        // the line is there from the first frame, its value fills it in
        let third = if details { key_line(&row.saved_key, s).unwrap_or_default() } else { String::new() };
        let mode = if typing { NetMode::Typing } else if details { NetMode::Details } else { NetMode::Plain };
        let net = net_row(row, y, mode, &third, s);
        let plate_h = net.rect.3;
        scene.rows.push(net);
        shown += 1;
        if typing {
            // the key's field inside the plate under the name; the eye and connect glyphs stand in the column of locks and signals
            let field_y = y + KEY_TOP;
            let connect_x = RIGHT_ICON_X;
            let eye_x = connect_x - BUTTON - GAP;
            let mut field_right = eye_x - GAP;
            if row.saved_connection_path.is_some() && row.state == WifiState::Connecting {
                let way_out = eye_x - BUTTON - GAP;
                scene.rows.push(icon_button(ICON_DISCONNECT, true, way_out, field_y, Some(Hit::Disconnect(key.clone()))));
                field_right = way_out - GAP;
            }
            scene.rows.push(Item { rect: (PAD + TEXT, field_y, field_right - PAD - TEXT, BUTTON), draw: Draw::Entry { shown: view.edit.shown(), placeholder: s.t("net.password").to_string(), caret: view.edit.cursor }, hit: Some(Hit::Password) });
            scene.rows.push(icon_button(if view.edit.show { ICON_HIDE } else { ICON_SHOW }, true, eye_x, field_y, Some(Hit::Show)));
            let valid = view.edit.valid(row.security);
            scene.rows.push(icon_button(ICON_CONNECT, valid, connect_x, field_y, valid.then_some(Hit::Connect)));
        } else if details {
            // the way out of the connection, in the row's own plate
            scene.rows.push(icon_button(ICON_DISCONNECT, true, RIGHT_ICON_X, y + (plate_h - BUTTON) / 2.0, Some(Hit::Disconnect(key.clone()))));
        }
        y += plate_h + GAP;
        let note = match &row.state {
            WifiState::Failed(reason) if !reason.is_empty() => Some(failure_text(reason, &row.ssid, s)),
            _ if row.security == SecurityType::Enterprise && row.saved_connection_path.is_none() && matches!(view.expanded, Some(Expanded::Note(k)) if k == key) => Some(s.t("net.enterprise").to_string()),
            _ => None,
        };
        if let Some(text) = note {
            scene.rows.push(caption(text, (PAD + TEXT, y - 2.0, INNER - TEXT, KEY_LINE_H)));
            y += KEY_LINE_H + GAP;
        }
    }
    // Wi-Fi off says so in the list's place; the switch is the way to turn it on
    let note = if !on {
        Some(status.as_str())
    } else if snap.scanning {
        Some(s.t("net.scanning"))
    } else if shown == 0 {
        Some(snap.error.as_deref().unwrap_or_else(|| s.t("net.no_networks")))
    } else {
        None
    };
    if let Some(text) = note {
        scene.rows.push(caption(text.to_string(), (PAD, y, INNER, ROW)));
        y += ROW + GAP;
    }
    scene.content = (y - GAP).max(0.0);

    let y = place_list(scene, top, GROUP + STATE_BUTTON + PAD, view.limit);
    footer(view, s, scene, y, if !on || snap.switching.is_some() { &status } else { "" });
    y + STATE_BUTTON
}

/// The two picture buttons at the page's foot, airplane mode and the hotspot, and what the hotspot costs beside them while it is on
/// or under the pointer. `why` is the state of the radio that keeps a button from being used.
fn footer(view: &View<'_>, s: &Strings, scene: &mut Scene, y: f64, why: &str) {
    let snap = view.snapshot;
    let mut x = PAD;
    let mut state_button = |slot: Slot, auto: Glyph, on: bool, enabled: bool, hit: Hit, title: &str, details: Option<String>| {
        let icon = RowIcon { chosen: view.icons.get(&slot.key()).cloned(), auto, badge: None, off: false };
        scene.fixed.push(Item { rect: (x, y, STATE_W, STATE_BUTTON), draw: Draw::State { icon, on, enabled }, hit: Some(hit.clone()) });
        let state = if enabled { s.t(if on { "power.hint.on" } else { "power.hint.off" }) } else { why };
        scene.names.push((hit, title.to_string(), details.into_iter().chain((!state.is_empty()).then(|| state.to_string())).collect::<Vec<_>>().join("  ·  ")));
        x += STATE_W + GAP;
    };
    state_button(Slot::Airplane, Glyph::Airplane, snap.airplane == Some(true), snap.airplane.is_some(), Hit::Airplane, s.t("net.airplane"), None);
    let Some(hotspot) = &snap.hotspot else { return };
    state_button(Slot::Hotspot, Glyph::Hotspot, hotspot.active, hotspot.sensitive, Hit::Hotspot, s.t("net.hotspot"), hotspot_details(hotspot.active, &hotspot.name, &hotspot.password));
    if hotspot.active || view.hover == Some(&Hit::Hotspot) {
        let left = x - GAP + STATE_TEXT_GAP;
        let rect = (left, y, W - PAD - left, STATE_BUTTON);
        scene.fixed.push(if hotspot.client && !hotspot.active {
            // turning it on costs the internet this machine is on: the word that says so is red (owner 26.12)
            Item { rect, draw: Draw::Warning { text: s.t("net.hotspot_client_hint").to_string(), word: s.t("net.hotspot_client_hint_word").to_string() }, hit: None }
        } else {
            caption(s.t("net.hotspot_off_hint").to_string(), rect)
        });
    }
}

/// The words of a pairing question and, when it has one, its number (shown big on its own line).
pub fn prompt_parts(prompt: &BtPrompt, s: &Strings) -> (String, Option<String>) {
    match prompt {
        BtPrompt::Passkey(n) => ("Passkey".to_string(), Some(format!("{n:06}"))),
        BtPrompt::Pin(pin) => ("PIN".to_string(), Some(pin.clone())),
        BtPrompt::Confirm(n) => ("Confirm passkey".to_string(), Some(format!("{n:06}"))),
        BtPrompt::Allow => ("Allow pairing?".to_string(), None),
        BtPrompt::EnterPin => (s.t("net.bt.enter_pin").to_string(), None),
        BtPrompt::EnterPasskey => (s.t("net.bt.enter_passkey").to_string(), None),
    }
}

/// `BluetoothTab.update`: the state in words; empty when the adapter is on and idle.
fn bluetooth_status(bt: &BtSnapshot, s: &Strings) -> String {
    if let BtStatus::Error(error) = &bt.status { return error.clone(); }
    if !bt.available {
        return s.t(if bt.status == BtStatus::Waiting { "net.bt.waiting" } else { "net.bt.service_off" }).to_string();
    }
    if !bt.adapter {
        return s.t("net.bt.no_adapter").to_string();
    }
    match &bt.status {
        BtStatus::Error(error) => error.clone(),
        BtStatus::Blocked => s.t("net.bt.blocked").to_string(),
        BtStatus::AgentUnavailable => s.t("net.bt.agent_unavailable").to_string(),
        _ if !bt.powered => s.t("net.bt.off").to_string(),
        BtStatus::Scanning => s.t("net.scanning").to_string(),
        _ => String::new(),
    }
}

/// The height of a pairing code: its words (CAPTION) over its number (VALUE).
const CODE_H: f64 = 16.0 + 24.0;

/// `BluetoothTab`: the refresh icon and the switch in the tabs' row, "Start service" without BlueZ, the choice of receiving, the
/// devices (a click pairs, connects or disconnects; a new one has "Pair" at its right end, a paired one "Forget"), and the pairing
/// agent's line at the bottom. Returns the y under the page's last row.
fn bluetooth_page(view: &View<'_>, s: &Strings, scene: &mut Scene) -> f64 {
    let bt = view.bluetooth;
    let ready = bt.available && bt.adapter;
    let can_scan = ready && bt.powered;
    header_controls(scene, (can_scan, Hit::BtRefresh), (bt.pending_power.unwrap_or(bt.powered) && ready, ready, Hit::BtSwitch));
    let state = bluetooth_status(bt, s);
    let asked = bt.prompt.as_ref().map(|prompt| question(prompt, view.pin, s));
    let mut y = PAD + BUTTON + GROUP;
    // what is wrong with an adapter that works is a line above the list
    if can_scan && matches!(bt.status, BtStatus::Error(_) | BtStatus::AgentUnavailable) {
        scene.fixed.push(caption(state.clone(), (PAD, y, INNER, KEY_LINE_H)));
        y += KEY_LINE_H + GAP;
    }
    if ready && let Some(selected) = bt.receive {
        // the same setting whatever the pairing agent is asking; widths hold the longest translation of each choice (ru: «Спрашивать», «Доверенные»)
        let buttons = [(ReceiveMode::Ask, "net.bt.receive.ask", 92.0), (ReceiveMode::Trusted, "net.bt.receive.trusted", 92.0), (ReceiveMode::Always, "net.bt.receive.always", 68.0)];
        let width: f64 = buttons.iter().map(|(_, _, width)| width).sum::<f64>() + 2.0 * GAP;
        scene.fixed.push(label(s.t("net.bt.receive"), (PAD, y, INNER - width - GAP, BUTTON)));
        let mut x = W - PAD - width;
        for (n, (mode, key, width)) in buttons.into_iter().enumerate() {
            let align = if n == 2 { Side::Right } else { Side::Centre };
            scene.fixed.push(Item { rect: (x, y, width, BUTTON), draw: Draw::Tab { label: s.t(key).to_string(), checked: selected == mode, align }, hit: Some(Hit::BtReceive(mode)) });
            x += width + GAP;
        }
        y += BUTTON + GROUP;
    }
    if !bt.available {
        // the service is off: how to start it, by hand or by the button
        scene.fixed.push(caption(state.clone(), (PAD, y, INNER, KEY_LINE_H)));
        y += KEY_LINE_H + GAP;
        if bt.status != BtStatus::Waiting {
            scene.fixed.push(caption(s.t("net.bt.run_start").to_string(), (PAD, y, INNER, KEY_LINE_H)));
            y += KEY_LINE_H + GAP;
        }
        scene.fixed.push(button(s.t("net.bt.start"), ButtonKind::Primary, (PAD, y, 140.0, BUTTON), Some(Hit::BtStart)));
        y += BUTTON + GROUP;
    } else if !can_scan {
        // no adapter, off or blocked: one line in the list's place
        scene.fixed.push(caption(state.clone(), (PAD, y, INNER, KEY_LINE_H)));
        y += KEY_LINE_H + GROUP;
    }
    if can_scan {
        // "Forget" or "Pair" at the right end of a device's row, its text on the right column, its width held clear of the name
        let reserve = GHOST_RIGHT_W - BUTTON_TEXT_INSET + GAP;
        // a new device is paired by a click on its row; the button says so when the strings have the word
        let pair = s.t("net.bt.pair");
        let has_pair = pair != "net.bt.pair";
        let mut row_y = 0.0;
        for device in &bt.devices {
            let busy = bt.busy.iter().find(|(path, _)| *path == device.path).map(|(_, method)| *method);
            // at work: the words and the tones of a network's row
            let (state, tone) = match busy {
                Some(DeviceMethod::Disconnect) => (s.t("net.row.disconnecting"), Tone::Muted),
                Some(DeviceMethod::Connect | DeviceMethod::Pair) => (s.t("net.row.connecting"), Tone::Light),
                None if device.connected => (s.t("net.bt.connected"), Tone::Light),
                None => (s.t(if device.paired { "net.bt.paired" } else { "net.bt.new" }), Tone::Secondary),
            };
            let name = if device.name.is_empty() { s.t("net.bt.unknown_device") } else { device.name.as_str() };
            let button_here = device.paired || (has_pair && busy.is_none());
            scene.rows.push(Item { rect: plate(row_y, ROW2), draw: Draw::Device { icon: device.icon.clone(), name: name.to_string(), state: state.to_string(), tone, connected: device.connected, reserve: if button_here { reserve } else { 0.0 } }, hit: Some(Hit::BtDevice(device.path.clone())) });
            if device.paired {
                scene.rows.push(ghost_right(s.t("net.bt.forget"), row_y, ROW2, Hit::BtForget(device.path.clone())));
            } else if button_here {
                scene.rows.push(ghost_right(pair, row_y, ROW2, Hit::BtPair(device.path.clone())));
            }
            row_y += ROW2 + GAP;
        }
        if bt.devices.is_empty() {
            let text = if bt.status == BtStatus::Scanning { s.t("net.scanning") } else { s.t("net.bt.no_devices") };
            scene.rows.push(caption(text.to_string(), (PAD, row_y, INNER, ROW)));
            row_y += ROW + GAP;
        }
        scene.content = (row_y - GAP).max(0.0);
        let under = asked.as_ref().map_or(PAD, |(_, height)| GROUP + height + PAD);
        y = place_list(scene, y, under, view.limit);
    }
    if let Some((items, height)) = asked {
        scene.fixed.extend(items.into_iter().map(|i| Item { rect: (i.rect.0, i.rect.1 + y, i.rect.2, i.rect.3), ..i }));
        scene.prompt = Some((PAD, y, INNER, height));
        return y + height;
    }
    // the page ends where its last group does, without the gap that was left for a next one
    y - GROUP
}

/// The pairing agent's question, laid out from y = 0, and its height.
fn question(prompt: &BtPrompt, pin: &Edit, s: &Strings) -> (Vec<Item>, f64) {
    let (confirm_w, cancel_w, pin_w) = (92.0, 80.0, 96.0);
    let (words, number) = prompt_parts(prompt, s);
    let mut items = Vec::new();
    let mut y = 0.0;
    if let Some(number) = number {
        // the code: its words over its number, the answer under it
        items.push(Item { rect: (PAD, y, INNER, CODE_H), draw: Draw::Code { caption: words.clone(), value: number }, hit: None });
        y += CODE_H;
        if !prompt.asks() {
            return (items, y);
        }
        y += GAP * 2.0;
    } else if prompt.typed() {
        // a typed answer has the question on a line of its own, the field and the buttons under it
        items.push(label(&words, (PAD, y, INNER, BUTTON)));
        y += BUTTON + GAP;
    }
    // Confirm (the main answer) ends on the column, Cancel before it
    let mut left = W - PAD;
    if prompt.asks() {
        left -= confirm_w;
        items.push(button(s.t("net.bt.confirm"), ButtonKind::Primary, (left, y, confirm_w, BUTTON), Some(Hit::BtConfirm)));
        left -= GAP + cancel_w;
        items.push(button(s.t("net.cancel"), ButtonKind::Ghost, (left, y, cancel_w, BUTTON), Some(Hit::BtCancel)));
    }
    if prompt.typed() {
        // the field takes what the buttons leave, with GAP * 2 between
        items.push(Item { rect: (PAD, y, (left - GAP * 2.0 - PAD).max(pin_w), BUTTON), draw: Draw::Entry { shown: pin.value.clone(), placeholder: String::new(), caret: pin.cursor }, hit: Some(Hit::BtPin) });
    } else if matches!(prompt, BtPrompt::Allow) {
        items.push(label(&words, (PAD, y, (left - GAP - PAD).max(0.0), BUTTON)));
    }
    (items, y + BUTTON)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_forget_button_lies_over_the_device_row() {
        let path = "/org/bluez/hci0/device".to_string();
        let scene = Scene {
            list: (0.0, 100.0, W, ROW2),
            rows: vec![
                Item { rect: plate(0.0, ROW2), draw: Draw::Device { icon: "bluetooth".into(), name: "Device".into(), state: "Paired".into(), tone: Tone::Secondary, connected: false, reserve: 76.0 }, hit: Some(Hit::BtDevice(path.clone())) },
                Item { rect: (W - PAD - 72.0, 8.0, 72.0, BUTTON), draw: Draw::Button { label: "Forget".into(), kind: ButtonKind::Ghost, enabled: true, align: Side::Right }, hit: Some(Hit::BtForget(path.clone())) },
            ],
            ..Scene::default()
        };
        assert_eq!(scene.hit((PAD + 3.0, 103.0)), Some(Hit::BtDevice(path.clone())));
        assert_eq!(scene.hit((PAD + 30.0, 124.0)), Some(Hit::BtDevice(path.clone())));
        assert_eq!(scene.hit((W - PAD - 20.0, 124.0)), Some(Hit::BtForget(path)));
    }

    #[test]
    fn active_hotspot_without_password_shows_name() {
        assert_eq!(hotspot_details(true, "My hotspot", ""), Some("My hotspot".into()));
        assert_eq!(hotspot_details(true, "My hotspot", "secret"), Some("My hotspot  ·  secret".into()));
        assert_eq!(hotspot_details(false, "My hotspot", ""), None);
    }
}
