//! Blocking system-bus adapter. Only `read` and `subscribe` run before an explicit command.
use super::*;
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::zvariant::OwnedObjectPath;

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT_PATH: &str = "/org/freedesktop/NetworkManager";
const NM_IFACE: &str = "org.freedesktop.NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: socket-first system bus.
pub struct SystemNmBus {
    connection: Connection,
}

/// `networkmodel.cpp:202-345`: read-only model and explicit NM operations.
impl SystemNmBus {
    /// `networkmodel.cpp:202`: socket-first, avoiding `Connection::system()`'s pool timer.
    pub fn connect() -> Result<Self, String> {
        let connection =
            zbus::blocking::connection::Builder::address("unix:path=/run/dbus/system_bus_socket")
                .map_err(err)?
                .build()
                .map_err(err)?;
        Ok(Self { connection })
    }

    /// `networkmodel.cpp:202-228`: one-shot read-only diagnostic snapshot.
    pub fn read_once() -> Result<WifiSnapshot, String> {
        let bus = Self::connect()?;
        let raw = bus.read()?;
        Ok(WifiSnapshot {
            wireless_enabled: raw.wireless_enabled,
            hardware_enabled: raw.hardware_enabled,
            airplane: None,
            rows: build_rows(&raw, "", &HashMap::new(), &HashSet::new()),
            scanning: false,
            error: None,
            hotspot: None,
        })
    }

    /// `networkmodel.cpp:202-228`: proxy for a concrete NM object.
    fn proxy<'a>(&'a self, path: &'a str, iface: &'a str) -> Result<Proxy<'a>, String> {
        Proxy::new(&self.connection, NM, path, iface).map_err(err)
    }

    /// `networkmodel.cpp:474-543`: saved Wi-Fi metadata, never secrets.
    fn profile(&self, path: &str) -> Result<Option<NmProfile>, String> {
        let p = self.proxy(path, PROFILE)?;
        let settings: Settings = p.call("GetSettings", &()).map_err(err)?;
        let Some(c) = settings.get("connection") else {
            return Ok(None);
        };
        if setting_string(c, "type") != "802-11-wireless" {
            return Ok(None);
        }
        let Some(w) = settings.get("802-11-wireless") else {
            return Ok(None);
        };
        let security = settings
            .get("802-11-wireless-security")
            .map_or(SecurityType::Open, |s| {
                match setting_string(s, "key-mgmt").as_str() {
                    "none" => SecurityType::Wep,
                    "sae" => SecurityType::Sae,
                    "owe" => SecurityType::Owe,
                    "wpa-psk" | "wpa-none" => SecurityType::WpaPsk,
                    _ => SecurityType::Enterprise,
                }
            });
        Ok(Some(NmProfile {
            path: path.into(),
            uuid: setting_string(c, "uuid"),
            id: setting_string(c, "id"),
            ssid: setting_bytes(w, "ssid"),
            bssid: setting_string(w, "bssid"),
            security,
            timestamp: setting_u64(c, "timestamp"),
            is_slave: !setting_string(c, "master").is_empty(),
        }))
    }

    /// `networkmodel.cpp:560,1260`: public AP properties.
    fn ap(&self, path: &str) -> Result<NmAp, String> {
        let p = self.proxy(path, AP)?;
        Ok(NmAp {
            path: path.into(),
            ssid: p.get_property("Ssid").map_err(err)?,
            signal: p.get_property("Strength").map_err(err)?,
            flags: p.get_property("Flags").map_err(err)?,
            wpa_flags: p.get_property("WpaFlags").map_err(err)?,
            rsn_flags: p.get_property("RsnFlags").map_err(err)?,
            mode: p.get_property("Mode").map_err(err)?,
            bssid: p.get_property("HwAddress").map_err(err)?,
            frequency: p.get_property("Frequency").unwrap_or(0),
        })
    }

    /// `networkmodel.cpp:544-639`: managed Wi-Fi device and APs.
    fn device(&self, path: &str) -> Result<Option<NmDevice>, String> {
        let p = self.proxy(path, DEVICE)?;
        let kind: u32 = p.get_property("DeviceType").map_err(err)?;
        if kind != 2 {
            return Ok(None);
        }
        let managed: bool = p.get_property("Managed").map_err(err)?;
        if !managed {
            return Ok(None);
        }
        let w = self.proxy(path, WIRELESS)?;
        let paths: Vec<OwnedObjectPath> = w.call("GetAccessPoints", &()).map_err(err)?;
        let aps = paths
            .iter()
            .filter_map(|ap| self.ap(ap.as_str()).ok())
            .collect();
        let available: Vec<OwnedObjectPath> =
            p.get_property("AvailableConnections").map_err(err)?;
        let state_reason: (u32, u32) = p.get_property("StateReason").map_err(err)?;
        let last_scan: i64 = w.get_property("LastScan").unwrap_or(-1);
        let ipv4_path: OwnedObjectPath = p.get_property("Ip4Config").map_err(err)?;
        let (ipv4_address, ipv4_gateway, ipv4_dns) = if ipv4_path.as_str() == "/" {
            (String::new(), String::new(), Vec::new())
        } else {
            let ip = self.proxy(ipv4_path.as_str(), "org.freedesktop.NetworkManager.IP4Config")?;
            let addresses: Vec<HashMap<String, OwnedValue>> = ip.get_property("AddressData").unwrap_or_default();
            let dns: Vec<HashMap<String, OwnedValue>> = ip.get_property("NameserverData").unwrap_or_default();
            let address = addresses.first().map_or_else(String::new, |entry| setting_string(entry, "address"));
            let dns = dns.iter().map(|entry| setting_string(entry, "address")).filter(|s| !s.is_empty()).collect();
            (address, ip.get_property("Gateway").unwrap_or_default(), dns)
        };
        let scan_age = if last_scan >= 0 {
            std::fs::read_to_string("/proc/uptime")
                .ok()
                .and_then(|s| {
                    s.split_whitespace()
                        .next()
                        .and_then(|v| v.parse::<f64>().ok())
                })
                .map_or(-1, |uptime| ((uptime * 1000.0) as i64 - last_scan).max(0))
        } else {
            -1
        };
        Ok(Some(NmDevice {
            path: path.into(),
            state: p.get_property("State").map_err(err)?,
            reason: state_reason.1,
            last_scan_ms: scan_age,
            available_connections: available.into_iter().map(|p| p.to_string()).collect(),
            aps,
            interface: p.get_property("Interface").unwrap_or_default(),
            mac_address: p.get_property("HwAddress").unwrap_or_default(),
            bit_rate: w.get_property("Bitrate").unwrap_or(0),
            ipv4_address,
            ipv4_gateway,
            ipv4_dns,
        }))
    }

    /// `networkmodel.cpp:346-402`: active Wi-Fi connection state.
    fn active(&self, path: &str) -> Result<NmActive, String> {
        let p = self.proxy(path, ACTIVE)?;
        let devices: Vec<OwnedObjectPath> = p.get_property("Devices").map_err(err)?;
        let connection: OwnedObjectPath = p.get_property("Connection").map_err(err)?;
        Ok(NmActive {
            path: path.into(),
            connection_path: connection.to_string(),
            device_path: devices
                .first()
                .map_or_else(String::new, ToString::to_string),
            state: p.get_property("State").map_err(err)?,
            reason: 0,
        })
    }
}

/// `networkmodel.cpp:474`: string from `a{sa{sv}}`.
fn setting_string(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    map.get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}
/// `networkmodel.cpp:474`: SSID bytes from `a{sa{sv}}`.
fn setting_bytes(map: &HashMap<String, OwnedValue>, key: &str) -> Vec<u8> {
    map.get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<u8>::try_from(v).ok())
        .unwrap_or_default()
}
/// `appletproxymodel.cpp:54-124`: saved profile timestamp.
fn setting_u64(map: &HashMap<String, OwnedValue>, key: &str) -> u64 {
    map.get(key)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: direct system-bus adapter.
impl NmBus for SystemNmBus {
    /// `networkmodel.cpp:202-228`: devices, profiles, active connections.
    fn read(&self) -> Result<NmData, String> {
        let root = self.proxy(ROOT_PATH, NM_IFACE)?;
        let mut data = NmData {
            wireless_enabled: root.get_property("WirelessEnabled").map_err(err)?,
            hardware_enabled: root.get_property("WirelessHardwareEnabled").map_err(err)?,
            ..NmData::default()
        };
        let devices: Vec<OwnedObjectPath> = root.call("GetDevices", &()).map_err(err)?;
        for path in devices {
            if let Some(device) = self.device(path.as_str())? {
                data.devices.push(device);
            }
        }
        let settings = self.proxy("/org/freedesktop/NetworkManager/Settings", SETTINGS)?;
        let profiles: Vec<OwnedObjectPath> = settings.call("ListConnections", &()).map_err(err)?;
        for path in profiles {
            if let Ok(Some(profile)) = self.profile(path.as_str()) {
                data.profiles.push(profile);
            }
        }
        let actives: Vec<OwnedObjectPath> = root.get_property("ActiveConnections").map_err(err)?;
        for path in actives {
            if let Ok(active) = self.active(path.as_str()) {
                data.actives.push(active);
            }
        }
        Ok(data)
    }

    /// `handler.cpp:207,459,479,600,734`: explicit owner command only.
    fn action(&self, action: NmAction) -> Result<(), String> {
        match action {
            NmAction::Activate {
                connection,
                device,
                ap,
            } => {
                let p = self.proxy(ROOT_PATH, NM_IFACE)?;
                let _: OwnedObjectPath = p
                    .call(
                        "ActivateConnection",
                        &(path(&connection)?, path(&device)?, path(&ap)?),
                    )
                    .map_err(err)?;
            }
            NmAction::AddAndActivate {
                settings,
                device,
                ap,
            } => {
                let p = self.proxy(ROOT_PATH, NM_IFACE)?;
                let _: (OwnedObjectPath, OwnedObjectPath) = p
                    .call(
                        "AddAndActivateConnection",
                        &(settings, path(&device)?, path(&ap)?),
                    )
                    .map_err(err)?;
            }
            NmAction::Disconnect { device } => {
                let p = self.proxy(&device, DEVICE)?;
                let _: () = p.call("Disconnect", &()).map_err(err)?;
            }
            NmAction::SetWireless(enabled) => {
                let p = self.proxy(ROOT_PATH, "org.freedesktop.DBus.Properties")?;
                let _: () = p
                    .call("Set", &(NM_IFACE, "WirelessEnabled", Value::from(enabled)))
                    .map_err(err)?;
            }
            NmAction::RequestScan { device } => {
                let p = self.proxy(&device, WIRELESS)?;
                let _: () = p
                    .call("RequestScan", &(HashMap::<String, OwnedValue>::new(),))
                    .map_err(err)?;
            }
        }
        Ok(())
    }

    /// `networkmodel.cpp:228-345`: NM signal stream triggers read-only refresh.
    fn subscribe(&self, events: mpsc::Sender<NmEvent>) -> Result<(), String> {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(NM)
            .map_err(err)?
            .build();
        let mut stream =
            MessageIterator::for_match_rule(rule, &self.connection, Some(256)).map_err(err)?;
        for message in &mut stream {
            if message.is_err() || events.send(NmEvent::Changed).is_err() {
                break;
            }
        }
        Ok(())
    }
}

/// `handler.cpp:207,459`: validate concrete object path.
fn path(s: &str) -> Result<OwnedObjectPath, String> {
    OwnedObjectPath::try_from(s).map_err(err)
}
/// `networkmodel.cpp:202`: pass a bus error to the snapshot.
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
