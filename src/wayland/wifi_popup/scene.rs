//! What the network menu shows and where: the owner's menu of `netmenu.py` `build_popup` (two tabs and the settings gear;
//! the Wi-Fi page: the switch, the list of networks, "Turn Wi-Fi on" / rescan, airplane mode, the hotspot, "Other network…"),
//! with the three things the Python menu could not do: a row says what its network is doing, the key of a new network is typed
//! in the row's own line, and the network in use can be left.
//!
//! One function builds the scene; the painter draws its items and the pointer is tested against the same items, so a picture
//! and its click target cannot disagree.

use super::kit::{R, inside};
use super::{Edit, Expanded};
use crate::data::bluetooth_menu::{BtPrompt, BtSnapshot, BtStatus, ReceiveMode};
use crate::data::strings::Strings;
use crate::data::wifi_menu::{SavedKey, SecurityType, WifiRow, WifiRowKey, WifiSnapshot, WifiState, status_line};

/// The menu's size: the width of `popmenu.py`'s (`stack.set_size_request(410, 390)` + the grid's margins); the height is 66 px
/// more than the Python menu's, so the list holds five networks with the hotspot row shown (it held three) — deviation D-1,
/// the owner's "decide yourself" of 11.11.
pub const WIDTH: i32 = 442;
pub const HEIGHT: i32 = 538;
const MARGIN: f64 = 16.0;
const INNER: f64 = WIDTH as f64 - 2.0 * MARGIN;
const TAB_H: f64 = 36.0;
const PAGE_TOP: f64 = MARGIN + TAB_H + 12.0;
const PAGE_BOTTOM: f64 = HEIGHT as f64 - MARGIN - 2.0;
const LINE_H: f64 = 40.0;
const ROW_H: f64 = 37.0;
const ROW_GAP: f64 = 4.0;
const SWITCH: (f64, f64) = (50.0, 26.0);
const GAP: f64 = 8.0;
/// The icons of the lines under a row (owner, 11.11): the eye shows the key, the crossed eye hides it; the plug connects,
/// the plug with a cross through its centre disconnects.
pub const ICON_SHOW: &str = "view-reveal-symbolic";
pub const ICON_HIDE: &str = "view-conceal-symbolic";
pub const ICON_CONNECT: &str = "network-connect-symbolic";
pub const ICON_DISCONNECT: &str = "sky:disconnect";
const ICON_BUTTON: f64 = 50.0;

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
    Muted,
    Light,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// `Gtk.ToggleButton` of the tab row.
    Tab { label: String, checked: bool },
    /// `settings_button`.
    Gear,
    Label { text: String, tone: Tone, small: bool },
    Switch { on: bool, enabled: bool },
    /// `raised` = `.action` (lighter than a list row: an action, not a row).
    Button { label: String, raised: bool, icon: Option<&'static str>, enabled: bool },
    /// A network: the mark of the one in use, its name, and on the right what it is doing or its signal, and the lock.
    Net { name: String, active: bool, right: String, tone: Tone, lock: bool },
    Entry { shown: String, placeholder: String, caret: usize },
    /// A theme icon (the kind of a Bluetooth device).
    Icon { name: String },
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

fn switch_at(y: f64, on: bool, enabled: bool, hit: Hit) -> Item {
    Item { rect: (MARGIN + INNER - SWITCH.0, y + (LINE_H - SWITCH.1) / 2.0, SWITCH.0, SWITCH.1), draw: Draw::Switch { on, enabled }, hit: enabled.then_some(hit) }
}

fn net_row(row: &WifiRow, y: f64, s: &Strings) -> Item {
    let (right, tone) = match &row.state {
        WifiState::Connecting => (s.t("net.row.connecting").to_string(), Tone::Light),
        WifiState::Deactivating => (s.t("net.row.disconnecting").to_string(), Tone::Muted),
        WifiState::Failed(_) => (s.t("net.row.failed").to_string(), Tone::Danger),
        WifiState::Connected | WifiState::Disconnected => (format!("{}%", row.signal), Tone::Normal),
    };
    let name = if row.ssid.is_empty() { row.name.clone() } else { row.ssid.clone() };
    Item {
        rect: (0.0, y, INNER, ROW_H),
        draw: Draw::Net { name, active: row.is_active && row.state == WifiState::Connected, right, tone, lock: !matches!(row.security, SecurityType::Open | SecurityType::Owe) },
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
    let tab_w = (INNER - TAB_H - 2.0 * GAP) / 2.0;
    for (i, (tab, name)) in [(Tab::Wifi, "Wi-Fi"), (Tab::Bluetooth, "Bluetooth")].into_iter().enumerate() {
        scene.fixed.push(Item { rect: (MARGIN + i as f64 * (tab_w + GAP), MARGIN, tab_w, TAB_H), draw: Draw::Tab { label: name.to_string(), checked: view.tab == tab }, hit: Some(Hit::Tab(tab)) });
    }
    scene.fixed.push(Item { rect: (MARGIN + INNER - TAB_H, MARGIN, TAB_H, TAB_H), draw: Draw::Gear, hit: Some(Hit::Gear) });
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
    scene.fixed.push(label("Wi-Fi", (MARGIN, PAGE_TOP, INNER - SWITCH.0 - GAP, LINE_H)));
    let (status_key, status_name) = status_line(snap);
    let status = status_name.map_or_else(|| s.t(status_key).to_string(), |name| s.t1(status_key, &name));
    scene.fixed.push(Item { rect: (MARGIN + 52.0, PAGE_TOP, INNER - SWITCH.0 - GAP - 52.0, LINE_H), draw: Draw::Label { text: status, tone: Tone::Muted, small: true }, hit: None });
    scene.fixed.push(switch_at(PAGE_TOP, on, snap.hardware_enabled, Hit::WifiSwitch));

    // from the bottom up: "Other network…", the hotspot, airplane mode, the actions; the list takes what is left
    let mut bottom = PAGE_BOTTOM;
    scene.fixed.push(Item { rect: (MARGIN, bottom - ROW_H, INNER, ROW_H), draw: Draw::Button { label: s.t("net.other").to_string(), raised: true, icon: None, enabled: true }, hit: Some(Hit::Other) });
    bottom -= ROW_H + GAP;
    if let Some(hotspot) = &snap.hotspot {
        let top = bottom - LINE_H - 18.0;
        scene.fixed.push(label(s.t("net.hotspot"), (MARGIN, top, INNER - SWITCH.0 - GAP, LINE_H)));
        scene.fixed.push(switch_at(top, hotspot.active, hotspot.sensitive, Hit::Hotspot));
        let hint = hotspot_details(hotspot.active, &hotspot.name, &hotspot.password)
            .unwrap_or_else(|| s.t(if hotspot.client { "net.hotspot_client_hint" } else { "net.hotspot_off_hint" }).to_string());
        scene.fixed.push(Item { rect: (MARGIN, top + LINE_H - 4.0, INNER, 18.0), draw: Draw::Label { text: hint, tone: Tone::Muted, small: true }, hit: None });
        bottom = top - GAP;
    }
    let top = bottom - LINE_H;
    scene.fixed.push(label(s.t("net.airplane"), (MARGIN, top, INNER - SWITCH.0 - GAP, LINE_H)));
    scene.fixed.push(switch_at(top, snap.airplane == Some(true), snap.airplane.is_some(), Hit::Airplane));
    bottom = top - GAP;
    let top = bottom - 38.0;
    let rescan = |x: f64| Item { rect: (x, top, 50.0, 38.0), draw: Draw::Button { label: String::new(), raised: true, icon: Some("view-refresh-symbolic"), enabled: on }, hit: on.then_some(Hit::Rescan) };
    if on {
        scene.fixed.push(rescan(MARGIN));
    } else {
        scene.fixed.push(Item { rect: (MARGIN, top, INNER - 50.0 - GAP, 38.0), draw: Draw::Button { label: s.t("net.turn_on").to_string(), raised: true, icon: None, enabled: snap.hardware_enabled }, hit: snap.hardware_enabled.then_some(Hit::TurnOn) });
        scene.fixed.push(rescan(MARGIN + INNER - 50.0));
    }
    bottom = top - GAP;
    let list_top = PAGE_TOP + LINE_H + GAP;
    scene.list = (MARGIN, list_top, INNER, (bottom - list_top).max(0.0));

    let mut y = 0.0;
    let mut shown = 0;
    for key in view.order {
        let Some(row) = snap.rows.iter().find(|r| &r.key == key).filter(|r| on && listed(r)) else { continue };
        scene.rows.push(net_row(row, y, s));
        y += ROW_H + ROW_GAP;
        shown += 1;
        match view.expanded {
            Some(Expanded::Password(k)) if k == key => {
                let (show_w, connect_w) = (ROW_H, ICON_BUTTON);
                let entry_w = INNER - show_w - connect_w - 2.0 * GAP;
                scene.rows.push(Item { rect: (0.0, y, entry_w, ROW_H), draw: Draw::Entry { shown: view.edit.shown(), placeholder: s.t("net.password").to_string(), caret: view.edit.cursor }, hit: Some(Hit::Password) });
                scene.rows.push(Item { rect: (entry_w + GAP, y, show_w, ROW_H), draw: Draw::Button { label: String::new(), raised: false, icon: Some(if view.edit.show { ICON_HIDE } else { ICON_SHOW }), enabled: true }, hit: Some(Hit::Show) });
                let valid = view.edit.valid(row.security);
                scene.rows.push(Item { rect: (entry_w + show_w + 2.0 * GAP, y, connect_w, ROW_H), draw: Draw::Button { label: String::new(), raised: true, icon: Some(ICON_CONNECT), enabled: valid }, hit: valid.then_some(Hit::Connect) });
                y += ROW_H + ROW_GAP;
                if row.saved_connection_path.is_some() && row.state == WifiState::Connecting {
                    scene.rows.push(Item { rect: (INNER - ICON_BUTTON, y, ICON_BUTTON, ROW_H), draw: Draw::Button { label: String::new(), raised: true, icon: Some(ICON_DISCONNECT), enabled: true }, hit: Some(Hit::Disconnect(key.clone())) });
                    y += ROW_H + ROW_GAP;
                }
            }
            Some(Expanded::Active(k)) if k == key => {
                // what the connection is (address, band, speed) on the left, the way out of it on the right
                scene.rows.push(Item { rect: (12.0, y, INNER - ICON_BUTTON - GAP - 12.0, ROW_H), draw: Draw::Label { text: connection_line(row), tone: Tone::Muted, small: true }, hit: None });
                scene.rows.push(Item { rect: (INNER - ICON_BUTTON, y, ICON_BUTTON, ROW_H), draw: Draw::Button { label: String::new(), raised: true, icon: Some(ICON_DISCONNECT), enabled: true }, hit: Some(Hit::Disconnect(key.clone())) });
                y += ROW_H + ROW_GAP;
                // the saved key under it, in the same look; the line is there from the first frame, its value fills it in
                if let Some(text) = key_line(&row.saved_key, s) {
                    scene.rows.push(Item { rect: (12.0, y - 2.0, INNER - ICON_BUTTON - GAP - 12.0, KEY_LINE_H), draw: Draw::Label { text, tone: Tone::Muted, small: true }, hit: None });
                    y += KEY_LINE_H + ROW_GAP;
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
            scene.rows.push(Item { rect: (12.0, y - 2.0, INNER - 24.0, 20.0), draw: Draw::Label { text, tone: Tone::Muted, small: true }, hit: None });
            y += 20.0 + ROW_GAP;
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
        scene.rows.push(Item { rect: (0.0, y, INNER, 24.0), draw: Draw::Label { text: text.to_string(), tone: Tone::Normal, small: false }, hit: None });
        y += 24.0 + ROW_GAP;
    }
    scene.content = (y - ROW_GAP).max(0.0);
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

/// `BluetoothTab`: the switch and Refresh, the status line, "Start service" without BlueZ, the devices (a click pairs,
/// connects or disconnects; a paired one can be forgotten), and the pairing agent's line at the bottom.
fn bluetooth_page(view: &View<'_>, s: &Strings, scene: &mut Scene) {
    let bt = view.bluetooth;
    let (refresh_w, button_h) = (76.0, 38.0);
    let ready = bt.available && bt.adapter;
    scene.fixed.push(label(s.t("net.bt.title"), (MARGIN, PAGE_TOP, INNER - SWITCH.0 - refresh_w - 2.0 * GAP, LINE_H)));
    let mut power = switch_at(PAGE_TOP, bt.powered && ready, ready, Hit::BtSwitch);
    power.rect.0 -= refresh_w + GAP;
    scene.fixed.push(power);
    let can_scan = ready && bt.powered;
    scene.fixed.push(Item { rect: (MARGIN + INNER - refresh_w, PAGE_TOP + (LINE_H - button_h) / 2.0, refresh_w, button_h), draw: Draw::Button { label: s.t("net.refresh").to_string(), raised: true, icon: None, enabled: can_scan }, hit: can_scan.then_some(Hit::BtRefresh) });
    let mut top = PAGE_TOP + LINE_H + GAP;
    scene.fixed.push(Item { rect: (MARGIN, top, INNER, 20.0), draw: Draw::Label { text: bluetooth_status(bt, s), tone: Tone::Normal, small: false }, hit: None });
    top += 20.0 + GAP;
    if ready && let Some(selected) = bt.receive {
        // widths hold the longest translation of each choice (ru: «Спрашивать», «Доверенные»)
        let buttons = [(ReceiveMode::Ask, "net.bt.receive.ask", 100.0), (ReceiveMode::Trusted, "net.bt.receive.trusted", 100.0), (ReceiveMode::Always, "net.bt.receive.always", 72.0)];
        let width: f64 = buttons.iter().map(|(_, _, width)| width).sum::<f64>() + 2.0 * 6.0;
        scene.fixed.push(label(s.t("net.bt.receive"), (MARGIN, top, INNER - width - GAP, ROW_H)));
        let mut x = MARGIN + INNER - width;
        for (mode, key, width) in buttons {
            scene.fixed.push(Item { rect: (x, top, width, ROW_H), draw: Draw::Tab { label: s.t(key).to_string(), checked: selected == mode }, hit: Some(Hit::BtReceive(mode)) });
            x += width + 6.0;
        }
        top += ROW_H + GAP;
    }
    if !bt.available {
        let start_w = 140.0;
        scene.fixed.push(label(s.t("net.bt.service_off"), (MARGIN, top, INNER - start_w - GAP, ROW_H)));
        scene.fixed.push(Item { rect: (MARGIN + INNER - start_w, top, start_w, ROW_H), draw: Draw::Button { label: s.t("net.bt.start").to_string(), raised: true, icon: None, enabled: true }, hit: Some(Hit::BtStart) });
        top += ROW_H + GAP;
    }
    let mut bottom = PAGE_BOTTOM;
    if let Some(prompt) = &bt.prompt {
        let y = bottom - ROW_H;
        let (confirm_w, cancel_w, pin_w) = (92.0, 80.0, 96.0);
        let mut right = MARGIN + INNER;
        if prompt.asks() {
            right -= cancel_w;
            scene.fixed.push(Item { rect: (right, y, cancel_w, ROW_H), draw: Draw::Button { label: s.t("net.cancel").to_string(), raised: true, icon: None, enabled: true }, hit: Some(Hit::BtCancel) });
            right -= confirm_w + 6.0;
            scene.fixed.push(Item { rect: (right, y, confirm_w, ROW_H), draw: Draw::Button { label: s.t("net.bt.confirm").to_string(), raised: true, icon: None, enabled: true }, hit: Some(Hit::BtConfirm) });
            right -= 6.0;
        }
        if prompt.typed() {
            right -= pin_w;
            scene.fixed.push(Item { rect: (right, y, pin_w, ROW_H), draw: Draw::Entry { shown: view.pin.value.clone(), placeholder: String::new(), caret: view.pin.cursor }, hit: Some(Hit::BtPin) });
            right -= 6.0;
        }
        scene.fixed.push(label(&prompt_text(prompt, s), (MARGIN, y, (right - MARGIN).max(0.0), ROW_H)));
        bottom = y - GAP;
    }
    scene.list = (MARGIN, top, INNER, (bottom - top).max(0.0));
    if !(ready && bt.powered) {
        return;
    }
    let (icon_w, forget_w, gap) = (16.0, 76.0, 6.0);
    let mut y = 0.0;
    for device in &bt.devices {
        let state = s.t(if device.connected { "net.bt.connected" } else if device.paired { "net.bt.paired" } else { "net.bt.new" });
        let name = if device.name.is_empty() { s.t("net.bt.unknown_device") } else { device.name.as_str() };
        let button_w = INNER - icon_w - gap - if device.paired { forget_w + gap } else { 0.0 };
        // the icon is part of the device row: a click on it is a click on the device
        scene.rows.push(Item { rect: (0.0, y, icon_w + gap, ROW_H), draw: Draw::Icon { name: device.icon.clone() }, hit: Some(Hit::BtDevice(device.path.clone())) });
        scene.rows.push(Item { rect: (icon_w + gap, y, button_w, ROW_H), draw: Draw::Net { name: format!("{name}  ·  {state}"), active: false, right: String::new(), tone: Tone::Normal, lock: false }, hit: Some(Hit::BtDevice(device.path.clone())) });
        if device.paired {
            scene.rows.push(Item { rect: (INNER - forget_w, y, forget_w, ROW_H), draw: Draw::Button { label: s.t("net.bt.forget").to_string(), raised: false, icon: None, enabled: true }, hit: Some(Hit::BtForget(device.path.clone())) });
        }
        y += ROW_H + ROW_GAP;
    }
    if bt.devices.is_empty() {
        scene.rows.push(Item { rect: (0.0, y, INNER, 24.0), draw: Draw::Label { text: s.t("net.bt.no_devices").to_string(), tone: Tone::Normal, small: false }, hit: None });
        y += 24.0 + ROW_GAP;
    }
    scene.content = (y - ROW_GAP).max(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bluetooth_device_icon_hits_the_row() {
        let path = "/org/bluez/hci0/device".to_string();
        let scene = Scene {
            list: (MARGIN, 100.0, INNER, ROW_H),
            rows: vec![
                Item { rect: (0.0, 0.0, 22.0, ROW_H), draw: Draw::Icon { name: "bluetooth-symbolic".into() }, hit: Some(Hit::BtDevice(path.clone())) },
                Item { rect: (22.0, 0.0, INNER - 22.0 - 76.0 - 6.0, ROW_H), draw: Draw::Net { name: "Device".into(), active: false, right: String::new(), tone: Tone::Normal, lock: false }, hit: Some(Hit::BtDevice(path.clone())) },
                Item { rect: (INNER - 76.0, 0.0, 76.0, ROW_H), draw: Draw::Button { label: "Forget".into(), raised: false, icon: None, enabled: true }, hit: Some(Hit::BtForget(path.clone())) },
            ],
            ..Scene::default()
        };
        assert_eq!(scene.hit((MARGIN + 3.0, 103.0)), Some(Hit::BtDevice(path.clone())));
        assert_eq!(scene.hit((MARGIN + 19.0, 103.0)), Some(Hit::BtDevice(path.clone())));
        assert_eq!(scene.hit((MARGIN + INNER - 3.0, 103.0)), Some(Hit::BtForget(path)));
    }

    #[test]
    fn active_hotspot_without_password_shows_name() {
        assert_eq!(hotspot_details(true, "My hotspot", ""), Some("My hotspot".into()));
        assert_eq!(hotspot_details(true, "My hotspot", "secret"), Some("My hotspot  ·  secret".into()));
        assert_eq!(hotspot_details(false, "My hotspot", ""), None);
    }
}
