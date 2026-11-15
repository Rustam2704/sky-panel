//! The power menu's facts and commands (`powermenu.py`), kept by one worker thread.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use crate::log;

mod live;
pub use live::SystemPowerBus;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Auto,
    Performance,
    Balanced,
    PowerSaver,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Auto, Mode::Performance, Mode::Balanced, Mode::PowerSaver];

    pub fn word(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::PowerSaver => "power-saver",
        }
    }

    pub fn from_word(word: &str) -> Option<Mode> {
        Self::ALL.into_iter().find(|mode| mode.word() == word)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryStatus { Charging, Full, Discharging, NotCharging, Unknown }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Battery { pub percent: Option<u32>, pub status: BatteryStatus, pub health: Option<u32> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display { pub name: String, pub label: String, pub internal: bool, pub brightness: i32, pub max: i32 }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerSnapshot {
    pub battery: Option<Battery>,
    pub displays: Vec<Display>,
    pub mode: Mode,
    pub mode_busy: bool,
    pub mode_failed: bool,
    pub touchpad: Option<bool>,
    pub touchscreen: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerCommand { SetBrightness { display: String, raw: i32 }, SetMode(Mode), SetTouchpad(bool), SetTouchscreen(bool) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDevice { pub name: String, pub touchpad: bool, pub touchscreen: bool, pub enabled: bool }

/// Every external fact and effect, so the worker can be driven without a live bus.
pub trait PowerBus: Send + Sync {
    fn saved_mode(&self) -> Result<Mode, String>;
    fn active_profile(&self) -> Result<Option<Mode>, String>;
    fn apply_mode(&self, mode: Mode) -> Result<(), String>;
    fn save_mode(&self, mode: Mode) -> Result<(), String>;
    fn battery(&self) -> Result<Option<Battery>, String>;
    fn displays(&self) -> Result<Vec<Display>, String>;
    fn input_devices(&self) -> Result<Vec<InputDevice>, String>;
    fn set_brightness(&self, display: &str, raw: i32) -> Result<(), String>;
    fn set_input_enabled(&self, device: &str, enabled: bool) -> Result<(), String>;
    /// Forward D-Bus signals, including owner changes. This call may block for the bus lifetime.
    fn subscribe(&self, events: mpsc::Sender<()>) -> Result<(), String>;
}

pub struct PowerHandle { tx: mpsc::Sender<Message>, latest: Arc<Mutex<PowerSnapshot>> }

enum Message { Command(PowerCommand), Visible(bool), Event }

impl PowerHandle {
    /// Start the model on its own thread; `wake` follows only a changed snapshot.
    pub fn new(bus: Arc<dyn PowerBus>, wake: Box<dyn Fn() + Send>) -> Self {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(PowerSnapshot::default()));
        let (worker_tx, worker_latest) = (tx.clone(), Arc::clone(&latest));
        thread::spawn(move || Worker::new(bus, worker_tx, worker_latest, wake).run(rx));
        Self { tx, latest }
    }

    pub fn snapshot(&self) -> PowerSnapshot {
        self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn command(&self, c: PowerCommand) { let _ = self.tx.send(Message::Command(c)); }
    pub fn set_visible(&self, visible: bool) { let _ = self.tx.send(Message::Visible(visible)); }
}

/// `raw_to_percent`: rounded and clamped, with `MIN_BRIGHTNESS` at 1%.
pub fn raw_to_percent(raw: i32, max: i32) -> u32 {
    if max <= 0 { return 1; }
    ((i64::from(raw) * 100 + i64::from(max) / 2) / i64::from(max)).clamp(1, 100) as u32
}

/// `percent_to_raw`: rounded and clamped to the hardware range.
pub fn percent_to_raw(percent: u32, max: i32) -> i32 {
    if max <= 0 { return 0; }
    ((i64::from(percent.min(100)) * i64::from(max) + 50) / 100) as i32
}

fn mode_shown(saved: Mode, active: Option<Mode>) -> Mode {
    if saved == Mode::Auto { saved } else { active.unwrap_or(saved) }
}

fn sorted_displays(mut displays: Vec<Display>) -> Vec<Display> {
    // `sort_displays`: stable sort keeps DisplaysDBusNames order within each group.
    displays.sort_by_key(|d| !d.internal);
    displays
}

fn device_state(devices: &[InputDevice], predicate: impl Fn(&InputDevice) -> bool) -> Option<bool> {
    let mut found = false;
    let mut enabled = true;
    for device in devices.iter().filter(|device| predicate(device)) {
        found = true;
        enabled &= device.enabled;
    }
    found.then_some(enabled)
}

struct Worker {
    bus: Arc<dyn PowerBus>,
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<PowerSnapshot>>,
    wake: Box<dyn Fn() + Send>,
    snapshot: PowerSnapshot,
    visible: bool,
    saved: Mode,
    devices: Vec<InputDevice>,
    errors: HashMap<&'static str, String>,
}

impl Worker {
    fn new(bus: Arc<dyn PowerBus>, tx: mpsc::Sender<Message>, latest: Arc<Mutex<PowerSnapshot>>, wake: Box<dyn Fn() + Send>) -> Self {
        Self { bus, tx, latest, wake, snapshot: PowerSnapshot::default(), visible: false, saved: Mode::Auto, devices: Vec::new(), errors: HashMap::new() }
    }

    fn run(mut self, rx: mpsc::Receiver<Message>) {
        let (events, event_rx) = mpsc::channel();
        let bus = Arc::clone(&self.bus);
        thread::spawn(move || {
            if let Err(error) = bus.subscribe(events) { log::warn("power-menu", &[("what", "subscribe"), ("error", &error)]); }
        });
        let tx = self.tx.clone();
        thread::spawn(move || {
            while event_rx.recv().is_ok() {
                if tx.send(Message::Event).is_err() { break; }
            }
        });
        // `apply()`: the session restores the saved choice once, before serving commands.
        if let Some(mode) = self.read("saved-mode", |bus| bus.saved_mode()) { self.saved = mode; }
        if let Err(error) = self.bus.apply_mode(self.saved) { self.warn("apply-mode", &error); }
        self.read_mode();
        self.read_displays();
        self.read_devices();
        self.publish();
        let mut pending = VecDeque::new();
        loop {
            if pending.is_empty() {
                let Ok(message) = rx.recv() else { break; };
                pending.push_back(message);
            }
            // Drain before each command, including after a slow TLP or D-Bus call.
            while let Ok(message) = rx.try_recv() { pending.push_back(message); }
            let Some(message) = pending.pop_front() else { continue; };
            // `BrightnessCoalescer`: a queued newer value supersedes this display's write.
            if let Message::Command(PowerCommand::SetBrightness { ref display, .. }) = message
                && pending.iter().any(|next| matches!(next, Message::Command(PowerCommand::SetBrightness { display: name, .. }) if name == display)) {
                continue;
            }
            self.handle(message);
        }
    }

    fn read<T>(&mut self, what: &'static str, f: impl FnOnce(&dyn PowerBus) -> Result<T, String>) -> Option<T> {
        match f(self.bus.as_ref()) {
            Ok(value) => { self.errors.remove(what); Some(value) }
            Err(error) => { self.warn(what, &error); None }
        }
    }

    fn warn(&mut self, what: &'static str, error: &str) {
        if self.errors.get(what).is_none_or(|old| old != error) {
            log::warn("power-menu", &[("what", what), ("error", error)]);
        }
        self.errors.insert(what, error.to_string());
    }

    fn read_mode(&mut self) {
        if let Some(active) = self.read("active-profile", |bus| bus.active_profile()) {
            self.snapshot.mode = mode_shown(self.saved, active);
        } else { self.snapshot.mode = self.saved; }
    }

    fn read_displays(&mut self) {
        if let Some(displays) = self.read("displays", |bus| bus.displays()) { self.snapshot.displays = sorted_displays(displays); }
    }

    fn read_devices(&mut self) {
        if let Some(devices) = self.read("input-devices", |bus| bus.input_devices()) {
            self.snapshot.touchpad = device_state(&devices, |d| d.touchpad);
            self.snapshot.touchscreen = device_state(&devices, |d| d.touchscreen);
            self.devices = devices;
        }
    }

    fn read_visible(&mut self) {
        if let Some(battery) = self.read("battery", |bus| bus.battery()) { self.snapshot.battery = battery; }
        if let Some(saved) = self.read("saved-mode", |bus| bus.saved_mode()) { self.saved = saved; }
        self.read_mode();
        self.read_displays();
        self.read_devices();
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Visible(true) => {
                self.visible = true;
                self.snapshot.mode_failed = false;
                self.read_visible();
            }
            Message::Visible(false) => self.visible = false,
            Message::Event => { if self.visible { self.read_visible(); } }
            Message::Command(command) => self.command(command),
        }
        self.publish();
    }

    fn command(&mut self, command: PowerCommand) {
        match command {
            PowerCommand::SetBrightness { display, raw } => {
                if let Some(row) = self.snapshot.displays.iter_mut().find(|d| d.name == display) { row.brightness = raw; }
                self.publish();
                if let Err(error) = self.bus.set_brightness(&display, raw) { self.warn("set-brightness", &error); }
            }
            PowerCommand::SetMode(mode) => {
                self.snapshot.mode_busy = true;
                self.snapshot.mode_failed = false;
                self.publish();
                let applied = self.bus.apply_mode(mode);
                let active = self.read("active-profile", |bus| bus.active_profile()).flatten();
                let success = match applied {
                    Ok(()) if mode == Mode::Auto || active == Some(mode) => match self.bus.save_mode(mode) {
                        Ok(()) => { self.saved = mode; true }
                        Err(error) => { self.warn("save-mode", &error); false }
                    },
                    Ok(()) => { self.warn("set-mode", "active profile does not match"); false }
                    Err(error) => { self.warn("set-mode", &error); false }
                };
                self.snapshot.mode = if success { mode } else { active.unwrap_or(self.saved) };
                self.snapshot.mode_busy = false;
                self.snapshot.mode_failed = !success;
            }
            PowerCommand::SetTouchpad(on) => self.set_inputs(on, true),
            PowerCommand::SetTouchscreen(on) => self.set_inputs(on, false),
        }
    }

    fn set_inputs(&mut self, on: bool, touchpad: bool) {
        let names: Vec<String> = self.devices.iter().filter(|d| if touchpad { d.touchpad } else { d.touchscreen }).map(|d| d.name.clone()).collect();
        for name in names {
            match self.bus.set_input_enabled(&name, on) {
                Ok(()) => { if let Some(device) = self.devices.iter_mut().find(|d| d.name == name) { device.enabled = on; } }
                Err(error) => self.warn("set-input", &error),
            }
        }
        self.snapshot.touchpad = device_state(&self.devices, |d| d.touchpad);
        self.snapshot.touchscreen = device_state(&self.devices, |d| d.touchscreen);
    }

    fn publish(&self) {
        let mut latest = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *latest != self.snapshot {
            *latest = self.snapshot.clone();
            drop(latest);
            (self.wake)();
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod event_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct FakeBus { state: Mutex<(Option<Battery>, Mode)>, reads: AtomicUsize }

    impl PowerBus for FakeBus {
        fn saved_mode(&self) -> Result<Mode, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(self.state.lock().unwrap().1) }
        fn active_profile(&self) -> Result<Option<Mode>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(Some(self.state.lock().unwrap().1)) }
        fn apply_mode(&self, _: Mode) -> Result<(), String> { Ok(()) }
        fn save_mode(&self, _: Mode) -> Result<(), String> { Ok(()) }
        fn battery(&self) -> Result<Option<Battery>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(self.state.lock().unwrap().0.clone()) }
        fn displays(&self) -> Result<Vec<Display>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(Vec::new()) }
        fn input_devices(&self) -> Result<Vec<InputDevice>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(Vec::new()) }
        fn set_brightness(&self, _: &str, _: i32) -> Result<(), String> { Ok(()) }
        fn set_input_enabled(&self, _: &str, _: bool) -> Result<(), String> { Ok(()) }
        fn subscribe(&self, _: mpsc::Sender<()>) -> Result<(), String> { Ok(()) }
    }

    fn worker(bus: Arc<FakeBus>) -> Worker {
        let (tx, _) = mpsc::channel();
        Worker::new(bus, tx, Arc::new(Mutex::new(PowerSnapshot::default())), Box::new(|| {}))
    }

    #[test]
    fn visible_event_refreshes_battery_and_mode() {
        let bus = Arc::new(FakeBus::default());
        let mut worker = worker(Arc::clone(&bus));
        worker.handle(Message::Visible(true));
        let battery = Battery { percent: Some(75), status: BatteryStatus::Discharging, health: Some(98) };
        *bus.state.lock().unwrap() = (Some(battery.clone()), Mode::Balanced);
        worker.handle(Message::Event);
        assert_eq!(worker.snapshot.battery, Some(battery));
        assert_eq!(worker.snapshot.mode, Mode::Balanced);
    }

    #[test]
    fn closed_event_does_not_read_power_facts() {
        let bus = Arc::new(FakeBus::default());
        let mut worker = worker(Arc::clone(&bus));
        worker.handle(Message::Visible(true));
        worker.handle(Message::Visible(false));
        let before = bus.reads.load(Ordering::SeqCst);
        worker.handle(Message::Event);
        assert_eq!(bus.reads.load(Ordering::SeqCst), before);
    }
}
