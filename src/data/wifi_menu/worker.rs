//! Worker thread, command dispatch, and scan cadence.
use super::*;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

/// `handler.cpp:686-751`: thread-owned state and signal/command channels.
pub struct WifiHandle {
    tx: mpsc::Sender<WorkerMessage>,
    latest: Arc<Mutex<WifiSnapshot>>,
}

enum WorkerMessage {
    Command(WifiCommand),
    Visible(bool),
    Editing(bool),
    Filter(String),
    Event,
    Done {
        device: String,
        key: Option<WifiRowKey>,
        generation: u64,
        result: Result<(), String>,
    },
    ScanDone {
        device: String,
        result: Result<(), String>,
    },
}

/// `networkmodel.cpp:202-345` and `handler.cpp:686-751`: one worker; D-Bus never blocks the UI caller.
impl WifiHandle {
    /// `networkmodel.cpp:202-345`: start the model on its own thread and subscribe to NM signals.
    pub fn new(bus: Arc<dyn NmBus>, wake: Box<dyn Fn() + Send>) -> Self {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(WifiSnapshot::default()));
        let worker_latest = Arc::clone(&latest);
        let worker_tx = tx.clone();
        thread::spawn(move || worker(bus, rx, worker_tx, worker_latest, wake));
        Self { tx, latest }
    }

    /// `networkmodel.cpp:31-108`: return the latest published model without a bus call.
    pub fn snapshot(&self) -> WifiSnapshot {
        self.latest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `handler.cpp:106,270,474,600,686`: enqueue the exact stock action.
    pub fn command(&self, command: WifiCommand) {
        let _ = self.tx.send(WorkerMessage::Command(command));
    }

    /// `handler.cpp:686-751`: visible popup starts stock's scan cadence.
    pub fn set_visible(&self, visible: bool) {
        let _ = self.tx.send(WorkerMessage::Visible(visible));
    }

    /// `networkmodel.cpp:172-202`, `handler.cpp:686-751`: defer model updates and scans while a password field is open.
    pub fn set_editing(&self, editing: bool) {
        let _ = self.tx.send(WorkerMessage::Editing(editing));
    }

    /// `appletproxymodel.cpp:27-51`: case-insensitive ItemUniqueName search.
    pub fn set_filter(&self, filter: String) {
        let _ = self.tx.send(WorkerMessage::Filter(filter));
    }
}

/// `networkmodel.cpp:202-345`, `handler.cpp:686-751`: event-driven model and scan scheduler.
fn worker(
    bus: Arc<dyn NmBus>,
    rx: mpsc::Receiver<WorkerMessage>,
    tx: mpsc::Sender<WorkerMessage>,
    latest: Arc<Mutex<WifiSnapshot>>,
    wake: Box<dyn Fn() + Send>,
) {
    let (events, event_rx) = mpsc::channel();
    let event_bus = Arc::clone(&bus);
    let event_tx = tx.clone();
    thread::spawn(move || {
        if event_bus.subscribe(events).is_ok() {
            while event_rx.recv().is_ok() {
                if event_tx.send(WorkerMessage::Event).is_err() {
                    break;
                }
            }
        }
    });
    let mut raw = NmData::default();
    let mut filter = String::new();
    let mut visible = false;
    let mut editing = false;
    let mut errors = HashMap::new();
    let mut pending = HashSet::new();
    let mut pending_by_device: HashMap<String, WifiRowKey> = HashMap::new();
    let mut generations: HashMap<String, u64> = HashMap::new();
    let mut next_scan = Instant::now();
    let mut last_requested: HashMap<String, Instant> = HashMap::new();
    let mut scan_in_flight = HashSet::new();
    let mut scanning = false;
    let mut global_error = None;
    let refresh = |raw: &mut NmData, global_error: &mut Option<String>| match bus.read() {
        Ok(data) => {
            *raw = data;
            *global_error = None;
        }
        Err(e) => *global_error = Some(e),
    };
    refresh(&mut raw, &mut global_error);
    let mut read_at = Instant::now();
    publish(
        &raw,
        &filter,
        &errors,
        &pending,
        scanning,
        &global_error,
        &latest,
        &wake,
    );
    loop {
        let timeout = if visible {
            next_scan.saturating_duration_since(Instant::now())
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(timeout) {
            Ok(WorkerMessage::Visible(v)) => {
                visible = v;
                if v {
                    next_scan = Instant::now();
                } else {
                    scanning = false;
                }
            }
            Ok(WorkerMessage::Editing(v)) => {
                editing = v;
                if !v && visible {
                    next_scan = Instant::now();
                }
            }
            Ok(WorkerMessage::Filter(f)) => filter = f,
            Ok(WorkerMessage::Event) => {
                let before = raw.clone();
                refresh(&mut raw, &mut global_error);
                read_at = Instant::now();
                // A prior failure must not keep overriding a recovered NM state.
                let failed_keys: HashSet<_> = build_rows(&raw, "", &HashMap::new(), &HashSet::new())
                    .into_iter()
                    .filter(|row| {
                        raw.devices.iter().any(|device| {
                            device.path == row.device_path && device.state == 120
                        })
                    })
                    .map(|row| row.key)
                    .collect();
                errors.retain(|key, _| failed_keys.contains(key));
                for active in &before.actives {
                    if active.state != 1 || raw.actives.iter().any(|a| a.path == active.path) {
                        continue;
                    }
                    let reason = raw
                        .devices
                        .iter()
                        .find(|d| d.path == active.device_path)
                        .map_or(active.reason, |d| d.reason);
                    if reason == 0 {
                        continue;
                    }
                    if let Some(row) = build_rows(&before, "", &HashMap::new(), &HashSet::new())
                        .into_iter()
                        .find(|r| {
                            r.saved_connection_path.as_deref() == Some(&active.connection_path)
                                && r.device_path == active.device_path
                        })
                    {
                        errors.insert(row.key, format!("NetworkManager reason {reason}"));
                    }
                }
            }
            Ok(WorkerMessage::Command(WifiCommand::RequestScan)) => {
                if visible && !editing {
                    next_scan = Instant::now();
                }
            }
            Ok(WorkerMessage::Command(WifiCommand::SetWireless(enabled))) => {
                let call_bus = Arc::clone(&bus);
                let call_tx = tx.clone();
                thread::spawn(move || {
                    let result = call_bus.action(NmAction::SetWireless(enabled));
                    let _ = call_tx.send(WorkerMessage::Done {
                        device: String::new(),
                        key: None,
                        generation: 0,
                        result,
                    });
                });
            }
            // wired in the next step of this work (hotspot.rs, airplane): the menu is not installed before that
            Ok(WorkerMessage::Command(WifiCommand::SetAirplane(_) | WifiCommand::SetHotspot(_))) => {}
            Ok(WorkerMessage::Command(command)) => {
                let key = match &command {
                    WifiCommand::Activate { key }
                    | WifiCommand::AddAndActivate { key, .. }
                    | WifiCommand::Deactivate { key } => key,
                    _ => unreachable!(),
                };
                if let Some(row) = build_rows(&raw, "", &errors, &pending)
                    .into_iter()
                    .find(|r| &r.key == key)
                {
                    let device = row.device_path.clone();
                    let generation = generations
                        .entry(device.clone())
                        .and_modify(|n| *n += 1)
                        .or_insert(1);
                    let generation = *generation;
                    errors.remove(key);
                    if let Some(previous) = pending_by_device.insert(device.clone(), key.clone()) {
                        pending.remove(&previous);
                    }
                    pending.insert(key.clone());
                    let action = command_action(&command, &row, &raw);
                    let call_tx = tx.clone();
                    let call_bus = Arc::clone(&bus);
                    let key = key.clone();
                    thread::spawn(move || {
                        let result = action.and_then(|action| call_bus.action(action));
                        let _ = call_tx.send(WorkerMessage::Done {
                            device,
                            key: Some(key),
                            generation,
                            result,
                        });
                    });
                }
            }
            Ok(WorkerMessage::Done {
                device,
                key,
                generation,
                result,
            }) => {
                if key.is_none() || generations.get(&device).copied() == Some(generation) {
                    let error = result.err();
                    if let Some(key) = &key {
                        pending.remove(key);
                        pending_by_device.remove(&device);
                        if let Some(e) = &error {
                            errors.insert(key.clone(), e.clone());
                        }
                    }
                    refresh(&mut raw, &mut global_error);
                    read_at = Instant::now();
                    if key.is_none()
                        && let Some(e) = error
                    {
                        global_error = Some(e);
                    }
                }
            }
            Ok(WorkerMessage::ScanDone { device, result }) => {
                scan_in_flight.remove(&device);
                scanning = visible && !scan_in_flight.is_empty();
                if result.is_err() && visible {
                    next_scan = Instant::now() + Duration::from_secs(2);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut scheduled = Instant::now() + SCAN_INTERVAL;
                if visible && !editing && raw.wireless_enabled && raw.hardware_enabled {
                    for device in &raw.devices {
                        if device.state == 20 {
                            continue;
                        }
                        if scan_in_flight.contains(&device.path) {
                            continue;
                        }
                        let now = Instant::now();
                        let since_last = last_requested
                            .get(&device.path)
                            .map_or(SCAN_LIMIT, |t| now.duration_since(*t));
                        let since_nm = if device.last_scan_ms >= 0 {
                            Duration::from_millis(device.last_scan_ms as u64) + read_at.elapsed()
                        } else {
                            SCAN_LIMIT
                        };
                        if since_last < SCAN_LIMIT || since_nm < SCAN_LIMIT {
                            scheduled = scheduled
                                .min(now + SCAN_LIMIT.saturating_sub(since_last.min(since_nm)));
                            continue;
                        }
                        last_requested.insert(device.path.clone(), now);
                        scan_in_flight.insert(device.path.clone());
                        scanning = true;
                        let call_bus = Arc::clone(&bus);
                        let call_tx = tx.clone();
                        let path = device.path.clone();
                        thread::spawn(move || {
                            let result = call_bus.action(NmAction::RequestScan {
                                device: path.clone(),
                            });
                            let _ = call_tx.send(WorkerMessage::ScanDone {
                                device: path,
                                result,
                            });
                        });
                    }
                }
                next_scan = scheduled;
            }
        }
        if !editing {
            publish(
                &raw,
                &filter,
                &errors,
                &pending,
                scanning,
                &global_error,
                &latest,
                &wake,
            );
        }
    }
}

/// `handler.cpp:207,293-371,479`: select C,D,AP or D, never an SSID lookup.
fn command_action(command: &WifiCommand, row: &WifiRow, raw: &NmData) -> Result<NmAction, String> {
    match command {
        WifiCommand::Activate { .. } => row
            .saved_connection_path
            .as_ref()
            .map(|connection| NmAction::Activate {
                connection: connection.clone(),
                device: row.device_path.clone(),
                ap: row.ap_path.clone(),
            })
            .ok_or_else(|| "Network is not saved".into()),
        WifiCommand::AddAndActivate { psk, .. } => {
            if row.saved_connection_path.is_some() {
                return Err("Network is already saved".into());
            }
            let ap = raw
                .devices
                .iter()
                .find(|d| d.path == row.device_path)
                .and_then(|d| d.aps.iter().find(|a| a.path == row.ap_path))
                .ok_or_else(|| "Access point disappeared".to_string())?;
            Ok(NmAction::AddAndActivate {
                settings: new_connection_settings(&ap.ssid, row.security, ap.mode, psk)?,
                device: row.device_path.clone(),
                ap: row.ap_path.clone(),
            })
        }
        WifiCommand::Deactivate { .. } => {
            if !row.is_active
                && row.state != WifiState::Connecting
                && row.state != WifiState::Deactivating
            {
                return Err("Network is not active".into());
            }
            Ok(NmAction::Disconnect {
                device: row.device_path.clone(),
            })
        }
        _ => unreachable!(),
    }
}

/// `networkmodel.cpp:31-108`: publish one immutable snapshot and wake the UI.
#[allow(clippy::too_many_arguments)]
fn publish(
    raw: &NmData,
    filter: &str,
    errors: &HashMap<WifiRowKey, String>,
    pending: &HashSet<WifiRowKey>,
    scanning: bool,
    error: &Option<String>,
    latest: &Mutex<WifiSnapshot>,
    wake: &dyn Fn(),
) {
    let snapshot = WifiSnapshot {
        wireless_enabled: raw.wireless_enabled,
        hardware_enabled: raw.hardware_enabled,
        airplane: None,
        rows: build_rows(raw, filter, errors, pending),
        scanning,
        error: error.clone(),
        hotspot: None,
    };
    let mut lock = latest
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *lock != snapshot {
        *lock = snapshot;
        drop(lock);
        wake();
    }
}
