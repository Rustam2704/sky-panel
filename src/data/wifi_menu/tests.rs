use super::*;
use std::sync::{Arc, Condvar, Mutex};

struct Fake {
    data: Mutex<NmData>,
    actions: Mutex<Vec<NmAction>>,
    event: Mutex<Option<mpsc::Sender<NmEvent>>>,
    gate: (Mutex<bool>, Condvar),
    block_first: bool,
}

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: fake bus, never live NM.
impl Fake {
    /// `networkmodel.cpp:202-228`: seed the fake read-only model.
    fn new(data: NmData) -> Self {
        Self {
            data: Mutex::new(data),
            actions: Mutex::new(Vec::new()),
            event: Mutex::new(None),
            gate: (Mutex::new(false), Condvar::new()),
            block_first: false,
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
        self.actions.lock().unwrap().clone()
    }
    /// `networkmodel.cpp:228-345`: emit a fake NM change signal.
    fn change(&self, data: NmData) {
        *self.data.lock().unwrap() = data;
        if let Some(tx) = self.event.lock().unwrap().as_ref() {
            tx.send(NmEvent::Changed).unwrap();
        }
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
        Ok(self.data.lock().unwrap().clone())
    }
    /// `handler.cpp:207-751`: record a fake action.
    fn action(&self, action: NmAction) -> Result<(), String> {
        let mut actions = self.actions.lock().unwrap();
        actions.push(action);
        let first = actions.len() == 1;
        drop(actions);
        if self.block_first && first {
            let mut ready = self.gate.0.lock().unwrap();
            while !*ready {
                ready = self.gate.1.wait(ready).unwrap();
            }
            return Err("old reply".into());
        }
        Ok(())
    }
    /// `networkmodel.cpp:228-345`: register fake event delivery.
    fn subscribe(&self, tx: mpsc::Sender<NmEvent>) -> Result<(), String> {
        *self.event.lock().unwrap() = Some(tx);
        Ok(())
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

/// `networkmodel.cpp:172-202`, `handler.cpp:686-751`: editing freezes rows and scan cadence.
#[test]
fn editing_defers_updates() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.set_editing(true);
    handle.set_visible(true);
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(handle.snapshot().rows.len(), 3);
    assert!(fake.actions().is_empty());
    handle.set_editing(false);
    wait_for(&handle, |s| s.rows.len() == 2);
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
            for row in s.rows.iter().take(5) {
                println!("{} {}% {:?}", row.ssid, row.signal, row.state);
            }
        }
        Err(e) => println!("live snapshot unavailable: {e}"),
    }
}
