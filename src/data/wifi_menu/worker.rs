//! The model's thread: it owns NetworkManager's picture, sends the menu's commands and keeps the scan going while the menu is
//! open (`networkmodel.cpp:202-345`, `handler.cpp:686-751`).
//!
//! Rules of this thread:
//! - NetworkManager is read only while the menu is visible, once per burst of its signals (every message waiting in the queue
//!   is taken first; one read answers them all). A closed menu costs nothing: the signals are only remembered as "changed".
//! - One connect/disconnect per device is the current one (a generation number): the answer of an older one changes nothing.
//! - What NetworkManager says about a connection wins over what the menu asked for.
//! - A failure stays on its row until the user starts something else, the network connects, or the menu closes.
//! - "Scanning" lasts from the request until the device reports a scan newer than the request (or [`SCAN_WAIT`]); the request's
//!   time is when it was sent, and its answer is checked against the last read (which may already show the newer scan).

use super::*;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use crate::log;

/// A scan that never reports its end is no longer shown as running after this long.
const SCAN_WAIT: Duration = Duration::from_secs(15);

pub struct WifiHandle {
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<WifiSnapshot>>,
}

enum Message {
    Command(WifiCommand),
    Visible(bool),
    Editing(bool),
    Filter(String),
    /// NetworkManager (or BlueZ) signalled a change.
    Event,
    /// A connect/disconnect was answered.
    Done { device: String, key: WifiRowKey, generation: u64, result: Result<String, String> },
    /// A switch (radio, airplane, hotspot) was answered.
    Switched(Result<(), String>),
    /// A scan request was answered; `asked` is when it was sent.
    ScanDone { device: String, asked: Instant, result: Result<String, String> },
    /// NetworkManager answered GetSecrets for this profile: the key, or none.
    SavedKey { connection: String, result: Result<Option<String>, String> },
}

/// The saved key of the shown network, by its profile's path. It lives only while that network's details are shown.
#[derive(Clone, PartialEq, Eq)]
enum KeyState {
    Idle,
    Asking(String),
    Known(String, String),
    Missing(String),
}

impl KeyState {
    fn connection(&self) -> Option<&str> {
        match self {
            KeyState::Idle => None,
            KeyState::Asking(c) | KeyState::Known(c, _) | KeyState::Missing(c) => Some(c),
        }
    }
}

impl WifiHandle {
    /// Start the model on its own thread; `wake` is called after every new snapshot.
    pub fn new(bus: Arc<dyn NmBus>, wake: Box<dyn Fn() + Send>) -> Self {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
        let (worker_latest, worker_tx) = (Arc::clone(&latest), tx.clone());
        thread::spawn(move || Worker::new(bus, worker_tx, worker_latest, wake).run(rx));
        Self { tx, latest }
    }

    /// The latest published picture, without a bus call.
    pub fn snapshot(&self) -> WifiSnapshot {
        self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn command(&self, command: WifiCommand) {
        let _ = self.tx.send(Message::Command(command));
    }

    /// The menu is open: NetworkManager is read and scanned at stock's cadence.
    pub fn set_visible(&self, visible: bool) {
        let _ = self.tx.send(Message::Visible(visible));
    }

    /// A key is being typed: the rows and the scan stand still (`networkmodel.cpp:172-202`).
    pub fn set_editing(&self, editing: bool) {
        let _ = self.tx.send(Message::Editing(editing));
    }

    pub fn set_filter(&self, filter: String) {
        let _ = self.tx.send(Message::Filter(filter));
    }
}

struct Worker {
    bus: Arc<dyn NmBus>,
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<WifiSnapshot>>,
    wake: Box<dyn Fn() + Send>,
    raw: NmData,
    read_at: Instant,
    filter: String,
    visible: bool,
    editing: bool,
    /// NetworkManager changed since the last read.
    changed: bool,
    errors: HashMap<WifiRowKey, String>,
    pending: HashSet<WifiRowKey>,
    pending_by_device: HashMap<String, WifiRowKey>,
    generations: HashMap<String, u64>,
    next_scan: Instant,
    /// The user asked for a scan: the next one is sent without waiting for the cadence.
    scan_now: bool,
    last_requested: HashMap<String, Instant>,
    scan_in_flight: HashSet<String>,
    /// Scans NetworkManager accepted and has not finished yet: device -> when it was asked.
    scan_wait: HashMap<String, Instant>,
    global_error: Option<String>,
    /// Airplane mode remembers whether Bluetooth was on, to bring it back (`BLUETOOTH_WAS_ON`).
    bluetooth_was_on: bool,
    /// The connected network whose details the menu shows (`WifiCommand::ShowSavedKey`).
    key_shown: Option<WifiRowKey>,
    key: KeyState,
}

impl Worker {
    fn new(bus: Arc<dyn NmBus>, tx: mpsc::Sender<Message>, latest: Arc<Mutex<WifiSnapshot>>, wake: Box<dyn Fn() + Send>) -> Worker {
        Worker {
            bus,
            tx,
            latest,
            wake,
            raw: NmData::default(),
            read_at: Instant::now(),
            filter: String::new(),
            visible: false,
            editing: false,
            changed: false,
            errors: HashMap::new(),
            pending: HashSet::new(),
            pending_by_device: HashMap::new(),
            generations: HashMap::new(),
            next_scan: Instant::now(),
            scan_now: false,
            last_requested: HashMap::new(),
            scan_in_flight: HashSet::new(),
            scan_wait: HashMap::new(),
            global_error: None,
            bluetooth_was_on: true,
            key_shown: None,
            key: KeyState::Idle,
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Message>) {
        let (events, event_rx) = mpsc::channel();
        let (event_bus, event_tx) = (Arc::clone(&self.bus), self.tx.clone());
        // Two threads, because `subscribe` may stay in its call for as long as the bus lives (the system bus adapter reads the
        // signal stream there): one listens, the other hands every signal to the model while the first is still listening.
        // (Forwarding only after `subscribe` returned never forwarded a live signal: the menu learned of a change only at its
        // next opening.) The forwarder ends when the listener is gone and with the model.
        thread::spawn(move || {
            if let Err(error) = event_bus.subscribe(events) {
                log::error("wifi-menu", &[("state", "listen-failed"), ("error", &error)]);
            }
        });
        thread::spawn(move || {
            while event_rx.recv().is_ok() {
                if event_tx.send(Message::Event).is_err() {
                    break;
                }
            }
        });
        self.read();
        self.publish();
        loop {
            match rx.recv_timeout(self.sleep()) {
                Ok(message) => self.handle(message),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            // everything already waiting is taken before NetworkManager is asked: one read answers a burst of signals
            while let Ok(message) = rx.try_recv() {
                self.handle(message);
            }
            if self.changed && self.visible {
                self.read();
            }
            self.saved_key();
            self.scan_wait.retain(|_, asked| asked.elapsed() < SCAN_WAIT);
            if self.visible && !self.editing && (self.scan_now || Instant::now() >= self.next_scan) {
                self.scan();
            }
            if !self.editing {
                self.publish();
            }
        }
    }

    /// How long the thread may sleep: until the next scan or the end of a scan's wait while the menu is open; else until a message.
    fn sleep(&self) -> Duration {
        if !self.visible {
            return Duration::from_secs(3600);
        }
        let now = Instant::now();
        let scan = if self.editing { Duration::from_secs(3600) } else { self.next_scan.saturating_duration_since(now) };
        let wait = self.scan_wait.values().map(|asked| (*asked + SCAN_WAIT).saturating_duration_since(now)).min().unwrap_or(Duration::from_secs(3600));
        scan.min(wait)
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Visible(true) => {
                self.visible = true;
                self.changed = true;
                self.next_scan = Instant::now();
            }
            Message::Visible(false) => {
                self.visible = false;
                self.scan_now = false;
                self.scan_wait.clear();
                self.errors.clear();
                self.global_error = None;
                self.key_shown = None;
            }
            Message::Editing(editing) => {
                self.editing = editing;
                if !editing && self.visible {
                    self.next_scan = Instant::now();
                }
            }
            Message::Filter(filter) => self.filter = filter,
            Message::Event => self.changed = true,
            Message::Command(command) => self.command(command),
            Message::Done { device, key, generation, result } => {
                if self.generations.get(&device).copied() == Some(generation) {
                    self.pending.remove(&key);
                    self.pending_by_device.remove(&device);
                    if let Err(error) = result {
                        self.errors.insert(key, error);
                    }
                }
                self.changed = true;
            }
            Message::Switched(result) => {
                self.global_error = result.err();
                self.changed = true;
            }
            Message::ScanDone { device, asked, result } => {
                self.scan_in_flight.remove(&device);
                match result {
                    // the scan was asked at its request, and the last read may already show it over (its answer can come after the
                    // read that saw NetworkManager's new `LastScan`): only a scan the last read has not seen end is waited for
                    Ok(_) => {
                        if !scan_over(&self.raw, self.read_at, &device, asked) {
                            self.scan_wait.insert(device, asked);
                        }
                    }
                    // NetworkManager refuses a scan right after another: asked again shortly
                    Err(_) if self.visible => self.next_scan = Instant::now() + Duration::from_secs(2),
                    Err(_) => {}
                }
            }
            Message::SavedKey { connection, result } => {
                // the answer of the request still wanted; one that comes after the details closed is dropped with its key
                if self.key != KeyState::Asking(connection.clone()) {
                    return;
                }
                self.key = match result {
                    Ok(Some(value)) => KeyState::Known(connection, value),
                    Ok(None) => {
                        log::info("wifi-menu", &[("state", "no-saved-key"), ("connection", &connection)]);
                        KeyState::Missing(connection)
                    }
                    Err(error) => {
                        log::error("wifi-menu", &[("state", "saved-key-failed"), ("connection", &connection), ("error", &error)]);
                        KeyState::Missing(connection)
                    }
                };
            }
        }
    }

    /// The saved key follows what is shown: asked once when the shown network is connected and its profile keeps a key,
    /// forgotten as soon as it is not shown (another network, the details closed, the menu closed, the network gone).
    fn saved_key(&mut self) {
        let wanted = self.key_shown.as_ref().filter(|_| self.visible).and_then(|key| {
            let profile = self.raw.profiles.iter().find(|p| p.path == key.connection_path)?;
            let connected = self.raw.actives.iter().any(|a| a.connection_path == profile.path && a.device_path == key.ap_path && a.state == 2);
            connected.then(|| profile.secret_key.clone().map(|name| (profile.path.clone(), name)))?
        });
        let Some((connection, name)) = wanted else {
            self.key = KeyState::Idle;
            return;
        };
        if self.key.connection() == Some(connection.as_str()) {
            return;
        }
        self.key = KeyState::Asking(connection.clone());
        let (bus, tx) = (Arc::clone(&self.bus), self.tx.clone());
        thread::spawn(move || {
            let result = bus.security_secrets(&connection).map(|secrets| secret_value(&secrets, &name));
            let _ = tx.send(Message::SavedKey { connection, result });
        });
    }

    fn command(&mut self, command: WifiCommand) {
        match command {
            WifiCommand::RequestScan => {
                if self.visible && !self.editing {
                    self.scan_now = true;
                }
            }
            WifiCommand::SetWireless(enabled) => self.switch(vec![NmAction::SetWireless(enabled)]),
            WifiCommand::SetAirplane(on) => {
                // `build_airplane_commands`: on = every radio and Bluetooth off; off = Wi-Fi on, and Bluetooth if it was on before
                let actions = if on {
                    self.bluetooth_was_on = self.raw.bluetooth_powered == Some(true);
                    let mut all = vec![NmAction::SetWireless(false), NmAction::SetWwan(false)];
                    if self.raw.bluetooth_powered.is_some() {
                        all.push(NmAction::SetBluetooth(false));
                    }
                    all
                } else {
                    let mut all = vec![NmAction::SetWireless(true)];
                    if self.bluetooth_was_on && self.raw.bluetooth_powered.is_some() {
                        all.push(NmAction::SetBluetooth(true));
                    }
                    all
                };
                self.switch(actions);
            }
            WifiCommand::ShowSavedKey(key) => self.key_shown = key,
            WifiCommand::SetHotspot(wanted) => match hotspot::plan(&self.raw, wanted, hotspot::new_password) {
                Ok(steps) => {
                    let (bus, tx) = (Arc::clone(&self.bus), self.tx.clone());
                    thread::spawn(move || {
                        let _ = tx.send(Message::Switched(hotspot::run(bus.as_ref(), steps)));
                    });
                }
                Err(error) => self.global_error = Some(error),
            },
            WifiCommand::Activate { ref key } | WifiCommand::AddAndActivate { ref key, .. } | WifiCommand::Rekey { ref key, .. } | WifiCommand::Deactivate { ref key } => {
                let key = key.clone();
                let Some(row) = build_rows(&self.raw, "", &self.errors, &self.pending).into_iter().find(|r| r.key == key) else { return };
                let device = row.device_path.clone();
                let generation = *self.generations.entry(device.clone()).and_modify(|n| *n += 1).or_insert(1);
                // the user starts something else: what failed before is no longer the news
                self.errors.clear();
                if let Some(previous) = self.pending_by_device.insert(device.clone(), key.clone()) {
                    self.pending.remove(&previous);
                }
                if !matches!(command, WifiCommand::Deactivate { .. }) {
                    self.pending.insert(key.clone());
                }
                let action = command_action(&command, &row, &self.raw);
                let (bus, tx) = (Arc::clone(&self.bus), self.tx.clone());
                thread::spawn(move || {
                    let result = action.and_then(|action| bus.action(action));
                    let _ = tx.send(Message::Done { device, key, generation, result });
                });
            }
        }
    }

    /// Send switch-like actions in order on their own thread; the first failure is the menu's error line.
    fn switch(&mut self, actions: Vec<NmAction>) {
        let (bus, tx) = (Arc::clone(&self.bus), self.tx.clone());
        thread::spawn(move || {
            let mut result = Ok(());
            for action in actions {
                if let Err(error) = bus.action(action)
                    && result.is_ok()
                {
                    result = Err(error);
                }
            }
            let _ = tx.send(Message::Switched(result));
        });
    }

    /// Ask NetworkManager for its picture and draw the conclusions a change allows.
    fn read(&mut self) {
        self.changed = false;
        let before = std::mem::take(&mut self.raw);
        match self.bus.read() {
            Ok(data) => self.raw = data,
            Err(error) => {
                self.raw = before;
                // said once per text: the menu keeps the last picture it could read, and the journal says why
                if self.global_error.as_deref() != Some(error.as_str()) {
                    log::error("wifi-menu", &[("state", "read-failed"), ("error", &error)]);
                }
                self.global_error = Some(error);
                return;
            }
        }
        self.read_at = Instant::now();
        // an activation that was on its way and is gone without becoming active has failed: the device says why
        for gone in before.actives.iter().filter(|a| a.state == 1 && !self.raw.actives.iter().any(|now| now.path == a.path)) {
            let reason = self.raw.devices.iter().find(|d| d.path == gone.device_path).map_or(0, |d| d.reason);
            if !is_failure(reason) {
                continue;
            }
            if let Some(row) = build_rows(&before, "", &HashMap::new(), &HashSet::new()).into_iter().find(|r| r.saved_connection_path.as_deref() == Some(&gone.connection_path) && r.device_path == gone.device_path) {
                self.errors.insert(row.key, reason_code(reason));
            }
        }
        // a network that is connected has no failure to show
        let connected: Vec<WifiRowKey> = build_rows(&self.raw, "", &HashMap::new(), &HashSet::new()).into_iter().filter(|r| r.state == WifiState::Connected).map(|r| r.key).collect();
        for key in connected {
            self.errors.remove(&key);
            self.pending.remove(&key);
        }
        // a scan is over when the device's last scan is newer than the request
        let (raw, read_at) = (&self.raw, self.read_at);
        self.scan_wait.retain(|path, asked| raw.devices.iter().any(|d| &d.path == path) && !scan_over(raw, read_at, path, *asked));
    }

    /// `handler.cpp:686-751` `requestScan`: every Wi-Fi device that may scan is asked, not more often than [`SCAN_LIMIT`]
    /// unless the user asked.
    fn scan(&mut self) {
        let forced = std::mem::take(&mut self.scan_now);
        let mut scheduled = Instant::now() + SCAN_INTERVAL;
        if self.raw.wireless_enabled && self.raw.hardware_enabled {
            for device in &self.raw.devices {
                if device.state == 20 || self.scan_in_flight.contains(&device.path) {
                    continue;
                }
                let now = Instant::now();
                if !forced {
                    let since_asked = self.last_requested.get(&device.path).map_or(SCAN_LIMIT, |t| now.duration_since(*t));
                    let since_scan = if device.last_scan_ms >= 0 { Duration::from_millis(device.last_scan_ms as u64) + self.read_at.elapsed() } else { SCAN_LIMIT };
                    if since_asked < SCAN_LIMIT || since_scan < SCAN_LIMIT {
                        scheduled = scheduled.min(now + SCAN_LIMIT.saturating_sub(since_asked.min(since_scan)));
                        continue;
                    }
                }
                self.last_requested.insert(device.path.clone(), now);
                self.scan_in_flight.insert(device.path.clone());
                let (bus, tx, path) = (Arc::clone(&self.bus), self.tx.clone(), device.path.clone());
                thread::spawn(move || {
                    let result = bus.action(NmAction::RequestScan { device: path.clone() });
                    let _ = tx.send(Message::ScanDone { device: path, asked: now, result });
                });
            }
        }
        self.next_scan = scheduled;
    }

    /// Publish a new snapshot and wake the menu, when it differs from the last one.
    fn publish(&self) {
        let mut snapshot = snapshot_of(&self.raw, &self.filter, &self.errors, &self.pending, self.visible && !(self.scan_in_flight.is_empty() && self.scan_wait.is_empty()), &self.global_error);
        with_saved_key(&mut snapshot, &self.key);
        let mut lock = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *lock != snapshot {
            *lock = snapshot;
            drop(lock);
            (self.wake)();
        }
    }
}

/// The read taken at `read_at` shows the device's scan asked at `asked` as over: NetworkManager's `LastScan` (its age at the read)
/// is not older than the request. A device that never scanned (`-1`) or is gone has not finished it.
fn scan_over(raw: &NmData, read_at: Instant, device: &str, asked: Instant) -> bool {
    raw.devices.iter().find(|d| d.path == device).is_some_and(|d| {
        d.last_scan_ms >= 0 && read_at.checked_sub(Duration::from_millis(d.last_scan_ms as u64)).is_some_and(|scanned| scanned >= asked)
    })
}

/// The shown network's row gets its key, or loses the line when NetworkManager gave none.
fn with_saved_key(snapshot: &mut WifiSnapshot, key: &KeyState) {
    let (connection, value) = match key {
        KeyState::Known(c, v) => (c, SavedKey::Known(v.clone())),
        KeyState::Missing(c) => (c, SavedKey::None),
        KeyState::Idle | KeyState::Asking(_) => return,
    };
    for row in snapshot.rows.iter_mut().filter(|r| r.saved_connection_path.as_ref() == Some(connection) && r.saved_key == SavedKey::Expected) {
        row.saved_key = value.clone();
    }
}

/// The menu's picture of NetworkManager's.
pub(super) fn snapshot_of(raw: &NmData, filter: &str, errors: &HashMap<WifiRowKey, String>, pending: &HashSet<WifiRowKey>, scanning: bool, error: &Option<String>) -> WifiSnapshot {
    WifiSnapshot {
        wireless_enabled: raw.wireless_enabled,
        hardware_enabled: raw.hardware_enabled,
        // `parse_airplane_state`: Wi-Fi off and Bluetooth off
        airplane: Some(!raw.wireless_enabled && raw.bluetooth_powered != Some(true)),
        rows: build_rows(raw, filter, errors, pending),
        scanning,
        error: error.clone(),
        hotspot: hotspot::row(raw),
    }
}

/// `handler.cpp:207,293-371,479`: the exact objects of a row's action — the profile, the device and the access point, or the
/// device; never a search by name.
fn command_action(command: &WifiCommand, row: &WifiRow, raw: &NmData) -> Result<NmAction, String> {
    match command {
        WifiCommand::Activate { .. } => row
            .saved_connection_path
            .as_ref()
            .map(|connection| NmAction::Activate { connection: connection.clone(), device: row.device_path.clone(), ap: row.ap_path.clone() })
            .ok_or_else(|| "Network is not saved".into()),
        WifiCommand::AddAndActivate { psk, .. } => {
            if row.saved_connection_path.is_some() {
                return Err("Network is already saved".into());
            }
            let ap = raw.devices.iter().find(|d| d.path == row.device_path).and_then(|d| d.aps.iter().find(|a| a.path == row.ap_path)).ok_or_else(|| "Access point disappeared".to_string())?;
            Ok(NmAction::AddAndActivate { settings: new_connection_settings(&ap.ssid, row.security, ap.mode, psk)?, device: row.device_path.clone(), ap: row.ap_path.clone() })
        }
        WifiCommand::Rekey { psk, .. } => {
            if !matches!(row.security, SecurityType::Wep | SecurityType::WpaPsk | SecurityType::Sae) {
                return Err("Network does not use a typed key".into());
            }
            let connection = row.saved_connection_path.as_ref().ok_or_else(|| "Network is not saved".to_string())?;
            Ok(NmAction::Rekey { connection: connection.clone(), device: row.device_path.clone(), psk: psk.clone() })
        }
        WifiCommand::Deactivate { .. } => {
            if !row.is_active && row.state != WifiState::Connecting && row.state != WifiState::Deactivating {
                return Err("Network is not active".into());
            }
            Ok(NmAction::Disconnect { device: row.device_path.clone() })
        }
        _ => Err("not a row's command".into()),
    }
}
