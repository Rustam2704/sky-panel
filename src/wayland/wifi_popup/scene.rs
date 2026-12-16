//! What the network menu shows and where: the owner's menu of `netmenu.py` `build_popup` (two tabs and the settings gear;
//! the Wi-Fi page: the switch, the list of networks, "Turn Wi-Fi on" / rescan, airplane mode, the hotspot, "Other network…"),
//! with the three things the Python menu could not do: a row says what its network is doing, the key of a new network is typed
//! in the row's own line, and the network in use can be left.
//!
//! One function builds the scene; the painter draws its items and the pointer is tested against the same items, so a picture
//! and its click target cannot disagree.

use super::kit::scale::{BUTTON, GAP, GROUP, PAD, ROW, ROW2};
use super::kit::{R, inside};
use super::{Edit, Expanded};
use crate::data::bluetooth_menu::{BtPrompt, BtSnapshot, BtStatus, ReceiveMode};
use crate::data::strings::Strings;
use crate::data::wifi_menu::{SavedKey, SecurityType, WifiRow, WifiRowKey, WifiSnapshot, WifiState, status_line};

/// The menu's size (16.12 redesign: the menu of `popmenu.py` was 442 x 538 with a box around every row; rows are bare now, so
/// it is narrower and shorter): the list holds five networks with the hotspot row shown.
pub const WIDTH: i32 = 400;
pub const HEIGHT: i32 = 500;
const INNER: f64 = WIDTH as f64 - 2.0 * PAD;
/// The inside of a row: its text starts and its last control ends this far from the row's edge.
const INSET: f64 = 12.0;
const TAB_W: f64 = 104.0;
const STATUS_TOP: f64 = PAD + BUTTON + GROUP;
const LIST_TOP: f64 = STATUS_TOP + ROW2 + GROUP;
const PAGE_BOTTOM: f64 = HEIGHT as f64 - PAD;
const SWITCH: (f64, f64) = (50.0, 26.0);
/// The icons of the lines under a row (owner, 11.11): the eye shows the key, the crossed eye hides it; the plug connects,
/// the plug with a cross through its centre disconnects.
pub const ICON_SHOW: &str = "view-reveal-symbolic";
pub const ICON_HIDE: &str = "view-conceal-symbolic";
pub const ICON_CONNECT: &str = "network-connect-symbolic";
pub const ICON_DISCONNECT: &str = "sky:disconnect";
pub const ICON_REFRESH: &str = "view-refresh-symbolic";
/// The width of the left-aligned text buttons ("Other network…", "Turn Wi-Fi on").
const WIDE_GHOST: f64 = 160.0;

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
    TurnOn,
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
    /// `settings_button`.
    Gear,
    /// One line of text: BODY, or CAPTION when `small`.
    Label { text: String, tone: Tone, small: bool },
    /// A name over its explanation (the caption is secondary text, and may be empty: the title is then centred); `big` is
    /// a TITLE, otherwise a BODY.
    Head { title: String, caption: String, big: bool },
    Switch { on: bool, enabled: bool },
    /// `raised` = a bordered button; otherwise a ghost one (no border, the pad on hover): `left` writes its text from the
    /// row's inset, otherwise it is centred.
    Button { label: String, raised: bool, icon: Option<&'static str>, enabled: bool, left: bool },
    /// A network: its name (the one in use is the chosen row, with `caption` under the name), and on the right what it is
    /// doing or its signal, and the lock.
    Net { name: String, caption: String, active: bool, right: String, tone: Tone, lock: bool },
    /// A Bluetooth device: its icon, name, and its state under the name; `reserve` is the width of what lies at the right end
    /// of the row (the forget button), kept clear of the name.
    Device { icon: String, name: String, state: String, tone: Tone, reserve: f64 },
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
    /// Items at window coordinates.
    pub fixed: Vec<Item>,
    /// The scrolling list's window rectangle; `rows` are in the list's own coordinates (before `scroll`).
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
    Item { rect: (PAD + INNER - INSET - SWITCH.0, y + (h - SWITCH.1) / 2.0, SWITCH.0, SWITCH.1), draw: Draw::Switch { on, enabled }, hit: enabled.then_some(hit) }
}

/// The room a head has beside the switch of its row (and what else sits left of the switch).
fn head_width(beside: f64) -> f64 {
    INNER - 2.0 * INSET - SWITCH.0 - beside
}

fn button(label: &str, raised: bool, enabled: bool, rect: R, hit: Option<Hit>) -> Item {
    Item { rect, draw: Draw::Button { label: label.to_string(), raised, icon: None, enabled, left: false }, hit }
}

/// A text button without a border, its text from the row's inset (BODY, light).
fn ghost_left(label: &str, enabled: bool, rect: R, hit: Option<Hit>) -> Item {
    Item { rect, draw: Draw::Button { label: label.to_string(), raised: false, icon: None, enabled, left: true }, hit }
}

/// A square icon button, `BUTTON` wide.
fn icon_button(icon: &'static str, raised: bool, enabled: bool, x: f64, y: f64, hit: Option<Hit>) -> Item {
    Item { rect: (x, y, BUTTON, BUTTON), draw: Draw::Button { label: String::new(), raised, icon: Some(icon), enabled, left: false }, hit }
}

fn net_row(row: &WifiRow, y: f64, s: &Strings) -> Item {
    let (right, tone) = match &row.state {
        WifiState::Connecting => (s.t("net.row.connecting").to_string(), Tone::Light),
        WifiState::Deactivating => (s.t("net.row.disconnecting").to_string(), Tone::Muted),
        WifiState::Failed(_) => (s.t("net.row.failed").to_string(), Tone::Danger),
        WifiState::Connected | WifiState::Disconnected => (format!("{}%", row.signal), Tone::Secondary),
    };
    let name = if row.ssid.is_empty() { row.name.clone() } else { row.ssid.clone() };
    let active = row.is_active && row.state == WifiState::Connected;
    Item {
        rect: (0.0, y, INNER, if active { ROW2 } else { ROW }),
        draw: Draw::Net { name, caption: if active { s.t("net.bt.connected").to_string() } else { String::new() }, active, right, tone, lock: !matches!(row.security, SecurityType::Open | SecurityType::Owe) },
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
    scene.fixed.push(Item { rect: (PAD + INNER - BUTTON, PAD, BUTTON, BUTTON), draw: Draw::Gear, hit: Some(Hit::Gear) });
    match view.tab {
        Tab::Wifi => wifi_page(view, s, &mut scene),
        Tab::Bluetooth => bluetooth_page(view, s, &mut scene),
    }
    scene.scroll = scene.scroll.clamp(0.0, scene.max_scroll());
    scene
}

fn wifi_page(view: &View<'_>, s: &Strings, scene: &mut Scene) {
    let snap = view.snapshot;
    let on = snap.wireless_enabled && snap.hardware_enabled;
    let (status_key, status_name) = status_line(snap);
    let status = status_name.map_or_else(|| s.t(status_key).to_string(), |name| s.t1(status_key, &name));
    // the state row: the name of the page over its state, the refresh icon and the switch at the right end
    let refresh_x = PAD + INNER - INSET - SWITCH.0 - 2.0 * GAP - BUTTON;
    scene.fixed.push(head("Wi-Fi", status, true, (PAD + INSET, STATUS_TOP, head_width(2.0 * GAP + BUTTON), ROW2)));
    scene.fixed.push(icon_button(ICON_REFRESH, false, on, refresh_x, STATUS_TOP + (ROW2 - BUTTON) / 2.0, on.then_some(Hit::Rescan)));
    scene.fixed.push(switch_at(STATUS_TOP, ROW2, on, snap.hardware_enabled, Hit::WifiSwitch));

    // from the bottom up: "Other network…", the hotspot, airplane mode; the list takes what is left
    let mut bottom = PAGE_BOTTOM;
    scene.fixed.push(ghost_left(s.t("net.other"), true, (PAD, bottom - BUTTON, WIDE_GHOST, BUTTON), Some(Hit::Other)));
    bottom -= BUTTON + GAP;
    if let Some(hotspot) = &snap.hotspot {
        let top = bottom - ROW2;
        let hint = hotspot_details(hotspot.active, &hotspot.name, &hotspot.password)
            .unwrap_or_else(|| s.t(if hotspot.client { "net.hotspot_client_hint" } else { "net.hotspot_off_hint" }).to_string());
        scene.fixed.push(head(s.t("net.hotspot"), hint, false, (PAD + INSET, top, head_width(GAP), ROW2)));
        scene.fixed.push(switch_at(top, ROW2, hotspot.active, hotspot.sensitive, Hit::Hotspot));
        bottom = top - GAP;
    }
    let top = bottom - ROW;
    scene.fixed.push(head(s.t("net.airplane"), String::new(), false, (PAD + INSET, top, head_width(GAP), ROW)));
    scene.fixed.push(switch_at(top, ROW, snap.airplane == Some(true), snap.airplane.is_some(), Hit::Airplane));
    bottom = top - GROUP;
    let mut list_top = LIST_TOP;
    if !on {
        // the switch is the way to turn Wi-Fi on; the button says it in words too
        scene.fixed.push(ghost_left(s.t("net.turn_on"), snap.hardware_enabled, (PAD, list_top, WIDE_GHOST, BUTTON), snap.hardware_enabled.then_some(Hit::TurnOn)));
        list_top += BUTTON + GAP;
    }
    scene.list = (PAD, list_top, INNER, (bottom - list_top).max(0.0));

    let mut y = 0.0;
    let mut shown = 0;
    for key in view.order {
        let Some(row) = snap.rows.iter().find(|r| &r.key == key).filter(|r| on && listed(r)) else { continue };
        let net = net_row(row, y, s);
        y += net.rect.3 + GAP;
        scene.rows.push(net);
        shown += 1;
        match view.expanded {
            Some(Expanded::Password(k)) if k == key => {
                let entry_w = INNER - 2.0 * BUTTON - 2.0 * GAP;
                scene.rows.push(Item { rect: (0.0, y, entry_w, BUTTON), draw: Draw::Entry { shown: view.edit.shown(), placeholder: s.t("net.password").to_string(), caret: view.edit.cursor }, hit: Some(Hit::Password) });
                scene.rows.push(icon_button(if view.edit.show { ICON_HIDE } else { ICON_SHOW }, false, true, entry_w + GAP, y, Some(Hit::Show)));
                let valid = view.edit.valid(row.security);
                scene.rows.push(icon_button(ICON_CONNECT, true, valid, entry_w + BUTTON + 2.0 * GAP, y, valid.then_some(Hit::Connect)));
                y += BUTTON + GAP;
                if row.saved_connection_path.is_some() && row.state == WifiState::Connecting {
                    scene.rows.push(icon_button(ICON_DISCONNECT, false, true, INNER - BUTTON, y, Some(Hit::Disconnect(key.clone()))));
                    y += BUTTON + GAP;
                }
            }
            Some(Expanded::Active(k)) if k == key => {
                // what the connection is (address, band, speed) on the left, the way out of it on the right
                scene.rows.push(Item { rect: (INSET, y, INNER - BUTTON - GAP - INSET, BUTTON), draw: Draw::Label { text: connection_line(row), tone: Tone::Secondary, small: true }, hit: None });
                scene.rows.push(icon_button(ICON_DISCONNECT, false, true, INNER - BUTTON, y, Some(Hit::Disconnect(key.clone()))));
                y += BUTTON + GAP;
                // the saved key under it, in the same look; the line is there from the first frame, its value fills it in
                if let Some(text) = key_line(&row.saved_key, s) {
                    scene.rows.push(caption(text, (INSET, y - 2.0, INNER - BUTTON - GAP - INSET, KEY_LINE_H)));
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
            scene.rows.push(caption(text, (INSET, y - 2.0, INNER - 2.0 * INSET, KEY_LINE_H)));
            y += KEY_LINE_H + GAP;
        }
    }
    let note = if !on {
        Some(s.t("net.off"))
    } else if snap.scanning {
        Some(s.t("net.scanning"))
    } else if shown == 0 {
        Some(snap.error.as_deref().unwrap_or_else(|| s.t("net.no_networks")))
    } else {
        None
    };
    if let Some(text) = note {
        scene.rows.push(Item { rect: (INSET, y, INNER - 2.0 * INSET, ROW), draw: Draw::Label { text: text.to_string(), tone: Tone::Secondary, small: false }, hit: None });
        y += ROW + GAP;
    }
    scene.content = (y - GAP).max(0.0);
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

/// `BluetoothTab.update`: the status line under the switch.
fn bluetooth_status(bt: &BtSnapshot, s: &Strings) -> String {
    if !bt.available {
        return s.t(if bt.status == BtStatus::Waiting { "net.bt.waiting" } else { "net.bt.run_start" }).to_string();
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

/// `BluetoothTab`: the switch and the refresh icon with the status under the name, "Start service" without BlueZ, the choice
/// of receiving, the devices (a click pairs, connects or disconnects; a paired one can be forgotten), and the pairing agent's
/// line at the bottom.
fn bluetooth_page(view: &View<'_>, s: &Strings, scene: &mut Scene) {
    let bt = view.bluetooth;
    let ready = bt.available && bt.adapter;
    let can_scan = ready && bt.powered;
    scene.fixed.push(head(s.t("net.bt.title"), bluetooth_status(bt, s), true, (PAD + INSET, STATUS_TOP, head_width(2.0 * GAP + BUTTON), ROW2)));
    let refresh_x = PAD + INNER - INSET - SWITCH.0 - 2.0 * GAP - BUTTON;
    scene.fixed.push(icon_button(ICON_REFRESH, false, can_scan, refresh_x, STATUS_TOP + (ROW2 - BUTTON) / 2.0, can_scan.then_some(Hit::BtRefresh)));
    scene.fixed.push(switch_at(STATUS_TOP, ROW2, bt.powered && ready, ready, Hit::BtSwitch));
    let mut top = LIST_TOP;
    if ready && let Some(selected) = bt.receive {
        // widths hold the longest translation of each choice (ru: «Спрашивать», «Доверенные»)
        let buttons = [(ReceiveMode::Ask, "net.bt.receive.ask", 92.0), (ReceiveMode::Trusted, "net.bt.receive.trusted", 92.0), (ReceiveMode::Always, "net.bt.receive.always", 68.0)];
        let width: f64 = buttons.iter().map(|(_, _, width)| width).sum::<f64>() + 2.0 * GAP;
        scene.fixed.push(label(s.t("net.bt.receive"), (PAD + INSET, top, INNER - width - INSET - GAP, BUTTON)));
        let mut x = PAD + INNER - width;
        for (mode, key, width) in buttons {
            scene.fixed.push(Item { rect: (x, top, width, BUTTON), draw: Draw::Tab { label: s.t(key).to_string(), checked: selected == mode }, hit: Some(Hit::BtReceive(mode)) });
            x += width + GAP;
        }
        top += BUTTON + GAP;
    }
    if !bt.available {
        let start_w = 140.0;
        scene.fixed.push(label(s.t("net.bt.service_off"), (PAD + INSET, top, INNER - start_w - INSET - GAP, BUTTON)));
        scene.fixed.push(button(s.t("net.bt.start"), true, true, (PAD + INNER - start_w, top, start_w, BUTTON), Some(Hit::BtStart)));
        top += BUTTON + GAP;
    }
    let mut bottom = PAGE_BOTTOM;
    if let Some(prompt) = &bt.prompt {
        let y = bottom - BUTTON;
        let (confirm_w, cancel_w, pin_w) = (92.0, 80.0, 96.0);
        let mut right = PAD + INNER;
        if prompt.asks() {
            right -= cancel_w;
            scene.fixed.push(button(s.t("net.cancel"), true, true, (right, y, cancel_w, BUTTON), Some(Hit::BtCancel)));
            right -= confirm_w + GAP;
            scene.fixed.push(button(s.t("net.bt.confirm"), true, true, (right, y, confirm_w, BUTTON), Some(Hit::BtConfirm)));
            right -= GAP;
        }
        if prompt.typed() {
            right -= pin_w;
            scene.fixed.push(Item { rect: (right, y, pin_w, BUTTON), draw: Draw::Entry { shown: view.pin.value.clone(), placeholder: String::new(), caret: view.pin.cursor }, hit: Some(Hit::BtPin) });
            right -= GAP;
        }
        scene.fixed.push(label(&prompt_text(prompt, s), (PAD + INSET, y, (right - PAD - INSET).max(0.0), BUTTON)));
        bottom = y - GROUP;
    }
    scene.list = (PAD, top, INNER, (bottom - top).max(0.0));
    if !(ready && bt.powered) {
        return;
    }
    // "Forget" at the right end of a paired device's row, its width held clear of the name
    let forget_w = 72.0;
    let mut y = 0.0;
    for device in &bt.devices {
        let (state, tone) = if device.connected { (s.t("net.bt.connected"), Tone::Light) } else { (s.t(if device.paired { "net.bt.paired" } else { "net.bt.new" }), Tone::Secondary) };
        let name = if device.name.is_empty() { s.t("net.bt.unknown_device") } else { device.name.as_str() };
        let reserve = if device.paired { forget_w + GAP } else { 0.0 };
        scene.rows.push(Item { rect: (0.0, y, INNER, ROW2), draw: Draw::Device { icon: device.icon.clone(), name: name.to_string(), state: state.to_string(), tone, reserve }, hit: Some(Hit::BtDevice(device.path.clone())) });
        if device.paired {
            scene.rows.push(Item { rect: (INNER - INSET / 2.0 - forget_w, y + (ROW2 - BUTTON) / 2.0, forget_w, BUTTON), draw: Draw::Button { label: s.t("net.bt.forget").to_string(), raised: false, icon: None, enabled: true, left: false }, hit: Some(Hit::BtForget(device.path.clone())) });
        }
        y += ROW2 + GAP;
    }
    if bt.devices.is_empty() {
        scene.rows.push(Item { rect: (INSET, y, INNER - 2.0 * INSET, ROW), draw: Draw::Label { text: s.t("net.bt.no_devices").to_string(), tone: Tone::Secondary, small: false }, hit: None });
        y += ROW + GAP;
    }
    scene.content = (y - GAP).max(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_forget_button_lies_over_the_device_row() {
        let path = "/org/bluez/hci0/device".to_string();
        let scene = Scene {
            list: (PAD, 100.0, INNER, ROW2),
            rows: vec![
                Item { rect: (0.0, 0.0, INNER, ROW2), draw: Draw::Device { icon: "bluetooth".into(), name: "Device".into(), state: "Paired".into(), tone: Tone::Secondary, reserve: 76.0 }, hit: Some(Hit::BtDevice(path.clone())) },
                Item { rect: (INNER - 6.0 - 72.0, 8.0, 72.0, BUTTON), draw: Draw::Button { label: "Forget".into(), raised: false, icon: None, enabled: true, left: false }, hit: Some(Hit::BtForget(path.clone())) },
            ],
            ..Scene::default()
        };
        assert_eq!(scene.hit((PAD + 3.0, 103.0)), Some(Hit::BtDevice(path.clone())));
        assert_eq!(scene.hit((PAD + 30.0, 124.0)), Some(Hit::BtDevice(path.clone())));
        assert_eq!(scene.hit((PAD + INNER - 20.0, 124.0)), Some(Hit::BtForget(path)));
    }

    #[test]
    fn active_hotspot_without_password_shows_name() {
        assert_eq!(hotspot_details(true, "My hotspot", ""), Some("My hotspot".into()));
        assert_eq!(hotspot_details(true, "My hotspot", "secret"), Some("My hotspot  ·  secret".into()));
        assert_eq!(hotspot_details(false, "My hotspot", ""), None);
    }
}
