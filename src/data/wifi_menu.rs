//! NetworkManager data and actions for the Wi-Fi popup. No UI and no SecretAgent.
//! Translation of plasma-nm 6.8.2 `libs/models/networkmodel.cpp`,
//! `networkmodelitem.cpp`, `appletproxymodel.cpp`, and `libs/handler.cpp`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zbus::zvariant::{OwnedValue, Value};

pub mod hotspot;
mod live;
mod wpa;
mod worker;
pub use hotspot::HotspotConfig;
pub use live::SystemNmBus;
pub use worker::{MenuState, WifiHandle};
#[cfg(test)]
mod tests;

pub type Settings = HashMap<String, HashMap<String, OwnedValue>>;
const ROOT: &str = "/";
const SCAN_INTERVAL: Duration = Duration::from_millis(10_200);
const SCAN_LIMIT: Duration = Duration::from_millis(10_001);

/// `networkmodelitem.cpp:461` adapted to concrete AP and connection object paths.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WifiRowKey {
    pub ap_path: String,
    pub connection_path: String,
}

/// `networkmodelitem.cpp:117,339`: active connection state and failure reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WifiState {
    Disconnected,
    Connecting,
    Connected,
    Deactivating,
    Failed(String),
}

/// `handler.cpp:318-370`: the security branches supported by the inline field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecurityType {
    #[default]
    Open,
    Wep,
    WpaPsk,
    Sae,
    Owe,
    Enterprise,
}

/// `networkmodel.cpp:403-639` and `networkmodelitem.cpp:285,461`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiRow {
    pub key: WifiRowKey,
    /// Stock NameRole: saved profile ID, or AP SSID for an unsaved network.
    pub name: String,
    pub ssid: String,
    pub signal: u8,
    pub security: SecurityType,
    pub saved_connection_path: Option<String>,
    pub device_path: String,
    pub ap_path: String,
    pub state: WifiState,
    /// NM device state, used for Plasma's DeviceState subtitle while activating.
    pub device_state: u32,
    pub is_active: bool,
    pub last_error: Option<String>,
    /// The network did not take the key while the menu was open: the menu opens this row's key line by itself.
    pub asks_key: bool,
    pub last_used: u64,
    pub is_slave: bool,
    /// Stock ConnectionDetailsModel sections, prepared by the NM model.
    pub details: Vec<WifiDetailSection>,
    /// The saved key of the network in use, for the line under its details.
    pub saved_key: SavedKey,
}

/// The saved key of the network in use (`handler.cpp:223-268,1030-1059` `requestWifiCode`: the profile's secret, asked of
/// NetworkManager only while its details are shown). `Debug` never prints the key.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum SavedKey {
    /// Nothing to show: an open or enterprise network, a key NetworkManager does not keep, or it would not give it.
    #[default]
    None,
    /// The network is connected and its profile keeps a key: the line is there, its value is on its way.
    Expected,
    Known(String),
}

impl std::fmt::Debug for SavedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SavedKey::None => "None",
            SavedKey::Expected => "Expected",
            SavedKey::Known(_) => "Known(<hidden>)",
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WifiDetailSection {
    pub title: String,
    pub entries: Vec<(String, String)>,
}

/// `appletproxymodel.cpp:27-124`, `handler.cpp:686-751`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WifiSnapshot {
    pub wireless_enabled: bool,
    pub hardware_enabled: bool,
    /// Stock's airplane switch is KConfig/BlueZ state, not derivable from NM alone.
    pub airplane: Option<bool>,
    pub rows: Vec<WifiRow>,
    pub scanning: bool,
    /// The scan running now is one the user asked for (the refresh button), not the menu's own cadence.
    pub refreshing: bool,
    pub error: Option<String>,
    pub nm_down: bool,
    pub device_state: u32,
    pub last_failure: Option<WifiFailure>,
    /// The hotspot row of the owner's menu (`netmenu.py` `hotspot_row`); `None` hides it.
    pub hotspot: Option<HotspotRow>,
    /// A switch the user moved whose call NetworkManager (or BlueZ) has not answered yet.
    pub switching: Option<Switching>,
}

/// What a switch of the menu was asked to become: the radio, airplane mode, the hotspot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switching {
    Wireless(bool),
    Airplane(bool),
    Hotspot(bool),
}

impl Switching {
    pub fn status_key(self) -> &'static str {
        match self {
            Switching::Wireless(true) => "net.status.wifi_on",
            Switching::Wireless(false) => "net.status.wifi_off",
            Switching::Airplane(true) => "net.status.airplane_on",
            Switching::Airplane(false) => "net.status.airplane_off",
            Switching::Hotspot(true) => "net.status.hotspot_on",
            Switching::Hotspot(false) => "net.status.hotspot_off",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiFailure {
    pub reason: u32,
    pub ssid: String,
    pub key_proven: bool,
    pub auth_rejected: bool,
    pub timeout: bool,
}

impl WifiFailure {
    pub fn status_key(&self) -> &'static str {
        if self.auth_rejected { "net.status.wrong_key" }
        else if !self.key_proven { "net.status.check_key" }
        else { match self.reason {
            7 => "net.status.auth",
            53 => "net.status.out_of_range",
            5 | 15 | 16 | 17 => "net.status.no_address",
            _ => "net.status.failed",
        }}
    }
}

/// A translation key and its optional argument, derived only from the published picture. What is happening now comes before
/// what is: a switch on its way, a connection on its way (the one the user started, even before NetworkManager's device moves), a
/// scan the user asked for; only then the settled state (connected, the hotspot running, the last failure). The menu's own
/// scans every few seconds are not news: they would hide a failure the user has to read.
pub fn status_line(snapshot: &WifiSnapshot) -> (&'static str, Option<String>) {
    if snapshot.nm_down { return ("net.status.nm_down", None); }
    if let Some(error) = &snapshot.error {
        if let Some(name) = error.strip_prefix("gone:") { return ("net.status.gone", Some(name.to_string())); }
        return ("net.status.error", Some(error.clone()));
    }
    if !snapshot.hardware_enabled { return ("net.status.hw_off", None); }
    if let Some(switching) = snapshot.switching { return (switching.status_key(), None); }
    if !snapshot.wireless_enabled { return ("net.status.off", None); }
    let row = |state: fn(&WifiState) -> bool| snapshot.rows.iter().find(|r| state(&r.state));
    if let Some(r) = row(|s| *s == WifiState::Connecting) {
        let key = match r.device_state { 60 => "net.status.auth", 70..=90 => "net.status.address", _ => "net.status.connecting" };
        return (key, Some(r.ssid.clone()));
    }
    if let Some(r) = row(|s| *s == WifiState::Deactivating) { return ("net.status.disconnecting", Some(r.ssid.clone())); }
    let hotspot = snapshot.hotspot.as_ref().is_some_and(|h| h.active);
    if hotspot && (40..=90).contains(&snapshot.device_state) { return ("net.status.hotspot_starting", None); }
    if snapshot.refreshing { return ("net.status.scanning", None); }
    if let Some(r) = row(|s| *s == WifiState::Connected).filter(|r| r.is_active) { return ("net.status.connected", Some(r.ssid.clone())); }
    if hotspot { return ("net.status.hotspot_running", None); }
    match snapshot.device_state {
        20 => ("net.status.unavailable", None),
        _ => snapshot.last_failure.as_ref().map_or(("net.status.disconnected", None), |f| (f.status_key(), Some(f.ssid.clone()))),
    }
}

/// `netmenu.py` `hotspot_row` + `show_hotspot`: what the hotspot line shows.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HotspotRow {
    pub active: bool,
    /// The switch can be used (an AP-capable device and the radio on, or a running hotspot to switch off).
    pub sensitive: bool,
    /// Turning it on would drop the Wi-Fi network the laptop is on.
    pub client: bool,
    pub name: String,
    pub password: String,
}

impl std::fmt::Debug for HotspotRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotspotRow").field("active", &self.active).field("sensitive", &self.sensitive)
            .field("client", &self.client).field("name", &self.name).field("password", &"<hidden>").finish()
    }
}

/// `handler.cpp:106,270,474,600,686`: exact UI-to-handler operations.
#[derive(Clone)]
pub enum WifiCommand {
    Activate { key: WifiRowKey },
    AddAndActivate { key: WifiRowKey, psk: String },
    Rekey { key: WifiRowKey, psk: String },
    Deactivate { key: WifiRowKey },
    SetWireless(bool),
    RequestScan,
    SetAirplane(bool),
    SetHotspot(bool),
    /// The details of this connected network are shown (`None`: no longer): its saved key is asked for, or forgotten.
    ShowSavedKey(Option<WifiRowKey>),
}

impl std::fmt::Debug for WifiCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("WifiCommand").field(&std::mem::discriminant(self)).finish()
    }
}

/// `networkmodel.cpp:202-228`: raw read-only NM objects used to reconstruct rows.
#[derive(Clone, Debug, Default)]
pub struct NmData {
    pub wireless_enabled: bool,
    pub hardware_enabled: bool,
    /// NetworkManager's `Version` (the hotspot row needs 1.16 or newer, as Plasma's).
    pub version: String,
    /// BlueZ: is an adapter powered; `None` without the service or an adapter. Airplane mode is "Wi-Fi off and Bluetooth off".
    pub bluetooth_powered: Option<bool>,
    /// `[General]` of `~/.config/plasma-nm`, read with the rest.
    pub hotspot_config: HotspotConfig,
    pub devices: Vec<NmDevice>,
    pub profiles: Vec<NmProfile>,
    pub actives: Vec<NmActive>,
}

/// `networkmodel.cpp:544,560`: one managed Wi-Fi device and its APs.
#[derive(Clone, Debug, Default)]
pub struct NmDevice {
    pub path: String,
    pub state: u32,
    pub reason: u32,
    /// Milliseconds since NM's LastScan; -1 means unknown.
    pub last_scan_ms: i64,
    /// `Device.Wireless.WirelessCapabilities` (bit 6: access-point mode).
    pub wifi_capabilities: u32,
    pub available_connections: Vec<String>,
    pub aps: Vec<NmAp>,
    pub interface: String,
    pub mac_address: String,
    pub bit_rate: u32,
    pub ipv4_address: String,
    pub ipv4_gateway: String,
    pub ipv4_dns: Vec<String>,
}

/// `networkmodel.cpp:560,1260`: AP identity, signal and security capabilities.
#[derive(Clone, Debug, Default)]
pub struct NmAp {
    pub path: String,
    pub ssid: Vec<u8>,
    pub signal: u8,
    pub flags: u32,
    pub wpa_flags: u32,
    pub rsn_flags: u32,
    pub mode: u32,
    pub bssid: String,
    pub frequency: u32,
}

/// `networkmodel.cpp:474-543`: saved Wi-Fi profile metadata, never secrets.
#[derive(Clone, Debug, Default)]
pub struct NmProfile {
    pub path: String,
    pub uuid: String,
    pub id: String,
    pub ssid: Vec<u8>,
    pub bssid: String,
    pub security: SecurityType,
    pub timestamp: u64,
    pub is_slave: bool,
    /// `802-11-wireless.mode` (`ap` = a hotspot profile: never a row of the list).
    pub mode: String,
    /// The name of the key NetworkManager keeps for this profile in `802-11-wireless-security` (`psk` for WPA-PSK and SAE,
    /// `wep-key<tx-keyidx>` for WEP); `None` for open, OWE and enterprise profiles and for a key flagged not-saved.
    pub secret_key: Option<String>,
}

/// `networkmodel.cpp:346-402,762-799`: current active connection.
#[derive(Clone, Debug, Default)]
pub struct NmActive {
    pub path: String,
    pub connection_path: String,
    pub device_path: String,
    pub state: u32,
    pub reason: u32,
    /// `Connection.Active.Id` and `.Type` (the running hotspot is found by them).
    pub id: String,
    pub kind: String,
}

/// `handler.cpp:207,459,479,600,734`: exact bus calls, mockable without live actions.
#[derive(Clone)]
pub enum NmAction {
    Activate {
        connection: String,
        device: String,
        ap: String,
    },
    AddAndActivate {
        settings: Settings,
        device: String,
        ap: String,
    },
    /// Try a new key for a saved profile without touching the profile: a volatile clone with the new key is activated
    /// (`AddAndActivateConnection2`, persist = volatile); the saved profile and its key on disk stay as they were.
    Rekey {
        connection: String,
        device: String,
        psk: String,
    },
    /// The trial profile worked: `Connection.Save` writes it to disk and clears its volatile flag; `replace` (the saved profile
    /// the new key was tried for) is deleted afterwards.
    Persist { connection: String, replace: Option<String> },
    Disconnect {
        device: String,
    },
    SetWireless(bool),
    RequestScan {
        device: String,
    },
    /// `AddAndActivateConnection2(settings, device, "/", {"persist": "volatile"})` (the hotspot of `Handler::createHotspot`).
    AddAndActivateVolatile {
        settings: Settings,
        device: String,
    },
    /// `DeactivateConnection(active)`.
    Deactivate {
        active: String,
    },
    /// `Settings.Connection.Update2({}, BLOCK_AUTOCONNECT, {})`: NetworkManager stops retrying this saved profile by itself until
    /// it is activated by hand (`nm-settings.c:1146`: the in-memory reason USER_REQUEST); the settings are not changed.
    BlockAutoconnect {
        connection: String,
    },
    /// `WwanEnabled` (airplane mode: `nmcli radio all off`).
    SetWwan(bool),
    /// BlueZ `Adapter1.Powered` of every adapter (airplane mode).
    SetBluetooth(bool),
    /// Our keys of `[General]` in `~/.config/plasma-nm`, with KConfig's change notification.
    WriteHotspotConfig {
        changes: Vec<(String, String)>,
    },
}

impl std::fmt::Debug for NmAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("NmAction").field(&std::mem::discriminant(self)).finish()
    }
}

/// `networkmodel.cpp:228-345`: a signal means the read-only model must refresh.
#[derive(Clone, Debug)]
pub enum NmEvent {
    Changed,
    DeviceState { device: String, new: u32, old: u32, reason: u32 },
    /// What wpa_supplicant said about the interface `ifname` (read-only source, see `wpa.rs`).
    Wpa { ifname: String, fact: WpaFact },
    /// The subscription is over, with the reason: always its last event. The worker sends it when [`NmBus::subscribe`] returns.
    Ended(String),
}

/// One thing wpa_supplicant told about an interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WpaFact {
    /// Signal `PskMismatch`: the 4-way handshake failed on the first connection (`events.c:5140-5150`).
    PskMismatch,
    /// Signal `SaePasswordMismatch`: the AP rejected the SAE confirm with status 15 (`sme.c:3968-3972`).
    SaePasswordMismatch,
    /// Property `AuthStatusCode` of an authentication frame (`events.c:6817-6819`; one per frame, changed or not).
    AuthStatus(i32),
    /// Property `State` (`authenticating`, `associating`, `disconnected`, ...).
    State(String),
}

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: bus boundary for fake tests.
pub trait NmBus: Send + Sync + 'static {
    /// `networkmodel.cpp:202-228`: read a consistent-enough current NM picture.
    fn read(&self) -> Result<NmData, String>;
    /// `handler.cpp:207-751`: call only the specific method selected by the handler. The answer is the active connection's path
    /// for the calls that start one, empty for the others.
    fn action(&self, action: NmAction) -> Result<String, String>;
    /// `networkmodel.cpp:228-345`: publish NM signal notifications, without polling.
    fn subscribe(&self, events: mpsc::Sender<NmEvent>) -> Result<(), String>;
    /// Resolve Device.ActiveConnection -> ActiveConnection.Connection at prepare(40).
    fn activating(&self, device: &str) -> Result<Option<(String, String)>, String>;
    /// `Settings.Connection.GetSecrets("802-11-wireless-security")` of a saved profile (`handler.cpp:262`): that setting's
    /// secrets. Called only while the profile's details are shown.
    fn security_secrets(&self, connection: &str) -> Result<HashMap<String, OwnedValue>, String>;
}

/// `networkmodel.cpp:560,1260`: approximate NMQt's best supported AP security.
pub fn security_from_ap(ap: &NmAp) -> SecurityType {
    if ap.rsn_flags & 0x800 != 0 {
        SecurityType::Owe
    } else if ap.rsn_flags & 0x400 != 0 {
        SecurityType::Sae
    } else if (ap.rsn_flags | ap.wpa_flags) & (0x200 | 0x1000) != 0 {
        SecurityType::Enterprise
    } else if (ap.rsn_flags | ap.wpa_flags) & 0x100 != 0 {
        SecurityType::WpaPsk
    } else if ap.flags & 1 != 0 {
        SecurityType::Wep
    } else {
        SecurityType::Open
    }
}

/// `connectiondetails.cpp:47-170,317-352`: the visible DetailsText sections.
fn wifi_details(device: &NmDevice, ap: Option<&NmAp>, profile: &NmProfile, active: bool, security: SecurityType) -> Vec<WifiDetailSection> {
    let mut wifi = WifiDetailSection { title: "Wi-Fi".into(), entries: vec![("Access Point (SSID)".into(), String::from_utf8_lossy(&profile.ssid).into_owned())] };
    if let Some(ap) = ap {
        wifi.entries.push(("Signal Strength".into(), format!("{}%", ap.signal)));
    }
    wifi.entries.push(("Security Type".into(), security_label(security).into()));
    if active && device.bit_rate > 0 {
        wifi.entries.push(("Connection Speed".into(), format!("{} MBit/s", device.bit_rate / 1000)));
    }
    if let Some(ap) = ap {
        if ap.frequency > 0 {
            let channel = if (2412..=2472).contains(&ap.frequency) { (ap.frequency - 2407) / 5 }
                else if ap.frequency == 2484 { 14 }
                else if (5000..=5900).contains(&ap.frequency) { (ap.frequency - 5000) / 5 }
                else { 0 };
            let frequency = format!("{} GHz", f64::from(ap.frequency) / 1000.0);
            wifi.entries.push(("Frequency".into(), if channel > 0 { format!("{frequency} (Channel {channel})") } else { frequency }));
        }
        if !ap.bssid.is_empty() { wifi.entries.push(("BSSID".into(), ap.bssid.clone())); }
    }
    if !device.mac_address.is_empty() { wifi.entries.push(("MAC Address".into(), device.mac_address.clone())); }
    if active && !device.interface.is_empty() { wifi.entries.push(("Device".into(), device.interface.clone())); }
    let mut sections = vec![wifi];
    if active {
        let mut ipv4 = WifiDetailSection { title: "IPv4".into(), entries: Vec::new() };
        if !device.ipv4_address.is_empty() { ipv4.entries.push(("IPv4 Address".into(), device.ipv4_address.clone())); }
        if !device.ipv4_gateway.is_empty() { ipv4.entries.push(("IPv4 Default Gateway".into(), device.ipv4_gateway.clone())); }
        for (i, address) in device.ipv4_dns.iter().take(2).enumerate() {
            ipv4.entries.push(((if i == 0 { "IPv4 Primary Nameserver" } else { "IPv4 Secondary Nameserver" }).into(), address.clone()));
        }
        if !ipv4.entries.is_empty() { sections.push(ipv4); }
    }
    sections
}

/// The name of the key a saved profile keeps (`handler.cpp:1039-1053`: `psk` for WPA-PSK and SAE; WEP's `wep-key<tx-keyidx>`
/// as the owner asked, which stock's QR code leaves out). `flags` is `psk-flags` / `wep-key-flags`: 4 = not saved, 8 = not
/// required (`NMSettingSecretFlags`); an agent-owned key (1) is still given by GetSecrets through the session's agent.
pub fn secret_key_name(key_mgmt: &str, flags: u32, wep_index: u32) -> Option<String> {
    if flags & (4 | 8) != 0 {
        return None;
    }
    match key_mgmt {
        "wpa-psk" | "wpa-none" | "sae" => Some("psk".into()),
        "none" => Some(format!("wep-key{}", wep_index.min(3))),
        _ => None,
    }
}

/// The key named `name` in GetSecrets' `802-11-wireless-security` answer; an empty one is no key.
pub fn secret_value(secrets: &HashMap<String, OwnedValue>, name: &str) -> Option<String> {
    secrets.get(name).and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok()).filter(|s| !s.is_empty())
}

/// `uiutils.cpp:583-625`.
pub fn security_label(security: SecurityType) -> &'static str {
    match security {
        SecurityType::Open => "Insecure",
        SecurityType::Wep => "WEP",
        SecurityType::WpaPsk => "WPA2-PSK",
        SecurityType::Sae => "WPA3-SAE",
        SecurityType::Owe => "Enhanced Open (OWE)",
        SecurityType::Enterprise => "WPA2-EAP",
    }
}

/// `networkmodel.cpp:403-639`: merge an available profile with its Wi-Fi network.
fn build_rows(
    raw: &NmData,
    filter: &str,
    errors: &HashMap<WifiRowKey, String>,
    pending: &HashSet<WifiRowKey>,
) -> Vec<WifiRow> {
    if !raw.wireless_enabled {
        return Vec::new();
    }
    let mut rows = Vec::new();
    let search = filter.to_lowercase();
    for device in &raw.devices {
        let mut networks: HashMap<Vec<u8>, &NmAp> = HashMap::new();
        for ap in &device.aps {
            if ap.ssid.is_empty() {
                continue;
            }
            networks
                .entry(ap.ssid.clone())
                .and_modify(|old| {
                    if ap.signal > old.signal {
                        *old = ap;
                    }
                })
                .or_insert(ap);
        }
        let mut merged = HashSet::new();
        for profile in &raw.profiles {
            if !device.available_connections.contains(&profile.path) {
                continue;
            }
            if profile.is_slave && search.is_empty() {
                continue;
            }
            if profile.id.is_empty() || profile.uuid.is_empty() {
                continue;
            }
            // a hotspot profile is the hotspot row's, not a network to join
            if profile.mode == "ap" {
                continue;
            }
            let ap = if profile.bssid.is_empty() {
                networks.get(&profile.ssid).copied()
            } else {
                device
                    .aps
                    .iter()
                    .filter(|ap| {
                        ap.ssid == profile.ssid && profile.bssid.eq_ignore_ascii_case(&ap.bssid)
                    })
                    .max_by_key(|ap| ap.signal)
            };
            if let Some(ap) = ap {
                merged.insert(ap.ssid.clone());
            }
            let ap_path = ap.map_or_else(|| ROOT.to_string(), |ap| ap.path.clone());
            let key = WifiRowKey {
                // Plasma's saved row identity is UUID + device, not the strongest AP.
                ap_path: device.path.clone(),
                connection_path: profile.path.clone(),
            };
            let active = raw
                .actives
                .iter()
                .find(|a| a.connection_path == profile.path && a.device_path == device.path);
            let state = row_state(active, &key, errors, pending);
            let name = if profile.id.is_empty() {
                String::from_utf8_lossy(&profile.ssid).into_owned()
            } else {
                profile.id.clone()
            };
            if !name.to_lowercase().contains(&search) {
                continue;
            }
            rows.push(WifiRow {
                key: key.clone(),
                name: name.clone(),
                ssid: if profile.ssid.is_empty() {
                    ap.map_or(name, |ap| String::from_utf8_lossy(&ap.ssid).into_owned())
                } else {
                    String::from_utf8_lossy(&profile.ssid).into_owned()
                },
                signal: ap.map_or(0, |ap| ap.signal),
                security: ap.map_or(profile.security, security_from_ap),
                saved_connection_path: Some(profile.path.clone()),
                device_path: device.path.clone(),
                ap_path,
                is_active: active.is_some_and(|a| a.state == 2),
                state,
                device_state: device.state,
                last_error: errors.get(&key).cloned(),
                asks_key: false,
                last_used: profile.timestamp,
                is_slave: profile.is_slave,
                details: wifi_details(device, ap, profile, active.is_some_and(|a| a.state == 2), profile.security),
                // the worker puts the value in while the details are shown (`worker::Worker::saved_key`)
                saved_key: if active.is_some_and(|a| a.state == 2) && profile.secret_key.is_some() { SavedKey::Expected } else { SavedKey::None },
            });
        }
        for (ssid, ap) in networks {
            if merged.contains(&ssid) {
                continue;
            }
            let name = String::from_utf8_lossy(&ssid).into_owned();
            if !name.to_lowercase().contains(&search) {
                continue;
            }
            let key = WifiRowKey {
                // Plasma's unsaved row identity is SSID + device; the AP may change.
                ap_path: format!("{}%{}", ssid.iter().map(|byte| format!("{byte:02x}")).collect::<String>(), device.path),
                connection_path: ROOT.into(),
            };
            rows.push(WifiRow {
                key: key.clone(),
                name: name.clone(),
                ssid: name,
                signal: ap.signal,
                security: security_from_ap(ap),
                saved_connection_path: None,
                device_path: device.path.clone(),
                ap_path: ap.path.clone(),
                state: row_state(None, &key, errors, pending),
                device_state: device.state,
                is_active: false,
                last_error: errors.get(&key).cloned(),
                asks_key: false,
                last_used: 0,
                is_slave: false,
                details: wifi_details(device, Some(ap), &NmProfile { ssid: ssid.clone(), ..NmProfile::default() }, false, security_from_ap(ap)),
                saved_key: SavedKey::None,
            });
        }
    }
    // `appletproxymodel.cpp:54-124`, proxy sorted descending.
    rows.sort_by(|a, b| {
        state_rank(&b.state)
            .cmp(&state_rank(&a.state))
            .then_with(|| {
                b.saved_connection_path
                    .is_some()
                    .cmp(&a.saved_connection_path.is_some())
            })
            .then_with(|| b.last_used.cmp(&a.last_used))
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.key.ap_path.cmp(&b.key.ap_path))
    });
    rows
}

/// The state NetworkManager failed an activation with, kept as `reason:<NM_DEVICE_STATE_REASON>`; the menu has the words
/// (`net.reason.*` of the owner's strings).
pub fn reason_code(reason: u32) -> String {
    format!("reason:{reason}")
}

/// Is an activation that ended with this `NM_DEVICE_STATE_REASON` a failure to show: not when the user or the system ended it
/// on purpose (none 0, now-managed 2, removed 36, sleeping 37, connection-removed 38, user-requested 39, new-activation 60).
pub fn is_failure(reason: u32) -> bool {
    !matches!(reason, 0 | 2 | 36 | 37 | 38 | 39 | 60)
}

/// `networkmodel.cpp:346-402,785-799`: NM active state to row state.
fn row_state(
    active: Option<&NmActive>,
    key: &WifiRowKey,
    errors: &HashMap<WifiRowKey, String>,
    pending: &HashSet<WifiRowKey>,
) -> WifiState {
    // The NM active connection is authoritative. An optimistic pending command
    // must not turn Activated or Deactivating back into Activating.
    if let Some(active) = active {
        match active.state {
            2 => return WifiState::Connected,
            3 => return WifiState::Deactivating,
            1 => return WifiState::Connecting,
            _ => {}
        }
    }
    if let Some(error) = errors.get(key).filter(|_| active.is_none()) {
        return WifiState::Failed(error.clone());
    }
    if pending.contains(key) {
        return WifiState::Connecting;
    }
    // NM ActiveConnection state 4 is Deactivated, not a failure.
    WifiState::Disconnected
}

/// `appletproxymodel.cpp:54-124`: descending active-state priority.
fn state_rank(state: &WifiState) -> u8 {
    match state {
        WifiState::Connected => 3,
        WifiState::Connecting => 2,
        WifiState::Deactivating => 1,
        _ => 0,
    }
}

/// `handler.cpp:293-371`: the explicit settings from stock's new AP branch.
pub fn new_connection_settings(
    ssid: &[u8],
    security: SecurityType,
    mode: u32,
    psk: &str,
) -> Result<Settings, String> {
    if ssid.is_empty() {
        return Err("Access point has no SSID".into());
    }
    match security {
        SecurityType::Wep if !valid_wep(psk) => return Err("Invalid WEP key".into()),
        SecurityType::WpaPsk | SecurityType::Sae if !(8..=64).contains(&psk.chars().count()) => {
            return Err("Passphrase must be 8–64 characters".into());
        }
        SecurityType::Enterprise => {
            return Err("Enterprise network needs a connection editor".into());
        }
        _ => {}
    }
    let mut settings = Settings::new();
    let mut connection = HashMap::new();
    connection.insert(
        "id".into(),
        value(String::from_utf8_lossy(ssid).into_owned()),
    );
    connection.insert("uuid".into(), value(new_uuid()));
    connection.insert("type".into(), value("802-11-wireless".to_string()));
    connection.insert("autoconnect".into(), value(true));
    settings.insert("connection".into(), connection);
    let mut wireless = HashMap::new();
    wireless.insert("ssid".into(), value(ssid.to_vec()));
    if mode == 1 {
        wireless.insert("mode".into(), value("adhoc".to_string()));
    }
    let mut sec = HashMap::new();
    match security {
        SecurityType::Open => {}
        SecurityType::Wep => {
            sec.insert("key-mgmt".into(), value("none".to_string()));
            sec.insert("wep-key0".into(), value(psk.to_string()));
        }
        SecurityType::Owe => {
            sec.insert("key-mgmt".into(), value("owe".to_string()));
        }
        SecurityType::Sae => {
            sec.insert("key-mgmt".into(), value("sae".to_string()));
            sec.insert("psk".into(), value(psk.to_string()));
        }
        SecurityType::WpaPsk => {
            sec.insert(
                "key-mgmt".into(),
                value(if mode == 1 { "wpa-none" } else { "wpa-psk" }.to_string()),
            );
            sec.insert("psk".into(), value(psk.to_string()));
        }
        SecurityType::Enterprise => unreachable!(),
    }
    if !sec.is_empty() {
        wireless.insert(
            "security".into(),
            value("802-11-wireless-security".to_string()),
        );
        settings.insert("802-11-wireless-security".into(), sec);
    }
    settings.insert("802-11-wireless".into(), wireless);
    Ok(settings)
}

/// `handler.cpp:355-370`: stock inline WEP validator's accepted forms.
fn valid_wep(psk: &str) -> bool {
    let n = psk.chars().count();
    n == 5 || n == 13 || ((n == 10 || n == 26) && psk.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `handler.cpp:295`: create a fresh RFC 4122 version-4-shaped UUID.
fn new_uuid() -> String {
    if let Ok(uuid) = std::fs::read_to_string("/proc/sys/kernel/random/uuid") {
        return uuid.trim().to_string();
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let n = nanos ^ u128::from(NEXT.fetch_add(1, Ordering::Relaxed));
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        n as u32,
        (n >> 32) as u16,
        ((n >> 48) as u16) & 0x0fff,
        (((n >> 64) as u16) & 0x3fff) | 0x8000,
        (n >> 80) & 0xffffffffffff
    )
}

/// `handler.cpp:293-371`: wrap a D-Bus variant value.
pub(crate) fn value<T: Into<Value<'static>>>(v: T) -> OwnedValue {
    OwnedValue::try_from(v.into()).unwrap_or(OwnedValue::from(false))
}
