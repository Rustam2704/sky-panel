use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Default)]
struct Fake {
    saved: Mutex<Mode>,
    active: Mutex<Option<Mode>>,
    unreadable: AtomicBool,
    fail: AtomicBool,
    writes: Mutex<Vec<Mode>>,
    brightness: Mutex<Vec<(String, i32)>>,
    input_writes: Mutex<Vec<(String, bool)>>,
    displays: Mutex<Vec<Display>>,
    devices: Mutex<Vec<InputDevice>>,
    start_gate: Mutex<Option<mpsc::Receiver<()>>>,
}
impl PowerBus for Fake {
    fn saved_mode(&self) -> Result<Mode, String> { Ok(*self.saved.lock().unwrap()) }
    fn active_profile(&self) -> Result<Option<Mode>, String> {
        if self.unreadable.load(Ordering::SeqCst) { Err("unreadable".into()) } else { Ok(*self.active.lock().unwrap()) }
    }
    fn apply_mode(&self, mode: Mode) -> Result<(), String> {
        if let Some(gate) = self.start_gate.lock().unwrap().take() { let _ = gate.recv(); }
        if self.fail.load(Ordering::SeqCst) { Err("failed".into()) } else {
            if mode != Mode::Auto { *self.active.lock().unwrap() = Some(mode); }
            Ok(())
        }
    }
    fn save_mode(&self, mode: Mode) -> Result<(), String> {
        self.writes.lock().unwrap().push(mode);
        *self.saved.lock().unwrap() = mode;
        Ok(())
    }
    fn battery(&self) -> Result<Option<Battery>, String> { Ok(None) }
    fn displays(&self) -> Result<Vec<Display>, String> { Ok(self.displays.lock().unwrap().clone()) }
    fn input_devices(&self) -> Result<Vec<InputDevice>, String> { Ok(self.devices.lock().unwrap().clone()) }
    fn set_brightness(&self, display: &str, raw: i32) -> Result<(), String> {
        self.brightness.lock().unwrap().push((display.into(), raw)); Ok(())
    }
    fn set_input_enabled(&self, device: &str, enabled: bool) -> Result<(), String> {
        self.input_writes.lock().unwrap().push((device.into(), enabled)); Ok(())
    }
    fn subscribe(&self, _events: mpsc::Sender<()>) -> Result<(), String> { Ok(()) }
}
fn handle(fake: Arc<Fake>) -> (PowerHandle, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    (PowerHandle::new(fake, Box::new(move || { let _ = tx.send(()); })), rx)
}
fn await_snapshot(handle: &PowerHandle, rx: &mpsc::Receiver<()>, predicate: impl Fn(&PowerSnapshot) -> bool) -> PowerSnapshot {
    for _ in 0..10 {
        let snapshot = handle.snapshot();
        if predicate(&snapshot) { return snapshot; }
        rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }
    panic!("snapshot did not arrive")
}
fn display(name: &str, internal: bool) -> Display {
    Display { name: name.into(), label: name.into(), internal, brightness: 0, max: 100 }
}
fn device(name: &str, touchpad: bool, touchscreen: bool, enabled: bool) -> InputDevice {
    InputDevice { name: name.into(), touchpad, touchscreen, enabled }
}

#[test]
fn conversion_matches_python() {
    assert_eq!(raw_to_percent(0, 0), 1);
    assert_eq!(percent_to_raw(50, 0), 0);
    assert_eq!(raw_to_percent(0, 100), 1);
    assert_eq!(raw_to_percent(1, 200), 1);
    assert_eq!(raw_to_percent(3, 200), 2);
    assert_eq!(raw_to_percent(300, 200), 100);
    assert_eq!(percent_to_raw(1, 50), 1);
    assert_eq!(percent_to_raw(101, 200), 200);
    assert_eq!(percent_to_raw(0, 200), 0);
}

#[test]
fn mode_words_and_shown() {
    for mode in Mode::ALL { assert_eq!(Mode::from_word(mode.word()), Some(mode)); }
    assert_eq!(Mode::from_word("unknown"), None);
    assert_eq!(mode_shown(Mode::Auto, Some(Mode::Performance)), Mode::Auto);
    assert_eq!(mode_shown(Mode::Balanced, Some(Mode::Performance)), Mode::Performance);
    assert_eq!(mode_shown(Mode::Balanced, None), Mode::Balanced);
}

#[test]
fn worker_shows_saved_mode_or_active_profile() {
    let auto = Arc::new(Fake::default());
    *auto.active.lock().unwrap() = Some(Mode::Performance);
    let (handle, _rx) = handle(auto);
    assert_eq!(handle.snapshot().mode, Mode::Auto);

    let balanced = Arc::new(Fake::default());
    *balanced.saved.lock().unwrap() = Mode::Balanced;
    *balanced.active.lock().unwrap() = Some(Mode::Performance);
    balanced.fail.store(true, Ordering::SeqCst);
    let (handle, rx) = self::handle(balanced);
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Performance);

    let unreadable = Arc::new(Fake::default());
    *unreadable.saved.lock().unwrap() = Mode::Balanced;
    unreadable.unreadable.store(true, Ordering::SeqCst);
    let (handle, rx) = self::handle(unreadable);
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Balanced);
}

#[test]
fn mode_success_and_failure() {
    let fake = Arc::new(Fake::default());
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    let done = await_snapshot(&handle, &rx, |s| s.mode == Mode::Balanced && !s.mode_busy);
    assert!(!done.mode_failed);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::Balanced]);
    fake.fail.store(true, Ordering::SeqCst);
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let failed = await_snapshot(&handle, &rx, |s| s.mode_failed);
    assert_eq!(failed.mode, Mode::Balanced);
    assert!(!failed.mode_busy);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::Balanced]);
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| !s.mode_failed);
}

#[test]
fn brightness_burst_keeps_last_per_display() {
    let fake = Arc::new(Fake::default());
    *fake.displays.lock().unwrap() = vec![display("a", false), display("b", true)];
    let (gate_tx, gate_rx) = mpsc::channel();
    *fake.start_gate.lock().unwrap() = Some(gate_rx);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 1 });
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 2 });
    handle.command(PowerCommand::SetBrightness { display: "b".into(), raw: 5 });
    handle.command(PowerCommand::SetBrightness { display: "a".into(), raw: 3 });
    gate_tx.send(()).unwrap();
    await_snapshot(&handle, &rx, |s| s.displays.iter().any(|d| d.name == "a" && d.brightness == 3));
    assert_eq!(*fake.brightness.lock().unwrap(), vec![("b".into(), 5), ("a".into(), 3)]);
    assert_eq!(handle.snapshot().displays[0].name, "b");
}

#[test]
fn touchpad_state_and_writes() {
    let fake = Arc::new(Fake::default());
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.set_visible(true);
    assert_eq!(device_state(&[], |d| d.touchpad), None);
    assert_eq!(handle.snapshot().touchpad, None);
    *fake.devices.lock().unwrap() = vec![device("p1", true, false, true), device("p2", true, false, false), device("screen", false, true, true)];
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| s.touchpad == Some(false));
    handle.command(PowerCommand::SetTouchpad(true));
    await_snapshot(&handle, &rx, |s| s.touchpad == Some(true));
    assert_eq!(*fake.input_writes.lock().unwrap(), vec![("p1".into(), true), ("p2".into(), true)]);
}

#[test]
fn battery_health_energy_and_charge() {
    let dir = std::env::temp_dir().join(format!("sky-power-test-{}-{:?}", std::process::id(), std::thread::current().id()));
    fs_test::create(&dir, "energy_full", "80");
    fs_test::create(&dir, "energy_full_design", "101");
    assert_eq!(live::battery_at(&dir).health, Some(79));
    std::fs::remove_file(dir.join("energy_full")).unwrap();
    fs_test::create(&dir, "charge_full", "7");
    fs_test::create(&dir, "charge_full_design", "8");
    assert_eq!(live::battery_at(&dir).health, Some(87));
    std::fs::remove_dir_all(dir).unwrap();
}
mod fs_test {
    pub fn create(dir: &std::path::Path, name: &str, value: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), value).unwrap();
    }
}

#[test]
fn wake_only_after_snapshot_change() {
    let fake = Arc::new(Fake::default());
    let (handle, rx) = handle(fake);
    handle.set_visible(false);
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}
