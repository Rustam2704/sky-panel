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

impl Display {
    /// A backlight the panel itself drives (`SystemPowerBus`: the ScreenPad's), not one of PowerDevil's displays.
    pub fn is_own(&self) -> bool { self.name.starts_with(OWN_PREFIX) }
    /// How many steps its slider has: an own backlight goes by its raw values 1…max (owner 18.12: 255 of them, so its dimmest ones
    /// can be reached; never 0, which also kills the touchscreen), any other display by tenths of a percent, 0.0 % … 100.0 %
    /// (owner 25.12: at 1 % the big screen was not dark enough). A display of PowerDevil may be asked for 0: KWin keeps a built-in
    /// screen's backlight at its lowest value that is still lit and a dimmed picture at 5 nits (KWin 6.8,
    /// `ExternalBrightnessDeviceV1::setBrightness`, `DrmOutput`), so step 1 is the darkest picture, not a black screen.
    pub fn steps(&self) -> u32 { if self.is_own() { u32::try_from(self.max).unwrap_or(1).max(1) } else { 100 * TENTHS + 1 } }
    /// The slider's step the display stands at, 1…[`Self::steps`].
    pub fn level(&self) -> u32 {
        if self.is_own() { return u32::try_from(self.brightness).unwrap_or(1).clamp(1, self.steps()); }
        if self.max <= 0 { return 1; }
        let tenths = (i64::from(self.brightness) * i64::from(100 * TENTHS) + i64::from(self.max) / 2) / i64::from(self.max);
        1 + tenths.clamp(0, i64::from(100 * TENTHS)) as u32
    }
    /// The step below which the slider moves one step at a time: the last raw values of an own backlight, the last percent of any
    /// other display. Its dimmest steps are reached one by one and never jumped over.
    pub fn fine_top(&self) -> u32 { if self.is_own() { OWN_FINE.min(self.steps()) } else { TENTHS + 1 } }
    /// How many steps one notch of the wheel is at `level`: a fiftieth of the travel, one step among the fine ones.
    pub fn notch(&self, level: u32) -> u32 { if level <= self.fine_top() { 1 } else { ((f64::from(self.steps()) / 50.0).round() as u32).max(1) } }
    /// How many steps one press of an arrow key is at `level`: a raw value of an own backlight, a percent of any other display,
    /// one step among the fine ones.
    pub fn key_step(&self, level: u32) -> u32 { if self.is_own() || level <= self.fine_top() { 1 } else { TENTHS } }
    /// `level` moved by `by` steps. A move down from above the fine steps stops at their top first.
    pub fn moved(&self, level: u32, by: i64) -> u32 {
        let (top, fine, at) = (i64::from(self.steps()), i64::from(self.fine_top()), i64::from(level));
        let low = if by < 0 && at > fine { fine } else { 1 };
        at.saturating_add(by).clamp(low, top) as u32
    }
    /// The step a drag lands on: any step of an own backlight; a whole percent of any other display, and 0.0 % at the dark end.
    pub fn snapped(&self, level: u32) -> u32 {
        let level = level.clamp(1, self.steps());
        if self.is_own() { return level; }
        let percent = (level - 1 + TENTHS / 2) / TENTHS;
        1 + percent * TENTHS
    }
    /// The raw value `percent` of the whole range away from the present one (the brightness keys, the wheel over the battery): at
    /// least one step. An own backlight keeps its plain step; any other display, once at its last percent, goes down by fifths of
    /// a percent, so the keys reach its darkest picture too.
    pub fn stepped(&self, percent: i32) -> i32 {
        let (level, steps) = (i64::from(self.level()), i64::from(self.steps()));
        let by = (steps as f64 * f64::from(percent) / 100.0).round() as i64;
        let by = if by == 0 { i64::from(percent.signum()) } else { by };
        if self.is_own() { return self.raw((level + by).clamp(1, steps) as u32); }
        let by = if percent < 0 && level <= i64::from(self.fine_top()) { -i64::from(TENTHS / 5) } else { by };
        self.raw(self.moved(level as u32, by))
    }
    /// The brightness of a step.
    pub fn raw(&self, level: u32) -> i32 {
        let level = level.clamp(1, self.steps());
        if self.is_own() { return i32::try_from(level).unwrap_or(self.max); }
        if self.max <= 0 { return 0; }
        ((i64::from(level - 1) * i64::from(self.max) + i64::from(50 * TENTHS)) / i64::from(100 * TENTHS)) as i32
    }
    /// What the menu writes beside the slider at `level`: the raw value of an own backlight; the percent of any other display,
    /// with its tenth below one percent (`0.4`).
    pub fn shown(&self, level: u32) -> String {
        let level = level.clamp(1, self.steps());
        if self.is_own() { return level.to_string(); }
        let tenths = level - 1;
        if tenths < TENTHS && tenths > 0 { format!("0.{tenths}") } else { ((tenths + TENTHS / 2) / TENTHS).to_string() }
    }
}

/// Steps of a display's slider per percent.
const TENTHS: u32 = 10;
/// The raw values of an own backlight that the wheel walks one at a time (where the backlight is nearly out).
const OWN_FINE: u32 = 16;

/// How the name of an own backlight's display starts; the sysfs name follows.
const OWN_PREFIX: &str = "backlight:";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerSnapshot {
    pub battery: Option<Battery>,
    pub displays: Vec<Display>,
    /// The row the menu marks as chosen: the profile picked by hand (TLP's manual mode), else Auto while TLP runs the profile it
    /// assigns to the power source.
    pub mode: Mode,
    /// The profile TLP applied last (`None` before its first run): the Auto row names it ("→ Eco").
    pub active: Option<Mode>,
    pub mode_busy: bool,
    pub mode_failed: bool,
    pub input_lock: Option<bool>,
    pub touchpad: Option<bool>,
    /// One switch per touchscreen (owner 16.12: the UX582 has two, the main screen's and the ScreenPad's), main screens first.
    pub touchscreens: Vec<Touchscreen>,
    /// One more for each command a device refused: the menu has drawn what it asked for, so the snapshot has to differ even when
    /// the facts in it did not change.
    pub refused: u64,
}

/// A touchscreen as KWin names it: its device (`event8`), the output it is mapped to (`eDP-1`; empty when unmapped) and whether
/// it takes input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Touchscreen { pub device: String, pub output: String, pub on: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerCommand {
    SetBrightness { display: String, raw: i32 },
    /// Every screen brighter or darker by so many percent, from what it is now (the wheel over the bar's battery). `lift`: the
    /// display that dims the picture of another one in software and has no slider: it goes to its maximum instead.
    StepBrightness { percent: i32, lift: Option<String> },
    SetMode(Mode), SetInputLock(bool), SetTouchpad(bool), SetTouchscreen { device: String, on: bool } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDevice { pub name: String, pub touchpad: bool, pub touchscreen: bool, pub enabled: bool, pub output: String }

/// TLP's own record of the power profile: the one it applied last and the one it assigns to the power source of that run
/// (`TLP_PROFILE_AC` / `TLP_PROFILE_BAT`; `None` for an unknown source or an unreadable configuration). `manual`: it was picked
/// by hand and TLP holds it across charger changes (its manual mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile { pub active: Mode, pub assigned: Option<Mode>, pub manual: bool }

/// Every external fact and effect, so the worker can be driven without a live bus.
pub trait PowerBus: Send + Sync {
    /// `None` while TLP has applied no profile yet.
    fn profile(&self) -> Result<Option<Profile>, String>;
    /// `Auto` hands the choice back to TLP (`tlp start`); a profile holds until another choice or a reboot.
    fn apply_mode(&self, mode: Mode) -> Result<(), String>;
    fn battery(&self) -> Result<Option<Battery>, String>;
    fn displays(&self) -> Result<Vec<Display>, String>;
    fn input_devices(&self) -> Result<Vec<InputDevice>, String>;
    fn input_lock(&self) -> Result<Option<bool>, String>;
    fn request_input_lock(&self, on: bool) -> Result<(), String>;
    fn set_brightness(&self, display: &str, raw: i32) -> Result<(), String>;
    fn set_input_enabled(&self, device: &str, enabled: bool) -> Result<(), String>;
    /// Arms every watch before it returns (a change made after the return is seen) and forwards the changes from threads of
    /// its own: `Layout` for the displays and input devices and their services' owners, `Values` for battery, profile and TLP.
    fn subscribe(&self, events: mpsc::Sender<Change>) -> Result<(), String>;
}

/// What a signal may have changed. The menu's rows (displays, input devices) are kept current while it is closed, so its
/// first opening has its height (owner 16.12: the panel started before PowerDevil, the closed menu ignored PowerDevil's
/// arrival, and the first opening was 443 px tall instead of 666 — the old build closed it at once); the values are read
/// only while it is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change { Layout, Values, Inputs }

pub struct PowerHandle { tx: mpsc::Sender<Message>, latest: Arc<Mutex<PowerSnapshot>> }

enum Message { Command(PowerCommand), Visible(bool), Event(Change), ModeRan { serial: u64, mode: Mode, result: Result<(), String> } }

/// The mode thread: `tlp` can take up to 30 s a call, and the worker goes on with brightness and inputs meanwhile. It ends when
/// the worker drops its end of the queue.
fn run_modes(bus: Arc<dyn PowerBus>, picks: mpsc::Receiver<(u64, Mode)>, replies: mpsc::Sender<Message>) {
    while let Ok((mut serial, mut mode)) = picks.recv() {
        // picks made while the last one ran: only the newest is carried out, the worker waits for no other
        while let Ok(newer) = picks.try_recv() { (serial, mode) = newer; }
        let mut result = bus.apply_mode(mode);
        // `tlp` exits 0 without applying when its own run for a charger change holds the lock for over 2 s: each call
        // waits for that lock, so the pick is given again, not timed
        for _ in 1..MODE_ATTEMPTS {
            // an unreadable record is logged by the worker's own read, on the reply
            if result.is_err() || mode_shown(bus.profile().ok().flatten()) == mode { break; }
            result = bus.apply_mode(mode);
        }
        if replies.send(Message::ModeRan { serial, mode, result }).is_err() { break; }
    }
}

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

/// How often a pick is given to TLP before the menu says that it failed.
const MODE_ATTEMPTS: usize = 4;

/// TLP is the one owner of the mode and of whether it was picked by hand. On battery Auto and Eco run the same profile
/// (`TLP_PROFILE_BAT=SAV`), so the profile alone cannot tell them apart: a picked one is shown as itself (owner 23.12: a tap on
/// Eco came back as Auto). Without the manual mode, Auto is shown while the active profile is the power source's own.
fn mode_shown(profile: Option<Profile>) -> Mode {
    match profile {
        Some(Profile { active, assigned, manual }) if manual || assigned != Some(active) => active,
        _ => Mode::Auto,
    }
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

/// The touchscreens in the menu's order: mapped to a main-screen connector first (eDP, LVDS, DSI), then by output, unmapped last.
fn touchscreens(devices: &[InputDevice]) -> Vec<Touchscreen> {
    let mut list: Vec<Touchscreen> = devices.iter().filter(|d| d.touchscreen)
        .map(|d| Touchscreen { device: d.name.clone(), output: d.output.clone(), on: d.enabled }).collect();
    let main = |output: &str| ["eDP", "LVDS", "DSI"].iter().any(|prefix| output.starts_with(prefix));
    list.sort_by(|a, b| (a.output.is_empty(), !main(&a.output), &a.output, &a.device).cmp(&(b.output.is_empty(), !main(&b.output), &b.output, &b.device)));
    list
}

struct Worker {
    bus: Arc<dyn PowerBus>,
    tx: mpsc::Sender<Message>,
    latest: Arc<Mutex<PowerSnapshot>>,
    wake: Box<dyn Fn() + Send>,
    snapshot: PowerSnapshot,
    visible: bool,
    devices: Vec<InputDevice>,
    errors: HashMap<&'static str, String>,
    modes: mpsc::Sender<(u64, Mode)>,
    /// The number of the last pick given to the mode thread; only its reply ends `mode_busy`.
    mode_serial: u64,
    /// What the snapshot showed before the picks that are under way: shown again when their outcome cannot be read.
    mode_before: Option<(Mode, Option<Mode>)>,
}

impl Worker {
    fn new(bus: Arc<dyn PowerBus>, tx: mpsc::Sender<Message>, latest: Arc<Mutex<PowerSnapshot>>, wake: Box<dyn Fn() + Send>) -> Self {
        let (modes, picks) = mpsc::channel();
        let (mode_bus, replies) = (Arc::clone(&bus), tx.clone());
        thread::spawn(move || run_modes(mode_bus, picks, replies));
        Self { bus, tx, latest, wake, snapshot: PowerSnapshot::default(), visible: false, devices: Vec::new(), errors: HashMap::new(), modes, mode_serial: 0, mode_before: None }
    }

    fn run(mut self, rx: mpsc::Receiver<Message>) {
        let (events, event_rx) = mpsc::channel();
        // armed before the first read: a display or device that appears between the read and the watch is not missed
        if let Err(error) = self.bus.subscribe(events) { log::warn("power-menu", &[("what", "subscribe"), ("error", &error)]); }
        let tx = self.tx.clone();
        thread::spawn(move || {
            while let Ok(change) = event_rx.recv() {
                if tx.send(Message::Event(change)).is_err() { break; }
            }
        });
        // No profile is applied at start: tlp.service applied one at boot and TLP's udev rule on each charger change.
        self.read_visible();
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
            // a burst of signals (a held brightness key) is one reading: the last of them reads all the earlier ones stand for
            if let Message::Event(change) = message
                && pending.iter().any(|next| matches!(next, Message::Event(later) if *later == change || *later == Change::Layout)) {
                continue;
            }
            // notches that piled up behind a slow display are one step
            if let Message::Command(PowerCommand::StepBrightness { percent, .. }) = message
                && let Some(Message::Command(PowerCommand::StepBrightness { percent: next, .. })) = pending.iter_mut()
                    .find(|next| matches!(next, Message::Command(PowerCommand::StepBrightness { .. }))) {
                *next += percent;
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

    /// The shown mode; `None` when TLP's record could not be read (the last shown mode stays).
    fn read_mode(&mut self) -> Option<Option<Profile>> {
        let profile = self.read("profile", |bus| bus.profile())?;
        self.snapshot.mode = mode_shown(profile);
        self.snapshot.active = profile.map(|p| p.active);
        Some(profile)
    }

    fn read_displays(&mut self) {
        if let Some(displays) = self.read("displays", |bus| bus.displays()) { self.snapshot.displays = sorted_displays(displays); }
    }

    fn read_devices(&mut self) {
        if let Some(devices) = self.read("input-devices", |bus| bus.input_devices()) {
            self.snapshot.touchpad = device_state(&devices, |d| d.touchpad);
            self.snapshot.touchscreens = touchscreens(&devices);
            self.devices = devices;
        }
        if let Some(input_lock) = self.read("input-lock", |bus| bus.input_lock()) { self.snapshot.input_lock = input_lock; }
    }

    fn read_visible(&mut self) {
        if let Some(battery) = self.read("battery", |bus| bus.battery()) { self.snapshot.battery = battery; }
        // while a pick is under way TLP's record is half-changed: its reply reads it
        if !self.snapshot.mode_busy { self.read_mode(); }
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
            Message::Event(_) if self.visible => self.read_visible(),
            Message::Event(Change::Layout) => { self.read_displays(); self.read_devices(); }
            Message::Event(Change::Inputs) => self.read_devices(),
            // the bar's battery shows the profile in force while the menu is closed; a pick under way reads it with its reply
            Message::Event(Change::Values) => { if !self.snapshot.mode_busy { self.read_mode(); } }
            Message::Command(command) => self.command(command),
            Message::ModeRan { serial, mode, result } => self.mode_ran(serial, mode, result),
        }
        self.publish();
    }

    fn command(&mut self, command: PowerCommand) {
        match command {
            PowerCommand::SetBrightness { display, raw } => {
                let before = self.snapshot.displays.iter_mut().find(|d| d.name == display).map(|row| std::mem::replace(&mut row.brightness, raw));
                self.publish();
                if let Err(error) = self.bus.set_brightness(&display, raw) {
                    self.warn("set-brightness", &error);
                    // the old value first: it stays if the display cannot be read either
                    if let Some(before) = before && let Some(row) = self.snapshot.displays.iter_mut().find(|d| d.name == display) { row.brightness = before; }
                    self.read_displays();
                    self.snapshot.refused += 1;
                }
            }
            PowerCommand::StepBrightness { percent, lift } => {
                // the brightness keys move it while the menu is closed: the step starts from what the screens say now
                self.read_displays();
                let mut wanted = Vec::new();
                for row in &mut self.snapshot.displays {
                    let raw = if lift.as_ref() == Some(&row.name) { row.max } else { row.stepped(percent) };
                    if raw != row.brightness {
                        row.brightness = raw;
                        wanted.push((row.name.clone(), raw));
                    }
                }
                self.publish();
                for (display, raw) in wanted {
                    if let Err(error) = self.bus.set_brightness(&display, raw) { self.warn("set-brightness", &error); }
                }
            }
            PowerCommand::SetMode(mode) => {
                // The pick is shown at once and the menu stays in use while TLP works (owner 25.12: the menu must not wait for
                // what runs behind it); the reply of the newest pick puts what TLP holds then in its place.
                self.mode_before.get_or_insert((self.snapshot.mode, self.snapshot.active));
                self.snapshot.mode = mode;
                if mode != Mode::Auto { self.snapshot.active = Some(mode); }
                self.snapshot.mode_busy = true;
                self.snapshot.mode_failed = false;
                self.mode_serial += 1;
                if self.modes.send((self.mode_serial, mode)).is_err() {
                    self.warn("set-mode", "the mode thread is gone");
                    self.mode_unread();
                    self.snapshot.mode_busy = false;
                    self.snapshot.mode_failed = true;
                }
            }
            PowerCommand::SetTouchpad(on) => {
                let names = self.devices.iter().filter(|d| d.touchpad).map(|d| d.name.clone()).collect();
                self.set_inputs(names, on);
            }
            PowerCommand::SetInputLock(on) => {
                if let Err(error) = self.bus.request_input_lock(on) { self.warn("set-input", &error); }
            }
            PowerCommand::SetTouchscreen { device, on } => {
                let names = self.devices.iter().filter(|d| d.touchscreen && d.name == device).map(|d| d.name.clone()).collect();
                self.set_inputs(names, on);
            }
        }
    }

    fn mode_ran(&mut self, serial: u64, mode: Mode, result: Result<(), String>) {
        // a later pick is still under way: its reply reads the outcome
        if serial != self.mode_serial {
            if let Err(error) = result { self.warn("set-mode", &error); }
            return;
        }
        let read = self.read_mode();
        if read.is_none() { self.mode_unread(); }
        self.mode_before = None;
        let profile = read.flatten();
        let success = match result {
            Ok(()) if mode_shown(profile) == mode => true,
            Ok(()) => { self.warn("set-mode", "active profile does not match"); false }
            Err(error) => { self.warn("set-mode", &error); false }
        };
        self.snapshot.mode_busy = false;
        self.snapshot.mode_failed = !success;
    }

    /// The outcome of the picks cannot be read: the snapshot shows what it showed before them.
    fn mode_unread(&mut self) {
        if let Some((mode, active)) = self.mode_before.take() {
            self.snapshot.mode = mode;
            self.snapshot.active = active;
        }
    }

    fn set_inputs(&mut self, names: Vec<String>, on: bool) {
        let mut refused = false;
        for name in names {
            match self.bus.set_input_enabled(&name, on) {
                Ok(()) => { if let Some(device) = self.devices.iter_mut().find(|d| d.name == name) { device.enabled = on; } }
                Err(error) => { self.warn("set-input", &error); refused = true; }
            }
        }
        self.snapshot.touchpad = device_state(&self.devices, |d| d.touchpad);
        self.snapshot.touchscreens = touchscreens(&self.devices);
        if refused {
            self.read_devices();
            self.snapshot.refused += 1;
        }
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
        fn profile(&self) -> Result<Option<Profile>, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(Some(Profile { active: self.state.lock().unwrap().1, assigned: Some(Mode::Performance), manual: false }))
        }
        fn apply_mode(&self, _: Mode) -> Result<(), String> { Ok(()) }
        fn battery(&self) -> Result<Option<Battery>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(self.state.lock().unwrap().0.clone()) }
        fn displays(&self) -> Result<Vec<Display>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(Vec::new()) }
        fn input_devices(&self) -> Result<Vec<InputDevice>, String> { self.reads.fetch_add(1, Ordering::SeqCst); Ok(Vec::new()) }
        fn input_lock(&self) -> Result<Option<bool>, String> { Ok(None) }
        fn request_input_lock(&self, _: bool) -> Result<(), String> { Ok(()) }
        fn set_brightness(&self, _: &str, _: i32) -> Result<(), String> { Ok(()) }
        fn set_input_enabled(&self, _: &str, _: bool) -> Result<(), String> { Ok(()) }
        fn subscribe(&self, _: mpsc::Sender<Change>) -> Result<(), String> { Ok(()) }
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
        worker.handle(Message::Event(Change::Values));
        assert_eq!(worker.snapshot.battery, Some(battery));
        assert_eq!(worker.snapshot.mode, Mode::Balanced);
    }

    #[test]
    fn closed_event_reads_the_profile_alone() {
        let bus = Arc::new(FakeBus::default());
        let mut worker = worker(Arc::clone(&bus));
        worker.handle(Message::Visible(true));
        worker.handle(Message::Visible(false));
        let before = bus.reads.load(Ordering::SeqCst);
        bus.state.lock().unwrap().1 = Mode::PowerSaver;
        worker.handle(Message::Event(Change::Values));
        assert_eq!(bus.reads.load(Ordering::SeqCst), before + 1, "the profile, which the bar's battery shows");
        assert_eq!(worker.snapshot.active, Some(Mode::PowerSaver));
    }

    // owner 18.12: the wheel over the battery moves every screen; none goes dark, and a software dimming without a slider is lifted
    #[test]
    fn a_brightness_step_moves_every_display_from_its_own_level() {
        let display = |name: &str, brightness, max| Display { name: name.into(), label: name.into(), internal: false, brightness, max };
        let ends = [display("a", 5000, 10000), display("b", 200, 10000), display("backlight:pad", 100, 255)];
        assert_eq!(ends.each_ref().map(|d| d.stepped(5)), [5500, 700, 113]);
        assert_eq!(ends.each_ref().map(|d| d.stepped(-5)), [4500, 100, 87]);
        assert_eq!(display("a", 9900, 10000).stepped(5), 10000);
    }

    // owner 16.12: displays and devices that appear while the menu is closed are read then, battery and profile are not
    #[test]
    fn closed_layout_event_reads_displays_and_devices_only() {
        let bus = Arc::new(FakeBus::default());
        let mut worker = worker(Arc::clone(&bus));
        let before = bus.reads.load(Ordering::SeqCst);
        worker.handle(Message::Event(Change::Layout));
        assert_eq!(bus.reads.load(Ordering::SeqCst), before + 2, "displays and input devices");
    }
}
