//! What the network menu shows and where: the owner's menu of `netmenu.py` `build_popup` (two tabs and the settings gear;
//! the Wi-Fi page: the state with its rescan and switch, the list of networks, airplane mode, the hotspot, "Other network…"),
//! with the three things the Python menu could not do: a row says what its network is doing, the key of a new network is typed
//! in the row's own line, and the network in use can be left.
//!
//! One function builds the scene; the painter draws its items and the pointer is tested against the same items, so a picture
//! and its click target cannot disagree.


use super::kit::scale::{BUTTON, GAP, GROUP, PAD, ROW, ROW2};
use super::kit::{ButtonKind, R, inside, row_plate};
use super::{Edit, Expanded};
use crate::data::bluetooth_menu::{BtPrompt, BtSnapshot, BtStatus, ReceiveMode};
use crate::data::strings::Strings;
use crate::data::wifi_menu::{SavedKey, SecurityType, WifiRow, WifiRowKey, WifiSnapshot, WifiState, status_line};

/// The menu's width (16.12 redesign: rows are bare, so it is narrower than the 442 px of `popmenu.py`). Its height follows the
/// page: [`Scene::height`].
pub const WIDTH: i32 = 400;
const W: f64 = WIDTH as f64;
/// The width of the text column (the first column starts at `PAD`, the last ends at `W - PAD`).
const INNER: f64 = W - 2.0 * PAD;
/// The list shows this much at most, then scrolls (a bit more than five networks, the one in use being two lines).
const LIST_MAX: f64 = 240.0;
const TAB_W: f64 = 104.0;
const SWITCH: (f64, f64) = (50.0, 26.0);
/// The icons of the lines under a row (owner, 11.11): the eye shows the key, the crossed eye hides it; the plug connects,
/// the open plug disconnects.
pub const ICON_SHOW: &str = "view-reveal-symbolic";
pub const ICON_HIDE: &str = "view-conceal-symbolic";
pub const ICON_CONNECT: &str = "network-connect-symbolic";
pub const ICON_DISCONNECT: &str = "network-disconnect-symbolic";
pub const ICON_REFRESH: &str = "view-refresh-symbolic";
pub const ICON_GEAR: &str = "preferences-system-symbolic";
/// The width of the hit area of the left-aligned ghost button ("Other network…"); it is drawn as wide as its text.
const WIDE_GHOST: f64 = 160.0;
/// The padding of a text button's label: `kit::text_button_width` is the text and this much on each side.
const BUTTON_PAD: f64 = 14.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Wifi,
    Bluetooth,
}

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
    Other,
    BtSwitch,
    BtRefresh,
    BtReceive(ReceiveMode),
    BtStart,
    BtDevice(String),
    BtForget(String),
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
            Hit::Tab(tab) => format!("tab:{tab:?}").to_lowercase(),
            other => format!("{other:?}").to_lowercase(),
        }
    }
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
    /// A tab of the page switch, or a choice of a row of choices: a pill in the accent colour when chosen.
    Tab { label: String, checked: bool },
    /// `kit::icon_button`: a borderless 32 x 32 hit area with an icon (settings, refresh, the eye, connect, disconnect).
    IconButton { icon: &'static str, enabled: bool },
    /// One line of text: BODY, or CAPTION when `small`.
    Label { text: String, tone: Tone, small: bool },
    /// A name over its explanation (the caption is secondary text, and may be empty: the title is then centred); `big` is
    /// a TITLE, otherwise a BODY.
    Head { title: String, caption: String, big: bool },
    Switch { on: bool, enabled: bool },
    /// `kit::text_button`; `left` writes a ghost button's text from the column's left edge (`PAD`), not centred in `rect`.
    Button { label: String, kind: ButtonKind, enabled: bool, left: bool },
    /// A network on a row plate: its name (the one in use is the chosen row, with `caption` under the name), and on the right
    /// what it is doing or its signal, and the lock; `reserve` is the width kept clear of the name for a button at the end.
    Net { name: String, caption: String, caption_tone: Tone, active: bool, right: String, tone: Tone, lock: bool, reserve: f64 },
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
    /// The window's height: the page's content, the list cut at [`LIST_MAX`].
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
}

impl Scene {
    pub fn max_scroll(&self) -> f64 {
        (self.content - self.list.3).max(0.0)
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

fn head(title: &str, caption: String, big: bool, rect: R) -> Item {
    Item { rect, draw: Draw::Head { title: title.to_string(), caption, big }, hit: None }
}

/// A switch at the right end of a row of height `h` that starts at `y`.
fn switch_at(y: f64, h: f64, on: bool, enabled: bool, hit: Hit) -> Item {
    Item { rect: (W - PAD - SWITCH.0, y + (h - SWITCH.1) / 2.0, SWITCH.0, SWITCH.1), draw: Draw::Switch { on, enabled }, hit: enabled.then_some(hit) }
}

/// The room a head has beside the switch of its row (and what else sits left of the switch).
fn head_width(beside: f64) -> f64 {
    INNER - SWITCH.0 - beside
}

fn button(label: &str, kind: ButtonKind, rect: R, hit: Option<Hit>) -> Item {
    Item { rect, draw: Draw::Button { label: label.to_string(), kind, enabled: true, left: false }, hit }
}

/// A ghost button whose text starts at the column's left edge: its rectangle starts a button padding before it.
fn ghost_left(label: &str, y: f64, hit: Hit) -> Item {
    Item { rect: (PAD - BUTTON_PAD, y, WIDE_GHOST, BUTTON), draw: Draw::Button { label: label.to_string(), kind: ButtonKind::Ghost, enabled: true, left: true }, hit: Some(hit) }
}

/// A square icon button, `BUTTON` wide.
fn icon_button(icon: &'static str, enabled: bool, x: f64, y: f64, hit: Option<Hit>) -> Item {
    Item { rect: (x, y, BUTTON, BUTTON), draw: Draw::IconButton { icon, enabled }, hit }
}

/// The plate of a list row at `y` of the list (list x is the window's x).
fn plate(y: f64, height: f64) -> R {
    row_plate(W, y, height)
}

/// A network's row. `details` = its line is open: the details take the place of "Connected" under the name, and the way out
/// (`Disconnect`) the place of the signal.
fn net_row(row: &WifiRow, y: f64, details: bool, s: &Strings) -> Item {
    let (right, tone) = match &row.state {
        WifiState::Connecting => (s.t("net.row.connecting").to_string(), Tone::Light),
        WifiState::Deactivating => (s.t("net.row.disconnecting").to_string(), Tone::Muted),
        WifiState::Failed(_) => (s.t("net.row.failed").to_string(), Tone::Danger),
        WifiState::Connected | WifiState::Disconnected => (format!("{}%", row.signal), Tone::Secondary),
    };
    let name = if row.ssid.is_empty() { row.name.clone() } else { row.ssid.clone() };
    let active = row.is_active && row.state == WifiState::Connected;
    let opened = active && details;
    let line = connection_line(row);
    let (caption, caption_tone) = match (active, opened && !line.is_empty()) {
        (false, _) => (String::new(), Tone::Light),
        (true, true) => (line, Tone::Secondary),
        (true, false) => (s.t("net.bt.connected").to_string(), Tone::Light),
    };
    let secured = !matches!(row.security, SecurityType::Open | SecurityType::Owe);
    Item {
        rect: plate(y, if active { ROW2 } else { ROW }),
        draw: Draw::Net { name, caption, caption_tone, active, right: if opened { String::new() } else { right }, tone, lock: secured && !opened, reserve: if opened { BUTTON + GAP } else { 0.0 } },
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
    for (i, (tab, name)) in [(Tab::Wifi, "Wi-Fi"), (Tab::Bluetooth, "Bluetooth")].into_iter().enumerate() {
        scene.fixed.push(Item { rect: (PAD + i as f64 * (TAB_W + GAP), PAD, TAB_W, BUTTON), draw: Draw::Tab { label: name.to_string(), checked: view.tab == tab }, hit: Some(Hit::Tab(tab)) });
    }
    scene.fixed.push(icon_button(ICON_GEAR, true, W - PAD - BUTTON, PAD, Some(Hit::Gear)));
    let bottom = match view.tab {
        Tab::Wifi => wifi_page(view, s, &mut scene),
        Tab::Bluetooth => bluetooth_page(view, s, &mut scene),
    };
    scene.height = (bottom + PAD).ceil() as i32;
    scene.scroll = scene.scroll.clamp(0.0, scene.max_scroll());
    scene
}

/// The row under the tabs: the page's state in words at the left, the refresh button and the switch at the right end.
fn state_row(scene: &mut Scene, y: f64, state: &str, refresh: (bool, Hit), switch: (bool, bool, Hit)) {
    let refresh_x = W - PAD - SWITCH.0 - 2.0 * GAP - BUTTON;
    scene.fixed.push(head(state, String::new(), true, (PAD, y, refresh_x - GAP - PAD, ROW)));
    scene.fixed.push(icon_button(ICON_REFRESH, refresh.0, refresh_x, y + (ROW - BUTTON) / 2.0, refresh.0.then_some(refresh.1)));
    scene.fixed.push(switch_at(y, ROW, switch.0, switch.1, switch.2));
}

/// Puts the list of `rows` (already in `scene.rows`, `content` high) at `y`, cut at [`LIST_MAX`]; returns the y under it.
fn place_list(scene: &mut Scene, y: f64) -> f64 {
    let height = scene.content.min(LIST_MAX);
    if height <= 0.0 {
        return y;
    }
    scene.list = (0.0, y, W, height);
    y + height + GROUP
}

/// Returns the y under the page's last row.
fn wifi_page(view: &View<'_>, s: &Strings, scene: &mut Scene) -> f64 {
    let snap = view.snapshot;
    let on = snap.wireless_enabled && snap.hardware_enabled;
    let (status_key, status_name) = status_line(snap);
    let status = status_name.map_or_else(|| s.t(status_key).to_string(), |name| s.t1(status_key, &name));
    // the state row says the state, not the page's name (the tab above it has that)
    let status_y = PAD + BUTTON + GROUP;
    state_row(scene, status_y, &status, (on, Hit::Rescan), (on, snap.hardware_enabled, Hit::WifiSwitch));

    let mut y = 0.0;
    let mut shown = 0;
    for key in view.order {
        let Some(row) = snap.rows.iter().find(|r| &r.key == key).filter(|r| on && listed(r)) else { continue };
        let details = matches!(view.expanded, Some(Expanded::Active(k)) if k == key);
        let net = net_row(row, y, details, s);
        y += net.rect.3 + GAP;
        scene.rows.push(net);
        shown += 1;
        match view.expanded {
            Some(Expanded::Password(k)) if k == key => {
                let entry_w = INNER - 2.0 * BUTTON - 2.0 * GAP;
                scene.rows.push(Item { rect: (PAD, y, entry_w, BUTTON), draw: Draw::Entry { shown: view.edit.shown(), placeholder: s.t("net.password").to_string(), caret: view.edit.cursor }, hit: Some(Hit::Password) });
                scene.rows.push(icon_button(if view.edit.show { ICON_HIDE } else { ICON_SHOW }, true, PAD + entry_w + GAP, y, Some(Hit::Show)));
                let valid = view.edit.valid(row.security);
                scene.rows.push(icon_button(ICON_CONNECT, valid, PAD + entry_w + BUTTON + 2.0 * GAP, y, valid.then_some(Hit::Connect)));
                y += BUTTON + GAP;
                if row.saved_connection_path.is_some() && row.state == WifiState::Connecting {
                    scene.rows.push(icon_button(ICON_DISCONNECT, true, W - PAD - BUTTON, y, Some(Hit::Disconnect(key.clone()))));
                    y += BUTTON + GAP;
                }
            }
            Some(Expanded::Active(k)) if k == key => {
                // the way out of the connection, in the row's own plate; its details are the plate's second line
                let top = scene.rows.last().map_or(0.0, |net| net.rect.1);
                scene.rows.push(icon_button(ICON_DISCONNECT, true, W - PAD - BUTTON, top + (ROW2 - BUTTON) / 2.0, Some(Hit::Disconnect(key.clone()))));
                // the saved key under it, in the same look; the line is there from the first frame, its value fills it in
                if let Some(text) = key_line(&row.saved_key, s) {
                    scene.rows.push(caption(text, (PAD, y - 2.0, INNER, KEY_LINE_H)));
                    y += KEY_LINE_H + GAP;
                }
            }
            _ => {}
        }
        let note = match &row.state {
            WifiState::Failed(reason) if !reason.is_empty() => Some(failure_text(reason, &row.ssid, s)),
            _ if row.security == SecurityType::Enterprise && row.saved_connection_path.is_none() && matches!(view.expanded, Some(Expanded::Note(k)) if k == key) => Some(s.t("net.enterprise").to_string()),
            _ => None,
        };
        if let Some(text) = note {
            scene.rows.push(caption(text, (PAD, y - 2.0, INNER, KEY_LINE_H)));
            y += KEY_LINE_H + GAP;
        }
    }
    // Wi-Fi off says so once, in the state row; the switch is the way to turn it on
    let note = if !on {
        None
    } else if snap.scanning {
        Some(s.t("net.scanning"))
    } else if shown == 0 {
        Some(snap.error.as_deref().unwrap_or_else(|| s.t("net.no_networks")))
    } else {
        None
    };
    if let Some(text) = note {
        scene.rows.push(Item { rect: (PAD, y, INNER, ROW), draw: Draw::Label { text: text.to_string(), tone: Tone::Secondary, small: false }, hit: None });
        y += ROW + GAP;
    }
    scene.content = (y - GAP).max(0.0);

    // from the top down: the list, airplane mode, the hotspot, "Other network…"
    let mut y = place_list(scene, status_y + ROW + GROUP);
    scene.fixed.push(head(s.t("net.airplane"), String::new(), false, (PAD, y, head_width(GAP), ROW)));
    scene.fixed.push(switch_at(y, ROW, snap.airplane == Some(true), snap.airplane.is_some(), Hit::Airplane));
    y += ROW + GAP;
    if let Some(hotspot) = &snap.hotspot {
        let hint = hotspot_details(hotspot.active, &hotspot.name, &hotspot.password)
            .unwrap_or_else(|| s.t(if hotspot.client { "net.hotspot_client_hint" } else { "net.hotspot_off_hint" }).to_string());
        scene.fixed.push(head(s.t("net.hotspot"), hint, false, (PAD, y, head_width(GAP), ROW2)));
        scene.fixed.push(switch_at(y, ROW2, hotspot.active, hotspot.sensitive, Hit::Hotspot));
        y += ROW2 + GAP;
    }
    scene.fixed.push(ghost_left(s.t("net.other"), y, Hit::Other));
    y + BUTTON
}

/// The agent's line in words (`_agent_call`).
pub fn prompt_text(prompt: &BtPrompt, s: &Strings) -> String {
    match prompt {
        BtPrompt::Passkey(n) => format!("Passkey: {n:06}"),
        BtPrompt::Pin(pin) => format!("PIN: {pin}"),
        BtPrompt::Confirm(n) => format!("Confirm passkey {n:06}"),
        BtPrompt::Allow => "Allow pairing?".to_string(),
        BtPrompt::EnterPin => s.t("net.bt.enter_pin").to_string(),
        BtPrompt::EnterPasskey => s.t("net.bt.enter_passkey").to_string(),
    }
}

/// `BluetoothTab.update`: the state in words; empty when the adapter is on and idle (the page's own name stands then).
fn bluetooth_status(bt: &BtSnapshot, s: &Strings) -> String {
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

/// `BluetoothTab`: the switch and the refresh icon with the state beside them, "Start service" without BlueZ, the choice of
/// receiving, the devices (a click pairs, connects or disconnects; a paired one can be forgotten), and the pairing agent's
/// line at the bottom. Returns the y under the page's last row.
fn bluetooth_page(view: &View<'_>, s: &Strings, scene: &mut Scene) -> f64 {
    let bt = view.bluetooth;
    let ready = bt.available && bt.adapter;
    let can_scan = ready && bt.powered;
    let status_y = PAD + BUTTON + GROUP;
    let state = bluetooth_status(bt, s);
    // an idle adapter has no state to tell: the row then carries the page's name, as the one word that is true
    let state = if state.is_empty() { s.t("net.bt.title").to_string() } else { state };
    state_row(scene, status_y, &state, (can_scan, Hit::BtRefresh), (bt.powered && ready, ready, Hit::BtSwitch));
    let mut y = status_y + ROW + GROUP;
    if ready && let Some(selected) = bt.receive {
        // widths hold the longest translation of each choice (ru: «Спрашивать», «Доверенные»)
        let buttons = [(ReceiveMode::Ask, "net.bt.receive.ask", 92.0), (ReceiveMode::Trusted, "net.bt.receive.trusted", 92.0), (ReceiveMode::Always, "net.bt.receive.always", 68.0)];
        let width: f64 = buttons.iter().map(|(_, _, width)| width).sum::<f64>() + 2.0 * GAP;
        scene.fixed.push(label(s.t("net.bt.receive"), (PAD, y, INNER - width - GAP, BUTTON)));
        let mut x = W - PAD - width;
        for (mode, key, width) in buttons {
            scene.fixed.push(Item { rect: (x, y, width, BUTTON), draw: Draw::Tab { label: s.t(key).to_string(), checked: selected == mode }, hit: Some(Hit::BtReceive(mode)) });
            x += width + GAP;
        }
        y += BUTTON + GROUP;
    }
    if !bt.available {
        // the state row says the service is off; here is how to start it, by hand or by the button
        if bt.status != BtStatus::Waiting {
            scene.fixed.push(caption(s.t("net.bt.run_start").to_string(), (PAD, y, INNER, KEY_LINE_H)));
            y += KEY_LINE_H + GAP;
        }
        scene.fixed.push(button(s.t("net.bt.start"), ButtonKind::Filled, (PAD, y, 140.0, BUTTON), Some(Hit::BtStart)));
        y += BUTTON + GROUP;
    }
    if ready && bt.powered {
        // "Forget" at the right end of a paired device's row, its width held clear of the name
        let forget_w = 72.0;
        let mut row_y = 0.0;
        for device in &bt.devices {
            let (state, tone) = if device.connected { (s.t("net.bt.connected"), Tone::Light) } else { (s.t(if device.paired { "net.bt.paired" } else { "net.bt.new" }), Tone::Secondary) };
            let name = if device.name.is_empty() { s.t("net.bt.unknown_device") } else { device.name.as_str() };
            let reserve = if device.paired { forget_w + GAP } else { 0.0 };
            scene.rows.push(Item { rect: plate(row_y, ROW2), draw: Draw::Device { icon: device.icon.clone(), name: name.to_string(), state: state.to_string(), tone, connected: device.connected, reserve }, hit: Some(Hit::BtDevice(device.path.clone())) });
            if device.paired {
                scene.rows.push(Item { rect: (W - PAD - forget_w, row_y + (ROW2 - BUTTON) / 2.0, forget_w, BUTTON), draw: Draw::Button { label: s.t("net.bt.forget").to_string(), kind: ButtonKind::Ghost, enabled: true, left: false }, hit: Some(Hit::BtForget(device.path.clone())) });
            }
            row_y += ROW2 + GAP;
        }
        if bt.devices.is_empty() {
            scene.rows.push(Item { rect: (PAD, row_y, INNER, ROW), draw: Draw::Label { text: s.t("net.bt.no_devices").to_string(), tone: Tone::Secondary, small: false }, hit: None });
            row_y += ROW + GAP;
        }
        scene.content = (row_y - GAP).max(0.0);
        y = place_list(scene, y);
    }
    if let Some(prompt) = &bt.prompt {
        let (confirm_w, cancel_w, pin_w) = (92.0, 80.0, 96.0);
        // a typed answer has the question on a line of its own, the field and the buttons under it
        let question = (PAD, y, INNER, BUTTON);
        if prompt.typed() {
            scene.fixed.push(label(&prompt_text(prompt, s), question));
            y += BUTTON + GAP;
        }
        let mut right = W - PAD;
        if prompt.asks() {
            right -= cancel_w;
            scene.fixed.push(button(s.t("net.cancel"), ButtonKind::Ghost, (right, y, cancel_w, BUTTON), Some(Hit::BtCancel)));
            right -= confirm_w + GAP;
            scene.fixed.push(button(s.t("net.bt.confirm"), ButtonKind::Filled, (right, y, confirm_w, BUTTON), Some(Hit::BtConfirm)));
            right -= GAP;
        }
        if prompt.typed() {
            // the field takes what the buttons leave
            scene.fixed.push(Item { rect: (PAD, y, (right - PAD).max(pin_w), BUTTON), draw: Draw::Entry { shown: view.pin.value.clone(), placeholder: String::new(), caret: view.pin.cursor }, hit: Some(Hit::BtPin) });
            right = PAD;
        }
        if !prompt.typed() {
            scene.fixed.push(label(&prompt_text(prompt, s), (PAD, y, (right - PAD).max(0.0), BUTTON)));
        }
        return y + BUTTON;
    }
    // the page ends where its last group does, without the gap that was left for a next one
    y - GROUP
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
                Item { rect: (W - PAD - 72.0, 8.0, 72.0, BUTTON), draw: Draw::Button { label: "Forget".into(), kind: ButtonKind::Ghost, enabled: true, left: false }, hit: Some(Hit::BtForget(path.clone())) },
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
