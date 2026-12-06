use super::*;
use std::sync::{Arc, Condvar, Mutex};

/// One GetSecrets answer of the fake: (name, key) pairs, or the bus error.
type FakeSecrets = Result<Vec<(&'static str, &'static str)>, String>;

struct Fake {
    reads: std::sync::atomic::AtomicUsize,
    data: Mutex<NmData>,
    actions: Mutex<Vec<NmAction>>,
    event: Mutex<Option<mpsc::Sender<NmEvent>>>,
    /// the event of the worker's subscription: `subscribe` (on the worker's listener thread) stored its sender in `event`
    subscribed: Condvar,
    gate: (Mutex<bool>, Condvar),
    block_first: bool,
    /// the scan requests that reached the fake, and the event of each one
    scans_seen: (Mutex<usize>, Condvar),
    /// when set, a scan request is answered only after `release_scans`
    hold_scans: bool,
    scans_released: (Mutex<bool>, Condvar),
    /// `last_scan_ms` of the first device in every answer `read` gave, and the event of each answer
    reads_seen: (Mutex<Vec<i64>>, Condvar),
    /// GetSecrets answers by profile path (absent: "no such setting", as NetworkManager says for an open profile), and the
    /// profiles it was asked for
    secrets: Mutex<HashMap<String, FakeSecrets>>,
    secrets_asked: Mutex<Vec<String>>,
    rekey_error: Option<String>,
}

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: fake bus, never live NM.
impl Fake {
    /// `networkmodel.cpp:202-228`: seed the fake read-only model.
    fn new(data: NmData) -> Self {
        Self {
            reads: std::sync::atomic::AtomicUsize::new(0),
            data: Mutex::new(data),
            actions: Mutex::new(Vec::new()),
            event: Mutex::new(None),
            subscribed: Condvar::new(),
            gate: (Mutex::new(false), Condvar::new()),
            block_first: false,
            scans_seen: (Mutex::new(0), Condvar::new()),
            hold_scans: false,
            scans_released: (Mutex::new(false), Condvar::new()),
            reads_seen: (Mutex::new(Vec::new()), Condvar::new()),
            secrets: Mutex::new(HashMap::new()),
            secrets_asked: Mutex::new(Vec::new()),
            rekey_error: None,
        }
    }
    /// `handler.cpp:207`: hold the first fake reply until the next choice arrives.
    fn blocked(data: NmData) -> Self {
        Self {
            block_first: true,
            ..Self::new(data)
        }
    }
    /// `handler.cpp:207-751`: inspect only fake actions.
    fn actions(&self) -> Vec<NmAction> {
        // the open menu scans on its own; the scans are counted apart from what a test asked for
        self.actions.lock().unwrap().iter().filter(|a| !matches!(a, NmAction::RequestScan { .. })).cloned().collect()
    }
    fn scans(&self) -> usize {
        self.actions.lock().unwrap().iter().filter(|a| matches!(a, NmAction::RequestScan { .. })).count()
    }
    /// `networkmodel.cpp:228-345`: emit a fake NM change signal. A signal reaches only a subscription, and the worker subscribes
    /// on a listener thread of its own that runs beside its first read and scan request (under load it can start after both): the
    /// signal waits for the subscription, the worker's own event; the bound only turns a missing subscription into a failure.
    fn change(&self, data: NmData) {
        *self.data.lock().unwrap() = data;
        let event = self.event.lock().unwrap();
        let (event, _) = self.subscribed.wait_timeout_while(event, Duration::from_secs(10), |event| event.is_none()).unwrap();
        event.as_ref().expect("the worker never subscribed").send(NmEvent::Changed).unwrap();
    }
    fn state(&self, data: NmData, new: u32, old: u32, reason: u32) {
        *self.data.lock().unwrap() = data;
        let event = self.event.lock().unwrap();
        let (event, _) = self.subscribed.wait_timeout_while(event, Duration::from_secs(10), |event| event.is_none()).unwrap();
        event.as_ref().unwrap().send(NmEvent::DeviceState { device: "/D/1".into(), new, old, reason }).unwrap();
    }
    /// NM emits FAILED with the cause, then DISCONNECTED with reason NONE before a full read completes.
    fn fail(&self, mut data: NmData, reason: u32) {
        data.devices[0].state = 30;
        data.devices[0].reason = 0;
        data.profiles.retain(|p| p.path != "/C/trial");
        data.devices[0].available_connections.retain(|p| p != "/C/trial");
        data.actives.retain(|a| a.connection_path != "/C/trial");
        *self.data.lock().unwrap() = data;
        let event = self.event.lock().unwrap();
        let (event, _) = self.subscribed.wait_timeout_while(event, Duration::from_secs(10), |event| event.is_none()).unwrap();
        let tx = event.as_ref().unwrap();
        tx.send(NmEvent::DeviceState { device: "/D/1".into(), new: 120, old: 50, reason }).unwrap();
        tx.send(NmEvent::DeviceState { device: "/D/1".into(), new: 30, old: 120, reason: 0 }).unwrap();
    }
    /// Block until `n` scan requests reached the fake (the request is sent by a thread of its own, after the snapshot that
    /// says "scanning"); the bound only turns a missing request into a failure.
    fn wait_scans(&self, n: usize) -> usize {
        let seen = self.scans_seen.0.lock().unwrap();
        *self.scans_seen.1.wait_timeout_while(seen, Duration::from_secs(10), |seen| *seen < n).unwrap().0
    }
    /// Block until a `read` answered with the first device's `last_scan_ms` equal to `age`.
    fn wait_read_with_scan_age(&self, age: i64) {
        let seen = self.reads_seen.0.lock().unwrap();
        let (seen, _) = self.reads_seen.1.wait_timeout_while(seen, Duration::from_secs(10), |seen| !seen.contains(&age)).unwrap();
        assert!(seen.contains(&age), "no read answered with last_scan_ms {age}: {seen:?}");
    }
    fn release_scans(&self) {
        *self.scans_released.0.lock().unwrap() = true;
        self.scans_released.1.notify_all();
    }
    /// `handler.cpp:207`: release the delayed fake reply.
    fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: fake transport.
impl NmBus for Fake {
    /// `networkmodel.cpp:202-228`: clone fake state.
    fn read(&self) -> Result<NmData, String> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let data = self.data.lock().unwrap().clone();
        self.reads_seen.0.lock().unwrap().push(data.devices.first().map_or(-1, |d| d.last_scan_ms));
        self.reads_seen.1.notify_all();
        Ok(data)
    }
    /// `handler.cpp:207-751`: record a fake action.
    fn action(&self, action: NmAction) -> Result<String, String> {
        let rekey = matches!(action, NmAction::Rekey { .. });
        let mut actions = self.actions.lock().unwrap();
        let scan = matches!(action, NmAction::RequestScan { .. });
        actions.push(action);
        let first = !scan && actions.iter().filter(|a| !matches!(a, NmAction::RequestScan { .. })).count() == 1;
        drop(actions);
        if scan {
            *self.scans_seen.0.lock().unwrap() += 1;
            self.scans_seen.1.notify_all();
            let mut released = self.scans_released.0.lock().unwrap();
            while self.hold_scans && !*released {
                released = self.scans_released.1.wait(released).unwrap();
            }
        }
        if self.block_first && first {
            let mut ready = self.gate.0.lock().unwrap();
            while !*ready {
                ready = self.gate.1.wait(ready).unwrap();
            }
            return Err("old reply".into());
        }
        if rekey && let Some(error) = &self.rekey_error {
            return Err(error.clone());
        }
        Ok(String::from("/A/new"))
    }
    /// `networkmodel.cpp:228-345`: register fake event delivery.
    fn subscribe(&self, tx: mpsc::Sender<NmEvent>) -> Result<(), String> {
        *self.event.lock().unwrap() = Some(tx);
        self.subscribed.notify_all();
        // as the system bus adapter: the call lasts as long as the listening does (it does not return while the bus lives)
        loop {
            std::thread::park();
        }
    }
    fn activating(&self, device: &str) -> Result<Option<(String, String)>, String> {
        Ok(self.data.lock().unwrap().actives.iter().find(|a| a.device_path == device && a.state == 1).map(|a| (a.path.clone(), a.connection_path.clone())))
    }
    fn security_secrets(&self, connection: &str) -> Result<HashMap<String, OwnedValue>, String> {
        self.secrets_asked.lock().unwrap().push(connection.to_string());
        let answer = self.secrets.lock().unwrap().get(connection).cloned();
        answer
            .unwrap_or_else(|| Err("Connection didn't have requested setting '802-11-wireless-security'.".into()))
            .map(|keys| keys.into_iter().map(|(name, key)| (name.to_string(), value(key.to_string()))).collect())
    }
}

/// `networkmodel.cpp:544-639`: small three-AP fixture.
fn fixture() -> NmData {
    NmData {
        wireless_enabled: true,
        hardware_enabled: true,
        devices: vec![NmDevice {
            path: "/D/1".into(),
            state: 100,
            last_scan_ms: -1,
            available_connections: vec!["/C/1".into(), "/C/2".into()],
            aps: vec![
                NmAp {
                    path: "/AP/1".into(),
                    ssid: b"Alpha".to_vec(),
                    signal: 80,
                    rsn_flags: 0x100,
                    ..NmAp::default()
                },
                NmAp {
                    path: "/AP/2".into(),
                    ssid: b"Beta".to_vec(),
                    signal: 95,
                    rsn_flags: 0x100,
                    ..NmAp::default()
                },
                NmAp {
                    path: "/AP/3".into(),
                    ssid: b"Cafe".to_vec(),
                    signal: 99,
                    ..NmAp::default()
                },
            ],
            ..NmDevice::default()
        }],
        profiles: vec![
            NmProfile {
                path: "/C/1".into(),
                uuid: "u1".into(),
                id: "Alpha".into(),
                ssid: b"Alpha".to_vec(),
                timestamp: 5,
                security: SecurityType::WpaPsk,
                ..NmProfile::default()
            },
            NmProfile {
                path: "/C/2".into(),
                uuid: "u2".into(),
                id: "Beta".into(),
                ssid: b"Beta".to_vec(),
                timestamp: 10,
                security: SecurityType::WpaPsk,
                ..NmProfile::default()
            },
        ],
        actives: vec![],
        version: "1.58.1".into(),
        ..NmData::default()
    }
}

/// `networkmodel.cpp:31-108`: wait for worker publication.
fn wait_for(handle: &WifiHandle, predicate: impl Fn(&WifiSnapshot) -> bool) -> WifiSnapshot {
    for _ in 0..100 {
        let s = handle.snapshot();
        if predicate(&s) {
            return s;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "worker did not publish expected snapshot: {:?}",
        handle.snapshot()
    )
}
/// `handler.cpp:207-751`: wait for fake action dispatch.
fn wait_actions(fake: &Fake, count: usize) -> Vec<NmAction> {
    for _ in 0..100 {
        let a = fake.actions();
        if a.len() >= count {
            return a;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("action count was {}", fake.actions().len())
}

/// `appletproxymodel.cpp:27-124`: active, saved, timestamp, signal, filter.
#[test]
fn sort_filter_order() {
    let mut raw = fixture();
    raw.actives.push(NmActive {
        connection_path: "/C/1".into(),
        device_path: "/D/1".into(),
        state: 2,
        ..NmActive::default()
    });
    let rows = build_rows(&raw, "", &HashMap::new(), &HashSet::new());
    assert_eq!(
        rows.iter().map(|r| r.ssid.as_str()).collect::<Vec<_>>(),
        ["Alpha", "Beta", "Cafe"]
    );
    assert_eq!(
        build_rows(&raw, "bEt", &HashMap::new(), &HashSet::new())[0].ssid,
        "Beta"
    );
}

/// `networkmodel.cpp:474-543`, `networkmodelitem.cpp:410`: profile ID and SSID remain distinct.
#[test]
fn profile_name_is_not_ssid() {
    let mut raw = fixture();
    raw.profiles[0].id = "My saved profile".into();
    let row = build_rows(&raw, "", &HashMap::new(), &HashSet::new())
        .into_iter()
        .find(|r| r.key.connection_path == "/C/1")
        .unwrap();
    assert_eq!(row.name, "My saved profile");
    assert_eq!(row.ssid, "Alpha");
}

/// `handler.cpp:207`: ActivateConnection receives C,D,AP.
#[test]
fn activate_exact_objects() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    let row = wait_for(&handle, |s| s.rows.len() == 3).rows.remove(0);
    handle.command(WifiCommand::Activate { key: row.key });
    assert!(
        matches!(&wait_actions(&fake, 1)[0], NmAction::Activate { connection, device, ap }
        if connection == "/C/2" && device == "/D/1" && ap == "/AP/2")
    );
}

/// `handler.cpp:293-371,459`: PSK settings and exact D,AP.
#[test]
fn new_psk_settings() {
    let mut data = fixture();
    data.devices[0].aps[2].rsn_flags = 0x100;
    let fake = Arc::new(Fake::new(data));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    let row = wait_for(&handle, |s| s.rows.len() == 3)
        .rows
        .into_iter()
        .find(|r| r.ssid == "Cafe")
        .unwrap();
    handle.command(WifiCommand::AddAndActivate {
        key: row.key,
        psk: "password123".into(),
    });
    let actions = wait_actions(&fake, 1);
    let NmAction::AddAndActivate {
        settings,
        device,
        ap,
    } = &actions[0]
    else {
        panic!("wrong action")
    };
    assert_eq!((device.as_str(), ap.as_str()), ("/D/1", "/AP/3"));
    let c = settings.get("connection").unwrap();
    assert_eq!(setting(c, "id"), "Cafe");
    assert_eq!(setting(c, "type"), "802-11-wireless");
    assert!(bool::try_from(c["autoconnect"].try_clone().unwrap()).unwrap());
    assert_eq!(setting(c, "uuid").len(), 36);
    assert_eq!(
        Vec::<u8>::try_from(settings["802-11-wireless"]["ssid"].try_clone().unwrap()).unwrap(),
        b"Cafe"
    );
    assert_eq!(
        setting(
            settings.get("802-11-wireless-security").unwrap(),
            "key-mgmt"
        ),
        "wpa-psk"
    );
    assert_eq!(
        setting(settings.get("802-11-wireless-security").unwrap(), "psk"),
        "password123"
    );
    assert!(
        settings
            .get("802-11-wireless")
            .unwrap()
            .contains_key("ssid")
    );
}

#[test]
fn rekey_saved_sae_updates_the_psk_and_starts_the_profile() {
    let mut data = fixture();
    data.profiles[0].security = SecurityType::Sae;
    data.devices[0].aps[0].rsn_flags = 0x400;
    let fake = Arc::new(Fake::new(data));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    let row = wait_for(&handle, |s| s.rows.iter().any(|r| r.key.connection_path == "/C/1"))
        .rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
    handle.command(WifiCommand::Rekey { key: row.key, psk: "correct-key-123".into() });
    let actions = wait_actions(&fake, 1);
    assert!(matches!(&actions[..], [NmAction::Rekey { connection, device, psk }]
        if connection == "/C/1" && device == "/D/1" && psk == "correct-key-123"));

    // The live action reads this saved setting, updates the named secret and then activates the profile.
    let mut settings = Settings::from([("802-11-wireless-security".into(), HashMap::from([
        ("key-mgmt".into(), value("sae".to_string())),
        ("psk-flags".into(), value(0u32)),
    ]))]);
    live::rekey_settings(&mut settings, "correct-key-123").unwrap();
    let security = &settings["802-11-wireless-security"];
    assert_eq!(setting(security, "psk"), "correct-key-123");
    assert_eq!(setting(security, "key-mgmt"), "sae");
    assert_eq!(u32::try_from(security["psk-flags"].try_clone().unwrap()).unwrap(), 0);
}

#[test]
fn rekey_update_failure_ends_as_row_failure() {
    let fake = Arc::new(Fake { rekey_error: Some("Update2: permission denied".into()), ..Fake::new(fixture()) });
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    let row = wait_for(&handle, |s| s.rows.iter().any(|r| r.key.connection_path == "/C/1"))
        .rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
    handle.command(WifiCommand::Rekey { key: row.key, psk: "correct-key-123".into() });
    wait_actions(&fake, 1);
    let failed = wait_for(&handle, |s| s.rows.iter().any(|r| r.key.connection_path == "/C/1" && matches!(r.state, WifiState::Failed(_))));
    assert_eq!(alpha(&failed).unwrap().state, WifiState::Failed("Update2: permission denied".into()));
}
/// `handler.cpp:293-371`: decode string D-Bus setting.
fn setting(map: &HashMap<String, OwnedValue>, key: &str) -> String {
    String::try_from(map[key].try_clone().unwrap()).unwrap()
}

/// `handler.cpp:479-512`: Wi-Fi Deactivate calls Device.Disconnect.
#[test]
fn deactivate_device() {
    let mut raw = fixture();
    raw.actives.push(NmActive {
        connection_path: "/C/1".into(),
        device_path: "/D/1".into(),
        state: 2,
        ..NmActive::default()
    });
    let fake = Arc::new(Fake::new(raw));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    let row = wait_for(&handle, |s| s.rows.iter().any(|r| r.is_active))
        .rows
        .remove(0);
    handle.command(WifiCommand::Deactivate { key: row.key });
    assert!(
        matches!(&wait_actions(&fake, 1)[0], NmAction::Disconnect { device } if device == "/D/1")
    );
}

/// `handler.cpp:207`, `networkmodel.cpp:785`: stale first reply is ignored.
#[test]
fn second_activate_wins() {
    let fake = Arc::new(Fake::blocked(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    let rows = wait_for(&handle, |s| s.rows.len() == 3).rows;
    handle.command(WifiCommand::Activate {
        key: rows[0].key.clone(),
    });
    wait_actions(&fake, 1);
    handle.command(WifiCommand::Activate {
        key: rows[1].key.clone(),
    });
    wait_actions(&fake, 2);
    fake.release();
    std::thread::sleep(Duration::from_millis(50));
    let s = handle.snapshot();
    assert_ne!(
        s.rows
            .iter()
            .find(|r| r.key == rows[0].key)
            .unwrap()
            .last_error
            .as_deref(),
        Some("old reply")
    );
}

/// `networkmodel.cpp:1177-1202`: removed AP vanishes while visible.
#[test]
fn ap_removed_visible() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.set_visible(true);
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    let s = wait_for(&handle, |s| s.rows.len() == 2);
    assert!(!s.rows.iter().any(|r| r.ssid == "Cafe"));
}

/// `handler.cpp:600-607`: radio toggle maps to WirelessEnabled.
#[test]
fn wireless_off() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.command(WifiCommand::SetWireless(false));
    assert!(matches!(
        wait_actions(&fake, 1)[0],
        NmAction::SetWireless(false)
    ));
    let mut raw = fixture();
    raw.wireless_enabled = false;
    raw.devices.clear();
    fake.change(raw);
    let s = wait_for(&handle, |s| !s.wireless_enabled);
    assert!(s.rows.is_empty());
}

/// Editing keeps the live picture moving even while the scan cadence is held.
#[test]
fn editing_keeps_updates() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.set_editing(true);
    handle.set_visible(true);
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    wait_for(&handle, |s| s.rows.len() == 2);
    assert_eq!(fake.scans(), 0, "no scan while a key is typed");
    handle.set_editing(false);
}

/// `networkmodel.cpp:202`: explicit read-only live diagnostic.
#[test]
#[ignore = "read-only live system bus check"]
fn live_snapshot_read_only() {
    match SystemNmBus::read_once() {
        Ok(s) => {
            println!(
                "wireless={} hardware={} rows={}",
                s.wireless_enabled,
                s.hardware_enabled,
                s.rows.len()
            );
            println!("airplane={:?} hotspot={:?}", s.airplane, s.hotspot.as_ref().map(|h| (h.active, h.sensitive, h.client, &h.name, h.password.len())));
            for row in s.rows.iter().take(5) {
                println!("{} {}% {:?}", row.ssid, row.signal, row.state);
            }
        }
        Err(e) => println!("live snapshot unavailable: {e}"),
    }
}

fn hotspot_fixture() -> NmData {
    let mut raw = fixture();
    raw.devices[0].wifi_capabilities = 0x40;
    raw.hotspot_config = HotspotConfig { name: "spectre-hotspot".into(), password: "0123456789ABCDEF0123456789".into(), connection_path: String::new() };
    raw
}

/// `read_plasma_hotspot_config` / `write_plasma_hotspot_config`: our keys only, the rest of Plasma's file verbatim.
#[test]
fn hotspot_config_is_read_and_updated_in_place() {
    let text = "[Other]\nHotspotName=not-this\n\n[General]\nHotspotName=spectre-hotspot\nUnrelated=1\n\n[Tail]\nX=2\n";
    let config = hotspot::parse_config(text, "fanatic");
    assert_eq!((config.name.as_str(), config.password.as_str()), ("spectre-hotspot", ""));
    assert_eq!(hotspot::parse_config("", "fanatic").name, "fanatic-hotspot");
    let out = hotspot::update_config(text, &[("HotspotPassword".into(), "ABC".into()), ("HotspotName".into(), "new".into()), ("Foreign".into(), "no".into())]);
    assert_eq!(out, "[Other]\nHotspotName=not-this\n\n[General]\nHotspotName=new\nUnrelated=1\n\nHotspotPassword=ABC\n[Tail]\nX=2\n");
    assert_eq!(hotspot::update_config("[A]\nk=v", &[("HotspotConnectionPath".into(), "/x".into())]), "[A]\nk=v\n[General]\nHotspotConnectionPath=/x\n");
    assert_eq!(hotspot::new_password().unwrap().len(), 26);
}

/// `hotspot_row`: shown for an AP-capable device, usable with the radio on, and it says when it would drop the current network.
#[test]
fn hotspot_row_follows_the_device_and_the_radio() {
    assert_eq!(hotspot::row(&fixture()), None, "no AP-capable device: no row");
    let raw = hotspot_fixture();
    let row = hotspot::row(&raw).unwrap();
    assert!(row.sensitive && row.client && !row.active, "{row:?}");
    let mut off = hotspot_fixture();
    off.wireless_enabled = false;
    assert!(!hotspot::row(&off).unwrap().sensitive);
    let mut running = hotspot_fixture();
    running.wireless_enabled = false;
    running.profiles.push(NmProfile { path: "/C/hot".into(), uuid: "h".into(), id: "spectre-hotspot".into(), mode: "ap".into(), ..NmProfile::default() });
    running.actives.push(NmActive { path: "/A/hot".into(), connection_path: "/C/hot".into(), device_path: "/D/1".into(), state: 2, id: "spectre-hotspot".into(), kind: "802-11-wireless".into(), ..NmActive::default() });
    let row = hotspot::row(&running).unwrap();
    assert!(row.active && row.sensitive && !row.client, "a running hotspot can always be switched off: {row:?}");
    // the hotspot's own profile is not a network of the list
    running.devices[0].available_connections.push("/C/hot".into());
    assert!(!build_rows(&running, "", &HashMap::new(), &HashSet::new()).iter().any(|r| r.name == "spectre-hotspot"));
}

/// `nm_hotspot_set`: the saved hotspot is activated on the device, a first one is created volatile; the answer's path goes to
/// Plasma's file; off deactivates the running one and empties the path.
#[test]
fn hotspot_switch_uses_plasmas_lifecycle() {
    let fake = Arc::new(Fake::new(hotspot_fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    wait_for(&handle, |s| s.hotspot.is_some());
    handle.command(WifiCommand::SetHotspot(true));
    let actions = wait_actions(&fake, 2);
    assert!(matches!(&actions[0], NmAction::AddAndActivateVolatile { settings, device } if device == "/D/1" && setting(&settings["802-11-wireless"], "mode") == "ap" && setting(&settings["ipv4"], "method") == "shared" && setting(&settings["802-11-wireless-security"], "psk") == "0123456789ABCDEF0123456789"), "{:?}", actions[0]);
    assert!(matches!(&actions[1], NmAction::WriteHotspotConfig { changes } if changes == &[("HotspotConnectionPath".to_string(), "/A/new".to_string())]), "{:?}", actions[1]);

    let mut saved = hotspot_fixture();
    saved.hotspot_config.password.clear();
    saved.profiles.push(NmProfile { path: "/C/hot".into(), uuid: "h".into(), id: "spectre-hotspot".into(), mode: "ap".into(), ..NmProfile::default() });
    let steps = hotspot::plan(&saved, true, || Ok("FRESH".into())).unwrap();
    assert!(matches!(&steps[0], hotspot::Step::KeepPassword(p) if p == "FRESH"), "a first use keeps a generated password");
    assert!(matches!(&steps[1], hotspot::Step::Start(NmAction::Activate { connection, device, ap }) if connection == "/C/hot" && device == "/D/1" && ap == "/"));

    saved.actives.push(NmActive { path: "/A/hot".into(), connection_path: "/C/hot".into(), device_path: "/D/1".into(), state: 2, id: "spectre-hotspot".into(), kind: "802-11-wireless".into(), ..NmActive::default() });
    assert!(hotspot::plan(&saved, true, || Err("unused".into())).unwrap().is_empty(), "already running");
    assert!(matches!(&hotspot::plan(&saved, false, || Err("unused".into())).unwrap()[..], [hotspot::Step::Stop(p)] if p == "/A/hot"));
    assert!(hotspot::plan(&fixture(), true, || Ok("x".into())).is_err(), "no AP-capable device");
}

/// `build_airplane_commands` / `parse_airplane_state`: on = every radio and Bluetooth off; off = Wi-Fi on and Bluetooth back
/// only if it was on; the state is "Wi-Fi off and Bluetooth off".
#[test]
fn airplane_mode_switches_radios_and_remembers_bluetooth() {
    let mut raw = fixture();
    raw.bluetooth_powered = Some(true);
    let fake = Arc::new(Fake::new(raw.clone()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    assert_eq!(wait_for(&handle, |s| s.rows.len() == 3).airplane, Some(false));
    handle.command(WifiCommand::SetAirplane(true));
    let actions = wait_actions(&fake, 3);
    assert!(matches!(actions[..3], [NmAction::SetWireless(false), NmAction::SetWwan(false), NmAction::SetBluetooth(false)]), "{actions:?}");
    raw.wireless_enabled = false;
    raw.bluetooth_powered = Some(false);
    raw.devices.clear();
    fake.change(raw.clone());
    wait_for(&handle, |s| s.airplane == Some(true));
    handle.command(WifiCommand::SetAirplane(false));
    let actions = wait_actions(&fake, 5);
    assert!(matches!(actions[3..5], [NmAction::SetWireless(true), NmAction::SetBluetooth(true)]), "{actions:?}");
    // Wi-Fi off alone is not airplane mode
    raw.bluetooth_powered = Some(true);
    fake.change(raw);
    wait_for(&handle, |s| s.airplane == Some(false) && !s.wireless_enabled);
}

/// The failed signal carries the reason even though the next disconnected signal resets it.
#[test]
fn a_failed_activation_keeps_its_reason_on_the_row() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    wait_for(&handle, |s| s.rows.len() == 3);
    let mut trying = fixture();
    trying.devices[0].state = 50;
    trying.actives.push(NmActive { path: "/A/1".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    fake.state(trying, 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    let failed = fixture();
    fake.fail(failed.clone(), 7);
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(s.rows.iter().find(|r| r.name == "Alpha").unwrap().state, WifiState::Failed("status:auth".into()));
    // more signals with the device long back to idle: the row still says why
    fake.change(failed);
    std::thread::sleep(Duration::from_millis(50));
    assert!(handle.snapshot().rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    handle.set_visible(false);
    handle.set_visible(true);
    wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
}

/// A closed menu does not read NetworkManager on its signals; opening it reads once.
#[test]
fn a_closed_menu_does_not_read_network_manager() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    wait_for(&handle, |s| s.rows.len() == 3);
    let reads = || fake.reads.load(std::sync::atomic::Ordering::SeqCst);
    let at_start = reads();
    for _ in 0..20 {
        fake.change(fixture());
    }
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(reads(), at_start, "signals while closed are only remembered");
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    handle.set_visible(true);
    wait_for(&handle, |s| s.rows.len() == 2);
    assert!(reads() <= at_start + 2, "one read answers what changed while closed (and the scan's answer at most one more): {}", reads() - at_start);
}

/// "Scanning" lasts from the request until the device reports a scan newer than the request.
#[test]
fn scanning_lasts_until_the_device_reports_a_newer_scan() {
    let mut raw = fixture();
    raw.devices[0].last_scan_ms = 60_000;
    let fake = Arc::new(Fake::new(raw.clone()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    wait_for(&handle, |s| s.scanning);
    assert_eq!(fake.wait_scans(1), 1);
    fake.change(raw.clone());
    std::thread::sleep(Duration::from_millis(50));
    assert!(handle.snapshot().scanning, "the old scan's age says nothing new");
    raw.devices[0].last_scan_ms = 0;
    fake.change(raw);
    wait_for(&handle, |s| !s.scanning);
}

/// The answer to the scan request arrives after NetworkManager already reported the newer scan (the order is fixed here: the
/// request is held until the worker has read the new `LastScan`): the scan is over all the same.
#[test]
fn a_scan_answered_after_the_newer_scan_was_read_is_over() {
    let mut raw = fixture();
    raw.devices[0].last_scan_ms = 60_000;
    let fake = Arc::new(Fake { hold_scans: true, ..Fake::new(raw.clone()) });
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    assert_eq!(fake.wait_scans(1), 1);
    raw.devices[0].last_scan_ms = 0;
    fake.change(raw);
    fake.wait_read_with_scan_age(0);
    fake.release_scans();
    wait_for(&handle, |s| !s.scanning);
}

/// The fixture with "Alpha" connected; its profile keeps a WPA key unless `secret_key` is changed.
fn connected_alpha() -> NmData {
    let mut data = fixture();
    data.profiles[0].secret_key = Some("psk".into());
    data.actives.push(NmActive { path: "/A/1".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: 2, ..NmActive::default() });
    data
}

fn alpha(snapshot: &WifiSnapshot) -> Option<&WifiRow> {
    snapshot.rows.iter().find(|r| r.key.connection_path == "/C/1")
}

/// `handler.cpp:223-268,1030-1059`: the key of the network in use is asked for only while its details are shown, reaches the
/// row, and is forgotten when the details close; its `Debug` never shows it.
#[test]
fn the_saved_key_is_shown_only_while_the_details_are_open() {
    let fake = Arc::new(Fake::new(connected_alpha()));
    fake.secrets.lock().unwrap().insert("/C/1".into(), Ok(vec![("psk", "test-password-123")]));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    let row = wait_for(&handle, |s| alpha(s).is_some_and(|r| r.is_active)).rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
    // the line is expected before anything is asked: the block does not grow when the key arrives
    assert_eq!(row.saved_key, SavedKey::Expected);
    assert!(fake.secrets_asked.lock().unwrap().is_empty(), "asked before the details were shown");
    handle.command(WifiCommand::ShowSavedKey(Some(row.key.clone())));
    let shown = wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::Known("test-password-123".into())));
    assert!(!format!("{shown:?}").contains("test-password-123"), "the key is in the Debug text");
    assert_eq!(*fake.secrets_asked.lock().unwrap(), ["/C/1"]);
    handle.command(WifiCommand::ShowSavedKey(None));
    wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::Expected));
    // shown again: asked again; the menu closed: forgotten
    handle.command(WifiCommand::ShowSavedKey(Some(row.key.clone())));
    wait_for(&handle, |s| alpha(s).is_some_and(|r| matches!(r.saved_key, SavedKey::Known(_))));
    handle.set_visible(false);
    wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::Expected));
    assert_eq!(fake.secrets_asked.lock().unwrap().len(), 2);
}

/// An open network's profile keeps no key: no line, and NetworkManager is not asked.
#[test]
fn an_open_network_has_no_key_line() {
    let mut data = connected_alpha();
    data.profiles[0].secret_key = None;
    data.profiles[0].security = SecurityType::Open;
    let fake = Arc::new(Fake::new(data));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_visible(true);
    let row = wait_for(&handle, |s| alpha(s).is_some_and(|r| r.is_active)).rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
    assert_eq!(row.saved_key, SavedKey::None);
    handle.command(WifiCommand::ShowSavedKey(Some(row.key)));
    handle.command(WifiCommand::RequestScan);
    wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::None));
    std::thread::sleep(Duration::from_millis(100));
    assert!(fake.secrets_asked.lock().unwrap().is_empty());
}

/// polkit refused (or NetworkManager has no key after all): the line goes, and it is not asked again while shown.
#[test]
fn a_refused_key_removes_the_line() {
    for answer in [Err("org.freedesktop.NetworkManager.PermissionDenied: Not authorized".to_string()), Ok(vec![])] {
        let fake = Arc::new(Fake::new(connected_alpha()));
        fake.secrets.lock().unwrap().insert("/C/1".into(), answer);
        let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
        handle.set_visible(true);
        let row = wait_for(&handle, |s| alpha(s).is_some_and(|r| r.is_active)).rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
        handle.command(WifiCommand::ShowSavedKey(Some(row.key)));
        wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::None));
        fake.change(connected_alpha());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(alpha(&handle.snapshot()).unwrap().saved_key, SavedKey::None);
        assert_eq!(fake.secrets_asked.lock().unwrap().len(), 1);
    }
}

/// `handler.cpp:1039-1053`: which key a profile keeps.
#[test]
fn the_key_name_follows_key_mgmt_and_flags() {
    assert_eq!(secret_key_name("wpa-psk", 0, 0).as_deref(), Some("psk"));
    assert_eq!(secret_key_name("sae", 1, 0).as_deref(), Some("psk"));
    assert_eq!(secret_key_name("none", 0, 2).as_deref(), Some("wep-key2"));
    assert_eq!(secret_key_name("wpa-psk", 4, 0), None);
    assert_eq!(secret_key_name("wpa-eap", 0, 0), None);
    assert_eq!(secret_key_name("owe", 0, 0), None);
}

/// Live, read-only: the connected Wi-Fi profile's key name from GetSettings and whether GetSecrets gives that key; prints only
/// the name and the key's length, never the key (`cargo test -p sky-panel --lib live_saved_key -- --ignored --nocapture`).
#[test]
#[ignore = "reads the live NetworkManager"]
fn live_saved_key() {
    let bus = SystemNmBus::connect().expect("system bus");
    let raw = bus.read().expect("read");
    for active in raw.actives.iter().filter(|a| a.state == 2) {
        let Some(profile) = raw.profiles.iter().find(|p| p.path == active.connection_path) else { continue };
        let answer = profile.secret_key.as_ref().map(|name| bus.security_secrets(&profile.path).map(|s| secret_value(&s, name).map_or(0, |k| k.chars().count())));
        println!("profile={} security={:?} key-name={:?} key-length={:?}", profile.path, profile.security, profile.secret_key, answer);
    }
}
