use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Default)]
struct Fake {
    /// The profile TLP assigns to the current power source.
    assigned: Mutex<Option<Mode>>,
    active: Mutex<Option<Mode>>,
    /// TLP's manual mode: set by a pick, cleared by Auto.
    manual: AtomicBool,
    unreadable: AtomicBool,
    fail: AtomicBool,
    /// So many next picks find TLP locked: it takes the manual mode, applies nothing and still reports success.
    locked: std::sync::atomic::AtomicUsize,
    writes: Mutex<Vec<Mode>>,
    brightness: Mutex<Vec<(String, i32)>>,
    input_writes: Mutex<Vec<(String, bool)>>,
    displays: Mutex<Vec<Display>>,
    devices: Mutex<Vec<InputDevice>>,
    start_gate: Mutex<Option<mpsc::Receiver<()>>>,
}
impl PowerBus for Fake {
    fn profile(&self) -> Result<Option<Profile>, String> {
        if self.unreadable.load(Ordering::SeqCst) { return Err("unreadable".into()); }
        Ok(self.active.lock().unwrap().map(|active| Profile { active, assigned: *self.assigned.lock().unwrap(), manual: self.manual.load(Ordering::SeqCst) }))
    }
    fn apply_mode(&self, mode: Mode) -> Result<(), String> {
        if let Some(gate) = self.start_gate.lock().unwrap().take() { let _ = gate.recv(); }
        if self.fail.load(Ordering::SeqCst) { Err("failed".into()) } else {
            self.writes.lock().unwrap().push(mode);
            if self.locked.load(Ordering::SeqCst) > 0 {
                self.locked.fetch_sub(1, Ordering::SeqCst);
                self.manual.store(mode != Mode::Auto, Ordering::SeqCst);
                return Ok(());
            }
            let next = if mode == Mode::Auto { *self.assigned.lock().unwrap() } else { Some(mode) };
            *self.active.lock().unwrap() = next;
            self.manual.store(mode != Mode::Auto, Ordering::SeqCst);
            Ok(())
        }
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
    fn subscribe(&self, _events: mpsc::Sender<Change>) -> Result<(), String> { Ok(()) }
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
    InputDevice { name: name.into(), touchpad, touchscreen, enabled, output: String::new() }
}
fn screen(name: &str, output: &str, enabled: bool) -> InputDevice {
    InputDevice { output: output.into(), ..device(name, false, true, enabled) }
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
    let p = |active, assigned| Some(Profile { active, assigned, manual: false });
    assert_eq!(mode_shown(p(Mode::PowerSaver, Some(Mode::PowerSaver))), Mode::Auto);
    assert_eq!(mode_shown(p(Mode::Balanced, Some(Mode::Performance))), Mode::Balanced);
    assert_eq!(mode_shown(p(Mode::Performance, None)), Mode::Performance);
    assert_eq!(mode_shown(None), Mode::Auto);
    let picked = Profile { active: Mode::PowerSaver, assigned: Some(Mode::PowerSaver), manual: true };
    assert_eq!(mode_shown(Some(picked)), Mode::PowerSaver);
}

#[test]
fn worker_shows_tlp_state_and_applies_nothing_at_start() {
    // on battery TLP assigns power saver: Auto is shown while it is active
    let auto = Arc::new(Fake::default());
    *auto.assigned.lock().unwrap() = Some(Mode::PowerSaver);
    *auto.active.lock().unwrap() = Some(Mode::PowerSaver);
    let (handle, rx) = handle(Arc::clone(&auto));
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto);

    // a profile picked by hand (TLP holds it until the power source changes) is shown as itself
    let picked = Arc::new(Fake::default());
    *picked.assigned.lock().unwrap() = Some(Mode::Performance);
    *picked.active.lock().unwrap() = Some(Mode::Balanced);
    let (handle, rx) = self::handle(Arc::clone(&picked));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Balanced);
    // the charger came: TLP switched to its profile, the file event re-reads it
    *picked.active.lock().unwrap() = Some(Mode::Performance);
    handle.set_visible(true);
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto);

    let unreadable = Arc::new(Fake::default());
    unreadable.unreadable.store(true, Ordering::SeqCst);
    let (handle, _rx) = self::handle(Arc::clone(&unreadable));
    handle.set_visible(true);
    assert_eq!(handle.snapshot().mode, Mode::Auto);
    for fake in [auto, picked, unreadable] { assert!(fake.writes.lock().unwrap().is_empty(), "no profile applied at start"); }
}

#[test]
fn mode_success_and_failure() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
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
    // Auto hands the choice back to TLP: its profile for the power source is active again
    fake.fail.store(false, Ordering::SeqCst);
    handle.command(PowerCommand::SetMode(Mode::Auto));
    let auto = await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto && !s.mode_busy);
    assert!(!auto.mode_failed);
    assert_eq!(*fake.active.lock().unwrap(), Some(Mode::Performance));
    assert_eq!(auto.active, Some(Mode::Performance), "the profile TLP runs under Auto is published");
}

// critic 23.12: in the car TLP is busy with the charger every 3 s; a pick that met its lock was lost without an error
#[test]
fn a_pick_that_met_tlps_lock_is_given_again() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::Performance);
    *fake.active.lock().unwrap() = Some(Mode::Performance);
    fake.locked.store(2, Ordering::SeqCst);
    let (handle, rx) = handle(Arc::clone(&fake));
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let done = await_snapshot(&handle, &rx, |s| s.mode == Mode::PowerSaver && !s.mode_busy);
    assert!(!done.mode_failed);
    assert_eq!(*fake.writes.lock().unwrap(), vec![Mode::PowerSaver; 3]);
    // locked for good: it ends and says so
    fake.locked.store(100, Ordering::SeqCst);
    handle.command(PowerCommand::SetMode(Mode::Balanced));
    await_snapshot(&handle, &rx, |s| s.mode_failed && !s.mode_busy);
    assert_eq!(fake.writes.lock().unwrap().len(), 3 + MODE_ATTEMPTS);
}

// owner 23.12: "I press Eco, it comes back as Auto" - on battery TLP's own profile is Eco's
#[test]
fn eco_picked_on_battery_stays_eco_across_charger_changes() {
    let fake = Arc::new(Fake::default());
    *fake.assigned.lock().unwrap() = Some(Mode::PowerSaver);
    *fake.active.lock().unwrap() = Some(Mode::PowerSaver);
    let (handle, rx) = handle(Arc::clone(&fake));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto && s.active == Some(Mode::PowerSaver));
    handle.command(PowerCommand::SetMode(Mode::PowerSaver));
    let picked = await_snapshot(&handle, &rx, |s| s.mode == Mode::PowerSaver && !s.mode_busy);
    assert!(!picked.mode_failed);
    // the charger comes and goes: TLP keeps the picked profile, only the source's own one differs
    for (source, touchpad) in [(Mode::Performance, true), (Mode::PowerSaver, false)] {
        *fake.assigned.lock().unwrap() = Some(source);
        // the touchpad's state is published with the mode of the same read
        *fake.devices.lock().unwrap() = vec![device("p1", true, false, touchpad)];
        handle.set_visible(true);
        assert_eq!(await_snapshot(&handle, &rx, |s| s.touchpad == Some(touchpad)).mode, Mode::PowerSaver);
    }
    handle.command(PowerCommand::SetMode(Mode::Auto));
    await_snapshot(&handle, &rx, |s| s.mode == Mode::Auto && !s.mode_busy);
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
    // the menu shows a value before it is written: the next command is taken only when the write before it is done
    handle.command(PowerCommand::SetBrightness { display: "b".into(), raw: 6 });
    await_snapshot(&handle, &rx, |s| s.displays.iter().any(|d| d.name == "b" && d.brightness == 6));
    assert_eq!(fake.brightness.lock().unwrap()[..2], [("b".into(), 5), ("a".into(), 3)]);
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

// owner 16.12: the UX582 has two touchscreens (main screen and ScreenPad); each has its own switch, the main screen's first
#[test]
fn each_touchscreen_switches_alone() {
    let fake = Arc::new(Fake::default());
    *fake.devices.lock().unwrap() = vec![screen("event14", "DP-1", true), device("event20", true, false, true), screen("event8", "eDP-1", true), screen("event3", "", true)];
    let (handle, rx) = handle(Arc::clone(&fake));
    let order = |s: &PowerSnapshot| s.touchscreens.iter().map(|t| (t.device.clone(), t.on)).collect::<Vec<_>>();
    let first = await_snapshot(&handle, &rx, |s| s.touchscreens.len() == 3);
    assert_eq!(order(&first), [("event8".into(), true), ("event14".into(), true), ("event3".into(), true)]);
    handle.command(PowerCommand::SetTouchscreen { device: "event14".into(), on: false });
    let after = await_snapshot(&handle, &rx, |s| s.touchscreens.get(1).is_some_and(|t| !t.on));
    assert_eq!(order(&after), [("event8".into(), true), ("event14".into(), false), ("event3".into(), true)]);
    assert_eq!(after.touchpad, Some(true));
    assert_eq!(*fake.input_writes.lock().unwrap(), vec![("event14".into(), false)]);
}

// owner 16.12: the snapshot has the displays before the first opening (the start reads them; the watch is armed first)
#[test]
fn the_start_reads_every_fact_once() {
    let fake = Arc::new(Fake::default());
    *fake.displays.lock().unwrap() = vec![display("display2", true), display("display8", false)];
    *fake.devices.lock().unwrap() = vec![screen("event8", "eDP-1", true)];
    let (handle, rx) = handle(Arc::clone(&fake));
    let snapshot = await_snapshot(&handle, &rx, |s| !s.displays.is_empty());
    assert_eq!(snapshot.displays.len(), 2);
    assert_eq!(snapshot.touchscreens.len(), 1);
}

#[test]
fn battery_health_energy_and_charge() {
    let dir = crate::scratch::ScratchDir::new("tests-177");
    fs_test::create(&dir, "energy_full", "80");
    fs_test::create(&dir, "energy_full_design", "101");
    assert_eq!(live::battery_at(&dir).health, Some(79));
    std::fs::remove_file(dir.join("energy_full")).unwrap();
    fs_test::create(&dir, "charge_full", "7");
    fs_test::create(&dir, "charge_full_design", "8");
    assert_eq!(live::battery_at(&dir).health, Some(87));
}
mod fs_test {
    pub fn create(dir: &std::path::Path, name: &str, value: &str) {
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
