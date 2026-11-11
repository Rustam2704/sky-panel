//! What the network menu shows and where: the owner's menu of `netmenu.py` `build_popup` (two tabs and the settings gear;
//! the Wi-Fi page: the switch, the list of networks, "Turn Wi-Fi on" / rescan, airplane mode, the hotspot, "Other network…"),
//! with the three things the Python menu could not do: a row says what its network is doing, the key of a new network is typed
//! in the row's own line, and the network in use can be left.
//!
//! One function builds the scene; the painter draws its items and the pointer is tested against the same items, so a picture
//! and its click target cannot disagree.

use super::kit::{R, inside};
use super::{Edit, Expanded};
use crate::data::strings::Strings;
use crate::data::wifi_menu::{SecurityType, WifiRow, WifiRowKey, WifiSnapshot, WifiState};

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
}

/// Is this network one the list shows: in range, or doing something.
pub fn listed(row: &WifiRow) -> bool {
    !row.ap_path.is_empty() && row.ap_path != "/" || row.is_active || !matches!(row.state, WifiState::Disconnected)
}

pub fn needs_key(row: &WifiRow) -> bool {
    row.saved_connection_path.is_none() && matches!(row.security, SecurityType::Wep | SecurityType::WpaPsk | SecurityType::Sae)
}

/// The words of a failure: NetworkManager's reason (`reason:<n>` of the model) in the owner's strings, anything else (a bus
/// error) as it came.
pub fn failure_text(reason: &str, s: &Strings) -> String {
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

/// The scene of the open menu.
pub fn build(view: &View<'_>, s: &Strings) -> Scene {
    let mut scene = Scene { scroll: view.scroll, ..Scene::default() };
    let tab_w = (INNER - TAB_H - 2.0 * GAP) / 2.0;
    for (i, (tab, name)) in [(Tab::Wifi, "Wi-Fi"), (Tab::Bluetooth, "Bluetooth")].into_iter().enumerate() {
        scene.fixed.push(Item { rect: (MARGIN + i as f64 * (tab_w + GAP), MARGIN, tab_w, TAB_H), draw: Draw::Tab { label: name.to_string(), checked: view.tab == tab }, hit: Some(Hit::Tab(tab)) });
    }
    scene.fixed.push(Item { rect: (MARGIN + INNER - TAB_H, MARGIN, TAB_H, TAB_H), draw: Draw::Gear, hit: Some(Hit::Gear) });
    if view.tab == Tab::Wifi {
        wifi_page(view, s, &mut scene);
    }
    scene.scroll = scene.scroll.clamp(0.0, scene.max_scroll());
    scene
}

fn wifi_page(view: &View<'_>, s: &Strings, scene: &mut Scene) {
    let snap = view.snapshot;
    let on = snap.wireless_enabled && snap.hardware_enabled;
    scene.fixed.push(label("Wi-Fi", (MARGIN, PAGE_TOP, INNER - SWITCH.0 - GAP, LINE_H)));
    scene.fixed.push(switch_at(PAGE_TOP, on, snap.hardware_enabled, Hit::WifiSwitch));

    // from the bottom up: "Other network…", the hotspot, airplane mode, the actions; the list takes what is left
    let mut bottom = PAGE_BOTTOM;
    scene.fixed.push(Item { rect: (MARGIN, bottom - ROW_H, INNER, ROW_H), draw: Draw::Button { label: s.t("net.other").to_string(), raised: true, icon: None, enabled: true }, hit: Some(Hit::Other) });
    bottom -= ROW_H + GAP;
    if let Some(hotspot) = &snap.hotspot {
        let top = bottom - LINE_H - 18.0;
        scene.fixed.push(label(s.t("net.hotspot"), (MARGIN, top, INNER - SWITCH.0 - GAP, LINE_H)));
        scene.fixed.push(switch_at(top, hotspot.active, hotspot.sensitive, Hit::Hotspot));
        let hint = if hotspot.active && !hotspot.name.is_empty() && !hotspot.password.is_empty() {
            format!("{}  ·  {}", hotspot.name, hotspot.password)
        } else {
            s.t(if hotspot.client { "net.hotspot_client_hint" } else { "net.hotspot_off_hint" }).to_string()
        };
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
                let (show_w, connect_w) = (64.0, 104.0);
                let entry_w = INNER - show_w - connect_w - 2.0 * GAP;
                scene.rows.push(Item { rect: (0.0, y, entry_w, ROW_H), draw: Draw::Entry { shown: view.edit.shown(), placeholder: s.t("net.password").to_string(), caret: view.edit.cursor }, hit: Some(Hit::Password) });
                scene.rows.push(Item { rect: (entry_w + GAP, y, show_w, ROW_H), draw: Draw::Button { label: s.t(if view.edit.show { "net.hide" } else { "net.show" }).to_string(), raised: false, icon: None, enabled: true }, hit: Some(Hit::Show) });
                let valid = view.edit.valid(row.security);
                scene.rows.push(Item { rect: (entry_w + show_w + 2.0 * GAP, y, connect_w, ROW_H), draw: Draw::Button { label: s.t("net.connect").to_string(), raised: true, icon: None, enabled: valid }, hit: valid.then_some(Hit::Connect) });
                y += ROW_H + ROW_GAP;
            }
            Some(Expanded::Active(k)) if k == key => {
                scene.rows.push(Item { rect: (0.0, y, INNER, ROW_H), draw: Draw::Button { label: s.t("net.disconnect").to_string(), raised: true, icon: None, enabled: true }, hit: Some(Hit::Disconnect(key.clone())) });
                y += ROW_H + ROW_GAP;
            }
            _ => {}
        }
        let note = match &row.state {
            WifiState::Failed(reason) if !reason.is_empty() => Some(failure_text(reason, s)),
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
