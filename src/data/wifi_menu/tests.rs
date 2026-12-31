use super::*;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

#[test]
fn unsaved_invalid_utf8_ssids_keep_distinct_raw_identities() {
    let mut raw = fixture();
    raw.devices[0].aps = vec![NmAp { path: "/A/1".into(), ssid: vec![0xff], ..NmAp::default() }, NmAp { path: "/A/2".into(), ssid: vec![0xfe], ..NmAp::default() }];
    raw.profiles.clear();
    let rows = build_rows(&raw, "", &HashMap::new(), &HashSet::new());
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, rows[1].name);
    assert_ne!(rows[0].key, rows[1].key);
}

#[test]
fn hotspot_and_key_debug_hide_secret_values() {
    let secret = "unprintable-secret-phrase";
    let config = HotspotConfig { password: secret.into(), ..HotspotConfig::default() };
    let row = HotspotRow { password: secret.into(), ..HotspotRow::default() };
    let action = NmAction::Rekey { connection: "/C/1".into(), device: "/D/1".into(), psk: secret.into() };
    let command = WifiCommand::Rekey { key: WifiRowKey { ap_path: "/A/1".into(), connection_path: "/C/1".into() }, psk: secret.into() };
    let step = hotspot::Step::KeepPassword(secret.into());
    for debug in [format!("{config:?}"), format!("{row:?}"), format!("{action:?}"), format!("{command:?}"), format!("{step:?}")] {
        assert!(!debug.contains(secret), "{debug}");
    }
}

#[test]
fn a_failed_read_keeps_the_rows_under_its_error_and_a_gone_service_has_none() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |snapshot| !snapshot.rows.is_empty());
    *fake.read_error.lock().unwrap() = Some("read failed".into());
    fake.change(fixture());
    let failed = wait_for(&handle, |snapshot| snapshot.error.as_deref() == Some("read failed"));
    assert!(!failed.rows.is_empty());
    *fake.read_error.lock().unwrap() = Some("org.freedesktop.DBus.Error.ServiceUnknown".into());
    fake.change(fixture());
    let gone = wait_for(&handle, |snapshot| snapshot.nm_down);
    assert!(gone.rows.is_empty());
    *fake.read_error.lock().unwrap() = None;
    fake.change(fixture());
    wait_for(&handle, |snapshot| snapshot.error.is_none() && !snapshot.rows.is_empty());
}

#[test]
fn ended_wifi_subscriber_restarts_and_failed_restart_retries_at_next_open() {
    use std::sync::atomic::Ordering;
    let fake = Arc::new(Fake::new(fixture()));
    let published = Arc::new(Published::default());
    let handle = WifiHandle::new(fake.clone(), Box::new(published.wake()));
    handle.set_menu(MenuState::Open);
    published.wait_for(&handle, |snapshot| !snapshot.rows.is_empty());
    let named = |name: &str| {
        let mut data = fixture();
        data.devices[0].aps[2].ssid = name.into();
        data
    };
    let shows = |snapshot: &WifiSnapshot, name: &str| snapshot.error.is_none() && snapshot.rows.iter().any(|row| row.ssid == name);
    // the restart reads by itself: a network stored with no signal shows that this read is published, before the next change
    *fake.data.lock().unwrap() = named("Restarted");
    fake.end_subscription();
    published.wait_for(&handle, |snapshot| shows(snapshot, "Restarted"));
    assert_eq!(fake.wait_subscriptions(2), 2);
    // a network of its own: with the restart's read behind, only the signal of the second subscription brings it
    fake.change(named("Heard"));
    published.wait_for(&handle, |snapshot| shows(snapshot, "Heard"));
    fake.fail_next_subscription.store(true, Ordering::SeqCst);
    fake.end_subscription();
    let failed = published.wait_for(&handle, |snapshot| snapshot.nm_down);
    assert!(failed.rows.is_empty());
    // the opening reads by itself too: again a network stored with no signal first, then one that only the signal brings
    *fake.data.lock().unwrap() = named("Reopened");
    handle.set_menu(MenuState::Closed);
    handle.set_menu(MenuState::Open);
    published.wait_for(&handle, |snapshot| shows(snapshot, "Reopened"));
    assert_eq!(fake.wait_subscriptions(4), 4);
    fake.change(named("Heard again"));
    published.wait_for(&handle, |snapshot| shows(snapshot, "Heard again"));
}

/// The event of the model's snapshots: the model calls its `wake` when a new one is there to be read.
#[derive(Default)]
struct Published {
    count: Mutex<usize>,
    more: Condvar,
}

impl Published {
    fn wake(self: &Arc<Self>) -> impl Fn() + Send + Sync + 'static {
        let published = Arc::clone(self);
        move || {
            *published.count.lock().unwrap() += 1;
            published.more.notify_all();
        }
    }
    /// Wait until the model has woken its owner `n` times; the bound only turns a wake that never comes into a failure.
    fn wait_woken(&self, n: usize) {
        let (count, waited) = self.more.wait_timeout_while(self.count.lock().unwrap(), Duration::from_secs(10), |count| *count < n).unwrap();
        drop(count);
        assert!(!waited.timed_out(), "the model did not wake its owner");
    }
    /// Wait for a snapshot the predicate takes; the bound only turns one that never comes into a failure.
    fn wait_for(&self, handle: &WifiHandle, predicate: impl Fn(&WifiSnapshot) -> bool) -> WifiSnapshot {
        let limit = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            // the count is read before the snapshot: one published after this look has raised it, and the wait ends at once
            let looked = *self.count.lock().unwrap();
            let snapshot = handle.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            let left = limit.saturating_duration_since(std::time::Instant::now());
            let (count, waited) = self.more.wait_timeout_while(self.count.lock().unwrap(), left, |count| *count == looked).unwrap();
            drop(count);
            assert!(!waited.timed_out(), "the snapshot never came: {snapshot:?}");
        }
    }
}

/// The handle of the model with the event of its snapshots.
struct Menu {
    handle: WifiHandle,
    published: Arc<Published>,
}

impl Menu {
    fn new(fake: &Arc<Fake>) -> Menu {
        let published = Arc::new(Published::default());
        Menu { handle: WifiHandle::new(fake.clone(), Box::new(published.wake())), published }
    }
    fn with_timeout(fake: &Arc<Fake>, timeout: Duration) -> Menu {
        let published = Arc::new(Published::default());
        Menu { handle: WifiHandle::new_with_timeout(fake.clone(), Box::new(published.wake()), timeout), published }
    }
}

impl std::ops::Deref for Menu {
    type Target = WifiHandle;
    fn deref(&self) -> &WifiHandle {
        &self.handle
    }
}

/// What the worker has asked the fake to subscribe so far, and the subscription it has now.
#[derive(Default)]
struct Subscriptions {
    /// Every `subscribe`, a refused one too.
    asked: usize,
    /// The subscription that takes signals. It is stored together with its number, and it is gone the moment a test ends it: the
    /// next signal waits for the next subscription.
    live: Option<Live>,
}

struct Live {
    event: mpsc::Sender<NmEvent>,
    end: mpsc::Sender<()>,
}

/// Says by its drop that a thread has ended: the fake leaves one in [`THREAD_END`] of the thread it is about to kill.
struct ThreadEnd(Arc<(Mutex<bool>, Condvar)>);

impl Drop for ThreadEnd {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }
}

thread_local! {
    /// The destructor of a thread's value runs when the thread exits: after the thread's closure, and with it the receiver of the
    /// job queue, has been dropped by the unwinding.
    static THREAD_END: std::cell::RefCell<Option<ThreadEnd>> = const { std::cell::RefCell::new(None) };
}

/// One GetSecrets answer of the fake: (name, key) pairs, or the bus error.
type FakeSecrets = Result<Vec<(&'static str, &'static str)>, String>;

struct Fake {
    reads: std::sync::atomic::AtomicUsize,
    read_error: Mutex<Option<String>>,
    subscriptions: Mutex<Subscriptions>,
    /// the event of every change of `subscriptions`, which `subscribe` makes on the worker's listener thread
    subscribed: Condvar,
    fail_next_subscription: std::sync::atomic::AtomicBool,
    data: Mutex<NmData>,
    actions: Mutex<Vec<NmAction>>,
    /// the event of every action that reached the fake
    acted: Condvar,
    gate: (Mutex<bool>, Condvar),
    block_first: bool,
    /// the blocked first action answers with the active connection it started instead of an error
    block_ok: bool,
    /// the first action panics (the executor's thread dies)
    panic_first: bool,
    /// set, and its event sent, when the thread of that panic has ended
    executor_gone: Arc<(Mutex<bool>, Condvar)>,
    /// the scan requests that reached the fake, and the event of each one
    scans_seen: (Mutex<usize>, Condvar),
    /// when set, a scan request is answered only after `release_scans`
    hold_scans: bool,
    /// this many scan requests are refused before one is taken (as for an unavailable device or without permission)
    refuse_scans: usize,
    scans_released: (Mutex<bool>, Condvar),
    /// `last_scan_ms` of the first device in every answer `read` gave, and the event of each answer
    reads_seen: (Mutex<Vec<i64>>, Condvar),
    /// GetSecrets answers by profile path (absent: "no such setting", as NetworkManager says for an open profile), and the
    /// profiles it was asked for
    secrets: Mutex<HashMap<String, FakeSecrets>>,
    secrets_asked: Mutex<Vec<String>>,
    rekey_error: Option<String>,
    /// what saving a trial profile is refused with
    persist_error: Option<String>,
    /// the devices of the worker's questions "which profile is it activating", in their order, and the event of each question
    activating_asked: (Mutex<Vec<String>>, Condvar),
}

/// `networkmodel.cpp:202-345`, `handler.cpp:207-751`: fake bus, never live NM.
impl Fake {
    /// The device of the marker signal ([`Fake::wait_events_handled`]): no data holds it.
    const NO_DEVICE: &str = "/D/none";
    /// `networkmodel.cpp:202-228`: seed the fake read-only model.
    fn new(data: NmData) -> Self {
        Self {
            reads: std::sync::atomic::AtomicUsize::new(0),
            read_error: Mutex::new(None),
            subscriptions: Mutex::new(Subscriptions::default()),
            subscribed: Condvar::new(),
            fail_next_subscription: std::sync::atomic::AtomicBool::new(false),
            data: Mutex::new(data),
            actions: Mutex::new(Vec::new()),
            acted: Condvar::new(),
            gate: (Mutex::new(false), Condvar::new()),
            block_first: false,
            block_ok: false,
            panic_first: false,
            executor_gone: Arc::new((Mutex::new(false), Condvar::new())),
            scans_seen: (Mutex::new(0), Condvar::new()),
            hold_scans: false,
            refuse_scans: 0,
            scans_released: (Mutex::new(false), Condvar::new()),
            reads_seen: (Mutex::new(Vec::new()), Condvar::new()),
            secrets: Mutex::new(HashMap::new()),
            secrets_asked: Mutex::new(Vec::new()),
            rekey_error: None,
            persist_error: None,
            activating_asked: (Mutex::new(Vec::new()), Condvar::new()),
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
    /// Block until the worker's subscriptions are as `enough` says; the bound only turns what never comes into a failure.
    fn wait_subscribed(&self, enough: impl Fn(&Subscriptions) -> bool) -> MutexGuard<'_, Subscriptions> {
        let (subscriptions, waited) = self.subscribed.wait_timeout_while(self.subscriptions.lock().unwrap(), Duration::from_secs(10), |s| !enough(s)).unwrap();
        if waited.timed_out() {
            let asked = subscriptions.asked;
            drop(subscriptions);
            panic!("the worker did not subscribe: {asked} subscriptions so far");
        }
        subscriptions
    }
    /// Wait until the worker has asked for its subscription number `count`, taken or refused; how many it has asked for then.
    fn wait_subscriptions(&self, count: usize) -> usize {
        self.wait_subscribed(|s| s.asked >= count).asked
    }
    /// End the worker's subscription, the one it has or is about to make.
    fn end_subscription(&self) {
        let live = self.wait_subscribed(|s| s.live.is_some()).live.take().unwrap();
        live.end.send(()).unwrap();
    }
    /// The sender of the worker's subscription, the one it has or is about to make.
    fn event(&self) -> mpsc::Sender<NmEvent> {
        self.wait_subscribed(|s| s.live.is_some()).live.as_ref().unwrap().event.clone()
    }
    /// `networkmodel.cpp:228-345`: emit a fake NM change signal. A signal reaches only a subscription, and the worker subscribes
    /// on a listener thread of its own that runs beside its first read and scan request (under load it can start after both): the
    /// signal waits for the subscription, the worker's own event; the bound only turns a missing subscription into a failure.
    fn change(&self, data: NmData) {
        *self.data.lock().unwrap() = data;
        self.event().send(NmEvent::Changed).unwrap();
    }
    fn state(&self, data: NmData, new: u32, old: u32, reason: u32) {
        *self.data.lock().unwrap() = data;
        let event = self.event();
        let asked = self.activating_asked.0.lock().unwrap().iter().filter(|device| *device != Self::NO_DEVICE).count();
        event.send(NmEvent::DeviceState { device: "/D/1".into(), new, old, reason }).unwrap();
        // at prepare the worker asks which profile is activating. NetworkManager holds that answer for the whole activation; the
        // fake's lasts until the test's next step, which therefore waits for the question (a row reads "connecting" before it)
        if new == 40 {
            self.wait_activating_asked(asked + 1);
        }
    }
    /// wpa_supplicant says something about the interface `wlan0`.
    fn wpa(&self, fact: WpaFact) {
        self.event().send(NmEvent::Wpa { ifname: "wlan0".into(), fact }).unwrap();
    }
    /// NM emits FAILED with the cause, then DISCONNECTED with reason NONE before a full read completes.
    fn fail(&self, data: NmData, reason: u32) {
        self.fail_from(data, 50, reason);
    }
    fn fail_from(&self, mut data: NmData, old: u32, reason: u32) {
        data.devices[0].state = 30;
        data.devices[0].reason = 0;
        data.profiles.retain(|p| p.path != "/C/trial");
        data.devices[0].available_connections.retain(|p| p != "/C/trial");
        data.actives.retain(|a| a.connection_path != "/C/trial");
        *self.data.lock().unwrap() = data;
        let tx = self.event();
        tx.send(NmEvent::DeviceState { device: "/D/1".into(), new: 120, old, reason }).unwrap();
        tx.send(NmEvent::DeviceState { device: "/D/1".into(), new: 30, old: 120, reason: 0 }).unwrap();
    }
    /// Block until `n` scan requests reached the fake (the request is sent by a thread of its own, after the snapshot that
    /// says "scanning"); the bound only turns a missing request into a failure.
    fn wait_scans(&self, n: usize) -> usize {
        let seen = self.scans_seen.0.lock().unwrap();
        *self.scans_seen.1.wait_timeout_while(seen, Duration::from_secs(10), |seen| *seen < n).unwrap().0
    }
    /// Block until the worker has asked `n` times which profile a device is activating (it asks when it handles a state event);
    /// the bound only turns a missing question into a failure. The question that a marker signal leaves is not one of them.
    fn wait_activating_asked(&self, n: usize) {
        self.wait_asked_of(n, |device| device != Self::NO_DEVICE);
    }
    /// The same for the questions about the devices `which` picks.
    fn wait_asked_of(&self, n: usize, which: impl Fn(&str) -> bool) {
        let count = |asked: &[String]| asked.iter().filter(|device| which(device)).count();
        let asked = self.activating_asked.0.lock().unwrap();
        let (asked, waited) = self.activating_asked.1.wait_timeout_while(asked, Duration::from_secs(10), |asked| count(asked) < n).unwrap();
        if waited.timed_out() {
            let count = count(&asked);
            drop(asked);
            panic!("the worker asked {count} times, {n} awaited");
        }
    }
    /// Block until the worker has handled every event sent before this call. A signal reaches the worker's queue through a
    /// forwarding thread and a command goes there straight, so a command sent after a signal may be handled before it. The signals
    /// keep their order among themselves: a last one, the prepare of a device that no data holds, is handled after them all and
    /// leaves the question about that device as its trace.
    /// The marker also leaves the device `/D/none` at state 40 in the worker's `device_states` for the rest of the test; the worker
    /// reads that map only by the device of an attempt, and no attempt is ever made on this device.
    fn wait_events_handled(&self) {
        let asked = self.activating_asked.0.lock().unwrap().iter().filter(|device| *device == Self::NO_DEVICE).count();
        self.event().send(NmEvent::DeviceState { device: Self::NO_DEVICE.into(), new: 40, old: 30, reason: 0 }).unwrap();
        self.wait_asked_of(asked + 1, |device| device == Self::NO_DEVICE);
    }
    /// Block until a `read` answered with the first device's `last_scan_ms` equal to `age`.
    fn wait_read_with_scan_age(&self, age: i64) {
        let seen = self.reads_seen.0.lock().unwrap();
        let (seen, _) = self.reads_seen.1.wait_timeout_while(seen, Duration::from_secs(10), |seen| !seen.contains(&age)).unwrap();
        assert!(seen.contains(&age), "no read answered with last_scan_ms {age}: {seen:?}");
    }
    /// Block until the executor's thread has ended after the panic; the bound only turns a hang into a failure.
    fn wait_executor_gone(&self) {
        let gone = self.executor_gone.0.lock().unwrap();
        let (gone, waited) = self.executor_gone.1.wait_timeout_while(gone, Duration::from_secs(10), |gone| !*gone).unwrap();
        drop(gone);
        assert!(!waited.timed_out(), "the executor's thread did not end");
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
        if let Some(error) = self.read_error.lock().unwrap().clone() { return Err(error); }
        let data = self.data.lock().unwrap().clone();
        self.reads_seen.0.lock().unwrap().push(data.devices.first().map_or(-1, |d| d.last_scan_ms));
        self.reads_seen.1.notify_all();
        Ok(data)
    }
    /// `handler.cpp:207-751`: record a fake action.
    fn action(&self, action: NmAction) -> Result<String, String> {
        let rekey = matches!(action, NmAction::Rekey { .. });
        let persist = matches!(action, NmAction::Persist { .. });
        let mut actions = self.actions.lock().unwrap();
        let scan = matches!(action, NmAction::RequestScan { .. });
        actions.push(action);
        let first = !scan && actions.iter().filter(|a| !matches!(a, NmAction::RequestScan { .. })).count() == 1;
        drop(actions);
        self.acted.notify_all();
        if self.panic_first && first {
            THREAD_END.set(Some(ThreadEnd(self.executor_gone.clone())));
            panic!("the fake bus dies in its first call");
        }
        if scan {
            *self.scans_seen.0.lock().unwrap() += 1;
            self.scans_seen.1.notify_all();
            let mut released = self.scans_released.0.lock().unwrap();
            while self.hold_scans && !*released {
                released = self.scans_released.1.wait(released).unwrap();
            }
            if *self.scans_seen.0.lock().unwrap() <= self.refuse_scans { return Err("Scanning not allowed while unavailable".into()); }
        }
        if self.block_first && first {
            let mut ready = self.gate.0.lock().unwrap();
            while !*ready {
                ready = self.gate.1.wait(ready).unwrap();
            }
            return if self.block_ok { Ok(String::from("/A/new")) } else { Err("old reply".into()) };
        }
        if rekey && let Some(error) = &self.rekey_error {
            return Err(error.clone());
        }
        if persist && let Some(error) = &self.persist_error {
            return Err(error.clone());
        }
        Ok(String::from("/A/new"))
    }
    /// `networkmodel.cpp:228-345`: register fake event delivery.
    fn subscribe(&self, tx: mpsc::Sender<NmEvent>) -> Result<(), String> {
        let refused = self.fail_next_subscription.swap(false, std::sync::atomic::Ordering::SeqCst);
        let (end, ended) = mpsc::channel();
        let mut subscriptions = self.subscriptions.lock().unwrap();
        subscriptions.asked += 1;
        if !refused { subscriptions.live = Some(Live { event: tx, end }); }
        drop(subscriptions);
        self.subscribed.notify_all();
        if refused { return Err("subscriber failed".into()); }
        ended.recv().map_err(|error| error.to_string())?;
        Err("subscriber ended".into())
    }
    fn activating(&self, device: &str) -> Result<Option<(String, String)>, String> {
        let answer = self.data.lock().unwrap().actives.iter().find(|a| a.device_path == device && matches!(a.state, 1 | 2)).map(|a| (a.path.clone(), a.connection_path.clone()));
        self.activating_asked.0.lock().unwrap().push(device.to_string());
        self.activating_asked.1.notify_all();
        Ok(answer)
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
/// Wait for a snapshot the predicate takes.
fn wait_for(menu: &Menu, predicate: impl Fn(&WifiSnapshot) -> bool) -> WifiSnapshot {
    menu.published.wait_for(&menu.handle, predicate)
}
/// `handler.cpp:207-751`: wait for fake action dispatch.
fn wait_actions(fake: &Fake, count: usize) -> Vec<NmAction> {
    // the scans are not counted, as in `Fake::actions`
    let asked_for = |actions: &[NmAction]| actions.iter().filter(|a| !matches!(a, NmAction::RequestScan { .. })).count();
    let (actions, waited) = fake.acted.wait_timeout_while(fake.actions.lock().unwrap(), Duration::from_secs(10), |actions| asked_for(actions) < count).unwrap();
    drop(actions);
    if waited.timed_out() {
        panic!("action count was {}", fake.actions().len());
    }
    fake.actions()
}
/// Every message sent to the model before this is handled, and every call it started is answered, except the `held` calls of the test.
fn calls_ended(menu: &Menu, held: usize) {
    menu.settled(held).recv_timeout(Duration::from_secs(10)).expect("the model's calls did not end");
}
/// The same after every signal sent before this: the signals come to the model by another thread than the question, so they go first.
fn settled(fake: &Fake, menu: &Menu) {
    settled_holding(fake, menu, 0);
}
/// [`settled`] while the test keeps `held` calls unanswered.
fn settled_holding(fake: &Fake, menu: &Menu, held: usize) {
    fake.wait_events_handled();
    calls_ended(menu, held);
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
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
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
    let handle = Menu::new(&fake);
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
    let handle = Menu::new(&fake);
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
    let handle = Menu::new(&fake);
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
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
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
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let rows = wait_for(&handle, |s| s.rows.len() == 3).rows;
    handle.command(WifiCommand::Activate {
        key: rows[0].key.clone(),
    });
    wait_actions(&fake, 1);
    handle.command(WifiCommand::Activate {
        key: rows[1].key.clone(),
    });
    // one call at a time reaches NetworkManager: the second waits behind the held first
    fake.release();
    wait_actions(&fake, 2);
    calls_ended(&handle, 0);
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
    let handle = Menu::new(&fake);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.set_menu(MenuState::Open);
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    let s = wait_for(&handle, |s| s.rows.len() == 2);
    assert!(!s.rows.iter().any(|r| r.ssid == "Cafe"));
}

/// A moved switch is what the status line says from the click until NetworkManager answers the call, then the picture speaks.
#[test]
fn a_switch_is_news_until_its_call_is_answered() {
    let fake = Arc::new(Fake::blocked(fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.command(WifiCommand::SetWireless(false));
    let s = wait_for(&handle, |s| s.switching.is_some());
    assert_eq!(s.switching, Some(Switching::Wireless(false)));
    assert_eq!(status_line(&s).0, "net.status.wifi_off");
    fake.release();
    let s = wait_for(&handle, |s| s.switching.is_none());
    assert_eq!(status_line(&s), ("net.status.error", Some("old reply".to_string())), "the call's answer, here a refusal");
    let mut raw = fixture();
    raw.wireless_enabled = false;
    fake.change(raw);
    let s = wait_for(&handle, |s| !s.wireless_enabled);
    assert_eq!(status_line(&s).0, "net.status.error", "a read does not take the refusal away");
    handle.set_menu(MenuState::Closed);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| status_line(s).0 == "net.status.off");
}

/// `handler.cpp:600-607`: radio toggle maps to WirelessEnabled.
#[test]
fn wireless_off() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.command(WifiCommand::SetWireless(false));
    assert!(matches!(
        wait_actions(&fake, 1)[0],
        NmAction::SetWireless(false)
    ));
    calls_ended(&handle, 0);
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
    let handle = Menu::new(&fake);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.set_menu(MenuState::Typing);
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    wait_for(&handle, |s| s.rows.len() == 2);
    assert_eq!(fake.scans(), 0, "no scan while a key is typed");
    handle.set_menu(MenuState::Open);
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

/// The path Plasma's file keeps from an earlier hotspot now belongs to another connection: that one is not the hotspot.
#[test]
fn an_old_hotspot_path_does_not_make_another_connection_the_hotspot() {
    let mut raw = fixture();
    raw.hotspot_config.connection_path = "/A/1".into();
    raw.actives.push(NmActive { path: "/A/1".into(), id: "Wired".into(), kind: "802-3-ethernet".into(), connection_path: "/C/1".into(), device_path: "/D/9".into(), state: 2, ..NmActive::default() });
    assert!(hotspot::active(&raw).is_none());
    raw.actives[0].kind = "802-11-wireless".into();
    assert!(hotspot::active(&raw).is_none(), "a Wi-Fi client is not one either");
    raw.profiles.iter_mut().find(|p| p.path == "/C/1").unwrap().mode = "ap".into();
    assert!(hotspot::active(&raw).is_some());
}

/// `nm_hotspot_set`: the saved hotspot is activated on the device, a first one is created volatile; the answer's path goes to
/// Plasma's file; off deactivates the running one and empties the path.
#[test]
fn hotspot_switch_uses_plasmas_lifecycle() {
    let fake = Arc::new(Fake::new(hotspot_fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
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

/// The hotspot of `hotspot_fixture` as NetworkManager lists it once it was started: its profile and its active connection.
fn with_hotspot(path: &str, state: u32) -> NmData {
    let mut raw = hotspot_fixture();
    raw.profiles.push(NmProfile { path: "/C/hot".into(), uuid: "h".into(), id: "spectre-hotspot".into(), mode: "ap".into(), ..NmProfile::default() });
    raw.actives.push(NmActive { path: path.into(), connection_path: "/C/hot".into(), device_path: "/D/1".into(), state, id: "spectre-hotspot".into(), kind: "802-11-wireless".into(), ..NmActive::default() });
    raw
}

fn hotspot_starts(actions: &[NmAction]) -> usize {
    actions.iter().filter(|a| matches!(a, NmAction::Activate { .. } | NmAction::AddAndActivateVolatile { .. })).count()
}

/// The open menu over `data`, with the hotspot switched to `first` and the first call of that press held.
fn hotspot_press_held(data: NmData, first: bool) -> (Arc<Fake>, Menu) {
    let fake = Arc::new(Fake { block_ok: true, ..Fake::blocked(data) });
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.hotspot.as_ref().is_some_and(|h| h.active != first));
    handle.command(WifiCommand::SetHotspot(first));
    wait_actions(&fake, 1);
    // published after the read of the same turn: from here on the model reads again only when something is answered or signalled
    wait_for(&handle, |s| s.switching == Some(Switching::Hotspot(first)));
    (fake, handle)
}

/// "Off" pressed while the start is on its way: the hotspot that comes up is stopped, although no read of the model's has seen it.
#[test]
fn a_hotspot_switched_off_while_it_starts_is_stopped() {
    let (fake, handle) = hotspot_press_held(hotspot_fixture(), true);
    handle.command(WifiCommand::SetHotspot(false));
    wait_for(&handle, |s| s.switching != Some(Switching::Hotspot(true)));
    // NetworkManager lists the connection by the time it answers the start; it sends no signal here
    *fake.data.lock().unwrap() = with_hotspot("/A/new", 0);
    fake.release();
    let actions = wait_actions(&fake, 3);
    assert!(matches!(&actions[2], NmAction::Deactivate { active } if active == "/A/new"), "{actions:?}");
}

/// "On" pressed while the stop is on its way: the hotspot is started again, although its old connection is still listed.
#[test]
fn a_hotspot_switched_on_while_it_stops_is_started_again() {
    let (fake, handle) = hotspot_press_held(with_hotspot("/A/hot", 2), false);
    handle.command(WifiCommand::SetHotspot(true));
    wait_for(&handle, |s| s.switching != Some(Switching::Hotspot(false)));
    *fake.data.lock().unwrap() = with_hotspot("/A/hot", 3);
    fake.release();
    let actions = wait_actions(&fake, 3);
    assert!(matches!(&actions[0], NmAction::Deactivate { active } if active == "/A/hot"), "{actions:?}");
    assert!(matches!(&actions[2], NmAction::Activate { connection, device, .. } if connection == "/C/hot" && device == "/D/1"), "{actions:?}");
}

/// "On" pressed twice: the second press finds the hotspot of the first and starts no other.
#[test]
fn a_hotspot_switched_on_twice_is_started_once() {
    let (fake, handle) = hotspot_press_held(hotspot_fixture(), true);
    handle.command(WifiCommand::SetHotspot(true));
    *fake.data.lock().unwrap() = with_hotspot("/A/new", 0);
    // the second press is in the model's queue before the answer of the first can be: only its own answer ends the switch
    fake.release();
    wait_for(&handle, |s| s.switching.is_none());
    let actions = fake.actions();
    assert_eq!(hotspot_starts(&actions), 1, "{actions:?}");
}

/// A connection that is ending (deactivating, deactivated) is still listed for a while and is not a running hotspot: it is not
/// stopped again, it does not hide the one started after it, and with the radio off it does not make a new one possible.
#[test]
fn a_hotspot_connection_that_is_ending_does_not_count_as_running() {
    let password = || Err("unused".to_string());
    for state in [3, 4] {
        let mut raw = with_hotspot("/A/old", state);
        assert!(hotspot::plan(&raw, false, password).unwrap().is_empty());
        assert!(matches!(&hotspot::plan(&raw, true, password).unwrap()[..], [hotspot::Step::Start(_)]));
        assert!(hotspot::active(&raw).is_some(), "the menu shows it until it is gone");
        raw.actives.push(NmActive { path: "/A/new".into(), state: 1, ..raw.actives[0].clone() });
        assert!(hotspot::plan(&raw, true, password).unwrap().is_empty());
        assert!(matches!(&hotspot::plan(&raw, false, password).unwrap()[..], [hotspot::Step::Stop(p)] if p == "/A/new"));
        raw.actives.pop();
        raw.wireless_enabled = false;
        assert!(hotspot::plan(&raw, true, password).is_err());
    }
}

/// A hotspot that cannot be started, or NetworkManager that cannot be read for it, is the switch's failure: the error line, which
/// a later good read does not take away; nothing is sent.
#[test]
fn a_hotspot_switch_that_cannot_be_planned_ends_with_its_error() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.command(WifiCommand::SetHotspot(true));
    let s = wait_for(&handle, |s| s.error.is_some());
    assert_eq!((s.error.as_deref(), s.switching), (Some("This Wi-Fi device cannot create a hotspot now"), None));
    *fake.read_error.lock().unwrap() = Some("read failed".into());
    handle.command(WifiCommand::SetHotspot(true));
    wait_for(&handle, |s| s.error.as_deref() == Some("read failed") && s.switching.is_none());
    *fake.read_error.lock().unwrap() = None;
    let mut raw = hotspot_fixture();
    raw.devices[0].aps.pop();
    fake.change(raw);
    let s = wait_for(&handle, |s| s.rows.len() == 2);
    assert_eq!(s.error.as_deref(), Some("read failed"));
    assert!(fake.actions().is_empty());
}

/// `build_airplane_commands` / `parse_airplane_state`: on = every radio and Bluetooth off; off = Wi-Fi on and Bluetooth back
/// only if it was on; the state is "Wi-Fi off and Bluetooth off".
#[test]
fn airplane_mode_switches_radios_and_remembers_bluetooth() {
    let mut raw = fixture();
    raw.bluetooth_powered = Some(true);
    let fake = Arc::new(Fake::new(raw.clone()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    assert_eq!(wait_for(&handle, |s| s.rows.len() == 3).airplane, Some(false));
    handle.command(WifiCommand::SetAirplane(true));
    let actions = wait_actions(&fake, 3);
    calls_ended(&handle, 0);
    assert!(matches!(actions[..3], [NmAction::SetWireless(false), NmAction::SetWwan(false), NmAction::SetBluetooth(false)]), "{actions:?}");
    raw.wireless_enabled = false;
    raw.bluetooth_powered = Some(false);
    raw.devices.clear();
    fake.change(raw.clone());
    wait_for(&handle, |s| s.airplane == Some(true));
    handle.command(WifiCommand::SetAirplane(false));
    let actions = wait_actions(&fake, 5);
    calls_ended(&handle, 0);
    assert!(matches!(actions[3..5], [NmAction::SetWireless(true), NmAction::SetBluetooth(true)]), "{actions:?}");
    // Wi-Fi off alone is not airplane mode
    raw.bluetooth_powered = Some(true);
    fake.change(raw);
    wait_for(&handle, |s| s.airplane == Some(false) && !s.wireless_enabled);
}

/// A worker driven by hand whose airplane switches are answered at once; NetworkManager is read only where a test says so.
struct Airplane {
    fake: Arc<Fake>,
    messages: mpsc::Receiver<worker::Message>,
    worker: worker::Worker,
}

impl Airplane {
    /// The menu is open and Bluetooth is on.
    fn new() -> Self {
        let fake = Arc::new(Fake::new(NmData { bluetooth_powered: Some(true), ..fixture() }));
        let (tx, messages) = mpsc::channel();
        let mut worker = worker::Worker::new(fake.clone(), tx, Arc::default(), Box::new(|| {}), Duration::from_secs(60));
        worker.handle(worker::Message::Menu(MenuState::Open));
        worker.read();
        Self { fake, messages, worker }
    }
    /// Move the switch; the answer of its calls, not yet handed to the worker.
    fn ask(&mut self, on: bool) -> worker::Message {
        self.worker.handle(worker::Message::Command(WifiCommand::SetAirplane(on)));
        loop {
            let message = self.messages.recv_timeout(Duration::from_secs(10)).expect("the switch was never answered");
            if matches!(message, worker::Message::Switched(..)) {
                return message;
            }
        }
    }
    fn switch(&mut self, on: bool) {
        let answer = self.ask(on);
        self.worker.handle(answer);
    }
    /// NetworkManager and BlueZ are read, with every radio on or off.
    fn read(&mut self, on: bool) {
        *self.fake.data.lock().unwrap() = NmData { wireless_enabled: on, bluetooth_powered: Some(on), ..fixture() };
        self.worker.read();
    }
    /// "Off" is the last press: Bluetooth comes back with Wi-Fi.
    fn assert_off_brings_bluetooth_back(mut self) {
        let before = self.fake.actions().len();
        self.switch(false);
        let sent = self.fake.actions().split_off(before);
        assert!(matches!(sent[..], [NmAction::SetWireless(true), NmAction::SetBluetooth(true)]), "Bluetooth was not switched on again; the calls sent: {}", sent.len());
    }
}

/// Airplane mode entered again before a read has seen Bluetooth come back: the last read still says "off", but the worker has
/// switched it on itself, and that is what the next "off" brings back.
#[test]
fn airplane_mode_entered_again_before_a_read_still_brings_bluetooth_back() {
    let mut airplane = Airplane::new();
    airplane.switch(true);
    airplane.read(false);
    airplane.switch(false);
    airplane.switch(true);
    airplane.read(false);
    airplane.assert_off_brings_bluetooth_back();
}

/// The same with a read made while the calls of "off" are still on their way: it may be older than they are.
#[test]
fn a_read_during_the_airplane_switch_does_not_answer_for_bluetooth() {
    let mut airplane = Airplane::new();
    airplane.switch(true);
    airplane.read(false);
    let answer = airplane.ask(false);
    airplane.read(false);
    airplane.worker.handle(answer);
    airplane.switch(true);
    airplane.read(false);
    airplane.assert_off_brings_bluetooth_back();
}

/// "On" pressed twice before a read: the second press enters nothing, Bluetooth is what it was at the first.
#[test]
fn airplane_mode_switched_on_twice_before_a_read_brings_bluetooth_back() {
    let mut airplane = Airplane::new();
    airplane.switch(true);
    airplane.switch(true);
    airplane.read(false);
    airplane.assert_off_brings_bluetooth_back();
}

/// "On" pressed again after a read has seen the first one (a press from a picture drawn before it): airplane mode is on already,
/// what the read says of Bluetooth is the first press's work, and "off" still brings Bluetooth back.
#[test]
fn airplane_mode_switched_on_again_after_a_read_brings_bluetooth_back() {
    let mut airplane = Airplane::new();
    airplane.switch(true);
    airplane.read(false);
    airplane.switch(true);
    airplane.read(false);
    airplane.assert_off_brings_bluetooth_back();
}

/// Once a read has seen the switch, the read says what Bluetooth is: one the person turned off themselves stays off.
#[test]
fn airplane_mode_leaves_a_bluetooth_that_was_turned_off_by_hand_off() {
    let mut airplane = Airplane::new();
    airplane.switch(true);
    airplane.read(false);
    airplane.switch(false);
    *airplane.fake.data.lock().unwrap() = NmData { bluetooth_powered: Some(false), ..fixture() };
    airplane.worker.read();
    airplane.switch(true);
    airplane.read(false);
    let before = airplane.fake.actions().len();
    airplane.switch(false);
    let sent = airplane.fake.actions().split_off(before);
    assert!(matches!(sent[..], [NmAction::SetWireless(true)]), "the calls sent: {}", sent.len());
}

/// Two presses quickly one after the other: the calls of the second go out when the first has made all of its own, so the radios
/// and Bluetooth end as the last press asked.
#[test]
fn two_airplane_presses_send_their_calls_in_the_order_of_the_presses() {
    let fake = Arc::new(Fake { block_ok: true, ..Fake::blocked(NmData { bluetooth_powered: Some(true), ..fixture() }) });
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.airplane == Some(false));
    handle.command(WifiCommand::SetAirplane(true));
    wait_actions(&fake, 1);
    handle.command(WifiCommand::SetAirplane(false));
    wait_for(&handle, |s| s.switching == Some(Switching::Airplane(false)));
    fake.release();
    let actions = wait_actions(&fake, 5);
    assert!(
        matches!(actions[..], [NmAction::SetWireless(false), NmAction::SetWwan(false), NmAction::SetBluetooth(false), NmAction::SetWireless(true), NmAction::SetBluetooth(true)]),
        "{actions:?}"
    );
}

/// The failed signal carries the reason even though the next disconnected signal resets it.
#[test]
fn a_failed_activation_keeps_its_reason_on_the_row() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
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
    // a scan age of its own names the read this signal causes; an event handled after that read says its snapshot is published
    let mut again = failed.clone();
    again.devices[0].last_scan_ms = 4242;
    fake.change(again);
    fake.wait_read_with_scan_age(4242);
    fake.wait_events_handled();
    assert!(handle.snapshot().rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    handle.set_menu(MenuState::Closed);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
}

/// A closed menu does not read NetworkManager on its signals; opening it reads once.
#[test]
fn a_closed_menu_does_not_read_network_manager() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    wait_for(&handle, |s| s.rows.len() == 3);
    let reads = || fake.reads.load(std::sync::atomic::Ordering::SeqCst);
    let at_start = reads();
    for _ in 0..20 {
        fake.change(fixture());
    }
    settled(&fake, &handle);
    assert_eq!(reads(), at_start, "signals while closed are only remembered");
    let mut raw = fixture();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.rows.len() == 2);
    assert!(reads() <= at_start + 2, "one read answers what changed while closed (and the scan's answer at most one more): {}", reads() - at_start);
}

/// "Scanning" lasts from the request until the device reports a scan newer than the request.
#[test]
fn scanning_lasts_until_the_device_reports_a_newer_scan() {
    let mut raw = fixture();
    raw.devices[0].last_scan_ms = 60_000;
    let fake = Arc::new(Fake::new(raw.clone()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.scanning);
    assert_eq!(fake.wait_scans(1), 1);
    fake.change(raw.clone());
    settled(&fake, &handle);
    assert!(handle.snapshot().scanning, "the old scan's age says nothing new");
    raw.devices[0].last_scan_ms = 0;
    fake.change(raw);
    wait_for(&handle, |s| !s.scanning);
}

/// The menu's own scan is not the status line's news; the refresh button's scan is, until the device reports it done.
#[test]
fn a_refresh_is_news_until_its_scan_is_done() {
    let mut raw = fixture();
    raw.devices[0].last_scan_ms = 60_000;
    let fake = Arc::new(Fake::new(raw.clone()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let s = wait_for(&handle, |s| s.scanning);
    assert!(!s.refreshing, "the menu's own scan on opening");
    assert_eq!(fake.wait_scans(1), 1);
    raw.devices[0].last_scan_ms = 0;
    fake.change(raw.clone());
    wait_for(&handle, |s| !s.scanning);
    handle.command(WifiCommand::RequestScan);
    let s = wait_for(&handle, |s| s.refreshing);
    assert_eq!(status_line(&s).0, "net.status.scanning");
    assert_eq!(fake.wait_scans(2), 2);
    // NetworkManager's next read still shows the scan before the request; then the newer one
    raw.devices[0].last_scan_ms = 60_000;
    fake.change(raw.clone());
    settled(&fake, &handle);
    assert!(handle.snapshot().refreshing);
    raw.devices[0].last_scan_ms = 0;
    fake.change(raw);
    let s = wait_for(&handle, |s| !s.scanning && !s.refreshing);
    assert_ne!(status_line(&s).0, "net.status.scanning");
}

/// The answer to the scan request arrives after NetworkManager already reported the newer scan (the order is fixed here: the
/// request is held until the worker has read the new `LastScan`): the scan is over all the same.
#[test]
fn a_scan_answered_after_the_newer_scan_was_read_is_over() {
    let mut raw = fixture();
    raw.devices[0].last_scan_ms = 60_000;
    let fake = Arc::new(Fake { hold_scans: true, ..Fake::new(raw.clone()) });
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    assert_eq!(fake.wait_scans(1), 1);
    raw.devices[0].last_scan_ms = 0;
    fake.change(raw);
    fake.wait_read_with_scan_age(0);
    fake.release_scans();
    wait_for(&handle, |s| !s.scanning);
}

/// A refused scan is not asked again on a clock: it goes when the device reports a state in which it can scan.
#[test]
fn a_refused_scan_is_asked_again_when_the_device_can_scan() {
    let mut raw = fixture();
    raw.devices[0].last_scan_ms = 60_000;
    let fake = Arc::new(Fake { refuse_scans: 1, ..Fake::new(raw.clone()) });
    let handle = WifiHandle::new(fake.clone(), Box::new(|| {}));
    handle.set_menu(MenuState::Open);
    assert_eq!(fake.wait_scans(1), 1);
    // the pause is the test: a clock of the refusal's own would ask again inside it; no constant of the model is that time, and the 2.5 s stay under the open menu's usual cadence, which does ask again
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(fake.scans(), 1, "no timer of its own");
    raw.devices[0].state = 30;
    fake.state(raw, 30, 50, 0);
    assert_eq!(fake.wait_scans(2), 2);
}

/// Starts Gamma from the menu, its saving refused, and brings the trial to "activated"; the menu is closed just before if asked.
fn refused_save(closed: bool) -> (Arc<Fake>, Menu) {
    let fake = Arc::new(Fake { persist_error: Some("save refused".into()), ..Fake::new(with_gamma()) });
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let key = gamma_key(&handle);
    handle.command(WifiCommand::AddAndActivate { key, psk: "right-key-123".into() });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    let trial = trying(with_gamma(), "Gamma");
    fake.state(trial.clone(), 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    if closed { handle.set_menu(MenuState::Closed); }
    fake.state(connected(trial), 100, 90, 0);
    wait_actions(&fake, 2);
    (fake, handle)
}

fn save_refused(s: &WifiSnapshot) -> bool {
    s.error.as_deref() == Some("save refused")
}

#[test]
fn an_actions_error_outlives_reads_until_the_next_command() {
    let (fake, handle) = refused_save(false);
    wait_for(&handle, save_refused);
    let mut raw = with_gamma();
    raw.devices[0].aps.retain(|a| a.path != "/AP/3");
    fake.change(raw.clone());
    let s = wait_for(&handle, |s| !s.rows.iter().any(|r| r.name == "Cafe"));
    assert!(save_refused(&s), "{:?}", s.error);
    // a failed read has its own word, and leaving does not take the action's away
    *fake.read_error.lock().unwrap() = Some("read failed".into());
    fake.change(raw.clone());
    wait_for(&handle, |s| s.error.as_deref() == Some("read failed"));
    *fake.read_error.lock().unwrap() = None;
    fake.change(raw);
    wait_for(&handle, save_refused);
    handle.command(WifiCommand::SetWireless(true));
    wait_for(&handle, |s| s.error.is_none());
}

#[test]
fn an_actions_error_while_closed_is_shown_at_the_next_opening_only() {
    let (_fake, handle) = refused_save(true);
    wait_for(&handle, save_refused);
    handle.set_menu(MenuState::Open);
    calls_ended(&handle, 0);
    assert!(save_refused(&handle.snapshot()));
    handle.set_menu(MenuState::Closed);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.error.is_none());
}

/// A network that connects by itself forgets what it failed with; another network keeps its own.
#[test]
fn a_connection_forgets_the_networks_earlier_errors() {
    let fake = Arc::new(Fake { rekey_error: Some("refused".into()), ..Fake::new(fixture()) });
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    for (name, sent) in [("Alpha", 1), ("Beta", 2)] {
        let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), name).key.clone();
        handle.command(WifiCommand::Rekey { key, psk: "some-key-123".into() });
        wait_actions(&fake, sent);
        wait_for(&handle, |s| row_named(s, name).last_error.is_some());
    }
    fake.state(connected_alpha(), 100, 90, 0);
    wait_for(&handle, |s| row_named(s, "Alpha").state == WifiState::Connected);
    fake.change(fixture());
    let s = wait_for(&handle, |s| row_named(s, "Alpha").state != WifiState::Connected);
    assert_eq!(row_named(&s, "Alpha").last_error, None);
    assert_eq!(row_named(&s, "Beta").last_error.as_deref(), Some("refused"));
}

/// A new network connects while the menu is closed: the refusal of its changed key knows the key had worked, with no read between.
#[test]
fn a_key_that_worked_while_the_menu_was_closed_is_proven() {
    let mut data = sae_beta();
    data.profiles[1].timestamp = 0;
    let fake = Arc::new(Fake::new(data.clone()));
    let handle = Menu::new(&fake);
    wait_for(&handle, |s| s.rows.len() == 3);
    let mut going = beta_going(50);
    going.profiles[1].timestamp = 0;
    fake.state(going.clone(), 40, 30, 0);
    fake.state(connected(going.clone()), 100, 90, 0);
    fake.state(going, 40, 30, 0);
    fake.wpa(WpaFact::PskMismatch);
    let actions = wait_actions(&fake, 2);
    assert!(actions.iter().any(|a| matches!(a, NmAction::Deactivate { .. })), "{actions:?}");
    assert!(actions.iter().any(|a| matches!(a, NmAction::BlockAutoconnect { connection } if connection == "/C/2")), "{actions:?}");
    wait_for(&handle, |s| s.last_failure.as_ref().is_some_and(|f| f.key_proven));
}

/// A refusal that happened with the menu closed is no news of the next opening: its row says it and asks for nothing. One that
/// happens with the menu open asks for the key, until the menu closes.
#[test]
fn only_a_refusal_with_the_menu_open_asks_for_the_key() {
    let fake = Arc::new(Fake::new(sae_beta()));
    let handle = Menu::new(&fake);
    wait_for(&handle, |s| s.rows.len() == 3);
    let refused = |s: &WifiSnapshot, asks: bool| s.rows.iter().any(|r| r.name == "Beta" && r.state == WifiState::Failed("status:wrong_key".into()) && r.asks_key == asks);
    fake.state(beta_going(50), 40, 30, 0);
    fake.wpa(WpaFact::PskMismatch);
    // the deactivation and the blocked autoconnect
    wait_actions(&fake, 2);
    calls_ended(&handle, 0);
    *fake.data.lock().unwrap() = sae_beta();
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| refused(s, false));
    fake.state(beta_going(50), 40, 30, 0);
    fake.wpa(WpaFact::PskMismatch);
    wait_actions(&fake, 4);
    calls_ended(&handle, 0);
    fake.change(sae_beta());
    wait_for(&handle, |s| refused(s, true));
    handle.set_menu(MenuState::Closed);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| refused(s, false));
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
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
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
    handle.set_menu(MenuState::Closed);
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
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let row = wait_for(&handle, |s| alpha(s).is_some_and(|r| r.is_active)).rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
    assert_eq!(row.saved_key, SavedKey::None);
    handle.command(WifiCommand::ShowSavedKey(Some(row.key)));
    handle.command(WifiCommand::RequestScan);
    wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::None));
    settled(&fake, &handle);
    assert!(fake.secrets_asked.lock().unwrap().is_empty());
}

/// polkit refused (or NetworkManager has no key after all): the line goes, and it is not asked again while shown.
#[test]
fn a_refused_key_removes_the_line() {
    for answer in [Err("org.freedesktop.NetworkManager.PermissionDenied: Not authorized".to_string()), Ok(vec![])] {
        let fake = Arc::new(Fake::new(connected_alpha()));
        fake.secrets.lock().unwrap().insert("/C/1".into(), answer);
        let handle = Menu::new(&fake);
        handle.set_menu(MenuState::Open);
        let row = wait_for(&handle, |s| alpha(s).is_some_and(|r| r.is_active)).rows.into_iter().find(|r| r.key.connection_path == "/C/1").unwrap();
        handle.command(WifiCommand::ShowSavedKey(Some(row.key)));
        wait_for(&handle, |s| alpha(s).is_some_and(|r| r.saved_key == SavedKey::None));
        fake.change(connected_alpha());
        settled(&fake, &handle);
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

/// The fixture with a secured network that is not saved, "Gamma".
fn with_gamma() -> NmData {
    let mut data = fixture();
    data.devices[0].aps.push(NmAp { path: "/AP/4".into(), ssid: b"Gamma".to_vec(), signal: 70, rsn_flags: 0x100, ..NmAp::default() });
    data
}

/// What NetworkManager shows while the trial profile "/C/trial" is being activated (state 50, active "/A/new").
fn trying(mut data: NmData, name: &str) -> NmData {
    data.devices[0].state = 50;
    data.devices[0].available_connections.push("/C/trial".into());
    data.profiles.push(NmProfile { path: "/C/trial".into(), uuid: "u-trial".into(), id: name.into(), ssid: name.as_bytes().to_vec(), security: SecurityType::WpaPsk, ..NmProfile::default() });
    data.actives.push(NmActive { path: "/A/new".into(), connection_path: "/C/trial".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    data
}

fn connected(mut data: NmData) -> NmData {
    data.devices[0].state = 100;
    for active in &mut data.actives { active.state = 2; }
    data
}

fn row_named<'a>(s: &'a WifiSnapshot, name: &str) -> &'a WifiRow {
    s.rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no row {name}: {s:?}"))
}

fn gamma_key(handle: &Menu) -> WifiRowKey {
    row_named(&wait_for(handle, |s| s.rows.iter().any(|r| r.name == "Gamma")), "Gamma").key.clone()
}

/// Nothing more was asked (the menu does not retry by itself): every signal and message sent before this is handled, every call they
/// started has reached the fake and its answer is handled.
fn assert_quiet(fake: &Fake, menu: &Menu, count: usize) {
    assert_quiet_holding(fake, menu, count, 0);
}

/// [`assert_quiet`] while the test keeps `held` calls unanswered.
fn assert_quiet_holding(fake: &Fake, menu: &Menu, count: usize, held: usize) {
    settled_holding(fake, menu, held);
    assert_eq!(fake.actions().len(), count, "{:?}", fake.actions());
}

/// A new network gets a trial profile; a wrong key ends in "check the password" and nothing is left behind or retried.
#[test]
fn a_wrong_key_on_a_new_network_leaves_no_profile_and_asks_for_the_key_again() {
    let fake = Arc::new(Fake::new(with_gamma()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let key = gamma_key(&handle);
    handle.command(WifiCommand::AddAndActivate { key, psk: "wrong-key-123".into() });
    let actions = wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    assert!(matches!(&actions[0], NmAction::AddAndActivate { device, .. } if device == "/D/1"));
    fake.state(trying(with_gamma(), "Gamma"), 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    // NetworkManager: failed (ssid-not-found), disconnected (none) in one burst; the volatile profile goes with the activation
    fake.fail(with_gamma(), 53);
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(row_named(&s, "Gamma").state, WifiState::Failed("status:check_key".into()));
    assert!(row_named(&s, "Gamma").saved_connection_path.is_none(), "the trial profile is gone");
    assert_eq!(status_line(&s), ("net.status.check_key", Some("Gamma".to_string())));
    assert_quiet(&fake, &handle, 1);
    // closed and reopened: the failure is still there (it is the connection's, not the menu's)
    handle.set_menu(MenuState::Closed);
    handle.set_menu(MenuState::Open);
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| r.name == "Gamma"));
    assert_eq!(row_named(&s, "Gamma").state, WifiState::Failed("status:check_key".into()));
    // a new try on it clears the old failure
    let key = row_named(&s, "Gamma").key.clone();
    handle.command(WifiCommand::AddAndActivate { key, psk: "other-key-123".into() });
    wait_for(&handle, |s| !s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
}

#[test]
fn a_new_network_that_connects_is_made_permanent() {
    let fake = Arc::new(Fake::new(with_gamma()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let key = gamma_key(&handle);
    handle.command(WifiCommand::AddAndActivate { key, psk: "right-key-123".into() });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    let trial = trying(with_gamma(), "Gamma");
    fake.state(trial.clone(), 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    assert_quiet(&fake, &handle, 1);
    fake.state(connected(trial), 100, 90, 0);
    let actions = wait_actions(&fake, 2);
    assert!(matches!(&actions[1], NmAction::Persist { connection, replace: None } if connection == "/C/trial"), "{actions:?}");
}

/// A key typed for a saved network is tried on a volatile clone; the saved profile is replaced only when it worked.
#[test]
fn a_new_key_for_a_saved_network_replaces_the_old_only_after_it_worked() {
    for works in [false, true] {
        let fake = Arc::new(Fake::new(fixture()));
        let handle = Menu::new(&fake);
        handle.set_menu(MenuState::Open);
        let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
        handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
        wait_actions(&fake, 1);
        calls_ended(&handle, 0);
        let trial = trying(fixture(), "Alpha");
        fake.state(trial.clone(), 40, 30, 0);
        wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
        if works {
            fake.state(connected(trial), 100, 90, 0);
            let actions = wait_actions(&fake, 2);
            assert!(matches!(&actions[1], NmAction::Persist { connection, replace: Some(old) } if connection == "/C/trial" && old == "/C/1"), "{actions:?}");
        } else {
            fake.fail(fixture(), 53);
            let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
            // the saved key had worked before (timestamp), the new one never has
            assert_eq!(row_named(&s, "Alpha").state, WifiState::Failed("status:check_key".into()));
            assert_eq!(row_named(&s, "Alpha").saved_connection_path.as_deref(), Some("/C/1"));
            assert_quiet(&fake, &handle, 1);
            assert!(matches!(&fake.actions()[0], NmAction::Rekey { .. }));
        }
    }
}

/// The trial profile is a clone: a new identity and the new key, nothing of the old one's history.
#[test]
fn the_trial_clone_has_a_new_identity_and_the_new_key() {
    let mut settings = Settings::from([
        ("connection".into(), HashMap::from([("uuid".into(), value("old".to_string())), ("id".into(), value("Alpha".to_string())), ("timestamp".into(), value(5u64))])),
        ("802-11-wireless-security".into(), HashMap::from([("key-mgmt".into(), value("none".to_string())), ("wep-tx-keyidx".into(), value(2u32))])),
    ]);
    live::rekey_settings(&mut settings, "abcde").unwrap();
    assert_eq!(setting(&settings["802-11-wireless-security"], "wep-key2"), "abcde");
    assert!(!settings["802-11-wireless-security"].contains_key("wep-key0"));
    let clone = live::trial_clone(settings);
    assert_ne!(setting(&clone["connection"], "uuid"), "old");
    assert_eq!(setting(&clone["connection"], "id"), "Alpha");
    assert!(!clone["connection"].contains_key("timestamp"));
}

/// The owner's limit: a command that has not reached ip-config in time is given up on, that active connection only. (NetworkManager
/// still holds the activation; for one that is gone see `an_attempt_whose_activation_is_gone_ends_without_a_word_at_its_deadline`.)
#[test]
fn an_activation_that_takes_too_long_is_deactivated_and_reported() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::with_timeout(&fake, Duration::from_millis(80));
    handle.set_menu(MenuState::Open);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Beta").key.clone();
    *fake.data.lock().unwrap() = beta_going(40);
    handle.command(WifiCommand::Activate { key });
    let actions = wait_actions(&fake, 2);
    calls_ended(&handle, 0);
    assert!(matches!(&actions[1], NmAction::Deactivate { active } if active == "/A/new"), "{actions:?}");
    fake.change(nothing_active(30));
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    // Beta's key has worked before: not a password question
    assert_eq!(row_named(&s, "Beta").state, WifiState::Failed("status:failed".into()));
    assert_quiet(&fake, &handle, 2);
}

#[test]
fn reaching_ip_config_cancels_the_deadline() {
    let fake = Arc::new(Fake::new(fixture()));
    let (mut worker, _messages, _latest) = beta_by_hand(&fake);
    let mut going = fixture();
    going.devices[0].state = 70;
    going.actives.push(NmActive { path: "/A/new".into(), connection_path: "/C/2".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    state_by_hand(&mut worker, &fake, going.clone(), 40, 30);
    state_by_hand(&mut worker, &fake, going, 70, 60);
    // no clock orders this: ip-config is handled by now, and only then does the worker look at the deadline, which has passed
    worker.expire_attempts();
    let sent = calls_so_far(&mut worker, &fake);
    assert_eq!(sent.len(), 1, "{sent:?}");
}

/// A key being typed does not stop the states or the rows from following NetworkManager.
#[test]
fn editing_keeps_states_live() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.set_menu(MenuState::Typing);
    fake.change(trying(fixture(), "Alpha"));
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
}

#[test]
fn a_command_for_a_network_that_vanished_says_so() {
    let fake = Arc::new(Fake::new(with_gamma()));
    let handle = Menu::new(&fake);
    handle.set_menu(MenuState::Open);
    let key = gamma_key(&handle);
    fake.change(fixture());
    wait_for(&handle, |s| s.rows.len() == 3);
    handle.command(WifiCommand::AddAndActivate { key, psk: "some-key-123".into() });
    let s = wait_for(&handle, |s| s.error.is_some());
    assert_eq!(status_line(&s), ("net.status.gone", Some("Gamma".to_string())));
    assert_quiet(&fake, &handle, 0);
}

fn snapshot_in(state: u32) -> WifiSnapshot {
    WifiSnapshot { wireless_enabled: true, hardware_enabled: true, device_state: state, ..WifiSnapshot::default() }
}

fn row_active(state: WifiState, device_state: u32, is_active: bool) -> WifiRow {
    let mut raw = fixture();
    raw.devices[0].state = device_state;
    raw.actives.push(NmActive { path: "/A/1".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: if is_active { 2 } else { 1 }, ..NmActive::default() });
    let mut row = build_rows(&raw, "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.name == "Alpha").unwrap();
    row.state = state;
    row
}

#[test]
fn the_status_line_says_what_is_happening() {
    let text = |s: &WifiSnapshot| { let (key, name) = status_line(s); (key, name.unwrap_or_default()) };
    let mut s = snapshot_in(30);
    s.nm_down = true;
    assert_eq!(text(&s).0, "net.status.nm_down");
    let mut s = snapshot_in(30);
    s.hardware_enabled = false;
    assert_eq!(text(&s).0, "net.status.hw_off");
    let mut s = snapshot_in(30);
    s.wireless_enabled = false;
    assert_eq!(text(&s).0, "net.status.off");
    assert_eq!(text(&snapshot_in(20)).0, "net.status.unavailable");
    assert_eq!(text(&snapshot_in(30)).0, "net.status.disconnected");
    // a connection on its way, by the device's step; before the device moves (it still holds the old network, or is letting it go)
    // the network the user chose is named
    for (device, key) in [(30, "net.status.connecting"), (40, "net.status.connecting"), (50, "net.status.connecting"), (60, "net.status.auth"), (70, "net.status.address"), (80, "net.status.address"), (100, "net.status.connecting"), (110, "net.status.connecting")] {
        let mut s = snapshot_in(device);
        s.rows.push(row_active(WifiState::Connecting, device, false));
        assert_eq!(text(&s), (key, "Alpha".to_string()), "state {device}");
    }
    let mut s = snapshot_in(110);
    s.rows.push(row_active(WifiState::Deactivating, 110, false));
    assert_eq!(text(&s), ("net.status.disconnecting", "Alpha".to_string()));
    let mut s = snapshot_in(100);
    s.rows.push(row_active(WifiState::Connected, 100, true));
    assert_eq!(text(&s), ("net.status.connected", "Alpha".to_string()));
    // a scan the user asked for is news over the settled "connected" (the menu's own scans are not); a connection on its way is
    // news over a scan
    s.scanning = true;
    assert_eq!(text(&s).0, "net.status.connected");
    s.refreshing = true;
    assert_eq!(text(&s).0, "net.status.scanning");
    let mut busy = snapshot_in(50);
    busy.scanning = true;
    busy.refreshing = true;
    busy.rows.push(row_active(WifiState::Connecting, 50, false));
    assert_eq!(text(&busy).0, "net.status.connecting");
    // a switch on its way, over everything but a broken NetworkManager or the hardware switch
    s.switching = Some(Switching::Wireless(false));
    assert_eq!(text(&s).0, "net.status.wifi_off");
    let mut off = snapshot_in(20);
    off.wireless_enabled = false;
    off.switching = Some(Switching::Airplane(false));
    assert_eq!(text(&off).0, "net.status.airplane_off");
    off.switching = None;
    assert_eq!(text(&off).0, "net.status.off");
    // the hotspot: starting while the device prepares it, then on
    let mut hot = snapshot_in(70);
    hot.hotspot = Some(HotspotRow { active: true, ..HotspotRow::default() });
    assert_eq!(text(&hot).0, "net.status.hotspot_starting");
    hot.device_state = 100;
    assert_eq!(text(&hot).0, "net.status.hotspot_running");
    // the last failure, by what is known of the key
    let failed = |reason, key_proven| { let mut s = snapshot_in(30); s.last_failure = Some(WifiFailure { reason, ssid: "Alpha".into(), key_proven, auth_rejected: false, timeout: false }); s };
    assert_eq!(text(&failed(53, false)), ("net.status.check_key", "Alpha".to_string()));
    assert_eq!(text(&failed(53, true)), ("net.status.out_of_range", "Alpha".to_string()));
    assert_eq!(text(&failed(7, true)).0, "net.status.auth");
    assert_eq!(text(&failed(15, true)).0, "net.status.no_address");
    assert_eq!(text(&failed(1, true)).0, "net.status.failed");
    let mut s = failed(53, true);
    s.last_failure.as_mut().unwrap().auth_rejected = true;
    assert_eq!(text(&s).0, "net.status.wrong_key");
    let mut s = snapshot_in(30);
    s.error = Some("boom".into());
    assert_eq!(text(&s), ("net.status.error", "boom".to_string()));
    s.error = Some("gone:Alpha".into());
    assert_eq!(text(&s), ("net.status.gone", "Alpha".to_string()));
}

/// A failure that happens while the menu is closed is there when it opens.
#[test]
fn a_failure_while_the_menu_is_closed_is_shown_on_the_next_open() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = Menu::new(&fake);
    wait_for(&handle, |s| s.rows.len() == 3);
    fake.state(trying(fixture(), "Beta").tap(|d| d.actives[0].connection_path = "/C/2".into()), 40, 30, 0);
    // the worker looks at what is activating when the device enters prepare, before the failure replaces the picture
    fake.wait_activating_asked(1);
    fake.fail(fixture(), 5);
    // the failure is handled while the menu is still closed
    fake.wait_events_handled();
    handle.set_menu(MenuState::Open);
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(row_named(&s, "Beta").state, WifiState::Failed("status:no_address".into()));
}

trait Tap: Sized { fn tap(mut self, f: impl FnOnce(&mut Self)) -> Self { f(&mut self); self } }
impl Tap for NmData {}

/// W2: the fixture's device is `wlan0`, and the profile of Beta (saved, its key has worked) is an SAE one.
fn sae_beta() -> NmData {
    let mut data = fixture();
    data.devices[0].interface = "wlan0".into();
    data.profiles[1].security = SecurityType::Sae;
    data
}

/// NetworkManager activating Beta's profile (device state `state`, active "/A/new").
fn beta_going(state: u32) -> NmData {
    let mut data = sae_beta();
    data.devices[0].state = state;
    data.actives.push(NmActive { path: "/A/new".into(), connection_path: "/C/2".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    data
}

/// NetworkManager has ended the activation (deactivated: disconnected, no failure of its own).
fn idle_beta(fake: &Fake, mut data: NmData) {
    data.devices[0].state = 30;
    fake.state(data, 30, 50, 0);
}

/// Starts Beta from the menu and brings the device to prepare(40) for it.
fn start_beta(fake: &Arc<Fake>, timeout: Duration) -> Menu {
    let handle = Menu::with_timeout(fake, timeout);
    handle.set_menu(MenuState::Open);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Beta").key.clone();
    handle.command(WifiCommand::Activate { key });
    wait_actions(fake, 1);
    calls_ended(&handle, 0);
    fake.state(beta_going(40), 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    handle
}

/// A refusal ends the attempt at once, says "the password did not fit", opens the key line's failure and, for a saved profile whose key
/// had worked, stops NetworkManager's own retries (an `Update2` with no settings).
fn assert_refused(fake: &Fake, handle: &Menu) {
    let actions = wait_actions(fake, 3);
    calls_ended(handle, 0);
    // each goes out on a thread of its own: the order between them is not promised
    assert!(actions.iter().any(|a| matches!(a, NmAction::Deactivate { active } if active == "/A/new")), "{actions:?}");
    assert!(actions.iter().any(|a| matches!(a, NmAction::BlockAutoconnect { connection } if connection == "/C/2")), "{actions:?}");
    idle_beta(fake, sae_beta());
    let s = wait_for(handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(row_named(&s, "Beta").state, WifiState::Failed("status:wrong_key".into()));
    assert_eq!(status_line(&s), ("net.status.wrong_key", Some("Beta".to_string())));
}

/// PskMismatch is the answer at once: no deadline, no read, one event.
#[test]
fn a_psk_mismatch_ends_the_attempt_within_one_event() {
    let fake = Arc::new(Fake::new(with_gamma().tap(|d| d.devices[0].interface = "wlan0".into())));
    let handle = Menu::with_timeout(&fake, Duration::from_secs(30));
    handle.set_menu(MenuState::Open);
    let key = gamma_key(&handle);
    handle.command(WifiCommand::AddAndActivate { key, psk: "wrong-key-123".into() });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    let trial = trying(with_gamma().tap(|d| d.devices[0].interface = "wlan0".into()), "Gamma");
    fake.state(trial, 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    fake.wpa(WpaFact::PskMismatch);
    let actions = wait_actions(&fake, 2);
    calls_ended(&handle, 0);
    assert!(matches!(&actions[1], NmAction::Deactivate { active } if active == "/A/new"), "{actions:?}");
    // a new network has no saved profile whose retries could be stopped; NetworkManager ends the activation
    fake.state(with_gamma().tap(|d| { d.devices[0].interface = "wlan0".into(); d.devices[0].state = 30; }), 30, 50, 0);
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(row_named(&s, "Gamma").state, WifiState::Failed("status:wrong_key".into()));
    assert_eq!(status_line(&s), ("net.status.wrong_key", Some("Gamma".to_string())));
    assert_quiet(&fake, &handle, 2);
    assert_eq!(row_named(&handle.snapshot(), "Gamma").state, WifiState::Failed("status:wrong_key".into()));
}

/// SAE: the AP accepted the commit (status 0) and then rejected the confirm: the password. The saved profile's key had worked, so its
/// retries stop; the word NetworkManager finds for the same end (failed, ssid-not-found) does not replace the better one.
#[test]
fn an_sae_confirm_rejected_after_an_accepted_commit_is_the_password() {
    let fake = Arc::new(Fake::new(sae_beta()));
    let handle = start_beta(&fake, Duration::from_secs(30));
    fake.wpa(WpaFact::State("authenticating".into()));
    fake.wpa(WpaFact::AuthStatus(0));
    assert_quiet(&fake, &handle, 1);
    fake.wpa(WpaFact::AuthStatus(1));
    fake.wpa(WpaFact::State("disconnected".into()));
    assert_refused(&fake, &handle);
    fake.fail(sae_beta(), 53);
    // the refusal is handled before the command that follows
    fake.wait_events_handled();
    assert_quiet(&fake, &handle, 3);
    let s = wait_for(&handle, |s| row_named(s, "Beta").state == WifiState::Failed("status:wrong_key".into()));
    // the user starts it again by hand: the old failure is no longer the news
    let key = row_named(&s, "Beta").key.clone();
    handle.command(WifiCommand::Activate { key });
    wait_for(&handle, |s| !s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
}

/// The signals of wpa_supplicant that are not a refusal of the password change nothing: the AP rejecting the commit itself, no answer at
/// all, a rejection after another authentication began, a PSK profile's AuthStatusCode. Only the deadline of W ends the attempt.
#[test]
fn what_is_not_a_refused_password_is_left_to_the_deadline() {
    let fake = Arc::new(Fake::new(sae_beta()));
    let handle = start_beta(&fake, Duration::from_millis(600));
    // rejected at the commit: no accepted commit before it
    fake.wpa(WpaFact::State("authenticating".into()));
    fake.wpa(WpaFact::AuthStatus(1));
    // the confirm rejected for a reason of the AP's own: it is full (17), it asks to come later (30)
    for status in [17, 30] {
        fake.wpa(WpaFact::AuthStatus(0));
        fake.wpa(WpaFact::AuthStatus(status));
    }
    // an accepted commit of an earlier authentication does not count after the supplicant went through another state
    fake.wpa(WpaFact::AuthStatus(0));
    fake.wpa(WpaFact::State("scanning".into()));
    fake.wpa(WpaFact::State("authenticating".into()));
    fake.wpa(WpaFact::AuthStatus(1));
    // another interface's refusal is not this device's
    let event = fake.event();
    event.send(NmEvent::Wpa { ifname: "wlan9".into(), fact: WpaFact::PskMismatch }).unwrap();
    assert_quiet(&fake, &handle, 1);
    let actions = wait_actions(&fake, 2);
    calls_ended(&handle, 0);
    assert!(matches!(&actions[1], NmAction::Deactivate { active } if active == "/A/new"), "{actions:?}");
    idle_beta(&fake, sae_beta());
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(row_named(&s, "Beta").state, WifiState::Failed("status:failed".into()));
    assert_quiet(&fake, &handle, 2);
}

/// An SAE-looking sequence on a profile that is not SAE, and facts outside an activation, are not a refusal.
#[test]
fn the_sae_rule_needs_an_sae_profile_and_an_activation() {
    // Beta is a plain PSK profile here
    let fake = Arc::new(Fake::new(fixture().tap(|d| d.devices[0].interface = "wlan0".into())));
    let handle = Menu::with_timeout(&fake, Duration::from_secs(30));
    handle.set_menu(MenuState::Open);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Beta").key.clone();
    // no activation yet: nothing to end
    fake.wpa(WpaFact::PskMismatch);
    fake.wait_events_handled();
    assert!(fake.actions().is_empty(), "{:?}", fake.actions());
    handle.command(WifiCommand::Activate { key });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    let mut going = beta_going(40);
    going.profiles[1].security = SecurityType::WpaPsk;
    fake.state(going, 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    fake.wpa(WpaFact::AuthStatus(0));
    fake.wpa(WpaFact::AuthStatus(1));
    assert_quiet(&fake, &handle, 1);
    // PskMismatch before the activation: the first fact above was dropped; now it counts
    fake.wpa(WpaFact::PskMismatch);
    wait_actions(&fake, 2);
}

/// wpa_supplicant refuses Alpha's password while the user starts Beta: the refusal, which names only the interface, is handled after
/// the command. Until a signal puts the device into an activation of the new attempt it is the network's before it, whatever the last
/// read says and whatever NetworkManager activates by now: Beta is neither ended nor blocked and goes on connecting.
#[test]
fn a_refusal_of_the_network_before_is_not_charged_to_the_one_just_started() {
    let mut before = sae_beta();
    before.devices[0].state = 50;
    before.actives.push(NmActive { path: "/A/alpha".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    // the panel was started in the middle of Alpha's activation and knows it from its read only, or saw it begin
    for seen in [false, true] {
        let fake = Arc::new(Fake::new(if seen { sae_beta() } else { before.clone() }));
        let handle = Menu::with_timeout(&fake, Duration::from_secs(30));
        handle.set_menu(MenuState::Open);
        if seen {
            wait_for(&handle, |s| s.rows.len() == 3);
            fake.state(before.clone(), 40, 30, 0);
            fake.state(before.clone(), 50, 40, 0);
            fake.wait_events_handled();
        }
        let s = wait_for(&handle, |s| s.rows.iter().any(|r| r.name == "Alpha" && r.state == WifiState::Connecting));
        // NetworkManager turns to Beta with the call; no signal of it has come yet
        *fake.data.lock().unwrap() = beta_going(50);
        handle.command(WifiCommand::Activate { key: row_named(&s, "Beta").key.clone() });
        wait_actions(&fake, 1);
        calls_ended(&handle, 0);
        fake.wpa(WpaFact::PskMismatch);
        fake.wait_events_handled();
        // the calls go out in the order they were issued: whatever the refusal had caused would stand before this one
        handle.command(WifiCommand::SetWireless(true));
        wait_actions(&fake, 2);
        let actions = fake.actions();
        assert!(matches!(&actions[..], [NmAction::Activate { .. }, NmAction::SetWireless(true)]), "seen {seen}: {actions:?}");
        // the filter comes after all of it: the snapshot that follows it shows what the refusal left
        handle.set_filter("Beta".into());
        let s = wait_for(&handle, |s| s.rows.len() == 1);
        assert_eq!((&row_named(&s, "Beta").state, &s.last_failure), (&WifiState::Connecting, &None), "seen {seen}");
    }
}

/// The failure of a saved profile whose key never worked is refused, but nothing is blocked (its key may simply be new).
#[test]
fn a_refusal_of_a_key_that_never_worked_blocks_nothing() {
    let mut data = sae_beta();
    data.profiles[1].timestamp = 0;
    let fake = Arc::new(Fake::new(data.clone()));
    let handle = Menu::with_timeout(&fake, Duration::from_secs(30));
    handle.set_menu(MenuState::Open);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Beta").key.clone();
    handle.command(WifiCommand::Activate { key });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    let mut going = beta_going(50);
    going.profiles[1].timestamp = 0;
    fake.state(going, 40, 30, 0);
    wait_for(&handle, |s| s.rows.iter().any(|r| r.state == WifiState::Connecting));
    fake.wpa(WpaFact::SaePasswordMismatch);
    let actions = wait_actions(&fake, 2);
    assert!(matches!(&actions[1], NmAction::Deactivate { .. }), "{actions:?}");
    assert_quiet(&fake, &handle, 2);
    idle_beta(&fake, data);
    assert_eq!(row_named(&wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_)))), "Beta").state, WifiState::Failed("status:wrong_key".into()));
}

/// Live run 06.12 (virtual radio): NetworkManager retried a saved SAE profile with an old key while the menu had not been opened since
/// that profile appeared; the refusal found neither the profile nor its device in the last picture and was dropped. Now the event reads
/// NetworkManager once and the retry is ended and blocked as with the menu open.
#[test]
fn a_refusal_while_the_menu_is_closed_reads_what_the_last_picture_lacks() {
    let mut start = sae_beta();
    start.devices[0].interface = "wlan9".into();
    start.profiles.retain(|p| p.path != "/C/2");
    let fake = Arc::new(Fake::new(start));
    let handle = Menu::with_timeout(&fake, Duration::from_secs(30));
    wait_for(&handle, |s| !s.rows.is_empty());
    fake.state(beta_going(40), 40, 30, 0);
    fake.wait_activating_asked(1);
    fake.wpa(WpaFact::State("authenticating".into()));
    fake.wpa(WpaFact::AuthStatus(0));
    fake.wpa(WpaFact::AuthStatus(1));
    let actions = wait_actions(&fake, 2);
    assert!(actions.iter().any(|a| matches!(a, NmAction::Deactivate { active } if active == "/A/new")), "{actions:?}");
    assert!(actions.iter().any(|a| matches!(a, NmAction::BlockAutoconnect { connection } if connection == "/C/2")), "{actions:?}");
}

/// The model's thread makes the bus connection: creating the handle does not wait for it (a stuck system bus must not hold the
/// caller), and the model starts once the connection is made.
#[test]
fn the_model_connects_on_its_own_thread_and_the_caller_does_not_wait() {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let fake = Arc::new(Fake::new(fixture()));
    let bus = fake.clone();
    let started = std::time::Instant::now();
    let published = Arc::new(Published::default());
    let handle = WifiHandle::connecting(
        move || {
            gate.recv().map_err(|e| e.to_string())?;
            Ok(bus as Arc<dyn NmBus>)
        },
        Box::new(published.wake()),
        Duration::from_secs(15),
    );
    let handle = Menu { handle, published };
    assert!(started.elapsed() < Duration::from_secs(5), "the constructor returned while the connection is still blocked");
    assert!(handle.snapshot().rows.is_empty() && !handle.is_gone());
    release.send(()).unwrap();
    wait_for(&handle, |s| s.rows.len() == 3);
}

/// A connection that fails is "NetworkManager unavailable" with the reason, announced by the wake, and the handle says it is gone.
#[test]
fn a_failed_connection_is_published_as_network_manager_unavailable() {
    let published = Arc::new(Published::default());
    let handle = WifiHandle::connecting(|| Err("no system bus".to_string()), Box::new(published.wake()), Duration::from_secs(15));
    // the snapshot and "gone" are stored before the wake: at the first wake both are there to be read
    published.wait_woken(1);
    assert!(handle.is_gone(), "the wake came before the handle says it is gone");
    let s = handle.snapshot();
    assert!(s.nm_down);
    assert_eq!(s.error.as_deref(), Some("no system bus"));
}

/// The fixture while NetworkManager itself retries the saved profile "/C/1" (active "/A/retry", not the attempt's).
fn retrying_alpha(state: u32, active_state: u32) -> NmData {
    let mut data = fixture();
    data.devices[0].state = state;
    data.actives.push(NmActive { path: "/A/retry".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: active_state, ..NmActive::default() });
    data
}

fn start_held(fake: &Arc<Fake>) -> Menu {
    let handle = Menu::new(fake);
    handle.set_menu(MenuState::Open);
    handle
}

/// P454-1: the device enters prepare for NetworkManager's own retry of the saved profile before the answer of the attempt's
/// activate call; the attempt does not adopt it, and the retry reaching "activated" saves and deletes nothing.
#[test]
fn an_attempt_does_not_adopt_an_activation_it_did_not_start() {
    let fake = Arc::new(Fake { block_first: true, block_ok: true, ..Fake::new(fixture()) });
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    fake.state(retrying_alpha(40, 1), 40, 30, 0);
    fake.state(retrying_alpha(100, 2), 100, 90, 0);
    fake.wait_events_handled();
    fake.release();
    // the answer arrives after the foreign activation ended: it does not make it the attempt's
    assert_quiet(&fake, &handle, 1);
}

/// The attempt's own activation that reached "activated" before the answer of its call is the attempt's once the answer comes.
#[test]
fn an_own_activation_that_ended_before_the_answer_is_settled_by_it() {
    let fake = Arc::new(Fake { block_first: true, block_ok: true, ..Fake::new(fixture()) });
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    let trial = trying(fixture(), "Alpha");
    fake.state(trial.clone(), 40, 30, 0);
    fake.state(connected(trial), 100, 90, 0);
    assert_quiet_holding(&fake, &handle, 1, 1);
    fake.release();
    let actions = wait_actions(&fake, 2);
    assert!(matches!(&actions[1], NmAction::Persist { connection, replace: Some(old) } if connection == "/C/trial" && old == "/C/1"), "{actions:?}");
}

/// Own activation that failed before the answer of its call is the attempt's failure.
#[test]
fn an_own_activation_that_failed_before_the_answer_is_the_attempts_failure() {
    let fake = Arc::new(Fake { block_first: true, block_ok: true, ..Fake::new(fixture()) });
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    fake.state(trying(fixture(), "Alpha"), 40, 30, 0);
    // the worker reads which activation the device started when it sees prepare: the end comes only after that read
    fake.wait_activating_asked(1);
    fake.fail(fixture(), 53);
    fake.wait_events_handled();
    fake.release();
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))));
    assert_eq!(row_named(&s, "Alpha").state, WifiState::Failed("status:check_key".into()));
    assert_quiet(&fake, &handle, 1);
}

/// P454-1: a persisted trial never deletes the profile it is persisted as.
#[test]
fn a_trial_is_never_replaced_by_itself() {
    assert_eq!(live::replaceable("/C/1", Some("/C/1".into())), None);
    assert_eq!(live::replaceable("/C/trial", Some("/C/1".into())), Some("/C/1".to_string()));
    assert_eq!(live::replaceable("/C/trial", None), None);
}

/// P454-4: actions reach NetworkManager in the order the worker issued them, even when the first is slow, and the worker's own
/// loop is not held by the slow call.
#[test]
fn actions_reach_network_manager_in_the_order_they_were_issued() {
    let fake = Arc::new(Fake::blocked(fixture()));
    let handle = start_held(&fake);
    let rows = wait_for(&handle, |s| s.rows.len() == 3);
    let (beta, alpha) = (row_named(&rows, "Beta").key.clone(), row_named(&rows, "Alpha").key.clone());
    handle.command(WifiCommand::Activate { key: beta });
    wait_actions(&fake, 1);
    handle.command(WifiCommand::Activate { key: alpha });
    // the loop is free (the second command is already the news), the second action waits behind the first
    wait_for(&handle, |s| s.rows.iter().any(|r| r.name == "Alpha" && r.state == WifiState::Connecting));
    assert_quiet_holding(&fake, &handle, 1, 2);
    fake.release();
    let actions = wait_actions(&fake, 2);
    assert!(matches!(&actions[0], NmAction::Activate { connection, .. } if connection == "/C/2"), "{actions:?}");
    assert!(matches!(&actions[1], NmAction::Activate { connection, .. } if connection == "/C/1"), "{actions:?}");
}

/// The fixture with the device in `state` and no active connection (the property is not there when it is read).
fn nothing_active(state: u32) -> NmData {
    let mut data = fixture();
    data.devices[0].state = state;
    data
}

fn assert_persisted_trial(fake: &Fake) {
    let actions = wait_actions(fake, 2);
    assert!(matches!(&actions[1], NmAction::Persist { connection, replace: Some(old) } if connection == "/C/trial" && old == "/C/1"), "{actions:?}");
}

/// The read at prepare finds no active connection after the answer of the attempt's call: it is confirmed at a later state.
#[test]
fn an_empty_read_at_prepare_after_the_answer_is_confirmed_at_a_later_state() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    fake.state(nothing_active(40), 40, 30, 0);
    fake.wait_activating_asked(1);
    let trial = trying(fixture(), "Alpha");
    fake.state(trial.clone(), 50, 40, 0);
    fake.state(connected(trial), 100, 90, 0);
    assert_persisted_trial(&fake);
}

/// The same, with the answer of the call coming after the whole activation.
#[test]
fn an_empty_read_at_prepare_before_the_answer_is_confirmed_by_the_answer() {
    let fake = Arc::new(Fake { block_first: true, block_ok: true, ..Fake::new(fixture()) });
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    fake.state(nothing_active(40), 40, 30, 0);
    fake.wait_activating_asked(1);
    fake.state(connected(trying(fixture(), "Alpha")), 100, 90, 0);
    fake.wait_events_handled();
    fake.release();
    assert_persisted_trial(&fake);
}

/// The answer comes while the device is still going (nothing was read at prepare and no later event came yet): the answer asks.
#[test]
fn the_answer_of_the_call_asks_the_device_when_nothing_was_seen() {
    let fake = Arc::new(Fake { block_first: true, block_ok: true, ..Fake::new(fixture()) });
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    fake.state(nothing_active(40), 40, 30, 0);
    fake.wait_activating_asked(1);
    // the activation is now there (own path), the device is at 100 by the last event it gave
    fake.state(nothing_active(100), 100, 90, 0);
    fake.wait_activating_asked(2);
    *fake.data.lock().unwrap() = connected(trying(fixture(), "Alpha"));
    fake.release();
    assert_persisted_trial(&fake);
}

/// A new key is tried for Alpha, and before it succeeds the device goes to Beta (started elsewhere, no failure in between): Beta's
/// success neither saves Beta nor deletes Alpha's saved profile.
#[test]
fn another_network_that_succeeds_does_not_replace_the_one_a_key_was_tried_for() {
    let fake = Arc::new(Fake::new(fixture()));
    let handle = start_held(&fake);
    let key = row_named(&wait_for(&handle, |s| s.rows.len() == 3), "Alpha").key.clone();
    handle.command(WifiCommand::Rekey { key, psk: "new-key-123".into() });
    wait_actions(&fake, 1);
    calls_ended(&handle, 0);
    fake.state(trying(fixture(), "Alpha"), 40, 30, 0);
    let mut beta = fixture();
    beta.actives.push(NmActive { path: "/A/beta".into(), connection_path: "/C/2".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    fake.state(beta.clone(), 40, 50, 0);
    fake.state(connected(beta), 100, 90, 0);
    assert_quiet(&fake, &handle, 1);
}

/// Disconnecting a network that is still connecting is the end of it: no "timed out" comes later and nothing more is sent.
#[test]
fn a_disconnect_while_connecting_is_not_a_failure_later() {
    use worker::Message;
    let fake = Arc::new(Fake::new(sae_beta()));
    let (mut worker, messages, latest) = beta_by_hand(&fake);
    state_by_hand(&mut worker, &fake, beta_going(40), 40, 30);
    let key = build_rows(&sae_beta(), "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.name == "Beta").unwrap().key;
    worker.handle(Message::Command(WifiCommand::Deactivate { key }));
    worker.handle(next_done(&messages));
    // no clock orders this: the deadline has passed, and the worker looks at it when the test says so: after "Disconnect" and before
    // NetworkManager's word of the idle device (the click alone ends the attempt), and again after that word
    worker.expire_attempts();
    let mut idle = sae_beta();
    idle.devices[0].state = 30;
    state_by_hand(&mut worker, &fake, idle, 30, 50);
    worker.expire_attempts();
    let sent = calls_so_far(&mut worker, &fake);
    assert_eq!(sent.len(), 2, "{sent:?}");
    worker.publish();
    let s = latest.lock().unwrap();
    assert_eq!(s.rows.len(), 3, "{:?}", s.rows);
    assert!(!s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))), "{:?}", s.rows);
}

/// The next answer of a connect or disconnect call among the messages for a worker the test drives by hand.
fn next_done(messages: &mpsc::Receiver<worker::Message>) -> worker::Message {
    loop {
        let message = messages.recv_timeout(Duration::from_secs(10)).expect("the call was never answered");
        if matches!(message, worker::Message::Done { .. }) {
            return message;
        }
    }
}

/// "Disconnect" handled right after the answer of the connect call, before NetworkManager is read again: the click's own mark is
/// gone with the answer and the last read is older than the activation, but the network is being connected and the call is sent.
/// The worker is driven by hand, so this order is the test's own.
#[test]
fn a_disconnect_between_the_connect_answer_and_the_next_read_is_sent() {
    use worker::{Message, Worker};
    let fake = Arc::new(Fake::new(sae_beta()));
    let (tx, messages) = mpsc::channel();
    let mut worker = Worker::new(fake.clone(), tx, Arc::default(), Box::new(|| {}), Duration::from_secs(60));
    worker.handle(Message::Menu(MenuState::Open));
    worker.read();
    let key = build_rows(&sae_beta(), "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.name == "Beta").unwrap().key;
    worker.handle(Message::Command(WifiCommand::Activate { key: key.clone() }));
    let connecting = next_done(&messages);
    *fake.data.lock().unwrap() = beta_going(40);
    worker.handle(connecting);
    worker.handle(Message::Command(WifiCommand::Deactivate { key }));
    let Message::Done { result, .. } = next_done(&messages) else { unreachable!() };
    assert_eq!(result, Ok("/A/new".into()), "the answer of the disconnect; the calls sent: {:?}", fake.actions());
    let sent = fake.actions();
    assert!(matches!(&sent[1..], [NmAction::Disconnect { device }] if device == "/D/1"), "{sent:?}");
}

/// Every call that a worker driven by hand has issued so far. The calls go out in the order they were issued: one more is issued, and
/// when it has come, so have all before it.
fn calls_so_far(worker: &mut worker::Worker, fake: &Fake) -> Vec<NmAction> {
    worker.handle(worker::Message::Command(WifiCommand::SetWireless(true)));
    let mut calls = wait_actions(fake, 1);
    while !matches!(calls.last(), Some(NmAction::SetWireless(true))) {
        calls = wait_actions(fake, calls.len() + 1);
    }
    calls.pop();
    calls
}

/// "Disconnect" of Beta after its connect call was answered and NetworkManager read once more: the read says `data`, or fails with
/// `error`. The device is never seen on Beta's activation. The answer of the disconnect (the menu's own refusal makes no call and
/// is read from the row) and the calls that followed the connect.
fn disconnect_after_a_read(data: NmData, error: Option<&str>) -> (Result<String, String>, Vec<NmAction>) {
    use worker::{Message, Worker};
    let fake = Arc::new(Fake::new(sae_beta()));
    let (tx, messages) = mpsc::channel();
    let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
    let mut worker = Worker::new(fake.clone(), tx, latest.clone(), Box::new(|| {}), Duration::from_secs(60));
    worker.handle(Message::Menu(MenuState::Open));
    worker.read();
    let key = build_rows(&sae_beta(), "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.name == "Beta").unwrap().key;
    worker.handle(Message::Command(WifiCommand::Activate { key: key.clone() }));
    worker.handle(next_done(&messages));
    *fake.data.lock().unwrap() = data;
    *fake.read_error.lock().unwrap() = error.map(String::from);
    worker.read();
    worker.handle(Message::Command(WifiCommand::Deactivate { key }));
    let sent = calls_so_far(&mut worker, &fake).split_off(1);
    if !sent.is_empty() {
        let Message::Done { result, .. } = next_done(&messages) else { unreachable!() };
        return (result, sent);
    }
    // what the row says of the press stays there when the network is idle again
    *fake.data.lock().unwrap() = sae_beta();
    worker.read();
    worker.publish();
    let WifiState::Failed(refusal) = row_named(&latest.lock().unwrap(), "Beta").state.clone() else { panic!("neither a call nor a refusal") };
    (Err(refusal), sent)
}

/// Another program connected another network before the device was seen on the menu's own: once NetworkManager was read after the
/// connect call's answer, the row says what the device is on, and a "Disconnect" of the network that never started (a press from an
/// older frame of the menu) does not drop the other one. A read that failed says nothing: the attempt still answers.
#[test]
fn a_disconnect_of_a_network_that_never_started_does_not_drop_the_one_in_use() {
    let mut other = sae_beta();
    other.actives.push(NmActive { path: "/A/alpha".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    let other = connected(other);
    let (result, sent) = disconnect_after_a_read(other.clone(), None);
    assert_eq!(result, Err("Network is not active".into()), "the answer of the disconnect; the calls sent: {sent:?}");
    assert!(sent.is_empty(), "{sent:?}");
    let (result, sent) = disconnect_after_a_read(other, Some("read failed"));
    assert_eq!(result, Ok("/A/new".into()), "the answer of the disconnect; the calls sent: {sent:?}");
    assert!(matches!(&sent[..], [NmAction::Disconnect { device }] if device == "/D/1"), "{sent:?}");
}

/// Beta's activation waits in NetworkManager for the end of Alpha's: the device has not started it, and the read shows it in `state`.
fn beta_queued(state: u32) -> NmData {
    let mut data = beta_going(110);
    data.actives[0].state = state;
    data.actives.push(NmActive { path: "/A/alpha".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: 3, ..NmActive::default() });
    data
}

/// "Disconnect" of a network whose connect call was answered and whose activation the device has not started yet: the last read holds
/// that very activation, so the press is not refused, and what is ended is the activation itself. (A disconnect of the device ends
/// what the device is on, and the one that waits would go on.) An activation that is over there is not one to end.
#[test]
fn a_disconnect_of_a_network_that_waits_for_the_device_ends_its_own_activation() {
    for state in [0, 1] {
        let (result, sent) = disconnect_after_a_read(beta_queued(state), None);
        assert_eq!(result, Ok("/A/new".into()), "state {state}: the answer of the disconnect; the calls sent: {sent:?}");
        assert!(matches!(&sent[..], [NmAction::Deactivate { active }] if active == "/A/new"), "state {state}: {sent:?}");
    }
    let (result, sent) = disconnect_after_a_read(beta_queued(4), None);
    assert_eq!((result, sent.len()), (Err("Network is not active".into()), 0), "{sent:?}");
    // the read shows the device on it, connected: the device is what is disconnected, as for any network in use
    let (result, sent) = disconnect_after_a_read(connected(beta_going(100)), None);
    assert_eq!(result, Ok("/A/new".into()));
    assert!(matches!(&sent[..], [NmAction::Disconnect { device }] if device == "/D/1"), "{sent:?}");
}

/// Beta asked for from the menu of a worker the test drives by hand, its connect call answered. The deadline has come as soon as the
/// command is given, and the worker looks at it only when the test calls `expire_attempts`.
fn beta_by_hand(fake: &Arc<Fake>) -> (worker::Worker, mpsc::Receiver<worker::Message>, Arc<Mutex<WifiSnapshot>>) {
    use worker::{Message, Worker};
    let (tx, messages) = mpsc::channel();
    let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
    let mut worker = Worker::new(fake.clone(), tx, latest.clone(), Box::new(|| {}), Duration::ZERO);
    worker.handle(Message::Menu(MenuState::Open));
    worker.read();
    let data = fake.data.lock().unwrap().clone();
    let key = build_rows(&data, "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.name == "Beta").unwrap().key;
    worker.handle(Message::Command(WifiCommand::Activate { key }));
    worker.handle(next_done(&messages));
    (worker, messages, latest)
}

/// What NetworkManager says now and the device signal that comes with it, handled by a worker driven by hand, and the read after it.
fn state_by_hand(worker: &mut worker::Worker, fake: &Fake, data: NmData, new: u32, old: u32) {
    *fake.data.lock().unwrap() = data;
    worker.handle(worker::Message::Event(NmEvent::DeviceState { device: "/D/1".into(), new, old, reason: 0 }));
    worker.read();
}

/// Beta's connect call was answered, the device was never seen on it, and its deadline has come with NetworkManager saying `data`, or
/// failing with `error`: the calls that followed the connect and the picture the menu gets.
fn at_the_deadline(data: NmData, error: Option<&str>) -> (Vec<NmAction>, WifiSnapshot) {
    use worker::{Message, Worker};
    let fake = Arc::new(Fake::new(sae_beta()));
    let (tx, messages) = mpsc::channel();
    let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
    // the deadline has come as soon as the command is given: the test, not a clock, says when the worker looks at it
    let mut worker = Worker::new(fake.clone(), tx, latest.clone(), Box::new(|| {}), Duration::ZERO);
    worker.read();
    let key = build_rows(&sae_beta(), "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.name == "Beta").unwrap().key;
    worker.handle(Message::Command(WifiCommand::Activate { key }));
    worker.handle(next_done(&messages));
    *fake.data.lock().unwrap() = data;
    *fake.read_error.lock().unwrap() = error.map(String::from);
    worker.expire_attempts();
    worker.publish();
    let snapshot = latest.lock().unwrap().clone();
    (calls_so_far(&mut worker, &fake).split_off(1), snapshot)
}

/// The deadline of an attempt the device never started: NetworkManager is asked whether its activation still exists. One that is gone
/// was replaced by another network: nothing timed out and there is nothing to deactivate. One that is there is given up on, and so is
/// one NetworkManager does not answer about.
#[test]
fn an_attempt_whose_activation_is_gone_ends_without_a_word_at_its_deadline() {
    let mut other = sae_beta();
    other.actives.push(NmActive { path: "/A/alpha".into(), connection_path: "/C/1".into(), device_path: "/D/1".into(), state: 1, ..NmActive::default() });
    let (sent, s) = at_the_deadline(connected(other), None);
    assert!(sent.is_empty() && s.last_failure.is_none(), "{sent:?}, {:?}", s.last_failure);
    assert!(!s.rows.iter().any(|r| matches!(r.state, WifiState::Failed(_))), "{:?}", s.rows);
    for (data, error) in [(beta_queued(0), None), (sae_beta(), Some("read failed"))] {
        let (sent, s) = at_the_deadline(data, error);
        assert!(matches!(&sent[..], [NmAction::Deactivate { active }] if active == "/A/new"), "{error:?}: {sent:?}");
        assert!(s.last_failure.as_ref().is_some_and(|f| f.timeout && f.ssid == "Beta"), "{error:?}: {:?}", s.last_failure);
    }
}

/// "Disconnect" of Alpha, which is not in use (a press from an older frame of the menu), while a new network the user asked for is on
/// its way: the press is refused on Alpha's row and takes nothing from the other network, whose trial profile is kept once it has
/// connected. Neither the attempt nor the answer it may still wait for is touched.
#[test]
fn a_refused_disconnect_leaves_the_attempt_in_progress_alone() {
    use worker::{Message, Worker};
    for answered in [true, false] {
        let fake = Arc::new(Fake::new(with_gamma()));
        let (tx, messages) = mpsc::channel();
        let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
        let mut worker = Worker::new(fake.clone(), tx, latest.clone(), Box::new(|| {}), Duration::from_secs(60));
        worker.handle(Message::Menu(MenuState::Open));
        worker.read();
        let rows = build_rows(&with_gamma(), "", &HashMap::new(), &HashSet::new());
        let key = |name: &str| rows.iter().find(|r| r.name == name).unwrap().key.clone();
        worker.handle(Message::Command(WifiCommand::AddAndActivate { key: key("Gamma"), psk: "right-key-123".into() }));
        let answer = next_done(&messages);
        let disconnect = Message::Command(WifiCommand::Deactivate { key: key("Alpha") });
        for message in if answered { [answer, disconnect] } else { [disconnect, answer] } {
            worker.handle(message);
        }
        let trial = trying(with_gamma(), "Gamma");
        for (data, new, old) in [(trial.clone(), 40, 30), (trial.clone(), 50, 40), (trial.clone(), 70, 50), (connected(trial), 100, 90)] {
            *fake.data.lock().unwrap() = data;
            worker.handle(Message::Event(NmEvent::DeviceState { device: "/D/1".into(), new, old, reason: 0 }));
        }
        let sent = calls_so_far(&mut worker, &fake);
        assert!(matches!(&sent[1..], [NmAction::Persist { connection, replace: None }] if connection == "/C/trial"), "answered {answered}: {sent:?}");
        worker.publish();
        assert_eq!(row_named(&latest.lock().unwrap(), "Alpha").state, WifiState::Failed("Network is not active".into()), "answered {answered}");
    }
}

/// The same for the radio turned off while a network is connecting.
#[test]
fn the_radio_turned_off_while_connecting_is_not_a_failure_later() {
    let fake = Arc::new(Fake::new(sae_beta()));
    let (mut worker, _messages, _latest) = beta_by_hand(&fake);
    state_by_hand(&mut worker, &fake, beta_going(40), 40, 30);
    worker.handle(worker::Message::Command(WifiCommand::SetWireless(false)));
    // no clock orders this: the radio's command is handled by now, and only then does the worker look at the deadline, which has passed
    worker.expire_attempts();
    let sent = calls_so_far(&mut worker, &fake);
    assert_eq!(sent.len(), 2, "{sent:?}");
}

/// The executor's thread is gone: the command is not left "connecting" and the menu says why.
#[test]
fn a_command_that_cannot_be_sent_is_not_left_connecting() {
    let fake = Arc::new(Fake { panic_first: true, ..Fake::new(fixture()) });
    let handle = start_held(&fake);
    let rows = wait_for(&handle, |s| s.rows.len() == 3);
    handle.command(WifiCommand::Activate { key: row_named(&rows, "Beta").key.clone() });
    wait_actions(&fake, 1);
    fake.wait_executor_gone();
    handle.command(WifiCommand::Activate { key: row_named(&rows, "Alpha").key.clone() });
    let s = wait_for(&handle, |s| s.rows.iter().any(|r| r.name == "Alpha" && matches!(r.state, WifiState::Failed(_))));
    assert_ne!(row_named(&s, "Alpha").state, WifiState::Connecting);
}
