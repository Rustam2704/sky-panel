//! Blocking system-bus adapter. Only `read` and `subscribe` run before an explicit command.
use super::*;
use zbus::blocking::{Connection, Proxy};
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
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// `NM_SETTINGS_UPDATE2_FLAG_BLOCK_AUTOCONNECT` (`nm-dbus-interface.h:1231`).
const BLOCK_AUTOCONNECT: u32 = 0x20;
/// `nm-manager.c` `impl_manager_deactivate_connection`: there is no active connection of that path (NetworkManager has ended it
/// itself): `NM_MANAGER_ERROR_CONNECTION_NOT_ACTIVE`.
const NOT_ACTIVE: &str = "org.freedesktop.NetworkManager.ConnectionNotActive";
const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
type Managed = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: socket-first system bus.
pub struct SystemNmBus {
    connection: Connection,
}

/// `networkmodel.cpp:202-345`: read-only model and explicit NM operations.
impl SystemNmBus {
    /// The system bus (`DBUS_SYSTEM_BUS_ADDRESS`, else the standard socket), opened socket-first as every bus of the panel
    /// (`dbus::connect`: no pool thread that wakes twice a second). The method timeout is long enough for NetworkManager to
    /// answer an activation.
    pub fn connect() -> Result<Self, String> {
        let address = zbus::Address::system().map_err(err)?;
        Ok(Self { connection: crate::dbus::connect_with_timeout(&address, std::time::Duration::from_secs(30)).map_err(err)? })
    }

    /// `networkmodel.cpp:202-228`: one-shot read-only diagnostic snapshot.
    pub fn read_once() -> Result<WifiSnapshot, String> {
        let bus = Self::connect()?;
        let raw = bus.read()?;
        Ok(worker::snapshot_of(&raw, "", &HashMap::new(), &HashSet::new(), false, &None))
    }

    /// BlueZ's adapters and whether each is powered (`GetManagedObjects`); empty without the service.
    fn adapters(&self) -> Result<Vec<(String, bool)>, String> {
        let manager = Proxy::new(&self.connection, BLUEZ, "/", "org.freedesktop.DBus.ObjectManager").map_err(err)?;
        let objects: Managed = manager.call("GetManagedObjects", &()).map_err(err)?;
        let mut found: Vec<(String, bool)> = objects
            .into_iter()
            .filter_map(|(path, mut interfaces)| interfaces.remove(ADAPTER).map(|props| (path, props)))
            .map(|(path, props)| {
                let powered = adapter_powered(&props)?;
                Ok((path.to_string(), powered))
            })
            .collect::<Result<_, String>>()?;
        found.sort();
        Ok(found)
    }

    /// `~/.config/plasma-nm` (`plasma_config_path`).
    fn hotspot_file() -> std::path::PathBuf {
        let config = std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.is_empty()).map_or_else(|| std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config"), std::path::PathBuf::from);
        config.join("plasma-nm")
    }

    fn hotspot_config() -> HotspotConfig {
        let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
        hotspot::parse_config(&std::fs::read_to_string(Self::hotspot_file()).unwrap_or_default(), &user)
    }

    fn hotspot_base(path: &std::path::Path) -> Result<String, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// `write_plasma_hotspot_config` + `notify_plasma_hotspot_config`: our keys change in place (a temporary file renamed over
    /// the original with mode 0600), then KConfig's `ConfigChanged` tells Plasma's watchers to read it again.
    fn write_hotspot_config(changes: &[(String, String)]) -> Result<(), String> {
        let path = Self::hotspot_file();
        let base = Self::hotspot_base(&path)?;
        let text = hotspot::update_config(&base, changes);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(err)?;
        }
        crate::atomic::replace_with_mode(&path, text.as_bytes(), 0o600).map_err(err)?;
        // the file is the truth; without a session bus Plasma reads it at its next start
        if let Ok(session) = crate::dbus::connect_session() {
            let keys: Vec<Vec<u8>> = changes.iter().map(|(k, _)| k.clone().into_bytes()).collect();
            let body: HashMap<&str, Vec<Vec<u8>>> = HashMap::from([("General", keys)]);
            let _ = session.emit_signal(None::<zbus::names::BusName<'_>>, "/plasma_nm", "org.kde.kconfig.notify", "ConfigChanged", &(body,));
        }
        Ok(())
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
        let wireless_security = settings.get("802-11-wireless-security");
        // GetSettings carries the flags of the key, never the key itself
        let secret_key = wireless_security.and_then(|s| {
            let mgmt = setting_string(s, "key-mgmt");
            let flags = if mgmt == "none" { setting_u32(s, "wep-key-flags") } else { setting_u32(s, "psk-flags") };
            secret_key_name(&mgmt, flags, setting_u32(s, "wep-tx-keyidx"))
        });
        let security = wireless_security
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
            bssid: format_bssid(&setting_bytes(w, "bssid")),
            security,
            timestamp: setting_u64(c, "timestamp"),
            is_slave: !setting_string(c, "master").is_empty(),
            mode: setting_string(w, "mode"),
            secret_key,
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
            wifi_capabilities: w.get_property("WirelessCapabilities").unwrap_or(0),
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
            id: p.get_property("Id").unwrap_or_default(),
            kind: p.get_property("Type").unwrap_or_default(),
        })
    }
}

fn adapter_powered(props: &HashMap<String, OwnedValue>) -> Result<bool, String> {
    props.get("Powered").ok_or_else(|| "BlueZ adapter has no Powered property".to_string())?
        .try_clone().map_err(err).and_then(|value| bool::try_from(value).map_err(err))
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
fn format_bssid(bytes: &[u8]) -> String {
    let Ok(bytes): Result<&[u8; 6], _> = bytes.try_into() else { return String::new() };
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}
fn setting_u32(map: &HashMap<String, OwnedValue>, key: &str) -> u32 {
    map.get(key).and_then(|v| v.try_clone().ok()).and_then(|v| u32::try_from(v).ok()).unwrap_or(0)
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
            version: root.get_property("Version").unwrap_or_default(),
            bluetooth_powered: match self.adapters() {
                Ok(adapters) => Some(adapters).filter(|a| !a.is_empty()).map(|a| a.iter().any(|(_, on)| *on)),
                Err(error) if error.contains("ServiceUnknown") || error.contains("NameHasNoOwner") => None,
                // Bluetooth's trouble is not Wi-Fi's: the airplane switch goes without its half, the networks stay
                Err(error) => {
                    crate::log::warn("wifi-menu", &[("state", "bluetooth-unread"), ("error", &error)]);
                    None
                }
            },
            hotspot_config: Self::hotspot_config(),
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
    fn action(&self, action: NmAction) -> Result<String, String> {
        let mut started = String::new();
        match action {
            NmAction::Activate {
                connection,
                device,
                ap,
            } => {
                let p = self.proxy(ROOT_PATH, NM_IFACE)?;
                let active: OwnedObjectPath = p
                    .call(
                        "ActivateConnection",
                        &(path(&connection)?, path(&device)?, path(&ap)?),
                    )
                    .map_err(err)?;
                started = active.to_string();
            }
            NmAction::AddAndActivate {
                settings,
                device,
                ap,
            } => {
                let p = self.proxy(ROOT_PATH, NM_IFACE)?;
                let (_, active, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) = p
                    .call(
                        "AddAndActivateConnection2",
                        &(settings, path(&device)?, path(&ap)?, HashMap::from([("persist", Value::from("volatile"))])),
                    )
                    .map_err(err)?;
                started = active.to_string();
            }
            NmAction::Rekey { connection, device, psk } => {
                // the key on disk is replaced only after the new one has worked (`Persist`): the trial is a volatile clone, which
                // NetworkManager deletes when its activation ends (`nm-manager.c:917-966`)
                let profile = self.proxy(&connection, PROFILE)?;
                let mut settings: Settings = profile.call("GetSettings", &()).map_err(err)?;
                rekey_settings(&mut settings, &psk)?;
                let clone = trial_clone(settings);
                let root = self.proxy(ROOT_PATH, NM_IFACE)?;
                let (_, active, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) = root
                    .call("AddAndActivateConnection2", &(clone, path(&device)?, path("/")?, HashMap::from([("persist", Value::from("volatile"))])))
                    .map_err(err)?;
                started = active.to_string();
            }
            NmAction::Persist { connection, replace } => {
                let replace = replaceable(&connection, replace);
                let profile = self.proxy(&connection, PROFILE)?;
                let _: () = profile.call("Save", &()).map_err(err)?;
                if let Some(old) = replace {
                    let old = self.proxy(&old, PROFILE)?;
                    let _: () = old.call("Delete", &()).map_err(err)?;
                }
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
            NmAction::AddAndActivateVolatile { settings, device } => {
                let p = self.proxy(ROOT_PATH, NM_IFACE)?;
                let options: HashMap<&str, Value<'_>> = HashMap::from([("persist", Value::from("volatile"))]);
                let (_, active, _): (OwnedObjectPath, OwnedObjectPath, HashMap<String, OwnedValue>) = p.call("AddAndActivateConnection2", &(settings, path(&device)?, path("/")?, options)).map_err(err)?;
                started = active.to_string();
            }
            NmAction::Deactivate { active } => {
                let p = self.proxy(ROOT_PATH, NM_IFACE)?;
                let answer: zbus::Result<()> = p.call("DeactivateConnection", &(path(&active)?,));
                match answer {
                    // already ended: what was asked for
                    Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == NOT_ACTIVE => {}
                    answer => answer.map_err(err)?,
                }
            }
            NmAction::BlockAutoconnect { connection } => {
                // `Update2(settings = {}, flags = BLOCK_AUTOCONNECT, args = {})`: no settings, so the profile itself is not changed
                // (`nm-settings-connection.c:1696-1699`); NetworkManager only stops starting it by itself until it is activated by
                // hand (`nm-settings.c:1146-1150`, cleared by `nm-manager.c:1450-1456`)
                let p = self.proxy(&connection, PROFILE)?;
                let _: HashMap<String, OwnedValue> = p.call("Update2", &(Settings::new(), BLOCK_AUTOCONNECT, HashMap::<String, OwnedValue>::new())).map_err(err)?;
            }
            NmAction::SetWwan(enabled) => {
                let p = self.proxy(ROOT_PATH, PROPERTIES)?;
                let _: () = p.call("Set", &(NM_IFACE, "WwanEnabled", Value::from(enabled))).map_err(err)?;
            }
            NmAction::SetBluetooth(powered) => {
                for (adapter, _) in self.adapters()? {
                    let p = Proxy::new(&self.connection, BLUEZ, adapter.as_str(), PROPERTIES).map_err(err)?;
                    let _: () = p.call("Set", &(ADAPTER, "Powered", Value::from(powered))).map_err(err)?;
                }
            }
            NmAction::WriteHotspotConfig { changes } => Self::write_hotspot_config(&changes)?,
        }
        Ok(started)
    }

    /// `networkmodel.cpp:228-345`: NM signal stream triggers read-only refresh. The listener lives by the crate's rule
    /// (`dbus::listen`, P156 P7-2) on a system-bus connection of its own; this call stays in it for as long as the rule
    /// keeps the listener.
    fn subscribe(&self, events: mpsc::Sender<NmEvent>) -> Result<(), String> {
        // wpa_supplicant's signals come on a connection and a thread of their own: the supplicant may be absent or refuse the
        // panel (no policy), which must change nothing here
        let wpa_events = events.clone();
        std::thread::Builder::new().name("wifi-menu-wpa".into()).spawn(move || wpa::listen(crate::dbus::connect_system, &wpa_events)).map_err(err)?;
        listen(crate::dbus::connect_system, &events);
        Ok(())
    }

    fn activating(&self, device: &str) -> Result<Option<(String, String)>, String> {
        let p = self.proxy(device, DEVICE)?;
        let active: OwnedObjectPath = p.get_property("ActiveConnection").map_err(err)?;
        if active.as_str() == "/" { return Ok(None); }
        let a = self.proxy(active.as_str(), ACTIVE)?;
        let connection: OwnedObjectPath = a.get_property("Connection").map_err(err)?;
        Ok(Some((active.to_string(), connection.to_string())))
    }

    /// `handler.cpp:262` `connection->secrets("802-11-wireless-security")`, on the model's own system-bus connection.
    /// NetworkManager answers it after polkit's `settings.modify.system` (an active local session gets it) or the agent of the
    /// session for an agent-owned key.
    fn security_secrets(&self, connection: &str) -> Result<HashMap<String, OwnedValue>, String> {
        let p = self.proxy(connection, PROFILE)?;
        let mut secrets: Settings = p.call("GetSecrets", &("802-11-wireless-security",)).map_err(err)?;
        Ok(secrets.remove("802-11-wireless-security").unwrap_or_default())
    }
}

/// The profile a persisted trial replaces: never the trial itself (deleting it would delete the network that was just saved).
pub(super) fn replaceable(connection: &str, replace: Option<String>) -> Option<String> {
    replace.filter(|old| {
        let other = old != connection;
        if !other {
            crate::log::error("wifi-menu", &[("state", "persist-refused"), ("reason", "replace is the persisted profile"), ("connection", connection)]);
        }
        other
    })
}

/// GetSettings omits secrets; replace only the key belonging to this saved profile.
/// The settings of a trial profile for a saved one's new key: the same network under a new identity, without the old one's
/// history, so that the saved profile and the trial can both exist until the trial has worked.
pub(super) fn trial_clone(mut settings: Settings) -> Settings {
    if let Some(connection) = settings.get_mut("connection") {
        connection.insert("uuid".into(), value(new_uuid()));
        connection.remove("timestamp");
    }
    settings
}

pub(super) fn rekey_settings(settings: &mut Settings, psk: &str) -> Result<(), String> {
    let security = settings.get_mut("802-11-wireless-security").ok_or_else(|| "Saved network has no wireless security settings".to_string())?;
    let key = match setting_string(security, "key-mgmt").as_str() {
        // WEP keeps four keys; the one in use is `wep-tx-keyidx`
        "none" => format!("wep-key{}", setting_u32(security, "wep-tx-keyidx").min(3)),
        "wpa-psk" | "wpa-none" | "sae" => "psk".to_string(),
        _ => return Err("Saved network does not use a typed key".into()),
    };
    security.insert(key, value(psk.to_string()));
    Ok(())
}

/// The model's one bus listener: NetworkManager's signals, BlueZ's (airplane mode is "Wi-Fi off and Bluetooth off", whoever
/// switches Bluetooth) and both names coming and going. Every one of them is an `NmEvent::Changed` (the model reads again, once
/// per burst); so are the start of a session (what moved while there was none) and its end (what is shown must not rest on a
/// source that has just gone). A session that listened is followed by a new one (`dbus::listen`).
pub(super) fn listen(connect: impl Fn() -> zbus::Result<Connection>, events: &mpsc::Sender<NmEvent>) {
    crate::dbus::listen("wifi-menu", connect, |conn, live| session(&conn, live, events), |_| {
        let _ = events.send(NmEvent::Changed);
    });
}

fn session(conn: &Connection, live: &crate::dbus::Live, events: &mpsc::Sender<NmEvent>) -> zbus::Result<()> {
    use zbus::message::Type;
    use zbus::MatchRule;
    const BUS: &str = "org.freedesktop.DBus";
    let dbus = zbus::blocking::fdo::DBusProxy::new(conn)?;
    // subscribe first, then listen, then ask for a read: nothing that happens between them is lost
    for name in [NM, BLUEZ] {
        dbus.add_match_rule(MatchRule::builder().msg_type(Type::Signal).sender(name)?.build().to_owned())?;
        dbus.add_match_rule(
            MatchRule::builder().msg_type(Type::Signal).sender(BUS)?.interface(BUS)?.member("NameOwnerChanged")?.path("/org/freedesktop/DBus")?.add_arg(name)?.build().to_owned(),
        )?;
    }
    let messages = live.messages(conn);
    // the model dropped its receiver: no one is left to tell - the end of the worker, not a lost bus (A5)
    if events.send(NmEvent::Changed).is_err() {
        live.owner_gone();
        return Ok(());
    }
    for msg in messages {
        let header = msg.header();
        if header.message_type() != Type::Signal {
            continue;
        }
        // the bus's own signals to this connection (`NameAcquired`) are none of the two services' news
        if header.sender().is_some_and(|s| s.as_str() == BUS) && header.member().is_none_or(|m| m.as_str() != "NameOwnerChanged") {
            continue;
        }
        let event = if header.interface().is_some_and(|i| i.as_str() == DEVICE) && header.member().is_some_and(|m| m.as_str() == "StateChanged") {
            match (header.path(), msg.body().deserialize::<(u32, u32, u32)>()) {
                (Some(path), Ok((new, old, reason))) => NmEvent::DeviceState { device: path.to_string(), new, old, reason },
                _ => NmEvent::Changed,
            }
        } else { NmEvent::Changed };
        if events.send(event).is_err() {
            live.owner_gone();
            return Ok(());
        }
    }
    Ok(())
}

/// `handler.cpp:207,459`: validate concrete object path.
fn path(s: &str) -> Result<OwnedObjectPath, String> {
    OwnedObjectPath::try_from(s).map_err(err)
}
/// `networkmodel.cpp:202`: pass a bus error to the snapshot.
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[cfg(test)]
mod listener_tests {
    use super::*;
    use std::time::Duration;
    use sky_testbus::TestBus;

    #[test]
    fn the_listener_follows_the_names_and_signals_of_network_manager_and_tells_of_its_own_end() {
        // P156 P7-2: the listener ended silently with its stream and knew nothing of the name's owner.
        let daemon = TestBus::start();
        let address = daemon.address().to_string();
        let (tx, rx) = mpsc::channel();
        let listener = std::thread::spawn(move || listen(|| crate::dbus::connect(&address.parse()?), &tx));
        let next = |what: &str| rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| panic!("no event: {what}"));
        next("the session's start");
        let nm = crate::dbus::connect(&daemon.address().parse().unwrap()).unwrap();
        nm.request_name(NM).unwrap();
        next("NetworkManager taking its name");
        nm.emit_signal(None::<&str>, ROOT_PATH, NM_IFACE, "StateChanged", &(70u32,)).unwrap();
        next("a signal of NetworkManager");
        drop(daemon);
        next("the end of the session");
        listener.join().unwrap();
    }

    /// The blocking of a profile's autoconnect is `Update2` with no settings, the flag 0x20 and no arguments, to that profile.
    #[test]
    fn blocking_autoconnect_is_an_update2_with_no_settings() {
        struct Profile(std::sync::Arc<std::sync::Mutex<Vec<(usize, u32, usize)>>>);
        #[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
        impl Profile {
            fn update2(&self, settings: Settings, flags: u32, args: HashMap<String, OwnedValue>) -> HashMap<String, OwnedValue> {
                self.0.lock().unwrap().push((settings.len(), flags, args.len()));
                HashMap::new()
            }
        }
        let daemon = TestBus::start();
        let address: zbus::Address = daemon.address().parse().unwrap();
        let nm = crate::dbus::connect(&address).unwrap();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        nm.object_server().at("/org/freedesktop/NetworkManager/Settings/2", Profile(calls.clone())).unwrap();
        nm.request_name(NM).unwrap();
        let bus = SystemNmBus { connection: crate::dbus::connect_with_timeout(&address, Duration::from_secs(5)).unwrap() };
        bus.action(NmAction::BlockAutoconnect { connection: "/org/freedesktop/NetworkManager/Settings/2".into() }).unwrap();
        assert_eq!(*calls.lock().unwrap(), vec![(0, 0x20, 0)]);
    }

    /// A connection NetworkManager has already ended is deactivated as asked; any other refusal is an error.
    #[test]
    fn deactivating_an_ended_connection_is_not_an_error() {
        #[derive(zbus::DBusError, Debug)]
        #[zbus(prefix = "org.freedesktop.NetworkManager")]
        enum Refusal {
            #[zbus(error)]
            ZBus(zbus::Error),
            ConnectionNotActive(String),
            PermissionDenied(String),
        }
        struct Manager;
        #[zbus::interface(name = "org.freedesktop.NetworkManager")]
        impl Manager {
            fn deactivate_connection(&self, active: OwnedObjectPath) -> Result<(), Refusal> {
                Err(if active.as_str().ends_with("/1") {
                    Refusal::ConnectionNotActive("The connection was not active.".into())
                } else {
                    Refusal::PermissionDenied("Not authorized.".into())
                })
            }
        }
        let daemon = TestBus::start();
        let address: zbus::Address = daemon.address().parse().unwrap();
        let nm = crate::dbus::connect(&address).unwrap();
        nm.object_server().at(ROOT_PATH, Manager).unwrap();
        nm.request_name(NM).unwrap();
        let bus = SystemNmBus { connection: crate::dbus::connect_with_timeout(&address, Duration::from_secs(5)).unwrap() };
        let deactivate = |active: &str| bus.action(NmAction::Deactivate { active: active.into() });
        assert_eq!(deactivate("/org/freedesktop/NetworkManager/ActiveConnection/1"), Ok(String::new()));
        assert!(deactivate("/org/freedesktop/NetworkManager/ActiveConnection/2").is_err());
    }

    /// A5 (review 19.11): the model dropped its receiver - the worker ends at its next news, quietly, and does not open a new
    /// session (before: an error line, `lost` and a reconnect, as if the bus had gone).
    #[test]
    fn a_dropped_model_ends_the_listener_without_a_new_session() {
        let daemon = TestBus::start();
        let address = daemon.address().to_string();
        let connects = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = connects.clone();
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let listener = std::thread::spawn(move || {
            listen(
                || {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::dbus::connect(&address.parse()?)
                },
                &tx,
            )
        });
        listener.join().unwrap();
        assert_eq!(connects.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::format_bssid;

    use std::collections::HashMap;
    use zbus::zvariant::{OwnedValue, Value};

    #[test]
    fn bssid_bytes_use_uppercase_mac_address() {
        assert_eq!(format_bssid(&[0, 0xab, 0xcd, 0xef, 0x12, 0x34]), "00:AB:CD:EF:12:34");
        assert_eq!(format_bssid(&[0, 1, 2]), "");
    }

    #[test]
    fn hotspot_write_rejects_a_non_not_found_read_error() {
        let dir = crate::scratch::ScratchDir::new("hotspot-read-error");
        assert!(super::SystemNmBus::hotspot_base(&dir).is_err());
        assert_eq!(super::SystemNmBus::hotspot_base(&dir.join("missing")).unwrap(), "");
    }

    #[test]
    fn invalid_or_missing_airplane_adapter_power_is_an_error() {
        assert!(super::adapter_powered(&HashMap::new()).is_err());
        let wrong = HashMap::from([("Powered".into(), OwnedValue::try_from(Value::from("wrong")).unwrap())]);
        assert!(super::adapter_powered(&wrong).is_err());
    }
}
