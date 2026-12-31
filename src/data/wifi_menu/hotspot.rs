//! The hotspot of the owner's menu: the translation of `netmenu.py` (`read_plasma_hotspot_config`,
//! `write_plasma_hotspot_config`, `ensure_plasma_hotspot_config`, `hotspot_row`, `build_hotspot_settings`,
//! `nm_hotspot_snapshot`, `nm_hotspot_set`), which itself follows plasma-nm 6.8.2 `Handler::createHotspot` /
//! `stopHotspot`: the name and the password live in Plasma's own file `~/.config/plasma-nm` (`[General]` `HotspotName`,
//! `HotspotPassword`, `HotspotConnectionPath`), so Plasma's settings page and this menu speak of the same hotspot.
//!
//! Everything here is pure: the file's text in, the new text out; NetworkManager's picture in, the row and the calls out.
//! The bus and the file are touched by `live.rs` only.

use super::*;

/// `[General]` of `~/.config/plasma-nm`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HotspotConfig {
    pub name: String,
    pub password: String,
    /// The active connection of the running hotspot, as Plasma keeps it; empty when none.
    pub connection_path: String,
}

impl std::fmt::Debug for HotspotConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotspotConfig").field("name", &self.name).field("password", &"<hidden>")
            .field("connection_path", &self.connection_path).finish()
    }
}

const KEYS: [&str; 3] = ["HotspotName", "HotspotPassword", "HotspotConnectionPath"];

/// `read_plasma_hotspot_config`: the three keys of `[General]`; the name defaults to `<user>-hotspot`.
pub fn parse_config(text: &str, user: &str) -> HotspotConfig {
    let mut config = HotspotConfig { name: format!("{user}-hotspot"), ..HotspotConfig::default() };
    let mut section = "";
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.starts_with('[') && stripped.ends_with(']') {
            section = &stripped[1..stripped.len() - 1];
        } else if section == "General"
            && let Some((key, value)) = line.split_once('=')
        {
            match key.trim() {
                "HotspotName" => config.name = value.to_string(),
                "HotspotPassword" => config.password = value.to_string(),
                "HotspotConnectionPath" => config.connection_path = value.to_string(),
                _ => {}
            }
        }
    }
    config
}

/// `write_plasma_hotspot_config`: only our keys of `[General]` change; every other line of Plasma's file stays as it is.
pub fn update_config(text: &str, changes: &[(String, String)]) -> String {
    let changes: Vec<&(String, String)> = changes.iter().filter(|(k, _)| KEYS.contains(&k.as_str())).collect();
    let mut out: Vec<String> = Vec::new();
    let mut found: Vec<&str> = Vec::new();
    let (mut section, mut general) = (String::new(), false);
    let missing = |found: &Vec<&str>| -> Vec<String> { changes.iter().filter(|(k, _)| !found.contains(&k.as_str())).map(|(k, v)| format!("{k}={v}")).collect() };
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.starts_with('[') && stripped.ends_with(']') {
            if section == "General" {
                out.extend(missing(&found));
            }
            section = stripped[1..stripped.len() - 1].to_string();
            general |= section == "General";
        } else if section == "General"
            && !stripped.starts_with('#')
            && let Some((key, _)) = line.split_once('=')
            && let Some((k, v)) = changes.iter().find(|(k, _)| k == key.trim())
        {
            out.push(format!("{k}={v}"));
            found.push(k.as_str());
            continue;
        }
        out.push(line.to_string());
    }
    if general {
        if section == "General" {
            out.extend(missing(&found));
        }
    } else {
        out.push("[General]".to_string());
        out.extend(missing(&found));
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

/// `ensure_plasma_hotspot_config`: 26 hexadecimal digits (`secrets.choice("0123456789ABCDEF")`), from the kernel's generator.
pub fn new_password() -> Result<String, String> {
    use std::io::Read;
    let mut bytes = [0u8; 13];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02X}")).collect())
}

/// `NM_DEVICE_WIFI_CAP_AP` (bit 6 of `WirelessCapabilities`).
fn can_ap(device: &NmDevice) -> bool {
    device.wifi_capabilities & 0x40 != 0
}

fn version_at_least(version: &str, wanted: (u32, u32)) -> bool {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= wanted
}

/// `nm_hotspot_snapshot`: the hotspot the menu shows, the first of [`connections`].
pub fn active(raw: &NmData) -> Option<&NmActive> {
    connections(raw).next()
}

/// The hotspot's active connections — the one Plasma's file names, or one of the hotspot's name on a profile in access-point
/// mode. One that is ending is listed for a while beside the one started after it.
fn connections(raw: &NmData) -> impl Iterator<Item = &NmActive> {
    let config = &raw.hotspot_config;
    // the path in the file outlives its connection, and NetworkManager gives the same path out again after its own restart: only a
    // Wi-Fi connection in access-point mode is a hotspot, whichever way it is found
    raw.actives.iter().filter(move |a| {
        (a.id == config.name || (!config.connection_path.is_empty() && a.path == config.connection_path))
            && a.kind == "802-11-wireless"
            && raw.profiles.iter().any(|p| p.path == a.connection_path && p.mode == "ap")
    })
}

/// `nm_hotspot_snapshot`: the device a hotspot would start on — an AP-capable one, an idle one before a busy one.
pub fn device(raw: &NmData) -> Option<&NmDevice> {
    let capable = || raw.devices.iter().filter(|d| can_ap(d));
    capable().find(|d| d.state == 30).or_else(|| capable().next())
}

/// This NetworkManager has a device a hotspot can be made on.
fn supported(raw: &NmData) -> bool {
    version_at_least(&raw.version, (1, 16)) && raw.devices.iter().any(can_ap)
}

/// `hotspot_row` + `show_hotspot`: the line of the menu; `None` hides it (no AP-capable Wi-Fi device and nothing running).
pub fn row(raw: &NmData) -> Option<HotspotRow> {
    let running = active(raw).is_some();
    let capable: Vec<&NmDevice> = raw.devices.iter().filter(|d| can_ap(d)).collect();
    let visible = supported(raw);
    if !(visible || running) {
        return None;
    }
    // turning it on would drop the network the laptop is on: every AP-capable device is busy and one is a client
    let client = !running && !capable.iter().any(|d| d.state == 30) && capable.iter().any(|d| d.state == 100);
    Some(HotspotRow { active: running, sensitive: (visible && raw.wireless_enabled) || running, client, name: raw.hotspot_config.name.clone(), password: raw.hotspot_config.password.clone() })
}

/// `build_hotspot_settings` (`Handler::createHotspot` for an AP-capable device): the settings of a new hotspot.
pub fn settings(ssid: &str, password: &str) -> Settings {
    let mut settings = Settings::new();
    let mut connection = HashMap::new();
    connection.insert("id".into(), value(ssid.to_string()));
    connection.insert("uuid".into(), value(new_uuid()));
    connection.insert("type".into(), value("802-11-wireless".to_string()));
    connection.insert("autoconnect".into(), value(false));
    settings.insert("connection".into(), connection);
    let mut wireless = HashMap::new();
    wireless.insert("ssid".into(), value(ssid.as_bytes().to_vec()));
    wireless.insert("mode".into(), value("ap".to_string()));
    settings.insert("802-11-wireless".into(), wireless);
    let mut ipv4 = HashMap::new();
    ipv4.insert("method".into(), value("shared".to_string()));
    settings.insert("ipv4".into(), ipv4);
    if !password.is_empty() {
        let mut security = HashMap::new();
        security.insert("key-mgmt".into(), value("wpa-psk".to_string()));
        security.insert("psk".into(), value(password.to_string()));
        security.insert("psk-flags".into(), value(1u32));
        settings.insert("802-11-wireless-security".into(), security);
    }
    settings
}

/// What switching the hotspot does, in order (`nm_hotspot_set`). The path NetworkManager answers the start with goes into
/// Plasma's file ([`Step::Start`] is followed by the write of `HotspotConnectionPath`).
#[derive(Clone)]
pub enum Step {
    /// A first use: the generated password is kept in Plasma's file.
    KeepPassword(String),
    /// `ActivateConnection(profile, device, "/")` of the saved hotspot, or `AddAndActivateConnection2` of a new volatile one.
    Start(NmAction),
    /// `DeactivateConnection(active)`, then the path in the file is emptied.
    Stop(String),
}

impl std::fmt::Debug for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Step").field(&std::mem::discriminant(self)).finish()
    }
}

/// `nm_hotspot_set`: the steps for `wanted`, from a picture that is not older than the switches before this one. `Ok(vec![])`:
/// already so.
pub fn plan(raw: &NmData, wanted: bool, fresh_password: impl FnOnce() -> Result<String, String>) -> Result<Vec<Step>, String> {
    // NM_ACTIVE_CONNECTION_STATE_DEACTIVATING (3), DEACTIVATED (4): NetworkManager still lists it, but it is on its way out
    let running = connections(raw).find(|a| !matches!(a.state, 3 | 4));
    if !wanted {
        return Ok(running.map(|a| vec![Step::Stop(a.path.clone())]).unwrap_or_default());
    }
    if running.is_some() {
        return Ok(Vec::new());
    }
    let unusable = || "This Wi-Fi device cannot create a hotspot now".to_string();
    let device = device(raw).filter(|_| supported(raw) && raw.wireless_enabled).ok_or_else(unusable)?;
    let config = &raw.hotspot_config;
    let mut steps = Vec::new();
    let password = if config.password.is_empty() {
        let fresh = fresh_password()?;
        steps.push(Step::KeepPassword(fresh.clone()));
        fresh
    } else {
        config.password.clone()
    };
    let start = match raw.profiles.iter().find(|p| p.id == config.name && p.mode == "ap") {
        Some(saved) => NmAction::Activate { connection: saved.path.clone(), device: device.path.clone(), ap: ROOT.into() },
        None => NmAction::AddAndActivateVolatile { settings: settings(&config.name, &password), device: device.path.clone() },
    };
    steps.push(Step::Start(start));
    Ok(steps)
}

/// Run a plan on the bus. The file is written after NetworkManager has answered, as the original does.
pub fn run(bus: &dyn NmBus, steps: Vec<Step>) -> Result<(), String> {
    for step in steps {
        match step {
            Step::KeepPassword(password) => {
                bus.action(NmAction::WriteHotspotConfig { changes: vec![("HotspotPassword".into(), password)] })?;
            }
            Step::Start(action) => {
                let path = bus.action(action)?;
                bus.action(NmAction::WriteHotspotConfig { changes: vec![("HotspotConnectionPath".into(), path)] })?;
            }
            Step::Stop(path) => {
                bus.action(NmAction::Deactivate { active: path })?;
                bus.action(NmAction::WriteHotspotConfig { changes: vec![("HotspotConnectionPath".into(), String::new())] })?;
            }
        }
    }
    Ok(())
}
